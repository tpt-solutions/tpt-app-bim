// SPDX-License-Identifier: MIT OR Apache-2.0
//! HTTP handler tests against in-memory ports. No database or bucket is needed.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use bytes::Bytes;
use http::{header, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use tpt_app_bim_api::{
    handle,
    store::{
        BlobError, BlobStore, ModelRecord, ModelRepo, NewModel, ProjectRecord, ProjectRepo,
        RepoError,
    },
    Services, Unconfigured,
};
use tpt_app_bim_auth::{sign_hs256, Validator};

const SECRET: &[u8] = b"test-secret";
const SAMPLE: &[u8] = include_bytes!("fixtures/sample.ifc");
const TENANT_A: &str = "00000000-0000-0000-0000-00000000000a";
const TENANT_B: &str = "00000000-0000-0000-0000-00000000000b";
const PROJECT_A: &str = "00000000-0000-0000-0000-000000000010";
const UNKNOWN_PROJECT: &str = "00000000-0000-0000-0000-0000000000ff";

#[derive(Default)]
struct FakeBlobs {
    objects: Mutex<HashMap<String, Bytes>>,
}

impl BlobStore for FakeBlobs {
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.objects.lock().unwrap().insert(key.to_string(), body);
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.objects.lock().unwrap().remove(key);
        Ok(())
    }
}

/// Mirrors row-level security: a tenant sees only projects and models it owns.
struct FakeRepo {
    /// (owning tenant, record)
    projects: Mutex<Vec<(String, ProjectRecord)>>,
    /// (owning tenant, record)
    models: Mutex<Vec<(String, ModelRecord)>>,
}

impl FakeRepo {
    fn owns(&self, tenant: &str, project_id: &str) -> bool {
        self.projects
            .lock()
            .unwrap()
            .iter()
            .any(|(t, p)| t == tenant && p.id == project_id)
    }
}

impl ProjectRepo for FakeRepo {
    async fn insert(&self, tenant: &str, id: &str, name: &str) -> Result<ProjectRecord, RepoError> {
        let mut projects = self.projects.lock().unwrap();
        if projects.iter().any(|(_, p)| p.id == id) {
            return Err(RepoError::Conflict);
        }
        let record = ProjectRecord {
            id: id.to_string(),
            name: name.to_string(),
            created_at: "2026-12-02T00:00:00Z".into(),
        };
        projects.push((tenant.to_string(), record.clone()));
        Ok(record)
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<ProjectRecord>, RepoError> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .iter()
            .find(|(t, p)| t == tenant && p.id == id)
            .map(|(_, p)| p.clone()))
    }

    async fn list(&self, tenant: &str) -> Result<Vec<ProjectRecord>, RepoError> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| t == tenant)
            .map(|(_, p)| p.clone())
            .collect())
    }
}

impl ModelRepo for FakeRepo {
    async fn insert(&self, tenant: &str, m: &NewModel) -> Result<ModelRecord, RepoError> {
        if !self.owns(tenant, &m.project_id) {
            return Err(RepoError::NotVisible);
        }
        let mut models = self.models.lock().unwrap();
        if models.iter().any(|(_, r)| r.id == m.id) {
            return Err(RepoError::Conflict);
        }
        let record = ModelRecord {
            id: m.id.clone(),
            project_id: m.project_id.clone(),
            name: m.name.clone(),
            object_key: m.object_key.clone(),
            created_at: "2026-12-02T00:00:00Z".into(),
        };
        models.push((tenant.to_string(), record.clone()));
        Ok(record)
    }

    async fn get(&self, tenant: &str, model_id: &str) -> Result<Option<ModelRecord>, RepoError> {
        Ok(self
            .models
            .lock()
            .unwrap()
            .iter()
            .find(|(t, r)| t == tenant && r.id == model_id)
            .map(|(_, r)| r.clone()))
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ModelRecord>, RepoError> {
        Ok(self
            .models
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, r)| t == tenant && r.project_id == project_id)
            .map(|(_, r)| r.clone())
            .collect())
    }
}

struct Fake {
    validator: Validator,
    blobs: FakeBlobs,
    models: FakeRepo,
    ids: AtomicU64,
    max_upload: usize,
}

impl Fake {
    fn new() -> Self {
        Self {
            validator: Validator::new(SECRET),
            blobs: FakeBlobs::default(),
            models: FakeRepo {
                projects: Mutex::new(vec![(
                    TENANT_A.to_string(),
                    ProjectRecord {
                        id: PROJECT_A.to_string(),
                        name: "Seed".into(),
                        created_at: "2026-12-02T00:00:00Z".into(),
                    },
                )]),
                models: Mutex::new(Vec::new()),
            },
            ids: AtomicU64::new(1),
            max_upload: 64 * 1024 * 1024,
        }
    }
}

impl Services for Fake {
    type Blobs = FakeBlobs;
    type Models = FakeRepo;
    type Projects = FakeRepo;

    fn projects(&self) -> &FakeRepo {
        &self.models
    }

    fn validator(&self) -> &Validator {
        &self.validator
    }
    fn blobs(&self) -> &FakeBlobs {
        &self.blobs
    }
    fn models(&self) -> &FakeRepo {
        &self.models
    }
    fn new_id(&self) -> String {
        let n = self.ids.fetch_add(1, Ordering::SeqCst);
        format!("00000000-0000-4000-8000-{n:012}")
    }
    fn now_unix(&self) -> u64 {
        1_000
    }
    fn max_upload_bytes(&self) -> usize {
        self.max_upload
    }
}

fn token(tenant: &str) -> String {
    let payload = format!(r#"{{"sub":"user-1","tenant_id":"{tenant}","exp":2000000000}}"#);
    format!("Bearer {}", sign_hs256(&payload, SECRET))
}

async fn send<S: Services>(
    svc: Option<&S>,
    method: Method,
    uri: &str,
    auth: Option<String>,
    body: Vec<u8>,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(a) = auth {
        builder = builder.header(header::AUTHORIZATION, a);
    }
    let req = builder.body(Full::new(Bytes::from(body))).unwrap();
    let res = handle(svc, req).await;
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn upload_uri(project: &str) -> String {
    format!("/api/v1/projects/{project}/models")
}

#[tokio::test]
async fn health_is_public() {
    let (status, body) = send(None::<&Fake>, Method::GET, "/health", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, r#"{"status":"ok"}"#);
}

#[tokio::test]
async fn model_routes_return_503_when_unconfigured() {
    let (status, body) = send(
        None::<&Unconfigured>,
        Method::GET,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("not_configured"));
}

#[tokio::test]
async fn upload_stores_blob_and_returns_model() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {body}");
    assert!(
        body.contains(r#""name":"Riverside Office Building""#),
        "{body}"
    );
    assert!(
        body.contains(&format!(r#""project_id":"{PROJECT_A}""#)),
        "{body}"
    );

    let objects = svc.blobs.objects.lock().unwrap();
    assert_eq!(objects.len(), 1);
    let (key, stored) = objects.iter().next().unwrap();
    assert!(
        key.starts_with(&format!("projects/{PROJECT_A}/models/")),
        "{key}"
    );
    assert_eq!(stored.as_ref(), SAMPLE);
}

#[tokio::test]
async fn upload_requires_a_valid_token() {
    let svc = Fake::new();
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        None,
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let wrong_secret = format!(
        "Bearer {}",
        sign_hs256(
            &format!(r#"{{"sub":"u","tenant_id":"{TENANT_A}","exp":2000000000}}"#),
            b"not-the-secret"
        )
    );
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(wrong_secret),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let expired = format!(
        "Bearer {}",
        sign_hs256(
            &format!(r#"{{"sub":"u","tenant_id":"{TENANT_A}","exp":500}}"#),
            SECRET
        )
    );
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(expired),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    assert!(svc.blobs.objects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn token_with_non_uuid_tenant_is_rejected() {
    let svc = Fake::new();
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &upload_uri(PROJECT_A),
        Some(token("tenant-a; DROP TABLE models")),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn invalid_ifc_is_rejected_and_nothing_is_stored() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        b"not an ifc file".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("invalid_ifc"));
    assert!(svc.blobs.objects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn other_tenant_gets_404_and_no_blob_is_left_behind() {
    let svc = Fake::new();
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_B)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        svc.blobs.objects.lock().unwrap().is_empty(),
        "orphan blob left behind"
    );
}

#[tokio::test]
async fn unknown_project_gets_404() {
    let svc = Fake::new();
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(UNKNOWN_PROJECT),
        Some(token(TENANT_A)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn list_and_get_are_tenant_scoped() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let model_id = body
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("id in response")
        .to_string();

    let (status, list_a) = send(
        Some(&svc),
        Method::GET,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list_a.starts_with('[') && list_a.contains(&model_id),
        "{list_a}"
    );

    let (_, list_b) = send(
        Some(&svc),
        Method::GET,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_B)),
        vec![],
    )
    .await;
    assert_eq!(list_b, "[]");

    let one = format!("{}/{model_id}", upload_uri(PROJECT_A));
    let (status, _) = send(Some(&svc), Method::GET, &one, Some(token(TENANT_A)), vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(Some(&svc), Method::GET, &one, Some(token(TENANT_B)), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn malformed_ids_are_bad_requests() {
    let svc = Fake::new();
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        "/api/v1/projects/not-a-uuid/models",
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let uri = format!("/api/v1/projects/{PROJECT_A}/models/xyz");
    let (status, _) = send(Some(&svc), Method::GET, &uri, Some(token(TENANT_A)), vec![]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn oversized_upload_is_refused() {
    let mut svc = Fake::new();
    svc.max_upload = 100;
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(svc.blobs.objects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn project_create_list_get_are_tenant_scoped() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        "/api/v1/projects",
        Some(token(TENANT_A)),
        br#"{"name":"  Hospital wing  "}"#.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body.contains(r#""name":"Hospital wing""#), "{body}");
    let id = body
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("id")
        .to_string();

    let (status, list_a) = send(
        Some(&svc),
        Method::GET,
        "/api/v1/projects",
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list_a.contains(&id) && list_a.contains(PROJECT_A),
        "{list_a}"
    );

    let (_, list_b) = send(
        Some(&svc),
        Method::GET,
        "/api/v1/projects",
        Some(token(TENANT_B)),
        vec![],
    )
    .await;
    assert_eq!(list_b, "[]");

    let one = format!("/api/v1/projects/{id}");
    let (status, _) = send(Some(&svc), Method::GET, &one, Some(token(TENANT_A)), vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(Some(&svc), Method::GET, &one, Some(token(TENANT_B)), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        "/api/v1/projects/not-a-uuid",
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn project_create_validates_input() {
    let svc = Fake::new();
    let uri = "/api/v1/projects";
    let cases: Vec<(Option<String>, Vec<u8>, StatusCode)> = vec![
        (
            Some(token(TENANT_A)),
            br#"{"name":"   "}"#.to_vec(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            Some(token(TENANT_A)),
            format!(r#"{{"name":"{}"}}"#, "x".repeat(201)).into_bytes(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            Some(token(TENANT_A)),
            br#"{"name":"a","extra":1}"#.to_vec(),
            StatusCode::BAD_REQUEST,
        ),
        (
            Some(token(TENANT_A)),
            br#"{}"#.to_vec(),
            StatusCode::BAD_REQUEST,
        ),
        (None, br#"{"name":"a"}"#.to_vec(), StatusCode::UNAUTHORIZED),
    ];
    for (auth, body, expected) in cases {
        let (status, text) = send(Some(&svc), Method::POST, uri, auth, body).await;
        assert_eq!(status, expected, "{text}");
    }
    assert!(
        svc.models.projects.lock().unwrap().len() == 1,
        "no project should have been created"
    );
}

#[tokio::test]
async fn project_routes_return_503_when_unconfigured() {
    let (status, _) = send(
        None::<&Unconfigured>,
        Method::GET,
        "/api/v1/projects",
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn unknown_routes_are_404() {
    let svc = Fake::new();
    let (status, _) = send(Some(&svc), Method::GET, "/nope", None, vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
