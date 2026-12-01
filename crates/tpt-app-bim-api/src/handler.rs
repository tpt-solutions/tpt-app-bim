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
    ifc,
    payload::{ErrorResponse, ModelResponse, ProjectCreate, ProjectResponse},
    store::{
        BlobError, BlobStore, ModelRecord, ModelRepo, NewModel, ProjectRecord, ProjectRepo,
        RepoError,
    },
};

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

    fn validator(&self) -> &Validator;
    fn blobs(&self) -> &Self::Blobs;
    fn models(&self) -> &Self::Models;
    fn projects(&self) -> &Self::Projects;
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
    async fn put(&self, _key: &str, _body: Bytes) -> Result<(), BlobError> {
        match *self {}
    }
    async fn delete(&self, _key: &str) -> Result<(), BlobError> {
        match *self {}
    }
}

impl ModelRepo for Unconfigured {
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
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

/// Routes that need services. Without services they answer 503, not 404.
fn is_model_or_project_route(segments: &[&str]) -> bool {
    matches!(segments, ["api", "v1", "projects", ..])
}

/// Check the bearer token. Returns the tenant id, or `None` for any failure.
/// Failures are not distinguished to the client, so it cannot probe tokens.
fn authenticate<S: Services>(svc: &S, headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let claims: Claims = svc.validator().verify(token, svc.now_unix()).ok()?;
    if !is_uuid(&claims.tenant_id) {
        return None;
    }
    Some(claims.tenant_id)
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

    if svc.blobs().put(&object_key, bytes).await.is_err() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }

    let new = NewModel {
        id: model_id,
        project_id: project_id.to_string(),
        name: if summary.project_name.is_empty() {
            "untitled".to_string()
        } else {
            summary.project_name
        },
        object_key: object_key.clone(),
    };

    match svc.models().insert(tenant, &new).await {
        Ok(record) => json(StatusCode::CREATED, model_response(record).to_json()),
        Err(e) => {
            // Roll back the blob so a refused or failed insert leaves no orphan.
            // If the delete also fails, the blob is orphaned; log its key for the sweep (todo.md).
            if let Err(BlobError(msg)) = svc.blobs().delete(&object_key).await {
                eprintln!("orphaned blob {object_key}: delete failed: {msg}");
            }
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
