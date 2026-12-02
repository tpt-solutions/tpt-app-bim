// SPDX-License-Identifier: MIT OR Apache-2.0
//! Removes pending models that an interrupted upload left behind.
//!
//! Order per model: delete the blob, then the row. If the row delete fails,
//! the next run deletes the blob again, which is harmless. The reverse order
//! could leave a blob with no record, and nothing would find it.
//!
//! Runs as `tpt-app-bim-server sweep`, from a cron job or a Kubernetes CronJob.
//! The database role must have BYPASSRLS, because the sweep spans tenants (ADR-0008).

use tpt_app_bim_persist::postgres::Db;

/// Removes one blob. Implemented by each blob store the sweep can run against.
pub trait BlobDelete: Send + Sync {
    /// `Ok(true)` if the blob was removed, `Ok(false)` if it was already gone.
    fn delete_blob(
        &self,
        key: &str,
    ) -> impl std::future::Future<Output = Result<bool, String>> + Send;
}

/// What one sweep run did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Pending rows removed, with their blobs.
    pub removed: usize,
    /// Models whose blob delete failed. They stay pending and are retried next run.
    pub failed: usize,
}

/// Remove up to one batch of pending models older than `grace_secs`.
pub async fn run<B: BlobDelete>(
    db: &Db,
    blobs: &B,
    grace_secs: i64,
) -> Result<SweepReport, Box<dyn std::error::Error>> {
    let mut report = SweepReport::default();
    for model in db.stale_pending_models(grace_secs).await? {
        // A blob that is already gone counts as deleted.
        if let Err(e) = blobs.delete_blob(&model.object_key).await {
            eprintln!("sweep: blob delete failed for model {}: {e}", model.id);
            report.failed += 1;
            continue;
        }
        if db.delete_stale_pending(&model.id).await? {
            report.removed += 1;
        }
    }
    Ok(report)
}
