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
- Clash checks and WebSocket sync are in later phases (todo.md).

## Issues

Issues are coordination items, the core of BCF. Statuses are `open`, `in_progress`, `resolved` and `closed`. Any status may follow any other. Each issue records who created it (`created_by`, the token's `sub`).

### `POST /api/v1/projects/{pid}/issues`
Body: `{"title": "Beam clash", "assigned_to": "<user uuid>"}`. `assigned_to` is optional. The title is trimmed and must be 1 to 200 characters. Returns `201` with the issue, status `open`.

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

The check runs inside the request, on a blocking thread. It returns `201` with the check. Its `status` is `completed`, or the request fails with `500` and the check is recorded as `failed`.

Errors: `422 same_model`, `422 invalid_model_id`, `422 invalid_tolerance`, `422 model_not_in_project`, `400 invalid_body`, and `404` for a model in another tenant's project.

### `GET /api/v1/projects/{pid}/clash-checks` and `GET .../clash-checks/{cid}`
List the project's checks, or fetch one.

### `GET /api/v1/projects/{pid}/clash-checks/{cid}/results`
Returns `200` with `application/json`: `{"pairs": [...]}`. Each pair has `a_element`, `a_name`, `a_category`, `b_element`, `b_name`, `b_category` and `triangle_pairs`. Returns `409 not_completed` until the check has finished.

Not built yet: a job queue. Checks currently run in the request, so a large comparison holds that request open.
