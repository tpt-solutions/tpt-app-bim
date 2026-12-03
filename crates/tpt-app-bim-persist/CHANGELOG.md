# Changelog

All notable changes to `tpt-app-bim-persist` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The crate is not published
(`publish = false`), so changes are listed under Unreleased until the workspace is versioned.

## [Unreleased]

### Added

- Postgres pool (`postgres::pool`) and `Db` repositories for projects, models, issues, rule sets,
  clash checks, clash approvals and the clash queue, all tenant-scoped.
- Object-store client (`ObjectStore`) with put, get and delete against S3-compatible endpoints.
- SigV4 request signing (`sigv4`).
- Migration runner (`migrate`) with embedded SQL, checksums, an advisory lock, and application-role grants.
- Migrations `0001` to `0012`: projects, models, clash checks, issues, row-level security, model status,
  issue BCF data, clash checks between models, clash recovery, clash approvals, issue viewpoints and rule sets.
- Database tests gated on `TPT_TEST_DATABASE_URL` and `TPT_TEST_APP_DATABASE_URL`.
