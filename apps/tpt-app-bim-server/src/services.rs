// SPDX-License-Identifier: MIT OR Apache-2.0
//! Glue between the api ports and the persist adapters. It lives here, not in
//! the api or persist crates, so neither depends on the other (spec §6).

use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use tpt_app_bim_api::{
    clash_queue::{ClashJob, ClashQueue},
    store::{
        ApprovalRepo, BlobError, BlobStore, ClashApproval, ClashRecord, ClashRepo, IssuePatch,
        IssueRecord, IssueRepo, ModelRecord, ModelRepo, NewIssue, NewModel, NewRuleSet,
        ProjectRecord, ProjectRepo, RepoError, RuleSetRecord, RuleSetRepo, UnfinishedClash,
    },
    Services,
};
use tpt_app_bim_auth::Validator;
use tpt_app_bim_persist::{
    object_store::{ObjectStore, ObjectStoreConfig},
    postgres::{
        pool, ApprovalRow, ClashRow, Db, DbError, IssueRow, ModelRow, NewIssueRow, ProjectRow,
        RuleSetRow,
    },
    sigv4::Credentials,
};

use crate::blob_dir::DirBlobs;
use crate::config::{BlobSettings, ServiceConfig};
use crate::sweep::BlobDelete;

/// Checks that may wait in the queue before new ones are refused with 503.
const CLASH_QUEUE_CAPACITY: usize = 64;

pub struct AppServices {
    validator: Validator,
    blobs: AnyBlobs,
    pg: PgAdapter,
    clash_queue: ClashQueue,
    gltf_cache: tpt_app_bim_api::gltf::GltfCache,
    max_upload_bytes: usize,
}

/// The blob store the configuration chose.
pub enum AnyBlobs {
    S3(S3Blobs),
    Dir(DirBlobs),
}

pub struct S3Blobs {
    store: ObjectStore,
    bucket: String,
}

/// One Postgres adapter serves both the project and model ports.
pub struct PgAdapter {
    db: Db,
}

/// Build the blob store from its settings. Does not touch the network or disk beyond creating
/// the directory for a local store.
pub fn build_blobs(settings: &BlobSettings) -> Result<AnyBlobs, Box<dyn Error>> {
    Ok(match settings {
        BlobSettings::S3 {
            endpoint,
            region,
            access_key,
            secret_key,
            bucket,
        } => AnyBlobs::S3(S3Blobs {
            store: ObjectStore::new(ObjectStoreConfig {
                endpoint: endpoint.clone(),
                region: region.clone(),
                credentials: Credentials::new(access_key.clone(), secret_key.clone()),
            })?,
            bucket: bucket.clone(),
        }),
        BlobSettings::Dir(root) => AnyBlobs::Dir(DirBlobs::new(root.clone())?),
    })
}

/// Build the services from validated configuration. Pools and clients connect lazily.
/// The receiver goes to the clash worker, which the caller must spawn.
pub fn build(
    cfg: &ServiceConfig,
) -> Result<(AppServices, tokio::sync::mpsc::Receiver<ClashJob>), Box<dyn Error>> {
    let pg: tokio_postgres::Config = cfg.database_url.parse()?;
    let pool = pool(pg, cfg.pool_size)?;
    let blobs = build_blobs(&cfg.blobs)?;
    let (clash_queue, jobs) = ClashQueue::channel(CLASH_QUEUE_CAPACITY);
    let services = AppServices {
        validator: Validator::new(&cfg.jwt_secret).with_issuer(cfg.jwt_issuer.clone()),
        blobs,
        pg: PgAdapter { db: Db::new(pool) },
        clash_queue,
        gltf_cache: Default::default(),
        max_upload_bytes: cfg.max_upload_bytes,
    };
    Ok((services, jobs))
}

impl BlobDelete for AnyBlobs {
    async fn delete_blob(&self, key: &str) -> Result<bool, String> {
        match self {
            AnyBlobs::S3(s) => s.delete_blob(key).await,
            AnyBlobs::Dir(d) => d.delete_blob(key).await,
        }
    }
}

impl BlobDelete for S3Blobs {
    async fn delete_blob(&self, key: &str) -> Result<bool, String> {
        use tpt_app_bim_persist::object_store::StoreError;
        match self.store.delete(&self.bucket, key).await {
            Ok(()) => Ok(true),
            Err(StoreError::NotFound) => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }
}

impl AppServices {
    /// Refuse to run as a role that bypasses RLS. Called once at startup, so a misconfigured
    /// `TPT_DATABASE_URL` stops the deployment instead of silently removing tenant isolation.
    pub async fn verify_app_role(&self) -> Result<(), String> {
        match self.pg.db.connects_as_privileged_role().await {
            Ok(false) => Ok(()),
            Ok(true) => Err(
                "TPT_DATABASE_URL names a superuser or BYPASSRLS role; row-level security would not apply"
                    .to_string(),
            ),
            Err(e) => Err(format!("cannot check the database role: {e}")),
        }
    }
}

impl BlobStore for S3Blobs {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.store
            .get(&self.bucket, key)
            .await
            .map_err(|e| BlobError(e.to_string()))
    }

    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.store
            .put(&self.bucket, key, body)
            .await
            .map_err(|e| BlobError(e.to_string()))
    }

    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.store
            .delete(&self.bucket, key)
            .await
            .map_err(|e| BlobError(e.to_string()))
    }
}

impl ProjectRepo for PgAdapter {
    async fn insert(&self, tenant: &str, id: &str, name: &str) -> Result<ProjectRecord, RepoError> {
        self.db
            .create_project(tenant, id, name)
            .await
            .map(project_record)
            .map_err(to_repo_error)
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<ProjectRecord>, RepoError> {
        self.db
            .get_project(tenant, id)
            .await
            .map(|row| row.map(project_record))
            .map_err(to_repo_error)
    }

    async fn list(&self, tenant: &str) -> Result<Vec<ProjectRecord>, RepoError> {
        self.db
            .list_projects(tenant)
            .await
            .map(|rows| rows.into_iter().map(project_record).collect())
            .map_err(to_repo_error)
    }
}

impl IssueRepo for PgAdapter {
    async fn insert(&self, tenant: &str, i: &NewIssue) -> Result<IssueRecord, RepoError> {
        let row = NewIssueRow {
            id: &i.id,
            project_id: &i.project_id,
            title: &i.title,
            status: &i.status,
            created_by: &i.created_by,
            assigned_to: i.assigned_to.as_deref(),
            description: i.description.as_deref(),
            bcf_guid: i.bcf_guid.as_deref(),
            viewpoint: i.viewpoint.as_deref(),
        };
        self.db
            .create_issue(tenant, &row)
            .await
            .map(issue_record)
            .map_err(to_repo_error)
    }

    async fn insert_many(
        &self,
        tenant: &str,
        issues: &[NewIssue],
    ) -> Result<Vec<IssueRecord>, RepoError> {
        let rows: Vec<NewIssueRow> = issues
            .iter()
            .map(|i| NewIssueRow {
                id: &i.id,
                project_id: &i.project_id,
                title: &i.title,
                status: &i.status,
                created_by: &i.created_by,
                assigned_to: i.assigned_to.as_deref(),
                description: i.description.as_deref(),
                bcf_guid: i.bcf_guid.as_deref(),
                viewpoint: i.viewpoint.as_deref(),
            })
            .collect();
        self.db
            .create_issues(tenant, &rows)
            .await
            .map(|rs| rs.into_iter().map(issue_record).collect())
            .map_err(to_repo_error)
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<IssueRecord>, RepoError> {
        self.db
            .list_issues(tenant, project_id)
            .await
            .map(|rows| rows.into_iter().map(issue_record).collect())
            .map_err(to_repo_error)
    }

    async fn get(&self, tenant: &str, issue_id: &str) -> Result<Option<IssueRecord>, RepoError> {
        self.db
            .get_issue(tenant, issue_id)
            .await
            .map(|row| row.map(issue_record))
            .map_err(to_repo_error)
    }

    async fn update(
        &self,
        tenant: &str,
        issue_id: &str,
        patch: &IssuePatch,
    ) -> Result<IssueRecord, RepoError> {
        // Split the nested Option: the outer says whether to change assigned_to, the inner is the value.
        let (assign, assigned_to) = match &patch.assigned_to {
            None => (false, None),
            Some(v) => (true, v.as_deref()),
        };
        match self
            .db
            .update_issue(
                tenant,
                issue_id,
                patch.title.as_deref(),
                patch.status.as_deref(),
                assign,
                assigned_to,
            )
            .await
        {
            Ok(Some(row)) => Ok(issue_record(row)),
            Ok(None) => Err(RepoError::NotVisible),
            Err(e) => Err(to_repo_error(e)),
        }
    }
}

impl ModelRepo for PgAdapter {
    async fn mark_ready(&self, tenant: &str, model_id: &str) -> Result<(), RepoError> {
        match self.db.mark_model_ready(tenant, model_id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(RepoError::NotVisible),
            Err(e) => Err(to_repo_error(e)),
        }
    }

    async fn discard(&self, tenant: &str, model_id: &str) -> Result<(), RepoError> {
        self.db
            .discard_pending_model(tenant, model_id)
            .await
            .map(|_| ())
            .map_err(to_repo_error)
    }

    async fn insert(&self, tenant: &str, m: &NewModel) -> Result<ModelRecord, RepoError> {
        self.db
            .create_model(tenant, &m.id, &m.project_id, &m.name, &m.object_key)
            .await
            .map(model_record)
            .map_err(to_repo_error)
    }

    async fn get(&self, tenant: &str, model_id: &str) -> Result<Option<ModelRecord>, RepoError> {
        self.db
            .get_model(tenant, model_id)
            .await
            .map(|row| row.map(model_record))
            .map_err(to_repo_error)
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ModelRecord>, RepoError> {
        self.db
            .list_models(tenant, project_id)
            .await
            .map(|rows| rows.into_iter().map(model_record).collect())
            .map_err(to_repo_error)
    }
}

impl Services for AppServices {
    fn clash_queue(&self) -> Option<&ClashQueue> {
        Some(&self.clash_queue)
    }

    fn gltf_cache(&self) -> &tpt_app_bim_api::gltf::GltfCache {
        &self.gltf_cache
    }

    fn max_upload_bytes(&self) -> usize {
        self.max_upload_bytes
    }

    type Blobs = AnyBlobs;
    type Models = PgAdapter;
    type Projects = PgAdapter;
    type Issues = PgAdapter;
    type Clashes = PgAdapter;
    type Approvals = PgAdapter;
    type RuleSets = PgAdapter;

    fn clashes(&self) -> &PgAdapter {
        &self.pg
    }

    fn approvals(&self) -> &PgAdapter {
        &self.pg
    }

    fn rule_sets(&self) -> &PgAdapter {
        &self.pg
    }

    fn issues(&self) -> &PgAdapter {
        &self.pg
    }

    fn validator(&self) -> &Validator {
        &self.validator
    }
    fn blobs(&self) -> &AnyBlobs {
        &self.blobs
    }
    fn models(&self) -> &PgAdapter {
        &self.pg
    }
    fn projects(&self) -> &PgAdapter {
        &self.pg
    }
    fn new_id(&self) -> String {
        tpt_c_ids::IdFactory::uuid7().to_string()
    }
    fn now_unix(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

fn issue_record(r: IssueRow) -> IssueRecord {
    IssueRecord {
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
        viewpoint: r.viewpoint,
    }
}

fn project_record(r: ProjectRow) -> ProjectRecord {
    ProjectRecord {
        id: r.id,
        name: r.name,
        created_at: r.created_at,
    }
}

fn model_record(r: ModelRow) -> ModelRecord {
    ModelRecord {
        id: r.id,
        project_id: r.project_id,
        name: r.name,
        object_key: r.object_key,
        created_at: r.created_at,
    }
}

fn to_repo_error(e: DbError) -> RepoError {
    match e {
        DbError::Forbidden => RepoError::NotVisible,
        DbError::Conflict => RepoError::Conflict,
        other => RepoError::Backend(other.to_string()),
    }
}

impl ClashRepo for PgAdapter {
    async fn create(
        &self,
        tenant: &str,
        id: &str,
        project_id: &str,
        model_a: &str,
        model_b: &str,
        tolerance: f64,
    ) -> Result<ClashRecord, RepoError> {
        self.db
            .create_clash(tenant, id, project_id, model_a, model_b, tolerance)
            .await
            .map(clash_record)
            .map_err(to_repo_error)
    }

    async fn set_status(
        &self,
        tenant: &str,
        id: &str,
        status: &str,
        result_key: Option<&str>,
        error: Option<&str>,
    ) -> Result<ClashRecord, RepoError> {
        match self
            .db
            .set_clash_status(tenant, id, status, result_key, error)
            .await
        {
            Ok(Some(row)) => Ok(clash_record(row)),
            Ok(None) => Err(RepoError::NotVisible),
            Err(e) => Err(to_repo_error(e)),
        }
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<ClashRecord>, RepoError> {
        self.db
            .get_clash(tenant, id)
            .await
            .map(|row| row.map(clash_record))
            .map_err(to_repo_error)
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ClashRecord>, RepoError> {
        self.db
            .list_clashes(tenant, project_id)
            .await
            .map(|rows| rows.into_iter().map(clash_record).collect())
            .map_err(to_repo_error)
    }

    async fn unfinished(&self) -> Result<Vec<UnfinishedClash>, RepoError> {
        self.db
            .unfinished_clashes()
            .await
            .map(|rows| {
                rows.into_iter()
                    .map(|r| UnfinishedClash {
                        tenant: r.tenant_id,
                        id: r.clash_id,
                        project_id: r.project_id,
                    })
                    .collect()
            })
            .map_err(to_repo_error)
    }
}

impl ApprovalRepo for PgAdapter {
    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<ClashApproval>, RepoError> {
        self.db
            .list_approvals(tenant, project_id)
            .await
            .map(|rows| rows.into_iter().map(approval_record).collect())
            .map_err(to_repo_error)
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
        self.db
            .upsert_approval(
                tenant,
                project_id,
                a_element,
                b_element,
                reason,
                approved_by,
            )
            .await
            .map(|(row, inserted)| (approval_record(row), inserted))
            .map_err(to_repo_error)
    }

    async fn delete(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
    ) -> Result<bool, RepoError> {
        self.db
            .delete_approval(tenant, project_id, a_element, b_element)
            .await
            .map_err(to_repo_error)
    }
}

impl RuleSetRepo for PgAdapter {
    async fn insert(&self, tenant: &str, r: &NewRuleSet) -> Result<RuleSetRecord, RepoError> {
        let id = r.id.clone();
        self.db
            .insert_rule_set(
                tenant,
                &id,
                &r.project_id,
                &r.rule_set_id,
                &r.version,
                &r.title,
                &r.source,
                &r.body,
                &r.created_by,
            )
            .await
            .map(rule_set_record)
            .map_err(to_repo_error)
    }

    async fn list(&self, tenant: &str, project_id: &str) -> Result<Vec<RuleSetRecord>, RepoError> {
        self.db
            .list_rule_sets(tenant, project_id)
            .await
            .map(|rows| rows.into_iter().map(rule_set_record).collect())
            .map_err(to_repo_error)
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<RuleSetRecord>, RepoError> {
        self.db
            .get_rule_set(tenant, id)
            .await
            .map(|row| row.map(rule_set_record))
            .map_err(to_repo_error)
    }
}

fn rule_set_record(r: RuleSetRow) -> RuleSetRecord {
    RuleSetRecord {
        id: r.id,
        project_id: r.project_id,
        rule_set_id: r.rule_set_id,
        version: r.version,
        title: r.title,
        source: r.source,
        body: r.body,
        created_by: r.created_by,
        created_at: r.created_at,
    }
}

fn approval_record(r: ApprovalRow) -> ClashApproval {
    ClashApproval {
        project_id: r.project_id,
        a_element: r.a_element,
        b_element: r.b_element,
        reason: r.reason,
        approved_by: r.approved_by,
        created_at: r.created_at,
    }
}

fn clash_record(r: ClashRow) -> ClashRecord {
    ClashRecord {
        id: r.id,
        project_id: r.project_id,
        status: r.status,
        result_key: r.result_key,
        model_a: r.model_a,
        model_b: r.model_b,
        tolerance: r.tolerance,
        error: r.error,
        created_at: r.created_at,
        completed_at: r.completed_at,
    }
}

impl BlobStore for AnyBlobs {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        match self {
            AnyBlobs::S3(s) => BlobStore::get(s, key).await,
            AnyBlobs::Dir(d) => BlobStore::get(d, key).await,
        }
    }

    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        match self {
            AnyBlobs::S3(s) => BlobStore::put(s, key, body).await,
            AnyBlobs::Dir(d) => BlobStore::put(d, key, body).await,
        }
    }

    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        match self {
            AnyBlobs::S3(s) => BlobStore::delete(s, key).await,
            AnyBlobs::Dir(d) => BlobStore::delete(d, key).await,
        }
    }
}
