// SPDX-License-Identifier: MIT OR Apache-2.0
//! Loopback test: the object store client talks to a small hyper server that
//! keeps objects in memory and checks the SigV4 headers it receives.

use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    body::Incoming, server::conn::http1, service::service_fn, Method, Request, Response, StatusCode,
};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tpt_app_bim_persist::{
    object_store::{ObjectStore, ObjectStoreConfig, StoreError},
    sigv4::{sha256_hex, Credentials},
};

type Objects = Arc<Mutex<HashMap<String, Bytes>>>;

const KEY: &str = "AKIAIOSFODNN7EXAMPLE";
const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

async fn start_fake_store() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let objects: Objects = Arc::new(Mutex::new(HashMap::new()));
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let objects = objects.clone();
            tokio::spawn(async move {
                let service = service_fn(move |req: Request<Incoming>| {
                    let objects = objects.clone();
                    async move { Ok::<_, Infallible>(handle(req, objects).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    addr
}

async fn handle(req: Request<Incoming>, objects: Objects) -> Response<Full<Bytes>> {
    // Every request must be signed with the expected key, and the declared
    // payload hash must match the body that actually arrived.
    let auth = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let declared_hash = req
        .headers()
        .get("x-amz-content-sha256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let body = req.into_body().collect().await.unwrap().to_bytes();

    if !auth.starts_with(&format!("AWS4-HMAC-SHA256 Credential={KEY}/"))
        || declared_hash != sha256_hex(&body)
    {
        return reply(StatusCode::FORBIDDEN, Bytes::from_static(b"bad signature"));
    }

    let mut map = objects.lock().unwrap();
    match method {
        Method::PUT => {
            map.insert(path, body);
            reply(StatusCode::OK, Bytes::new())
        }
        Method::GET => match map.get(&path) {
            Some(b) => reply(StatusCode::OK, b.clone()),
            None => reply(StatusCode::NOT_FOUND, Bytes::new()),
        },
        Method::DELETE => match map.remove(&path) {
            Some(_) => reply(StatusCode::NO_CONTENT, Bytes::new()),
            None => reply(StatusCode::NOT_FOUND, Bytes::new()),
        },
        _ => reply(StatusCode::METHOD_NOT_ALLOWED, Bytes::new()),
    }
}

fn reply(status: StatusCode, body: Bytes) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::new(body))
        .unwrap()
}

fn client(addr: SocketAddr) -> ObjectStore {
    ObjectStore::new(ObjectStoreConfig {
        endpoint: format!("http://{addr}"),
        region: "us-east-1".into(),
        credentials: Credentials::new(KEY, SECRET),
    })
    .unwrap()
}

#[tokio::test]
async fn put_get_delete_round_trip() {
    let store = client(start_fake_store().await);
    let body = Bytes::from_static(b"IFC-STEP-DATA");

    store
        .put("models", "project-1/model a.ifc", body.clone())
        .await
        .unwrap();
    assert_eq!(
        store.get("models", "project-1/model a.ifc").await.unwrap(),
        body
    );

    store
        .delete("models", "project-1/model a.ifc")
        .await
        .unwrap();
    assert!(matches!(
        store.get("models", "project-1/model a.ifc").await,
        Err(StoreError::NotFound)
    ));
}

#[tokio::test]
async fn delete_missing_object_is_not_found() {
    let store = client(start_fake_store().await);
    assert!(matches!(
        store.delete("models", "nope").await,
        Err(StoreError::NotFound)
    ));
}

#[tokio::test]
async fn overwrite_replaces_content() {
    let store = client(start_fake_store().await);
    store
        .put("b", "k", Bytes::from_static(b"one"))
        .await
        .unwrap();
    store
        .put("b", "k", Bytes::from_static(b"two"))
        .await
        .unwrap();
    assert_eq!(
        store.get("b", "k").await.unwrap(),
        Bytes::from_static(b"two")
    );
}

#[tokio::test]
async fn unreachable_endpoint_is_io_error() {
    // Port 1 on loopback is not listening.
    let store = client("127.0.0.1:1".parse().unwrap());
    assert!(matches!(store.get("b", "k").await, Err(StoreError::Io(_))));
}
