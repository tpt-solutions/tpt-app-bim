-- SPDX-License-Identifier: MIT OR Apache-2.0
-- ADR-0013: after a restart, clash checks left `pending` or `running` are requeued.
--
-- Finding them means reading every tenant's checks. Under RLS the app role sees only its
-- tenant, so this needs a privileged path. The path is narrow:
--   1. A read policy lets the table owner see all projects. Only the owner's session
--      matches it. The app connects as another role (ADR-0005), so it never matches.
--      The owner's clash checks are visible through clash_checks_tenant, which reads
--      projects.
--   2. recover_unfinished_clash_checks() runs as the owner (SECURITY DEFINER) and returns
--      only the id, tenant and project of unfinished checks. It returns nothing else.
--      EXECUTE is revoked from PUBLIC. The grant to the app role is made out of band, as
--      the other grants are (see tests/sql/rls.sql and docs/runbook.md).
--
-- The policy is named for the owner check, not a session setting, so the app role cannot
-- switch it on. It also applies to the owner's ordinary reads, which the migrations never do.

CREATE POLICY projects_owner_read ON projects
    FOR SELECT
    USING (
        current_user = (
            SELECT pg_get_userbyid(c.relowner)::text
            FROM pg_class c
            WHERE c.oid = 'projects'::regclass
        )
    );

CREATE FUNCTION recover_unfinished_clash_checks()
RETURNS TABLE (clash_id UUID, tenant_uuid UUID, project_uuid UUID)
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = pg_catalog, public
AS $$
    SELECT c.id, p.tenant_id, c.project_id
    FROM clash_checks c
    JOIN projects p ON p.id = c.project_id
    WHERE c.status IN ('pending', 'running')
    ORDER BY c.created_at
$$;

REVOKE ALL ON FUNCTION recover_unfinished_clash_checks() FROM PUBLIC;
