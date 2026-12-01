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
pub trait ModelRepo: Send + Sync {
    fn insert(
        &self,
        tenant: &str,
        model: &NewModel,
    ) -> impl Future<Output = Result<ModelRecord, RepoError>> + Send;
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
