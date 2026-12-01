# ADR-0006: JWT validation uses HS256 with a shared secret in Phase 1

Status: Accepted (default; the issuer is still open)

## Context
Token issuance is undecided: Supabase Auth, our own issuer, or an external IdP.
Asymmetric verification needs key distribution that depends on that choice.

## Decision
- `tpt-app-bim-auth` verifies HS256 tokens only. Any other `alg`, including `none`, is rejected.
- The secret comes from a Kubernetes Secret. Required claims: `sub`, `tenant_id`, `exp`. `iss` is checked when configured.
- Verification is in-house on `hmac`/`sha2`, with nanojson claims (ADR-0003). This avoids serde in our code.

## Consequences
- Switching to asymmetric keys (EdDSA or RS256) needs a new ADR and a verifier change, once the issuer is chosen.
- The shared secret must be rotated carefully, since every verifier holds it.
