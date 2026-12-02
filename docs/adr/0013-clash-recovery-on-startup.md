# ADR-0013: Requeue unfinished clash checks at startup

Status: Accepted. Refines ADR-0011, which left requeuing open.

## Context
ADR-0011 keeps clash jobs in memory. A restart drops them, and their checks stay `pending`
or `running` for good. Requeuing means finding those checks across all tenants at startup.
Under row-level security (ADR-0005, migration 0005) the app role sees only its own tenant, so
a plain query cannot find them. The sweeper role has BYPASSRLS (ADR-0008), but giving the app
a privileged path, or the sweeper's credentials, is the wrong trade for this.

## Decision
- Migration `0009_clash_recovery` adds two things, both owned by the schema owner:
  1. A read policy on `projects` that matches only the owner's session
     (`current_user` equals the table owner). It is not a session setting the app can set.
  2. `recover_unfinished_clash_checks()`, a `SECURITY DEFINER` SQL function. It returns the
     id, tenant and project of checks that are `pending` or `running`, and nothing else.
     EXECUTE is revoked from PUBLIC and granted to the app role out of band, as the other
     grants are (see the runbook).
- At startup, after the worker is spawned and before the server listens,
  `requeue_unfinished_clashes` reads each check through its tenant, rebuilds the job as the
  request handler does, and submits it. A check whose model is gone, or that does not fit on
  the queue, is recorded as `failed` with a reason. A failure of the whole step is logged and
  does not stop the server.
- Two replicas that start together may both queue the same check. The run is idempotent,
  since both write the same result document and end in the same state. It is not
  coordinated, so the extra run is accepted.

## Consequences
- Checks survive a restart and run again. Their results are unchanged.
- The schema owner's sessions can now read every project. The app never connects as the
  owner (ADR-0005, ADR-0008), so the app role does not get this read.
- Residual disclosure: the app role, through the function, can learn the ids, tenant ids and
  project ids of unfinished checks in every tenant. It cannot read their contents. This is
  accepted, because the server needs the list to requeue. If it is not acceptable, revoke the
  grant from the app role. Requeuing then stops, and startup logs the error.
- A check that was running when the process died is requeued and runs in full again. Checks
  are not resumable.
- Verified: `tests/sql/rls.sql` runs as a non-superuser owner. It checks that the unset-tenant
  app role sees no checks directly but gets the unfinished ones from the function. Without the
  owner policy, the function returns nothing; that was checked by hand. An end-to-end test
  requeues a seeded check through the app role on a real database.

## Alternatives considered
- Run the requeue as the sweeper role (BYPASSRLS). Rejected: it gives a pod that serves
  requests a second privileged credential, or moves the job into a separate CronJob that cannot
  reach the in-memory queue.
- Mark unfinished checks `failed` at startup, without requeuing. Simpler, but it loses work the
  client asked for.
- A durable queue in Postgres. Still the right next step if backlog or multiple workers become
  a problem. It would replace this path without changing the API.
