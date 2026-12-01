# ADR-0001: Dual license and dependency policy

Status: Accepted

## Context
tpt-app-bim is distributed under MIT OR Apache-2.0. Apache-2.0-only and copyleft
dependencies would make that choice invalid for consumers.

## Decision
- Output license is `MIT OR Apache-2.0`, with `LICENSE-MIT` and `LICENSE-APACHE` at the root.
- Dependencies must be MIT, Apache-2.0 (only when dual-licensed as `MIT OR Apache-2.0`), BSD-2/3, ISC, Zlib, Unicode, or CC0.
- Apache-2.0 as a sole license is banned. MPL, GPL and LGPL are banned.
- `cargo deny check` enforces this in CI (`deny.toml`).

## Consequences
Some ecosystem crates are excluded. See ADR-0004 for one example.
