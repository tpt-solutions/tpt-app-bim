# tpt-app-bim — Project Todo

Source: `spec.txt` (Draft v2). Maintainer: TPT Solutions. License: MIT OR Apache-2.0.

Legend: `[ ]` open · `[x]` done · `[?]` decision needed · `(wk N)` spec week range

---

## Decisions Log (from clarifying questions)

- [x] TLS terminates at ingress/load balancer; Postgres and object storage reached over private network without in-process TLS
- [x] Object storage: thin SigV4 client over HTTP (no AWS SDK, no MIT-licensed S3 crate unless verified)
- [x] JWT: `jsonwebtoken` v10 with `rust_crypto` feature, if verified ring-free in Phase 0
- [x] serde: disable axum `json`/`query`/`form` features; transitive serde tolerated, not used in our code
- [x] Frontend: SolidJS + WebGL2 (WebGPU deferred)
- [x] Clash workers: separate workers via `tpt-swarm` (spec recommendation), pending existence check
- [x] Multi-tenancy: Postgres row-level security
- [x] WASM bundle: feature-gate `tpt-c-*` crates
- [x] Phase structure: Phase 0 bootstrap + spec Phases 1–4
- [x] Copyright: "Copyright (c) TPT Solutions" (year assumed 2026)

Still open (not answered, see tasks below):
- [?] Postgres host: RDS, Supabase, or self-hosted
- [?] JWT issuer: Supabase Auth, own issuer, or external IdP; HS256 vs asymmetric
- [?] `nanojson` derive support (spec example uses derives despite "no proc-macros")
- [?] tpt-construction location (sibling folder, git, crates.io) and readiness
- [?] Existence/status of `tpt-c-events`, `tpt-c-sync`, `tpt-c-quantities`, `tpt-swarm`
- [?] Where offline/edge sync (`rusqlite` + CRDT via `tpt-c-sync`) is scheduled; not in spec milestones

---

## Phase 0 — Bootstrap & License Gate (before any Rust code)

### 0.1 Verify upstream and dependencies
- [ ] Resolve tpt-construction location and crate status (tpt-c-model, geometry, ifc, gltf, bcf, events, sync, quantities)
- [ ] Confirm `tpt-swarm` exists and its status
- [ ] Confirm `nanojson` crate: license, derive support, zero-dep claim
- [ ] Verify `jsonwebtoken` v10 + `rust_crypto` is ring-free (`cargo tree`)
- [ ] Verify rustls default providers (ring / aws-lc-rs) are excluded from tree; confirm no HTTPS client pulls webpki-roots
- [ ] Verify `tokio-postgres` builds with no TLS feature
- [ ] Verify `axum` builds with `json`/`query`/`form` disabled

### 0.2 Repository bootstrap
- [ ] Create repo and initial commit layout (`git init` on request)
- [ ] Root `Cargo.toml` workspace with members from spec §3
- [ ] Add `LICENSE-MIT` and `LICENSE-APACHE` at root (dual license)
- [ ] Add `README.md` stating MIT OR Apache-2.0 and TPT Solutions
- [ ] Add `.gitignore` (Rust, Node, WASM build output)
- [ ] Create `docs/adr/` and `docs/api/` directories
- [ ] ADR-0001: dual-license policy and no-Apache-only-deps rule
- [ ] ADR-0002: TLS termination strategy (see Decisions Log)
- [ ] ADR-0003: serde/proc-macro policy (nanojson payloads)

### 0.3 License and policy gate
- [ ] Write `deny.toml` exactly per spec §5 (advisories, licenses allow-list, bans, sources)
- [ ] Add `cargo deny check` to local workflow
- [ ] `cargo deny check licenses` green on empty workspace
- [ ] `cargo deny check bans` green on empty workspace
- [ ] Verification checklist (spec §13): `cargo tree | grep -i openssl` empty
- [ ] Verification checklist: `cargo tree | grep -i webpki-roots` empty
- [ ] Verification checklist: `cargo tree | grep -i ring` empty
- [ ] Manually verify license of every new dependency on crates.io (process doc)

### 0.4 Scripts and CI
- [ ] `scripts/check-spdx-headers.sh` (SPDX header check on source files)
- [ ] `scripts/check-workspace-members.sh` (workspace members match spec §3 layout)
- [ ] `.github/workflows/ci.yml` exactly per spec §11
- [ ] CI gate: `cargo fmt --all --check`
- [ ] CI gate: `cargo clippy --all-targets --all-features -- -D warnings`
- [ ] CI gate: `cargo test --workspace --all-features`
- [ ] CI gate: `cargo doc --workspace --no-deps`
- [ ] CI gate: `cargo deny check`
- [ ] CI gate: SPDX and workspace-member scripts
- [ ] CI green on empty workspace

### 0.5 Skeleton crates
- [ ] `tpt-app-bim-api` with `/health` endpoint (axum, tokio rt/net/sync/macros only)
- [ ] `tpt-app-bim-server` binary wiring the API
- [ ] Health endpoint integration test

---

## Phase 1 — Foundation (spec weeks 1–4)

Deliverable: workspace scaffolded, `tpt-app-bim-api` serves IFC upload + list, Postgres schema live, JWT auth, CI green with `cargo deny`.

### 1.1 Persistence
- [ ] [?] Choose Postgres host (RDS / Supabase / self-hosted)
- [ ] Migration tooling (plain SQL migrations, no sqlx)
- [ ] Migration 001: `projects` table (spec §8)
- [ ] Migration 002: `models` table (spec §8)
- [ ] Migration 003: `clash_checks` table (spec §8)
- [ ] Migration 004: `issues` table (spec §8)
- [ ] Row-level security policies for tenant isolation (spec §14)
- [ ] `tpt-app-bim-persist` crate: `tokio-postgres` adapter, no TLS feature
- [ ] `deadpool` pooling for Postgres
- [ ] Persistence integration tests against a real Postgres
- [ ] `rusqlite` adapter stub (edge schema mirrors Postgres; full impl in later phase)

### 1.2 Object storage
- [ ] Thin SigV4 client (`tpt-app-bim-persist` or dedicated module)
- [ ] Support MinIO endpoint and AWS S3 endpoint via config
- [ ] Upload, get, delete object operations
- [ ] Integration test against MinIO

### 1.3 Auth
- [ ] [?] Choose token issuer (Supabase Auth / own / external IdP)
- [ ] [?] Choose signing algorithm (HS256 vs asymmetric)
- [ ] `tpt-app-bim-auth` crate with `jsonwebtoken` v10 (`rust_crypto`)
- [ ] Token validation middleware for axum
- [ ] Tenant claim extraction and enforcement
- [ ] Project-scoped authorization checks
- [ ] Auth unit tests (valid, expired, wrong tenant, malformed)

### 1.4 Payloads
- [ ] [?] Confirm `nanojson` derive mechanism
- [ ] `ModelResponse` and other response types serialized via nanojson
- [ ] Disable axum `json`/`query`/`form` features; confirm serde not used in our code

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
