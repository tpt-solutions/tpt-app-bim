# Deployment runbook

For operators of tpt-app-bim. The design is in `docs/adr/` and the API is in `docs/api/README.md`.
Status: this runbook describes the manifests in `deploy/k8s/`. They have not been applied to a
cluster, and the container image has not been built in CI yet (todo.md, Phases 0.4 and 1.6).

## Components

| Component | What it is | Credentials |
|---|---|---|
| `tpt-app-bim-server` (Deployment) | HTTP API on port 8080. Runs the clash worker in-process. | `tpt_app` database role, object store keys, JWT secret |
| `migrate` (Job) | Runs `tpt-app-bim-server migrate` once per release. | `tpt_owner` database role only |
| `sweep` (CronJob, every 30 min) | Removes stale pending models and their blobs. | `tpt_sweeper` role (BYPASSRLS, ADR-0008) and the object store keys. Not the JWT secret. |
| PostgreSQL | Self-hosted on the private network (ADR-0005). | — |
| S3-compatible object store | Private network, plain HTTP (ADR-0002). | — |

TLS terminates at the ingress or load balancer. The server speaks plain HTTP only.

## Configuration

Set through the ConfigMap and Secret in `deploy/k8s/tpt-app-bim.yaml`.

| Variable | Required | Notes |
|---|---|---|
| `TPT_DATABASE_URL` | Yes, for the server | Must be the `tpt_app` role: not a superuser, not BYPASSRLS. RLS depends on it. |
| `TPT_DATABASE_POOL` | No | Connection pool size. |
| `TPT_JWT_SECRET` | Yes, for the server | At least the minimum length the config checks. Redacted in logs. |
| `TPT_JWT_ISSUER` | Yes, with the other service variables | Tokens with any other `iss` are refused. Placeholders from the manifest are refused at startup. |
| `TPT_S3_ENDPOINT` | Yes, with the other `TPT_S3_*` | `http://` only. |
| `TPT_S3_ACCESS_KEY`, `TPT_S3_SECRET_KEY`, `TPT_S3_BUCKET` | Yes, with the above | Secret key is redacted in logs. |
| `TPT_S3_REGION` | No | Defaults to `us-east-1`. |
| `TPT_BLOB_DIR` | Instead of `TPT_S3_*` | A folder on this machine for uploaded files. For running on one desktop only (see docs/local-desktop.md). Cannot be combined with `TPT_S3_*`. |
| `TPT_BIND` | No | Default `0.0.0.0:8080`. |
| `TPT_MIGRATION_DATABASE_URL` | For `migrate` only | `tpt_owner`. Mounted only by the migration Job. |
| `TPT_SWEEP_DATABASE_URL`, `TPT_SWEEP_GRACE_SECS` | For `sweep` only | The grace period defaults to one hour and cannot go below five minutes. |

The server refuses to start if `TPT_DATABASE_URL` names a superuser or BYPASSRLS role, because RLS would not apply. This check needs the database reachable at startup. If any service variable is missing, the server still starts and answers `/health`. Model and
project routes return `503`. Check the startup line `services: configured` in the logs.

## First deploy and each release

1. Build and push the image. Set the tag in the manifests in place of `REPLACE_TAG`.
2. Run the migration Job and wait for it to complete. Migrations are plain SQL in `migrations/`.
   Each runs in its own transaction, under an advisory lock. A changed applied file is an error,
   so do not edit a migration after it has shipped.
3. Roll out the Deployment. The readiness and liveness probes use `GET /health`.
4. Confirm with `GET /health` through the ingress, then sign in and list projects.

Migrations are forward-only. There is no down migration. To undo a bad release, roll back the
image, and fix the data by writing a new migration.

## Object store and sweeping

Uploads are stored as `pending` rows first, then the blob is written, then the row becomes `ready`.
A failed upload removes its pending row. A crash between steps leaves a pending row. The `sweep`
CronJob removes those rows and their blobs after the grace period, deleting the blob first. A
failure leaves a row that the next run retries.

Run it by hand with `tpt-app-bim-server sweep`, using the sweeper's environment.

## Clash checks

Checks run on a single in-process worker. Queued checks are held in memory, up to 64.

- `POST /clash-checks` returns `202` with `pending`. Clients poll the check until it is `completed`
  or `failed`.
- `503 queue_full` means the queue is full. Retry later.
- **A restart does not lose checks.** At startup the server requeues every check that is still
  `pending` or `running`, for all tenants (ADR-0013). The log says `requeued N unfinished clash
  check(s)`. A check whose model is gone, or that does not fit the queue, is set to `failed` with
  a reason. A check that was running is run again from the start.
- If the log says `could not requeue unfinished clash checks`, the app role probably lacks EXECUTE
  on `recover_unfinished_clash_checks()`. See *Database grants* below. The server still starts.

## Database grants

Migrations create tables and functions but grant the app role nothing. After every migrate
run, the app role (`tpt_app`, or your app role's name) needs:

```sql
GRANT USAGE ON SCHEMA public TO tpt_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO tpt_app;
GRANT EXECUTE ON FUNCTION recover_unfinished_clash_checks() TO tpt_app;
```

Give the migrate command the role name and it makes these grants after the migrations:

```sh
TPT_MIGRATION_DATABASE_URL=... TPT_APP_ROLE=tpt_app tpt-app-bim-server migrate
```

The grants cover the application tables only, not `schema_migrations`. The role name is checked
before it goes into SQL. Run `doctor` afterwards to confirm the grants.

The owner role runs the migrations and must not be the app role (ADR-0005). The owner is not a
superuser and does not have BYPASSRLS, so RLS applies to it too. `tests/sql/rls.sql` checks this
setup.

## Health and logs

- `GET /health` returns `200` when the process is up. It does not check the database or the object store.
- Errors are logged to stderr with a short prefix: `gltf:`, `clash ... failed:`, and similar. Internal
  detail is kept out of responses, which return `"internal"`.

## Common failures

| Symptom | Likely cause |
|---|---|
| `401` on every request | Wrong `TPT_JWT_SECRET`, an `iss` that does not match `TPT_JWT_ISSUER`, or a token without a UUID `sub` or `tenant_id`. |
| `401` with a Supabase token | The project uses asymmetric signing keys, which the HS256 verifier refuses (ADR-0009). |
| `503` on model and project routes | Services not configured. See the startup line. |
| `500` on upload | Object store unreachable, or the database rejected the insert. Check the log line. |
| `422 model_not_in_project` on a clash check | The two models belong to different projects. |

## Not yet defined

- Backups and restore for PostgreSQL and the object store.
- Alerting, dashboards, and log shipping.
- Capacity limits beyond the upload cap (256 MiB) and the clash queue (64).
- Who may run the migration Job and the sweeper.
