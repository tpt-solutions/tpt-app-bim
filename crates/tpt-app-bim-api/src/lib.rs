// SPDX-License-Identifier: MIT OR Apache-2.0
//! HTTP gateway for tpt-app-bim, built directly on hyper (ADR-0004).
//!
//! - [`handle`]: routes and handlers (health, models upload/list/get).
//! - [`store`]: ports the handlers call. Adapters live in other crates.
//! - [`ifc`]: parse and summarize an uploaded IFC file via tpt-c-ifc.
//! - [`payload`]: nanojson payloads.

pub mod analysis;
pub mod bcf;
pub mod clash;
pub mod clash_queue;
pub mod gltf;
pub mod handler;
pub mod ifc;
pub mod payload;
pub mod store;
pub mod sync;

pub use clash_queue::{requeue_unfinished_clashes, run_worker, ClashJob, ClashQueue};
pub use handler::{handle, Services, Unconfigured, DEFAULT_MAX_UPLOAD_BYTES};
