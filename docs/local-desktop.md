# Running everything on one desktop

This runs the whole app on one Windows machine, with no cloud services and no MinIO. It is for
development and demos. It is not a deployment: files live in one folder, and nothing is shared
between machines.

## What runs

| Part | Where | Port |
|---|---|---|
| PostgreSQL 18 | A separate cluster the script creates in `%LOCALAPPDATA%\tpt-app-bim\pgdata` | 5544 |
| API server | `target\debug\tpt-app-bim-server.exe` | 8080 |
| Web app (dev server) | `apps\tpt-app-bim-web`, proxies `/api` to the server | 5180 |
| Uploaded files | `%LOCALAPPDATA%\tpt-app-bim\blobs` | — |
| Logs | `%LOCALAPPDATA%\tpt-app-bim\logs` | — |

The script does not touch a PostgreSQL you already run. It refuses to start if one of its ports
is busy.

## Requirements

- Rust (stable), Node.js 22 or later, and PostgreSQL 18 installed (its `bin` folder holds `initdb`,
  `pg_ctl`, `psql` and `createdb`). If your PostgreSQL is elsewhere, pass `-PgBin`.

## Start

```powershell
.\scripts\local\desktop.ps1
```

The first run builds the server, creates the cluster, runs the migrations, and installs the web
app's packages if needed. It ends by printing a test token, valid for 24 hours.

1. Open http://localhost:5180.
2. Paste the token into the Session box and click Load projects.

Run it again at any time: if it is already running, it prints the token again.

## Stop

```powershell
.\scripts\local\desktop.ps1 -Stop
```

This stops the server, the web dev server, and the PostgreSQL cluster the script started.

## Test without the browser

```powershell
$token = & .\target\debug\tpt-app-bim-server.exe dev-token   # needs TPT_JWT_SECRET and TPT_JWT_ISSUER set
curl.exe -H "Authorization: Bearer $token" http://127.0.0.1:8080/api/v1/projects
```

The script sets those variables for its own processes. To mint a token for another user or
tenant, pass two UUIDs: `dev-token <tenant-uuid> <user-uuid>`, with the same environment variables set.

## How it is configured

The script sets these for the server. They are only in its own process, not in your shell.

| Variable | Value |
|---|---|
| `TPT_DATABASE_URL` | `postgres://tpt_app@127.0.0.1:5544/tpt`, a login role without superuser or BYPASSRLS |
| `TPT_JWT_SECRET` | Created once, in `%LOCALAPPDATA%\tpt-app-bim\jwt-secret.txt` |
| `TPT_JWT_ISSUER` | `http://localhost:5180/local` |
| `TPT_BLOB_DIR` | `%LOCALAPPDATA%\tpt-app-bim\blobs` |
| `TPT_BIND` | `127.0.0.1:8080` |

Migrations do not grant the app role any privileges, so the script grants them after each
migration run. A deployment needs the same grants, listed in the runbook under *Database grants*.

## Limits

- One machine only. Blob files are not shared, and the clash queue lives in the server process.
- PostgreSQL uses trust authentication, and it listens on 127.0.0.1 only.
- The signing secret and test tokens are for local use. Do not reuse them anywhere else.
- Uploads are stored in full, up to 256 MiB each.

## Troubleshooting

- **"port N is already in use".** Pass another port, for example `-PgPort 5600`.
- **The server did not answer /health.** Read `%LOCALAPPDATA%\tpt-app-bim\logs\server.err.log`.
- **Migrations fail after changing code.** Migrations are final once applied. Add a new migration
  instead of editing an applied one.
- **Start over.** Run `-Stop`, then delete `%LOCALAPPDATA%\tpt-app-bim` to remove all local data.
