//! RFC 9382 SPAKE2-Ed25519 password-authenticated key exchange and Host SAS formatting.
//!
//! Provides a zero-new-dependency PAKE primitive for 6-digit pairing codes and a deterministic
//! Crockford-style Short Authentication String (SAS) for out-of-band host identity verification.

use std::fmt;

use curve25519_dalek::{
    edwards::{CompressedEdwardsY, EdwardsPoint},
    scalar::Scalar,
    traits::IsIdentity,
};
use sha2::{Digest, Sha256, Sha512};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::LinkError;

/// Number of decimal digits in a Perigee 6-digit pairing code.
pub const PAKE_CODE_DIGITS: usize = 6;

/// Domain separator for Perigee SPAKE2-Ed25519 pairing transcripts and scalar derivation.
pub const PAKE_DOMAIN: &[u8] = b"perigee-pair-pake-v1";

/// Domain separator for deterministic Host Short Authentication String (SAS) derivation.
pub const HOST_SAS_DOMAIN: &[u8] = b"perigee-host-sas-v1";

/// RFC 9382 Appendix B `edwards25519` generator `M` (compressed Edwards Y).
const SPAKE2_M_BYTES: [u8; 32] = [
    0xd0, 0x48, 0x03, 0x2c, 0x6e, 0xa0, 0xb6, 0xd6, 0x97, 0xdd, 0xc2, 0xe8, 0x6b, 0xda, 0x85, 0xa3,
    0x3a, 0xda, 0xc9, 0x20, 0xf1, 0xbf, 0x18, 0xe1, 0xb0, 0xc6, 0xd1, 0x66, 0xa5, 0xce, 0xcd, 0xaf,
];

/// RFC 9382 Appendix B `edwards25519` generator `N` (compressed Edwards Y).
const SPAKE2_N_BYTES: [u8; 32] = [
    0xd3, 0xbf, 0xb5, 0x18, 0xf4, 0x4f, 0x34, 0x30, 0xf2, 0x9d, 0x0c, 0x92, 0xaf, 0x50, 0x38, 0x65,
    0xa1, 0xed, 0x32, 0x81, 0xdc, 0x69, 0xb3, 0x5d, 0xd8, 0x68, 0xba, 0x85, 0xf8, 0x86, 0xc4, 0xab,
];

/// Unambiguous 32-character Crockford-style uppercase alphabet (omits `0`, `1`, `I`, `O`).
const SAS_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

const SHA256_BLOCK_BYTES: usize = 64;

/// Strip ASCII whitespace and hyphens from a pairing code and verify it contains exactly 6 digits.
pub fn normalize_pairing_code(raw: &str) -> Result<Zeroizing<String>, LinkError> {
    let mut normalized = Zeroizing::new(String::with_capacity(PAKE_CODE_DIGITS));
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        if !ch.is_ascii_digit() {
            return Err(LinkError::Protocol(
                "pairing code must contain only digits, spaces, or hyphens".into(),
            ));
        }
        normalized.push(ch);
    }

    if normalized.len() != PAKE_CODE_DIGITS {
        return Err(LinkError::Protocol(format!(
            "pairing code must contain exactly {PAKE_CODE_DIGITS} digits"
        )));
    }

    Ok(normalized)
}

/// Normalize a 6-digit pairing code and format it as `"XXX-XXX"`.
pub fn format_pairing_code(digits: &str) -> Result<String, LinkError> {
    let normalized = normalize_pairing_code(digits)?;
    Ok(format!("{}-{}", &normalized[..3], &normalized[3..]))
}

/// Generate a uniform 6-digit pairing code formatted as `"XXX-XXX"` using OS CSPRNG rejection sampling.
pub fn generate_pairing_code() -> Zeroizing<String> {
    const RANGE: u32 = 1_000_000;
    const LIMIT: u32 = (u32::MAX / RANGE) * RANGE;

    let value = loop {
        let candidate = rand::random::<u32>();
        if candidate < LIMIT {
            break candidate % RANGE;
        }
    };

    Zeroizing::new(format!("{:03}-{:03}", value / 1_000, value % 1_000))
}

/// Derive the canonical 32-byte Ed25519 PAKE scalar `w` from a 6-digit pairing code.
pub fn derive_pake_scalar_bytes(code: &str) -> Result<Zeroizing<[u8; 32]>, LinkError> {
    let normalized = normalize_pairing_code(code)?;
    let mut hasher = Sha512::new();
    hasher.update(PAKE_DOMAIN);
    hasher.update(b":");
    hasher.update(normalized.as_bytes());
    let mut wide = Zeroizing::new([0u8; 64]);
    wide.copy_from_slice(&hasher.finalize());

    let scalar = Scalar::from_bytes_mod_order_wide(&wide);
    Ok(Zeroizing::new(scalar.to_bytes()))
}

/// Format a deterministic 14-character Host Short Authentication String (`"XXXX-XXXX-XXXX"`).
///
/// Uses `SHA-256(HOST_SAS_DOMAIN || host_ed25519_pubkey)` and encodes the first 60 bits
/// (12 × 5-bit MSB-first groups) with an unambiguous 32-character alphabet omitting `0`, `1`, `I`, `O`.
pub fn format_host_sas(host_ed25519_pubkey: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(HOST_SAS_DOMAIN);
    hasher.update(host_ed25519_pubkey);
    let digest = hasher.finalize();

    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    let bits = u64::from_be_bytes(head);

    let mut out = String::with_capacity(14);
    for group in 0..12 {
        if group == 4 || group == 8 {
            out.push('-');
        }
        let shift = 59 - (group * 5);
        let idx = ((bits >> shift) & 0x1f) as usize;
        out.push(char::from(SAS_ALPHABET[idx]));
    }
    out
}

/// Normalize a user-supplied Host SAS for case- and hyphen-insensitive comparison.
pub fn normalize_host_sas(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace() && *ch != '-')
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

/// Client-side RFC 9382 SPAKE2-Ed25519 state machine.
pub struct PakeClientState {
    x_bytes: [u8; 32],
    w_bytes: [u8; 32],
    client_pubkey: [u8; 32],
    host_pubkey: [u8; 32],
    share_a: [u8; 32],
}

impl Drop for PakeClientState {
    fn drop(&mut self) {
        self.x_bytes.zeroize();
        self.w_bytes.zeroize();
    }
}

impl fmt::Debug for PakeClientState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PakeClientState")
            .field("x_bytes", &"<redacted>")
            .field("w_bytes", &"<redacted>")
            .field("client_pubkey", &"<redacted>")
            .field("host_pubkey", &"<redacted>")
            .field("share_a", &"<redacted>")
            .finish()
    }
}

impl PakeClientState {
    /// Start a client SPAKE2-Ed25519 exchange, returning `(state, share_a)`.
    pub fn start(
        code: &str,
        client_pubkey: [u8; 32],
        host_pubkey: [u8; 32],
    ) -> Result<(Self, [u8; 32]), LinkError> {
        let w_bytes = derive_pake_scalar_bytes(code)?;
        let w = scalar_from_canonical_bytes(&w_bytes)?;
        let x = generate_ephemeral_scalar();
        let m_point = decompress_generator(&SPAKE2_M_BYTES)?;

        let p_a = EdwardsPoint::mul_base(&x) + (w * m_point);
        let share_a = p_a.compress().to_bytes();

        let state = Self {
            x_bytes: x.to_bytes(),
            w_bytes: *w_bytes,
            client_pubkey,
            host_pubkey,
            share_a,
        };
        Ok((state, share_a))
    }

    /// Finish the client exchange, verifying `confirm_b` in constant time and returning `confirm_a`.
    pub fn finish(self, share_b: &[u8; 32], confirm_b: &[u8; 32]) -> Result<[u8; 32], LinkError> {
        let p_b = decompress_peer_share(share_b)?;
        let x = scalar_from_canonical_bytes(&self.x_bytes)?;
        let w = scalar_from_canonical_bytes(&self.w_bytes)?;
        let n_point = decompress_generator(&SPAKE2_N_BYTES)?;

        let k_point = (x * (p_b - (w * n_point))).mul_by_cofactor();
        if k_point.is_identity() {
            return Err(LinkError::Auth(
                "invalid PAKE shared point (identity/low-order)".into(),
            ));
        }

        let k_bytes = Zeroizing::new(k_point.compress().to_bytes());
        let (confirm_a, expected_confirm_b) = derive_confirmations(
            &self.client_pubkey,
            &self.host_pubkey,
            &self.share_a,
            share_b,
            &k_bytes,
            &self.w_bytes,
        );

        if !bool::from(expected_confirm_b.ct_eq(confirm_b)) {
            return Err(LinkError::Auth("PAKE server confirmation mismatch".into()));
        }

        Ok(*confirm_a)
    }
}

/// Server-side RFC 9382 SPAKE2-Ed25519 state machine.
pub struct PakeServerState {
    expected_confirm_a: [u8; 32],
}

impl Drop for PakeServerState {
    fn drop(&mut self) {
        self.expected_confirm_a.zeroize();
    }
}

impl fmt::Debug for PakeServerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PakeServerState")
            .field("expected_confirm_a", &"<redacted>")
            .finish()
    }
}

impl PakeServerState {
    /// Respond to a client's `share_a`, returning `(state, share_b, confirm_b)`.
    pub fn respond(
        w_bytes: &[u8; 32],
        client_pubkey: [u8; 32],
        host_pubkey: [u8; 32],
        share_a: &[u8; 32],
    ) -> Result<(Self, [u8; 32], [u8; 32]), LinkError> {
        let w = scalar_from_canonical_bytes(w_bytes)?;
        let p_a = decompress_peer_share(share_a)?;
        let y = generate_ephemeral_scalar();
        let m_point = decompress_generator(&SPAKE2_M_BYTES)?;
        let n_point = decompress_generator(&SPAKE2_N_BYTES)?;

        let p_b = EdwardsPoint::mul_base(&y) + (w * n_point);
        let share_b = p_b.compress().to_bytes();

        let k_point = (y * (p_a - (w * m_point))).mul_by_cofactor();
        if k_point.is_identity() {
            return Err(LinkError::Auth(
                "invalid PAKE shared point (identity/low-order)".into(),
            ));
        }

        let k_bytes = Zeroizing::new(k_point.compress().to_bytes());
        let (expected_confirm_a, confirm_b) = derive_confirmations(
            &client_pubkey,
            &host_pubkey,
            share_a,
            &share_b,
            &k_bytes,
            w_bytes,
        );

        let state = Self {
            expected_confirm_a: *expected_confirm_a,
        };
        Ok((state, share_b, *confirm_b))
    }

    /// Verify the client's `confirm_a` in constant time.
    pub fn verify(self, confirm_a: &[u8; 32]) -> Result<(), LinkError> {
        if !bool::from(self.expected_confirm_a.ct_eq(confirm_a)) {
            return Err(LinkError::Auth("PAKE client confirmation mismatch".into()));
        }
        Ok(())
    }
}

fn generate_ephemeral_scalar() -> Scalar {
    loop {
        let mut wide = Zeroizing::new(rand::random::<[u8; 64]>());
        let scalar = Scalar::from_bytes_mod_order_wide(&wide);
        wide.zeroize();
        if scalar != Scalar::ZERO {
            return scalar;
        }
    }
}

fn scalar_from_canonical_bytes(bytes: &[u8; 32]) -> Result<Scalar, LinkError> {
    Option::<Scalar>::from(Scalar::from_canonical_bytes(*bytes))
        .ok_or_else(|| LinkError::Protocol("non-canonical PAKE scalar bytes".into()))
}

fn decompress_generator(bytes: &[u8; 32]) -> Result<EdwardsPoint, LinkError> {
    CompressedEdwardsY(*bytes)
        .decompress()
        .ok_or_else(|| LinkError::Protocol("invalid SPAKE2 generator constant".into()))
}

fn decompress_peer_share(share: &[u8; 32]) -> Result<EdwardsPoint, LinkError> {
    let point = CompressedEdwardsY(*share)
        .decompress()
        .ok_or_else(|| LinkError::Auth("malformed PAKE peer share".into()))?;
    if point.is_small_order() {
        return Err(LinkError::Auth(
            "invalid PAKE peer share (identity/low-order)".into(),
        ));
    }
    Ok(point)
}

fn build_transcript(
    client_pubkey: &[u8; 32],
    host_pubkey: &[u8; 32],
    share_a: &[u8; 32],
    share_b: &[u8; 32],
    k_bytes: &[u8; 32],
    w_bytes: &[u8; 32],
) -> Zeroizing<Vec<u8>> {
    let fields: [&[u8]; 7] = [
        PAKE_DOMAIN,
        client_pubkey,
        host_pubkey,
        share_a,
        share_b,
        k_bytes,
        w_bytes,
    ];
    let total_len: usize = fields.iter().map(|f| 8 + f.len()).sum();
    let mut tt = Zeroizing::new(Vec::with_capacity(total_len));
    for field in fields {
        tt.extend_from_slice(&(field.len() as u64).to_le_bytes());
        tt.extend_from_slice(field);
    }
    tt
}

fn derive_confirmations(
    client_pubkey: &[u8; 32],
    host_pubkey: &[u8; 32],
    share_a: &[u8; 32],
    share_b: &[u8; 32],
    k_bytes: &[u8; 32],
    w_bytes: &[u8; 32],
) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
    let tt = build_transcript(
        client_pubkey,
        host_pubkey,
        share_a,
        share_b,
        k_bytes,
        w_bytes,
    );

    let ke_seed = sha256_tagged(b"perigee-spake2-ke", &tt);
    let kc_a = sha256_tagged(b"perigee-spake2-kca", &ke_seed[..]);
    let kc_b = sha256_tagged(b"perigee-spake2-kcb", &ke_seed[..]);

    let confirm_a = hmac_sha256(&kc_a[..], &tt);
    let confirm_b = hmac_sha256(&kc_b[..], &tt);
    (confirm_a, confirm_b)
}

fn sha256_tagged(tag: &[u8], data: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(tag);
    hasher.update(data);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&hasher.finalize());
    out
}

/// Internal RFC 2104 HMAC-SHA256 implementation over `sha2::Sha256`.
fn hmac_sha256(key: &[u8], message: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut k0 = Zeroizing::new([0u8; SHA256_BLOCK_BYTES]);
    if key.len() > SHA256_BLOCK_BYTES {
        let digest = Sha256::digest(key);
        k0[..32].copy_from_slice(&digest);
    } else {
        k0[..key.len()].copy_from_slice(key);
    }

    let mut ipad = Zeroizing::new([0x36u8; SHA256_BLOCK_BYTES]);
    let mut opad = Zeroizing::new([0x5cu8; SHA256_BLOCK_BYTES]);
    for i in 0..SHA256_BLOCK_BYTES {
        ipad[i] ^= k0[i];
        opad[i] ^= k0[i];
    }

    let mut inner_hasher = Sha256::new();
    inner_hasher.update(&ipad[..]);
    inner_hasher.update(message);
    let mut inner = Zeroizing::new([0u8; 32]);
    inner.copy_from_slice(&inner_hasher.finalize());

    let mut outer_hasher = Sha256::new();
    outer_hasher.update(&opad[..]);
    outer_hasher.update(&inner[..]);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&outer_hasher.finalize());
    out
}

#[cfg(test)]
mod tests {
    use curve25519_dalek::traits::Identity;

    use super::*;

    fn hex_lower(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn test_spake2_roundtrip_wrong_code_mitm_and_low_order_rejection() {
        let client_pk = [0x11u8; 32];
        let host_pk = [0x22u8; 32];
        let mitm_host_pk = [0x33u8; 32];

        // (a) Matching 6-digit code ("482-910" vs "482910") completes both client and server.
        let w_bytes = match derive_pake_scalar_bytes("482910") {
            Ok(w) => w,
            Err(e) => panic!("derive_pake_scalar_bytes failed: {e}"),
        };
        let (client_state, share_a) = match PakeClientState::start("482-910", client_pk, host_pk) {
            Ok(v) => v,
            Err(e) => panic!("PakeClientState::start failed: {e}"),
        };
        let (server_state, share_b, confirm_b) =
            match PakeServerState::respond(&w_bytes, client_pk, host_pk, &share_a) {
                Ok(v) => v,
                Err(e) => panic!("PakeServerState::respond failed: {e}"),
            };

        // (g) Debug formatting of PakeClientState and PakeServerState never leaks secret bytes.
        let client_dbg = format!("{client_state:?}");
        let server_dbg = format!("{server_state:?}");
        assert!(client_dbg.contains("<redacted>"));
        assert!(server_dbg.contains("<redacted>"));
        assert!(!client_dbg.contains(&hex_lower(&client_state.x_bytes)));
        assert!(!client_dbg.contains(&hex_lower(&client_state.w_bytes)));
        assert!(!client_dbg.contains(&format!("{:?}", client_state.x_bytes)));
        assert!(!client_dbg.contains(&format!("{:?}", client_state.w_bytes)));
        assert!(!server_dbg.contains(&hex_lower(&server_state.expected_confirm_a)));
        assert!(!server_dbg.contains(&format!("{:?}", server_state.expected_confirm_a)));

        let confirm_a = match client_state.finish(&share_b, &confirm_b) {
            Ok(c) => c,
            Err(e) => panic!("PakeClientState::finish failed: {e}"),
        };
        assert!(server_state.verify(&confirm_a).is_ok());

        // (b) Wrong 6-digit code fails finish and verify.
        let wrong_w = match derive_pake_scalar_bytes("999-999") {
            Ok(w) => w,
            Err(e) => panic!("derive_pake_scalar_bytes failed: {e}"),
        };
        let (client_wrong, share_a_wrong) =
            match PakeClientState::start("482-910", client_pk, host_pk) {
                Ok(v) => v,
                Err(e) => panic!("PakeClientState::start failed: {e}"),
            };
        let (server_wrong, share_b_wrong, confirm_b_wrong) =
            match PakeServerState::respond(&wrong_w, client_pk, host_pk, &share_a_wrong) {
                Ok(v) => v,
                Err(e) => panic!("PakeServerState::respond failed: {e}"),
            };
        assert!(matches!(
            client_wrong.finish(&share_b_wrong, &confirm_b_wrong),
            Err(LinkError::Auth(_))
        ));
        assert!(matches!(
            server_wrong.verify(&[0x55u8; 32]),
            Err(LinkError::Auth(_))
        ));

        // (c) Mismatched host_pubkey (MITM substitution) fails confirmation even with the right code.
        let (client_mitm, share_a_mitm) =
            match PakeClientState::start("482-910", client_pk, mitm_host_pk) {
                Ok(v) => v,
                Err(e) => panic!("PakeClientState::start failed: {e}"),
            };
        let (_server_mitm, share_b_mitm, confirm_b_mitm) =
            match PakeServerState::respond(&w_bytes, client_pk, host_pk, &share_a_mitm) {
                Ok(v) => v,
                Err(e) => panic!("PakeServerState::respond failed: {e}"),
            };
        assert!(matches!(
            client_mitm.finish(&share_b_mitm, &confirm_b_mitm),
            Err(LinkError::Auth(_))
        ));

        // (d) Low-order / identity point share_a and share_b are rejected.
        let identity_share = EdwardsPoint::identity().compress().to_bytes();
        // Order-2 torsion point on Edwards25519 (y = -1 mod p, x = 0).
        let mut order2_share = [0xffu8; 32];
        order2_share[0] = 0xec;
        order2_share[31] = 0x7f;

        assert!(matches!(
            PakeServerState::respond(&w_bytes, client_pk, host_pk, &identity_share),
            Err(LinkError::Auth(_))
        ));
        assert!(matches!(
            PakeServerState::respond(&w_bytes, client_pk, host_pk, &order2_share),
            Err(LinkError::Auth(_))
        ));

        // Also test w*M (causes pA - w*M = identity -> K = identity).
        let w_scalar = match scalar_from_canonical_bytes(&w_bytes) {
            Ok(s) => s,
            Err(e) => panic!("scalar_from_canonical_bytes failed: {e}"),
        };
        let m_point = match decompress_generator(&SPAKE2_M_BYTES) {
            Ok(p) => p,
            Err(e) => panic!("decompress_generator M failed: {e}"),
        };
        let n_point = match decompress_generator(&SPAKE2_N_BYTES) {
            Ok(p) => p,
            Err(e) => panic!("decompress_generator N failed: {e}"),
        };
        let wm_share = (w_scalar * m_point).compress().to_bytes();
        let wn_share = (w_scalar * n_point).compress().to_bytes();
        assert!(matches!(
            PakeServerState::respond(&w_bytes, client_pk, host_pk, &wm_share),
            Err(LinkError::Auth(_))
        ));

        for bad_share_b in [identity_share, order2_share, wn_share] {
            let (c_state, _) = match PakeClientState::start("482-910", client_pk, host_pk) {
                Ok(v) => v,
                Err(e) => panic!("PakeClientState::start failed: {e}"),
            };
            assert!(matches!(
                c_state.finish(&bad_share_b, &[0u8; 32]),
                Err(LinkError::Auth(_))
            ));
        }

        // (e) format_host_sas produces deterministic 14-char XXXX-XXXX-XXXX with zero 0/1/I/O chars,
        // and normalize_host_sas matches case/hyphen-insensitively.
        for seed in 0u8..32 {
            let key = [seed; 32];
            let sas = format_host_sas(&key);
            assert_eq!(sas, format_host_sas(&key));
            assert_eq!(sas.len(), 14);
            assert_eq!(&sas[4..5], "-");
            assert_eq!(&sas[9..10], "-");
            for ch in sas.chars() {
                if ch == '-' {
                    continue;
                }
                assert!(
                    !matches!(ch, '0' | '1' | 'I' | 'O'),
                    "ambiguous char {ch} in SAS {sas}"
                );
                assert!(SAS_ALPHABET.contains(&(ch as u8)));
            }
            let lower_spaced = format!("  {}  ", sas.to_ascii_lowercase().replace('-', " "));
            assert_eq!(normalize_host_sas(&sas), normalize_host_sas(&lower_spaced));
        }

        // (f) RFC 4231 HMAC-SHA256 test vectors match exact digests.
        // Test Case 1: key = 0x0b * 20, data = "Hi There"
        let tc1 = hmac_sha256(&[0x0bu8; 20], b"Hi There");
        assert_eq!(
            hex_lower(&tc1[..]),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        let tc2 = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex_lower(&tc2[..]),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test Case 6: key = 0xaa * 131 (> block size), data = "Test Using Larger Than Block-Size Key - Hash Key First"
        let tc6 = hmac_sha256(
            &[0xaau8; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex_lower(&tc6[..]),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn test_pairing_code_helpers() {
        let code = generate_pairing_code();
        assert_eq!(code.len(), 7);
        assert_eq!(&code[3..4], "-");
        let normalized = match normalize_pairing_code(&code) {
            Ok(n) => n,
            Err(e) => panic!("normalize_pairing_code failed: {e}"),
        };
        assert_eq!(normalized.len(), PAKE_CODE_DIGITS);
        assert!(normalized.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(
            format_pairing_code(&normalized).ok(),
            Some(code.to_string())
        );

        assert!(normalize_pairing_code("12345").is_err());
        assert!(normalize_pairing_code("1234567").is_err());
        assert!(normalize_pairing_code("123-45a").is_err());
        assert_eq!(
            format_pairing_code(" 042 - 709 ").ok(),
            Some("042-709".into())
        );
    }
}
