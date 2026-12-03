# Changelog

All notable changes to `tpt-app-bim-wasm` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The crate is not published
(`publish = false`), so changes are listed under Unreleased until the workspace is versioned.

## [Unreleased]

### Added

- `summarize` and `summarize_ifc`: client-side IFC summary (project name and element count) for the browser.
- `IfcSummary` with `projectName` and `elementCount` getters.
- `scripts/build-wasm.sh` build path and the WASM gate in `scripts/check.ps1`.
