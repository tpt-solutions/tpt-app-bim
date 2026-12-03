# API reference (Phase 1)

Base path: `/api/v1`. Bodies are JSON unless noted. All JSON is parsed strictly: unknown fields and duplicate fields are rejected.

## Authentication

Every route under `/api/v1` needs `Authorization: Bearer <token>`. The token is an HS256 JWT with these claims:

| claim       | required | meaning                                          |
|-------------|----------|--------------------------------------------------|
| `sub`       | yes      | user id                                          |
| `tenant_id` | yes      | tenant UUID; every query is scoped to it         |
| `exp`       | yes      | expiry, Unix seconds                             |
| `iss`       | if configured | must match the server's issuer             |

Tokens are refused with `401 {"error":"unauthorized"}`, and the response never says why.

## Errors

Non-2xx responses have the body `{"error":"<code>"}`. Some add `"detail"`.

| status | code              | when                                                        |
|--------|-------------------|-------------------------------------------------------------|
| 400    | `bad_id`          | a path id is not a UUID                                     |
| 400    | `invalid_body`    | project JSON is malformed or has the wrong fields           |
| 400    | `bad_body`        | the request body could not be read                          |
| 401    | `unauthorized`    | missing, invalid or expired token                           |
| 404    | `not_found`       | unknown route, or the resource is missing **or belongs to another tenant** |
| 405    | `method_not_allowed` | `/health` with a method other than GET                   |
| 409    | `conflict`        | the id already exists                                       |
| 413    | `too_large`       | upload over the cap (default 256 MiB) or JSON over 64 KiB   |
| 422    | `invalid_ifc`     | upload is not a valid IFC file (`detail` says why)          |
| 422    | `invalid_name`    | project name is empty or over 200 characters                |
| 500    | `internal`        | server fault; details are logged, not returned              |
| 503    | `not_configured`  | the server runs without database, storage or JWT config     |

A 404 for another tenant's resource is deliberate: it does not reveal that the id exists.

## Health

### `GET /health`
Public. Returns `200 {"status":"ok"}`.

## Projects

### `POST /api/v1/projects`
Body: `{"name": "Hospital wing"}`. The name is trimmed and must be 1 to 200 characters.

Returns `201`:
```json
{"id":"0190...","name":"Hospital wing","created_at":"2026-12-02 09:00:00+00"}
```

### `GET /api/v1/projects`
Returns `200` with an array of the caller's projects, oldest first.

### `GET /api/v1/projects/{pid}`
Returns `200` with one project, or `404`.

## Models

### `POST /api/v1/projects/{pid}/models`
A model is listed or fetched only after its file is stored. Until then it is pending and invisible. A failed upload leaves nothing behind.

Body: the raw IFC file (STEP, UTF-8). The server checks it parses, stores it in object storage, and records it.
The model is named after the IFC `IfcProject`.

Returns `201`:
```json
{"id":"0190...","project_id":"...","name":"Riverside Office Building","created_at":"..."}
```

Errors: `413`, `422 invalid_ifc`, `404` (unknown project, or another tenant's project).

### `GET /api/v1/projects/{pid}/models`
Returns `200` with the project's models, oldest first. Another tenant gets `[]`.

### `GET /api/v1/projects/{pid}/models/{mid}`
Returns `200` with one model, or `404`.

## Not yet available

- The neutral model is not returned by any endpoint yet. glTF below carries the geometry.
- WebSocket sync is in a later phase (todo.md).

## Issues

Issues are coordination items, the core of BCF. Statuses are `open`, `in_progress`, `resolved` and `closed`. Any status may follow any other. Each issue records who created it (`created_by`, the token's `sub`).

### `POST /api/v1/projects/{pid}/issues`
Body: `{"title": "Beam clash", "assigned_to": "<user uuid>"}`. `assigned_to` is optional. The title is trimmed and must be 1 to 200 characters. Returns `201` with the issue, status `open`.

An optional `viewpoint` keeps the view the issue was raised from (ADR-0017):

```json
{"title": "Door clashes with beam",
 "viewpoint": {"camera": {"target": [1, 2, 0.5], "yaw": 0.8, "pitch": -0.4, "distance": 9},
               "section_height": 2.5,
               "selected": [{"name": "Door D1", "category": "Door"}]}}
```

Every field of the viewpoint is optional. `camera.distance` must be above zero, and all camera numbers must be finite. `selected` holds at most 20 elements, named by name and category, and optionally by `element` (the element id, from the element index below). Unknown fields are refused with `400`. The issue carries the viewpoint as an object in every response, or `null` when it has none. A viewpoint is set only at creation.

### `GET /api/v1/projects/{pid}/issues`
Returns `200` with the project's issues, oldest first.

### `PATCH /api/v1/projects/{pid}/issues/{iid}`
Body: any of `title`, `status`, `assigned_to`. Absent fields are unchanged. `"assigned_to": null` unassigns. Send at least one field, or get `422 empty_patch`. Returns `200` with the updated issue.

Issue errors: `422 invalid_title`, `422 invalid_status`, `422 invalid_assignee` (not a UUID), `422 empty_patch`, and `404` for an issue in another tenant's project.

`assigned_to` is not checked against the users that exist. That check needs a user directory, which is not built yet.

## Token subject

The token's `sub` must be a UUID as well as `tenant_id`. Other tokens get `401`. This matches the uuid columns in the database.

## BCF interchange

One issue is one BCF topic in one markup document (`markup.bcf`, XML). Several topics travel together in a `.bcfzip` container, described below.

### `POST /api/v1/projects/{pid}/issues/import`
Body: a BCF markup document (UTF-8 XML, up to 1 MiB). The topic's title, status and description are taken. The topic guid is kept as `bcf_guid`. Returns `201` with the issue. The importer becomes `created_by`.

Not kept: the topic's author, priority, due date, assignee (BCF assignees are free text, not user ids), comments and viewpoints. A second import of the same guid into one project returns `409 conflict`.

Errors: `422 invalid_bcf` (not XML, or no topic guid), `422 invalid_status` (a status we do not store), `422 invalid_title`, `413 too_large`.

### `GET /api/v1/projects/{pid}/issues/{iid}/bcf`
Returns `200` with `application/xml`: the issue as a BCF markup document. The topic guid is `bcf_guid` if the issue was imported, otherwise the issue id. Comments and viewpoints are empty. Returns `404` for another tenant's issue.

### `GET /api/v1/projects/{pid}/issues/export`
Returns `200` with `application/zip`: a BCF 2.1 container holding `bcf.version` and one `{guid}/markup.bcf` per issue. Comments and viewpoints are empty.

### `POST /api/v1/projects/{pid}/issues/import` with `Content-Type: application/zip`
Reads a container and creates one issue per topic in a single transaction, returning `201` with the new issues. If any topic is refused (a guid already in the project, a guid repeated in the container, an unsupported status, or a bad title), nothing is stored. The container is limited to 16 MiB, 1000 topics, 1 MiB per topic and 64 MiB uncompressed.

## glTF

### `GET /api/v1/projects/{pid}/models/{mid}/gltf`
Returns `200` with `model/gltf+json`: one glTF node per element that has geometry, with the element name, and its category in the node's `extras`. The file is parsed again on each request, from the stored IFC. Nothing is cached yet. The response is `404` for another tenant's model, and `500` if the stored file cannot be read. Such a 500 is logged, not described to the client.

Elements without geometry (for example, many of the sample files) produce no nodes.

## Clash checks

A clash check compares two models of one project. It reports element pairs, one from each model, whose triangles intersect. Pairs within one model are not reported.

### `POST /api/v1/projects/{pid}/clash-checks`
Body: `{"model_a": "<model uuid>", "model_b": "<model uuid>", "tolerance": 0.05}`. `tolerance` is in metres, from 0 to 1, and defaults to 0. Both models must be in this project.

The check is queued and returns `202` with the check, its `status` `pending`. One worker runs queued checks in order, on a blocking thread. Poll `GET ..../clash-checks/{cid}` until `status` is `completed` or `failed`. A failed check is recorded with an `error` and does not change the HTTP response. When the queue is full, the request returns `503 queue_full` and the check is recorded as `failed`.

Errors: `422 same_model`, `422 invalid_model_id`, `422 invalid_tolerance`, `422 model_not_in_project`, `400 invalid_body`, `503 queue_full`, and `404` for a model in another tenant's project.

### `GET /api/v1/projects/{pid}/clash-checks` and `GET .../clash-checks/{cid}`
List the project's checks, or fetch one.

### `GET /api/v1/projects/{pid}/clash-checks/{cid}/results`
Returns `200` with `application/json`: `{"pairs": [...]}`. Each pair has `a_element`, `a_name`, `a_category`, `b_element`, `b_name`, `b_category`, `triangle_pairs` and `overlap_volume`. `overlap_volume` is in cubic metres and approximate: the overlap of the two elements' bounding boxes. Returns `409 not_completed` until the check has finished.

The queue is in memory. A check that is `pending` or `running` when the server stops is requeued at the next start, for every tenant (ADR-0013). Its results are not changed by the rerun.

Clash check responses do not include the internal location of the result document. Fetch the results through the `/results` endpoint.

## Analysis

These run on a blocking thread inside the request. They parse the stored IFC files whole, so they can take a while for large models.

### `POST /api/v1/projects/{pid}/models/{mid}/compliance`
Runs a declarative rule set over one model (ADR-0014). The body is the rule set JSON, at most 256 KiB:

```json
{"meta": {"id": "acme/checks", "version": "1.0.0", "title": "Walls have volume", "source": "convention"},
 "rules": [{"id": "V-01", "title": "Walls have at least 0.5 m3", "category": "Wall",
            "constraint": {"MinQuantity": {"name": "GrossVolume", "min": 0.5}}}],
 "samples": [{"name": "one thin wall", "model": {...a Project...}, "expect_failed": 1}]}
```

`samples` are required. The engine runs them first, and the rules must produce the number of failures each sample declares. A complete example is in [docs/rules/example-volume.json](../rules/example-volume.json).

Returns `200`:
`{"rule_set": {"id", "version", "source"}, "compliant": bool, "passed": n, "failed": n, "failures_truncated": bool, "failures": [{"element", "name", "category", "rule", "reason"}]}`. `failures` holds at most 1000 entries. `failed` is always exact.

Errors: `422 invalid_rule_set` (malformed, no samples, or a sample disagrees, with the reason in `detail`), `413` above 256 KiB, `404` for a model of another tenant or another project.

Constraints are `MinQuantity`, `MaxQuantity`, `RequiredProperty` and `RequiredMaterial`. Regulatory content is not included.

### `GET /api/v1/projects/{pid}/models/{base}/diff/{compare}`
Compares two models of one project by element id (ADR-0015). Returns `200`:
`{"added": n, "removed": n, "moved": n, "renamed": n, "unchanged": n, "changes_truncated": bool, "changes": [{"kind": "added|removed|moved|renamed", "element", "name", "category", "detail"}]}`.

Moved means a bounding-box corner shifted by more than 1 mm. `changes` holds at most 1000 entries per kind. Only elements with geometry are compared. `404` for a model that is not in the project or belongs to another tenant.

## Clash approvals

A reviewer accepts a pair of clashing elements as known (ADR-0016). The approval is keyed by the element pair, so it applies to every check of the project that finds the pair.

### `PUT /api/v1/projects/{pid}/clash-approvals/{a}/{b}`
`a` is the element from model A, `b` from model B. Both are element ids, as in the clash results. Body, optional: `{"reason": "door swing, by design"}`, at most 500 characters. An empty body means no reason.

Returns `201` with the approval when it is new, `200` when it replaces the reason. The approval records the token subject as `approved_by`.

Errors: `422 same_element`, `422 invalid_reason`, `400 invalid_body` (including unknown fields), `400 bad_id`, `404` for a project of another tenant, `401` without a token.

### `GET /api/v1/projects/{pid}/clash-approvals`
Lists the project's approvals, oldest first.

### `DELETE /api/v1/projects/{pid}/clash-approvals/{a}/{b}`
Withdraws an approval. `204`, or `404` if there was none.

### Approved pairs in results
`GET .../clash-checks/{cid}/results` marks each pair with `approved` (bool) and `approval_reason` (string or null). The stored result document does not change. A client that wants to hide approved pairs filters on `approved`.

## Model elements

### `GET /api/v1/projects/{pid}/models/{mid}/elements`
The model's elements in glTF node order (ADR-0018): `[{"index", "element", "name", "category"}, ...]`. Node `index` in the glTF from `.../gltf` is the element with that `index`. The 3D viewer uses this to highlight clash pairs and to record picked elements by id. Only elements with geometry are listed, as in the glTF.

## Rule set library

A project keeps the rule set versions it has stored (ADR-0019). A stored version is validated the same way a compliance run validates a rule set, and is never replaced.

### `POST /api/v1/projects/{pid}/rule-sets`
Body: a declarative rule set (the same JSON as the compliance endpoint, with `samples`). Returns `201` with the stored version: `{"id", "project_id", "rule_set_id", "version", "title", "source", "created_by", "created_at"}`. The `id` is generated, and is what the run endpoint takes.

Errors: `422 invalid_rule_set` (malformed, no samples, a sample disagrees, or `meta.id`/`meta.version` out of range), `409 conflict` if the same `meta.id` and `meta.version` are already stored, `413` above 256 KiB, `404` for another tenant's project.

### `GET /api/v1/projects/{pid}/rule-sets`
The project's versions, newest first, without bodies.

### `POST /api/v1/projects/{pid}/models/{mid}/compliance/{rid}`
Runs a stored version over one model. The report is the same as the inline compliance endpoint's, and names the version it used. `404` if the version is not in this project.

## Live updates

### `GET /api/v1/projects/{pid}/sync` (WebSocket)
Upgrades to a WebSocket that reports changes in one project (ADR-0020). The client offers two subprotocols: `tpt.sync` and `bearer.<token>`. The server checks the token and the project before it switches, and answers with `tpt.sync`. A request without the upgrade headers, or without a valid token, gets `400` or `401`. A project of another tenant gets `404`.

Messages from the server are JSON text:
- `{"type": "hello", "project_id"}` once, when the subscription starts.
- `{"type", "project_id", "id"}` for each change. `type` is `issue.created`, `issue.updated`, `model.ready`, `clash.completed` or `clash.failed`. `id` is the issue, model or clash check.
- `{"type": "resync", "project_id"}` when the client fell behind. Reload what is shown.

The client may send ping (answered with pong) and close. Other frames are ignored. Changes are not stored: a client that reconnects reloads from the API.

Browsers send the token in the subprotocol list, because they cannot set an `Authorization` header on a WebSocket.

## BCF viewpoints

The container export (`GET .../issues/export`) adds a `{topic}/{guid}.bcfv` for each issue raised with a camera. It is a BCF 2.1 `VisualizationInfo` with the camera position, direction and up vector, and the markup refers to it (ADR-0021). Selections are not written. The single-topic export has no viewpoint. The file layout has not been checked in a BCF viewer.
