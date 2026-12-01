# ADR-0003: serde and proc-macro policy

Status: Accepted (nanojson derive question open)

## Context
The spec bans serde and serde_json because of compile-time cost, and asks for
nanojson payloads with no proc-macros. The spec's example, however, uses
`#[derive(Serialize, Deserialize)]` from nanojson.

## Decision
- `serde` and `serde_json` are banned in `deny.toml`.
- Payloads use nanojson.
- nanojson 0.6 ships `derive` as a proc-macro crate (`nanojson-derive`). Whether to use it or write manual impls is an open decision, tracked in todo.md.

## Consequences
Phase 1 must settle the derive question before payload types are written.
