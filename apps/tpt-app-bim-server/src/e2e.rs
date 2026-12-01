// SPDX-License-Identifier: MIT OR Apache-2.0
//! Full-stack test: HTTP handler -> JWT -> IFC parse -> S3 (signed) -> Postgres (RLS).
//!
//! Needs two environment variables, both pointing at a DISPOSABLE database:
//!   TPT_TEST_DATABASE_URL      admin role; the test drops and recreates `public`
//!   TPT_TEST_APP_DATABASE_URL  the app role `tpt_app_test` the test creates
//! Without them the test is skipped. The object store is an in-memory loopback fake.

use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use http::{header, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::{body::Incoming, server::conn::http1, service::service_fn, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio_postgres::{Config, NoTls};
use tpt_app_bim_api::{handle, Services};
use tpt_app_bim_auth::sign_hs256;
use tpt_app_bim_persist::postgres::{pool, Db};

use crate::config::ServiceConfig;
use crate::services::build;

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const SAMPLE: &[u8] = include_bytes!("../../../crates/tpt-app-bim-api/tests/fixtures/sample.ifc");
const TENANT_A: &str = "00000000-0000-0000-0000-00000000000a";
const TENANT_B: &str = "00000000-0000-0000-0000-00000000000b";
const PROJECT_A: &str = "00000000-0000-0000-0000-000000000010";
const APP_ROLE: &str = "tpt_app_test";
const BUCKET: &str = "models";

const MIGRATIONS: &[&str] = &[
    include_str!("../../../migrations/0001_projects.sql"),
    include_str!("../../../migrations/0002_models.sql"),
    include_str!("../../../migrations/0003_clash_checks.sql"),
    include_str!("../../../migrations/0004_issues.sql"),
    include_str!("../../../migrations/0005_row_level_security.sql"),
];

type Objects = Arc<Mutex<HashMap<String, Bytes>>>;

/// Loopback object store. Rejects requests that lack a SigV4 authorization header.
async fn start_fake_s3() -> (SocketAddr, Objects) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let objects: Objects = Arc::new(Mutex::new(HashMap::new()));
    let store = objects.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let store = store.clone();
            tokio::spawn(async move {
                let service = service_fn(move |req: Request<Incoming>| {
                    let store = store.clone();
                    async move { Ok::<_, Infallible>(fake_s3(req, store).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (addr, objects)
}

async fn fake_s3(req: Request<Incoming>, objects: Objects) -> Response<Full<Bytes>> {
    let signed = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("AWS4-HMAC-SHA256 Credential="));
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let body = req.into_body().collect().await.unwrap().to_bytes();
    let status = if !signed {
        StatusCode::FORBIDDEN
    } else if method == Method::PUT {
        objects.lock().unwrap().insert(path, body);
        StatusCode::OK
    } else if method == Method::DELETE {
        objects.lock().unwrap().remove(&path);
        StatusCode::NO_CONTENT
    } else if method == Method::GET {
        return match objects.lock().unwrap().get(&path) {
            Some(b) => Response::new(Full::new(b.clone())),
            None => status_only(StatusCode::NOT_FOUND),
        };
    } else {
        StatusCode::METHOD_NOT_ALLOWED
    };
    status_only(status)
}

fn status_only(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()))
        .unwrap()
}

async fn reset_database(admin_url: &str) {
    let config: Config = admin_url.parse().expect("valid TPT_TEST_DATABASE_URL");
    let (client, connection) = config.connect(NoTls).await.expect("admin connection");
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client
        .batch_execute("DROP SCHEMA IF EXISTS public CASCADE; CREATE SCHEMA public;")
        .await
        .expect("reset schema");
    for sql in MIGRATIONS {
        client.batch_execute(sql).await.expect("apply migration");
    }
    client
        .batch_execute(&format!(
            "DO $$ BEGIN \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{APP_ROLE}') THEN \
                 CREATE ROLE {APP_ROLE} LOGIN; \
               END IF; \
             END $$; \
             GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE};"
        ))
        .await
        .expect("create app role");
}

fn bearer(tenant: &str) -> String {
    let payload = format!(r#"{{"sub":"user-1","tenant_id":"{tenant}","exp":2000000000}}"#);
    format!("Bearer {}", sign_hs256(&payload, SECRET.as_bytes()))
}

async fn call(
    svc: &impl Services,
    method: Method,
    uri: &str,
    tenant: &str,
    body: Vec<u8>,
) -> (StatusCode, String) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, bearer(tenant))
        .body(Full::new(Bytes::from(body)))
        .unwrap();
    let res = handle(Some(svc), req).await;
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn upload_list_get_with_tenant_isolation() {
    let (Ok(admin_url), Ok(app_url)) = (
        std::env::var("TPT_TEST_DATABASE_URL"),
        std::env::var("TPT_TEST_APP_DATABASE_URL"),
    ) else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL and TPT_TEST_APP_DATABASE_URL not both set");
        return;
    };
    reset_database(&admin_url).await;
    let (s3_addr, objects) = start_fake_s3().await;

    // Seed a project for tenant A through the adapter, as the app role.
    let seed = Db::new(pool(app_url.parse().unwrap(), 2).unwrap());
    seed.create_project(TENANT_A, PROJECT_A, "Seed project")
        .await
        .unwrap();

    let svc = build(&ServiceConfig {
        database_url: app_url,
        pool_size: 4,
        s3_endpoint: format!("http://{s3_addr}"),
        s3_region: "us-east-1".into(),
        s3_access_key: "AKIAIOSFODNN7EXAMPLE".into(),
        s3_secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        s3_bucket: BUCKET.into(),
        jwt_secret: SECRET.as_bytes().to_vec(),
    })
    .expect("services build");

    let models_uri = format!("/api/v1/projects/{PROJECT_A}/models");

    // Upload as tenant A.
    let (status, body) = call(&svc, Method::POST, &models_uri, TENANT_A, SAMPLE.to_vec()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        body.contains(r#""name":"Riverside Office Building""#),
        "{body}"
    );
    let model_id = body
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("id")
        .to_string();

    // The object landed in the bucket, at the path the signed request used.
    {
        let stored = objects.lock().unwrap();
        let key = format!("/{BUCKET}/projects/{PROJECT_A}/models/{model_id}.ifc");
        assert_eq!(
            stored.get(&key).map(Bytes::as_ref),
            Some(SAMPLE),
            "keys: {:?}",
            stored.keys()
        );
    }

    // Tenant A sees the model; tenant B sees nothing and cannot fetch it.
    let (status, list_a) = call(&svc, Method::GET, &models_uri, TENANT_A, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(list_a.contains(&model_id), "{list_a}");
    let (_, list_b) = call(&svc, Method::GET, &models_uri, TENANT_B, vec![]).await;
    assert_eq!(list_b, "[]");

    let one = format!("{models_uri}/{model_id}");
    let (status, _) = call(&svc, Method::GET, &one, TENANT_A, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&svc, Method::GET, &one, TENANT_B, vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Tenant B cannot upload into tenant A's project, and no blob is left behind.
    let before = objects.lock().unwrap().len();
    let (status, _) = call(&svc, Method::POST, &models_uri, TENANT_B, SAMPLE.to_vec()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        objects.lock().unwrap().len(),
        before,
        "orphan blob left behind"
    );

    // Projects over HTTP: tenant B creates one, and tenant A never sees it.
    let (status, created) = call(
        &svc,
        Method::POST,
        "/api/v1/projects",
        TENANT_B,
        br#"{"name":"Tenant B site"}"#.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (_, list_b) = call(&svc, Method::GET, "/api/v1/projects", TENANT_B, vec![]).await;
    assert!(list_b.contains("Tenant B site"), "{list_b}");
    let (_, list_a) = call(&svc, Method::GET, "/api/v1/projects", TENANT_A, vec![]).await;
    assert!(
        list_a.contains("Seed project") && !list_a.contains("Tenant B site"),
        "{list_a}"
    );
}
