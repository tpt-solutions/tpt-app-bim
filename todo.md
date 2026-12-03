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
- [x] JWT issuer: Supabase Auth, with a tenant claim added by an auth hook. `TPT_JWT_ISSUER` checks the `iss` claim. Recommended default, so it is marked as a default: the Supabase signing scheme is not yet verified (ADR-0009)
- [?] Verify the Supabase signing scheme before go-live. Researched (ADR-0009): new projects may use asymmetric keys, which the HS256 verifier refuses. The project's key type is needed from the dashboard. The public key must come from configuration, not a JWKS fetch (no in-process TLS)
- [x] tpt-construction consumed as a git dependency pinned to `ec0a478` (published master; was `65bdf5d`), with `allow-git` in `deny.toml` (ADR-0007). Its sibling checkout has unpushed commits, so it is not used
- [x] Engine pin updated to `ec0a478` after the owner pushed. It includes the glTF mesh export (`export_meshes`) and the IFC element meshes (`element_meshes`)
- [x] Neutral model is not persisted in Phase 1. The stored IFC is the source of truth, and the neutral model is re-derived with `tpt-c-ifc::to_model` when needed. No serializer is needed, so the serde question (ADR-0003) does not block anything. Caching it is a later optimization
- [?] Offline/edge sync (`rusqlite` + CRDT via `tpt-c-sync`): not scheduled in the spec's milestones
- [?] MinIO for the integration test: no instance is available here yet
- [x] Requeue clash checks left `pending`/`running` by a restart. Decided: a SECURITY DEFINER function plus an owner-only read policy (migration 0009), not the sweeper role. Built and tested (ADR-0013)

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
- [x] CI green on GitHub: run 47003766801 on master (`fe36a49`) passed `check`, `database` and `web`. The `database` job connects as the superuser, so the non-superuser RLS run is still local-only
- [x] CI `database` job: Postgres 16 service container, runs `check-migrations.sh`, then the database-backed tests. Green on GitHub (run 47003766801)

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
- [x] Token issuer: Supabase Auth, with a tenant claim from an auth hook (decided, see Decisions Log and ADR-0009)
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
- [x] Neutral model: not persisted, by decision (see Decisions Log)
- [x] API reference in `docs/api/README.md`: auth, error table, every route
- [x] Orphaned blobs prevented by ordering: the row is inserted as `pending`, the blob is stored, then the row is marked `ready`. Clients see only ready models. A failed blob upload discards the pending row at once
- [x] Sweep: `tpt-app-bim-server sweep` removes pending rows older than a grace period (default 1 hour, minimum 5 minutes) and their blobs. It deletes the blob first, so a failure leaves a retryable row. Tested with a real database and a loopback object store. CronJob in the manifest (ADR-0008)
- [ ] Sweeper role with BYPASSRLS is created out of band. The role is documented, not provisioned

### 1.6 Packaging and deploy
- [x] Server configuration from the environment (`apps/tpt-app-bim-server/src/config.rs`). Services are all-or-nothing and the secret length is checked. Secrets redacted in `Debug`
- [x] Server wiring: `services.rs` glues the api ports to the persist adapters; the server runs with or without services
- [x] Dockerfile for `tpt-app-bim-server` (multi-stage, non-root). **Not built: no Docker daemon was available**
- [x] `.dockerignore`
- [x] Kubernetes manifests in `deploy/k8s/`: ConfigMap, Secret (placeholders only), Deployment (non-root, read-only root FS, health probes), Service. **Not validated against a cluster**
- [x] Migration runner: `tpt-app-bim-server migrate`. Compiled-in SQL, `schema_migrations` with SHA-256 checksums, one transaction per migration, advisory lock for concurrent runs. A changed applied file is an error. Tested on a real database (apply, idempotent re-run, checksum mismatch, rollback)
- [x] Migration Job in the Kubernetes manifest, with the owner URL in its own Secret that the app Deployment never mounts
- [x] Network policy `deploy/k8s/network-policy.yaml`: Postgres accepts only pods labelled `tpt-app-bim/db-client=true` from namespace `tpt-app`. Assumes the namespaces `tpt-app` and `data`. **Not applied or validated**
- [x] `check-migrations.sh` and the CI `database` job use the runner, then the SQL RLS checks. Green on GitHub (run 47003766801)

---

## Phase 2 — 3D Viewer (spec weeks 5–8)

Deliverable: TypeScript shell, WASM bindings, WebGL viewer, element selection.

### 2.1 Frontend shell
- [x] `apps/tpt-app-bim-web`: Vite 7.3.8 and solid-js 1.9.19, plain JavaScript with JSDoc (ADR-0010). No TypeScript, which is Apache-2.0 only
- [x] Lockfile licenses checked: all MIT, ISC or BSD-3-Clause. Pinned versions are at least two weeks old
- [x] Projects and models in one page: create and list projects, list models, open a project
- [x] Drag-and-drop IFC upload. The file is previewed in the browser with the WASM module, then uploaded
- [x] Auth: a bearer token is pasted into the page and kept in memory only. Nothing is written to storage
- [x] Checked in headless Chrome against the real server and database: the token enables the buttons, projects load and are created, and the IFC preview shows the sample's name and 4 elements
- [ ] Token from a real sign-in flow (depends on the Supabase auth hook, ADR-0009)
- [ ] Browser checks are not in CI. The CI `web` job only builds
- [ ] Model viewer and glTF: Phase 2.3

### 2.2 WASM bindings
- [x] `tpt-app-bim-wasm` crate builds for `wasm32-unknown-unknown` (CI step added)
- [x] `wasm-bindgen` pinned to `=0.2.126`, the version of the installed CLI. The library and CLI must match exactly
- [ ] Feature-gated `tpt-c-*` dependencies (ifc, geometry, gltf). Only `tpt-c-ifc` is in the bundle now, so the gating is not needed yet
- [ ] Serve with `application/wasm` MIME type (needs the web app, Phase 2.1)
- [x] Size measured for the IFC summary: 97 KB raw, 49 KB gzipped (release, unoptimized by wasm-opt, which is not installed). Budget not yet set
- [x] Checked from JavaScript under Node: the sample file summarizes, and bad input throws

### 2.3 glTF and viewer
- [x] `GET /api/v1/projects/{pid}/models/{mid}/gltf`: IFC parsed on each request with tpt-c-ifc (`element_meshes`), written with tpt-c-gltf (`export_meshes`). Tenant-scoped. Tested with the engine's extruded-geometry sample
- [x] Cache the glTF instead of re-parsing on each request. A bounded in-process cache (16 entries, 256 MiB) keyed by object key, with the tenant check still run per request. Cache misses parse on a blocking thread. A separate worker is still open under Phase 4 performance
- [x] Custom WebGL2 renderer consuming glTF (`apps/tpt-app-bim-web/src/viewer.js`, with `gltf.js` and `math.js`). Checked in headless Chrome against the real server: the model renders with per-category colour and lighting
- [x] Orbit (drag), pan (right-drag or shift-drag), zoom (wheel)
- [x] Element selection: colour-ID picking into an offscreen target. Checked: clicking a wall reports its name and category, and highlights it
- [x] Section plane: a horizontal height cut (keeps z at or below the slider value). Checked in headless Chrome. Arbitrary planes are not built

### 2.4 Client-side parsing
- [x] Client-side IFC parse via WASM (preview path). `apps/tpt-app-bim-web/src/wasm.js` summarizes the file in the browser before upload

---

## Phase 3 — Clash + BCF (spec weeks 9–12)

Deliverable: clash job queue, BCF issue UI, WebSocket sync, e2e clash→issue→resolve test.

### 3.1 Clash detection
- [x] `POST /clash-checks`: compares two models of a project. Stores the check (migration 0008: model pair, tolerance, error) and its result document in object storage
- [x] `GET /clash-checks` (list), `GET /clash-checks/{cid}` (status), `GET /clash-checks/{cid}/results` (the pairs). Tenant-scoped, RLS over clash_checks
- [x] Geometry from tpt-c-ifc `element_meshes`, triangle tests from tpt-c-geometry `detect_mesh_clashes`, on a blocking thread. Only cross-model pairs are reported. Tested with unit tests, handler tests, a database test, and a live run against the real object store
- [x] Job lifecycle: pending while it runs, then completed or failed (spec §8). The status is written at each step
- [x] Job queue: in-process (`tpt-app-bim-api::clash_queue`). `POST /clash-checks` returns `202 pending`, one worker task runs jobs in order, and clients poll the status. A full queue returns `503 queue_full`. Requeuing after a restart is done (ADR-0013). Not done: a separate worker binary. Spec §14's `tpt-swarm` does not exist at the pin
- [ ] Clash visualization in the viewer (highlight the pairs in the 3D panel)
- [x] Clash tolerance and result detail. The tolerance is applied in the mesh check. Each pair reports `overlap_volume`, the bounding-box overlap computed with the engine's `detect_clashes`. It is approximate, not the mesh intersection volume

### 3.2 BCF issues
- [x] `POST`, `GET` list and `PATCH` for issues under `/projects/{pid}/issues`. Tenant-scoped, with RLS over the issues table
- [x] Validation: title 1 to 200 characters, status from the four spec values, assignee must be a UUID. Tested with fakes and over HTTP on the real database
- [x] Token `sub` must be a UUID, since `created_by` is a uuid column
- [x] Migration 0007: `description` and `bcf_guid`, with a unique index on (project, guid)
- [x] `POST .../issues/import`: one BCF markup document, via tpt-c-bcf. Tests use the engine's own sample. Duplicate guid is `409`
- [x] `GET .../issues/{iid}/bcf`: one issue as a markup document. Tenant-scoped
- [x] Bulk `GET /issues/export` and `.bcfzip` import, via the `zip` crate (MIT, 9.9.0, deflate through flate2). The import is one transaction. Size limits are enforced on bytes read, not on the declared sizes
- [ ] Assignee must exist in a user directory. The directory does not exist yet
- [ ] Comments and viewpoints (BCF topics have them; we store neither yet)
- [ ] BCF issue creation from viewpoints (needs the viewer, Phase 2.3)
- [x] Issue UI: list, create, detail, status transitions (open | in_progress | resolved | closed). `apps/tpt-app-bim-web/src/issues.js`. Checked in headless Chrome against a mock API (create, list, PATCH on status change). Not yet checked against the real server and database. Title and assignee editing are not in the UI

### 3.3 WebSocket sync (ADR-0020)
- [x] WebSocket in `tpt-app-bim-api::sync`, served by hyper. The `tpt-app-bim-sync` scaffold crate is not used. tokio-tungstenite was not added: the framing is small and is tested directly, and it avoids a new dependency tree
- [x] `GET /api/v1/projects/:pid/sync` with auth: the token is offered as the subprotocol `bearer.<token>`, checked before the switch, and the project must be the tenant's
- [x] Channels per project: issue created and updated, model ready, clash completed and failed. Checked end to end against a running server and in the browser check
- [x] Reconnect with backoff (`src/sync.js`), and `resync` when a client falls behind
- [ ] Presence: not built. It needs per-user state and is out of scope for this version
- [ ] Several replicas: each process pushes only to its own clients. A shared broker (for example Postgres LISTEN/NOTIFY) is needed for that

### 3.4 End-to-end
- [x] e2e test: clash → issue → resolve. Handler-level, against fakes (`clash_to_issue_to_resolved_end_to_end`). Issues are not linked to clash checks in storage, so the test checks the steps in sequence plus the tenant boundary
- [ ] e2e test harness in CI

---

## Phase 4 — Hardening (spec weeks 13–16)

Deliverable: perf for large models, security audit, docs, beta release.

### 4.1 Performance
- [ ] Large-model benchmark set
- [ ] Streaming glTF / chunked loading
- [ ] Profiling and WASM size tuning

### 4.2 Security
- [ ] Security audit of auth, tenancy and RLS policies. One read-only review done. No tenant bypass, auth bypass or SQL injection found. Findings:
  - [x] Placeholder JWT secret from the manifest passed validation. Config now refuses `REPLACE*` secrets and issuers
  - [x] `TPT_JWT_ISSUER` was optional, so any token signed with the shared secret was accepted. It is now required
  - [x] The sweep CronJob mounted the app secret, including the JWT secret. It now reads only object store settings, and its secret holds only those keys
  - [x] Parsing ran inline on the single runtime thread, so a large upload could stall `/health`. Upload summary and clash load now run on blocking threads
  - [x] A misconfigured database role could silently disable RLS. The server now refuses to start as a superuser or BYPASSRLS role. It needs the database reachable at startup
  - [x] Connection cap (256), header-read timeout (10 s) and body-read timeout (60 s). Uploads are still buffered whole, which validation needs; memory is bounded by 4 concurrent uploads and the cap (`TPT_MAX_UPLOAD_MB`, default 64). ADR-0022
  - [ ] `assigned_to` accepts any UUID, with no membership check. Needs the user directory
  - [x] Child routes check the project in the path: a model, issue or clash check of another project is `404`. ADR-0022
  - [x] `result_key` is no longer returned in clash responses. Decided: hide it. The stored record keeps it for the results endpoint. The web app does not use it. Noted in docs/api/README.md
  - [x] Pods set `automountServiceAccountToken: false`. A default-deny ingress policy for `tpt-app` admits only the ingress controller on 8080 (assumes namespace `ingress-nginx`). Not applied to a cluster
- [ ] Network policy: MinIO is not covered yet, and egress is unrestricted
  - [ ] Cross-tenant references (`clash_checks.model_*`) are checked in the handler, not by the database
- [x] Dependency review: `cargo deny check` passes (advisories, bans, licenses, sources), run for this change
- [x] Input limits on IFC upload size: 256 MiB cap, 413 above it (1.5). Clash requests are capped by the JSON body limit

### 4.3 Offline / edge (unscheduled in spec — [?] confirm placement)
- [ ] [?] Full `rusqlite` edge schema and local store
- [ ] [?] CRDT delta sync via `tpt-c-sync` when online

### 4.4 Docs and beta
- [x] Complete ADRs in `docs/adr/`. ADR-0011 (clash queue) and ADR-0012 (glTF cache) added for the decisions that had none
- [x] API reference in `docs/api/`. Kept in step with the code: the clash queue (`202`) and `overlap_volume`
- [x] Deployment runbook in `docs/runbook.md`. Written from the manifests; not yet checked against a cluster
- [ ] Beta release tag and notes

---

## Local desktop mode

- [x] Whole app on one desktop: `scripts/local/desktop.ps1` starts a private PostgreSQL 18 cluster (port 5544), runs migrations, starts the server and the web dev server, and prints a test token. `-Stop` shuts it down. See `docs/local-desktop.md`
- [x] Directory blob store (`TPT_BLOB_DIR`, `apps/tpt-app-bim-server/src/blob_dir.rs`) for local use in place of S3. Keys cannot leave the root
- [x] `tpt-app-bim-server dev-token [tenant] [user]` prints a local HS256 test token from `TPT_JWT_SECRET` and `TPT_JWT_ISSUER`
- [x] Verified on this machine: project, IFC upload, glTF, clash check (pending then completed, with overlap volumes), issue. Database and end-to-end tests pass against the local PostgreSQL
- [ ] Migrations do not grant the app role privileges. The desktop script and the test harnesses grant them by hand, and the runbook now lists them (*Database grants*). Still open: a deployment step or a migration that applies them from one setting
- [ ] The local launcher runs PostgreSQL with trust authentication on 127.0.0.1 only. Fine for a desktop, not for a shared host

## Verified in this pass

- [x] `tests/sql/rls.sql` runs as a non-superuser schema owner, as in production. It was failing for that owner (fixtures and `SET ROLE`), so CI, which runs it as a superuser, could not show RLS applied. The fixtures now set the tenant, and the owner is granted the app role
- [x] Full workspace tests pass with the database enabled (`TPT_TEST_DATABASE_URL`, `TPT_TEST_APP_DATABASE_URL`) on PostgreSQL 18.1, including the new requeue test

## Next: from the review

Built in this pass (API and tests; see the ADRs for the decisions)

- [x] Clash approvals (ADR-0016). `PUT`/`GET`/`DELETE .../clash-approvals`, and results carry `approved` and `approval_reason`. Keyed by the element pair, so it survives re-uploads
  - [x] Web app review panel (`src/reviewpanel.js`): run a check between two models, list the pairs, approve with a reason, withdraw. Checked in the browser run
  - [x] Highlight clash pairs in the 3D view. The model's element index maps glTF nodes to element ids (`GET .../models/{mid}/elements`, ADR-0018). "Show in 3D" in the review panel. Checked in the browser run
- [x] Issues keep the view they were raised from (ADR-0017). Optional `viewpoint` on `POST .../issues` (camera, section, selection), shown in the issue detail. A "Raise issue from this view" button in the 3D panel
  - [x] Element ids for picked elements. Solved in the API, without an engine change: the element index (ADR-0018) gives each node its id. A picked element carries its id into an issue's viewpoint. The engine could still write ids in node `extras`; that is optional now
  - [ ] Snapshot image for the viewpoint (a blob write and a larger request)
  - [x] BCF export of the camera as a VisualizationInfo (ADR-0021). Written from the BCF 2.1 layout and checked against the engine's markup reader. Not yet opened in a BCF viewer
  - [ ] BCF selections: need the IFC GlobalId stored with each viewer selection (ADR-0021)
- [x] Model revision diff (ADR-0015). `GET .../models/{base}/diff/{compare}`: added, removed, moved, renamed, by element id
  - [x] Web app view of the diff (review panel). Checked in the browser run
  - [x] Element index and diff results cached in the glTF cache (ADR-0018). Keys are the object keys, and each stored file is never rewritten
- [x] Compliance over declarative rule sets (ADR-0014). `POST .../models/{mid}/compliance`, JSON rule sets with self-tests, example in `docs/rules/example-volume.json`. Replaces the plan to use `tpt-c-ids`: that crate is the identifier factory and does not read IDS
  - [ ] IDS XML import, translating IDS facets to the engine's constraints
  - [x] Rule library (ADR-0019): stored versions, validated on upload, never replaced; run by id. The review panel saves and runs them
  - [ ] Rule library: editing, listing with bodies, and sharing across projects (out of scope for now)
  - [x] Web app view of the report (review panel). Checked in the browser run

Browser checks
- [x] Browser run of the web app against the real server and database: 15 steps, all passing (`scripts/browser-check/run.mjs`). It found a bug, fixed: two uploads of one design share element ids, so the clash check reported each element clashing with its own copy. Such pairs are now skipped, and approving one returned 422

## Tooling and adoption

- [x] `scripts/check.ps1`: runs the CI gates on Windows, in CI's order. Optional tools are skipped with an install hint (`-Strict` fails instead). Passes on this machine
- [x] `.env.example`: every server variable, with defaults and limits checked against `config.rs`
- [x] README: quick start for the desktop script and for the bare server; layout and dev commands corrected (the web app exists; the crates are not scaffolds)
- [x] Pre-commit hook (`scripts/hooks/pre-commit`, enable with `git config core.hooksPath scripts/hooks`): `cargo fmt --check` and the SPDX headers, on staged Rust files
- [x] Dev container (`.devcontainer/`): Rust and Node tooling, a PostgreSQL service with the owner and app roles, and the local blob folder. Written to the documented format and its JSON parsed. Not built or started here, so it is unverified
- [x] `tpt-app-bim-server doctor`: configuration, database role, migrations, app-role grants, blob store writes. One line per check, non-zero exit on failure
- [x] Grants in the migrate step: `TPT_APP_ROLE=<role> tpt-app-bim-server migrate` grants the application tables and the recovery function. Exact tables only, not `schema_migrations`
- [x] Seed command: `tpt-app-bim-server seed` creates a demo project with two models and a finished clash check, through the HTTP handler. Run it with the database and blob store configured
- [x] Browser check as a script (`scripts/browser-check/run.mjs`), no dependencies. Not in CI yet: CI would need Chrome, the database, the server and the web app started together
- [ ] Browser check in CI

## Cross-cutting (ongoing)

- [ ] Every new dependency: license verified manually on crates.io and passes `cargo deny`
- [ ] Every new crate: SPDX header present (checked by script)
- [ ] Every crate added to workspace: workspace-member check passes
- [ ] No Apache-2.0-only dependencies anywhere in the transitive tree
