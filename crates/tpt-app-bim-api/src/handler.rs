// SPDX-License-Identifier: MIT OR Apache-2.0
//! Request routing and handlers (spec §7, Phase 1 subset).
//!
//! Routes:
//!   GET  /health
//!   POST /api/v1/projects                  body = {"name": "..."}, bearer token required
//!   GET  /api/v1/projects                  list, bearer token required
//!   GET  /api/v1/projects/:pid
//!   POST /api/v1/projects/:pid/models      body = IFC file, bearer token required
//!   GET  /api/v1/projects/:pid/models      list, bearer token required
//!   GET  /api/v1/projects/:pid/models/:mid
//!
//! Failures return an [`ErrorResponse`] body. Errors never reveal whether an id
//! exists for another tenant: such requests get 404, same as a missing id.

use bytes::Bytes;
use http::{header, HeaderMap, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use tpt_app_bim_auth::{Claims, Validator};

use crate::{
    bcf, ifc,
    payload::{
        issues_to_json, ErrorResponse, IssueCreate, IssueResponse, IssueUpdate, ModelResponse,
        ProjectCreate, ProjectResponse,
    },
    store::{
        BlobError, BlobStore, IssuePatch, IssueRecord, IssueRepo, ModelRecord, ModelRepo, NewIssue,
        NewModel, ProjectRecord, ProjectRepo, RepoError,
    },
};

/// Issue statuses from spec §8. Any of them may follow any other.
pub const ISSUE_STATUSES: &[&str] = &["open", "in_progress", "resolved", "closed"];

/// Longest issue title accepted, in characters.
pub const MAX_ISSUE_TITLE_CHARS: usize = 200;

use crate::clash;
use crate::payload::{clashes_to_json, ClashCreate, ClashResponse};
use crate::store::{ClashRecord, ClashRepo};

/// Largest clash tolerance accepted, in metres.
pub const MAX_CLASH_TOLERANCE_M: f64 = 1.0;

/// Default upload cap. Override with [`Services::max_upload_bytes`].
pub const DEFAULT_MAX_UPLOAD_BYTES: usize = 256 * 1024 * 1024;

/// Cap for JSON request bodies. Project creation needs far less than this.
pub const MAX_JSON_BODY_BYTES: usize = 64 * 1024;

/// Longest project name accepted, in characters.
pub const MAX_PROJECT_NAME_CHARS: usize = 200;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Everything the handlers need from the outside world.
pub trait Services: Send + Sync {
    type Blobs: BlobStore;
    type Models: ModelRepo;
    type Projects: ProjectRepo;
    type Issues: IssueRepo;
    type Clashes: ClashRepo;

    fn validator(&self) -> &Validator;
    fn blobs(&self) -> &Self::Blobs;
    fn models(&self) -> &Self::Models;
    fn projects(&self) -> &Self::Projects;
    fn issues(&self) -> &Self::Issues;
    fn clashes(&self) -> &Self::Clashes;
    /// A fresh id as a lowercase UUID string.
    fn new_id(&self) -> String;
    /// Current time, seconds since the Unix epoch.
    fn now_unix(&self) -> u64;
    fn max_upload_bytes(&self) -> usize {
        DEFAULT_MAX_UPLOAD_BYTES
    }
}

/// Stand-in used when no services are configured. Model routes return 503.
/// It cannot be constructed, so it exists only as a type.
pub enum Unconfigured {}

impl Services for Unconfigured {
    type Blobs = Unconfigured;
    type Models = Unconfigured;
    type Projects = Unconfigured;
    type Issues = Unconfigured;
    type Clashes = Unconfigured;

    fn clashes(&self) -> &Self::Clashes {
        match *self {}
    }

    fn issues(&self) -> &Self::Issues {
        match *self {}
    }

    fn validator(&self) -> &Validator {
        match *self {}
    }
    fn blobs(&self) -> &Self::Blobs {
        match *self {}
    }
    fn models(&self) -> &Self::Models {
        match *self {}
    }
    fn projects(&self) -> &Self::Projects {
        match *self {}
    }
    fn new_id(&self) -> String {
        match *self {}
    }
    fn now_unix(&self) -> u64 {
        match *self {}
    }
}

impl BlobStore for Unconfigured {
    async fn get(&self, _key: &str) -> Result<Bytes, BlobError> {
        match *self {}
    }
    async fn put(&self, _key: &str, _body: Bytes) -> Result<(), BlobError> {
        match *self {}
    }
    async fn delete(&self, _key: &str) -> Result<(), BlobError> {
        match *self {}
    }
}

impl ModelRepo for Unconfigured {
    async fn mark_ready(&self, _t: &str, _id: &str) -> Result<(), RepoError> {
        match *self {}
    }
    async fn discard(&self, _t: &str, _id: &str) -> Result<(), RepoError> {
        match *self {}
    }
    async fn insert(&self, _t: &str, _m: &NewModel) -> Result<ModelRecord, RepoError> {
        match *self {}
    }
    async fn get(&self, _t: &str, _id: &str) -> Result<Option<ModelRecord>, RepoError> {
        match *self {}
    }
    async fn list(&self, _t: &str, _p: &str) -> Result<Vec<ModelRecord>, RepoError> {
        match *self {}
    }
}

impl ClashRepo for Unconfigured {
    async fn create(
        &self,
        _t: &str,
        _id: &str,
        _p: &str,
        _a: &str,
        _b: &str,
        _tol: f64,
    ) -> Result<ClashRecord, RepoError> {
        match *self {}
    }
    async fn set_status(
        &self,
        _t: &str,
        _id: &str,
        _s: &str,
        _k: Option<&str>,
        _e: Option<&str>,
    ) -> Result<ClashRecord, RepoError> {
        match *self {}
    }
    async fn get(&self, _t: &str, _id: &str) -> Result<Option<ClashRecord>, RepoError> {
        match *self {}
    }
    async fn list(&self, _t: &str, _p: &str) -> Result<Vec<ClashRecord>, RepoError> {
        match *self {}
    }
}

impl IssueRepo for Unconfigured {
    async fn insert(&self, _t: &str, _i: &NewIssue) -> Result<IssueRecord, RepoError> {
        match *self {}
    }
    async fn list(&self, _t: &str, _p: &str) -> Result<Vec<IssueRecord>, RepoError> {
        match *self {}
    }
    async fn get(&self, _t: &str, _id: &str) -> Result<Option<IssueRecord>, RepoError> {
        match *self {}
    }
    async fn insert_many(&self, _t: &str, _i: &[NewIssue]) -> Result<Vec<IssueRecord>, RepoError> {
        match *self {}
    }
    async fn update(&self, _t: &str, _id: &str, _p: &IssuePatch) -> Result<IssueRecord, RepoError> {
        match *self {}
    }
}

impl ProjectRepo for Unconfigured {
    async fn insert(&self, _t: &str, _id: &str, _name: &str) -> Result<ProjectRecord, RepoError> {
        match *self {}
    }
    async fn get(&self, _t: &str, _id: &str) -> Result<Option<ProjectRecord>, RepoError> {
        match *self {}
    }
    async fn list(&self, _t: &str) -> Result<Vec<ProjectRecord>, RepoError> {
        match *self {}
    }
}

/// Handle one request. `services` is `None` when nothing is configured.
pub async fn handle<S, B>(services: Option<&S>, req: Request<B>) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();

    if matches!(segments.as_slice(), ["health"]) {
        return if method == Method::GET {
            json(StatusCode::OK, r#"{"status":"ok"}"#.to_string())
        } else {
            error(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
        };
    }

    let Some(svc) = services else {
        return if is_model_or_project_route(&segments) {
            not_configured()
        } else {
            error(StatusCode::NOT_FOUND, "not_found")
        };
    };

    match (&method, segments.as_slice()) {
        (&Method::POST, ["api", "v1", "projects"]) => {
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            create_project(svc, &tenant, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects"]) => {
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            list_projects(svc, &tenant).await
        }
        (&Method::GET, ["api", "v1", "projects", pid]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            get_project(svc, &tenant, pid).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "models"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            upload(svc, &tenant, pid, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "models"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            list(svc, &tenant, pid).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "models", mid]) => {
            if !is_uuid(pid) || !is_uuid(mid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            get_one(svc, &tenant, mid).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "issues"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            create_issue(svc, &caller, pid, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "issues"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            list_issues(svc, &caller.tenant, pid).await
        }
        (&Method::PATCH, ["api", "v1", "projects", pid, "issues", iid]) => {
            if !is_uuid(pid) || !is_uuid(iid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            update_issue(svc, &caller.tenant, iid, req.into_body()).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "issues", "import"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            let container = wants_container(req.headers());
            import_issue(svc, &caller, pid, container, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "issues", iid, "bcf"]) => {
            if !is_uuid(pid) || !is_uuid(iid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            export_issue(svc, &caller.tenant, iid).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "issues", "export"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            export_container(svc, &tenant, pid).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "models", mid, "gltf"]) => {
            if !is_uuid(pid) || !is_uuid(mid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            model_gltf(svc, &tenant, mid).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "clash-checks"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            create_clash_check(svc, &tenant, pid, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "clash-checks"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            match svc.clashes().list(&tenant, pid).await {
                Ok(records) => {
                    let items: Vec<ClashResponse> =
                        records.into_iter().map(clash_response).collect();
                    json(StatusCode::OK, clashes_to_json(&items))
                }
                Err(e) => repo_error(e),
            }
        }
        (&Method::GET, ["api", "v1", "projects", pid, "clash-checks", cid]) => {
            if !is_uuid(pid) || !is_uuid(cid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            match svc.clashes().get(&tenant, cid).await {
                Ok(Some(record)) => json(StatusCode::OK, clash_response(record).to_json()),
                Ok(None) => error(StatusCode::NOT_FOUND, "not_found"),
                Err(e) => repo_error(e),
            }
        }
        (&Method::GET, ["api", "v1", "projects", pid, "clash-checks", cid, "results"]) => {
            if !is_uuid(pid) || !is_uuid(cid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            clash_results(svc, &tenant, cid).await
        }
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

/// Routes that need services. Without services they answer 503, not 404.
fn is_model_or_project_route(segments: &[&str]) -> bool {
    matches!(segments, ["api", "v1", "projects", ..])
}

/// The verified caller: the tenant for row-level security and the user (token `sub`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Caller {
    pub tenant: String,
    pub user: String,
}

/// Check the bearer token. Returns the caller, or `None` for any failure.
/// Failures are not distinguished to the client, so it cannot probe tokens.
/// Both `tenant_id` and `sub` must be UUIDs: the database stores them as uuid columns.
pub(crate) fn authenticate_caller<S: Services>(svc: &S, headers: &HeaderMap) -> Option<Caller> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let claims: Claims = svc.validator().verify(token, svc.now_unix()).ok()?;
    if !is_uuid(&claims.tenant_id) || !is_uuid(&claims.sub) {
        return None;
    }
    Some(Caller {
        tenant: claims.tenant_id,
        user: claims.sub,
    })
}

/// Tenant only, for routes that do not need the user.
fn authenticate<S: Services>(svc: &S, headers: &HeaderMap) -> Option<String> {
    authenticate_caller(svc, headers).map(|c| c.tenant)
}

fn unauthorized() -> Response<Full<Bytes>> {
    error(StatusCode::UNAUTHORIZED, "unauthorized")
}

/// Read a body into memory, refusing anything over `limit` with 413.
async fn read_body<B>(body: B, limit: usize) -> Result<Bytes, Box<Response<Full<Bytes>>>>
where
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    match Limited::new(body, limit).collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(e) if e.is::<LengthLimitError>() => {
            Err(Box::new(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large")))
        }
        Err(_) => Err(Box::new(error(StatusCode::BAD_REQUEST, "bad_body"))),
    }
}

async fn create_project<S, B>(svc: &S, tenant: &str, body: B) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let bytes = match read_body(body, MAX_JSON_BODY_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let input = match ProjectCreate::from_json(&bytes) {
        Ok(p) => p,
        Err(e) => return error_with(StatusCode::BAD_REQUEST, "invalid_body", &e.to_string()),
    };
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > MAX_PROJECT_NAME_CHARS {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_name",
            "name must be 1 to 200 characters",
        );
    }

    let id = svc.new_id();
    if !is_uuid(&id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    match svc.projects().insert(tenant, &id, name).await {
        Ok(record) => json(StatusCode::CREATED, project_response(record).to_json()),
        Err(e) => repo_error(e),
    }
}

async fn list_projects<S: Services>(svc: &S, tenant: &str) -> Response<Full<Bytes>> {
    match svc.projects().list(tenant).await {
        Ok(records) => {
            let items: Vec<ProjectResponse> = records.into_iter().map(project_response).collect();
            json(StatusCode::OK, crate::payload::projects_to_json(&items))
        }
        Err(e) => repo_error(e),
    }
}

async fn get_project<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
) -> Response<Full<Bytes>> {
    match svc.projects().get(tenant, project_id).await {
        Ok(Some(record)) => json(StatusCode::OK, project_response(record).to_json()),
        Ok(None) => error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => repo_error(e),
    }
}

async fn upload<S, B>(svc: &S, tenant: &str, project_id: &str, body: B) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let bytes = match read_body(body, svc.max_upload_bytes()).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };

    let summary = match ifc::summarize(&bytes) {
        Ok(s) => s,
        Err(e) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_ifc",
                &e.to_string(),
            );
        }
    };

    let model_id = svc.new_id();
    if !is_uuid(&model_id) {
        // Our own id generator is broken. Fail loudly rather than write an unusable key.
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    let object_key = format!("projects/{project_id}/models/{model_id}.ifc");

    // Order matters. The row goes in first, as pending, so a crash after the upload
    // leaves a row the sweeper can find. The blob goes next. The row is marked ready last.
    let new = NewModel {
        id: model_id.clone(),
        project_id: project_id.to_string(),
        name: if summary.project_name.is_empty() {
            "untitled".to_string()
        } else {
            summary.project_name
        },
        object_key: object_key.clone(),
    };
    let record = match svc.models().insert(tenant, &new).await {
        Ok(record) => record,
        // Nothing has been uploaded yet, so there is nothing to clean up.
        Err(e) => return repo_error(e),
    };

    if svc.blobs().put(&object_key, bytes).await.is_err() {
        // The upload failed, so drop the pending row now rather than wait for the sweep.
        if let Err(e) = svc.models().discard(tenant, &model_id).await {
            eprintln!("pending model {model_id} left for the sweep: discard failed: {e:?}");
        }
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }

    match svc.models().mark_ready(tenant, &model_id).await {
        Ok(()) => json(StatusCode::CREATED, model_response(record).to_json()),
        Err(e) => {
            // The blob exists but the row is still pending. The sweep removes both after the grace period.
            eprintln!("model {model_id} left pending after upload: mark_ready failed: {e:?}");
            repo_error(e)
        }
    }
}

async fn list<S: Services>(svc: &S, tenant: &str, project_id: &str) -> Response<Full<Bytes>> {
    match svc.models().list(tenant, project_id).await {
        Ok(records) => {
            let items: Vec<ModelResponse> = records.into_iter().map(model_response).collect();
            json(StatusCode::OK, crate::payload::models_to_json(&items))
        }
        Err(e) => repo_error(e),
    }
}

async fn get_one<S: Services>(svc: &S, tenant: &str, model_id: &str) -> Response<Full<Bytes>> {
    match svc.models().get(tenant, model_id).await {
        Ok(Some(record)) => json(StatusCode::OK, model_response(record).to_json()),
        Ok(None) => error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => repo_error(e),
    }
}

fn model_response(r: ModelRecord) -> ModelResponse {
    ModelResponse {
        id: r.id,
        project_id: r.project_id,
        name: r.name,
        created_at: r.created_at,
    }
}

fn project_response(r: ProjectRecord) -> ProjectResponse {
    ProjectResponse {
        id: r.id,
        name: r.name,
        created_at: r.created_at,
    }
}

fn repo_error(e: RepoError) -> Response<Full<Bytes>> {
    match e {
        RepoError::NotVisible => error(StatusCode::NOT_FOUND, "not_found"),
        RepoError::Conflict => error(StatusCode::CONFLICT, "conflict"),
        RepoError::Backend(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

fn not_configured() -> Response<Full<Bytes>> {
    error(StatusCode::SERVICE_UNAVAILABLE, "not_configured")
}

fn json(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("static response parts are valid")
}

fn error(status: StatusCode, code: &str) -> Response<Full<Bytes>> {
    json(
        status,
        ErrorResponse {
            error: code.to_string(),
        }
        .to_json(),
    )
}

fn error_with(status: StatusCode, code: &str, detail: &str) -> Response<Full<Bytes>> {
    // `code` is a fixed label. `detail` comes from our parser and may echo the input, so it is JSON-escaped.
    let body = nanojson::stringify_as(|s| {
        s.object_begin()?;
        s.member("error")?;
        s.string(code)?;
        s.member("detail")?;
        s.string(detail)?;
        s.object_end()
    })
    .expect("flat object encodes");
    json(status, body)
}

async fn create_issue<S, B>(
    svc: &S,
    caller: &Caller,
    project_id: &str,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let bytes = match read_body(body, MAX_JSON_BODY_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let input = match IssueCreate::from_json(&bytes) {
        Ok(i) => i,
        Err(e) => return error_with(StatusCode::BAD_REQUEST, "invalid_body", &e.to_string()),
    };
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > MAX_ISSUE_TITLE_CHARS {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_title",
            "title must be 1 to 200 characters",
        );
    }
    if let Some(assignee) = &input.assigned_to {
        if !is_uuid(assignee) {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_assignee",
                "assigned_to must be a UUID",
            );
        }
    }

    let new = NewIssue {
        id: svc.new_id(),
        project_id: project_id.to_string(),
        title: title.to_string(),
        status: "open".to_string(),
        created_by: caller.user.clone(),
        assigned_to: input.assigned_to,
        description: None,
        bcf_guid: None,
    };
    if !is_uuid(&new.id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    match svc.issues().insert(&caller.tenant, &new).await {
        Ok(record) => json(StatusCode::CREATED, issue_response(record).to_json()),
        Err(e) => repo_error(e),
    }
}

async fn list_issues<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
) -> Response<Full<Bytes>> {
    match svc.issues().list(tenant, project_id).await {
        Ok(records) => {
            let items: Vec<IssueResponse> = records.into_iter().map(issue_response).collect();
            json(StatusCode::OK, issues_to_json(&items))
        }
        Err(e) => repo_error(e),
    }
}

async fn update_issue<S, B>(svc: &S, tenant: &str, issue_id: &str, body: B) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let bytes = match read_body(body, MAX_JSON_BODY_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let input = match IssueUpdate::from_json(&bytes) {
        Ok(i) => i,
        Err(e) => return error_with(StatusCode::BAD_REQUEST, "invalid_body", &e.to_string()),
    };
    if input.title.is_none() && input.status.is_none() && input.assigned_to.is_none() {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "empty_patch",
            "send at least one of title, status or assigned_to",
        );
    }
    let title = match input.title {
        None => None,
        Some(t) => {
            let t = t.trim().to_string();
            if t.is_empty() || t.chars().count() > MAX_ISSUE_TITLE_CHARS {
                return error_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_title",
                    "title must be 1 to 200 characters",
                );
            }
            Some(t)
        }
    };
    if let Some(status) = &input.status {
        if !ISSUE_STATUSES.contains(&status.as_str()) {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_status",
                "status must be open, in_progress, resolved or closed",
            );
        }
    }
    if let Some(Some(assignee)) = &input.assigned_to {
        if !is_uuid(assignee) {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_assignee",
                "assigned_to must be a UUID or null",
            );
        }
    }

    let patch = IssuePatch {
        title,
        status: input.status,
        assigned_to: input.assigned_to,
    };
    match svc.issues().update(tenant, issue_id, &patch).await {
        Ok(record) => json(StatusCode::OK, issue_response(record).to_json()),
        Err(e) => repo_error(e),
    }
}

fn issue_response(r: IssueRecord) -> IssueResponse {
    IssueResponse {
        id: r.id,
        project_id: r.project_id,
        title: r.title,
        status: r.status,
        assigned_to: r.assigned_to,
        created_by: r.created_by,
        created_at: r.created_at,
        updated_at: r.updated_at,
        description: r.description,
        bcf_guid: r.bcf_guid,
    }
}

/// Longest BCF markup accepted. One topic is far smaller than this.
pub const MAX_BCF_BYTES: usize = 1024 * 1024;

/// The import body is a `.bcfzip` container when its Content-Type says zip, and one markup document otherwise.
fn wants_container(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("zip"))
}

async fn import_issue<S, B>(
    svc: &S,
    caller: &Caller,
    project_id: &str,
    container: bool,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    if container {
        return import_container_issues(svc, caller, project_id, body).await;
    }
    let bytes = match read_body(body, MAX_BCF_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_bcf",
            "BCF markup must be UTF-8",
        );
    };
    let imported = match bcf::import(text) {
        Ok(i) => i,
        Err(bcf::ImportError::UnknownStatus(s)) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_status",
                &format!("topic status `{s}` is not supported"),
            );
        }
        Err(e) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_bcf",
                &e.to_string(),
            )
        }
    };
    let title = imported.title.trim();
    if title.is_empty() || title.chars().count() > MAX_ISSUE_TITLE_CHARS {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_title",
            "topic title must be 1 to 200 characters",
        );
    }

    // BCF assignees and authors are free text, not our user ids, so they are not stored.
    let new = NewIssue {
        id: svc.new_id(),
        project_id: project_id.to_string(),
        title: title.to_string(),
        status: imported.status,
        created_by: caller.user.clone(),
        assigned_to: None,
        description: imported.description,
        bcf_guid: Some(imported.guid),
    };
    if !is_uuid(&new.id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    match svc.issues().insert(&caller.tenant, &new).await {
        Ok(record) => json(StatusCode::CREATED, issue_response(record).to_json()),
        // A second import of the same guid into the project is a conflict, not a silent duplicate.
        Err(e) => repo_error(e),
    }
}

async fn import_container_issues<S, B>(
    svc: &S,
    caller: &Caller,
    project_id: &str,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let bytes = match read_body(body, bcf::MAX_CONTAINER_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let topics = match bcf::import_container(&bytes) {
        Ok(t) => t,
        Err(bcf::ImportError::UnknownStatus(s)) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_status",
                &format!("topic status `{s}` is not supported"),
            );
        }
        Err(e) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_bcf",
                &e.to_string(),
            )
        }
    };
    if topics.is_empty() {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_bcf",
            "container has no topics",
        );
    }

    let mut batch = Vec::with_capacity(topics.len());
    for topic in topics {
        let title = topic.title.trim().to_string();
        if title.is_empty() || title.chars().count() > MAX_ISSUE_TITLE_CHARS {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_title",
                &format!("topic {}: title must be 1 to 200 characters", topic.guid),
            );
        }
        let id = svc.new_id();
        if !is_uuid(&id) {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
        }
        batch.push(NewIssue {
            id,
            project_id: project_id.to_string(),
            title,
            status: topic.status,
            created_by: caller.user.clone(),
            assigned_to: None,
            description: topic.description,
            bcf_guid: Some(topic.guid),
        });
    }

    // One transaction: a guid clash with anything stored, or within the container, stores nothing.
    match svc.issues().insert_many(&caller.tenant, &batch).await {
        Ok(records) => {
            let items: Vec<IssueResponse> = records.into_iter().map(issue_response).collect();
            json(StatusCode::CREATED, issues_to_json(&items))
        }
        Err(e) => repo_error(e),
    }
}

/// glTF for one model. The stored IFC is parsed again on every request.
/// The parse runs on the request's task, so very large models will hold up other requests until it is cached or moved to a worker (todo.md, Phase 4).
async fn model_gltf<S: Services>(svc: &S, tenant: &str, model_id: &str) -> Response<Full<Bytes>> {
    let record = match svc.models().get(tenant, model_id).await {
        Ok(Some(record)) => record,
        Ok(None) => return error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => return repo_error(e),
    };
    let bytes = match svc.blobs().get(&record.object_key).await {
        Ok(b) => b,
        Err(BlobError(msg)) => {
            eprintln!("gltf: cannot read {}: {msg}", record.object_key);
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
        }
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        eprintln!("gltf: stored file for model {model_id} is not UTF-8");
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    };
    match crate::gltf::export(text) {
        Ok(json) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "model/gltf+json")
            .body(Full::new(Bytes::from(json)))
            .expect("static response parts are valid"),
        Err(e) => {
            eprintln!("gltf: model {model_id}: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

/// Start a clash check between two models of the project, run it, and store the result.
/// The check runs inside this request, on a blocking thread. A job queue is the next step (todo.md).
async fn create_clash_check<S, B>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let bytes = match read_body(body, MAX_JSON_BODY_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let input = match ClashCreate::from_json(&bytes) {
        Ok(i) => i,
        Err(e) => return error_with(StatusCode::BAD_REQUEST, "invalid_body", &e.to_string()),
    };
    if !is_uuid(&input.model_a) || !is_uuid(&input.model_b) {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_model_id",
            "model ids must be UUIDs",
        );
    }
    if input.model_a == input.model_b {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "same_model",
            "choose two different models",
        );
    }
    let tolerance = input.tolerance.unwrap_or(0.0);
    if !tolerance.is_finite() || !(0.0..=MAX_CLASH_TOLERANCE_M).contains(&tolerance) {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_tolerance",
            "tolerance must be between 0 and 1 metre",
        );
    }

    let mut keys = Vec::with_capacity(2);
    for model_id in [&input.model_a, &input.model_b] {
        match svc.models().get(tenant, model_id).await {
            Ok(Some(record)) if record.project_id == project_id => keys.push(record.object_key),
            Ok(Some(_)) => {
                return error_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "model_not_in_project",
                    "both models must belong to this project",
                );
            }
            Ok(None) => return error(StatusCode::NOT_FOUND, "not_found"),
            Err(e) => return repo_error(e),
        }
    }

    let id = svc.new_id();
    if !is_uuid(&id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    let record = match svc
        .clashes()
        .create(
            tenant,
            &id,
            project_id,
            &input.model_a,
            &input.model_b,
            tolerance,
        )
        .await
    {
        Ok(r) => r,
        Err(e) => return repo_error(e),
    };

    match run_clash(svc, tenant, &record, &keys).await {
        Ok(record) => json(StatusCode::CREATED, clash_response(record).to_json()),
        Err(msg) => {
            eprintln!("clash {id} failed: {msg}");
            // Record the failure, so the caller can see it later. The detail stays in the log.
            let _ = svc
                .clashes()
                .set_status(
                    tenant,
                    &id,
                    "failed",
                    None,
                    Some("the check could not be completed"),
                )
                .await;
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

/// Read both models, run the check, store the result document, and mark the check completed.
/// Any failure returns the reason as a string, for the log.
async fn run_clash<S: Services>(
    svc: &S,
    tenant: &str,
    record: &ClashRecord,
    model_keys: &[String],
) -> Result<ClashRecord, String> {
    let mut sides = Vec::with_capacity(2);
    for key in model_keys {
        let bytes = svc.blobs().get(key).await.map_err(|BlobError(m)| m)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| format!("{key} is not UTF-8"))?;
        sides.push(clash::load(text).map_err(|e| e.to_string())?);
    }
    let b = sides.pop().expect("two sides");
    let a = sides.pop().expect("two sides");
    let pairs = clash::detect(a, b, record.tolerance)
        .await
        .map_err(|e| e.to_string())?;

    let result_key = format!(
        "projects/{}/clash-checks/{}.json",
        record.project_id, record.id
    );
    let document = clash::results_json(&pairs);
    svc.blobs()
        .put(&result_key, Bytes::from(document))
        .await
        .map_err(|BlobError(m)| m)?;
    svc.clashes()
        .set_status(tenant, &record.id, "completed", Some(&result_key), None)
        .await
        .map_err(|e| format!("{e:?}"))
}

/// The stored result document of a completed check.
async fn clash_results<S: Services>(
    svc: &S,
    tenant: &str,
    clash_id: &str,
) -> Response<Full<Bytes>> {
    let record = match svc.clashes().get(tenant, clash_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => return repo_error(e),
    };
    if record.status != "completed" {
        return error_with(
            StatusCode::CONFLICT,
            "not_completed",
            &format!("check is {}", record.status),
        );
    }
    let Some(key) = record.result_key else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    };
    match svc.blobs().get(&key).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(bytes))
            .expect("static response parts are valid"),
        Err(BlobError(m)) => {
            eprintln!("clash results {key}: {m}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

fn clash_response(r: ClashRecord) -> ClashResponse {
    ClashResponse {
        id: r.id,
        project_id: r.project_id,
        status: r.status,
        model_a: r.model_a,
        model_b: r.model_b,
        tolerance: r.tolerance,
        error: r.error,
        result_key: r.result_key,
        created_at: r.created_at,
        completed_at: r.completed_at,
    }
}

async fn export_container<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
) -> Response<Full<Bytes>> {
    let issues = match svc.issues().list(tenant, project_id).await {
        Ok(issues) => issues,
        Err(e) => return repo_error(e),
    };
    match bcf::export_container(&issues) {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .body(Full::new(Bytes::from(bytes)))
            .expect("static response parts are valid"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

async fn export_issue<S: Services>(svc: &S, tenant: &str, issue_id: &str) -> Response<Full<Bytes>> {
    match svc.issues().get(tenant, issue_id).await {
        Ok(Some(record)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/xml")
            .body(Full::new(Bytes::from(bcf::export(&record))))
            .expect("static response parts are valid"),
        Ok(None) => error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => repo_error(e),
    }
}

/// Canonical UUID text: 8-4-4-4-12 hex digits.
pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_shape() {
        assert!(is_uuid("00000000-0000-4000-8000-000000000001"));
        assert!(is_uuid("ABCDEF01-0000-4000-8000-000000000001"));
        assert!(!is_uuid("00000000-0000-4000-8000-00000000000"));
        assert!(!is_uuid("00000000_0000-4000-8000-000000000001"));
        assert!(!is_uuid("zz000000-0000-4000-8000-000000000001"));
        assert!(!is_uuid(""));
    }
}
