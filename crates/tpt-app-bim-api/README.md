# tpt-app-bim-api

HTTP gateway for tpt-app-bim, built directly on [hyper](https://crates.io/crates/hyper)
(see [ADR-0004](../../docs/adr/0004-http-stack-hyper-not-axum.md)). It holds the routes, request
handlers, JSON payloads and the in-process workers for model and clash processing. It owns no
storage: the handlers call traits in [`store`](src/store.rs), and adapters in
[`tpt-app-bim-persist`](../tpt-app-bim-persist) implement them.

All domain work (IFC parsing, clash geometry, BCF, glTF export) is delegated to the
`tpt-c-*` crates of [tpt-construction](https://github.com/tpt-solutions/tpt-construction).
This crate only adapts them to HTTP and to the application's storage model.

## Status

Phase 3 is implemented: projects, models, clash checks and approvals, issues with BCF import and
export, compliance by rule sets, model diff, glTF export for the viewer, and live change
notifications over WebSocket. The `sync` module is live; the separate `tpt-app-bim-sync` crate is
still a scaffold. See [CHANGELOG.md](CHANGELOG.md) for what changed and [todo.md](../../todo.md)
for the plan.

## What it provides

| Module        | Purpose |
|---------------|---------|
| `handler`     | `handle(services, request)`: routing, authentication, validation, responses. Entry point for the server. |
| `store`       | Repository and blob-store traits (`ProjectRepo`, `ModelRepo`, `IssueRepo`, `RuleSetRepo`, `ApprovalRepo`, `ClashRepo`, `BlobStore`) and their record types. |
| `payload`     | Strict JSON parsing and serialization with [nanojson](https://crates.io/crates/nanojson). Unknown and duplicate fields are rejected. |
| `ifc`         | Parses and summarizes an uploaded IFC file. |
| `clash`       | Clash detection between two models, and the result document format. |
| `clash_queue` | Bounded in-process queue and worker for clash checks, plus recovery of unfinished checks at startup. |
| `analysis`    | Rule-set validation, compliance reports, and element-by-element model diff. |
| `gltf`        | glTF export with an in-memory cache (`GltfCache`) and an element index for the viewer. |
| `bcf`         | BCF 2.1 topic export and import, including viewpoints and `.bcfzip` containers. |
| `sync`        | WebSocket upgrade and framing for per-project change notifications. |

The main public items are re-exported from `lib.rs`: `handle`, `Services`, `Unconfigured`,
`DEFAULT_MAX_UPLOAD_BYTES`, `ClashJob`, `ClashQueue`, `run_worker` and `requeue_unfinished_clashes`.

## Routes

Base path `/api/v1`. Every route except `/health` requires `Authorization: Bearer <token>`.
Responses are JSON; non-2xx responses have the form `{"error":"<code>"}`.

| Method | Path | Purpose |
|--------|------|---------|
| GET    | `/health` | Liveness. No authentication. |
| POST   | `/api/v1/projects` | Create a project. |
| GET    | `/api/v1/projects` | List projects for the caller's tenant. |
| GET    | `/api/v1/projects/{pid}` | Get one project. |
| POST   | `/api/v1/projects/{pid}/models` | Upload an IFC model. |
| GET    | `/api/v1/projects/{pid}/models` | List models. |
| GET    | `/api/v1/projects/{pid}/models/{mid}` | Get one model. |
| GET    | `/api/v1/projects/{pid}/models/{mid}/elements` | Element index for the viewer. |
| GET    | `/api/v1/projects/{pid}/models/{mid}/gltf` | glTF for the viewer. |
| POST   | `/api/v1/projects/{pid}/issues` | Create a BCF-style issue, with optional viewpoint. |
| GET    | `/api/v1/projects/{pid}/issues` | List issues. |
| PATCH  | `/api/v1/projects/{pid}/issues/{iid}` | Update an issue (status, title, and similar). |
| POST   | `/api/v1/projects/{pid}/issues/import` | Import a BCF file or container. |
| GET    | `/api/v1/projects/{pid}/issues/export` | Export all issues as a BCF container. |
| GET    | `/api/v1/projects/{pid}/issues/{iid}/bcf` | Export one issue as BCF. |
| POST   | `/api/v1/projects/{pid}/rule-sets` | Create a rule set (declarative compliance rules). |
| GET    | `/api/v1/projects/{pid}/rule-sets` | List rule sets. |
| POST   | `/api/v1/projects/{pid}/models/{mid}/compliance` | Check a model against a rule set in the body. |
| POST   | `/api/v1/projects/{pid}/models/{mid}/compliance/{rid}` | Check a model against a stored rule set. |
| GET    | `/api/v1/projects/{pid}/models/{base}/diff/{compare}` | Diff two models by element id. |
| POST   | `/api/v1/projects/{pid}/clash-checks` | Start a clash check between two models. |
| GET    | `/api/v1/projects/{pid}/clash-checks` | List clash checks. |
| GET    | `/api/v1/projects/{pid}/clash-checks/{cid}` | Get one clash check. |
| GET    | `/api/v1/projects/{pid}/clash-checks/{cid}/results` | Clash results. |
| GET    | `/api/v1/projects/{pid}/clash-approvals` | List approvals for clash pairs. |
| PUT    | `/api/v1/projects/{pid}/clash-approvals/{a}/{b}` | Approve a pair of elements. |
| DELETE | `/api/v1/projects/{pid}/clash-approvals/{a}/{b}` | Remove an approval. |
| GET    | `/api/v1/projects/{pid}/sync` | WebSocket upgrade for live change messages. |

Unmatched routes return `404 {"error":"not_found"}`. When no services are configured, model and
project routes return 503 and `/health` still answers.

## Limits

These constants are part of the public API and can be imported by callers.

| Constant | Value | Applies to |
|----------|-------|------------|
| `DEFAULT_MAX_UPLOAD_BYTES` | 256 MiB | IFC uploads |
| `MAX_JSON_BODY_BYTES` | 64 KiB | JSON request bodies |
| `MAX_BCF_BYTES` | 1 MiB | BCF file import |
| `MAX_CONTAINER_BYTES` | 16 MiB | `.bcfzip` container import |
| `MAX_TOPICS` | 1000 | Topics in one BCF container |
| `MAX_RULE_SET_BYTES` | 256 KiB | Rule-set documents |
| `MAX_LISTED_FAILURES` / `MAX_LISTED_CHANGES` | 1000 | Failures and changes returned in one report |
| `MAX_ISSUE_TITLE_CHARS` | 200 | Issue titles |
| `MAX_PROJECT_NAME_CHARS` | 200 | Project names |
| `MAX_APPROVAL_REASON_CHARS` | 500 | Approval reasons |
| `MAX_CLASH_TOLERANCE_M` | 1.0 m | Clash tolerance |
| `DIFF_TOLERANCE_M` | 0.001 m | Diff tolerance for geometry comparison |
| `MAX_VIEWPOINT_SELECTION` | 20 | Selected elements in one viewpoint |
| `CHANNEL_CAPACITY` | 256 | Buffered change messages per WebSocket client |
| `MAX_FRAME_BYTES` | 64 KiB | WebSocket frame size |

Issue statuses are `open`, `in_progress`, `resolved` and `closed`.

## Usage

The crate is used by `tpt-app-bim-server`. A minimal embedding looks like this:

```rust,ignore
use tpt_app_bim_api::{handle, Services};

// `svc` implements `Services`, which gives the handler its repositories and blob store.
let response = handle(Some(&svc), request).await;
```

Pass `None` for `services` to run without a database. Health checks still succeed and model routes
return 503.

## Design notes

- **No storage here.** Anything that talks to Postgres or object storage goes through the traits in
  `store`. The handlers can be tested with in-memory fakes; see `tests/handler.rs`.
- **Tenant isolation.** The tenant comes from the verified token, never from the request body or path.
  The database enforces row-level security as well ([ADR-0008](../../docs/adr/0008-privileged-roles-migrate-and-sweep.md)).
- **Strict input.** JSON parsing rejects unknown and duplicate fields. Ids are checked as UUIDs
  before any lookup.
- **Clash checks run in-process.** The queue lives in the server process
  ([ADR-0011](../../docs/adr/0011-clash-checks-in-process-queue.md)). Unfinished checks are requeued at
  startup ([ADR-0013](../../docs/adr/0013-clash-recovery-on-startup.md)).
- **Live updates are notifications only.** Messages carry the kind, project and id of a change, not the
  data. Clients reload what they show ([ADR-0020](../../docs/adr/0020-live-updates-over-websocket.md)).

## Related decisions

- [ADR-0004](../../docs/adr/0004-http-stack-hyper-not-axum.md): hyper instead of axum
- [ADR-0012](../../docs/adr/0012-gltf-cache.md): glTF cache
- [ADR-0014](../../docs/adr/0014-compliance-by-declarative-rules.md): compliance by declarative rules
- [ADR-0015](../../docs/adr/0015-model-diff-by-element-id.md): model diff by element id
- [ADR-0016](../../docs/adr/0016-clash-approvals-by-element-pair.md): clash approvals by element pair
- [ADR-0017](../../docs/adr/0017-issue-viewpoints.md): issue viewpoints
- [ADR-0018](../../docs/adr/0018-element-index-for-the-viewer.md): element index for the viewer
- [ADR-0019](../../docs/adr/0019-rule-set-library.md): rule-set library
- [ADR-0021](../../docs/adr/0021-bcf-viewpoint-export.md): BCF viewpoint export

The full API reference for clients is in [docs/api/README.md](../../docs/api/README.md).

## Testing

```sh
cargo test -p tpt-app-bim-api
```

Unit tests sit beside each module. `tests/handler.rs` drives the router end to end against fakes, and
`tests/fixtures/` holds sample IFC and BCF inputs.

## Licence

Dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
