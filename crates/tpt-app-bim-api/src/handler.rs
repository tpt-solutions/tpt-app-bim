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

use crate::analysis::{self, AnalysisError};
use crate::clash;
use crate::clash_queue::{ClashJob, ClashQueue};
use crate::gltf::GltfCache;
use crate::payload::{clashes_to_json, ClashCreate, ClashResponse, Viewpoint};
use crate::store::{
    ApprovalRepo, ClashApproval, ClashRecord, ClashRepo, NewRuleSet, RuleSetRecord, RuleSetRepo,
    UnfinishedClash,
};

/// Largest clash tolerance accepted, in metres.
pub const MAX_CLASH_TOLERANCE_M: f64 = 1.0;

/// Default upload cap. Override with [`Services::max_upload_bytes`]. An upload is held in memory
/// while it is validated, so the cap is also the memory bound for one upload.
pub const DEFAULT_MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Uploads that may be read and validated at once. Each holds up to the cap in memory, and parsing
/// copies it once more, so the peak is about twice this times the cap. Further uploads wait.
pub const MAX_CONCURRENT_UPLOADS: usize = 4;

/// The slots that bound concurrent uploads. One set per process.
fn upload_slots() -> &'static tokio::sync::Semaphore {
    static SLOTS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    SLOTS.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_UPLOADS))
}

/// The Content-Length a request declares, if it declares one.
fn declared_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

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
    type Approvals: ApprovalRepo;
    type RuleSets: RuleSetRepo;

    fn validator(&self) -> &Validator;
    fn blobs(&self) -> &Self::Blobs;
    fn models(&self) -> &Self::Models;
    fn projects(&self) -> &Self::Projects;
    fn issues(&self) -> &Self::Issues;
    fn clashes(&self) -> &Self::Clashes;
    fn approvals(&self) -> &Self::Approvals;
    fn rule_sets(&self) -> &Self::RuleSets;
    /// A fresh id as a lowercase UUID string.
    fn new_id(&self) -> String;
    /// Current time, seconds since the Unix epoch.
    fn now_unix(&self) -> u64;
    fn max_upload_bytes(&self) -> usize {
        DEFAULT_MAX_UPLOAD_BYTES
    }
    /// The clash job queue, when this process runs a worker for it. When None, a check
    /// runs inside its request and the response is `201` with the result.
    fn clash_queue(&self) -> Option<&ClashQueue> {
        None
    }
    /// The glTF cache for this service instance. Each instance keeps its own, so two services
    /// never share entries.
    fn gltf_cache(&self) -> &GltfCache;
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
    type Approvals = Unconfigured;
    type RuleSets = Unconfigured;

    fn clashes(&self) -> &Self::Clashes {
        match *self {}
    }

    fn approvals(&self) -> &Self::Approvals {
        match *self {}
    }

    fn rule_sets(&self) -> &Self::RuleSets {
        match *self {}
    }

    fn gltf_cache(&self) -> &GltfCache {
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

impl RuleSetRepo for Unconfigured {
    async fn insert(&self, _t: &str, _r: &NewRuleSet) -> Result<RuleSetRecord, RepoError> {
        match *self {}
    }
    async fn list(&self, _t: &str, _p: &str) -> Result<Vec<RuleSetRecord>, RepoError> {
        match *self {}
    }
    async fn get(&self, _t: &str, _id: &str) -> Result<Option<RuleSetRecord>, RepoError> {
        match *self {}
    }
}

impl ApprovalRepo for Unconfigured {
    async fn list(&self, _t: &str, _p: &str) -> Result<Vec<ClashApproval>, RepoError> {
        match *self {}
    }
    async fn upsert(
        &self,
        _t: &str,
        _p: &str,
        _a: &str,
        _b: &str,
        _r: Option<&str>,
        _by: &str,
    ) -> Result<(ClashApproval, bool), RepoError> {
        match *self {}
    }
    async fn delete(&self, _t: &str, _p: &str, _a: &str, _b: &str) -> Result<bool, RepoError> {
        match *self {}
    }
}

impl ClashRepo for Unconfigured {
    async fn unfinished(&self) -> Result<Vec<UnfinishedClash>, RepoError> {
        match *self {}
    }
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

    if method == Method::GET {
        if let ["api", "v1", "projects", pid, "sync"] = segments.as_slice() {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            return sync_upgrade(svc, req, pid).await;
        }
    }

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
            let declared = declared_length(req.headers());
            upload(svc, &tenant, pid, declared, req.into_body()).await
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
            get_one(svc, &tenant, pid, mid).await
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
            update_issue(svc, &caller.tenant, pid, iid, req.into_body()).await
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
            export_issue(svc, &caller.tenant, pid, iid).await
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
        (&Method::GET, ["api", "v1", "projects", pid, "models", mid, "elements"]) => {
            if !is_uuid(pid) || !is_uuid(mid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            model_elements(svc, &tenant, pid, mid).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "models", mid, "gltf"]) => {
            if !is_uuid(pid) || !is_uuid(mid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            model_gltf(svc, &tenant, pid, mid).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "rule-sets"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            store_rule_set(svc, &caller, pid, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "rule-sets"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            list_rule_sets(svc, &tenant, pid).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "models", mid, "compliance", rid]) => {
            if !is_uuid(pid) || !is_uuid(mid) || !is_uuid(rid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            model_compliance_stored(svc, &tenant, pid, mid, rid).await
        }
        (&Method::POST, ["api", "v1", "projects", pid, "models", mid, "compliance"]) => {
            if !is_uuid(pid) || !is_uuid(mid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            model_compliance(svc, &tenant, pid, mid, req.into_body()).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "models", base, "diff", compare]) => {
            if !is_uuid(pid) || !is_uuid(base) || !is_uuid(compare) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            model_diff(svc, &tenant, pid, base, compare).await
        }
        (&Method::GET, ["api", "v1", "projects", pid, "clash-approvals"]) => {
            if !is_uuid(pid) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            list_approvals(svc, &tenant, pid).await
        }
        (&Method::PUT, ["api", "v1", "projects", pid, "clash-approvals", a, b]) => {
            if !is_uuid(pid) || !is_uuid(a) || !is_uuid(b) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(caller) = authenticate_caller(svc, req.headers()) else {
                return unauthorized();
            };
            put_approval(svc, &caller, pid, a, b, req.into_body()).await
        }
        (&Method::DELETE, ["api", "v1", "projects", pid, "clash-approvals", a, b]) => {
            if !is_uuid(pid) || !is_uuid(a) || !is_uuid(b) {
                return error(StatusCode::BAD_REQUEST, "bad_id");
            }
            let Some(tenant) = authenticate(svc, req.headers()) else {
                return unauthorized();
            };
            delete_approval(svc, &tenant, pid, a, b).await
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
                Ok(Some(record)) if record.project_id == *pid => {
                    json(StatusCode::OK, clash_response(record).to_json())
                }
                Ok(_) => error(StatusCode::NOT_FOUND, "not_found"),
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
            clash_results(svc, &tenant, pid, cid).await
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
    caller_from_token(svc, token)
}

/// Verify a bearer token and read its tenant and user.
pub(crate) fn caller_from_token<S: Services>(svc: &S, token: &str) -> Option<Caller> {
    let claims: Claims = svc.validator().verify(token, svc.now_unix()).ok()?;
    if !is_uuid(&claims.tenant_id) || !is_uuid(&claims.sub) {
        return None;
    }
    Some(Caller {
        tenant: claims.tenant_id,
        user: claims.sub,
    })
}

/// `GET .../projects/{pid}/sync`: switch to the live-updates WebSocket (ADR-0020). The client
/// offers `tpt.sync` and `bearer.<token>` as subprotocols. The token is checked here, before the
/// switch, and the project must belong to the token's tenant.
async fn sync_upgrade<S: Services, B>(
    svc: &S,
    req: Request<B>,
    project_id: &str,
) -> Response<Full<Bytes>>
where
    B: http_body::Body<Data = Bytes> + Send + 'static,
{
    let headers = req.headers();
    let header_text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let connection_upgrades = header_text("connection")
        .map(|v| {
            v.split(',')
                .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        })
        .unwrap_or(false);
    let is_websocket = header_text("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let version_13 = header_text("sec-websocket-version").as_deref() == Some("13");
    let key = header_text("sec-websocket-key").filter(|k| crate::sync::is_valid_client_key(k));
    let (Some(key), true) = (key, connection_upgrades && is_websocket && version_13) else {
        return error_with(
            StatusCode::BAD_REQUEST,
            "bad_upgrade",
            "a WebSocket upgrade is required",
        );
    };
    let token = header_text("sec-websocket-protocol").and_then(|offered| {
        offered
            .split(',')
            .map(str::trim)
            .find_map(|p| p.strip_prefix("bearer.").map(str::to_string))
    });
    let Some(caller) = token.as_deref().and_then(|t| caller_from_token(svc, t)) else {
        return unauthorized();
    };
    match svc.projects().get(&caller.tenant, project_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => return repo_error(e),
    }

    let accept = crate::sync::accept_key(&key);
    let on_upgrade = hyper::upgrade::on(req);
    let project = project_id.to_string();
    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                crate::sync::serve(hyper_util::rt::TokioIo::new(upgraded), project).await;
            }
            Err(e) => eprintln!("sync: upgrade failed: {e}"),
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header("sec-websocket-accept", accept)
        .header("sec-websocket-protocol", crate::sync::SUBPROTOCOL)
        .body(Full::new(Bytes::new()))
        .expect("static response parts are valid")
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
    // A body that arrives too slowly is cut off, so a client cannot hold a request open by trickling.
    match tokio::time::timeout(BODY_READ_TIMEOUT, Limited::new(body, limit).collect()).await {
        Err(_) => Err(Box::new(error(StatusCode::REQUEST_TIMEOUT, "timeout"))),
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(e)) if e.is::<LengthLimitError>() => {
            Err(Box::new(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large")))
        }
        Ok(Err(_)) => Err(Box::new(error(StatusCode::BAD_REQUEST, "bad_body"))),
    }
}

/// Longest a request body may take to arrive, in total.
pub const BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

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

async fn upload<S, B>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    declared: Option<u64>,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    // Refuse a declared size over the cap before reading anything. The read below stops at the
    // cap too, for requests that declare no size or declare a false one.
    if declared.is_some_and(|n| n > svc.max_upload_bytes() as u64) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large");
    }
    // Wait for a slot, so only a bounded number of files are in memory at once.
    let _slot = match upload_slots().acquire().await {
        Ok(permit) => permit,
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    };
    let bytes = match read_body(body, svc.max_upload_bytes()).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };

    // Parsing a large file takes long enough to stall the runtime, so it runs on a blocking thread.
    let parsed = {
        let bytes = bytes.clone();
        tokio::task::spawn_blocking(move || ifc::summarize(&bytes)).await
    };
    let summary = match parsed {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_ifc",
                &e.to_string(),
            );
        }
        Err(e) => {
            eprintln!("upload: parse task failed: {e}");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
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
        Ok(()) => {
            crate::sync::announce("model.ready", project_id, &model_id);
            json(StatusCode::CREATED, model_response(record).to_json())
        }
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

async fn get_one<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
) -> Response<Full<Bytes>> {
    match svc.models().get(tenant, model_id).await {
        // A model of another project is not found here, even if it is the tenant's.
        Ok(Some(record)) if record.project_id == project_id => {
            json(StatusCode::OK, model_response(record).to_json())
        }
        Ok(_) => error(StatusCode::NOT_FOUND, "not_found"),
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
        viewpoint: input.viewpoint.as_ref().map(|v| v.to_json()),
    };
    if !is_uuid(&new.id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    match svc.issues().insert(&caller.tenant, &new).await {
        Ok(record) => {
            crate::sync::announce("issue.created", project_id, &record.id);
            json(StatusCode::CREATED, issue_response(record).to_json())
        }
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

async fn update_issue<S, B>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    issue_id: &str,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    match svc.issues().get(tenant, issue_id).await {
        Ok(Some(record)) if record.project_id == project_id => {}
        Ok(_) => return error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => return repo_error(e),
    }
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
        Ok(record) => {
            crate::sync::announce("issue.updated", &record.project_id, &record.id);
            json(StatusCode::OK, issue_response(record).to_json())
        }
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
        viewpoint: r
            .viewpoint
            .as_deref()
            .and_then(|text| match Viewpoint::from_json_text(text) {
                Ok(v) => Some(v),
                Err(m) => {
                    eprintln!("issue: stored viewpoint is unreadable: {m}");
                    None
                }
            }),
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
        viewpoint: None,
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
            viewpoint: None,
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

/// glTF for one model. The tenant check runs on every request. The export is cached by
/// object key, so the IFC is parsed once per model until it is evicted. A cache miss parses
/// on a blocking thread, so a large model does not hold up the runtime.
async fn model_gltf<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
) -> Response<Full<Bytes>> {
    let record = match svc.models().get(tenant, model_id).await {
        Ok(Some(record)) if record.project_id == project_id => record,
        Ok(_) => return error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => return repo_error(e),
    };
    let cache = svc.gltf_cache();
    let json = if let Some(hit) = cache.get(&record.object_key) {
        hit
    } else {
        let bytes = match svc.blobs().get(&record.object_key).await {
            Ok(b) => b,
            Err(BlobError(msg)) => {
                eprintln!("gltf: cannot read {}: {msg}", record.object_key);
                return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
            }
        };
        let exported = tokio::task::spawn_blocking(move || {
            let text =
                std::str::from_utf8(&bytes).map_err(|_| "stored file is not UTF-8".to_string())?;
            crate::gltf::export(text).map_err(|e| e.to_string())
        })
        .await;
        match exported {
            Ok(Ok(text)) => {
                let json = Bytes::from(text);
                cache.insert(&record.object_key, json.clone());
                json
            }
            Ok(Err(msg)) => {
                eprintln!("gltf: model {model_id}: {msg}");
                return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
            }
            Err(e) => {
                eprintln!("gltf: model {model_id}: export task failed: {e}");
                return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
            }
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "model/gltf+json")
        .body(Full::new(json))
        .expect("static response parts are valid")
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

    if let Some(queue) = svc.clash_queue() {
        let job = ClashJob {
            tenant: tenant.to_string(),
            record: record.clone(),
            model_keys: keys,
        };
        return match queue.submit(job) {
            Ok(()) => json(StatusCode::ACCEPTED, clash_response(record).to_json()),
            Err(_) => {
                let _ = svc
                    .clashes()
                    .set_status(tenant, &id, "failed", None, Some("the job queue is full"))
                    .await;
                error(StatusCode::SERVICE_UNAVAILABLE, "queue_full")
            }
        };
    }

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
/// Run one queued check and record its outcome. Called by the queue worker. A failure is
/// logged here and stored on the check, so the client sees it when it polls.
pub(crate) async fn process_clash_job<S: Services>(svc: &S, job: ClashJob) {
    let ClashJob {
        tenant,
        record,
        model_keys,
    } = job;
    let id = record.id.clone();
    if let Err(e) = svc
        .clashes()
        .set_status(&tenant, &id, "running", None, None)
        .await
    {
        eprintln!("clash {id}: cannot mark running: {e:?}");
        return;
    }
    if let Err(msg) = run_clash(svc, &tenant, &record, &model_keys).await {
        eprintln!("clash {id} failed: {msg}");
        let _ = svc
            .clashes()
            .set_status(
                &tenant,
                &id,
                "failed",
                None,
                Some("the check could not be completed"),
            )
            .await;
        crate::sync::announce("clash.failed", &record.project_id, &id);
    }
}

async fn run_clash<S: Services>(
    svc: &S,
    tenant: &str,
    record: &ClashRecord,
    model_keys: &[String],
) -> Result<ClashRecord, String> {
    let mut sides = Vec::with_capacity(2);
    for key in model_keys {
        let bytes = svc.blobs().get(key).await.map_err(|BlobError(m)| m)?;
        let owned_key = key.clone();
        // Parsing runs on a blocking thread, as for uploads.
        let loaded = tokio::task::spawn_blocking(move || {
            let text =
                std::str::from_utf8(&bytes).map_err(|_| format!("{owned_key} is not UTF-8"))?;
            clash::load(text).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("load task failed: {e}"))??;
        sides.push(loaded);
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
    let done = svc
        .clashes()
        .set_status(tenant, &record.id, "completed", Some(&result_key), None)
        .await
        .map_err(|e| format!("{e:?}"));
    if done.is_ok() {
        crate::sync::announce("clash.completed", &record.project_id, &record.id);
    }
    done
}

/// The stored result document of a completed check.
async fn clash_results<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    clash_id: &str,
) -> Response<Full<Bytes>> {
    let record = match svc.clashes().get(tenant, clash_id).await {
        Ok(Some(r)) if r.project_id == project_id => r,
        Ok(_) => return error(StatusCode::NOT_FOUND, "not_found"),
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
    let stored = match svc.blobs().get(&key).await {
        Ok(bytes) => bytes,
        Err(BlobError(m)) => {
            eprintln!("clash results {key}: {m}");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
        }
    };
    let text = match std::str::from_utf8(&stored) {
        Ok(t) => t,
        Err(_) => {
            eprintln!("clash results {key}: not UTF-8");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
        }
    };
    let mut pairs = match clash::parse_results(text) {
        Ok(p) => p,
        Err(m) => {
            eprintln!("clash results {key}: {m}");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
        }
    };
    let approvals = match svc.approvals().list(tenant, &record.project_id).await {
        Ok(a) => a,
        Err(e) => return repo_error(e),
    };
    for pair in &mut pairs {
        if let Some(found) = approvals
            .iter()
            .find(|a| a.a_element == pair.a_element && a.b_element == pair.b_element)
        {
            pair.approved = true;
            pair.approval_reason = found.reason.clone();
        }
    }
    json(StatusCode::OK, clash::render_results(&pairs))
}

/// Load a model of the project. A model of another project is `404`, as for another tenant.
async fn model_in_project<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
) -> Result<ModelRecord, Box<Response<Full<Bytes>>>> {
    match svc.models().get(tenant, model_id).await {
        Ok(Some(record)) if record.project_id == project_id => Ok(record),
        Ok(_) => Err(Box::new(error(StatusCode::NOT_FOUND, "not_found"))),
        Err(e) => Err(Box::new(repo_error(e))),
    }
}

/// The IFC text of a stored model. A failure is logged and reported as `500`.
async fn stored_ifc<S: Services>(
    svc: &S,
    record: &ModelRecord,
) -> Result<String, Box<Response<Full<Bytes>>>> {
    let bytes = svc
        .blobs()
        .get(&record.object_key)
        .await
        .map_err(|BlobError(m)| {
            eprintln!("analysis: cannot read {}: {m}", record.object_key);
            Box::new(error(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
        })?;
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        eprintln!("analysis: {} is not UTF-8", record.object_key);
        Box::new(error(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
    })
}

/// `POST .../models/{mid}/compliance`: run a rule set sent in the body over one model (ADR-0014).
async fn model_compliance<S, B>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
    body: B,
) -> Response<Full<Bytes>>
where
    S: Services,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    let rule_bytes = match read_body(body, analysis::MAX_RULE_SET_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let rule_set = match String::from_utf8(rule_bytes.to_vec()) {
        Ok(t) => t,
        Err(_) => {
            return error_with(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "the rule set must be UTF-8",
            )
        }
    };
    run_compliance(svc, tenant, project_id, model_id, rule_set).await
}

/// `POST .../models/{mid}/compliance/{rid}`: run a stored rule set over one model (ADR-0019).
async fn model_compliance_stored<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
    rule_id: &str,
) -> Response<Full<Bytes>> {
    let rule = match svc.rule_sets().get(tenant, rule_id).await {
        Ok(Some(r)) if r.project_id == project_id => r,
        Ok(_) => return error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => return repo_error(e),
    };
    match rule.body {
        Some(text) => run_compliance(svc, tenant, project_id, model_id, text).await,
        None => error(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

/// Run a rule set over one model of the project, on a blocking thread.
async fn run_compliance<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
    rule_set: String,
) -> Response<Full<Bytes>> {
    let record = match model_in_project(svc, tenant, project_id, model_id).await {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let ifc = match stored_ifc(svc, &record).await {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    match tokio::task::spawn_blocking(move || analysis::check_compliance(&ifc, &rule_set)).await {
        Ok(Ok(report)) => json(StatusCode::OK, analysis::compliance_json(&report)),
        Ok(Err(AnalysisError::InvalidRuleSet(m))) => {
            error_with(StatusCode::UNPROCESSABLE_ENTITY, "invalid_rule_set", &m)
        }
        Ok(Err(e)) => {
            eprintln!("compliance: model {model_id}: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
        Err(e) => {
            eprintln!("compliance: model {model_id}: task failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

/// Longest rule set id and version accepted for storage, in characters.
pub const MAX_RULE_SET_ID_CHARS: usize = 200;
pub const MAX_RULE_SET_VERSION_CHARS: usize = 50;

/// `POST .../rule-sets`: validate a rule set (the same checks as a compliance run) and store it as a
/// version. A version is never replaced: storing the same id and version again is `409`.
async fn store_rule_set<S, B>(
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
    let bytes = match read_body(body, analysis::MAX_RULE_SET_BYTES).await {
        Ok(b) => b,
        Err(resp) => return *resp,
    };
    let text = match String::from_utf8(bytes.to_vec()) {
        Ok(t) => t,
        Err(_) => {
            return error_with(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "the rule set must be UTF-8",
            )
        }
    };
    let info = match analysis::validate_rule_set(&text) {
        Ok(info) => info,
        Err(AnalysisError::InvalidRuleSet(m)) => {
            return error_with(StatusCode::UNPROCESSABLE_ENTITY, "invalid_rule_set", &m)
        }
        Err(e) => {
            eprintln!("rule set: {e}");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
        }
    };
    if info.rule_set_id.is_empty() || info.rule_set_id.chars().count() > MAX_RULE_SET_ID_CHARS {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_rule_set",
            "meta.id must be 1 to 200 characters",
        );
    }
    if info.version.is_empty() || info.version.chars().count() > MAX_RULE_SET_VERSION_CHARS {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_rule_set",
            "meta.version must be 1 to 50 characters",
        );
    }
    let new = NewRuleSet {
        id: svc.new_id(),
        project_id: project_id.to_string(),
        rule_set_id: info.rule_set_id,
        version: info.version,
        title: info.title,
        source: info.source,
        body: text,
        created_by: caller.user.clone(),
    };
    if !is_uuid(&new.id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "internal");
    }
    match svc.rule_sets().insert(&caller.tenant, &new).await {
        Ok(record) => json(
            StatusCode::CREATED,
            crate::payload::rule_set_to_json(&record),
        ),
        Err(e) => repo_error(e),
    }
}

/// `GET .../rule-sets`: the project's stored rule set versions, without bodies.
async fn list_rule_sets<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
) -> Response<Full<Bytes>> {
    match svc.rule_sets().list(tenant, project_id).await {
        Ok(items) => json(StatusCode::OK, crate::payload::rule_sets_to_json(&items)),
        Err(e) => repo_error(e),
    }
}

/// `GET .../models/{base}/diff/{compare}`: what changed between two models of one project
/// (ADR-0015).
async fn model_diff<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    base_id: &str,
    compare_id: &str,
) -> Response<Full<Bytes>> {
    let base = match model_in_project(svc, tenant, project_id, base_id).await {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let compare = match model_in_project(svc, tenant, project_id, compare_id).await {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    // Both files are immutable, so the diff of this exact pair of files cannot change. The key
    // is the pair of object keys, in order, under a prefix the glTF entries do not use.
    let cache = svc.gltf_cache();
    let cache_key = format!("diff:{}|{}", base.object_key, compare.object_key);
    if let Some(hit) = cache.get(&cache_key) {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(hit))
            .expect("static response parts are valid");
    }
    let base_ifc = match stored_ifc(svc, &base).await {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    let compare_ifc = match stored_ifc(svc, &compare).await {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    match tokio::task::spawn_blocking(move || analysis::diff_models(&base_ifc, &compare_ifc)).await
    {
        Ok(Ok(diff)) => {
            let body = Bytes::from(analysis::diff_json(&diff));
            cache.insert(&cache_key, body.clone());
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(body))
                .expect("static response parts are valid")
        }
        Ok(Err(e)) => {
            eprintln!("diff {base_id} {compare_id}: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
        Err(e) => {
            eprintln!("diff {base_id} {compare_id}: task failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

async fn model_elements<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    model_id: &str,
) -> Response<Full<Bytes>> {
    let record = match model_in_project(svc, tenant, project_id, model_id).await {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    // The index is built from the stored file, which is never rewritten, so a cached entry cannot
    // go stale. The prefix keeps it apart from the glTF entry for the same object.
    let cache = svc.gltf_cache();
    let cache_key = format!("elements:{}", record.object_key);
    if let Some(hit) = cache.get(&cache_key) {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(hit))
            .expect("static response parts are valid");
    }
    let ifc = match stored_ifc(svc, &record).await {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    match tokio::task::spawn_blocking(move || crate::gltf::element_index(&ifc)).await {
        Ok(Ok(entries)) => {
            let body = Bytes::from(crate::gltf::element_index_json(&entries));
            cache.insert(&cache_key, body.clone());
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(body))
                .expect("static response parts are valid")
        }
        Ok(Err(e)) => {
            eprintln!("elements: model {model_id}: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
        Err(e) => {
            eprintln!("elements: model {model_id}: task failed: {e}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

/// Longest reason for a clash approval, in characters.
pub const MAX_APPROVAL_REASON_CHARS: usize = 500;

async fn list_approvals<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
) -> Response<Full<Bytes>> {
    match svc.approvals().list(tenant, project_id).await {
        Ok(items) => json(StatusCode::OK, crate::payload::approvals_to_json(&items)),
        Err(e) => repo_error(e),
    }
}

/// `PUT .../clash-approvals/{a}/{b}`: accept a pair of elements as a known clash. `201` when
/// the approval is new, `200` when it replaces an earlier reason.
async fn put_approval<S, B>(
    svc: &S,
    caller: &Caller,
    project_id: &str,
    a: &str,
    b: &str,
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
    let input = match crate::payload::ApprovalInput::from_json(&bytes) {
        Ok(i) => i,
        Err(e) => return error_with(StatusCode::BAD_REQUEST, "invalid_body", &e.to_string()),
    };
    if let Some(reason) = &input.reason {
        if reason.chars().count() > MAX_APPROVAL_REASON_CHARS {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_reason",
                "reason is longer than 500 characters",
            );
        }
    }
    if a == b {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "same_element",
            "a clash needs two different elements",
        );
    }
    match svc
        .approvals()
        .upsert(
            &caller.tenant,
            project_id,
            a,
            b,
            input.reason.as_deref(),
            &caller.user,
        )
        .await
    {
        Ok((approval, created)) => {
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            json(status, crate::payload::approval_to_json(&approval))
        }
        Err(e) => repo_error(e),
    }
}

/// `DELETE .../clash-approvals/{a}/{b}`: withdraw an approval. `204`, or `404` if there was none.
async fn delete_approval<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    a: &str,
    b: &str,
) -> Response<Full<Bytes>> {
    match svc.approvals().delete(tenant, project_id, a, b).await {
        Ok(true) => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Full::new(Bytes::new()))
            .expect("static response parts are valid"),
        Ok(false) => error(StatusCode::NOT_FOUND, "not_found"),
        Err(e) => repo_error(e),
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

async fn export_issue<S: Services>(
    svc: &S,
    tenant: &str,
    project_id: &str,
    issue_id: &str,
) -> Response<Full<Bytes>> {
    match svc.issues().get(tenant, issue_id).await {
        Ok(Some(record)) if record.project_id == project_id => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/xml")
            .body(Full::new(Bytes::from(bcf::export(&record))))
            .expect("static response parts are valid"),
        Ok(_) => error(StatusCode::NOT_FOUND, "not_found"),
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
