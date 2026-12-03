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
    handle, requeue_unfinished_clashes,
    store::{
        ApprovalRepo, BlobError, BlobStore, ClashApproval, ClashRecord, ClashRepo, IssuePatch,
        IssueRecord, IssueRepo, ModelRecord, ModelRepo, NewIssue, NewModel, NewRuleSet,
        ProjectRecord, ProjectRepo, RepoError, RuleSetRecord, RuleSetRepo, UnfinishedClash,
    },
    ClashJob, ClashQueue, Services, Unconfigured,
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
    /// (owning tenant, record)
    approvals: Mutex<Vec<(String, ClashApproval)>>,
    /// (owning tenant, record)
    rule_sets: Mutex<Vec<(String, RuleSetRecord)>>,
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
    clash_queue: Option<ClashQueue>,
    gltf_cache: tpt_app_bim_api::gltf::GltfCache,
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
                approvals: Mutex::new(Vec::new()),
                rule_sets: Mutex::new(Vec::new()),
            },
            ids: AtomicU64::new(1),
            max_upload: 64 * 1024 * 1024,
            clash_queue: None,
            gltf_cache: Default::default(),
        }
    }

    /// A fake whose clash checks go through a queue of the given capacity. Returns the receiver for the worker.
    fn with_queue(capacity: usize) -> (Self, tokio::sync::mpsc::Receiver<ClashJob>) {
        let (queue, jobs) = ClashQueue::channel(capacity);
        let mut fake = Self::new();
        fake.clash_queue = Some(queue);
        (fake, jobs)
    }
}

impl Services for Fake {
    fn clash_queue(&self) -> Option<&ClashQueue> {
        self.clash_queue.as_ref()
    }

    fn gltf_cache(&self) -> &tpt_app_bim_api::gltf::GltfCache {
        &self.gltf_cache
    }

    type Blobs = FakeBlobs;
    type Models = FakeRepo;
    type Projects = FakeRepo;
    type Issues = FakeRepo;
    type Clashes = FakeRepo;
    type Approvals = FakeRepo;
    type RuleSets = FakeRepo;

    fn clashes(&self) -> &FakeRepo {
        &self.models
    }

    fn approvals(&self) -> &FakeRepo {
        &self.models
    }

    fn rule_sets(&self) -> &FakeRepo {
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
            viewpoint: i.viewpoint.clone(),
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
        viewpoint: None,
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

impl RuleSetRepo for FakeRepo {
    async fn insert(&self, tenant: &str, r: &NewRuleSet) -> Result<RuleSetRecord, RepoError> {
        if !self.owns(tenant, &r.project_id) {
            return Err(RepoError::NotVisible);
        }
        let mut stored = self.rule_sets.lock().unwrap();
        if stored.iter().any(|(t, s)| {
            t == tenant
                && s.project_id == r.project_id
                && s.rule_set_id == r.rule_set_id
                && s.version == r.version
        }) {
            return Err(RepoError::Conflict);
        }
        let record = RuleSetRecord {
            id: r.id.clone(),
            project_id: r.project_id.clone(),
            rule_set_id: r.rule_set_id.clone(),
            version: r.version.clone(),
            title: r.title.clone(),
            source: r.source.clone(),
            body: Some(r.body.clone()),
            created_by: r.created_by.clone(),
            created_at: "2026-12-04T00:00:00Z".into(),
        };
        stored.push((tenant.to_string(), record.clone()));
        Ok(record)
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<RuleSetRecord>, RepoError> {
        Ok(self
            .rule_sets
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, s)| t == tenant && s.project_id == project_id)
            .map(|(_, s)| RuleSetRecord {
                body: None,
                ..s.clone()
            })
            .collect())
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<RuleSetRecord>, RepoError> {
        Ok(self
            .rule_sets
            .lock()
            .unwrap()
            .iter()
            .find(|(t, s)| t == tenant && s.id == id)
            .map(|(_, s)| s.clone()))
    }
}

impl ApprovalRepo for FakeRepo {
    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ClashApproval>, RepoError> {
        if !self.owns(tenant, project_id) {
            return Ok(Vec::new());
        }
        Ok(self
            .approvals
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, a)| t == tenant && a.project_id == project_id)
            .map(|(_, a)| a.clone())
            .collect())
    }

    async fn upsert(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
        reason: Option<&str>,
        approved_by: &str,
    ) -> Result<(ClashApproval, bool), RepoError> {
        if !self.owns(tenant, project_id) {
            return Err(RepoError::NotVisible);
        }
        let mut approvals = self.approvals.lock().unwrap();
        if let Some((_, existing)) = approvals.iter_mut().find(|(t, a)| {
            t == tenant
                && a.project_id == project_id
                && a.a_element == a_element
                && a.b_element == b_element
        }) {
            existing.reason = reason.map(str::to_string);
            existing.approved_by = approved_by.to_string();
            return Ok((existing.clone(), false));
        }
        let record = ClashApproval {
            project_id: project_id.to_string(),
            a_element: a_element.to_string(),
            b_element: b_element.to_string(),
            reason: reason.map(str::to_string),
            approved_by: approved_by.to_string(),
            created_at: "2026-12-04T00:00:00Z".into(),
        };
        approvals.push((tenant.to_string(), record.clone()));
        Ok((record, true))
    }

    async fn delete(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
    ) -> Result<bool, RepoError> {
        let mut approvals = self.approvals.lock().unwrap();
        let before = approvals.len();
        approvals.retain(|(t, a)| {
            !(t == tenant
                && a.project_id == project_id
                && a.a_element == a_element
                && a.b_element == b_element)
        });
        Ok(approvals.len() < before)
    }
}

impl ClashRepo for FakeRepo {
    async fn unfinished(&self) -> Result<Vec<UnfinishedClash>, RepoError> {
        Ok(self
            .clashes
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, r)| r.status == "pending" || r.status == "running")
            .map(|(t, r)| UnfinishedClash {
                tenant: t.clone(),
                id: r.id.clone(),
                project_id: r.project_id.clone(),
            })
            .collect())
    }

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

/// Clash → issue → resolve, over the HTTP handler. The issue is not linked to the clash
/// in storage yet, so the test checks the three steps in sequence and the tenant boundary.
#[tokio::test]
async fn clash_to_issue_to_resolved_end_to_end() {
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
    let body = format!(
        r#"{{"model_a":"{}","model_b":"{}","tolerance":0.05}}"#,
        first_id(&a),
        first_id(&b)
    );
    let clash_uri = format!("/api/v1/projects/{PROJECT_A}/clash-checks");

    // 1. Clash check runs and completes.
    let (status, created) = send(
        Some(&svc),
        Method::POST,
        &clash_uri,
        Some(token(TENANT_A)),
        body.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(created.contains(r#""status":"completed""#), "{created}");
    let clash_id = first_id(&created);

    // 2. An issue records the clash.
    let (status, issue) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(&format!(r#"{{"title":"Clash {clash_id}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issue}");
    let issue_id = first_id(&issue);

    // 3. The issue is resolved, and the clash results stay readable.
    let (status, resolved) = send(
        Some(&svc),
        Method::PATCH,
        &format!("{}/{issue_id}", issues_uri(PROJECT_A)),
        Some(token(TENANT_A)),
        json_body(r#"{"status":"resolved"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert!(resolved.contains(r#""status":"resolved""#), "{resolved}");

    let (status, results) = send(
        Some(&svc),
        Method::GET,
        &format!("{clash_uri}/{clash_id}/results"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{results}");

    // Another tenant cannot see or change the issue.
    let (status, _) = send(
        Some(&svc),
        Method::PATCH,
        &format!("{}/{issue_id}", issues_uri(PROJECT_A)),
        Some(token(TENANT_B)),
        json_body(r#"{"status":"open"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// With a queue, the check is accepted as pending and the worker completes it. The client
/// polls the status until then.
#[tokio::test]
async fn clash_check_is_accepted_then_completes_on_the_worker() {
    let (fake, jobs) = Fake::with_queue(8);
    let svc = std::sync::Arc::new(fake);
    tokio::spawn(tpt_app_bim_api::run_worker(svc.clone(), jobs));
    let (_, a) = send(
        Some(&*svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let (_, b) = send(
        Some(&*svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let uri = format!("/api/v1/projects/{PROJECT_A}/clash-checks");
    let body = format!(
        r#"{{"model_a":"{}","model_b":"{}","tolerance":0.05}}"#,
        first_id(&a),
        first_id(&b)
    );
    let (status, accepted) = send(
        Some(&*svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        body.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
    assert!(accepted.contains(r#""status":"pending""#), "{accepted}");
    let id = first_id(&accepted);

    // The test runtime has no timer, so yield between polls and let the worker run.
    let mut finished = String::new();
    for _ in 0..100_000 {
        let (status, body) = send(
            Some(&*svc),
            Method::GET,
            &format!("{uri}/{id}"),
            Some(token(TENANT_A)),
            vec![],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body.contains(r#""status":"completed""#) {
            finished = body;
            break;
        }
        assert!(!body.contains(r#""status":"failed""#), "{body}");
        tokio::task::yield_now().await;
    }
    assert!(
        finished.contains(r#""status":"completed""#),
        "never completed"
    );

    let (status, results) = send(
        Some(&*svc),
        Method::GET,
        &format!("{uri}/{id}/results"),
        Some(token(TENANT_A)),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert!(results.starts_with(r#"{"pairs":["#), "{results}");
}

/// After a restart, checks left unfinished are queued again with their model keys. Finished
/// checks are not queued.
#[tokio::test]
async fn unfinished_clash_checks_are_requeued_at_startup() {
    const PENDING_ID: &str = "00000000-0000-0000-0000-0000000000c1";
    const DONE_ID: &str = "00000000-0000-0000-0000-0000000000c2";
    let (fake, mut jobs) = Fake::with_queue(8);
    let svc = fake;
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
    let (model_a, model_b) = (first_id(&a), first_id(&b));
    svc.clashes()
        .create(TENANT_A, PENDING_ID, PROJECT_A, &model_a, &model_b, 0.0)
        .await
        .unwrap();
    svc.clashes()
        .create(TENANT_A, DONE_ID, PROJECT_A, &model_a, &model_b, 0.0)
        .await
        .unwrap();
    svc.clashes()
        .set_status(TENANT_A, DONE_ID, "completed", Some("k.json"), None)
        .await
        .unwrap();

    let queued = requeue_unfinished_clashes(&svc).await.unwrap();

    assert_eq!(queued, 1);
    let job = jobs.try_recv().expect("the pending check is queued");
    assert_eq!(job.tenant, TENANT_A);
    assert_eq!(job.record.id, PENDING_ID);
    assert_eq!(job.model_keys.len(), 2);
    assert!(
        jobs.try_recv().is_err(),
        "the completed check is not queued"
    );
}

/// A full queue refuses the check with 503 instead of waiting.
#[tokio::test]
async fn clash_check_is_refused_when_the_queue_is_full() {
    // Capacity 1 and no worker, so the first job waits in the queue.
    let (fake, _jobs) = Fake::with_queue(1);
    let svc = fake;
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
    let uri = format!("/api/v1/projects/{PROJECT_A}/clash-checks");
    let body = format!(
        r#"{{"model_a":"{}","model_b":"{}"}}"#,
        first_id(&a),
        first_id(&b)
    );
    let (status, first) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        body.clone().into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");

    let (status, refused) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        body.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    assert!(refused.contains("queue_full"), "{refused}");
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

// ---- Analysis and clash approvals (ADR-0014, ADR-0015, ADR-0016) ----

const CHECK: &str = "00000000-0000-0000-0000-0000000000c9";
const ELEMENT_A: &str = "00000000-0000-0000-0000-0000000000a1";
const ELEMENT_B: &str = "00000000-0000-0000-0000-0000000000b1";
const EXAMPLE_RULES: &str = include_str!("../../../docs/rules/example-volume.json");

fn approvals_uri(project: &str) -> String {
    format!("/api/v1/projects/{project}/clash-approvals")
}

fn approval_uri(project: &str, a: &str, b: &str) -> String {
    format!("{}/{a}/{b}", approvals_uri(project))
}

/// A completed check whose stored result holds one pair, between `a` and `b`.
async fn seed_completed_check(svc: &Fake, check: &str, a: &str, b: &str) {
    let doc = format!(
        r#"{{"pairs":[{{"a_element":"{a}","a_name":"Wall A","a_category":"Wall","b_element":"{b}","b_name":"Slab B","b_category":"Slab","triangle_pairs":2,"overlap_volume":0.5}}]}}"#
    );
    let key = format!("projects/{PROJECT_A}/clash-checks/{check}.json");
    svc.blobs().put(&key, Bytes::from(doc)).await.unwrap();
    svc.clashes()
        .create(TENANT_A, check, PROJECT_A, ELEMENT_A, ELEMENT_B, 0.0)
        .await
        .unwrap();
    svc.clashes()
        .set_status(TENANT_A, check, "completed", Some(&key), None)
        .await
        .unwrap();
}

fn results_uri(check: &str) -> String {
    format!("/api/v1/projects/{PROJECT_A}/clash-checks/{check}/results")
}

/// An approval is recorded once, its reason can be replaced, it shows on the check's results,
/// and it can be withdrawn.
#[tokio::test]
async fn clash_approval_is_recorded_shown_in_results_and_withdrawn() {
    let svc = Fake::new();
    seed_completed_check(&svc, CHECK, ELEMENT_A, ELEMENT_B).await;
    let uri = approval_uri(PROJECT_A, ELEMENT_A, ELEMENT_B);

    let (status, body) = send(
        Some(&svc),
        Method::PUT,
        &uri,
        Some(token(TENANT_A)),
        json_body(r#"{"reason":"door swing, by design"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        body.contains(r#""approved_by":"00000000-0000-0000-0000-0000000000e1""#),
        "{body}"
    );

    // Replacing the reason is not a second approval, so it returns 200.
    let (status, _) = send(
        Some(&svc),
        Method::PUT,
        &uri,
        Some(token(TENANT_A)),
        json_body(r#"{"reason":"checked on site"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, list) = send(
        Some(&svc),
        Method::GET,
        &approvals_uri(PROJECT_A),
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.matches(r#""a_element""#).count(), 1, "{list}");
    assert!(list.contains("checked on site"), "{list}");

    let (status, results) = send(
        Some(&svc),
        Method::GET,
        &results_uri(CHECK),
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(results.contains(r#""approved":true"#), "{results}");
    assert!(
        results.contains(r#""approval_reason":"checked on site""#),
        "{results}"
    );

    let (status, _) = send(
        Some(&svc),
        Method::DELETE,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(
        Some(&svc),
        Method::DELETE,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, results) = send(
        Some(&svc),
        Method::GET,
        &results_uri(CHECK),
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert!(results.contains(r#""approved":false"#), "{results}");
}

/// Another tenant cannot approve or see approvals in this project. Bad input is refused.
#[tokio::test]
async fn clash_approval_is_tenant_scoped_and_validated() {
    let svc = Fake::new();
    let uri = approval_uri(PROJECT_A, ELEMENT_A, ELEMENT_B);

    let (status, _) = send(
        Some(&svc),
        Method::PUT,
        &uri,
        Some(token(TENANT_B)),
        json_body("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another tenant's project");

    let (status, _) = send(
        Some(&svc),
        Method::PUT,
        &approval_uri(PROJECT_A, "not-a-uuid", ELEMENT_B),
        Some(token(TENANT_A)),
        json_body("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = send(
        Some(&svc),
        Method::PUT,
        &approval_uri(PROJECT_A, ELEMENT_A, ELEMENT_A),
        Some(token(TENANT_A)),
        json_body("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("same_element"), "{body}");

    let long = "x".repeat(501);
    let (status, body) = send(
        Some(&svc),
        Method::PUT,
        &uri,
        Some(token(TENANT_A)),
        json_body(&format!(r#"{{"reason":"{long}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("invalid_reason"), "{body}");

    let (status, _) = send(
        Some(&svc),
        Method::PUT,
        &uri,
        Some(token(TENANT_A)),
        json_body(r#"{"reason":"ok","priority":"high"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown field is refused");

    let (status, _) = send(Some(&svc), Method::PUT, &uri, None, json_body("{}")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// A rule set runs over a stored model. A malformed or self-test-failing rule set is refused.
#[tokio::test]
async fn compliance_runs_a_rule_set_over_a_stored_model() {
    let svc = Fake::new();
    let (_, up) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model = first_id(&up);
    let uri = format!("/api/v1/projects/{PROJECT_A}/models/{model}/compliance");

    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        EXAMPLE_RULES.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""rule_set":{"id":"test/volume""#), "{body}");

    let wrong = EXAMPLE_RULES.replace("\"expect_failed\": 1", "\"expect_failed\": 9");
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_A)),
        wrong.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("invalid_rule_set"), "{body}");

    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &uri,
        Some(token(TENANT_B)),
        EXAMPLE_RULES.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another tenant's model");

    let elsewhere = format!("/api/v1/projects/{UNKNOWN_PROJECT}/models/{model}/compliance");
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &elsewhere,
        Some(token(TENANT_A)),
        EXAMPLE_RULES.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "model under another project");
}

/// Two uploads of the same design compare as unchanged. A model of another tenant is not found.
#[tokio::test]
async fn diff_compares_two_stored_models_of_one_project() {
    let svc = Fake::new();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (_, up) = send(
            Some(&svc),
            Method::POST,
            &upload_uri(PROJECT_A),
            Some(token(TENANT_A)),
            EXTRUDED.to_vec(),
        )
        .await;
        ids.push(first_id(&up));
    }
    let uri = format!(
        "/api/v1/projects/{PROJECT_A}/models/{}/diff/{}",
        ids[0], ids[1]
    );

    let (status, body) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""added":0"#), "{body}");
    assert!(body.contains(r#""removed":0"#), "{body}");
    assert!(body.contains(r#""moved":0"#), "{body}");

    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_B)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// An issue raised from the 3D view keeps its viewpoint, and an issue without one returns null.
#[tokio::test]
async fn issue_keeps_the_viewpoint_it_was_raised_from() {
    let svc = Fake::new();
    let body = json_body(
        r#"{"title":"Door clashes with beam",
            "viewpoint":{"camera":{"target":[1,2,0.5],"yaw":0.8,"pitch":-0.4,"distance":9},
                         "section_height":2.5,
                         "selected":[{"name":"Door D1","category":"Door"}]}}"#,
    );
    let (status, created) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(created.contains(r#""target":[1,2,0.5]"#), "{created}");
    assert!(created.contains(r#""section_height":2.5"#), "{created}");
    assert!(created.contains(r#""name":"Door D1""#), "{created}");

    let (status, plain) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(r#"{"title":"No view"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{plain}");
    assert!(plain.contains(r#""viewpoint":null"#), "{plain}");

    let (status, list) = send(
        Some(&svc),
        Method::GET,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.contains(r#""name":"Door D1""#), "{list}");

    // A refused viewpoint stores nothing.
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(r#"{"title":"bad","viewpoint":{"camera":{"target":[0,0,0],"yaw":0,"pitch":0,"distance":0}}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// A model's element index lists its elements in glTF order with their ids, for its tenant only.
#[tokio::test]
async fn model_elements_list_ids_in_gltf_order() {
    let svc = Fake::new();
    let (_, up) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model = first_id(&up);
    let uri = format!("/api/v1/projects/{PROJECT_A}/models/{model}/elements");

    let (status, body) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.starts_with(r#"[{"index":0,"element":""#), "{body}");
    assert!(body.contains(r#""name":"Window wall""#), "{body}");
    assert!(body.contains(r#""index":1,"element""#), "{body}");

    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_B)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A viewpoint selection can carry the element id, and a malformed id is refused.
#[tokio::test]
async fn viewpoint_selection_keeps_the_element_id() {
    let svc = Fake::new();
    let body = json_body(&format!(
        r#"{{"title":"Wall","viewpoint":{{"selected":[{{"name":"Window wall","category":"Wall","element":"{ELEMENT_A}"}}]}}}}"#
    ));
    let (status, created) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(
        created.contains(&format!(r#""element":"{ELEMENT_A}""#)),
        "{created}"
    );

    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(r#"{"title":"Wall","viewpoint":{"selected":[{"name":"w","category":"Wall","element":"not-an-id"}]}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---- Rule set library (ADR-0019) ----

fn rule_sets_uri(project: &str) -> String {
    format!("/api/v1/projects/{project}/rule-sets")
}

/// A stored rule set is validated, listed without its body, and run over a model by its id. Its
/// versions are never replaced, and another tenant cannot see or use it.
#[tokio::test]
async fn rule_set_library_stores_lists_and_runs_versions() {
    let svc = Fake::new();

    let (status, stored) = send(
        Some(&svc),
        Method::POST,
        &rule_sets_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXAMPLE_RULES.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{stored}");
    assert!(
        stored.contains(r#""rule_set_id":"test/volume""#),
        "{stored}"
    );
    assert!(stored.contains(r#""version":"1.0.0""#), "{stored}");
    let rule_id = first_id(&stored);

    // The same id and version again is a conflict, not a replacement.
    let (status, again) = send(
        Some(&svc),
        Method::POST,
        &rule_sets_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXAMPLE_RULES.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");

    // A rule set that fails its own self-test is not stored.
    let wrong = EXAMPLE_RULES.replace("\"expect_failed\": 1", "\"expect_failed\": 4");
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &rule_sets_uri(PROJECT_A),
        Some(token(TENANT_A)),
        wrong.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, list) = send(
        Some(&svc),
        Method::GET,
        &rule_sets_uri(PROJECT_A),
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(list.contains("test/volume"), "{list}");
    assert!(!list.contains("samples"), "bodies are not listed: {list}");

    // Run the stored version over a model of the project.
    let (_, up) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model = first_id(&up);
    let run = format!("/api/v1/projects/{PROJECT_A}/models/{model}/compliance/{rule_id}");
    let (status, report) = send(
        Some(&svc),
        Method::POST,
        &run,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert!(
        report.contains(r#""rule_set":{"id":"test/volume""#),
        "{report}"
    );

    // Another tenant sees nothing, cannot store into this project, and cannot run the rule set.
    let (_, other_list) = send(
        Some(&svc),
        Method::GET,
        &rule_sets_uri(PROJECT_A),
        Some(token(TENANT_B)),
        Vec::new(),
    )
    .await;
    assert_eq!(other_list, "[]");
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &rule_sets_uri(PROJECT_A),
        Some(token(TENANT_B)),
        EXAMPLE_RULES.as_bytes().to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &run,
        Some(token(TENANT_B)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A stored id under another project is not found either.
    let elsewhere =
        format!("/api/v1/projects/{UNKNOWN_PROJECT}/models/{model}/compliance/{rule_id}");
    let (status, _) = send(
        Some(&svc),
        Method::POST,
        &elsewhere,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The element index is served from the cache on a repeat request, and it is the same document.
#[tokio::test]
async fn model_elements_repeat_requests_are_identical() {
    let svc = Fake::new();
    let (_, up) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let uri = format!(
        "/api/v1/projects/{PROJECT_A}/models/{}/elements",
        first_id(&up)
    );
    let (_, first) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    let (status, second) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first, second);
    // The other tenant still gets nothing, cached or not.
    let (status, _) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_B)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A repeated diff of the same two files returns the same document, from the cache.
#[tokio::test]
async fn diff_repeat_requests_are_identical() {
    let svc = Fake::new();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (_, up) = send(
            Some(&svc),
            Method::POST,
            &upload_uri(PROJECT_A),
            Some(token(TENANT_A)),
            EXTRUDED.to_vec(),
        )
        .await;
        ids.push(first_id(&up));
    }
    let uri = format!(
        "/api/v1/projects/{PROJECT_A}/models/{}/diff/{}",
        ids[0], ids[1]
    );
    let (_, first) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    let (status, second) = send(
        Some(&svc),
        Method::GET,
        &uri,
        Some(token(TENANT_A)),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first, second);
}

// ---- Live updates socket (ADR-0020) ----

fn sync_request(project: &str, protocols: &str, upgrade: bool) -> Request<Full<Bytes>> {
    let mut b = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/projects/{project}/sync"));
    if upgrade {
        b = b
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
    }
    if !protocols.is_empty() {
        b = b.header("sec-websocket-protocol", protocols);
    }
    b.body(Full::new(Bytes::new())).unwrap()
}

/// The raw token of a test caller, as a WebSocket client offers it.
fn raw_token(tenant: &str) -> String {
    token(tenant).trim_start_matches("Bearer ").to_string()
}

/// The upgrade handshake checks the upgrade headers, the token and the project's tenant before it
/// switches protocols, and answers with the RFC 6455 accept key.
#[tokio::test]
async fn sync_socket_upgrade_is_checked_before_switching_protocols() {
    let svc = Fake::new();
    let uri_project = PROJECT_A;

    // Not an upgrade request.
    let res = handle(Some(&svc), sync_request(uri_project, "", false)).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // An upgrade without a token offered.
    let res = handle(Some(&svc), sync_request(uri_project, "tpt.sync", true)).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Another tenant's project is not found.
    let offered = format!("tpt.sync, bearer.{}", raw_token(TENANT_B));
    let res = handle(Some(&svc), sync_request(uri_project, &offered, true)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // The owner gets the switch, with the accept key and the subprotocol.
    let offered = format!("tpt.sync, bearer.{}", raw_token(TENANT_A));
    let res = handle(Some(&svc), sync_request(uri_project, &offered, true)).await;
    assert_eq!(res.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(
        res.headers().get("sec-websocket-accept").unwrap(),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
    assert_eq!(
        res.headers().get("sec-websocket-protocol").unwrap(),
        "tpt.sync"
    );
}

/// A change to an issue is published to the project's socket channel.
#[tokio::test]
async fn issue_changes_are_published_to_the_project_channel() {
    let svc = Fake::new();
    let mut rx = tpt_app_bim_api::sync::shared().subscribe(PROJECT_A);
    let (status, body) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(r#"{"title":"Live"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = first_id(&body);
    // The hub is shared by the tests in this binary, so other changes may arrive first.
    let mut found = None;
    for _ in 0..50 {
        let message = rx.recv().await.expect("the channel stays open");
        if message.contains(r#""type":"issue.created""#)
            && message.contains(&format!(r#""id":"{id}""#))
        {
            found = Some(message);
            break;
        }
    }
    assert!(
        found.is_some(),
        "the issue.created change was not published"
    );
}

// ---- Hardening: children are reached only through their own project (todo.md 4.2) ----

/// A model, issue or clash check is found only under the project it belongs to. The same tenant
/// asking through another project gets the same `404` as for a missing id.
#[tokio::test]
async fn children_are_found_only_under_their_own_project() {
    let svc = Fake::new();
    let (_, up) = send(
        Some(&svc),
        Method::POST,
        &upload_uri(PROJECT_A),
        Some(token(TENANT_A)),
        EXTRUDED.to_vec(),
    )
    .await;
    let model = first_id(&up);
    let (_, issue) = send(
        Some(&svc),
        Method::POST,
        &issues_uri(PROJECT_A),
        Some(token(TENANT_A)),
        json_body(r#"{"title":"Scoped"}"#),
    )
    .await;
    let issue_id = first_id(&issue);

    let other = UNKNOWN_PROJECT;
    let get = |uri: String| {
        let svc = &svc;
        async move {
            send(
                Some(svc),
                Method::GET,
                &uri,
                Some(token(TENANT_A)),
                Vec::new(),
            )
            .await
            .0
        }
    };
    assert_eq!(
        get(format!("/api/v1/projects/{other}/models/{model}")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(format!("/api/v1/projects/{other}/models/{model}/gltf")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(format!("/api/v1/projects/{other}/issues/{issue_id}/bcf")).await,
        StatusCode::NOT_FOUND
    );

    let (status, _) = send(
        Some(&svc),
        Method::PATCH,
        &format!("/api/v1/projects/{other}/issues/{issue_id}"),
        Some(token(TENANT_A)),
        json_body(r#"{"status":"closed"}"#),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a PATCH through another project changes nothing"
    );

    // The same request through the right project still works.
    assert_eq!(
        get(format!("/api/v1/projects/{PROJECT_A}/models/{model}")).await,
        StatusCode::OK
    );
    assert_eq!(
        get(format!(
            "/api/v1/projects/{PROJECT_A}/issues/{issue_id}/bcf"
        ))
        .await,
        StatusCode::OK
    );
}

/// An upload that declares more than the cap is refused before its body is read.
#[tokio::test]
async fn an_upload_declaring_more_than_the_cap_is_refused_at_once() {
    let svc = Fake::new();
    let req = Request::builder()
        .method(Method::POST)
        .uri(upload_uri(PROJECT_A))
        .header(header::AUTHORIZATION, token(TENANT_A))
        .header(header::CONTENT_LENGTH, "1073741824")
        .body(Full::new(Bytes::from_static(b"small")))
        .unwrap();
    let res = handle(Some(&svc), req).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
}
