# Changelog

All notable changes to `tpt-app-bim-api` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The crate is not published
(`publish = false`), so changes are listed under Unreleased until the workspace is versioned.

## [Unreleased]

### Added

- Project routes: create, list and get, scoped to the caller's tenant.
- Model upload, list and get, with IFC summary on ingest (`ifc`).
- Element index and glTF export for the viewer, with an in-memory `GltfCache` (`gltf`, ADR-0012, ADR-0018).
- Clash checks between two models, run by a bounded in-process queue and worker. Unfinished checks are
  requeued at startup (`clash`, `clash_queue`, ADR-0011, ADR-0013).
- Clash approvals per element pair: list, approve and remove (ADR-0016).
- Issues with status, title and viewpoint. Create, list and update (`payload`, ADR-0017).
- BCF export for one issue and for all issues as a `.bcfzip` container, and BCF import (`bcf`, ADR-0021).
- Compliance checks against declarative rule sets, stored or inline (`analysis`, ADR-0014, ADR-0019).
- Model diff by element id, with a geometry tolerance (`analysis`, ADR-0015).
- Live change notifications over WebSocket, one message per change, with a `resync` message for
  clients that fall behind (`sync`, ADR-0020).
- `handle` entry point and the `Services` trait, so the crate runs without a database for health checks.
- Strict JSON payload parsing: unknown and duplicate fields are rejected.
- Limits on upload, body, BCF, rule-set and text sizes, exposed as public constants.
