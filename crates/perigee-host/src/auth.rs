//! Cross-platform OS user-login authenticators for zero-hex-key pairing enrollment.
//!
//! Validates local OS credentials without adding build-time PAM header dependencies:
//! - On Windows, [`Win32LogonAuthenticator`] verifies credentials via `LogonUserW`
//!   (`LOGON32_LOGON_NETWORK`) and immediately closes the returned logon token.
//! - On Linux, [`PamAuthenticator`] dynamically loads `libpam.so.0` via `dlopen`/`dlsym`
//!   (rejecting `uid == 0` root accounts before invoking PAM), and
//!   [`LinuxBrokerOsAuthenticator`] delegates verification to `capture-broker` over its Unix
//!   domain socket so `perigee-host.service` retains `NoNewPrivileges=yes` and `CAP_NET_RAW` only.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};
use perigee_net::OsAuthenticator;

/// Maximum accepted OS username length in UTF-8 bytes.
pub const MAX_AUTH_USERNAME_BYTES: usize = 256;

/// Maximum accepted OS password length in UTF-8 bytes.
pub const MAX_AUTH_PASSWORD_BYTES: usize = 1024;

/// Validates OS login credentials before passing them to platform authentication APIs.
///
/// Rejects empty/whitespace-only usernames, empty passwords, embedded NUL (`'\0'`) or line-break
/// control characters (`'\n'`, `'\r'`), and fields exceeding [`MAX_AUTH_USERNAME_BYTES`] or
/// [`MAX_AUTH_PASSWORD_BYTES`].
pub fn validate_os_credentials(username: &str, password: &str) -> Result<()> {
    if username.trim().is_empty() {
        bail!("OS username must not be empty");
    }
    if username.len() > MAX_AUTH_USERNAME_BYTES {
        bail!("OS username exceeds {MAX_AUTH_USERNAME_BYTES}-byte limit");
    }
    if username.contains(['\0', '\n', '\r']) {
        bail!("OS username contains forbidden control characters");
    }
    if password.is_empty() {
        bail!("OS password must not be empty");
    }
    if password.len() > MAX_AUTH_PASSWORD_BYTES {
        bail!("OS password exceeds {MAX_AUTH_PASSWORD_BYTES}-byte limit");
    }
    if password.contains(['\0', '\n', '\r']) {
        bail!("OS password contains forbidden control characters");
    }
    Ok(())
}

/// Splits a Windows username into `(domain, user)` for `LogonUserW`.
///
/// - `"DOMAIN\\user"` returns `Ok(("DOMAIN", "user"))`.
/// - Bare `"user"` returns `Ok((".", "user"))`.
/// - Empty or malformed inputs (such as `"\\user"`, `"DOMAIN\\"`, or multiple backslashes) return
///   `Err`.
pub fn split_windows_domain_user(username: &str) -> Result<(&str, &str)> {
    if username.trim().is_empty() {
        bail!("Windows username must not be empty");
    }
    if let Some((domain, user)) = username.split_once('\\') {
        if domain.trim().is_empty() || user.trim().is_empty() || user.contains('\\') {
            bail!("malformed Windows domain\\user credential");
        }
        Ok((domain, user))
    } else {
        Ok((".", username))
    }
}

/// Windows OS credential authenticator backed by `advapi32!LogonUserW`.
#[cfg(target_os = "windows")]
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32LogonAuthenticator;

#[cfg(target_os = "windows")]
impl OsAuthenticator for Win32LogonAuthenticator {
    fn verify(&self, username: &str, password: &str) -> Result<bool> {
        use anyhow::anyhow;
        use windows::Win32::Foundation::{
            CloseHandle, ERROR_ACCOUNT_DISABLED, ERROR_ACCOUNT_LOCKED_OUT,
            ERROR_ACCOUNT_RESTRICTION, ERROR_LOGON_FAILURE, HANDLE,
        };
        use windows::Win32::Security::{
            LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT, LogonUserW,
        };
        use windows::core::PCWSTR;
        use zeroize::Zeroizing;

        validate_os_credentials(username, password)?;
        let (domain, user) = split_windows_domain_user(username)?;

        let user_wide: Vec<u16> = user.encode_utf16().chain(std::iter::once(0)).collect();
        let domain_wide: Vec<u16> = domain.encode_utf16().chain(std::iter::once(0)).collect();
        let password_wide = Zeroizing::new(
            password
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>(),
        );

        let mut token = HANDLE::default();
        // SAFETY: `user_wide`, `domain_wide`, and `password_wide` are valid NUL-terminated UTF-16
        // buffers that remain live for the duration of `LogonUserW`, and `token` is a valid
        // writable out-pointer. `LogonUserW` is thread-safe.
        let result = unsafe {
            LogonUserW(
                PCWSTR::from_raw(user_wide.as_ptr()),
                PCWSTR::from_raw(domain_wide.as_ptr()),
                PCWSTR::from_raw(password_wide.as_ptr()),
                LOGON32_LOGON_NETWORK,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            )
        };
        drop(password_wide);

        match result {
            Ok(()) => {
                if !token.is_invalid() {
                    // SAFETY: `token` is a valid Windows token handle returned by `LogonUserW` and
                    // exclusively owned by this function.
                    let _ = unsafe { CloseHandle(token) };
                }
                Ok(true)
            }
            Err(err) => {
                let raw_hresult = err.code().0 as u32;
                let code = if (raw_hresult & 0xFFFF_0000) == 0x8007_0000 {
                    raw_hresult & 0xFFFF
                } else {
                    raw_hresult
                };
                if code == ERROR_LOGON_FAILURE.0
                    || code == ERROR_ACCOUNT_RESTRICTION.0
                    || code == ERROR_ACCOUNT_DISABLED.0
                    || code == ERROR_ACCOUNT_LOCKED_OUT.0
                {
                    Ok(false)
                } else {
                    Err(anyhow!("Windows LogonUserW failed with code {code}: {err}"))
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_pam {
    use std::ffi::{CStr, CString};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use anyhow::{Context, Result, anyhow, bail};
    use perigee_net::OsAuthenticator;
    use zeroize::Zeroizing;

    use super::validate_os_credentials;

    const PAM_SUCCESS: libc::c_int = 0;
    const PAM_PROMPT_ECHO_OFF: libc::c_int = 1;
    const PAM_ERROR_MSG: libc::c_int = 3;
    const PAM_TEXT_INFO: libc::c_int = 4;
    const PAM_CONV_ERR: libc::c_int = 19;
    const PAM_SILENT: libc::c_int = 0x8000;

    #[repr(C)]
    struct PamHandle {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct PamMessage {
        msg_style: libc::c_int,
        msg: *const libc::c_char,
    }

    #[repr(C)]
    struct PamResponse {
        resp: *mut libc::c_char,
        resp_retcode: libc::c_int,
    }

    type PamConvFn = unsafe extern "C" fn(
        num_msg: libc::c_int,
        msg: *mut *const PamMessage,
        resp: *mut *mut PamResponse,
        appdata_ptr: *mut libc::c_void,
    ) -> libc::c_int;

    #[repr(C)]
    struct PamConv {
        conv: Option<PamConvFn>,
        appdata_ptr: *mut libc::c_void,
    }

    type PamStartFn = unsafe extern "C" fn(
        service_name: *const libc::c_char,
        user: *const libc::c_char,
        pam_conversation: *const PamConv,
        pamh: *mut *mut PamHandle,
    ) -> libc::c_int;
    type PamAuthenticateFn =
        unsafe extern "C" fn(pamh: *mut PamHandle, flags: libc::c_int) -> libc::c_int;
    type PamAcctMgmtFn =
        unsafe extern "C" fn(pamh: *mut PamHandle, flags: libc::c_int) -> libc::c_int;
    type PamEndFn =
        unsafe extern "C" fn(pamh: *mut PamHandle, pam_status: libc::c_int) -> libc::c_int;

    struct PamLibrary {
        pam_start: PamStartFn,
        pam_authenticate: PamAuthenticateFn,
        pam_acct_mgmt: PamAcctMgmtFn,
        pam_end: PamEndFn,
    }

    struct PamHandleGuard<'a> {
        lib: &'a PamLibrary,
        handle: *mut PamHandle,
        last_status: libc::c_int,
    }

    impl Drop for PamHandleGuard<'_> {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` was initialized by `pam_start` and has not been ended yet;
                // `self.lib.pam_end` is a valid symbol resolved from `libpam.so.0`.
                unsafe {
                    (self.lib.pam_end)(self.handle, self.last_status);
                }
            }
        }
    }

    static PAM_LIBRARY: OnceLock<std::result::Result<PamLibrary, String>> = OnceLock::new();

    fn load_pam_library() -> Result<&'static PamLibrary> {
        let loaded = PAM_LIBRARY.get_or_init(|| {
            // SAFETY: `"libpam.so.0"` is a valid NUL-terminated C string literal; `dlopen` is
            // thread-safe on Linux glibc/musl and we intentionally keep the handle resident for the
            // process lifetime via `OnceLock`.
            let handle =
                unsafe { libc::dlopen(c"libpam.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if handle.is_null() {
                // SAFETY: `dlerror` returns a valid NUL-terminated error string or null.
                let err_ptr = unsafe { libc::dlerror() };
                let msg = if err_ptr.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    // SAFETY: `err_ptr` is non-null and NUL-terminated for this thread's dlerror.
                    unsafe { CStr::from_ptr(err_ptr) }
                        .to_string_lossy()
                        .into_owned()
                };
                return Err(format!("failed to dlopen libpam.so.0: {msg}"));
            }

            let resolve = |sym: &'static CStr| -> std::result::Result<*mut libc::c_void, String> {
                // SAFETY: `handle` is a valid `dlopen` handle and `sym` is a valid static C string.
                let ptr = unsafe { libc::dlsym(handle, sym.as_ptr()) };
                if ptr.is_null() {
                    Err(format!(
                        "missing symbol '{}' in libpam.so.0",
                        sym.to_string_lossy()
                    ))
                } else {
                    Ok(ptr)
                }
            };

            let pam_start_ptr = resolve(c"pam_start")?;
            let pam_authenticate_ptr = resolve(c"pam_authenticate")?;
            let pam_acct_mgmt_ptr = resolve(c"pam_acct_mgmt")?;
            let pam_end_ptr = resolve(c"pam_end")?;

            // SAFETY: Each resolved symbol matches the standard Linux-PAM C ABI signature from
            // `<security/pam_appl.h>`, and `libpam.so.0` remains loaded for the process lifetime.
            let lib = unsafe {
                PamLibrary {
                    pam_start: std::mem::transmute::<*mut libc::c_void, PamStartFn>(pam_start_ptr),
                    pam_authenticate: std::mem::transmute::<*mut libc::c_void, PamAuthenticateFn>(
                        pam_authenticate_ptr,
                    ),
                    pam_acct_mgmt: std::mem::transmute::<*mut libc::c_void, PamAcctMgmtFn>(
                        pam_acct_mgmt_ptr,
                    ),
                    pam_end: std::mem::transmute::<*mut libc::c_void, PamEndFn>(pam_end_ptr),
                }
            };
            Ok(lib)
        });

        loaded.as_ref().map_err(|msg| anyhow!("{msg}"))
    }

    /// Looks up `username` via `getpwnam_r` and returns `Ok(Some(uid))` if found, `Ok(None)` if
    /// the account does not exist.
    fn lookup_user_uid(username: &CStr) -> Result<Option<libc::uid_t>> {
        // SAFETY: `sysconf(_SC_GETPW_R_SIZE_MAX)` is a thread-safe query with no pointer inputs.
        let initial_len = match unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) } {
            n if n > 0 => (n as usize).clamp(1024, 65_536),
            _ => 16_384,
        };
        let mut buf_len = initial_len;

        loop {
            let mut buf = vec![0u8; buf_len];
            // SAFETY: `libc::passwd` is a plain-old-data C struct valid when zero-initialized.
            let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
            let mut result: *mut libc::passwd = std::ptr::null_mut();

            // SAFETY: `username` is a valid NUL-terminated C string, `pwd` and `result` are valid
            // writable pointers, and `buf` provides `buf_len` writable bytes for `getpwnam_r`.
            // `getpwnam_r` is reentrant and thread-safe.
            let rc = unsafe {
                libc::getpwnam_r(
                    username.as_ptr(),
                    &mut pwd,
                    buf.as_mut_ptr().cast::<libc::c_char>(),
                    buf.len(),
                    &mut result,
                )
            };

            if rc == 0 {
                return if result.is_null() {
                    Ok(None)
                } else {
                    Ok(Some(pwd.pw_uid))
                };
            }
            if rc == libc::ERANGE && buf_len < 1024 * 1024 {
                buf_len *= 2;
                continue;
            }
            if rc == libc::ENOENT || rc == libc::ESRCH {
                return Ok(None);
            }
            return Err(std::io::Error::from_raw_os_error(rc))
                .context("getpwnam_r failed while checking account UID");
        }
    }

    unsafe extern "C" fn pam_conversation_cb(
        num_msg: libc::c_int,
        msg: *mut *const PamMessage,
        resp: *mut *mut PamResponse,
        appdata_ptr: *mut libc::c_void,
    ) -> libc::c_int {
        if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
            return PAM_CONV_ERR;
        }
        let count = num_msg as usize;

        // SAFETY: `calloc` allocates a zero-initialized C heap array of `count` `PamResponse`
        // entries as required by the Linux-PAM conversation contract (PAM frees it with `free`).
        let resp_array = unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) }
            .cast::<PamResponse>();
        if resp_array.is_null() {
            return PAM_CONV_ERR;
        }

        // SAFETY: `appdata_ptr` was constructed from `&Zeroizing<Vec<u8>>` in
        // `PamAuthenticator::verify` and remains valid and immutable for the duration of the
        // synchronous PAM call.
        let password = unsafe { &*(appdata_ptr.cast::<Zeroizing<Vec<u8>>>()) };
        let pw_bytes = password.as_slice();

        let cleanup = |allocated: usize| {
            for idx in 0..allocated {
                // SAFETY: `idx < count` so `resp_array.add(idx)` is in bounds.
                let slot = unsafe { &mut *resp_array.add(idx) };
                if !slot.resp.is_null() {
                    // SAFETY: `slot.resp` was allocated with `malloc(pw_bytes.len())`.
                    unsafe {
                        std::ptr::write_bytes(slot.resp, 0, pw_bytes.len());
                        libc::free(slot.resp.cast::<libc::c_void>());
                    }
                    slot.resp = std::ptr::null_mut();
                }
            }
            // SAFETY: `resp_array` was allocated with `calloc` above and has not been handed to PAM.
            unsafe {
                libc::free(resp_array.cast::<libc::c_void>());
            }
        };

        for idx in 0..count {
            // SAFETY: Linux-PAM passes an array of `count` `PamMessage` pointers in `msg`.
            let msg_ptr = unsafe { *msg.add(idx) };
            if msg_ptr.is_null() {
                cleanup(idx);
                return PAM_CONV_ERR;
            }
            // SAFETY: `msg_ptr` is non-null and points to a valid `PamMessage` owned by PAM.
            let style = unsafe { (*msg_ptr).msg_style };
            match style {
                PAM_PROMPT_ECHO_OFF => {
                    // SAFETY: `malloc` allocates a C-heap buffer that PAM takes ownership of and
                    // frees with `free()`.
                    let dup = unsafe { libc::malloc(pw_bytes.len()) }.cast::<libc::c_char>();
                    if dup.is_null() {
                        cleanup(idx);
                        return PAM_CONV_ERR;
                    }
                    // SAFETY: `dup` is non-null with capacity `pw_bytes.len()`, non-overlapping
                    // with `pw_bytes`, and `resp_array.add(idx)` is in bounds.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            pw_bytes.as_ptr().cast::<libc::c_char>(),
                            dup,
                            pw_bytes.len(),
                        );
                        (*resp_array.add(idx)).resp = dup;
                        (*resp_array.add(idx)).resp_retcode = 0;
                    }
                }
                PAM_ERROR_MSG | PAM_TEXT_INFO => {
                    // Zero-initialized by `calloc`; no response string required.
                }
                _ => {
                    cleanup(idx);
                    return PAM_CONV_ERR;
                }
            }
        }

        // SAFETY: `resp` is a non-null out-pointer provided by PAM.
        unsafe {
            *resp = resp_array;
        }
        PAM_SUCCESS
    }

    /// Linux PAM credential authenticator loaded dynamically from `libpam.so.0`.
    ///
    /// Rejects `uid == 0` root accounts before invoking PAM and zeroizes password buffers on drop.
    #[derive(Debug, Default, Clone, Copy)]
    pub struct PamAuthenticator;

    impl OsAuthenticator for PamAuthenticator {
        fn verify(&self, username: &str, password: &str) -> Result<bool> {
            validate_os_credentials(username, password)?;
            if username == "root" {
                return Ok(false);
            }

            let user_c = CString::new(username).context("OS username contains interior NUL")?;
            match lookup_user_uid(&user_c)? {
                Some(0) | None => return Ok(false),
                Some(_) => {}
            }

            let lib = load_pam_library()?;
            let mut pw_vec = Vec::with_capacity(password.len() + 1);
            pw_vec.extend_from_slice(password.as_bytes());
            pw_vec.push(0);
            let password_buf = Zeroizing::new(pw_vec);

            let service = if Path::new("/etc/pam.d/perigee").is_file() {
                c"perigee"
            } else {
                c"login"
            };

            let conv = PamConv {
                conv: Some(pam_conversation_cb),
                appdata_ptr: (&password_buf as *const Zeroizing<Vec<u8>>)
                    .cast_mut()
                    .cast::<libc::c_void>(),
            };

            let mut handle: *mut PamHandle = std::ptr::null_mut();
            // SAFETY: `service` and `user_c` are valid NUL-terminated C strings, `conv` points to
            // a live `PamConv` whose `appdata_ptr` outlives the entire PAM transaction, and
            // `handle` is a valid writable out-pointer.
            let start_rc =
                unsafe { (lib.pam_start)(service.as_ptr(), user_c.as_ptr(), &conv, &mut handle) };
            if start_rc != PAM_SUCCESS || handle.is_null() {
                bail!("pam_start failed with status {start_rc}");
            }

            let mut guard = PamHandleGuard {
                lib,
                handle,
                last_status: start_rc,
            };

            // SAFETY: `guard.handle` is a valid PAM handle returned by `pam_start` and `conv`
            // (including `password_buf`) remains live throughout `pam_authenticate`.
            let auth_rc = unsafe { (lib.pam_authenticate)(guard.handle, PAM_SILENT) };
            guard.last_status = auth_rc;
            if auth_rc != PAM_SUCCESS {
                drop(guard);
                drop(password_buf);
                return Ok(false);
            }

            // SAFETY: `guard.handle` is a valid authenticated PAM handle.
            let acct_rc = unsafe { (lib.pam_acct_mgmt)(guard.handle, PAM_SILENT) };
            guard.last_status = acct_rc;
            drop(guard);
            drop(password_buf);

            Ok(acct_rc == PAM_SUCCESS)
        }
    }

    /// Linux OS credential authenticator that delegates verification to `capture-broker` over its
    /// Unix domain socket (`AUTH` RPC).
    #[derive(Debug, Clone)]
    pub struct LinuxBrokerOsAuthenticator {
        socket_path: PathBuf,
    }

    impl LinuxBrokerOsAuthenticator {
        /// Creates a broker-backed OS authenticator targeting `socket_path`.
        pub fn new(socket_path: PathBuf) -> Self {
            Self { socket_path }
        }

        /// Returns the Unix domain socket path of the backing `capture-broker`.
        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }
    }

    impl OsAuthenticator for LinuxBrokerOsAuthenticator {
        fn verify(&self, username: &str, password: &str) -> Result<bool> {
            crate::backends::broker::request_broker_auth(&self.socket_path, username, password)
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_pam::{LinuxBrokerOsAuthenticator, PamAuthenticator};

/// Returns the default platform [`OsAuthenticator`] for host OS-login enrollment.
///
/// - Windows: [`Win32LogonAuthenticator`] (`LogonUserW`).
/// - Linux: [`LinuxBrokerOsAuthenticator`] when `broker_socket` is provided, otherwise
///   [`PamAuthenticator`] (`libpam.so.0`).
/// - Other platforms (macOS): `None` (OS-login enrollment disabled).
pub fn default_os_authenticator(broker_socket: Option<&Path>) -> Option<Arc<dyn OsAuthenticator>> {
    #[cfg(target_os = "windows")]
    {
        let _ = broker_socket;
        Some(Arc::new(Win32LogonAuthenticator))
    }
    #[cfg(target_os = "linux")]
    {
        match broker_socket {
            Some(path) => Some(Arc::new(LinuxBrokerOsAuthenticator::new(
                path.to_path_buf(),
            ))),
            None => Some(Arc::new(PamAuthenticator)),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = broker_socket;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_os_credential_validation_and_windows_domain_split() {
        assert!(validate_os_credentials("testuser", "s3cr3t-pass").is_ok());
        assert!(
            validate_os_credentials(
                &"a".repeat(MAX_AUTH_USERNAME_BYTES),
                &"p".repeat(MAX_AUTH_PASSWORD_BYTES),
            )
            .is_ok()
        );

        // Empty / whitespace-only username and empty password
        assert!(validate_os_credentials("", "secret").is_err());
        assert!(validate_os_credentials("   \t ", "secret").is_err());
        assert!(validate_os_credentials("testuser", "").is_err());

        // Embedded NUL and line-break control characters
        assert!(validate_os_credentials("test\0user", "secret").is_err());
        assert!(validate_os_credentials("test\nuser", "secret").is_err());
        assert!(validate_os_credentials("test\ruser", "secret").is_err());
        assert!(validate_os_credentials("testuser", "sec\0ret").is_err());
        assert!(validate_os_credentials("testuser", "sec\nret").is_err());
        assert!(validate_os_credentials("testuser", "sec\rret").is_err());

        // Oversized fields
        assert!(
            validate_os_credentials(&"a".repeat(MAX_AUTH_USERNAME_BYTES + 1), "secret").is_err()
        );
        assert!(
            validate_os_credentials("testuser", &"p".repeat(MAX_AUTH_PASSWORD_BYTES + 1)).is_err()
        );

        // Windows DOMAIN\user splitting
        assert_eq!(
            split_windows_domain_user("CORP\\testuser").expect("domain\\user should split"),
            ("CORP", "testuser")
        );
        assert_eq!(
            split_windows_domain_user("testuser").expect("bare user should default domain to '.'"),
            (".", "testuser")
        );
        assert!(split_windows_domain_user("\\testuser").is_err());
        assert!(split_windows_domain_user("CORP\\").is_err());
        assert!(split_windows_domain_user("\\").is_err());
        assert!(split_windows_domain_user("CORP\\SUB\\testuser").is_err());
        assert!(split_windows_domain_user("").is_err());
        assert!(split_windows_domain_user("   ").is_err());
    }
}
