// SPDX-License-Identifier: MIT OR Apache-2.0
//! Environment configuration. Pure: takes a lookup function, so tests need no real environment.
//!
//! Services (database, object store, JWT) are all-or-nothing. With none set,
//! the server runs and model routes return 503. With some set but not all,
//! startup fails, so a half-configured deployment cannot run silently.

use std::fmt;

/// Minimum JWT secret length in bytes. HS256 needs a key at least as long as the hash output.
pub const MIN_JWT_SECRET_LEN: usize = 32;

const SERVICE_VARS: &[&str] = &[
    "TPT_DATABASE_URL",
    "TPT_S3_ENDPOINT",
    "TPT_S3_ACCESS_KEY",
    "TPT_S3_SECRET_KEY",
    "TPT_S3_BUCKET",
    "TPT_JWT_SECRET",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub bind: String,
    pub services: Option<ServiceConfig>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServiceConfig {
    /// Postgres connection string. Must name a non-superuser role (RLS applies only to it).
    pub database_url: String,
    pub pool_size: usize,
    /// `http://host:port`. Plain HTTP only (ADR-0002).
    pub s3_endpoint: String,
    pub s3_region: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    pub s3_bucket: String,
    pub jwt_secret: Vec<u8>,
    /// Required `iss` claim. Optional. See ADR-0009.
    pub jwt_issuer: Option<String>,
}

// Redact secrets so a stray `{:?}` cannot leak them into logs.
impl fmt::Debug for ServiceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceConfig")
            .field("database_url", &"<redacted>")
            .field("pool_size", &self.pool_size)
            .field("s3_endpoint", &self.s3_endpoint)
            .field("s3_region", &self.s3_region)
            .field("s3_access_key", &"<redacted>")
            .field("s3_secret_key", &"<redacted>")
            .field("s3_bucket", &self.s3_bucket)
            .field("jwt_secret", &"<redacted>")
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

/// Read configuration through `get`, which returns `None` for unset variables.
pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
    let bind = get("TPT_BIND").unwrap_or_else(|| "0.0.0.0:8080".to_string());

    let any_set = SERVICE_VARS.iter().any(|v| get(v).is_some());
    if !any_set {
        return Ok(Config {
            bind,
            services: None,
        });
    }

    let missing: Vec<&'static str> = SERVICE_VARS
        .iter()
        .copied()
        .filter(|v| get(v).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(ConfigError::Partial { missing });
    }

    let jwt_secret = get("TPT_JWT_SECRET").expect("checked above").into_bytes();
    if jwt_secret.len() < MIN_JWT_SECRET_LEN {
        return Err(ConfigError::Invalid(
            "TPT_JWT_SECRET",
            format!("must be at least {MIN_JWT_SECRET_LEN} bytes"),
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

    let s3_endpoint = get("TPT_S3_ENDPOINT").expect("checked above");
    if !s3_endpoint.starts_with("http://") {
        return Err(ConfigError::Invalid(
            "TPT_S3_ENDPOINT",
            "must be http:// (TLS terminates at the ingress; ADR-0002)".into(),
        ));
    }

    Ok(Config {
        bind,
        services: Some(ServiceConfig {
            database_url: get("TPT_DATABASE_URL").expect("checked above"),
            pool_size,
            s3_endpoint,
            s3_region: get("TPT_S3_REGION").unwrap_or_else(|| "us-east-1".to_string()),
            s3_access_key: get("TPT_S3_ACCESS_KEY").expect("checked above"),
            s3_secret_key: get("TPT_S3_SECRET_KEY").expect("checked above"),
            s3_bucket: get("TPT_S3_BUCKET").expect("checked above"),
            jwt_secret,
            jwt_issuer: get("TPT_JWT_ISSUER").filter(|s| !s.is_empty()),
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

    fn full() -> Vec<(&'static str, &'static str)> {
        vec![
            ("TPT_DATABASE_URL", "postgres://app@db:5432/tpt"),
            ("TPT_S3_ENDPOINT", "http://minio:9000"),
            ("TPT_S3_ACCESS_KEY", "ak"),
            ("TPT_S3_SECRET_KEY", "sk"),
            ("TPT_S3_BUCKET", "models"),
            ("TPT_JWT_SECRET", SECRET),
        ]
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
        assert_eq!(s.s3_region, "us-east-1");
        assert_eq!(s.jwt_secret, SECRET.as_bytes());
        assert_eq!(s.jwt_issuer, None);
    }

    #[test]
    fn issuer_is_read_when_set() {
        let mut vars = full();
        vars.push(("TPT_JWT_ISSUER", "https://issuer.example/auth/v1"));
        let s = from_lookup(lookup(&vars)).unwrap().services.unwrap();
        assert_eq!(
            s.jwt_issuer.as_deref(),
            Some("https://issuer.example/auth/v1")
        );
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
