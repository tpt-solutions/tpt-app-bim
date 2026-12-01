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
crates/tpt-app-bim-api      HTTP gateway (hyper)
crates/tpt-app-bim-sync     WebSocket server (scaffold)
crates/tpt-app-bim-persist  Postgres / SQLite adapters (scaffold)
crates/tpt-app-bim-auth     JWT validation (scaffold)
crates/tpt-app-bim-wasm     WASM bindings (scaffold)
apps/tpt-app-bim-server     Unified backend binary
apps/tpt-app-bim-web        TypeScript frontend (Phase 2, not yet created)
```

The full design is in [spec.txt](spec.txt). The work plan is in [todo.md](todo.md).

## Development

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo doc --workspace --no-deps
cargo deny check
./scripts/check-spdx-headers.sh
./scripts/check-workspace-members.sh
```

Run the server (default bind `0.0.0.0:8080`, override with `TPT_BIND`):

```sh
cargo run -p tpt-app-bim-server
curl http://127.0.0.1:8080/health
```

Windows: git must not convert line endings. `.gitattributes` forces LF.
