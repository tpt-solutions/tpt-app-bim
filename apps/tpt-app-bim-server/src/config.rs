// SPDX-License-Identifier: MIT OR Apache-2.0
//! Environment configuration. Pure: takes a lookup function, so tests need no real environment.
//!
//! Services (database, blob storage, JWT) are all-or-nothing. With none set,
//! the server runs and model routes return 503. With some set but not all,
//! startup fails, so a half-configured deployment cannot run silently.
//!
//! Blob storage is either S3 (`TPT_S3_*`, for deployments) or a directory (`TPT_BLOB_DIR`, for
//! running on one desktop). The two cannot be combined.

use std::fmt;
use std::path::PathBuf;

/// Minimum JWT secret length in bytes. HS256 needs a key at least as long as the hash output.
pub const MIN_JWT_SECRET_LEN: usize = 32;

/// The upload cap when `TPT_MAX_UPLOAD_MB` is not set, and the largest the variable accepts.
pub const DEFAULT_MAX_UPLOAD_MB: usize = 64;
pub const MAX_UPLOAD_MB: usize = 256;

/// Variables every service configuration needs, whatever the blob storage.
const CORE_VARS: &[&str] = &["TPT_DATABASE_URL", "TPT_JWT_SECRET", "TPT_JWT_ISSUER"];

/// Variables for S3 blob storage. All four are needed together.
const S3_VARS: &[&str] = &[
    "TPT_S3_ENDPOINT",
    "TPT_S3_ACCESS_KEY",
    "TPT_S3_SECRET_KEY",
    "TPT_S3_BUCKET",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub bind: String,
    pub services: Option<ServiceConfig>,
}

/// Where uploaded files are kept.
#[derive(Clone, PartialEq, Eq)]
pub enum BlobSettings {
    /// An S3-compatible store. `endpoint` is `http://host:port`: plain HTTP only (ADR-0002).
    S3 {
        endpoint: String,
        region: String,
        access_key: String,
        secret_key: String,
        bucket: String,
    },
    /// A directory on this machine (`TPT_BLOB_DIR`). For running the whole app on one desktop.
    /// Not shared between replicas.
    Dir(PathBuf),
}

// Redact keys so a stray `{:?}` cannot leak them into logs.
impl fmt::Debug for BlobSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlobSettings::S3 {
                endpoint,
                region,
                bucket,
                ..
            } => f
                .debug_struct("S3")
                .field("endpoint", endpoint)
                .field("region", region)
                .field("access_key", &"<redacted>")
                .field("secret_key", &"<redacted>")
                .field("bucket", bucket)
                .finish(),
            BlobSettings::Dir(dir) => f.debug_tuple("Dir").field(dir).finish(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServiceConfig {
    /// Postgres connection string. Must name a non-superuser role (RLS applies only to it).
    pub database_url: String,
    pub pool_size: usize,
    /// Largest upload accepted, in bytes (`TPT_MAX_UPLOAD_MB`, default 64).
    pub max_upload_bytes: usize,
    pub blobs: BlobSettings,
    pub jwt_secret: Vec<u8>,
    /// Required `iss` claim. See ADR-0009.
    pub jwt_issuer: String,
}

// Redact secrets so a stray `{:?}` cannot leak them into logs.
impl fmt::Debug for ServiceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceConfig")
            .field("database_url", &"<redacted>")
            .field("pool_size", &self.pool_size)
            .field("blobs", &self.blobs)
            .field("jwt_secret", &"<redacted>")
            .field("jwt_issuer", &self.jwt_issuer)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// Some service variables are set and these required ones are not.
    Partial { missing: Vec<&'static str> },
    /// A value is present but not usable.
    Invalid(&'static str, String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Partial { missing } => write!(
                f,
                "service configuration is incomplete; missing: {}",
                missing.join(", ")
            ),
            ConfigError::Invalid(var, why) => write!(f, "{var}: {why}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// A variable's value, or None if it is unset or empty.
fn present(get: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get(name).filter(|s| !s.is_empty())
}

/// Read blob storage settings. Used by the server and by `sweep`, which needs no JWT settings.
pub fn blobs_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> Result<BlobSettings, ConfigError> {
    let s3_set = S3_VARS.iter().any(|v| present(&get, v).is_some());
    if let Some(dir) = present(&get, "TPT_BLOB_DIR") {
        if s3_set {
            return Err(ConfigError::Invalid(
                "TPT_BLOB_DIR",
                "set either TPT_BLOB_DIR or the TPT_S3_* variables, not both".into(),
            ));
        }
        return Ok(BlobSettings::Dir(PathBuf::from(dir)));
    }

    let missing: Vec<&'static str> = S3_VARS
        .iter()
        .copied()
        .filter(|v| present(&get, v).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(ConfigError::Partial { missing });
    }
    let endpoint = present(&get, "TPT_S3_ENDPOINT").expect("checked above");
    if !endpoint.starts_with("http://") {
        return Err(ConfigError::Invalid(
            "TPT_S3_ENDPOINT",
            "must be http:// (TLS terminates at the ingress; ADR-0002)".into(),
        ));
    }
    Ok(BlobSettings::S3 {
        endpoint,
        region: present(&get, "TPT_S3_REGION").unwrap_or_else(|| "us-east-1".to_string()),
        access_key: present(&get, "TPT_S3_ACCESS_KEY").expect("checked above"),
        secret_key: present(&get, "TPT_S3_SECRET_KEY").expect("checked above"),
        bucket: present(&get, "TPT_S3_BUCKET").expect("checked above"),
    })
}

/// Read configuration through `get`, which returns `None` for unset variables.
pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
    let bind = get("TPT_BIND").unwrap_or_else(|| "0.0.0.0:8080".to_string());

    let any_set = CORE_VARS.iter().any(|v| present(&get, v).is_some())
        || present(&get, "TPT_BLOB_DIR").is_some()
        || S3_VARS.iter().any(|v| present(&get, v).is_some());
    if !any_set {
        return Ok(Config {
            bind,
            services: None,
        });
    }

    let missing: Vec<&'static str> = CORE_VARS
        .iter()
        .copied()
        .filter(|v| present(&get, v).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(ConfigError::Partial { missing });
    }

    // The issuer is required. Without it, a token signed with the shared secret by any other
    // service would be accepted (ADR-0009).
    let issuer = present(&get, "TPT_JWT_ISSUER").expect("checked above");
    if issuer.to_ascii_uppercase().contains("REPLACE") {
        return Err(ConfigError::Invalid(
            "TPT_JWT_ISSUER",
            "is still the placeholder from the manifest; set your project's issuer".into(),
        ));
    }

    let jwt_secret = present(&get, "TPT_JWT_SECRET")
        .expect("checked above")
        .into_bytes();
    if jwt_secret.len() < MIN_JWT_SECRET_LEN {
        return Err(ConfigError::Invalid(
            "TPT_JWT_SECRET",
            format!("must be at least {MIN_JWT_SECRET_LEN} bytes"),
        ));
    }
    // The deploy manifest ships this placeholder. A server started with it would accept
    // tokens forged with a public value.
    if jwt_secret.to_ascii_uppercase().starts_with(b"REPLACE") {
        return Err(ConfigError::Invalid(
            "TPT_JWT_SECRET",
            "is still the placeholder from the manifest; set a real secret".into(),
        ));
    }

    let pool_size = match get("TPT_DATABASE_POOL") {
        None => 8,
        Some(raw) => match raw.parse::<usize>() {
            Ok(n) if (1..=256).contains(&n) => n,
            _ => {
                return Err(ConfigError::Invalid(
                    "TPT_DATABASE_POOL",
                    "must be an integer from 1 to 256".into(),
                ))
            }
        },
    };

    let max_upload_bytes = match get("TPT_MAX_UPLOAD_MB") {
        None => DEFAULT_MAX_UPLOAD_MB * 1024 * 1024,
        Some(raw) => match raw.parse::<usize>() {
            Ok(mb) if (1..=MAX_UPLOAD_MB).contains(&mb) => mb * 1024 * 1024,
            _ => {
                return Err(ConfigError::Invalid(
                    "TPT_MAX_UPLOAD_MB",
                    format!("must be an integer from 1 to {MAX_UPLOAD_MB}"),
                ))
            }
        },
    };

    let blobs = blobs_from_lookup(&get)?;

    Ok(Config {
        bind,
        services: Some(ServiceConfig {
            database_url: present(&get, "TPT_DATABASE_URL").expect("checked above"),
            pool_size,
            max_upload_bytes,
            blobs,
            jwt_secret,
            jwt_issuer: issuer,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    const SECRET: &str = "0123456789abcdef0123456789abcdef";
    const ISSUER: &str = "https://issuer.example/auth/v1";

    fn full() -> Vec<(&'static str, &'static str)> {
        vec![
            ("TPT_DATABASE_URL", "postgres://app@db:5432/tpt"),
            ("TPT_S3_ENDPOINT", "http://minio:9000"),
            ("TPT_S3_ACCESS_KEY", "ak"),
            ("TPT_S3_SECRET_KEY", "sk"),
            ("TPT_S3_BUCKET", "models"),
            ("TPT_JWT_SECRET", SECRET),
            ("TPT_JWT_ISSUER", ISSUER),
        ]
    }

    fn with_dir() -> Vec<(&'static str, &'static str)> {
        let mut vars: Vec<_> = full()
            .into_iter()
            .filter(|(k, _)| !k.starts_with("TPT_S3_"))
            .collect();
        vars.push(("TPT_BLOB_DIR", "C:/data/blobs"));
        vars
    }

    #[test]
    fn no_services_configured_is_valid() {
        let cfg = from_lookup(lookup(&[])).unwrap();
        assert_eq!(cfg.bind, "0.0.0.0:8080");
        assert!(cfg.services.is_none());
    }

    #[test]
    fn full_configuration_parses_with_defaults() {
        let cfg = from_lookup(lookup(&full())).unwrap();
        let s = cfg.services.unwrap();
        assert_eq!(s.pool_size, 8);
        assert_eq!(s.jwt_secret, SECRET.as_bytes());
        assert_eq!(s.jwt_issuer, ISSUER);
        match s.blobs {
            BlobSettings::S3 { region, bucket, .. } => {
                assert_eq!(region, "us-east-1");
                assert_eq!(bucket, "models");
            }
            other => panic!("expected S3, got {other:?}"),
        }
    }

    #[test]
    fn directory_blob_store_needs_no_s3_settings() {
        let cfg = from_lookup(lookup(&with_dir())).unwrap();
        let s = cfg.services.unwrap();
        assert_eq!(s.blobs, BlobSettings::Dir(PathBuf::from("C:/data/blobs")));
    }

    #[test]
    fn directory_and_s3_together_are_refused() {
        let mut vars = with_dir();
        vars.push(("TPT_S3_BUCKET", "models"));
        assert!(matches!(
            from_lookup(lookup(&vars)),
            Err(ConfigError::Invalid("TPT_BLOB_DIR", _))
        ));
    }

    #[test]
    fn issuer_is_required_when_services_are_configured() {
        let mut vars = full();
        vars.retain(|(k, _)| *k != "TPT_JWT_ISSUER");
        match from_lookup(lookup(&vars)) {
            Err(ConfigError::Partial { missing }) => assert_eq!(missing, vec!["TPT_JWT_ISSUER"]),
            other => panic!("expected Partial, got {other:?}"),
        }
    }

    #[test]
    fn placeholder_issuer_from_the_manifest_is_refused() {
        let mut vars = full();
        vars.retain(|(k, _)| *k != "TPT_JWT_ISSUER");
        vars.push(("TPT_JWT_ISSUER", "https://REPLACE-ME.supabase.co/auth/v1"));
        assert!(matches!(
            from_lookup(lookup(&vars)),
            Err(ConfigError::Invalid("TPT_JWT_ISSUER", _))
        ));
    }

    #[test]
    fn placeholder_secret_from_the_manifest_is_refused() {
        let mut vars = full();
        vars.retain(|(k, _)| *k != "TPT_JWT_SECRET");
        vars.push(("TPT_JWT_SECRET", "REPLACE_ME_WITH_AT_LEAST_32_RANDOM_BYTES"));
        assert!(matches!(
            from_lookup(lookup(&vars)),
            Err(ConfigError::Invalid("TPT_JWT_SECRET", _))
        ));
    }

    #[test]
    fn sweeper_needs_only_the_blob_settings() {
        // No JWT secret, no issuer, no app database URL.
        let vars = [
            ("TPT_S3_ENDPOINT", "http://minio:9000"),
            ("TPT_S3_ACCESS_KEY", "ak"),
            ("TPT_S3_SECRET_KEY", "sk"),
            ("TPT_S3_BUCKET", "models"),
        ];
        match blobs_from_lookup(lookup(&vars)).unwrap() {
            BlobSettings::S3 { bucket, region, .. } => {
                assert_eq!(bucket, "models");
                assert_eq!(region, "us-east-1");
            }
            other => panic!("expected S3, got {other:?}"),
        }
        assert_eq!(
            blobs_from_lookup(lookup(&[("TPT_BLOB_DIR", "/tmp/b")])).unwrap(),
            BlobSettings::Dir(PathBuf::from("/tmp/b"))
        );
    }

    #[test]
    fn sweeper_refuses_https_and_missing_keys() {
        let https = [
            ("TPT_S3_ENDPOINT", "https://s3.example.com"),
            ("TPT_S3_ACCESS_KEY", "ak"),
            ("TPT_S3_SECRET_KEY", "sk"),
            ("TPT_S3_BUCKET", "models"),
        ];
        assert!(matches!(
            blobs_from_lookup(lookup(&https)),
            Err(ConfigError::Invalid("TPT_S3_ENDPOINT", _))
        ));
        let no_key = [
            ("TPT_S3_ENDPOINT", "http://minio:9000"),
            ("TPT_S3_BUCKET", "models"),
        ];
        match blobs_from_lookup(lookup(&no_key)) {
            Err(ConfigError::Partial { missing }) => {
                assert_eq!(missing, vec!["TPT_S3_ACCESS_KEY", "TPT_S3_SECRET_KEY"])
            }
            other => panic!("expected Partial, got {other:?}"),
        }
    }

    #[test]
    fn partial_configuration_fails_and_names_what_is_missing() {
        let mut vars = full();
        vars.retain(|(k, _)| *k != "TPT_S3_BUCKET");
        match from_lookup(lookup(&vars)) {
            Err(ConfigError::Partial { missing }) => assert_eq!(missing, vec!["TPT_S3_BUCKET"]),
            other => panic!("expected Partial, got {other:?}"),
        }
    }

    #[test]
    fn rejects_short_jwt_secret() {
        let mut vars = full();
        vars.retain(|(k, _)| *k != "TPT_JWT_SECRET");
        vars.push(("TPT_JWT_SECRET", "short"));
        assert!(matches!(
            from_lookup(lookup(&vars)),
            Err(ConfigError::Invalid("TPT_JWT_SECRET", _))
        ));
    }

    #[test]
    fn rejects_https_object_store_endpoint() {
        let mut vars = full();
        vars.retain(|(k, _)| *k != "TPT_S3_ENDPOINT");
        vars.push(("TPT_S3_ENDPOINT", "https://s3.example.com"));
        assert!(matches!(
            from_lookup(lookup(&vars)),
            Err(ConfigError::Invalid("TPT_S3_ENDPOINT", _))
        ));
    }

    #[test]
    fn pool_size_is_bounded() {
        let mut vars = full();
        vars.push(("TPT_DATABASE_POOL", "0"));
        assert!(matches!(
            from_lookup(lookup(&vars)),
            Err(ConfigError::Invalid("TPT_DATABASE_POOL", _))
        ));
    }

    #[test]
    fn debug_output_hides_secrets() {
        let s = from_lookup(lookup(&full())).unwrap().services.unwrap();
        let shown = format!("{s:?}");
        assert!(!shown.contains(SECRET));
        assert!(!shown.contains("sk\""));
        assert!(!shown.contains("postgres://"));
    }
}

#[cfg(test)]
mod upload_cap_tests {
    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn services_with(extra: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let mut vars = vec![
            ("TPT_DATABASE_URL", "postgres://app@db:5432/tpt"),
            ("TPT_JWT_SECRET", SECRET),
            ("TPT_JWT_ISSUER", "https://issuer.example/auth/v1"),
            ("TPT_BLOB_DIR", "C:/data/blobs"),
        ];
        vars.extend_from_slice(extra);
        from_lookup(|k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn the_upload_cap_defaults_to_64_mebibytes() {
        let cfg = services_with(&[]).unwrap();
        assert_eq!(cfg.services.unwrap().max_upload_bytes, 64 * 1024 * 1024);
    }

    #[test]
    fn the_upload_cap_is_set_in_mebibytes_within_bounds() {
        let cfg = services_with(&[("TPT_MAX_UPLOAD_MB", "16")]).unwrap();
        assert_eq!(cfg.services.unwrap().max_upload_bytes, 16 * 1024 * 1024);
        for bad in ["0", "257", "lots"] {
            assert!(
                matches!(
                    services_with(&[("TPT_MAX_UPLOAD_MB", bad)]),
                    Err(ConfigError::Invalid("TPT_MAX_UPLOAD_MB", _))
                ),
                "{bad} should be refused"
            );
        }
    }
}
