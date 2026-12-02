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

## Signing scheme check (Phase 1.3, researched)

Checked against Supabase's public docs (2026-12-02):

- Supabase has two schemes. The legacy one signs with a shared JWT secret (HS256). The newer
  "JWT signing keys" scheme signs with an asymmetric private key, and the public key is published
  as a JWKS. Supabase says existing secrets can be migrated, and both schemes can run side by side.
  Sources: <https://supabase.com/docs/guides/auth/signing-keys>,
  <https://supabase.com/changelog/29289-supabase-auth-asymmetric-keys-support-in-2025>,
  <https://supabase.com/docs/guides/auth/jwts>
- Sources disagree on the default algorithm for new asymmetric keys (RS256 in the changelog,
  ES256 in a third-party post and the self-hosting guide). The dashboard shows the real one.
- Supabase says it no longer lets you rotate the legacy secret, and it discourages verifying
  shared-secret tokens locally. Its recommended path is to verify with the Auth server.

**Consequence.** A project on the new scheme issues tokens that ADR-0006's HS256-only verifier
refuses. Nothing in this repo has been checked against a live project, so the actual scheme
is still unknown.

**Constraint on any fix.** The verifier must not fetch a JWKS over HTTPS. The project has no
in-process TLS client (ADR-0002). The public key has to be supplied in configuration, for example as
PEM or JWK in a Secret. That keeps the fetch out of the process.

**Open decision (owner).** Confirm the project's signing key type in the Supabase dashboard. If it
is asymmetric, add a second verifier (ES256 or RS256 with a configured public key) next to HS256.
Its crate must pass `cargo deny` and be MIT or Apache-2.0 only. Until then, an asymmetric project
is refused, which is safe.
