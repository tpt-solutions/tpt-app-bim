# ADR-0009: Tokens come from Supabase Auth, with a tenant claim added by an auth hook

Status: Accepted (recommended default). Verify the signing scheme before go-live.

## Context
ADR-0006 verifies HS256 tokens but leaves the issuer open. Options were Supabase Auth,
our own token service, or an external identity provider. The issuer also decides
whether we get asymmetric keys later.

## Decision
- Tokens are issued by Supabase Auth. Its historical default is HS256 with a project
  secret (not re-checked for this decision), which is the scheme ADR-0006 verifies. No second token service is needed.
- `tenant_id` is not a standard Supabase claim. It is added with a custom access-token
  hook, which copies the tenant from our own data into the token at sign-in.
- The server sets `TPT_JWT_ISSUER` to the Supabase issuer URL. Tokens without a
  matching `iss` are refused (`tpt-app-bim-auth`, `with_issuer`).
- The HS256 secret is the Supabase project JWT secret, stored in the Kubernetes Secret.

## Consequences
- The hook is not built yet. Until it exists, tokens carry no `tenant_id` and every request is refused, which is safe.
- Before go-live, confirm Supabase's current JWT signing scheme. Newer projects may use
  asymmetric keys, and then ADR-0006 needs a new verifier. This ADR has not checked that.
- If we move off Supabase, the issuer setting changes but the verifier does not, as long as the scheme stays HS256.
