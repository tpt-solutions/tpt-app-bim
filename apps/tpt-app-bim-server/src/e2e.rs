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

use crate::config::{BlobSettings, ServiceConfig};
use crate::services::build;

/// Both tests reset the same database, so they run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const SAMPLE: &[u8] = include_bytes!("../../../crates/tpt-app-bim-api/tests/fixtures/sample.ifc");
const TENANT_A: &str = "00000000-0000-0000-0000-00000000000a";
const TENANT_B: &str = "00000000-0000-0000-0000-00000000000b";
const PROJECT_A: &str = "00000000-0000-0000-0000-000000000010";
const APP_ROLE: &str = "tpt_app_test";
const BUCKET: &str = "models";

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
    for m in tpt_app_bim_persist::migrate::MIGRATIONS {
        client.batch_execute(m.sql).await.expect("apply migration");
    }
    client
        .batch_execute(&format!(
            "DO $$ BEGIN \
               IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{APP_ROLE}') THEN \
                 CREATE ROLE {APP_ROLE} LOGIN; \
               END IF; \
             END $$; \
             GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \n             GRANT EXECUTE ON FUNCTION recover_unfinished_clash_checks() TO {APP_ROLE};"
        ))
        .await
        .expect("create app role");
}

fn bearer(tenant: &str) -> String {
    let payload = format!(
        r#"{{"sub":"00000000-0000-0000-0000-0000000000e1","tenant_id":"{tenant}","exp":2000000000,"iss":"https://issuer.example/auth/v1"}}"#
    );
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
    let _serial = SERIAL.lock().await;
    reset_database(&admin_url).await;
    let (s3_addr, objects) = start_fake_s3().await;

    // Seed a project for tenant A through the adapter, as the app role.
    let seed = Db::new(pool(app_url.parse().unwrap(), 2).unwrap());
    seed.create_project(TENANT_A, PROJECT_A, "Seed project")
        .await
        .unwrap();

    let (svc, _jobs) = build(&ServiceConfig {
        database_url: app_url,
        pool_size: 4,
        max_upload_bytes: 64 * 1024 * 1024,
        blobs: BlobSettings::S3 {
            endpoint: format!("http://{s3_addr}"),
            region: "us-east-1".into(),
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            bucket: BUCKET.into(),
        },
        jwt_secret: SECRET.as_bytes().to_vec(),
        jwt_issuer: "https://issuer.example/auth/v1".into(),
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

#[tokio::test]
async fn sweep_removes_stale_pending_model_and_its_blob() {
    let (Ok(admin_url), Ok(_app)) = (
        std::env::var("TPT_TEST_DATABASE_URL"),
        std::env::var("TPT_TEST_APP_DATABASE_URL"),
    ) else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL and TPT_TEST_APP_DATABASE_URL not both set");
        return;
    };
    let _serial = SERIAL.lock().await;
    reset_database(&admin_url).await;
    let (s3_addr, objects) = start_fake_s3().await;

    // Simulate an upload that died after the blob was stored but before it was marked ready.
    let stale_id = "00000000-0000-0000-0000-0000000000c1";
    let stale_key = format!("projects/{PROJECT_A}/models/{stale_id}.ifc");
    let admin: Config = admin_url.parse().unwrap();
    let db = Db::new(pool(admin.clone(), 2).unwrap());
    db.create_project(TENANT_A, PROJECT_A, "Seed project")
        .await
        .unwrap();
    let (client, connection) = admin.connect(NoTls).await.unwrap();
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client
        .execute(
            "INSERT INTO models (id, project_id, name, object_key, status, created_at) \
             VALUES ($1::text::uuid, $2::text::uuid, 'stale', $3, 'pending', NOW() - INTERVAL '2 hours')",
            &[&stale_id, &PROJECT_A, &stale_key],
        )
        .await
        .unwrap();
    objects
        .lock()
        .unwrap()
        .insert(format!("/{BUCKET}/{stale_key}"), Bytes::from_static(SAMPLE));

    let blobs = crate::services::build_blobs(&BlobSettings::S3 {
        endpoint: format!("http://{s3_addr}"),
        region: "us-east-1".into(),
        access_key: "AKIAIOSFODNN7EXAMPLE".into(),
        secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        bucket: BUCKET.into(),
    })
    .unwrap();

    let report = crate::sweep::run(&db, &blobs, 3600).await.unwrap();
    assert_eq!(report.removed, 1, "{report:?}");
    assert_eq!(report.failed, 0);
    assert!(objects.lock().unwrap().is_empty(), "blob left behind");

    let rows: i64 = client
        .query_one(
            "SELECT count(*) FROM models WHERE id = $1::text::uuid",
            &[&stale_id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(rows, 0, "pending row left behind");
}

#[tokio::test]
async fn issues_over_http_on_the_real_database() {
    let (Ok(admin_url), Ok(app_url)) = (
        std::env::var("TPT_TEST_DATABASE_URL"),
        std::env::var("TPT_TEST_APP_DATABASE_URL"),
    ) else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL and TPT_TEST_APP_DATABASE_URL not both set");
        return;
    };
    let _serial = SERIAL.lock().await;
    reset_database(&admin_url).await;

    let seed = Db::new(pool(app_url.parse().unwrap(), 2).unwrap());
    seed.create_project(TENANT_A, PROJECT_A, "Seed project")
        .await
        .unwrap();
    let (svc, _jobs) = build(&ServiceConfig {
        database_url: app_url,
        pool_size: 4,
        max_upload_bytes: 64 * 1024 * 1024,
        blobs: BlobSettings::S3 {
            endpoint: "http://127.0.0.1:9".into(),
            region: "us-east-1".into(),
            access_key: "ak".into(),
            secret_key: "sk".into(),
            bucket: BUCKET.into(),
        },
        jwt_secret: SECRET.as_bytes().to_vec(),
        jwt_issuer: "https://issuer.example/auth/v1".into(),
    })
    .expect("services build");

    let issues_uri = format!("/api/v1/projects/{PROJECT_A}/issues");
    let (status, created) = call(
        &svc,
        Method::POST,
        &issues_uri,
        TENANT_A,
        br#"{"title":"Beam clash"}"#.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(
        created.contains(r#""created_by":"00000000-0000-0000-0000-0000000000e1""#),
        "{created}"
    );
    let id = created
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("id")
        .to_string();

    let patch = Request::builder()
        .method(Method::PATCH)
        .uri(format!("{issues_uri}/{id}"))
        .header(header::AUTHORIZATION, bearer(TENANT_A))
        .body(Full::new(Bytes::from_static(br#"{"status":"resolved"}"#)))
        .unwrap();
    let res = handle(Some(&svc), patch).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(body.contains(r#""status":"resolved""#), "{body}");

    let (_, list_a) = call(&svc, Method::GET, &issues_uri, TENANT_A, vec![]).await;
    assert!(
        list_a.contains("Beam clash") && list_a.contains("resolved"),
        "{list_a}"
    );
    let (_, list_b) = call(&svc, Method::GET, &issues_uri, TENANT_B, vec![]).await;
    assert_eq!(list_b, "[]");
}

/// A check left `pending` by a previous run is put back on the queue at startup, through the
/// app role and the owner-only recovery function (ADR-0013).
#[tokio::test]
async fn unfinished_clash_check_is_requeued_on_the_real_database() {
    let (Ok(admin_url), Ok(app_url)) = (
        std::env::var("TPT_TEST_DATABASE_URL"),
        std::env::var("TPT_TEST_APP_DATABASE_URL"),
    ) else {
        eprintln!("skipping: TPT_TEST_DATABASE_URL and TPT_TEST_APP_DATABASE_URL not both set");
        return;
    };
    let _serial = SERIAL.lock().await;
    reset_database(&admin_url).await;
    let (s3_addr, _objects) = start_fake_s3().await;

    const MODEL: &str = "00000000-0000-0000-0000-0000000000a1";
    const CLASH: &str = "00000000-0000-0000-0000-0000000000c1";
    let seed = Db::new(pool(app_url.parse().unwrap(), 2).unwrap());
    seed.create_project(TENANT_A, PROJECT_A, "Seed project")
        .await
        .unwrap();
    seed.create_model(
        TENANT_A,
        MODEL,
        PROJECT_A,
        "Structure",
        "models/a/structure.ifc",
    )
    .await
    .unwrap();
    // A model is visible only once its upload is confirmed, as in a real upload.
    assert!(seed.mark_model_ready(TENANT_A, MODEL).await.unwrap());
    seed.create_clash(TENANT_A, CLASH, PROJECT_A, MODEL, MODEL, 0.0)
        .await
        .unwrap();

    // The "restart": a fresh services value, with no queued jobs in memory.
    let (svc, mut jobs) = build(&ServiceConfig {
        database_url: app_url,
        pool_size: 4,
        max_upload_bytes: 64 * 1024 * 1024,
        blobs: BlobSettings::S3 {
            endpoint: format!("http://{s3_addr}"),
            region: "us-east-1".into(),
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            bucket: BUCKET.into(),
        },
        jwt_secret: SECRET.as_bytes().to_vec(),
        jwt_issuer: "https://issuer.example/auth/v1".into(),
    })
    .expect("services build");

    let queued = tpt_app_bim_api::requeue_unfinished_clashes(&svc)
        .await
        .expect("requeue");
    assert_eq!(queued, 1);
    let job = jobs.try_recv().expect("the pending check is queued");
    assert_eq!(job.tenant, TENANT_A);
    assert_eq!(job.record.id, CLASH);
    assert_eq!(
        job.model_keys,
        vec!["models/a/structure.ifc", "models/a/structure.ifc"]
    );
}
