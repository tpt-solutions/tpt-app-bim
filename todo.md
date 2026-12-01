# tpt-app-bim — Project Todo

Source: `spec.txt` (Draft v2). Maintainer: TPT Solutions. License: MIT OR Apache-2.0.

Legend: `[ ]` open · `[x]` done · `[?]` decision needed · `(wk N)` spec week range

---

## Decisions Log (from clarifying questions)

- [x] TLS terminates at ingress/load balancer; Postgres and object storage reached over private network without in-process TLS
- [x] Object storage: thin SigV4 client over HTTP (no AWS SDK, no MIT-licensed S3 crate unless verified)
- [x] JWT: `jsonwebtoken` with `rust_crypto` feature (latest is 12.0.0, MIT; ring-free check pending in Phase 1)
- [x] serde: banned in `deny.toml`; payloads use nanojson (ADR-0003)
- [x] HTTP: hyper directly, not axum. axum 0.8 pulls Apache-only `sync_wrapper` (ADR-0004). **Deviates from spec §4; confirm.**
- [x] Frontend: SolidJS + WebGL2 (WebGPU deferred)
- [x] Clash workers: separate workers via `tpt-swarm` (spec recommendation), pending existence check
- [x] Multi-tenancy: Postgres row-level security
- [x] WASM bundle: feature-gate `tpt-c-*` crates
- [x] Phase structure: Phase 0 bootstrap + spec Phases 1–4
- [x] Copyright: "Copyright (c) TPT Solutions" (no year, matching tpt-construction's LICENSE-MIT)

Still open (not answered, see tasks below):
- [?] Postgres host: RDS, Supabase, or self-hosted
- [?] JWT issuer: Supabase Auth, own issuer, or external IdP; HS256 vs asymmetric
- [?] `nanojson` derive: a proc-macro `derive` feature (`nanojson-derive`) conflicts with spec "no proc-macros" (ADR-0003)
- [?] tpt-construction: found at sibling `../tpt-construction` (50 crates); not yet wired in as a dependency
- [?] `tpt-swarm`: not found among sibling folders
- [?] Where offline/edge sync (`rusqlite` + CRDT via `tpt-c-sync`) is scheduled; not in spec milestones

---

## Phase 0 — Bootstrap & License Gate (before any Rust code)

### 0.1 Verify upstream and dependencies
- [x] tpt-construction at sibling `../tpt-construction`; events, sync, quantities crates exist there
- [ ] [?] Decide how tpt-app-bim consumes tpt-construction crates (path vs git vs crates.io); not needed in Phase 0
- [x] `tpt-swarm` not present in the sibling folders; clash-worker design needs revisiting (Phase 3)
- [x] `nanojson` 0.6.0 is MIT; `derive` is a proc-macro feature (open decision, ADR-0003)
- [x] `jsonwebtoken` 12.0.0 is MIT with a `rust_crypto` backend; ring-free check needs `cargo tree` once it's a dependency (Phase 1)
- [x] rustls default backend is `aws-lc-rs`, which the policy doesn't allow; no HTTPS client is in the tree (ADR-0002)
- [ ] Verify `tokio-postgres` builds with no TLS feature (Phase 1, when added)
- [x] axum rejected: depends on Apache-2.0-only `sync_wrapper`; hyper used instead (ADR-0004)

### 0.2 Repository bootstrap
- [x] Git repo initialized on `master`, initial commit `64c7d01`
- [x] Root `Cargo.toml` workspace with members from spec §3
- [x] `LICENSE-MIT` and `LICENSE-APACHE` at root (copied from tpt-construction)
- [x] `README.md` stating MIT OR Apache-2.0 and TPT Solutions
- [x] `.gitignore` (Rust, Node, WASM build output)
- [x] `.gitattributes` forcing LF (tpt-construction notes CRLF breaks `cargo fmt --check`)
- [x] `rustfmt.toml` and `clippy.toml` (MSRV 1.82, matching tpt-construction)
- [x] `docs/adr/` and `docs/api/` directories
- [x] ADR-0001: dual-license policy and no-Apache-only-deps rule
- [x] ADR-0002: TLS termination strategy
- [x] ADR-0003: serde/proc-macro policy (nanojson payloads)
- [x] ADR-0004: HTTP stack is hyper, not axum

### 0.3 License and policy gate
- [x] `deny.toml` per spec §5, adapted to cargo-deny 0.20: `unmaintained`/`vulnerability` keys removed (no longer valid); `serde`, `serde_json`, `sqlx` added to bans
- [x] `cargo deny check` green on the workspace (advisories, bans, licenses, sources)
- [x] Verification checklist (spec §13): `openssl` absent from tree
- [x] Verification checklist: `webpki-roots` absent from tree
- [x] Verification checklist: `ring` absent from tree
- [x] `serde` and `sync_wrapper` absent from tree
- [ ] Manually verify license of every new dependency on crates.io (process doc, ongoing)

### 0.4 Scripts and CI
- [x] `scripts/check-spdx-headers.sh`
- [x] `scripts/check-workspace-members.sh` (covers `crates/` and `apps/`)
- [x] `.github/workflows/ci.yml` per spec §11, with the cargo-deny action
- [x] CI gate: `cargo fmt --all --check` (passes locally)
- [x] CI gate: `cargo clippy --all-targets --all-features -- -D warnings` (passes locally)
- [x] CI gate: `cargo test --workspace --all-features` (passes locally)
- [x] CI gate: `cargo doc --workspace --no-deps` (passes locally)
- [x] CI gate: `cargo deny check` (passes locally)
- [x] CI gate: SPDX and workspace-member scripts (pass locally)
- [ ] CI green on GitHub (not yet pushed)

### 0.5 Skeleton crates
- [x] `tpt-app-bim-api` with `GET /health` on hyper (tokio rt/net/sync/macros only), 404 for unknown paths
- [x] `tpt-app-bim-server` binary wiring the API (`TPT_BIND`, default `0.0.0.0:8080`); smoke-tested with curl
- [x] Unit tests for health and 404 routes (3 tests in the api crate)
- [x] Stub crates `tpt-app-bim-sync`, `-persist`, `-auth`, `-wasm` (empty, implemented in later phases)

---

## Phase 1 — Foundation (spec weeks 1–4)

Deliverable: workspace scaffolded, `tpt-app-bim-api` serves IFC upload + list, Postgres schema live, JWT auth, CI green with `cargo deny`.

### 1.1 Persistence
- [ ] [?] Choose Postgres host (RDS / Supabase / self-hosted)
- [x] Migration tooling: plain SQL in `migrations/`, applied by `scripts/check-migrations.sh` (no sqlx; no runner yet)
- [x] Migration 0001: `projects` table (spec §8)
- [x] Migration 0002: `models` table (spec §8)
- [x] Migration 0003: `clash_checks` table (spec §8), status CHECK constraint
- [x] Migration 0004: `issues` table (spec §8), status CHECK constraint
- [x] Row-level security for tenant isolation (migration 0005, spec §14); tenant set via `app.tenant_id`
- [x] SQL checks in `tests/sql/rls.sql`: unset tenant sees nothing, cross-tenant read and write blocked, status CHECKs enforced. Run as a non-superuser role; passes on Postgres 18.1
- [ ] Application must connect as a non-superuser, non-BYPASSRLS role (document in ADR, enforce in deploy config)
- [ ] `tpt-app-bim-persist` crate: `tokio-postgres` adapter, no TLS feature
- [ ] `deadpool` pooling for Postgres
- [ ] Persistence integration tests from Rust (SQL checks already run; Rust adapter tests pending the adapter)
- [ ] `rusqlite` adapter stub (edge schema mirrors Postgres; full impl in later phase)

### 1.2 Object storage
- [x] SigV4 request signing in `tpt-app-bim-persist::sigv4` (pure, no clock; deps `hmac` 0.12 and `sha2` 0.10, both MIT OR Apache-2.0)
- [x] Signer verified against the AWS documented "GET Object" signature; secrets redacted in `Debug`
- [x] `ObjectStore` HTTP client on hyper (`tpt-app-bim-persist::object_store`): path-style `/bucket/key`, signed, body-hashed
- [x] Endpoint set by config (`http://host[:port]`); `https://` rejected because TLS terminates at ingress (ADR-0002). AWS S3 endpoints need TLS, so they stay blocked until ingress routing is in place
- [x] Put, get, delete; 404 maps to `NotFound`; other statuses map to `Status`
- [x] Loopback integration test against an in-memory fake that verifies signature and payload hash (4 tests)
- [ ] Integration test against a real MinIO (needs a MinIO instance; not available locally yet)
- [ ] Key encoding and listing (list not yet needed)

### 1.3 Auth
- [ ] [?] Choose token issuer (Supabase Auth / own / external IdP)
- [ ] [?] Choose signing algorithm (HS256 vs asymmetric)
- [ ] `tpt-app-bim-auth` crate with `jsonwebtoken` 12 (`rust_crypto`); ring-free check via `cargo deny`
- [ ] Token validation as a hyper service layer (no axum)
- [ ] Tenant claim extraction and enforcement
- [ ] Project-scoped authorization checks
- [ ] Auth unit tests (valid, expired, wrong tenant, malformed)

### 1.4 Payloads
- [ ] [?] Confirm `nanojson` derive mechanism
- [ ] `ModelResponse` and other response types serialized via nanojson
- [ ] Confirm serde absent from the tree (`cargo deny` bans it)

### 1.5 HTTP API (Phase 1 subset)
- [ ] `POST /api/v1/projects/:pid/models` — IFC upload to object storage, metadata to Postgres
- [ ] `GET /api/v1/projects/:pid/models` — list models
- [ ] `GET /api/v1/projects/:pid/models/:mid` — model metadata
- [ ] Projects endpoints needed to own models (create/list)
- [ ] Error model and consistent status codes
- [ ] API docs in `docs/api/`

### 1.6 Packaging and deploy
- [ ] Dockerfile for `tpt-app-bim-server` (stateless image)
- [ ] Kubernetes manifests: Deployment, Service, ConfigMap, Secret
- [ ] Migrations run step (job or init)

---

## Phase 2 — 3D Viewer (spec weeks 5–8)

Deliverable: TypeScript shell, WASM bindings, WebGL viewer, element selection.

### 2.1 Frontend shell
- [ ] `apps/tpt-app-bim-web` scaffold: Vite + SolidJS (MIT)
- [ ] Routing and project/model list views
- [ ] Drag-and-drop IFC upload
- [ ] Auth flow wired to backend token

### 2.2 WASM bindings
- [ ] `tpt-app-bim-wasm` crate targeting `wasm32-unknown-unknown`
- [ ] `wasm-bindgen` glue (MIT OR Apache-2.0)
- [ ] Feature-gated `tpt-c-*` dependencies (ifc, geometry, gltf) for bundle size
- [ ] Serve with `application/wasm` MIME type
- [ ] WASM bundle size budget and measurement

### 2.3 glTF and viewer
- [ ] Backend endpoint `GET /api/v1/projects/:pid/models/:mid/gltf` (export via tpt-c-gltf)
- [ ] Custom WebGL2 renderer consuming glTF
- [ ] Orbit / pan / zoom camera
- [ ] Element selection (picking)
- [ ] Section planes

### 2.4 Client-side parsing
- [ ] Client-side IFC parse via WASM (preview path)

---

## Phase 3 — Clash + BCF (spec weeks 9–12)

Deliverable: clash job queue, BCF issue UI, WebSocket sync, e2e clash→issue→resolve test.

### 3.1 Clash detection
- [ ] Clash job API: `POST`, `GET` list, `GET` status/results under `/clash-checks`
- [ ] Job lifecycle: pending → running → completed | failed (spec §8)
- [ ] Worker design per Decisions Log (separate workers via `tpt-swarm`)
- [ ] Result storage in object store (`result_key`)
- [ ] Clash visualization in viewer

### 3.2 BCF issues
- [ ] `POST`/`GET`/`PATCH` `/issues` endpoints
- [ ] `POST /issues/import` (BCF via tpt-c-bcf)
- [ ] `GET /issues/export` (BCF via tpt-c-bcf)
- [ ] BCF issue creation from viewpoints
- [ ] Issue UI: list, detail, status transitions (open | in_progress | resolved | closed)

### 3.3 WebSocket sync
- [ ] `tpt-app-bim-sync` crate (tokio-tungstenite, MIT-only)
- [ ] `ws://host/api/v1/projects/:pid/sync` with auth
- [ ] Channels: BCF issue updates, model change notifications, presence
- [ ] Reconnect and presence handling

### 3.4 End-to-end
- [ ] e2e test: clash → issue → resolve
- [ ] e2e test harness in CI

---

## Phase 4 — Hardening (spec weeks 13–16)

Deliverable: perf for large models, security audit, docs, beta release.

### 4.1 Performance
- [ ] Large-model benchmark set
- [ ] Streaming glTF / chunked loading
- [ ] Profiling and WASM size tuning

### 4.2 Security
- [ ] Security audit of auth, tenancy and RLS policies
- [ ] Dependency review (`cargo deny`, advisories)
- [ ] Input limits on IFC upload size

### 4.3 Offline / edge (unscheduled in spec — [?] confirm placement)
- [ ] [?] Full `rusqlite` edge schema and local store
- [ ] [?] CRDT delta sync via `tpt-c-sync` when online

### 4.4 Docs and beta
- [ ] Complete ADRs in `docs/adr/`
- [ ] API reference in `docs/api/`
- [ ] Deployment runbook
- [ ] Beta release tag and notes

---

## Cross-cutting (ongoing)

- [ ] Every new dependency: license verified manually on crates.io and passes `cargo deny`
- [ ] Every new crate: SPDX header present (checked by script)
- [ ] Every crate added to workspace: workspace-member check passes
- [ ] No Apache-2.0-only dependencies anywhere in transitive tree
