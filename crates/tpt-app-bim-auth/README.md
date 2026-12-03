# tpt-app-bim-auth

JWT validation for tpt-app-bim. It checks HS256-signed tokens against a shared secret and returns the
claims the service needs. Claims are read with [nanojson](https://crates.io/crates/nanojson), so the
crate has no `serde` and no procedural macros
([ADR-0003](../../docs/adr/0003-serde-and-proc-macro-policy.md)).

This crate only verifies tokens. It does not issue them, and it does not manage users or sessions.

## Status

Phase 1 verifies HS256 tokens signed with a shared secret ([ADR-0006](../../docs/adr/0006-jwt-hs256-phase-1.md)).
The issuer is expected to be Supabase Auth ([ADR-0009](../../docs/adr/0009-jwt-issuer-supabase-auth.md)),
and the `iss` claim is checked when an issuer is configured. Who signs the tokens, and how the secret is
managed, is still open (see [todo.md](../../todo.md)).

## What it provides

| Item | Purpose |
|------|---------|
| `Validator` | Holds the secret and optional issuer. `Validator::new(secret)`, `with_issuer(iss)`, `verify(token, now)`. |
| `Claims` | `sub` (user id), `tenant_id`, `exp` (Unix seconds) and optional `iss`. |
| `AuthError` | Why a token was rejected: `Malformed`, `UnsupportedAlg`, `BadSignature`, `Expired`, `MissingClaim(name)` or `WrongIssuer`. |
| `sign_hs256` | Signs a JSON payload. Used by the server's `dev-token` command and by tests. |
| `b64url_encode`, `b64url_decode` | Base64url helpers for JWT segments. |
| `MAX_TOKEN_LEN` | Largest token accepted: 8 KiB. Larger input is refused before it is decoded. |

## Verification order

`Validator::verify` applies these checks in order and stops at the first failure:

1. Token shape and length (at most 8 KiB), and valid base64url and JSON in each segment.
2. Header `alg` must be exactly `HS256`. `none` and every other algorithm are rejected.
3. HMAC-SHA256 signature, compared in constant time.
4. `exp` against the `now` value supplied by the caller.
5. Required claims (`sub`, `tenant_id`, `exp`) and, if an issuer is configured, a matching `iss`.

The HTTP layer always answers a failure with the same `401 {"error":"unauthorized"}`, so the response
does not reveal which check failed.

## Usage

```rust,ignore
use std::time::{SystemTime, UNIX_EPOCH};
use tpt_app_bim_auth::Validator;

let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();

let validator = Validator::new(secret.as_bytes())
    .with_issuer("https://auth.example.com/auth/v1");

let claims = validator.verify(token, now)?;
println!("user {} in tenant {}", claims.sub, claims.tenant_id);
```

Pass `now` in rather than reading the clock inside the crate. Tests can then check expiry at fixed
times.

## Dependencies

- `hmac` and `sha2` for HMAC-SHA256
- `nanojson` for the JSON in the header and payload

All are `MIT OR Apache-2.0` ([ADR-0001](../../docs/adr/0001-dual-license-and-dependency-policy.md)).

## Security notes

- The secret must be at least 32 bytes in production. The server refuses the placeholder value from its
  example configuration, and it refuses a short `TPT_JWT_SECRET`.
- `alg` is checked against an allow-list of one. The `none` algorithm can never pass.
- The signature comparison is constant time.

## Testing

```sh
cargo test -p tpt-app-bim-auth
```

The unit tests in `src/lib.rs` cover accepted and rejected tokens, including the `none` algorithm.

## Licence

Dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
