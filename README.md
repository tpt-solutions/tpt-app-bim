# tpt-app-bim

Application shell for BIM operations. It exposes HTTP and WebSocket APIs and a
TypeScript/WASM frontend over domain logic from the `tpt-construction` engine
crates. This repository contains no domain logic of its own.

## License

Dual-licensed under either of

- MIT license ([LICENSE-MIT](LICENSE-MIT))
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

at your option. Copyright TPT Solutions.

## Dependency policy

No Apache-2.0-only dependencies anywhere in the transitive tree. Dual-licensed
`MIT OR Apache-2.0` crates are allowed. MPL, GPL and LGPL are banned. Enforced
by `cargo deny check` on every CI run. See [deny.toml](deny.toml) and
[docs/adr/](docs/adr/).

## Layout

```
crates/tpt-app-bim-api      HTTP handlers, payloads, clash queue (hyper)
crates/tpt-app-bim-persist  Postgres and S3-style object store adapters
crates/tpt-app-bim-auth     JWT (HS256) verification
crates/tpt-app-bim-wasm     WASM bindings (IFC summary in the browser)
crates/tpt-app-bim-sync     WebSocket sync (scaffold, Phase 3.3)
apps/tpt-app-bim-server     Backend binary: serve, migrate, sweep, dev-token
apps/tpt-app-bim-web        Frontend (Vite, SolidJS, WebGL2 viewer)
migrations/                 Plain SQL, applied by `tpt-app-bim-server migrate`
deploy/k8s/                 Kubernetes manifests (not yet applied to a cluster)
```

The full design is in [spec.txt](spec.txt). The work plan is in [todo.md](todo.md).
The architecture decisions are in [docs/adr/](docs/adr/).

## Quick start

Windows, one command. It starts a private PostgreSQL, the server and the web app, and
prints a test token. Needs PostgreSQL 18 and Rust. See [docs/local-desktop.md](docs/local-desktop.md).

```powershell
.\scripts\local\desktop.ps1          # start everything
.\scripts\local\desktop.ps1 -Stop    # stop everything
```

Any platform, the server alone (no database, `/health` only):

```sh
cargo run -p tpt-app-bim-server
curl http://127.0.0.1:8080/health
```

For a full deployment, copy [.env.example](.env.example) to `.env` and fill it in.
Runbook: [docs/runbook.md](docs/runbook.md). API reference: [docs/api/README.md](docs/api/README.md).

## Development

Before you push, run the same gates as CI:

```powershell
.\scripts\check.ps1              # Windows: fmt, clippy, tests, WASM, docs, deny, scripts
.\scripts\check.ps1 -Fix -Strict # format first; fail if an optional tool is missing
```

Or step by step (any platform):

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo deny check
./scripts/check-spdx-headers.sh
./scripts/check-workspace-members.sh
```

Database tests run only when `TPT_TEST_DATABASE_URL` and `TPT_TEST_APP_DATABASE_URL` are set.
Point them at a disposable database. The suite drops the `public` schema.

Windows: git must not convert line endings. `.gitattributes` forces LF.
