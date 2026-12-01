// SPDX-License-Identifier: MIT OR Apache-2.0
//! Persistence adapters for tpt-app-bim.
//!
//! - [`sigv4`]: request signing for S3-compatible object storage.
//! - [`object_store`]: put/get/delete client built on the signer.
//!
//! The Postgres adapter follows once the host is chosen (todo.md, decision needed).

pub mod object_store;
pub mod sigv4;
