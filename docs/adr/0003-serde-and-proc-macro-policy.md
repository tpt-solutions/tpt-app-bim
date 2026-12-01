# ADR-0003: serde and proc-macro policy

Status: Accepted

## Context
The spec prefers no serde (compile-time cost) and no proc-macros for payloads,
and it shows a nanojson example that uses derives. tpt-construction's engine
crates depend on serde, serde_json and uuid, so serde enters the tree as soon
as the engine is consumed.

## Decision
- serde and serde_json may appear **transitively**, through tpt-construction. This follows the accepted recommendation (todo.md, Decisions Log).
- Our own code does not use serde. Payloads and claims use nanojson, with hand-written impls.
- nanojson's `derive` feature is off (`default-features = false`). Derives are proc-macros, which the spec bans for payloads.
- `deny.toml` does not ban serde, because the policy above permits it.
- `sqlx` is banned (pulls webpki-roots or openssl).

## Consequences
- Any new crate that uses serde directly in our code needs a new ADR.
- jsonwebtoken is not used, because its claims API requires serde in our code. The HS256 verifier is in `tpt-app-bim-auth`.
