// SPDX-License-Identifier: MIT OR Apache-2.0
//! JWT validation (HS256) for tpt-app-bim.
//!
//! Phase 1 verifies tokens signed with a shared secret. Who issues the tokens is
//! still open (todo.md, decision needed). Claims are read with nanojson, so no
//! serde is involved in this crate.
//!
//! Checks, in order: token shape and size, header `alg` must be exactly `HS256`
//! (rejects `none` and any other algorithm), HMAC-SHA256 signature in constant
//! time, `exp`, then required claims and the optional issuer.

use std::fmt;

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Longest token accepted. Larger input is rejected before any decoding.
pub const MAX_TOKEN_LEN: usize = 8 * 1024;

/// Claims this service relies on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    /// Subject: the user id.
    pub sub: String,
    /// Tenant the user belongs to. Feeds `app.tenant_id` for row-level security.
    pub tenant_id: String,
    /// Expiry, seconds since the Unix epoch.
    pub exp: u64,
    /// Issuer, if the token carries one.
    pub iss: Option<String>,
}

/// Why a token was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// Wrong shape, too large, bad base64url, or invalid JSON.
    Malformed,
    /// Header `alg` is not `HS256`.
    UnsupportedAlg,
    /// Signature does not match.
    BadSignature,
    /// `exp` is at or before the current time.
    Expired,
    /// A required claim is absent.
    MissingClaim(&'static str),
    /// Issuer does not match the configured one.
    WrongIssuer,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::Malformed => write!(f, "malformed token"),
            AuthError::UnsupportedAlg => write!(f, "unsupported token algorithm"),
            AuthError::BadSignature => write!(f, "invalid token signature"),
            AuthError::Expired => write!(f, "token expired"),
            AuthError::MissingClaim(c) => write!(f, "missing claim: {c}"),
            AuthError::WrongIssuer => write!(f, "wrong token issuer"),
        }
    }
}

impl std::error::Error for AuthError {}

/// Verifies HS256 tokens against one shared secret.
#[derive(Clone)]
pub struct Validator {
    key: Vec<u8>,
    issuer: Option<String>,
}

impl fmt::Debug for Validator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Validator")
            .field("key", &"<redacted>")
            .field("issuer", &self.issuer)
            .finish()
    }
}

impl Validator {
    pub fn new(secret: &[u8]) -> Self {
        Self {
            key: secret.to_vec(),
            issuer: None,
        }
    }

    /// Require tokens to carry this exact `iss`.
    pub fn with_issuer(mut self, issuer: impl Into<String>) -> Self {
        self.issuer = Some(issuer.into());
        self
    }

    /// Verify `token` at time `now` (seconds since the Unix epoch).
    pub fn verify(&self, token: &str, now: u64) -> Result<Claims, AuthError> {
        if token.len() > MAX_TOKEN_LEN {
            return Err(AuthError::Malformed);
        }
        let mut parts = token.split('.');
        let (header_b64, payload_b64, sig_b64) =
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some(h), Some(p), Some(s), None) => (h, p, s),
                _ => return Err(AuthError::Malformed),
            };

        let header = parse_fields(&b64url_decode(header_b64).ok_or(AuthError::Malformed)?)?;
        if header.alg.as_deref() != Some("HS256") {
            return Err(AuthError::UnsupportedAlg);
        }

        let signature = b64url_decode(sig_b64).ok_or(AuthError::Malformed)?;
        let mut mac = HmacSha256::new_from_slice(&self.key).expect("HMAC accepts any key length");
        mac.update(header_b64.as_bytes());
        mac.update(b".");
        mac.update(payload_b64.as_bytes());
        mac.verify_slice(&signature)
            .map_err(|_| AuthError::BadSignature)?;

        let payload = parse_fields(&b64url_decode(payload_b64).ok_or(AuthError::Malformed)?)?;
        let exp = payload.exp.ok_or(AuthError::MissingClaim("exp"))?;
        if now >= exp {
            return Err(AuthError::Expired);
        }
        let sub = payload.sub.ok_or(AuthError::MissingClaim("sub"))?;
        let tenant_id = payload
            .tenant_id
            .ok_or(AuthError::MissingClaim("tenant_id"))?;
        if let Some(expected) = &self.issuer {
            if payload.iss.as_deref() != Some(expected.as_str()) {
                return Err(AuthError::WrongIssuer);
            }
        }
        Ok(Claims {
            sub,
            tenant_id,
            exp,
            iss: payload.iss,
        })
    }
}

/// Sign a payload object as HS256 and return a compact token. For tests and tooling; the server only verifies.
pub fn sign_hs256(payload_json: &str, secret: &[u8]) -> String {
    let h = b64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let p = b64url_encode(payload_json.as_bytes());
    let signing_input = format!("{h}.{p}");
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(signing_input.as_bytes());
    let sig = b64url_encode(&mac.finalize().into_bytes());
    format!("{signing_input}.{sig}")
}

#[derive(Default)]
struct Fields {
    alg: Option<String>,
    sub: Option<String>,
    tenant_id: Option<String>,
    iss: Option<String>,
    exp: Option<u64>,
}

/// Read the fields this crate uses from a JSON object. Unknown fields are skipped.
fn parse_fields(json: &[u8]) -> Result<Fields, AuthError> {
    nanojson::parse_as(json, |p| {
        let mut f = Fields::default();
        p.object_begin()?;
        while let Some(key) = p.member_decoded()?.map(str::to_owned) {
            match key.as_str() {
                "alg" => f.alg = Some(p.string()?.to_owned()),
                "sub" => f.sub = Some(p.string()?.to_owned()),
                "tenant_id" => f.tenant_id = Some(p.string()?.to_owned()),
                "iss" => f.iss = Some(p.string()?.to_owned()),
                "exp" => f.exp = Some(p.integer()?),
                _ => skip_value(p)?,
            }
        }
        p.object_end()?;
        Ok(f)
    })
    .map_err(|_| AuthError::Malformed)
}

fn skip_value(p: &mut nanojson::Parser<'_, '_>) -> Result<(), nanojson::ParseError> {
    if p.is_string_ahead() {
        p.string()?;
    } else if p.is_number_ahead() {
        p.number_str()?;
    } else if p.is_bool_ahead() {
        p.boolean()?;
    } else if p.is_null_ahead() {
        p.null()?;
    } else if p.is_object_ahead() {
        p.object_begin()?;
        while p.member()?.is_some() {
            skip_value(p)?;
        }
        p.object_end()?;
    } else if p.is_array_ahead() {
        p.array_begin()?;
        while p.array_item()? {
            skip_value(p)?;
        }
        p.array_end()?;
    } else {
        return Err(p.unknown_field());
    }
    Ok(())
}

/// Decode unpadded base64url (RFC 4648 §5). Rejects padding and invalid characters.
pub fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Encode as unpadded base64url. Used to build tokens in tests and tooling.
pub fn b64url_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let emit = chunk.len() + 1;
        for i in 0..emit {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 0x3f) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"your-256-bit-secret";

    /// Standard jwt.io example token, signed with `your-256-bit-secret`.
    /// Its payload has no `exp`, so tests that need expiry build their own tokens.
    const JWT_IO_TOKEN: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

    fn sign(header: &str, payload: &str, key: &[u8]) -> String {
        let h = b64url_encode(header.as_bytes());
        let p = b64url_encode(payload.as_bytes());
        let signing_input = format!("{h}.{p}");
        let mut mac = HmacSha256::new_from_slice(key).unwrap();
        mac.update(signing_input.as_bytes());
        let sig = b64url_encode(&mac.finalize().into_bytes());
        format!("{signing_input}.{sig}")
    }

    const HS256: &str = r#"{"alg":"HS256","typ":"JWT"}"#;

    fn payload(exp: u64, extra: &str) -> String {
        format!(r#"{{"sub":"user-1","tenant_id":"tenant-A","exp":{exp}{extra}}}"#)
    }

    #[test]
    fn accepts_valid_token() {
        let token = sign(HS256, &payload(2_000_000_000, ""), SECRET);
        let claims = Validator::new(SECRET).verify(&token, 1_000).unwrap();
        assert_eq!(claims.sub, "user-1");
        assert_eq!(claims.tenant_id, "tenant-A");
        assert_eq!(claims.exp, 2_000_000_000);
        assert_eq!(claims.iss, None);
    }

    #[test]
    fn verifies_jwt_io_reference_signature() {
        // Signature check only: this payload has no exp or tenant_id, so the
        // claims step rejects it after the signature passes.
        let err = Validator::new(SECRET).verify(JWT_IO_TOKEN, 0).unwrap_err();
        assert_eq!(err, AuthError::MissingClaim("exp"));
        assert_eq!(
            Validator::new(b"wrong-secret")
                .verify(JWT_IO_TOKEN, 0)
                .unwrap_err(),
            AuthError::BadSignature
        );
    }

    #[test]
    fn rejects_wrong_secret() {
        let token = sign(HS256, &payload(2_000_000_000, ""), SECRET);
        assert_eq!(
            Validator::new(b"other").verify(&token, 1_000),
            Err(AuthError::BadSignature)
        );
    }

    #[test]
    fn rejects_tampered_payload() {
        let token = sign(HS256, &payload(2_000_000_000, ""), SECRET);
        let mut parts: Vec<&str> = token.split('.').collect();
        let forged = b64url_encode(payload(2_000_000_000, r#","tenant_id_x":1"#).as_bytes());
        parts[1] = &forged;
        let tampered = parts.join(".");
        assert_eq!(
            Validator::new(SECRET).verify(&tampered, 1_000),
            Err(AuthError::BadSignature)
        );
    }

    #[test]
    fn rejects_alg_none_and_other_algorithms() {
        let none = sign(r#"{"alg":"none"}"#, &payload(2_000_000_000, ""), SECRET);
        assert_eq!(
            Validator::new(SECRET).verify(&none, 1_000),
            Err(AuthError::UnsupportedAlg)
        );
        let rs = sign(r#"{"alg":"RS256"}"#, &payload(2_000_000_000, ""), SECRET);
        assert_eq!(
            Validator::new(SECRET).verify(&rs, 1_000),
            Err(AuthError::UnsupportedAlg)
        );
        let no_alg = sign(r#"{"typ":"JWT"}"#, &payload(2_000_000_000, ""), SECRET);
        assert_eq!(
            Validator::new(SECRET).verify(&no_alg, 1_000),
            Err(AuthError::UnsupportedAlg)
        );
    }

    #[test]
    fn rejects_expired_token() {
        let token = sign(HS256, &payload(1_000, ""), SECRET);
        assert_eq!(
            Validator::new(SECRET).verify(&token, 1_000),
            Err(AuthError::Expired)
        );
        assert_eq!(
            Validator::new(SECRET).verify(&token, 999).map(|c| c.exp),
            Ok(1_000)
        );
    }

    #[test]
    fn requires_sub_and_tenant() {
        let no_tenant = sign(HS256, r#"{"sub":"u","exp":2000000000}"#, SECRET);
        assert_eq!(
            Validator::new(SECRET).verify(&no_tenant, 1_000),
            Err(AuthError::MissingClaim("tenant_id"))
        );
        let no_sub = sign(HS256, r#"{"tenant_id":"t","exp":2000000000}"#, SECRET);
        assert_eq!(
            Validator::new(SECRET).verify(&no_sub, 1_000),
            Err(AuthError::MissingClaim("sub"))
        );
    }

    #[test]
    fn enforces_issuer_when_configured() {
        let with_iss = sign(HS256, &payload(2_000_000_000, r#","iss":"idp""#), SECRET);
        let v = Validator::new(SECRET).with_issuer("idp");
        assert_eq!(
            v.verify(&with_iss, 1_000).unwrap().iss.as_deref(),
            Some("idp")
        );

        let other = Validator::new(SECRET).with_issuer("someone-else");
        assert_eq!(other.verify(&with_iss, 1_000), Err(AuthError::WrongIssuer));

        let no_iss = sign(HS256, &payload(2_000_000_000, ""), SECRET);
        assert_eq!(v.verify(&no_iss, 1_000), Err(AuthError::WrongIssuer));
    }

    #[test]
    fn skips_unknown_nested_claims() {
        let token = sign(
            HS256,
            &payload(
                2_000_000_000,
                r#","roles":["a","b"],"meta":{"x":[1,2.5,true,null,{"y":"z"}]}"#,
            ),
            SECRET,
        );
        assert!(Validator::new(SECRET).verify(&token, 1_000).is_ok());
    }

    #[test]
    fn rejects_malformed_input() {
        let v = Validator::new(SECRET);
        assert_eq!(v.verify("", 0), Err(AuthError::Malformed));
        assert_eq!(v.verify("a.b", 0), Err(AuthError::Malformed));
        assert_eq!(v.verify("a.b.c.d", 0), Err(AuthError::Malformed));
        assert_eq!(v.verify("!!!.b.c", 0), Err(AuthError::Malformed));
        let huge = "a".repeat(MAX_TOKEN_LEN + 1);
        assert_eq!(v.verify(&huge, 0), Err(AuthError::Malformed));
        // Valid base64url, not JSON.
        let not_json = sign("not json", &payload(2_000_000_000, ""), SECRET);
        assert_eq!(v.verify(&not_json, 1_000), Err(AuthError::Malformed));
    }

    #[test]
    fn base64url_round_trip() {
        for len in 0..40u8 {
            let data: Vec<u8> = (0..len).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(b64url_decode(&b64url_encode(&data)).unwrap(), data);
        }
        assert_eq!(b64url_encode(b"f"), "Zg");
        assert_eq!(b64url_encode(b"fo"), "Zm8");
        assert_eq!(b64url_encode(b"foo"), "Zm9v");
        assert_eq!(b64url_decode("Zg=="), None);
        assert_eq!(b64url_decode("Z"), None);
    }

    #[test]
    fn debug_redacts_secret() {
        let shown = format!("{:?}", Validator::new(SECRET));
        assert!(!shown.contains("your-256-bit-secret"));
        assert!(shown.contains("<redacted>"));
    }
}
