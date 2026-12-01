# ADR-0008: Privileged roles for migrations and the sweeper

Status: Accepted

## Context
Two maintenance jobs need more than the app role:
- Migrations change the schema, so they need the schema owner.
- The sweeper removes stale pending models across all tenants. Row-level security
  filters by tenant, so it cannot see other tenants' rows as the app role.

The app role must stay a plain role with no ownership and no BYPASSRLS, so RLS applies
to every request.

## Decision
- `migrate` runs with `TPT_MIGRATION_DATABASE_URL`, the schema owner's role. It is used only by the migration Job.
- `sweep` runs with `TPT_SWEEP_DATABASE_URL`, a dedicated role with `BYPASSRLS` and
  `SELECT, DELETE` on `models`. It is used only by the sweep CronJob. It never serves HTTP.
- The app role gets `SELECT, INSERT, UPDATE, DELETE` and nothing else. It is not the owner.
- The sweep deletes only rows with `status = 'pending'` and older than the grace period.
  A ready model cannot be removed by it, even with BYPASSRLS, because the queries filter on status.

## Consequences
- Operators create the owner and sweeper roles out of band. Migrations do not create roles except the test-only `tpt_app_test` (`tests/`).
- Keep the sweeper's credentials out of the app pods, as the migration credentials are.
- BYPASSRLS is a broad privilege. Anything holding the sweeper's URL can read all tenants' models, so guard it like the owner's URL.
