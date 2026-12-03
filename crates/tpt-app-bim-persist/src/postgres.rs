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

/// An issue as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRow {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: String,
    pub assigned_to: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub description: Option<String>,
    pub bcf_guid: Option<String>,
    pub updated_at: String,
    pub viewpoint: Option<String>,
}

/// A pending model the sweeper may remove: its id and the object it points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingModel {
    pub id: String,
    pub object_key: String,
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

    /// Insert a model as `pending`. It stays invisible to clients until
    /// [`Db::mark_model_ready`]. Fails with `Forbidden` if the project is not visible to `tenant`.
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
                "INSERT INTO models (id, project_id, name, object_key, status) \
                 VALUES ($1::text::uuid, $2::text::uuid, $3, $4, 'pending') \
                 RETURNING id::text, project_id::text, name, object_key, created_at::text",
                &[&id, &project_id, &name, &object_key],
            )
            .await?;
        tx.commit().await?;
        Ok(model_from_row(&row))
    }

    /// Make a pending model visible. Returns `false` if there is no pending row for `tenant`.
    pub async fn mark_model_ready(&self, tenant: &str, id: &str) -> Result<bool, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let updated = tx
            .execute(
                "UPDATE models SET status = 'ready' WHERE id = $1::text::uuid AND status = 'pending'",
                &[&id],
            )
            .await?;
        tx.commit().await?;
        Ok(updated == 1)
    }

    /// Delete a pending model after its upload failed. Ready models are never removed here.
    pub async fn discard_pending_model(&self, tenant: &str, id: &str) -> Result<bool, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let deleted = tx
            .execute(
                "DELETE FROM models WHERE id = $1::text::uuid AND status = 'pending'",
                &[&id],
            )
            .await?;
        tx.commit().await?;
        Ok(deleted == 1)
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
                 FROM models WHERE project_id = $1::text::uuid AND status = 'ready' \
                 ORDER BY created_at, id",
                &[&project_id],
            )
            .await?;
        tx.commit().await?;
        Ok(rows.iter().map(model_from_row).collect())
    }

    /// Fetch one ready model. `None` if it does not exist, is still pending, or is not visible to `tenant`.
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
                 FROM models WHERE id = $1::text::uuid AND status = 'ready'",
                &[&model_id],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(model_from_row))
    }

    /// Pending models older than `older_than_secs`, across all tenants. For the sweeper only.
    /// It runs without a tenant, so the role must have BYPASSRLS (see ADR-0008).
    pub async fn stale_pending_models(
        &self,
        older_than_secs: i64,
    ) -> Result<Vec<PendingModel>, DbError> {
        let client = self.checkout().await?;
        let rows = client
            .query(
                "SELECT id::text, object_key FROM models \
                 WHERE status = 'pending' AND created_at < NOW() - make_interval(secs => $1) \
                 ORDER BY created_at LIMIT 500",
                &[&(older_than_secs as f64)],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| PendingModel {
                id: r.get(0),
                object_key: r.get(1),
            })
            .collect())
    }

    /// Delete one stale pending row. Only pending rows qualify, so a ready model cannot be removed here.
    pub async fn delete_stale_pending(&self, id: &str) -> Result<bool, DbError> {
        let client = self.checkout().await?;
        let deleted = client
            .execute(
                "DELETE FROM models WHERE id = $1::text::uuid AND status = 'pending'",
                &[&id],
            )
            .await?;
        Ok(deleted == 1)
    }

    /// Insert an issue with status `open`. Fails with `Forbidden` if the project is not visible to
    /// `tenant`, and with `Conflict` if `bcf_guid` is already used in the project.
    pub async fn create_issue(
        &self,
        tenant: &str,
        new: &NewIssueRow<'_>,
    ) -> Result<IssueRow, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_one(
                &format!(
                    "INSERT INTO issues (id, project_id, title, status, assigned_to, created_by, description, bcf_guid, viewpoint) \
                     VALUES ($1::text::uuid, $2::text::uuid, $3, $8, $4::text::uuid, $5::text::uuid, $6, $7, $9) \
                     RETURNING {ISSUE_COLUMNS}"
                ),
                &[
                    &new.id,
                    &new.project_id,
                    &new.title,
                    &new.assigned_to,
                    &new.created_by,
                    &new.description,
                    &new.bcf_guid,
                    &new.status,
                    &new.viewpoint,
                ],
            )
            .await?;
        tx.commit().await?;
        Ok(issue_from_row(&row))
    }

    /// Insert several issues in one transaction. If any row fails, including on `Conflict` for a
    /// duplicate `bcf_guid`, none are stored.
    pub async fn create_issues(
        &self,
        tenant: &str,
        rows: &[NewIssueRow<'_>],
    ) -> Result<Vec<IssueRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let sql = format!(
            "INSERT INTO issues (id, project_id, title, status, assigned_to, created_by, description, bcf_guid, viewpoint) \
             VALUES ($1::text::uuid, $2::text::uuid, $3, $8, $4::text::uuid, $5::text::uuid, $6, $7, $9) \
             RETURNING {ISSUE_COLUMNS}"
        );
        let mut out = Vec::with_capacity(rows.len());
        for new in rows {
            let row = tx
                .query_one(
                    &sql,
                    &[
                        &new.id,
                        &new.project_id,
                        &new.title,
                        &new.assigned_to,
                        &new.created_by,
                        &new.description,
                        &new.bcf_guid,
                        &new.status,
                        &new.viewpoint,
                    ],
                )
                .await?;
            out.push(issue_from_row(&row));
        }
        tx.commit().await?;
        Ok(out)
    }

    pub async fn list_issues(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> Result<Vec<IssueRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let rows = tx
            .query(
                &format!(
                    "SELECT {ISSUE_COLUMNS} FROM issues WHERE project_id = $1::text::uuid ORDER BY created_at, id"
                ),
                &[&project_id],
            )
            .await?;
        tx.commit().await?;
        Ok(rows.iter().map(issue_from_row).collect())
    }

    /// Fetch one issue. `None` if it does not exist or is not visible to `tenant`.
    pub async fn get_issue(&self, tenant: &str, id: &str) -> Result<Option<IssueRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                &format!("SELECT {ISSUE_COLUMNS} FROM issues WHERE id = $1::text::uuid"),
                &[&id],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(issue_from_row))
    }

    /// Apply a partial update. `None` for `title` or `status` leaves it unchanged. `assign` says
    /// whether `assigned_to` is being changed, and a `None` value then unassigns. `Ok(None)` if the
    /// issue does not exist or is not visible to `tenant`.
    pub async fn update_issue(
        &self,
        tenant: &str,
        id: &str,
        title: Option<&str>,
        status: Option<&str>,
        assign: bool,
        assigned_to: Option<&str>,
    ) -> Result<Option<IssueRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                &format!(
                    "UPDATE issues SET \
                         title = COALESCE($2, title), \
                         status = COALESCE($3, status), \
                         assigned_to = CASE WHEN $4 THEN $5::text::uuid ELSE assigned_to END, \
                         updated_at = NOW() \
                     WHERE id = $1::text::uuid \
                     RETURNING {ISSUE_COLUMNS}"
                ),
                &[&id, &title, &status, &assign, &assigned_to],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(issue_from_row))
    }

    /// Start a clash check. It is stored `pending` until [`Db::set_clash_status`] finishes it.
    pub async fn create_clash(
        &self,
        tenant: &str,
        id: &str,
        project_id: &str,
        model_a: &str,
        model_b: &str,
        tolerance: f64,
    ) -> Result<ClashRow, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_one(
                &format!(
                    "INSERT INTO clash_checks (id, project_id, status, model_a, model_b, tolerance) \
                     VALUES ($1::text::uuid, $2::text::uuid, 'pending', $3::text::uuid, $4::text::uuid, $5) \
                     RETURNING {CLASH_COLUMNS}"
                ),
                &[&id, &project_id, &model_a, &model_b, &tolerance],
            )
            .await?;
        tx.commit().await?;
        Ok(clash_from_row(&row))
    }

    /// Record the outcome of a check. `status` is `running`, `completed` or `failed`.
    /// `Ok(None)` if the check does not exist or is not visible to `tenant`.
    pub async fn set_clash_status(
        &self,
        tenant: &str,
        id: &str,
        status: &str,
        result_key: Option<&str>,
        error: Option<&str>,
    ) -> Result<Option<ClashRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                &format!(
                    "UPDATE clash_checks SET \
                         status = $2, \
                         result_key = COALESCE($3, result_key), \
                         error = $4, \
                         completed_at = CASE WHEN $2 IN ('completed', 'failed') THEN NOW() ELSE completed_at END \
                     WHERE id = $1::text::uuid \
                     RETURNING {CLASH_COLUMNS}"
                ),
                &[&id, &status, &result_key, &error],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(clash_from_row))
    }

    pub async fn get_clash(&self, tenant: &str, id: &str) -> Result<Option<ClashRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                &format!("SELECT {CLASH_COLUMNS} FROM clash_checks WHERE id = $1::text::uuid"),
                &[&id],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(clash_from_row))
    }

    pub async fn list_clashes(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> Result<Vec<ClashRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let rows = tx
            .query(
                &format!(
                    "SELECT {CLASH_COLUMNS} FROM clash_checks WHERE project_id = $1::text::uuid \
                     ORDER BY created_at, id"
                ),
                &[&project_id],
            )
            .await?;
        tx.commit().await?;
        Ok(rows.iter().map(clash_from_row).collect())
    }

    /// Approvals of a project, oldest first.
    pub async fn list_approvals(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> Result<Vec<ApprovalRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let rows = tx
            .query(
                &format!(
                    "SELECT {APPROVAL_COLUMNS} FROM clash_approvals \
                     WHERE project_id = $1::text::uuid ORDER BY created_at, a_element, b_element"
                ),
                &[&project_id],
            )
            .await?;
        tx.commit().await?;
        Ok(rows.iter().map(approval_from_row).collect())
    }

    /// Record an approval, or replace its reason. Returns the row and whether it is new.
    pub async fn upsert_approval(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
        reason: Option<&str>,
        approved_by: &str,
    ) -> Result<(ApprovalRow, bool), DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_one(
                &format!(
                    "INSERT INTO clash_approvals (project_id, a_element, b_element, reason, approved_by) \
                     VALUES ($1::text::uuid, $2::text::uuid, $3::text::uuid, $4, $5::text::uuid) \
                     ON CONFLICT (project_id, a_element, b_element) \
                     DO UPDATE SET reason = EXCLUDED.reason, approved_by = EXCLUDED.approved_by \
                     RETURNING {APPROVAL_COLUMNS}, (xmax = 0) AS inserted"
                ),
                &[&project_id, &a_element, &b_element, &reason, &approved_by],
            )
            .await?;
        let inserted: bool = row.get(6);
        tx.commit().await?;
        Ok((approval_from_row(&row), inserted))
    }

    /// Remove an approval. False if there was none, or the project is not visible.
    pub async fn delete_approval(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
    ) -> Result<bool, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let removed = tx
            .execute(
                "DELETE FROM clash_approvals WHERE project_id = $1::text::uuid \
                 AND a_element = $2::text::uuid AND b_element = $3::text::uuid",
                &[&project_id, &a_element, &b_element],
            )
            .await?;
        tx.commit().await?;
        Ok(removed > 0)
    }

    /// Store a rule set version. `Conflict` if this id and version are already stored: versions
    /// are never replaced.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_rule_set(
        &self,
        tenant: &str,
        id: &str,
        project_id: &str,
        rule_set_id: &str,
        version: &str,
        title: &str,
        source: &str,
        body: &str,
        created_by: &str,
    ) -> Result<RuleSetRow, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_one(
                &format!(
                    "INSERT INTO rule_sets (id, project_id, rule_set_id, version, title, source, body, created_by)                      VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5, $6, $7, $8::text::uuid)                      RETURNING {RULE_SET_COLUMNS}"
                ),
                &[&id, &project_id, &rule_set_id, &version, &title, &source, &body, &created_by],
            )
            .await?;
        tx.commit().await?;
        Ok(rule_set_from_row(&row, true))
    }

    /// The project's rule sets, newest first. The bodies are not loaded.
    pub async fn list_rule_sets(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> Result<Vec<RuleSetRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let rows = tx
            .query(
                &format!(
                    "SELECT {RULE_SET_COLUMNS_NO_BODY} FROM rule_sets WHERE project_id = $1::text::uuid                      ORDER BY created_at DESC, id"
                ),
                &[&project_id],
            )
            .await?;
        tx.commit().await?;
        Ok(rows.iter().map(|r| rule_set_from_row(r, false)).collect())
    }

    /// One rule set, with its body. `None` if it is not visible to `tenant`.
    pub async fn get_rule_set(
        &self,
        tenant: &str,
        id: &str,
    ) -> Result<Option<RuleSetRow>, DbError> {
        let mut client = self.checkout().await?;
        let tx = client.transaction().await?;
        set_tenant(&tx, tenant).await?;
        let row = tx
            .query_opt(
                &format!("SELECT {RULE_SET_COLUMNS} FROM rule_sets WHERE id = $1::text::uuid"),
                &[&id],
            )
            .await?;
        tx.commit().await?;
        Ok(row.as_ref().map(|r| rule_set_from_row(r, true)))
    }

    /// Unfinished checks of every tenant, through the owner-only recovery function (ADR-0013,
    /// migration 0009). No tenant is set: the function returns only ids, tenants and projects.
    pub async fn unfinished_clashes(&self) -> Result<Vec<UnfinishedClashRow>, DbError> {
        let client = self.checkout().await?;
        let rows = client
            .query(
                "SELECT clash_id::text, tenant_uuid::text, project_uuid::text \
                 FROM recover_unfinished_clash_checks()",
                &[],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| UnfinishedClashRow {
                clash_id: r.get(0),
                tenant_id: r.get(1),
                project_id: r.get(2),
            })
            .collect())
    }

    /// True if the role the pool connects as is a superuser or has BYPASSRLS. Either one skips
    /// row-level security, so the server must refuse to start with it (ADR-0005, ADR-0008).
    pub async fn connects_as_privileged_role(&self) -> Result<bool, DbError> {
        let client = self.checkout().await?;
        let row = client
            .query_one(
                "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
                &[],
            )
            .await?;
        Ok(row.get(0))
    }

    async fn checkout(&self) -> Result<deadpool_postgres::Object, DbError> {
        self.pool
            .get()
            .await
            .map_err(|e| DbError::Pool(e.to_string()))
    }
}

fn issue_from_row(r: &tokio_postgres::Row) -> IssueRow {
    IssueRow {
        id: r.get(0),
        project_id: r.get(1),
        title: r.get(2),
        status: r.get(3),
        assigned_to: r.get(4),
        created_by: r.get(5),
        created_at: r.get(6),
        updated_at: r.get(7),
        description: r.get(8),
        bcf_guid: r.get(9),
        viewpoint: r.get(10),
    }
}

/// Column list shared by every issue query. Keep it in step with `issue_from_row`.
const ISSUE_COLUMNS: &str = "id::text, project_id::text, title, status, assigned_to::text, \
    created_by::text, created_at::text, updated_at::text, description, bcf_guid, viewpoint";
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

/// A stored rule set version. `body` is `None` in listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSetRow {
    pub id: String,
    pub project_id: String,
    pub rule_set_id: String,
    pub version: String,
    pub title: String,
    pub source: String,
    pub body: Option<String>,
    pub created_by: String,
    pub created_at: String,
}

const RULE_SET_COLUMNS: &str = "id::text, project_id::text, rule_set_id, version, title, source, body,      created_by::text, created_at::text";
const RULE_SET_COLUMNS_NO_BODY: &str = "id::text, project_id::text, rule_set_id, version, title, source,      NULL::text, created_by::text, created_at::text";

fn rule_set_from_row(r: &tokio_postgres::Row, with_body: bool) -> RuleSetRow {
    RuleSetRow {
        id: r.get(0),
        project_id: r.get(1),
        rule_set_id: r.get(2),
        version: r.get(3),
        title: r.get(4),
        source: r.get(5),
        body: if with_body { Some(r.get(6)) } else { None },
        created_by: r.get(7),
        created_at: r.get(8),
    }
}

/// A clash approval as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRow {
    pub project_id: String,
    pub a_element: String,
    pub b_element: String,
    pub reason: Option<String>,
    pub approved_by: String,
    pub created_at: String,
}

const APPROVAL_COLUMNS: &str = "project_id::text, a_element::text, b_element::text, reason, \
     approved_by::text, created_at::text";

fn approval_from_row(r: &tokio_postgres::Row) -> ApprovalRow {
    ApprovalRow {
        project_id: r.get(0),
        a_element: r.get(1),
        b_element: r.get(2),
        reason: r.get(3),
        approved_by: r.get(4),
        created_at: r.get(5),
    }
}

/// An unfinished clash check, as the recovery function returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedClashRow {
    pub clash_id: String,
    pub tenant_id: String,
    pub project_id: String,
}

/// A clash check as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct ClashRow {
    pub id: String,
    pub project_id: String,
    pub status: String,
    pub result_key: Option<String>,
    pub model_a: String,
    pub model_b: String,
    pub tolerance: f64,
    pub error: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
}

const CLASH_COLUMNS: &str = "id::text, project_id::text, status, result_key, model_a::text, \
    model_b::text, tolerance, error, created_at::text, completed_at::text";

fn clash_from_row(r: &tokio_postgres::Row) -> ClashRow {
    ClashRow {
        id: r.get(0),
        project_id: r.get(1),
        status: r.get(2),
        result_key: r.get(3),
        model_a: r.get(4),
        model_b: r.get(5),
        tolerance: r.get(6),
        error: r.get(7),
        created_at: r.get(8),
        completed_at: r.get(9),
    }
}

/// Input for [`Db::create_issue`].
#[derive(Debug, Clone, Copy)]
pub struct NewIssueRow<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
    pub title: &'a str,
    pub status: &'a str,
    pub created_by: &'a str,
    pub assigned_to: Option<&'a str>,
    pub description: Option<&'a str>,
    pub bcf_guid: Option<&'a str>,
    pub viewpoint: Option<&'a str>,
}
