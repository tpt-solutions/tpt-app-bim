# ADR-0004: HTTP stack is hyper directly, not axum

Status: Accepted (deviates from spec §4; the recommendation was followed, so the deviation stands)

## Context
Spec §4 names axum for HTTP. axum 0.8 depends unconditionally on
`sync_wrapper`, which is Apache-2.0-only. That violates the spec's hard
constraint (§0), and no feature flag removes it. The alternative `sync_wrapper`
0.1 is also Apache-2.0-only, and axum 0.7 depends on it too.

## Decision
Build HTTP directly on `hyper` 1.x and `hyper-util`, both MIT. Routing is a
plain match on method and path. This is a deviation from spec §4 that the spec
author should confirm.

## Consequences
- Routing, extraction and middleware are written by hand until a need justifies more.
- If the author prefers axum, the only route out is an explicit exception to the hard constraint.
