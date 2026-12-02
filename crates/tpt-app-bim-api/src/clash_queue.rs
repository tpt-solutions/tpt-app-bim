// SPDX-License-Identifier: MIT OR Apache-2.0
//! In-process queue for clash checks (todo.md, Phase 3.1).
//!
//! `POST /clash-checks` stores the check as `pending`, puts a job on this queue and returns
//! `202`. One worker task takes jobs in order and runs them, so checks do not compete for
//! CPU with each other or with requests. Clients poll `GET .../clash-checks/{cid}` until the
//! status is `completed` or `failed`.
//!
//! A job is lost if the process stops before it runs. Its row stays `pending` or `running`
//! and is not requeued at startup. Requeuing is the next step.

use std::sync::Arc;

use tokio::sync::mpsc;

use crate::handler::{process_clash_job, Services};
use crate::store::{ClashRecord, ClashRepo, ModelRepo};

/// One check to run: the stored record and the object keys of its two models.
#[derive(Debug)]
pub struct ClashJob {
    pub tenant: String,
    pub record: ClashRecord,
    pub model_keys: Vec<String>,
}

/// The sending side. Cheap to clone. Submitting never waits.
#[derive(Clone)]
pub struct ClashQueue {
    tx: mpsc::Sender<ClashJob>,
}

impl ClashQueue {
    /// A queue that holds up to `capacity` waiting jobs, and the receiver for its worker.
    pub fn channel(capacity: usize) -> (ClashQueue, mpsc::Receiver<ClashJob>) {
        let (tx, rx) = mpsc::channel(capacity);
        (ClashQueue { tx }, rx)
    }

    /// Queue a job. Gives the job back, boxed, if the queue is full or its worker has stopped.
    pub fn submit(&self, job: ClashJob) -> Result<(), Box<ClashJob>> {
        self.tx.try_send(job).map_err(|e| match e {
            mpsc::error::TrySendError::Full(job) | mpsc::error::TrySendError::Closed(job) => {
                Box::new(job)
            }
        })
    }
}

/// Put every unfinished check, of every tenant, back on the queue (ADR-0013). Call once at
/// startup, before serving, and after the worker has been spawned.
///
/// A check whose model is gone, or that does not fit on the queue, is recorded as `failed`
/// rather than left unfinished. Returns how many checks were queued. With no queue
/// configured it does nothing and returns 0.
///
/// If two replicas start together, both may queue the same check. The run is idempotent: it
/// writes the same result document, and the status ends the same way.
pub async fn requeue_unfinished_clashes<S: Services>(svc: &S) -> Result<usize, String> {
    let Some(queue) = svc.clash_queue() else {
        return Ok(0);
    };
    let unfinished = svc
        .clashes()
        .unfinished()
        .await
        .map_err(|e| format!("{e:?}"))?;

    let mut queued = 0;
    for item in unfinished {
        let tenant = item.tenant.as_str();
        let Some(record) = svc
            .clashes()
            .get(tenant, &item.id)
            .await
            .map_err(|e| format!("{e:?}"))?
        else {
            continue;
        };

        let mut model_keys = Vec::with_capacity(2);
        for model_id in [&record.model_a, &record.model_b] {
            match svc.models().get(tenant, model_id).await {
                Ok(Some(model)) => model_keys.push(model.object_key),
                Ok(None) => {
                    let reason = "a model of this check no longer exists";
                    fail(svc, tenant, &record.id, reason).await?;
                    model_keys.clear();
                    break;
                }
                Err(e) => return Err(format!("{e:?}")),
            }
        }
        if model_keys.len() != 2 {
            continue;
        }

        let job = ClashJob {
            tenant: item.tenant.clone(),
            record,
            model_keys,
        };
        match queue.submit(job) {
            Ok(()) => queued += 1,
            Err(_) => fail(svc, tenant, &item.id, "the job queue is full").await?,
        }
    }
    Ok(queued)
}

async fn fail<S: Services>(svc: &S, tenant: &str, id: &str, reason: &str) -> Result<(), String> {
    svc.clashes()
        .set_status(tenant, id, "failed", None, Some(reason))
        .await
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

/// Run jobs one at a time until every sender is dropped. Spawn this once per process.
pub async fn run_worker<S: Services + 'static>(svc: Arc<S>, mut jobs: mpsc::Receiver<ClashJob>) {
    while let Some(job) = jobs.recv().await {
        process_clash_job(&*svc, job).await;
    }
}
