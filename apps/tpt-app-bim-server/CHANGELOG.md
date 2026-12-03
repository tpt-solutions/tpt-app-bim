# Changelog

All notable changes to `tpt-app-bim-server` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The crate is not published
(`publish = false`), so changes are listed under Unreleased until the workspace is versioned.

## [Unreleased]

### Added

- HTTP server on `TPT_BIND`, serving `tpt-app-bim-api`. `/health` answers without services configured.
- Environment configuration with validation. Refuses placeholder secrets and issuers, short JWT secrets,
  and a blob store set as both directory and S3.
- Blob storage: directory (`TPT_BLOB_DIR`) or S3-compatible (`TPT_S3_*`).
- `migrate` subcommand, using `TPT_MIGRATION_DATABASE_URL` when set.
- `sweep` subcommand, with `TPT_SWEEP_GRACE_SECS` (default 3600, minimum 300).
- `doctor` subcommand: configuration, database, migrations, grants and blob write checks.
- `seed` subcommand: demo project with two models and a finished clash check.
- `dev-token` subcommand for local testing.
- Clash-check recovery on startup.
- End-to-end tests and a Windows local desktop setup (`scripts/local/desktop.ps1`).
