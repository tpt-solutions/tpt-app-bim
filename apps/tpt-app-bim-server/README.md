# tpt-app-bim-server

The unified backend binary for tpt-app-bim. It reads its configuration from the environment, serves the
HTTP and WebSocket API from [`tpt-app-bim-api`](../../crates/tpt-app-bim-api), and provides a few
administrative subcommands for deployment and local development.

TLS is not terminated here. The ingress or load balancer does that
([ADR-0002](../../docs/adr/0002-tls-termination.md)).

## Subcommands

With no subcommand, the binary serves HTTP on `TPT_BIND`.

| Command | Purpose |
|---------|---------|
| `tpt-app-bim-server` | Serve the API. Without service variables it answers `/health` only, and model routes return 503. |
| `migrate` | Apply the SQL migrations in [`migrations/`](../../migrations). Uses `TPT_MIGRATION_DATABASE_URL` when set. |
| `sweep` | Delete pending models older than the grace period, with their blobs. Uses `TPT_SWEEP_DATABASE_URL`, a role that bypasses row-level security ([ADR-0008](../../docs/adr/0008-privileged-roles-migrate-and-sweep.md)). |
| `doctor` | Check configuration, database connection and role, migrations, the application role's grants, and that the blob store accepts writes. Prints one line per check and exits non-zero on failure. It never prints the database URL. |
| `seed` | Create a demo project with two models and a finished clash check, through the server's own handler. |
| `dev-token` | Print a test token for local use. Do not use its secret or tokens anywhere else. |

## Configuration

Settings come from environment variables. Services are configured as a group: if any of the core
variables are set, all of them must be.

| Variable | Required | Purpose |
|----------|----------|---------|
| `TPT_BIND` | No | Listen address. Default `0.0.0.0:8080`. |
| `TPT_DATABASE_URL` | With services | Postgres connection string for the application role. |
| `TPT_DATABASE_POOL` | No | Connection pool size. Must be a positive integer. |
| `TPT_JWT_SECRET` | With services | HS256 signing secret, at least 32 bytes. The example placeholder is refused. |
| `TPT_JWT_ISSUER` | With services | Expected `iss` claim. The example placeholder is refused. |
| `TPT_BLOB_DIR` | One of the two blob options | Directory for model files. For running on one machine. |
| `TPT_S3_ENDPOINT` | One of the two blob options | S3-compatible endpoint. Plain `http://` is allowed for local MinIO. |
| `TPT_S3_ACCESS_KEY` | With `TPT_S3_*` | Access key. |
| `TPT_S3_SECRET_KEY` | With `TPT_S3_*` | Secret key. |
| `TPT_S3_BUCKET` | With `TPT_S3_*` | Bucket name. |
| `TPT_S3_REGION` | No | Signing region. Default `us-east-1`. |
| `TPT_MIGRATION_DATABASE_URL` | No | Role that owns the schema, for `migrate` and `doctor`. |
| `TPT_SWEEP_DATABASE_URL` | For `sweep` | Role with BYPASSRLS. |
| `TPT_SWEEP_GRACE_SECS` | No | Age before a pending model is swept. Default 3600. Minimum 300. |

Blob storage is either `TPT_BLOB_DIR` or the `TPT_S3_*` group, not both. Setting both is an error.

Secrets are never printed. Error messages name the variable that is wrong, not its value.

## Running locally

The Windows desktop script starts a private PostgreSQL, the server and the web app, and prints a test
token ([docs/local-desktop.md](../../docs/local-desktop.md)):

```powershell
.\scripts\local\desktop.ps1          # start
.\scripts\local\desktop.ps1 -Stop    # stop
```

On any platform, the server alone:

```sh
cargo run -p tpt-app-bim-server
curl http://127.0.0.1:8080/health
```

With a database and a blob directory:

```sh
export TPT_DATABASE_URL=postgres://...
export TPT_BLOB_DIR=/var/lib/tpt-app-bim/blobs
export TPT_JWT_SECRET=...        # at least 32 random bytes
export TPT_JWT_ISSUER=...
cargo run -p tpt-app-bim-server -- migrate
cargo run -p tpt-app-bim-server -- doctor
cargo run -p tpt-app-bim-server
```

For the full deployment, copy `.env.example` to `.env` and fill it in. The runbook is
[docs/runbook.md](../../docs/runbook.md).

## Deployment

- The image is built from the repository's `Dockerfile`. The Kubernetes manifests are in `deploy/k8s/`
  and have not yet been applied to a cluster.
- Run `migrate` before the first start and after each release. The server does not migrate on start.
- Run `sweep` on a schedule.
- Clash checks run in the server process. Restarting the server requeues unfinished checks
  ([ADR-0013](../../docs/adr/0013-clash-recovery-on-startup.md)). Run a single replica until the queue
  is moved out of process.

## Modules

| Module | Purpose |
|--------|---------|
| `config` | Reads and validates environment variables. |
| `services` | Builds the `Services` implementation from configuration: the Postgres `Db`, the blob store and the JWT validator. |
| `blob_dir` | Directory-backed blob store, for `TPT_BLOB_DIR`. |
| `sweep` | The `sweep` subcommand. |
| `doctor` | The `doctor` subcommand. |
| `seed` | The `seed` subcommand. |
| `e2e` | End-to-end tests against the real router and database. Compiled only for tests. |

## Testing

```sh
cargo test -p tpt-app-bim-server
```

The configuration tests run without any services. Database tests need `TPT_TEST_DATABASE_URL` and
`TPT_TEST_APP_DATABASE_URL`. Point them at a disposable database: the suite drops the `public` schema.

The browser check drives the running app and reports each step:

```sh
TPT_TOKEN=$(cargo run -q -p tpt-app-bim-server -- dev-token) node scripts/browser-check/run.mjs
```

## Dependencies

Internal crates: `tpt-app-bim-api`, `tpt-app-bim-auth`, `tpt-app-bim-persist`, and `tpt-c-ids` from
tpt-construction. External: `hyper`, `hyper-util`, `tokio` and `tokio-postgres`, all `MIT OR Apache-2.0`.

## Licence

Dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
