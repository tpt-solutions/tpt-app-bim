# tpt-app-bim — Project Todo

Source: `spec.txt` (Draft v2). Maintainer: TPT Solutions. License: MIT OR Apache-2.0.

Legend: `[ ]` open · `[x]` done · `[?]` decision needed · `(wk N)` spec week range · `ADR-nnnn` see `docs/adr/`

---

## Decisions Log

Answered in the clarifying round:
- [x] TLS terminates at ingress/load balancer; Postgres and object storage on a private network, no in-process TLS (ADR-0002)
- [x] Object storage: thin SigV4 client over HTTP, no AWS SDK (`tpt-app-bim-persist::sigv4`, `object_store`)
- [x] serde: may appear **transitively** (tpt-construction needs it); our code does not use it (ADR-0003)
- [x] Frontend: SolidJS + WebGL2 (WebGPU deferred)
- [x] Clash workers: separate workers via `tpt-swarm` (spec recommendation). `tpt-swarm` isn't in the sibling folders, so revisit in Phase 3
- [x] Multi-tenancy: Postgres row-level security (migration 0005)
- [x] WASM bundle: feature-gate `tpt-c-*` crates
- [x] Phase structure: Phase 0 bootstrap + spec Phases 1–4
- [x] Copyright: "Copyright (c) TPT Solutions" (no year, matching tpt-construction's LICENSE-MIT)

Decided in the follow-up round (recommendations applied; reversible):
- [x] HTTP: hyper directly, not axum. axum 0.8 pulls Apache-only `sync_wrapper` (ADR-0004). **Deviates from spec §4; author to confirm.**
- [x] Postgres host: self-hosted on the private network, no TLS in-process (ADR-0005)
- [x] JWT: HS256 shared secret, verified in-house on `hmac`/`sha2` with nanojson claims (ADR-0006). `jsonwebtoken` not used, because its claims API needs serde in our code
- [x] nanojson: `derive` feature off; payload and claims impls are hand-written (ADR-0003)
- [x] Object-store TLS: `https://` rejected in the client (ADR-0002)

Still open:
- [?] JWT issuer: Supabase Auth, own issuer, or external IdP. Needed before any token is issued, and it may force asymmetric keys (ADR-0006)
- [x] tpt-construction consumed as a git dependency pinned to `65bdf5d` (published master), with `allow-git` in `deny.toml` (ADR-0007). Its sibling checkout has unpushed commits, so it is not used
- [?] Engine commit `cbd84ed` in the sibling checkout is unpushed. Push it, or the pin stays at `65bdf5d`
- [?] Neutral-model persistence: IFC is stored and summarized, but the neutral model is not stored yet. Storing it needs a serializer; serde/serde_json in our code is not decided (ADR-0003)
- [?] Offline/edge sync (`rusqlite` + CRDT via `tpt-c-sync`): not scheduled in the spec's milestones
- [?] MinIO for the integration test: no instance is available here yet

---

## Phase 0 — Bootstrap & License Gate (before any Rust code)

### 0.1 Verify upstream and dependencies
- [x] tpt-construction at sibling `../tpt-construction` (GitHub origin); events, sync, quantities crates exist
- [x] Finding: every tpt-c engine crate depends on serde, serde_json and uuid. Accepted under ADR-0003
- [x] `tpt-swarm` not present in the sibling folders
- [x] `nanojson` 0.6.0 is MIT; derive is a proc-macro feature, now off
- [x] `jsonwebtoken` 12.0.0 is MIT, but not used (see Decisions Log)
- [x] rustls default backend is `aws-lc-rs`, which the policy doesn't allow; no HTTPS client is in the tree (ADR-0002)
- [x] `tokio-postgres` has no TLS by default. Its default `runtime` feature enables `tokio/time` transitively
- [x] axum rejected: depends on Apache-2.0-only `sync_wrapper`; hyper used instead (ADR-0004)

### 0.2 Repository bootstrap
- [x] Git repo initialized on `master`, commit `64c7d01`
- [x] Root `Cargo.toml` workspace with members from spec §3
- [x] `LICENSE-MIT` and `LICENSE-APACHE` at root (copied from tpt-construction)
- [x] `README.md` stating MIT OR Apache-2.0 and TPT Solutions
- [x] `.gitignore` (Rust, Node, WASM build output, secrets)
- [x] `.gitattributes` forcing LF (tpt-construction notes CRLF breaks `cargo fmt --check`)
- [x] `rustfmt.toml` and `clippy.toml` (MSRV 1.82, matching tpt-construction)
- [x] `docs/adr/` and `docs/api/`
- [x] ADR-0001 dual license and dependency policy
- [x] ADR-0002 TLS termination at ingress
- [x] ADR-0003 serde and proc-macro policy (revised)
- [x] ADR-0004 HTTP stack is hyper, not axum
- [x] ADR-0005 Postgres self-hosted on private network
- [x] ADR-0006 JWT HS256 in Phase 1

### 0.3 License and policy gate
- [x] `deny.toml` per spec §5, adapted to cargo-deny 0.20: `unmaintained` and `vulnerability` keys removed (no longer valid). Bans: openssl, openssl-sys, webpki-roots, ring, sqlx. serde is not banned (ADR-0003)
- [x] `cargo deny check` green (advisories, bans, licenses, sources)
- [x] Spec §13 checks: `openssl`, `webpki-roots`, `ring`, `sync_wrapper`, and `serde` absent from the tree
- [ ] Manually verify license of every new dependency on crates.io (process doc, ongoing)

### 0.4 Scripts and CI
- [x] `scripts/check-spdx-headers.sh`
- [x] `scripts/check-workspace-members.sh` (covers `crates/` and `apps/`)
- [x] `scripts/check-migrations.sh` (applies `migrations/` and `tests/sql/` to a disposable DB; Phase 1)
- [x] `.github/workflows/ci.yml` per spec §11, with the cargo-deny action
- [x] All CI gates pass locally: fmt, clippy `-D warnings`, test, doc, deny, scripts
- [ ] CI green on GitHub (not yet pushed)
- [x] CI `database` job: Postgres 16 service container, runs `check-migrations.sh`, then the database-backed tests. Written, **not yet run on GitHub**

### 0.5 Skeleton crates
- [x] `tpt-app-bim-api` with `GET /health` on hyper (tokio rt/net/sync/macros only), 404 for unknown paths
- [x] `tpt-app-bim-server` binary (`TPT_BIND`, default `0.0.0.0:8080`); smoke-tested with curl
- [x] Stub crates `tpt-app-bim-sync` and `tpt-app-bim-wasm` (implemented in later phases)

---

## Phase 1 — Foundation (spec weeks 1–4)

Deliverable: workspace scaffolded, `tpt-app-bim-api` serves IFC upload + list, Postgres schema live, JWT auth, CI green with `cargo deny`.

### 1.1 Persistence
- [x] Migration tooling: plain SQL in `migrations/`, applied by `scripts/check-migrations.sh` (no sqlx, no runner yet)
- [x] Migrations 0001–0004: `projects`, `models`, `clash_checks`, `issues` (spec §8). Status CHECK constraints
- [x] Migration 0005: row-level security, tenant set via `app.tenant_id`, applies to child tables through `projects`
- [x] SQL checks in `tests/sql/rls.sql`, run as a non-superuser role. Pass on Postgres 18.1
- [x] `tpt-app-bim-persist::postgres`: tokio-postgres + deadpool-postgres, no TLS. Every op sets the tenant inside a transaction
- [x] Adapter integration test (`tests/postgres.rs`) against real Postgres: tenant isolation, cross-tenant write `Forbidden`, duplicate `Conflict`, empty tenant sees nothing. Runs when `TPT_TEST_DATABASE_URL` is set; drops the `public` schema, so use a disposable DB
- [ ] Deploy config: the app connects as a non-superuser, non-BYPASSRLS role (ADR-0005 states the rule; enforce in Kubernetes manifests)
- [ ] `rusqlite` adapter stub (edge schema mirrors Postgres; full impl in a later phase)

### 1.2 Object storage
- [x] SigV4 signing (`sigv4`): pure, no clock. Verified against the AWS documented "GET Object" signature
- [x] `ObjectStore` HTTP client on hyper: path-style `/bucket/key`, signed, body hashed, `http://` only
- [x] Put, get, delete. 404 maps to `NotFound`; others to `Status`
- [x] Loopback integration test against an in-memory fake that checks the signature and payload hash (4 tests)
- [ ] Integration test against a real MinIO (no instance available yet)
- [ ] Key listing (not needed yet)

### 1.3 Auth
- [x] [?→decided] Signing algorithm: HS256 (ADR-0006)
- [ ] [?] Token issuer (Supabase Auth / own / external IdP) — open
- [x] `tpt-app-bim-auth`: HS256 verifier, `hmac`/`sha2`, nanojson claims. Rejects `none` and any non-HS256 `alg`. Signature checked in constant time (`verify_slice`). Checks `exp`, required `sub` and `tenant_id`, and optional issuer
- [x] Verified against the jwt.io reference signature, plus 11 more tests (wrong secret, tampering, expiry, missing claims, issuer, malformed input, base64url, redaction)
- [x] Size limit: tokens over 8 KiB are rejected before decoding
- [x] Verification wired into the handlers: bearer token, tenant taken from the claims, non-UUID tenant refused
- [x] Project-scoped authorization: RLS in Postgres, and foreign projects return 404 (tested end to end)

### 1.4 Payloads
- [x] nanojson payloads with hand-written impls (no derive): `ModelResponse`, `ProjectResponse`, `ErrorResponse`
- [x] Strict parsing: unknown fields, duplicate fields and missing fields rejected. Round-trip tests include escapes
- [x] Serde absent from our code (ADR-0003)

### 1.5 HTTP API (Phase 1 subset)
- [x] `POST /api/v1/projects/:pid/models`: validates the IFC with tpt-c-ifc, stores the file in object storage, records metadata in Postgres. Rolls back the blob if the insert is refused
- [x] `GET /api/v1/projects/:pid/models`: list models (tenant-scoped)
- [x] `GET /api/v1/projects/:pid/models/:mid`: model metadata (tenant-scoped)
- [x] Upload cap (256 MiB default), 413 above it; 422 for invalid IFC; 400 for malformed ids; 401 for bad tokens with no reason given
- [x] Error model: `ErrorResponse` with fixed codes
- [x] Handler tests against in-memory ports (12) and a full-stack test: real Postgres + signed loopback S3 + IFC + JWT (1)
- [x] Projects endpoints: `POST /api/v1/projects` (strict body, name 1 to 200 chars), `GET /api/v1/projects`, `GET /api/v1/projects/{pid}`. Tenant-scoped, tested with fakes and over real Postgres
- [ ] Neutral-model persistence (see Decisions Log)
- [x] API reference in `docs/api/README.md`: auth, error table, every route
- [ ] Orphaned-blob sweep: a failed rollback is now logged with the key (stderr), but nothing removes it yet

### 1.6 Packaging and deploy
- [x] Server configuration from the environment (`apps/tpt-app-bim-server/src/config.rs`). Services are all-or-nothing and the secret length is checked. Secrets redacted in `Debug`
- [x] Server wiring: `services.rs` glues the api ports to the persist adapters; the server runs with or without services
- [x] Dockerfile for `tpt-app-bim-server` (multi-stage, non-root). **Not built: no Docker daemon was available**
- [x] `.dockerignore`
- [x] Kubernetes manifests in `deploy/k8s/`: ConfigMap, Secret (placeholders only), Deployment (non-root, read-only root FS, health probes), Service. **Not validated against a cluster**
- [ ] Migration runner: records applied versions and runs as a Job before rollout. `check-migrations.sh` is a test tool, not a runner
- [ ] Kubernetes: a Job or network policy that makes the app role the only DB client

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
- [ ] Worker design: separate workers via `tpt-swarm`. Confirm the crate exists first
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
- [ ] No Apache-2.0-only dependencies anywhere in the transitive tree
