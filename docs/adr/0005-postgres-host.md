# ADR-0005: Postgres runs self-hosted on the private network

Status: Accepted (default; reversible)

## Context
The spec allows RDS, Supabase or self-hosted Postgres. ADR-0002 rules out
in-process TLS, and managed hosts generally require TLS. Connecting to a
managed host would need a TLS-capable proxy or a private link.

## Decision
Phase 1 runs Postgres self-hosted, reachable only on the cluster's private
network, with no TLS in-process. That fits ADR-0002 directly. Managed hosting
is reconsidered once a TLS-terminating proxy or private link is available.

## Consequences
- The app connects as a plain, non-superuser role (migration 0005 requires this for RLS).
- Backups, upgrades and HA are our responsibility until a managed option is chosen.
