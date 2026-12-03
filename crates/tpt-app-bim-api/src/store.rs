// SPDX-License-Identifier: MIT OR Apache-2.0
//! Ports the HTTP layer depends on. Adapters live outside this crate
//! (persist for Postgres and S3); the server binary connects them. Keeping
//! these as traits lets the handlers be tested without a database or a bucket.
//!
//! Methods return `impl Future + Send` so handlers stay `Send` under hyper.

use std::future::Future;

use bytes::Bytes;

/// A project as the API sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRecord {
    pub id: String,
    pub name: String,
    pub created_at: String,
}

/// A model as the API sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRecord {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub object_key: String,
    pub created_at: String,
}

/// Data for a new model row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewModel {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub object_key: String,
}

/// Repository failures, already mapped away from any database driver types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoError {
    /// The project or model is not visible to this tenant.
    NotVisible,
    /// The id already exists.
    Conflict,
    /// Anything else. The message is for logs, not for clients.
    Backend(String),
}

/// Object storage failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobError(pub String);

/// Object storage port.
pub trait BlobStore: Send + Sync {
    fn put(&self, key: &str, body: Bytes) -> impl Future<Output = Result<(), BlobError>> + Send;
    fn get(&self, key: &str) -> impl Future<Output = Result<Bytes, BlobError>> + Send;
    fn delete(&self, key: &str) -> impl Future<Output = Result<(), BlobError>> + Send;
}

/// Project repository port. Every call is scoped to one tenant.
pub trait ProjectRepo: Send + Sync {
    fn insert(
        &self,
        tenant: &str,
        id: &str,
        name: &str,
    ) -> impl Future<Output = Result<ProjectRecord, RepoError>> + Send;
    fn get(
        &self,
        tenant: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<ProjectRecord>, RepoError>> + Send;
    fn list(
        &self,
        tenant: &str,
    ) -> impl Future<Output = Result<Vec<ProjectRecord>, RepoError>> + Send;
}

/// Model repository port. Every call is scoped to one tenant.
///
/// A model is inserted `pending`, is hidden from `get` and `list` while pending,
/// and becomes visible once [`ModelRepo::mark_ready`] succeeds.
pub trait ModelRepo: Send + Sync {
    /// Insert as pending. Fails with `NotVisible` if the project is not the tenant's.
    fn insert(
        &self,
        tenant: &str,
        model: &NewModel,
    ) -> impl Future<Output = Result<ModelRecord, RepoError>> + Send;
    /// Make a pending model visible. Fails with `NotVisible` if there is no pending row for the tenant.
    fn mark_ready(
        &self,
        tenant: &str,
        model_id: &str,
    ) -> impl Future<Output = Result<(), RepoError>> + Send;
    /// Delete a pending model after a failed upload. Ready models are not touched.
    fn discard(
        &self,
        tenant: &str,
        model_id: &str,
    ) -> impl Future<Output = Result<(), RepoError>> + Send;
    fn get(
        &self,
        tenant: &str,
        model_id: &str,
    ) -> impl Future<Output = Result<Option<ModelRecord>, RepoError>> + Send;
    fn list(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> impl Future<Output = Result<Vec<ModelRecord>, RepoError>> + Send;
}

/// An issue as the API sees it (BCF-style coordination item, spec §8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRecord {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: String,
    pub assigned_to: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub description: Option<String>,
    /// The topic guid from an imported BCF markup, if any.
    pub bcf_guid: Option<String>,
    /// The viewpoint the issue was raised from, as stored JSON text (ADR-0017), if any.
    pub viewpoint: Option<String>,
}

/// Data for a new issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIssue {
    pub id: String,
    pub project_id: String,
    pub title: String,
    /// One of open, in_progress, resolved, closed.
    pub status: String,
    pub created_by: String,
    pub assigned_to: Option<String>,
    pub description: Option<String>,
    pub bcf_guid: Option<String>,
    /// Stored JSON text, validated by the caller.
    pub viewpoint: Option<String>,
}

/// A partial update. `None` leaves a field unchanged. For `assigned_to`, `Some(None)` unassigns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssuePatch {
    pub title: Option<String>,
    pub status: Option<String>,
    pub assigned_to: Option<Option<String>>,
}

/// Issue repository port. Every call is scoped to one tenant.
pub trait IssueRepo: Send + Sync {
    /// Fails with `NotVisible` if the project is not the tenant's.
    fn insert(
        &self,
        tenant: &str,
        issue: &NewIssue,
    ) -> impl Future<Output = Result<IssueRecord, RepoError>> + Send;
    /// Insert several issues in one transaction. Either all are stored or none are. A `bcf_guid`
    /// clash with an existing issue, or within the batch, fails the whole batch with `Conflict`.
    fn insert_many(
        &self,
        tenant: &str,
        issues: &[NewIssue],
    ) -> impl Future<Output = Result<Vec<IssueRecord>, RepoError>> + Send;
    fn list(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> impl Future<Output = Result<Vec<IssueRecord>, RepoError>> + Send;
    /// `Ok(None)` if the issue does not exist or is not the tenant's.
    fn get(
        &self,
        tenant: &str,
        issue_id: &str,
    ) -> impl Future<Output = Result<Option<IssueRecord>, RepoError>> + Send;
    /// Fails with `NotVisible` if the issue does not exist or is not the tenant's.
    fn update(
        &self,
        tenant: &str,
        issue_id: &str,
        patch: &IssuePatch,
    ) -> impl Future<Output = Result<IssueRecord, RepoError>> + Send;
}

/// A clash check as the API sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClashRecord {
    pub id: String,
    pub project_id: String,
    /// One of pending, running, completed, failed.
    pub status: String,
    pub result_key: Option<String>,
    pub model_a: String,
    pub model_b: String,
    pub tolerance: f64,
    pub error: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
}

/// A stored rule set version (ADR-0019). `body` is only loaded when a check needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSetRecord {
    pub id: String,
    pub project_id: String,
    /// The rule set's own id, as written in its `meta`. It is not unique: versions share it.
    pub rule_set_id: String,
    pub version: String,
    pub title: String,
    pub source: String,
    pub body: Option<String>,
    pub created_by: String,
    pub created_at: String,
}

/// A rule set version to store. The caller has validated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRuleSet {
    pub id: String,
    pub project_id: String,
    pub rule_set_id: String,
    pub version: String,
    pub title: String,
    pub source: String,
    pub body: String,
    pub created_by: String,
}

/// Rule set library port. Every call is scoped to one tenant.
pub trait RuleSetRepo: Send + Sync {
    /// Stores a version. Fails with `NotVisible` if the project is not the tenant's, and with
    /// `Conflict` if this rule set id and version are already stored. Versions are never replaced.
    fn insert(
        &self,
        tenant: &str,
        rule_set: &NewRuleSet,
    ) -> impl Future<Output = Result<RuleSetRecord, RepoError>> + Send;
    /// The project's versions, newest first, without bodies.
    fn list(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> impl Future<Output = Result<Vec<RuleSetRecord>, RepoError>> + Send;
    /// One version with its body. `None` if it is not visible to the tenant.
    fn get(
        &self,
        tenant: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<RuleSetRecord>, RepoError>> + Send;
}

/// A clash a reviewer has accepted. It is keyed by the pair of element ids, not by a check, so
/// it applies to every check of the project that finds the pair (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClashApproval {
    pub project_id: String,
    pub a_element: String,
    pub b_element: String,
    pub reason: Option<String>,
    /// The token subject that approved it.
    pub approved_by: String,
    pub created_at: String,
}

/// Clash approval repository port. Every call is scoped to one tenant.
pub trait ApprovalRepo: Send + Sync {
    fn list(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> impl Future<Output = Result<Vec<ClashApproval>, RepoError>> + Send;
    /// Records an approval, or replaces the reason of an existing one. The flag is true when a
    /// new approval was recorded. Fails with `NotVisible` if the project is not the tenant's.
    fn upsert(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
        reason: Option<&str>,
        approved_by: &str,
    ) -> impl Future<Output = Result<(ClashApproval, bool), RepoError>> + Send;
    /// Removes an approval. False if there was none.
    fn delete(
        &self,
        tenant: &str,
        project_id: &str,
        a_element: &str,
        b_element: &str,
    ) -> impl Future<Output = Result<bool, RepoError>> + Send;
}

/// An unfinished clash check, found across tenants at startup (ADR-0013). Only these ids
/// leave the store. The check itself is read later, through the tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedClash {
    pub tenant: String,
    pub id: String,
    pub project_id: String,
}

/// Clash check repository port. Every call is scoped to one tenant, except `unfinished`.
pub trait ClashRepo: Send + Sync {
    /// Checks still `pending` or `running`, for every tenant. Used once at startup to requeue
    /// them. Not for request handling.
    fn unfinished(&self) -> impl Future<Output = Result<Vec<UnfinishedClash>, RepoError>> + Send;
    /// Fails with `NotVisible` if the project is not the tenant's.
    fn create(
        &self,
        tenant: &str,
        id: &str,
        project_id: &str,
        model_a: &str,
        model_b: &str,
        tolerance: f64,
    ) -> impl Future<Output = Result<ClashRecord, RepoError>> + Send;
    /// Fails with `NotVisible` if the check does not exist or is not the tenant's.
    fn set_status(
        &self,
        tenant: &str,
        id: &str,
        status: &str,
        result_key: Option<&str>,
        error: Option<&str>,
    ) -> impl Future<Output = Result<ClashRecord, RepoError>> + Send;
    fn get(
        &self,
        tenant: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<ClashRecord>, RepoError>> + Send;
    fn list(
        &self,
        tenant: &str,
        project_id: &str,
    ) -> impl Future<Output = Result<Vec<ClashRecord>, RepoError>> + Send;
}
