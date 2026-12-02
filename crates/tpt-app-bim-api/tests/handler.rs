// SPDX-License-Identifier: MIT OR Apache-2.0
//! HTTP handler tests against in-memory ports. No database or bucket is needed.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
};

use bytes::Bytes;
use http::{header, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use tpt_app_bim_api::{
    handle,
    store::{
        BlobError, BlobStore, ClashRecord, ClashRepo, IssuePatch, IssueRecord, IssueRepo,
        ModelRecord, ModelRepo, NewIssue, NewModel, ProjectRecord, ProjectRepo, RepoError,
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
    /// When set, `put` fails, to exercise the upload's rollback path.
    fail_put: AtomicBool,
}

impl BlobStore for FakeBlobs {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.objects
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .ok_or_else(|| BlobError(format!("no object {key}")))
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        if self.fail_put.load(Ordering::SeqCst) {
            return Err(BlobError("injected failure".into()));
        }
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
    /// Ids of models that are inserted but not yet ready.
    pending: Mutex<HashSet<String>>,
    /// (owning tenant, record)
    issues: Mutex<Vec<(String, IssueRecord)>>,
    /// (owning tenant, record)
    clashes: Mutex<Vec<(String, ClashRecord)>>,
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
        self.pending.lock().unwrap().insert(m.id.clone());
        Ok(record)
    }

    async fn mark_ready(&self, tenant: &str, model_id: &str) -> Result<(), RepoError> {
        let owned = self
            .models
            .lock()
            .unwrap()
            .iter()
            .any(|(t, r)| t == tenant && r.id == model_id);
        if owned && self.pending.lock().unwrap().remove(model_id) {
            Ok(())
        } else {
            Err(RepoError::NotVisible)
        }
    }

    async fn discard(&self, tenant: &str, model_id: &str) -> Result<(), RepoError> {
        let mut models = self.models.lock().unwrap();
        let mut pending = self.pending.lock().unwrap();
        if pending.contains(model_id) && models.iter().any(|(t, r)| t == tenant && r.id == model_id)
        {
            pending.remove(model_id);
            models.retain(|(_, r)| r.id != model_id);
        }
        Ok(())
    }

    async fn get(&self, tenant: &str, model_id: &str) -> Result<Option<ModelRecord>, RepoError> {
        let pending = self.pending.lock().unwrap();
        Ok(self
            .models
            .lock()
            .unwrap()
            .iter()
            .find(|(t, r)| t == tenant && r.id == model_id && !pending.contains(&r.id))
            .map(|(_, r)| r.clone()))
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ModelRecord>, RepoError> {
        let pending = self.pending.lock().unwrap();
        Ok(self
            .models
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, r)| t == tenant && r.project_id == project_id && !pending.contains(&r.id))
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
                pending: Mutex::new(HashSet::new()),
                issues: Mutex::new(Vec::new()),
                clashes: Mutex::new(Vec::new()),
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
    type Issues = FakeRepo;
    type Clashes = FakeRepo;

    fn clashes(&self) -> &FakeRepo {
        &self.models
    }

    fn issues(&self) -> &FakeRepo {
        &self.models
    }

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
    let payload = format!(
        r#"{{"sub":"00000000-0000-0000-0000-0000000000e1","tenant_id":"{tenant}","exp":2000000000}}"#
    );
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
            &format!(
                r#"{{"sub":"00000000-0000-0000-0000-0000000000e2","tenant_id":"{TENANT_A}","exp":2000000000}}"#
            ),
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
            &format!(
                r#"{{"sub":"00000000-0000-0000-0000-0000000000e2","tenant_id":"{TENANT_A}","exp":500}}"#
            ),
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
async fn upload_is_pending_until_the_blob_is_stored() {
    let svc = Fake::new();

    // A failed blob upload removes the pending row at once and never shows the model.
    svc.blobs.fail_put.store(true, Ordering::SeqCst);
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        svc.models.models.lock().unwrap().is_empty(),
        "pending row was not discarded"
    );
    assert!(svc.models.pending.lock().unwrap().is_empty());

    // A successful upload leaves nothing pending and the model is listed.
    svc.blobs.fail_put.store(false, Ordering::SeqCst);
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(svc.models.pending.lock().unwrap().is_empty());
    let (_, list) = send(
        Some(&svc),
        Method::GET,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert!(list.contains("Riverside Office Building"), "{list}");
}

#[tokio::test]
async fn unknown_routes_are_404() {
    let svc = Fake::new();
    let (status, _) = send(Some(&svc), Method::GET, "/nope", None, vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

impl IssueRepo for FakeRepo {
    async fn insert(&self, tenant: &str, i: &NewIssue) -> Result<IssueRecord, RepoError> {
        if !self.owns(tenant, &i.project_id) {
            return Err(RepoError::NotVisible);
        }
        // Like the unique index on (project_id, bcf_guid): one guid per project.
        if let Some(guid) = &i.bcf_guid {
            let taken =
                self.issues.lock().unwrap().iter().any(|(_, r)| {
                    r.project_id == i.project_id && r.bcf_guid.as_deref() == Some(guid)
                });
            if taken {
                return Err(RepoError::Conflict);
            }
        }
        let record = IssueRecord {
            id: i.id.clone(),
            project_id: i.project_id.clone(),
            title: i.title.clone(),
            status: i.status.clone(),
            assigned_to: i.assigned_to.clone(),
            created_by: i.created_by.clone(),
            created_at: "2026-12-03T00:00:00Z".into(),
            updated_at: "2026-12-03T00:00:00Z".into(),
            description: i.description.clone(),
            bcf_guid: i.bcf_guid.clone(),
        };
        self.issues
            .lock()
            .unwrap()
            .push((tenant.to_string(), record.clone()));
        Ok(record)
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<IssueRecord>, RepoError> {
        Ok(self
            .issues
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, r)| t == tenant && r.project_id == project_id)
            .map(|(_, r)| r.clone())
            .collect())
    }

    async fn insert_many(
        &self,
        tenant: &str,
        batch: &[NewIssue],
    ) -> Result<Vec<IssueRecord>, RepoError> {
        // All or nothing, like the transaction in the adapter: check everything before storing anything.
        let mut guids = HashSet::new();
        for i in batch {
            if !self.owns(tenant, &i.project_id) {
                return Err(RepoError::NotVisible);
            }
            if let Some(g) = &i.bcf_guid {
                let stored =
                    self.issues.lock().unwrap().iter().any(|(_, r)| {
                        r.project_id == i.project_id && r.bcf_guid.as_deref() == Some(g)
                    });
                if stored || !guids.insert((i.project_id.clone(), g.clone())) {
                    return Err(RepoError::Conflict);
                }
            }
        }
        let mut out = Vec::new();
        for i in batch {
            out.push(IssueRepo::insert(self, tenant, i).await?);
        }
        Ok(out)
    }

    async fn get(&self, tenant: &str, issue_id: &str) -> Result<Option<IssueRecord>, RepoError> {
        Ok(self
            .issues
            .lock()
            .unwrap()
            .iter()
            .find(|(t, r)| t == tenant && r.id == issue_id)
            .map(|(_, r)| r.clone()))
    }

    async fn update(
        &self,
        tenant: &str,
        issue_id: &str,
        patch: &IssuePatch,
    ) -> Result<IssueRecord, RepoError> {
        let mut issues = self.issues.lock().unwrap();
        let (_, record) = issues
            .iter_mut()
            .find(|(t, r)| t == tenant && r.id == issue_id)
            .ok_or(RepoError::NotVisible)?;
        if let Some(title) = &patch.title {
            record.title = title.clone();
        }
        if let Some(status) = &patch.status {
            record.status = status.clone();
        }
        if let Some(assigned) = &patch.assigned_to {
            record.assigned_to = assigned.clone();
        }
        record.updated_at = "2026-12-03T01:00:00Z".into();
        Ok(record.clone())
    }
}

const USER_A: &str = "00000000-0000-0000-0000-0000000000e1";

fn issues_uri(project: &str) -> String {
    format!("/api/v1/projects/{project}/issues")
}

fn json_body(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

#[tokio::test]
async fn issue_create_list_and_patch() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(r#"{"title":"  Slab edge clash  "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body.contains(r#""title":"Slab edge clash""#), "{body}");
    assert!(body.contains(r#""status":"open""#), "{body}");
    assert!(
        body.contains(&format!(r#""created_by":"{USER_A}""#)),
        "{body}"
    );
    assert!(body.contains(r#""assigned_to":null"#), "{body}");
    let id = body
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("id")
        .to_string();

    let (status, list) = send(
        Some(&svc),
        Method::GET,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.starts_with('[') && list.contains(&id), "{list}");

    // Status change only. Title and assignee stay as they were.
    let patch_uri = format!("{}/{id}", issues_uri(PROJECT_A));
    let (status, body) = send(
        Some(&svc),
        Method::PATCH,
        &patch_uri,
        Some(token(TENANT_A)),
        json_body(r#"{"status":"resolved"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""status":"resolved""#) && body.contains(r#""title":"Slab edge clash""#),
        "{body}"
    );

    // Assign, then unassign with null.
    let assignee = "00000000-0000-0000-0000-0000000000a5";
    let (status, body) = send(
        Some(&svc),
        Method::PATCH,
        &patch_uri,
        Some(token(TENANT_A)),
        json_body(&format!(r#"{{"assigned_to":"{assignee}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(r#""assigned_to":"{assignee}""#)),
        "{body}"
    );
    let (_, body) = send(
        Some(&svc),
        Method::PATCH,
        &patch_uri,
        Some(token(TENANT_A)),
        json_body(r#"{"assigned_to":null}"#),
    )
    .await;
    assert!(body.contains(r#""assigned_to":null"#), "{body}");
}

#[tokio::test]
async fn issue_routes_refuse_bad_input() {
    let svc = Fake::new();
    let uri = issues_uri(PROJECT_A);
    let cases: Vec<(Method, String, &str, StatusCode)> = vec![
        (
            Method::POST,
            uri.clone(),
            r#"{"title":"   "}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (Method::POST, uri.clone(), r#"{}"#, StatusCode::BAD_REQUEST),
        (
            Method::POST,
            uri.clone(),
            r#"{"title":"x","extra":1}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::POST,
            uri.clone(),
            r#"{"title":"x","assigned_to":"not-a-uuid"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ];
    for (method, uri, body, expected) in cases {
        let (status, text) = send(
            Some(&svc),
            method,
            &uri,
            Some(token(TENANT_A)),
            json_body(body),
        )
        .await;
        assert_eq!(status, expected, "{body}: {text}");
    }

    // Create one good issue to patch.
    let (_, created) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        json_body(r#"{"title":"x"}"#),
    )
    .await;
    let id = created
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap()
        .to_string();
    let patch_uri = format!("{uri}/{id}");
    let patches = [
        (r#"{}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"status":"done"}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"title":""}"#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"status":null}"#, StatusCode::BAD_REQUEST),
        (
            r#"{"assigned_to":"nope"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ];
    for (body, expected) in patches {
        let (status, text) = send(
            Some(&svc),
            Method::PATCH,
            &patch_uri,
            Some(token(TENANT_A)),
            json_body(body),
        )
        .await;
        assert_eq!(status, expected, "{body}: {text}");
    }
}

#[tokio::test]
async fn issues_are_tenant_scoped() {
    let svc = Fake::new();
    let uri = issues_uri(PROJECT_A);
    let (_, created) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        json_body(r#"{"title":"mine"}"#),
    )
    .await;
    let id = created
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap()
        .to_string();

    // Tenant B cannot create into A's project, see A's issues, or change them.
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_B)),
        json_body(r#"{"title":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, list_b) = send(Some(&svc), Method::GET, &uri, Some(token(TENANT_B)), vec![]).await;
    assert_eq!(list_b, "[]");
    let (status, _) = send(
        Some(&svc),
        Method::PATCH,
        &format!("{uri}/{id}"),
        Some(token(TENANT_B)),
        json_body(r#"{"status":"closed"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn token_subject_must_be_a_uuid() {
    let svc = Fake::new();
    let payload = format!(r#"{{"sub":"user-1","tenant_id":"{TENANT_A}","exp":2000000000}}"#);
    let auth = format!("Bearer {}", sign_hs256(&payload, SECRET));
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(auth.clone()),
        json_body(r#"{"title":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        "/api/v1/projects",
        Some(auth),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

const BCF_SAMPLE: &[u8] = include_bytes!("fixtures/markup.bcf");

fn import_uri(project: &str) -> String {
    format!("/api/v1/projects/{project}/issues/import")
}

fn first_id(body: &str) -> String {
    body.split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("id in response")
        .to_string()
}

#[tokio::test]
async fn bcf_import_then_export_round_trips() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &import_uri(PROJECT_A),
        Some(token(TENANT_A)),
        BCF_SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        body.contains(r#""title":"Wall clashes with beam""#),
        "{body}"
    );
    assert!(body.contains(r#""status":"in_progress""#), "{body}");
    assert!(body.contains(r#""bcf_guid":"topic-1""#), "{body}");
    assert!(
        body.contains(r#""description":"Two elements overlap.""#),
        "{body}"
    );
    let id = first_id(&body);

    let (status, xml) = send(
        Some(&svc),
        Method::GET,
        &format!("/api/v1/projects/{PROJECT_A}/issues/{id}/bcf"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        xml.contains(r#"Guid="topic-1""#) && xml.contains("Wall clashes with beam"),
        "{xml}"
    );

    // Tenant B cannot export A's topic.
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &format!("/api/v1/projects/{PROJECT_A}/issues/{id}/bcf"),
        Some(token(TENANT_B)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bcf_reimport_of_the_same_guid_is_a_conflict() {
    let svc = Fake::new();
    let (first, _) = send(
        Some(&svc),
        Method::POST,
        &import_uri(PROJECT_A),
        Some(token(TENANT_A)),
        BCF_SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(first, StatusCode::CREATED);
    let (second, body) = send(
        Some(&svc),
        Method::POST,
        &import_uri(PROJECT_A),
        Some(token(TENANT_A)),
        BCF_SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(second, StatusCode::CONFLICT, "{body}");
}

#[tokio::test]
async fn bcf_import_refuses_bad_input() {
    let svc = Fake::new();
    let uri = import_uri(PROJECT_A);
    let unknown = String::from_utf8(BCF_SAMPLE.to_vec())
        .unwrap()
        .replace("in_progress", "on_hold");
    let cases: Vec<(Vec<u8>, StatusCode, &str)> = vec![
        (
            b"not xml at all".to_vec(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_bcf",
        ),
        (
            unknown.into_bytes(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_status",
        ),
        (
            vec![0xff, 0xfe, 0x00],
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_bcf",
        ),
        (
            vec![b'a'; tpt_app_bim_api::handler::MAX_BCF_BYTES + 1],
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
        ),
    ];
    for (body, expected, code) in cases {
        let (status, text) =
            send(Some(&svc), Method::POST, &uri, Some(token(TENANT_A)), body).await;
        assert_eq!(status, expected, "{text}");
        assert!(text.contains(code), "{text}");
    }
    assert!(svc.models.issues.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bcf_export_of_unknown_issue_is_404() {
    let svc = Fake::new();
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &format!("/api/v1/projects/{PROJECT_A}/issues/00000000-0000-4000-8000-0000000000ff/bcf"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn send_raw(
    svc: &Fake,
    method: Method,
    uri: &str,
    auth: Option<String>,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(a) = auth {
        builder = builder.header(header::AUTHORIZATION, a);
    }
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    let req = builder.body(Full::new(Bytes::from(body))).unwrap();
    let res = handle(Some(svc), req).await;
    let status = res.status();
    (
        status,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test]
async fn bcf_container_reimport_is_all_or_nothing() {
    let svc = Fake::new();
    let uri = import_uri(PROJECT_A);
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        BCF_SAMPLE.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, container) = send_raw(
        &svc,
        Method::GET,
        &format!("/api/v1/projects/{PROJECT_A}/issues/export"),
        Some(token(TENANT_A)),
        None,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(container.starts_with(b"PK"), "not a zip container");

    // Importing the same topics again clashes on the stored guid, so nothing new may be stored.
    let (status, body) = send_raw(
        &svc,
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        Some("application/zip"),
        container,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(
        svc.models.issues.lock().unwrap().len(),
        1,
        "a refused import stored something"
    );
}

#[tokio::test]
async fn bcf_container_with_unsupported_status_stores_nothing() {
    let svc = Fake::new();
    let record = IssueRecord {
        id: "00000000-0000-4000-8000-0000000000f1".into(),
        project_id: PROJECT_A.into(),
        title: "Imported elsewhere".into(),
        status: "on_hold".into(),
        assigned_to: None,
        created_by: USER_A.into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        description: None,
        bcf_guid: Some("topic-x".into()),
    };
    let container = tpt_app_bim_api::bcf::export_container(&[record]).unwrap();
    let (status, body) = send_raw(
        &svc,
        Method::POST,
        &import_uri(PROJECT_A),
        Some(token(TENANT_A)),
        Some("application/zip"),
        container,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(String::from_utf8_lossy(&body).contains("invalid_status"));
    assert!(svc.models.issues.lock().unwrap().is_empty());
}

const EXTRUDED: &[u8] = include_bytes!("fixtures/extruded-walls-openings.ifc");

#[tokio::test]
async fn gltf_export_of_an_uploaded_model_is_tenant_scoped() {
    let svc = Fake::new();
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let model_id = body
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap()
        .to_string();

    let uri = format!("/api/v1/projects/{PROJECT_A}/models/{model_id}/gltf");
    let (status, json) = send(Some(&svc), Method::GET, &uri, Some(token(TENANT_A)), vec![]).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        json.contains("\"meshes\"") && json.contains("\"nodes\""),
        "{json}"
    );

    let (status, _) = send(Some(&svc), Method::GET, &uri, Some(token(TENANT_B)), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &format!("/api/v1/projects/{PROJECT_A}/models/00000000-0000-4000-8000-0000000000ff/gltf"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn gltf_export_reports_a_missing_stored_file_as_internal() {
    let svc = Fake::new();
    let (_, body) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model_id = body
        .split(r#""id":""#)
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap()
        .to_string();
    svc.blobs.objects.lock().unwrap().clear();
    let (status, json) = send(
        Some(&svc),
        Method::GET,
        &format!("/api/v1/projects/{PROJECT_A}/models/{model_id}/gltf"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert!(
        !json.contains("no object"),
        "internal detail leaked: {json}"
    );
}

impl ClashRepo for FakeRepo {
    async fn create(
        &self,
        tenant: &str,
        id: &str,
        project_id: &str,
        model_a: &str,
        model_b: &str,
        tolerance: f64,
    ) -> Result<ClashRecord, RepoError> {
        if !self.owns(tenant, project_id) {
            return Err(RepoError::NotVisible);
        }
        let record = ClashRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            status: "pending".into(),
            result_key: None,
            model_a: model_a.to_string(),
            model_b: model_b.to_string(),
            tolerance,
            error: None,
            created_at: "2026-12-04T00:00:00Z".into(),
            completed_at: None,
        };
        self.clashes
            .lock()
            .unwrap()
            .push((tenant.to_string(), record.clone()));
        Ok(record)
    }

    async fn set_status(
        &self,
        tenant: &str,
        id: &str,
        status: &str,
        result_key: Option<&str>,
        error: Option<&str>,
    ) -> Result<ClashRecord, RepoError> {
        let mut clashes = self.clashes.lock().unwrap();
        let (_, record) = clashes
            .iter_mut()
            .find(|(t, r)| t == tenant && r.id == id)
            .ok_or(RepoError::NotVisible)?;
        record.status = status.to_string();
        if let Some(k) = result_key {
            record.result_key = Some(k.to_string());
        }
        record.error = error.map(str::to_string);
        if status == "completed" || status == "failed" {
            record.completed_at = Some("2026-12-04T00:00:01Z".into());
        }
        Ok(record.clone())
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<ClashRecord>, RepoError> {
        Ok(self
            .clashes
            .lock()
            .unwrap()
            .iter()
            .find(|(t, r)| t == tenant && r.id == id)
            .map(|(_, r)| r.clone()))
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ClashRecord>, RepoError> {
        Ok(self
            .clashes
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, r)| t == tenant && r.project_id == project_id)
            .map(|(_, r)| r.clone())
            .collect())
    }
}

#[tokio::test]
async fn clash_check_runs_and_stores_its_results() {
    let svc = Fake::new();
    let (_, a) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let (_, b) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model_a = first_id(&a);
    let model_b = first_id(&b);
    let uri = format!("/api/v1/projects/{PROJECT_A}/clash-checks");
    let body = format!(r#"{{"model_a":"{model_a}","model_b":"{model_b}","tolerance":0.05}}"#);
    let (status, created) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        body.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(created.contains(r#""status":"completed""#), "{created}");
    let id = first_id(&created);

    let (status, results) = send(
        Some(&svc),
        Method::GET,
        &format!("{uri}/{id}/results"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert!(results.starts_with(r#"{"pairs":["#), "{results}");

    let (_, list) = send(Some(&svc), Method::GET, &uri, Some(token(TENANT_A)), vec![]).await;
    assert!(list.contains(&id), "{list}");
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &format!("{uri}/{id}"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn clash_check_refuses_bad_input_and_other_tenants() {
    let svc = Fake::new();
    let (_, a) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model = first_id(&a);
    let uri = format!("/api/v1/projects/{PROJECT_A}/clash-checks");
    let other = "00000000-0000-4000-8000-0000000000ff";
    let cases = [
        (
            format!(r#"{{"model_a":"{model}","model_b":"{model}"}}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            "same_model",
        ),
        (
            format!(r#"{{"model_a":"{model}","model_b":"{other}"}}"#),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
        (
            format!(r#"{{"model_a":"{model}","model_b":"not-a-uuid"}}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_model_id",
        ),
        (
            format!(r#"{{"model_a":"{model}","model_b":"{other}","tolerance":5}}"#),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_tolerance",
        ),
        (
            r#"{"model_a":"x"}"#.to_string(),
            StatusCode::BAD_REQUEST,
            "invalid_body",
        ),
    ];
    for (body, expected, code) in cases {
        let (status, text) = send(
            Some(&svc),
            Method::POST,
            &uri,
            Some(token(TENANT_A)),
            body.clone().into_bytes(),
        )
        .await;
        assert_eq!(status, expected, "{body}: {text}");
        assert!(text.contains(code), "{body}: {text}");
    }

    // Tenant B cannot start a check on A's model, and cannot see A's checks.
    let (_, created) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let second = first_id(&created);
    let body = format!(r#"{{"model_a":"{model}","model_b":"{second}"}}"#);
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_B)),
        body.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, list_b) = send(Some(&svc), Method::GET, &uri, Some(token(TENANT_B)), vec![]).await;
    assert_eq!(list_b, "[]");
}
