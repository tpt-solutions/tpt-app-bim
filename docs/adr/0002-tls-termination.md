# ADR-0002: TLS terminates at the ingress

Status: Accepted

## Context
Every in-process TLS option conflicts with the license policy. `ring` and
`openssl` are banned. rustls's default crypto backend, `aws-lc-rs`, is not
verified against the policy. Bundling `webpki-roots` is MPL-2.0 and banned.

## Decision
The application speaks plain HTTP inside the cluster. TLS terminates at the
ingress or load balancer. Postgres and object storage are reached over a private
network, so no in-process TLS is needed.

## Consequences
- Managed Postgres hosts that require TLS need a private network path or a TLS-capable proxy. Open decision: the Postgres host (see todo.md).
- Revisit if a TLS-capable provider passes `cargo deny`.
