-- SPDX-License-Identifier: MIT OR Apache-2.0
-- spec.txt §14: multi-tenancy uses row-level security, not separate databases.
--
-- The application sets the tenant per transaction:
--   SELECT set_config('app.tenant_id', '<tenant uuid>', true);
-- If it is unset, no rows are visible and no writes are allowed.
-- FORCE makes the policies apply to the table owner too. Superusers and
-- roles with BYPASSRLS still skip them, so the app must connect as a plain role.

ALTER TABLE projects ENABLE ROW LEVEL SECURITY;
ALTER TABLE projects FORCE ROW LEVEL SECURITY;

CREATE POLICY projects_tenant ON projects
    USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid);

-- Child tables are visible only when their project is visible. The subquery
-- runs under projects' own policy, so it inherits tenant isolation.
ALTER TABLE models ENABLE ROW LEVEL SECURITY;
ALTER TABLE models FORCE ROW LEVEL SECURITY;
CREATE POLICY models_tenant ON models
    USING (EXISTS (SELECT 1 FROM projects p WHERE p.id = models.project_id))
    WITH CHECK (EXISTS (SELECT 1 FROM projects p WHERE p.id = models.project_id));

ALTER TABLE clash_checks ENABLE ROW LEVEL SECURITY;
ALTER TABLE clash_checks FORCE ROW LEVEL SECURITY;
CREATE POLICY clash_checks_tenant ON clash_checks
    USING (EXISTS (SELECT 1 FROM projects p WHERE p.id = clash_checks.project_id))
    WITH CHECK (EXISTS (SELECT 1 FROM projects p WHERE p.id = clash_checks.project_id));

ALTER TABLE issues ENABLE ROW LEVEL SECURITY;
ALTER TABLE issues FORCE ROW LEVEL SECURITY;
CREATE POLICY issues_tenant ON issues
    USING (EXISTS (SELECT 1 FROM projects p WHERE p.id = issues.project_id))
    WITH CHECK (EXISTS (SELECT 1 FROM projects p WHERE p.id = issues.project_id));
