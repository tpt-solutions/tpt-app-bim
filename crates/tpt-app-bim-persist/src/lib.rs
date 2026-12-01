// SPDX-License-Identifier: MIT OR Apache-2.0
//! Persistence adapters for tpt-app-bim.
//!
//! - [`sigv4`]: request signing for S3-compatible object storage.
//! - [`object_store`]: put/get/delete client built on the signer.
//! - [`postgres`]: tenant-scoped projects and models over deadpool + tokio-postgres (no TLS).
//! - [`migrate`]: applies the SQL migrations with checksums and an advisory lock.

pub mod migrate;
pub mod object_store;
pub mod postgres;
pub mod sigv4;
