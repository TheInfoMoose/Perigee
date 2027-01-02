use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use russh::keys::{HashAlg, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Config, Handler, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Pty};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use zeroize::{Zeroize, Zeroizing};

use crate::LinkError;
use crate::data::DataPlane;
use crate::pake::PakeServerState;
use crate::paths::{Access, SharePolicy};
use crate::protocol::{
    EntryInfo, Request, Response, ShareRootInfo, VolumeEntry, read_frame, write_frame,
};
use crate::trust::{
    MemoryTrustStore, OsEnrollError, PairingHandler, PakeAuthError, TrustStore, parse_public_key,
};

pub struct LinkServer {
    host_key: Option<PrivateKey>,
    trust: Option<Arc<dyn TrustStore>>,
    shares: Arc<RwLock<SharePolicy>>,
    bind_addr: Option<SocketAddr>,
    pairing_only: bool,
    pairing_handler: Option<Arc<dyn PairingHandler>>,
}

impl Default for LinkServer {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkServer {
    pub fn new() -> Self {
        Self {
            host_key: None,
            trust: None,
            shares: Arc::new(RwLock::new(SharePolicy::new())),
            bind_addr: None,
            pairing_only: false,
            pairing_handler: None,
        }
    }

    pub fn builder() -> Self {
        Self::new()
    }

    pub fn host_key(mut self, key: PrivateKey) -> Self {
        self.host_key = Some(key);
        self
    }

    pub fn trust(mut self, trust: Arc<dyn TrustStore>) -> Self {
        self.trust = Some(trust);
        self
    }

    pub fn shares(mut self, shares: Arc<RwLock<SharePolicy>>) -> Self {
        self.shares = shares;
        self
    }

    pub fn bind(mut self, addr: SocketAddr) -> Self {
        self.bind_addr = Some(addr);
        self
    }

    pub fn pairing_only(mut self, enabled: bool) -> Self {
        self.pairing_only = enabled;
        self
    }

    pub fn pairing_handler(mut self, handler: Arc<dyn PairingHandler>) -> Self {
        self.pairing_handler = Some(handler);
        self
    }

    pub async fn serve(self) -> Result<(), LinkError> {
        let addr = self
            .bind_addr
            .ok_or_else(|| LinkError::Protocol("missing bind address".to_string()))?;
        let listener = TcpListener::bind(addr).await?;
        self.serve_on(listener).await
    }

    pub async fn serve_on(self, listener: TcpListener) -> Result<(), LinkError> {
        let host_key = self
            .host_key
            .ok_or_else(|| LinkError::Protocol("missing host key".to_string()))?;
        let host_pubkey = host_key.public_key().clone();
        let trust: Arc<dyn TrustStore> = match self.trust {
            Some(t) => t,
            None if self.pairing_only => Arc::new(MemoryTrustStore::new()),
            None => return Err(LinkError::Protocol("missing trust store".to_string())),
        };
        let shares = self.shares;
        let pairing_handler = self.pairing_handler;
        let data = if self.pairing_only {
            None
        } else {
            let quic_addr = self.bind_addr.unwrap_or(listener.local_addr()?);
            Some(DataPlane::bind(quic_addr)?)
        };

        let config = Arc::new(Config {
            keys: vec![host_key],
            inactivity_timeout: Some(Duration::from_secs(300)),
            auth_rejection_time: Duration::from_secs(1),
            max_auth_attempts: 3,
            ..Default::default()
        });

        loop {
            let (socket, _peer_addr) = listener.accept().await?;
            let config = Arc::clone(&config);
            let handler = ClientSessionHandler {
                host_pubkey: host_pubkey.clone(),
                trust: Arc::clone(&trust),
                shares: Arc::clone(&shares),
                data: data.clone(),
                pairing_handler: pairing_handler.clone(),
                peer_fp: None,
                mode: SessionMode::Unauthenticated,
                channels: HashMap::new(),
            };
            tokio::spawn(async move {
                if let Ok(session) = russh::server::run_stream(config, socket, handler).await {
                    let _ = session.await;
                }
            });
        }
    }
}

pub struct RequestContext {
    pub trust: Arc<dyn TrustStore>,
    pub shares: Arc<RwLock<SharePolicy>>,
    pub(crate) data: Option<Arc<DataPlane>>,
    pub peer_fp: Option<String>,
    pub pairing_only: bool,
}

pub fn handle_request(ctx: &RequestContext, req: Request) -> Response {
    if ctx.pairing_only {
        return match req {
            Request::Pair {
                client_pubkey,
                label,
            } => match parse_public_key(&client_pubkey) {
                Ok(pk) => {
                    ctx.trust.add(&pk, &label);
                    Response::Paired
                }
                Err(e) => Response::Error {
                    code: "invalid_key".to_string(),
                    message: e,
                },
            },
            _ => Response::Error {
                code: "pairing_only".to_string(),
                message: "session is restricted to pairing".to_string(),
            },
        };
    }

    let Some(peer_fp) = ctx.peer_fp.as_deref() else {
        return Response::Error {
            code: "unauthenticated".to_string(),
            message: "session has no authenticated peer fingerprint".to_string(),
        };
    };

    match req {
        Request::Pair { .. }
        | Request::PakeStart { .. }
        | Request::PakeFinish { .. }
        | Request::EnrollOsLogin { .. } => Response::Error {
            code: "already_paired".to_string(),
            message: "session is already authenticated with a public key".to_string(),
        },
        Request::Roots => {
            let Ok(policy) = ctx.shares.read() else {
                return Response::Error {
                    code: "internal".to_string(),
                    message: "share policy lock poisoned".to_string(),
                };
            };
            let roots = policy
                .roots_for(peer_fp)
                .iter()
                .map(|r| ShareRootInfo {
                    id: r.id.clone(),
                    read: r.read,
                    write: r.write,
                })
                .collect();
            Response::Roots { roots }
        }
        Request::List { root_id, rel_path } => {
            let resolved = match resolve_with_policy(
                &ctx.shares,
                peer_fp,
                &root_id,
                &rel_path,
                Access::Read,
            ) {
                Ok(p) => p,
                Err(resp) => return resp,
            };
            match list_entries(&resolved) {
                Ok(entries) => Response::List { entries },
                Err(e) => io_error_response(e),
            }
        }
        Request::Stat { root_id, rel_path } => {
            let resolved = match resolve_with_policy(
                &ctx.shares,
                peer_fp,
                &root_id,
                &rel_path,
                Access::Read,
            ) {
                Ok(p) => p,
                Err(resp) => return resp,
            };
            match fs::metadata(&resolved) {
                Ok(meta) => {
                    let name = resolved
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| root_id.clone());
                    let is_dir = meta.is_dir();
                    let size = if is_dir { 0 } else { meta.len() };
                    Response::Stat {
                        entry: EntryInfo { name, is_dir, size },
                    }
                }
                Err(e) => io_error_response(e),
            }
        }
        Request::Hash { root_id, rel_path } => {
            let resolved = match resolve_with_policy(
                &ctx.shares,
                peer_fp,
                &root_id,
                &rel_path,
                Access::Read,
            ) {
                Ok(p) => p,
                Err(resp) => return resp,
            };
            match File::open(&resolved).and_then(compute_sha256_stream) {
                Ok(sha256) => Response::Hash { sha256 },
                Err(e) => io_error_response(e),
            }
        }
        Request::Exists { root_id, rel_path } => {
            let resolved = match resolve_with_policy(
                &ctx.shares,
                peer_fp,
                &root_id,
                &rel_path,
                Access::Read,
            ) {
                Ok(p) => p,
                Err(resp) => return resp,
            };
            let exists = fs::metadata(&resolved).is_ok();
            Response::Exists { exists }
        }
        Request::Mkdir { root_id, rel_path } => {
            let resolved =
                match resolve_with_policy(&ctx.shares, peer_fp, &root_id, &rel_path, Access::Write)
                {
                    Ok(p) => p,
                    Err(resp) => return resp,
                };
            match fs::create_dir_all(&resolved) {
                Ok(()) => Response::Ok,
                Err(e) => io_error_response(e),
            }
        }
        Request::Volumes => match perigee_snapshots::list_local_volumes() {
            Ok(vols) => {
                let volumes = vols
                    .into_iter()
                    .map(|v| VolumeEntry {
                        mount_point: v.mount_point.to_string_lossy().to_string(),
                        label: v.label,
                        total_bytes: v.total_bytes,
                        available_bytes: v.available_bytes,
                    })
                    .collect();
                Response::Volumes { volumes }
            }
            Err(e) => Response::Error {
                code: "volumes".to_string(),
                message: e.to_string(),
            },
        },
        Request::DiskFree { root_id } => {
            let resolved =
                match resolve_with_policy(&ctx.shares, peer_fp, &root_id, "", Access::Read) {
                    Ok(p) => p,
                    Err(resp) => return resp,
                };
            match disk_free_for_path(&resolved) {
                Some(available_bytes) => Response::DiskFree { available_bytes },
                None => Response::Error {
                    code: "disk_free".to_string(),
                    message: "unable to determine available disk space".to_string(),
                },
            }
        }
        Request::BeginUpload {
            root_id,
            rel_path,
            offset,
            len,
        } => {
            let resolved =
                match resolve_with_policy(&ctx.shares, peer_fp, &root_id, &rel_path, Access::Write)
                {
                    Ok(p) => p,
                    Err(resp) => return resp,
                };
            let Some(data) = ctx.data.as_ref() else {
                return Response::Error {
                    code: "unimplemented".to_string(),
                    message: "QUIC data plane is not available".to_string(),
                };
            };
            match data.issue(peer_fp, resolved, offset, len) {
                Ok(grant) => Response::UploadGrant { grant },
                Err(e) => Response::Error {
                    code: "upload_grant".to_string(),
                    message: e.to_string(),
                },
            }
        }
    }
}

fn resolve_with_policy(
    shares: &Arc<RwLock<SharePolicy>>,
    peer_fp: &str,
    root_id: &str,
    rel_path: &str,
    access: Access,
) -> Result<std::path::PathBuf, Response> {
    let Ok(policy) = shares.read() else {
        return Err(Response::Error {
            code: "internal".to_string(),
            message: "share policy lock poisoned".to_string(),
        });
    };
    policy
        .resolve(peer_fp, root_id, rel_path, access)
        .map_err(|e| match e {
            LinkError::Path(msg) => Response::Error {
                code: "path".to_string(),
                message: msg,
            },
            other => Response::Error {
                code: "error".to_string(),
                message: other.to_string(),
            },
        })
}

fn io_error_response(e: io::Error) -> Response {
    let code = match e.kind() {
        io::ErrorKind::NotFound => "not_found",
        io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "io",
    };
    Response::Error {
        code: code.to_string(),
        message: e.to_string(),
    }
}

fn list_entries(dir: &Path) -> io::Result<Vec<EntryInfo>> {
    let rd = fs::read_dir(dir)?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() || name == "." || name == ".." || name.starts_with('.') {
            continue;
        }
        let path_buf = entry.path();
        let meta = entry.metadata().or_else(|_| fs::metadata(&path_buf));
        let (is_dir, size) = match meta {
            Ok(m) => {
                let d = m.is_dir();
                (d, if d { 0 } else { m.len() })
            }
            Err(_) => {
                let d = path_buf.is_dir();
                (d, 0)
            }
        };

        let info = EntryInfo { name, is_dir, size };
        if is_dir {
            dirs.push(info);
        } else {
            files.push(info);
        }
    }

    dirs.sort_by_key(|a| a.name.to_lowercase());
    files.sort_by_key(|a| a.name.to_lowercase());
    dirs.extend(files);
    Ok(dirs)
}

fn compute_sha256_stream<R: Read>(mut reader: R) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let digest = hasher.finalize();
    let mut hex_str = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex_str, "{b:02x}");
    }
    Ok(hex_str)
}

fn disk_free_for_path(path: &Path) -> Option<u64> {
    let mut cur = path;
    let dir = loop {
        if cur.is_dir() {
            break cur;
        }
        cur = cur.parent()?;
    };
    let vols = perigee_snapshots::list_local_volumes().ok()?;
    let mount_point = perigee_snapshots::resolve_owning_volume(dir, &vols)?;
    vols.into_iter()
        .find(|v| v.mount_point == mount_point)
        .map(|v| v.available_bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionMode {
    Unauthenticated,
    Authenticated,
    LegacyPairing,
    PakePairing,
    OsEnrollment,
}

struct PendingPakeChallenge {
    ticket_id: String,
    state: PakeServerState,
    client_key: PublicKey,
    label: String,
}

fn map_pake_auth_error(err: PakeAuthError) -> Response {
    let code = match &err {
        PakeAuthError::NoActiveTicket => "no_active_ticket",
        PakeAuthError::RateLimited => "rate_limited",
        PakeAuthError::InvalidProof => "auth_failed",
        PakeAuthError::Storage(_) => "storage_error",
    };
    Response::Error {
        code: code.to_string(),
        message: err.to_string(),
    }
}

fn map_os_enroll_error(err: OsEnrollError) -> Response {
    let code = match &err {
        OsEnrollError::Disabled => "disabled",
        OsEnrollError::RateLimited => "rate_limited",
        OsEnrollError::InvalidCredentials => "auth_failed",
        OsEnrollError::Storage(_) => "storage_error",
    };
    Response::Error {
        code: code.to_string(),
        message: err.to_string(),
    }
}

async fn run_pake_pairing_loop(
    mut stream: russh::ChannelStream<Msg>,
    host_pubkey: PublicKey,
    handler: Arc<dyn PairingHandler>,
) {
    let Some(host_ed25519) = host_pubkey.key_data().ed25519().map(|k| k.0) else {
        let _ = write_frame(
            &mut stream,
            &Response::Error {
                code: "internal".to_string(),
                message: "host key is not Ed25519".to_string(),
            },
        )
        .await;
        return;
    };
    let Ok(host_pubkey_openssh) = host_pubkey.to_openssh() else {
        let _ = write_frame(
            &mut stream,
            &Response::Error {
                code: "internal".to_string(),
                message: "failed to encode host public key".to_string(),
            },
        )
        .await;
        return;
    };

    let mut pending: Option<PendingPakeChallenge> = None;
    let mut completed = false;

    loop {
        let req = match read_frame::<_, Request>(&mut stream).await {
            Ok(r) => r,
            Err(LinkError::Io(ref e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(LinkError::Protocol(msg)) => {
                let err_resp = Response::Error {
                    code: "protocol".to_string(),
                    message: msg,
                };
                let _ = write_frame(&mut stream, &err_resp).await;
                break;
            }
            Err(_) => break,
        };

        let resp = match req {
            Request::PakeStart {
                share_a,
                client_pubkey,
                label,
            } => {
                if pending.is_some() || completed {
                    Response::Error {
                        code: "protocol".to_string(),
                        message: "PAKE exchange already active or completed".to_string(),
                    }
                } else {
                    match parse_public_key(&client_pubkey) {
                        Ok(client_pk) => match client_pk.key_data().ed25519().map(|k| k.0) {
                            Some(client_ed25519) => {
                                let h = Arc::clone(&handler);
                                match tokio::task::spawn_blocking(move || h.active_pake_ticket())
                                    .await
                                {
                                    Ok(Ok(ticket)) => match PakeServerState::respond(
                                        &ticket.w_bytes,
                                        client_ed25519,
                                        host_ed25519,
                                        &share_a,
                                    ) {
                                        Ok((server_state, share_b, confirm_b)) => {
                                            pending = Some(PendingPakeChallenge {
                                                ticket_id: ticket.ticket_id,
                                                state: server_state,
                                                client_key: client_pk,
                                                label,
                                            });
                                            Response::PakeChallenge {
                                                share_b,
                                                confirm_b,
                                                host_pubkey: host_pubkey_openssh.clone(),
                                            }
                                        }
                                        Err(e) => {
                                            let h_fail = Arc::clone(&handler);
                                            let tid = ticket.ticket_id;
                                            let _ = tokio::task::spawn_blocking(move || {
                                                h_fail.record_pake_failure(&tid);
                                            })
                                            .await;
                                            Response::Error {
                                                code: "auth_failed".to_string(),
                                                message: e.to_string(),
                                            }
                                        }
                                    },
                                    Ok(Err(err)) => map_pake_auth_error(err),
                                    Err(e) => Response::Error {
                                        code: "internal".to_string(),
                                        message: e.to_string(),
                                    },
                                }
                            }
                            None => Response::Error {
                                code: "invalid_key".to_string(),
                                message: "client public key must be Ed25519".to_string(),
                            },
                        },
                        Err(e) => Response::Error {
                            code: "invalid_key".to_string(),
                            message: e,
                        },
                    }
                }
            }
            Request::PakeFinish { confirm_a } => match pending.take() {
                Some(challenge) => match challenge.state.verify(&confirm_a) {
                    Ok(()) => {
                        let h = Arc::clone(&handler);
                        let tid = challenge.ticket_id;
                        let client_key = challenge.client_key;
                        let label = challenge.label;
                        match tokio::task::spawn_blocking(move || {
                            h.consume_pake_and_trust(&tid, &client_key, &label)
                        })
                        .await
                        {
                            Ok(Ok(())) => {
                                completed = true;
                                Response::Enrolled {
                                    host_pubkey: host_pubkey_openssh.clone(),
                                }
                            }
                            Ok(Err(err)) => map_pake_auth_error(err),
                            Err(e) => Response::Error {
                                code: "internal".to_string(),
                                message: e.to_string(),
                            },
                        }
                    }
                    Err(e) => {
                        let h_fail = Arc::clone(&handler);
                        let tid = challenge.ticket_id;
                        let _ = tokio::task::spawn_blocking(move || {
                            h_fail.record_pake_failure(&tid);
                        })
                        .await;
                        Response::Error {
                            code: "auth_failed".to_string(),
                            message: e.to_string(),
                        }
                    }
                },
                None => Response::Error {
                    code: "protocol".to_string(),
                    message: "no pending PAKE challenge for session".to_string(),
                },
            },
            _ => Response::Error {
                code: "pairing_only".to_string(),
                message: "session is restricted to PAKE pairing".to_string(),
            },
        };

        if write_frame(&mut stream, &resp).await.is_err() {
            break;
        }
    }

    // If the client disconnected after PakeStart without completing PakeFinish
    // (for example, because confirm_b mismatched due to a wrong 6-digit code),
    // count it as a failed PAKE attempt so rate limits cannot be bypassed.
    if let Some(abandoned) = pending.take() {
        let h_fail = Arc::clone(&handler);
        let tid = abandoned.ticket_id;
        let _ = tokio::task::spawn_blocking(move || {
            h_fail.record_pake_failure(&tid);
        })
        .await;
    }
}

async fn run_os_enrollment_loop(
    mut stream: russh::ChannelStream<Msg>,
    host_pubkey: PublicKey,
    handler: Arc<dyn PairingHandler>,
) {
    let Ok(host_pubkey_openssh) = host_pubkey.to_openssh() else {
        let _ = write_frame(
            &mut stream,
            &Response::Error {
                code: "internal".to_string(),
                message: "failed to encode host public key".to_string(),
            },
        )
        .await;
        return;
    };

    let mut attempted = false;

    loop {
        let req = match read_frame::<_, Request>(&mut stream).await {
            Ok(r) => r,
            Err(LinkError::Io(ref e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(LinkError::Protocol(msg)) => {
                let err_resp = Response::Error {
                    code: "protocol".to_string(),
                    message: msg,
                };
                let _ = write_frame(&mut stream, &err_resp).await;
                break;
            }
            Err(_) => break,
        };

        let resp = match req {
            Request::EnrollOsLogin {
                username,
                mut password,
                client_pubkey,
                label,
            } => {
                if attempted {
                    password.zeroize();
                    Response::Error {
                        code: "pairing_only".to_string(),
                        message: "OS-login enrollment session allows only a single attempt"
                            .to_string(),
                    }
                } else {
                    attempted = true;
                    match parse_public_key(&client_pubkey) {
                        Ok(client_pk) if client_pk.key_data().ed25519().is_some() => {
                            let h = Arc::clone(&handler);
                            let mut secret_pw = Zeroizing::new(password);
                            match tokio::task::spawn_blocking(move || {
                                let res =
                                    h.enroll_os_login(&username, &secret_pw, &client_pk, &label);
                                secret_pw.zeroize();
                                res
                            })
                            .await
                            {
                                Ok(Ok(())) => Response::Enrolled {
                                    host_pubkey: host_pubkey_openssh.clone(),
                                },
                                Ok(Err(err)) => map_os_enroll_error(err),
                                Err(e) => Response::Error {
                                    code: "internal".to_string(),
                                    message: e.to_string(),
                                },
                            }
                        }
                        Ok(_) => {
                            password.zeroize();
                            Response::Error {
                                code: "invalid_key".to_string(),
                                message: "client public key must be Ed25519".to_string(),
                            }
                        }
                        Err(e) => {
                            password.zeroize();
                            Response::Error {
                                code: "invalid_key".to_string(),
                                message: e,
                            }
                        }
                    }
                }
            }
            _ => Response::Error {
                code: "pairing_only".to_string(),
                message: "session is restricted to OS-login enrollment".to_string(),
            },
        };

        if write_frame(&mut stream, &resp).await.is_err() {
            break;
        }
    }
}

struct ClientSessionHandler {
    host_pubkey: PublicKey,
    trust: Arc<dyn TrustStore>,
    shares: Arc<RwLock<SharePolicy>>,
    data: Option<Arc<DataPlane>>,
    pairing_handler: Option<Arc<dyn PairingHandler>>,
    peer_fp: Option<String>,
    mode: SessionMode,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl Handler for ClientSessionHandler {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        if self.pairing_handler.is_none() {
            return Ok(Auth::reject());
        }
        match user {
            "pair-pake" => {
                self.mode = SessionMode::PakePairing;
                self.peer_fp = None;
                Ok(Auth::Accept)
            }
            "enroll" => {
                self.mode = SessionMode::OsEnrollment;
                self.peer_fp = None;
                Ok(Auth::Accept)
            }
            _ => Ok(Auth::reject()),
        }
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        public_key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let public_key = public_key.public_key;
        if self.trust.is_trusted(public_key) {
            let fp = public_key.fingerprint(HashAlg::Sha256).to_string();
            self.peer_fp = Some(fp);
            self.mode = SessionMode::Authenticated;
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == "pair" && self.trust.consume_pair_secret(password) {
            self.mode = SessionMode::LegacyPairing;
            self.peer_fp = None;
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        let _ = session.channel_failure(channel);
        let _ = session.close(channel);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        let _ = session.channel_failure(channel);
        let _ = session.close(channel);
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        let _ = session.channel_failure(channel);
        let _ = session.close(channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "perigee-control/1" {
            self.channels.remove(&channel);
            let _ = session.channel_failure(channel);
            let _ = session.close(channel);
            return Ok(());
        }

        let Some(chan) = self.channels.remove(&channel) else {
            let _ = session.channel_failure(channel);
            let _ = session.close(channel);
            return Ok(());
        };

        match self.mode {
            SessionMode::PakePairing => {
                let Some(handler) = self.pairing_handler.clone() else {
                    let _ = session.channel_failure(channel);
                    let _ = session.close(channel);
                    return Ok(());
                };
                let _ = session.channel_success(channel);
                let host_pubkey = self.host_pubkey.clone();
                tokio::spawn(async move {
                    run_pake_pairing_loop(chan.into_stream(), host_pubkey, handler).await;
                });
                return Ok(());
            }
            SessionMode::OsEnrollment => {
                let Some(handler) = self.pairing_handler.clone() else {
                    let _ = session.channel_failure(channel);
                    let _ = session.close(channel);
                    return Ok(());
                };
                let _ = session.channel_success(channel);
                let host_pubkey = self.host_pubkey.clone();
                tokio::spawn(async move {
                    run_os_enrollment_loop(chan.into_stream(), host_pubkey, handler).await;
                });
                return Ok(());
            }
            SessionMode::Unauthenticated => {
                let _ = session.channel_failure(channel);
                let _ = session.close(channel);
                return Ok(());
            }
            SessionMode::Authenticated | SessionMode::LegacyPairing => {}
        }

        let _ = session.channel_success(channel);

        let ctx = Arc::new(RequestContext {
            trust: Arc::clone(&self.trust),
            shares: Arc::clone(&self.shares),
            data: self.data.clone(),
            peer_fp: self.peer_fp.clone(),
            pairing_only: self.mode == SessionMode::LegacyPairing,
        });

        tokio::spawn(async move {
            let mut stream = chan.into_stream();
            loop {
                let req = match read_frame::<_, Request>(&mut stream).await {
                    Ok(r) => r,
                    Err(LinkError::Io(ref e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        break;
                    }
                    Err(LinkError::Protocol(msg)) => {
                        let err_resp = Response::Error {
                            code: "protocol".to_string(),
                            message: msg,
                        };
                        let _ = write_frame(&mut stream, &err_resp).await;
                        break;
                    }
                    Err(_) => break,
                };

                let ctx_clone = Arc::clone(&ctx);
                let resp = match tokio::task::spawn_blocking(move || {
                    handle_request(&ctx_clone, req)
                })
                .await
                {
                    Ok(r) => r,
                    Err(e) => Response::Error {
                        code: "internal".to_string(),
                        message: e.to_string(),
                    },
                };

                if write_frame(&mut stream, &resp).await.is_err() {
                    break;
                }
            }
        });

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ShareRoot;
    use crate::trust::MemoryTrustStore;

    const TEST_FP: &str = "SHA256:testpeer";

    fn make_ctx(root_path: &Path, pairing_only: bool) -> (RequestContext, Arc<MemoryTrustStore>) {
        let trust = Arc::new(MemoryTrustStore::new());
        let mut policy = SharePolicy::new();
        policy.grant(
            TEST_FP,
            ShareRoot {
                id: "share".to_string(),
                path: root_path.to_path_buf(),
                read: true,
                write: true,
            },
        );
        let ctx = RequestContext {
            trust: trust.clone(),
            shares: Arc::new(RwLock::new(policy)),
            data: None,
            peer_fp: if pairing_only {
                None
            } else {
                Some(TEST_FP.to_string())
            },
            pairing_only,
        };
        (ctx, trust)
    }

    #[test]
    fn pairing_only_session_rejects_list_and_accepts_pair() {
        let tmp = tempfile::tempdir().unwrap();
        let (ctx, trust) = make_ctx(tmp.path(), true);

        let resp = handle_request(
            &ctx,
            Request::List {
                root_id: "share".to_string(),
                rel_path: String::new(),
            },
        );
        assert!(matches!(resp, Response::Error { .. }));

        let client_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .unwrap()
            .public_key()
            .clone();
        let openssh = client_key.to_openssh().unwrap();

        let pair_resp = handle_request(
            &ctx,
            Request::Pair {
                client_pubkey: openssh,
                label: "testuser".to_string(),
            },
        );
        assert_eq!(pair_resp, Response::Paired);
        assert!(trust.is_trusted(&client_key));
    }

    #[test]
    fn list_through_granted_root_returns_entries() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("subdir")).unwrap();
        fs::write(tmp.path().join("hello.txt"), b"world").unwrap();
        fs::write(tmp.path().join(".hidden"), b"secret").unwrap();

        let (ctx, _) = make_ctx(tmp.path(), false);

        let resp = handle_request(
            &ctx,
            Request::List {
                root_id: "share".to_string(),
                rel_path: String::new(),
            },
        );
        assert_eq!(
            resp,
            Response::List {
                entries: vec![
                    EntryInfo {
                        name: "subdir".to_string(),
                        is_dir: true,
                        size: 0,
                    },
                    EntryInfo {
                        name: "hello.txt".to_string(),
                        is_dir: false,
                        size: 5,
                    },
                ],
            }
        );
    }

    #[test]
    fn list_of_parent_traversal_returns_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (ctx, _) = make_ctx(tmp.path(), false);

        let resp = handle_request(
            &ctx,
            Request::List {
                root_id: "share".to_string(),
                rel_path: "../".to_string(),
            },
        );
        assert!(matches!(resp, Response::Error { .. }));
    }

    #[test]
    fn hash_of_file_returns_expected_sha256() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("hello.txt"), b"hello world").unwrap();

        let (ctx, _) = make_ctx(tmp.path(), false);

        let resp = handle_request(
            &ctx,
            Request::Hash {
                root_id: "share".to_string(),
                rel_path: "hello.txt".to_string(),
            },
        );
        assert_eq!(
            resp,
            Response::Hash {
                sha256: "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
                    .to_string(),
            }
        );
    }

    #[tokio::test]
    async fn begin_upload_issues_grant_and_respects_policy() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ctx, _) = make_ctx(tmp.path(), false);
        let plane = DataPlane::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let expected_port = plane.udp_port().unwrap();
        let expected_cert = plane.cert_sha256;
        ctx.data = Some(plane);

        let resp = handle_request(
            &ctx,
            Request::BeginUpload {
                root_id: "share".to_string(),
                rel_path: "upload.bin".to_string(),
                offset: 0,
                len: 1024,
            },
        );
        match resp {
            Response::UploadGrant { grant } => {
                assert_eq!(grant.udp_port, expected_port);
                assert_eq!(grant.cert_sha256, expected_cert);
            }
            other => panic!("expected UploadGrant, got {other:?}"),
        }

        let bad_resp = handle_request(
            &ctx,
            Request::BeginUpload {
                root_id: "share".to_string(),
                rel_path: "../escape.bin".to_string(),
                offset: 0,
                len: 1024,
            },
        );
        assert!(matches!(bad_resp, Response::Error { .. }));
    }

    #[tokio::test]
    async fn test_perigee_link_control_subsystem_and_alpn() {
        use crate::client::{Control, HostPin, LinkClient};
        use tokio::sync::watch;

        let share_dir = tempfile::tempdir().unwrap();
        let src_dir = tempfile::tempdir().unwrap();
        let payload = b"perigee-link subsystem and alpn integration payload";
        let src_file = src_dir.path().join("sample.bin");
        fs::write(&src_file, payload).unwrap();

        let host_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("generate host key");
        let host_pin = HostPin::of(host_key.public_key());
        let client_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("generate client key");
        let client_fp = client_key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string();

        let trust = Arc::new(MemoryTrustStore::new());
        let secret = trust.issue_pair_secret();

        let mut policy = SharePolicy::new();
        policy.grant(
            &client_fp,
            ShareRoot {
                id: "share".to_string(),
                path: share_dir.path().to_path_buf(),
                read: true,
                write: true,
            },
        );
        let shares = Arc::new(RwLock::new(policy));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn({
            let trust = Arc::clone(&trust);
            let shares = Arc::clone(&shares);
            async move {
                LinkServer::builder()
                    .host_key(host_key)
                    .trust(trust)
                    .shares(shares)
                    .bind("127.0.0.1:0".parse().unwrap())
                    .serve_on(listener)
                    .await
            }
        });

        // 1. Pair over SSH "perigee-control/1" subsystem.
        tokio::time::timeout(
            Duration::from_secs(10),
            LinkClient::pair(addr, host_pin, &secret, &client_key, "testuser-link"),
        )
        .await
        .expect("pair timed out")
        .expect("pair should succeed over perigee-control/1");
        assert!(trust.is_trusted(client_key.public_key()));

        // 2. Connect over SSH "perigee-control/1" and upload over QUIC b"perigee-link" ALPN.
        let client = tokio::time::timeout(
            Duration::from_secs(10),
            LinkClient::connect(addr, host_pin, client_key),
        )
        .await
        .expect("connect timed out")
        .expect("connect should succeed over perigee-control/1");

        let roots = client.roots().await.expect("roots should succeed");
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].id, "share");

        let (_cancel_tx, cancel_rx) = watch::channel(Control::Run);
        let ack = tokio::time::timeout(
            Duration::from_secs(10),
            client.upload(&src_file, "share", "uploaded.bin", 0, None, cancel_rx),
        )
        .await
        .expect("upload timed out")
        .expect("upload should succeed over b\"perigee-link\" ALPN");

        assert_eq!(ack.bytes_written, payload.len() as u64);
        let uploaded_bytes = fs::read(share_dir.path().join("uploaded.bin")).unwrap();
        assert_eq!(uploaded_bytes, payload);
        let remote_hash = client
            .hash("share", "uploaded.bin")
            .await
            .expect("hash should succeed");
        assert_eq!(ack.sha256, remote_hash);

        server_task.abort();
    }

    struct MockPairingHandler {
        ticket: std::sync::Mutex<Option<crate::trust::ActivePakeTicket>>,
        pake_failures: std::sync::atomic::AtomicU32,
        trusted: std::sync::Mutex<Vec<(PublicKey, String)>>,
        expected_user: String,
        expected_pass: String,
    }

    impl PairingHandler for MockPairingHandler {
        fn active_pake_ticket(&self) -> Result<crate::trust::ActivePakeTicket, PakeAuthError> {
            self.ticket
                .lock()
                .unwrap()
                .clone()
                .ok_or(PakeAuthError::NoActiveTicket)
        }

        fn record_pake_failure(&self, _ticket_id: &str) {
            self.pake_failures
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }

        fn consume_pake_and_trust(
            &self,
            ticket_id: &str,
            client_key: &PublicKey,
            label: &str,
        ) -> Result<(), PakeAuthError> {
            let mut slot = self.ticket.lock().unwrap();
            let Some(active) = slot.as_ref() else {
                return Err(PakeAuthError::NoActiveTicket);
            };
            if active.ticket_id != ticket_id {
                return Err(PakeAuthError::InvalidProof);
            }
            *slot = None;
            self.trusted
                .lock()
                .unwrap()
                .push((client_key.clone(), label.to_string()));
            Ok(())
        }

        fn enroll_os_login(
            &self,
            username: &str,
            password: &str,
            client_key: &PublicKey,
            label: &str,
        ) -> Result<(), OsEnrollError> {
            if username == self.expected_user && password == self.expected_pass {
                self.trusted
                    .lock()
                    .unwrap()
                    .push((client_key.clone(), label.to_string()));
                Ok(())
            } else {
                Err(OsEnrollError::InvalidCredentials)
            }
        }
    }

    #[tokio::test]
    async fn test_pake_pairing_over_ssh_succeeds_and_isolates_file_ops() {
        use crate::client::LinkClient;
        use crate::pake::derive_pake_scalar_bytes;
        use crate::trust::ActivePakeTicket;
        use russh::client::Handler as RusshClientHandler;

        let host_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("generate host key");
        let expected_host_pk = host_key.public_key().clone();
        let client_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("generate client key");

        let w_bytes = derive_pake_scalar_bytes("482-910").unwrap();
        let handler = Arc::new(MockPairingHandler {
            ticket: std::sync::Mutex::new(Some(ActivePakeTicket {
                ticket_id: "ticket-1".to_string(),
                w_bytes,
            })),
            pake_failures: std::sync::atomic::AtomicU32::new(0),
            trusted: std::sync::Mutex::new(Vec::new()),
            expected_user: "testuser".to_string(),
            expected_pass: "test-pass".to_string(),
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn({
            let handler = Arc::clone(&handler);
            async move {
                LinkServer::builder()
                    .host_key(host_key)
                    .pairing_only(true)
                    .pairing_handler(handler)
                    .serve_on(listener)
                    .await
            }
        });

        // (b) Wrong 6-digit code fails with Err and invokes record_pake_failure.
        let wrong_res = tokio::time::timeout(
            Duration::from_secs(10),
            LinkClient::pair_pake(addr, "999-999", &client_key, "testuser-wrong"),
        )
        .await
        .expect("wrong pair_pake timed out");
        assert!(wrong_res.is_err());

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while handler
            .pake_failures
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            handler
                .pake_failures
                .load(std::sync::atomic::Ordering::SeqCst)
                >= 1,
            "wrong PAKE code must invoke record_pake_failure"
        );
        assert!(handler.trusted.lock().unwrap().is_empty());

        // (c) Sending Request::Roots on an auth_none("pair-pake") session returns pairing_only.
        struct AcceptAll;
        impl RusshClientHandler for AcceptAll {
            type Error = russh::Error;
            async fn check_server_key(
                &mut self,
                _key: &russh::keys::PublicKeyOrCertificate,
            ) -> Result<bool, Self::Error> {
                Ok(true)
            }
        }
        let mut raw_handle =
            russh::client::connect(Arc::new(russh::client::Config::default()), addr, AcceptAll)
                .await
                .unwrap();
        let auth_res = raw_handle.authenticate_none("pair-pake").await.unwrap();
        assert!(matches!(auth_res, russh::client::AuthResult::Success));
        let chan = raw_handle.channel_open_session().await.unwrap();
        chan.request_subsystem(true, "perigee-control/1")
            .await
            .unwrap();
        let mut stream = chan.into_stream();
        write_frame(&mut stream, &Request::Roots).await.unwrap();
        let resp: Response = read_frame(&mut stream).await.unwrap();
        assert!(
            matches!(resp, Response::Error { ref code, .. } if code == "pairing_only"),
            "expected pairing_only error, got {resp:?}"
        );
        drop(stream);
        drop(raw_handle);

        // (a) Valid 6-digit code succeeds and returns the server's exact Ed25519 PublicKey.
        let paired_host_pk = tokio::time::timeout(
            Duration::from_secs(10),
            LinkClient::pair_pake(addr, "482-910", &client_key, "testuser-laptop"),
        )
        .await
        .expect("pair_pake timed out")
        .expect("pair_pake with valid code should succeed");
        assert_eq!(paired_host_pk, expected_host_pk);

        let trusted = handler.trusted.lock().unwrap();
        assert_eq!(trusted.len(), 1);
        assert_eq!(&trusted[0].0, client_key.public_key());
        assert_eq!(trusted[0].1, "testuser-laptop");

        server_task.abort();
    }

    #[tokio::test]
    async fn test_os_enrollment_two_stage_sas_and_rejection() {
        use crate::client::LinkClient;
        use crate::pake::format_host_sas;

        let host_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("generate host key");
        let expected_host_pk = host_key.public_key().clone();
        let host_ed25519 = expected_host_pk.key_data().ed25519().unwrap().0;
        let expected_sas = format_host_sas(&host_ed25519);

        let client_key = PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("generate client key");

        let handler = Arc::new(MockPairingHandler {
            ticket: std::sync::Mutex::new(None),
            pake_failures: std::sync::atomic::AtomicU32::new(0),
            trusted: std::sync::Mutex::new(Vec::new()),
            expected_user: "testuser".to_string(),
            expected_pass: "test-pass".to_string(),
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn({
            let handler = Arc::clone(&handler);
            async move {
                LinkServer::builder()
                    .host_key(host_key)
                    .pairing_only(true)
                    .pairing_handler(handler)
                    .serve_on(listener)
                    .await
            }
        });

        // Stage 1 + invalid credentials: SAS matches before credentials, wrong password fails without trusting.
        let bad_link = tokio::time::timeout(
            Duration::from_secs(10),
            LinkClient::begin_os_enrollment(addr),
        )
        .await
        .expect("begin_os_enrollment timed out")
        .expect("begin_os_enrollment should succeed");
        assert_eq!(bad_link.server_public_key(), &expected_host_pk);
        assert_eq!(bad_link.server_ed25519_bytes(), host_ed25519);
        assert_eq!(bad_link.host_sas(), expected_sas);

        let bad_res = tokio::time::timeout(
            Duration::from_secs(10),
            bad_link.complete("testuser", "wrong-pass", &client_key, "testuser-bad"),
        )
        .await
        .expect("complete (wrong pass) timed out");
        assert!(bad_res.is_err());
        assert!(handler.trusted.lock().unwrap().is_empty());

        // Stage 1 + valid credentials: SAS matches before credentials, valid credentials succeed.
        let good_link = tokio::time::timeout(
            Duration::from_secs(10),
            LinkClient::begin_os_enrollment(addr),
        )
        .await
        .expect("begin_os_enrollment timed out")
        .expect("begin_os_enrollment should succeed");
        assert_eq!(good_link.host_sas(), expected_sas);

        let enrolled_host_pk = tokio::time::timeout(
            Duration::from_secs(10),
            good_link.complete("testuser", "test-pass", &client_key, "testuser-workstation"),
        )
        .await
        .expect("complete (valid pass) timed out")
        .expect("complete with valid credentials should succeed");
        assert_eq!(enrolled_host_pk, expected_host_pk);

        let trusted = handler.trusted.lock().unwrap();
        assert_eq!(trusted.len(), 1);
        assert_eq!(&trusted[0].0, client_key.public_key());
        assert_eq!(trusted[0].1, "testuser-workstation");

        server_task.abort();
    }
}
