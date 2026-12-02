// SPDX-License-Identifier: MIT OR Apache-2.0
//! Glue between the api ports and the persist adapters. It lives here, not in
//! the api or persist crates, so neither depends on the other (spec §6).

use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use tpt_app_bim_api::{
    store::{
        BlobError, BlobStore, ClashRecord, ClashRepo, IssuePatch, IssueRecord, IssueRepo,
        ModelRecord, ModelRepo, NewIssue, NewModel, ProjectRecord, ProjectRepo, RepoError,
    },
    Services,
};
use tpt_app_bim_auth::Validator;
use tpt_app_bim_persist::{
    object_store::{ObjectStore, ObjectStoreConfig},
    postgres::{pool, ClashRow, Db, DbError, IssueRow, ModelRow, NewIssueRow, ProjectRow},
    sigv4::Credentials,
};

use crate::config::ServiceConfig;

pub struct AppServices {
    validator: Validator,
    blobs: S3Blobs,
    pg: PgAdapter,
}

pub struct S3Blobs {
    store: ObjectStore,
    bucket: String,
}

/// One Postgres adapter serves both the project and model ports.
pub struct PgAdapter {
    db: Db,
}

/// Build the services from validated configuration. Pools and clients connect lazily.
pub fn build(cfg: &ServiceConfig) -> Result<AppServices, Box<dyn Error>> {
    let pg: tokio_postgres::Config = cfg.database_url.parse()?;
    let pool = pool(pg, cfg.pool_size)?;
    let store = ObjectStore::new(ObjectStoreConfig {
        endpoint: cfg.s3_endpoint.clone(),
        region: cfg.s3_region.clone(),
        credentials: Credentials::new(cfg.s3_access_key.clone(), cfg.s3_secret_key.clone()),
    })?;
    Ok(AppServices {
        validator: match &cfg.jwt_issuer {
            Some(iss) => Validator::new(&cfg.jwt_secret).with_issuer(iss.clone()),
            None => Validator::new(&cfg.jwt_secret),
        },
        blobs: S3Blobs {
            store,
            bucket: cfg.s3_bucket.clone(),
        },
        pg: PgAdapter { db: Db::new(pool) },
    })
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
    type Blobs = S3Blobs;
    type Models = PgAdapter;
    type Projects = PgAdapter;
    type Issues = PgAdapter;
    type Clashes = PgAdapter;

    fn clashes(&self) -> &PgAdapter {
        &self.pg
    }

    fn issues(&self) -> &PgAdapter {
        &self.pg
    }

    fn validator(&self) -> &Validator {
        &self.validator
    }
    fn blobs(&self) -> &S3Blobs {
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
