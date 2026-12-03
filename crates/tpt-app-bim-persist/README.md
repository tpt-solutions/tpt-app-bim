# tpt-app-bim-persist

Persistence adapters for tpt-app-bim. It provides the Postgres repositories, the S3-compatible object
store client, the SigV4 request signer behind it, and the migration runner. It implements the traits
that [`tpt-app-bim-api`](../tpt-app-bim-api) defines in its `store` module, so the HTTP layer never
depends on a database driver.

## Status

Postgres and S3-compatible object storage are implemented. SQLite is not: the spec mentions it as an
option, but no adapter exists. The Postgres adapter does not use TLS. TLS ends at the ingress
([ADR-0002](../../docs/adr/0002-tls-termination.md)), and the driver is kept without TLS features so
no OpenSSL or MPL-licensed roots enter the build ([ADR-0005](../../docs/adr/0005-postgres-host.md)).

## What it provides

| Module          | Purpose |
|-----------------|---------|
| `postgres`      | `pool()` builds a `deadpool-postgres` pool. `Db` implements the repository traits for projects, models, issues, rule sets, clash checks, clash approvals and the clash queue. Every query is scoped to a tenant, and the app role is subject to row-level security. |
| `object_store`  | `ObjectStore` with `put`, `get` and `delete` against an S3-compatible endpoint. |
| `sigv4`         | AWS Signature Version 4 signing (`sign`, `Credentials`, `SignRequest`), plus `uri_encode` and `sha256_hex`. |
| `migrate`       | `MIGRATIONS` holds the SQL files, compiled in with `include_str!`. The runner applies them in order, records a checksum for each, and takes an advisory lock so two processes cannot migrate at once. `app_role_grants` builds the grants for the application role. |

## Schema

The schema lives in [`migrations/`](../../migrations) as plain SQL, from `0001_projects.sql` to
`0012_rule_sets.sql`. The server applies it with `tpt-app-bim-server migrate`. Row-level security
policies are in `0005_row_level_security.sql`, and the privileged roles needed for migration and the
sweep are described in [ADR-0008](../../docs/adr/0008-privileged-roles-migrate-and-sweep.md).

Tables cover projects, models, clash checks and their results, issues (with BCF data and viewpoints),
clash approvals and rule sets.

## Usage

```rust,ignore
use tpt_app_bim_persist::{migrate::MIGRATIONS, postgres};

// `config` is a tokio-postgres configuration built from TPT_DATABASE_URL.
let pool = postgres::pool(config, 8)?;
let db = postgres::Db::new(pool);
// `db` is passed to the API as its repositories.
```

Blob storage is configured separately. With `TPT_BLOB_DIR` the server keeps files on disk and this
crate is not used for blobs. With `TPT_S3_*` it uses `object_store`.

## Object store

- Requests are signed with SigV4 for the configured region. The default region is `us-east-1`.
- Payloads are hashed with SHA-256 and the hash is sent with the request.
- Bucket and key names are encoded with `uri_encode`, so they cannot change the request path.
- Timestamps come from `amz_date`, which formats Unix seconds in the format SigV4 expects.

## Migrations

- Each migration is identified by its version name, such as `0004_issues`.
- Applied versions are checked against their checksums. A changed migration file is an error, not a
  silent re-run.
- The runner takes a session advisory lock before it starts, so concurrent deployments wait instead of
  racing.
- `TPT_MIGRATION_DATABASE_URL` is used for migrations, with a role that owns the schema. The application
  role never runs them.

## Testing

Database tests run only when `TPT_TEST_DATABASE_URL` and `TPT_TEST_APP_DATABASE_URL` are set. Point them
at a disposable database: the suite drops the `public` schema.

```sh
TPT_TEST_DATABASE_URL=... TPT_TEST_APP_DATABASE_URL=... cargo test -p tpt-app-bim-persist
```

Without those variables, the tests that need Postgres are skipped and the signing, checksum and
configuration tests still run. `tests/` covers migrations, the object store, Postgres repositories and
the sweep.

## Dependencies

`tokio-postgres` and `deadpool-postgres` for Postgres, `hyper` and `hyper-util` for the object-store
HTTP client, and `hmac` and `sha2` for signing. The Postgres driver is `MIT OR Apache-2.0`. The build
has no TLS feature enabled ([ADR-0001](../../docs/adr/0001-dual-license-and-dependency-policy.md)).

## Licence

Dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
