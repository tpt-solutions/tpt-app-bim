// SPDX-License-Identifier: MIT OR Apache-2.0
//! Minimal S3-compatible object store client (MinIO or AWS S3).
//!
//! Path-style addressing (`/bucket/key`), which MinIO requires. Requests are
//! signed with [`crate::sigv4`]. The endpoint must be plain `http://`: TLS
//! terminates at the ingress (docs/adr/0002), so the store is reached on a
//! private network.

use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

use crate::sigv4::{self, Credentials, SignRequest};

/// Connection settings for one object store.
#[derive(Clone)]
pub struct ObjectStoreConfig {
    /// `http://host:port`. Must be plain HTTP.
    pub endpoint: String,
    pub region: String,
    pub credentials: Credentials,
}

/// Client for one object store endpoint.
#[derive(Clone)]
pub struct ObjectStore {
    authority: String,
    region: String,
    credentials: Credentials,
}

/// Errors from object store operations.
#[derive(Debug)]
pub enum StoreError {
    /// The endpoint is not a usable plain `http://host[:port]` URL.
    BadEndpoint(String),
    /// Object does not exist (HTTP 404).
    NotFound,
    /// Any other non-2xx response, with the status code.
    Status(StatusCode),
    /// Connection or I/O failure.
    Io(std::io::Error),
    /// HTTP protocol failure.
    Http(hyper::Error),
    /// Request construction failure.
    Request(http::Error),
    /// Signing failure (malformed timestamp).
    Sign(sigv4::SignError),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::BadEndpoint(e) => write!(f, "bad object store endpoint: {e}"),
            StoreError::NotFound => write!(f, "object not found"),
            StoreError::Status(s) => write!(f, "object store returned {s}"),
            StoreError::Io(e) => write!(f, "object store I/O error: {e}"),
            StoreError::Http(e) => write!(f, "object store HTTP error: {e}"),
            StoreError::Request(e) => write!(f, "object store request error: {e}"),
            StoreError::Sign(e) => write!(f, "object store signing error: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<hyper::Error> for StoreError {
    fn from(e: hyper::Error) -> Self {
        StoreError::Http(e)
    }
}

impl From<http::Error> for StoreError {
    fn from(e: http::Error) -> Self {
        StoreError::Request(e)
    }
}

impl From<sigv4::SignError> for StoreError {
    fn from(e: sigv4::SignError) -> Self {
        StoreError::Sign(e)
    }
}

impl ObjectStore {
    pub fn new(config: ObjectStoreConfig) -> Result<Self, StoreError> {
        let rest = config
            .endpoint
            .strip_prefix("http://")
            .ok_or_else(|| StoreError::BadEndpoint("must start with http://".into()))?;
        let authority = rest.trim_end_matches('/');
        if authority.is_empty() || authority.contains('/') {
            return Err(StoreError::BadEndpoint(
                "expected http://host[:port] with no path".into(),
            ));
        }
        Ok(Self {
            authority: authority.to_string(),
            region: config.region,
            credentials: config.credentials,
        })
    }

    /// Store `body` at `bucket/key`, overwriting any existing object.
    pub async fn put(&self, bucket: &str, key: &str, body: Bytes) -> Result<(), StoreError> {
        self.send(Method::PUT, bucket, key, body).await.map(|_| ())
    }

    /// Fetch the object at `bucket/key`.
    pub async fn get(&self, bucket: &str, key: &str) -> Result<Bytes, StoreError> {
        self.send(Method::GET, bucket, key, Bytes::new()).await
    }

    /// Delete the object at `bucket/key`. Returns `NotFound` if it does not exist.
    pub async fn delete(&self, bucket: &str, key: &str) -> Result<(), StoreError> {
        self.send(Method::DELETE, bucket, key, Bytes::new())
            .await
            .map(|_| ())
    }

    async fn send(
        &self,
        method: Method,
        bucket: &str,
        key: &str,
        body: Bytes,
    ) -> Result<Bytes, StoreError> {
        let path = format!(
            "/{}/{}",
            sigv4::uri_encode(bucket, true),
            sigv4::uri_encode(key, false)
        );
        let payload_sha256 = sigv4::sha256_hex(&body);
        let amz_date = amz_date(now_unix_secs());
        let signed = sigv4::sign(
            &self.credentials,
            &SignRequest {
                method: method.as_str(),
                host: &self.authority,
                path: &path,
                query: &[],
                headers: &[],
                payload_sha256: &payload_sha256,
                amz_date: &amz_date,
                region: &self.region,
                service: "s3",
            },
        )?;

        let stream = TcpStream::connect(&self.authority).await?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            // The connection task ends when the request completes; errors surface through `send_request`.
            let _ = connection.await;
        });

        let request = Request::builder()
            .method(method)
            .uri(&path)
            .header(hyper::header::HOST, &self.authority)
            .header(hyper::header::AUTHORIZATION, &signed.authorization)
            .header("x-amz-date", &signed.amz_date)
            .header("x-amz-content-sha256", &signed.payload_sha256)
            .header(hyper::header::CONTENT_LENGTH, body.len())
            .body(Full::new(body))?;

        let response = sender.send_request(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();

        if status == StatusCode::NOT_FOUND {
            Err(StoreError::NotFound)
        } else if status.is_success() {
            Ok(bytes)
        } else {
            Err(StoreError::Status(status))
        }
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Format Unix seconds as SigV4 `x-amz-date` (`YYYYMMDDTHHMMSSZ`, UTC).
pub fn amz_date(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    )
}

// Howard Hinnant's days-to-civil algorithm, proleptic Gregorian, days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_timestamps() {
        // 2013-05-24T00:00:00Z, the date used in the AWS signing example.
        assert_eq!(amz_date(1_369_353_600), "20130524T000000Z");
        assert_eq!(amz_date(0), "19700101T000000Z");
        // 2000-02-29T23:59:59Z (leap day).
        assert_eq!(amz_date(951_868_799), "20000229T235959Z");
    }

    #[test]
    fn rejects_non_http_endpoints() {
        let creds = Credentials::new("a", "b");
        let mk = |endpoint: &str| {
            ObjectStore::new(ObjectStoreConfig {
                endpoint: endpoint.into(),
                region: "us-east-1".into(),
                credentials: creds.clone(),
            })
        };
        assert!(matches!(
            mk("https://s3.example.com"),
            Err(StoreError::BadEndpoint(_))
        ));
        assert!(matches!(mk("http://"), Err(StoreError::BadEndpoint(_))));
        assert!(matches!(
            mk("http://host:9000/prefix"),
            Err(StoreError::BadEndpoint(_))
        ));
        assert!(mk("http://127.0.0.1:9000/").is_ok());
    }
}
