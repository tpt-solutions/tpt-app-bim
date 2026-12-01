// SPDX-License-Identifier: MIT OR Apache-2.0
//! Postgres adapter: projects and models, scoped by tenant.
//!
//! Every operation runs in a transaction that first sets `app.tenant_id`, so
//! the row-level security policies from migration 0005 apply. Ids and
//! timestamps cross the boundary as text (`$1::text::uuid`, `created_at::text`),
//! which avoids the `uuid` and time crates.
//!
//! No TLS: the connection stays on the private network (ADR-0002, ADR-0005).

use std::fmt;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use tokio_postgres::{error::SqlState, Config, NoTls};

/// A project as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

/// A model as stored. The file itself lives in object storage (`object_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub object_key: String,
    pub created_at: String,
}

/// Errors from the Postgres adapter.
#[derive(Debug)]
pub enum DbError {
    /// The row is not visible to this tenant, or the write violates RLS (SQLSTATE 42501).
    Forbidden,
    /// Duplicate id (SQLSTATE 23505).
    Conflict,
    /// Pool checkout failed.
    Pool(String),
    /// Any other database error.
    Query(tokio_postgres::Error),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Forbidden => write!(f, "not permitted for this tenant"),
            DbError::Conflict => write!(f, "id already exists"),
            DbError::Pool(e) => write!(f, "database pool error: {e}"),
            DbError::Query(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<tokio_postgres::Error> for DbError {
    fn from(e: tokio_postgres::Error) -> Self {
        match e.code() {
            Some(c) if *c == SqlState::INSUFFICIENT_PRIVILEGE => DbError::Forbidden,
            Some(c) if *c == SqlState::UNIQUE_VIOLATION => DbError::Conflict,
            _ => DbError::Query(e),
        }
    }
}

/// Build a connection pool. The config must name a non-superuser role; superusers bypass RLS.
pub fn pool(config: Config, max_size: usize) -> Result<Pool, DbError> {
    let manager = Manager::from_config(
        config,
        NoTls,
        ManagerConfig {
            recycling_method: RecyclingMethod::Fast,
        },
    );
    Pool::builder(manager)
        .max_size(max_size)
        .build()
        .map_err(|e| DbError::Pool(e.to_string()))
}

/// Tenant-scoped data access.
#[derive(Clone)]
pub struct Db {
    pool: Pool,
}

impl Db {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn create_project(
        &self,
        tenant: &str,
        id: &str,
        name: &str,
    ) -> Result<ProjectRow, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_one(
                "INSERT INTO projects (id, name, tenant_id) VALUES ($1::text::uuid, $2, $3::text::uuid) \
                 RETURNING id::text, name, created_at::text",
                &[&id, &name, &tenant],
            )
            .await?;
        tx.commit().await?;
        Ok(project_from_row(&row))
    }

    /// Fetch one project. `None` if it does not exist or is not visible to `tenant`.
    pub async fn get_project(&self, tenant: &str, id: &str) -> Result<Option<ProjectRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                "SELECT id::text, name, created_at::text FROM projects WHERE id = $1::text::uuid",
                &[&id],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(project_from_row))
    }

    pub async fn list_projects(&self, tenant: &str) -> Result<Vec<ProjectRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let rows = tx
            .query(
                "SELECT id::text, name, created_at::text FROM projects ORDER BY created_at, id",
                &[],
            )
            .await?;
        tx.commit().await?;
        Ok(rows
            .iter()
            .map(|r| ProjectRow {
                id: r.get(0),
                name: r.get(1),
                created_at: r.get(2),
            })
            .collect())
    }

    /// Insert a model. Fails with `Forbidden` if the project is not visible to `tenant`.
    pub async fn create_model(
        &self,
        tenant: &str,
        id: &str,
        project_id: &str,
        name: &str,
        object_key: &str,
    ) -> Result<ModelRow, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_one(
                "INSERT INTO models (id, project_id, name, object_key) \
                 VALUES ($1::text::uuid, $2::text::uuid, $3, $4) \
                 RETURNING id::text, project_id::text, name, object_key, created_at::text",
                &[&id, &project_id, &name, &object_key],
            )
            .await?;
        tx.commit().await?;
        Ok(model_from_row(&row))
    }

    pub async fn list_models(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> Result<Vec<ModelRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let rows = tx
            .query(
                "SELECT id::text, project_id::text, name, object_key, created_at::text \
                 FROM models WHERE project_id = $1::text::uuid ORDER BY created_at, id",
                &[&project_id],
            )
            .await?;
        tx.commit().await?;
        Ok(rows.iter().map(model_from_row).collect())
    }

    /// Fetch one model. `None` if it does not exist or is not visible to `tenant`.
    pub async fn get_model(
        &self,
        tenant: &str,
        model_id: &str,
    ) -> Result<Option<ModelRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                "SELECT id::text, project_id::text, name, object_key, created_at::text \
                 FROM models WHERE id = $1::text::uuid",
                &[&model_id],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(model_from_row))
    }

    async fn checkout(&self) -> Result<deadpool_postgres::Object, DbError> {
        self.pool
            .get()
            .await
            .map_err(|e| DbError::Pool(e.to_string()))
    }
}

fn project_from_row(r: &tokio_postgres::Row) -> ProjectRow {
    ProjectRow {
        id: r.get(0),
        name: r.get(1),
        created_at: r.get(2),
    }
}

fn model_from_row(r: &tokio_postgres::Row) -> ModelRow {
    ModelRow {
        id: r.get(0),
        project_id: r.get(1),
        name: r.get(2),
        object_key: r.get(3),
        created_at: r.get(4),
    }
}

async fn set_tenant(tx: &tokio_postgres::Transaction<'_>, tenant: &str) -> Result<(), DbError> {
    // `true` makes the setting local to this transaction.
    tx.execute("SELECT set_config('app.tenant_id', $1, true)", &[&tenant])
        .await?;
    Ok(())
}
