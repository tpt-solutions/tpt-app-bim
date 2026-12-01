-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Runs after all migrations. Creates fixtures as the superuser, then checks
-- isolation as the non-superuser role tpt_app, which RLS applies to.
\set ON_ERROR_STOP on

-- Roles are cluster-wide and may already exist with grants elsewhere, so never drop them.
DO $$ BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'tpt_app') THEN
        CREATE ROLE tpt_app NOLOGIN;
    END IF;
END $$;
GRANT SELECT, INSERT, UPDATE, DELETE ON projects, models, clash_checks, issues TO tpt_app;

INSERT INTO projects (id, name, tenant_id) VALUES
    ('00000000-0000-0000-0000-00000000000a', 'T1 project', '00000000-0000-0000-0000-000000000001'),
    ('00000000-0000-0000-0000-00000000000b', 'T2 project', '00000000-0000-0000-0000-000000000002');

SET ROLE tpt_app;

DO $$
DECLARE n INT;
BEGIN
    -- 1. No tenant set: nothing visible.
    PERFORM set_config('app.tenant_id', '', true);
    SELECT count(*) INTO n FROM projects;
    IF n <> 0 THEN RAISE EXCEPTION 'unset tenant sees % projects, expected 0', n; END IF;

    -- 2. Tenant 1 sees only its own project.
    PERFORM set_config('app.tenant_id', '00000000-0000-0000-0000-000000000001', true);
    SELECT count(*) INTO n FROM projects;
    IF n <> 1 THEN RAISE EXCEPTION 'tenant 1 sees % projects, expected 1', n; END IF;

    -- 3. Tenant 1 can write under its own project.
    INSERT INTO models (id, project_id, name, object_key)
    VALUES ('00000000-0000-0000-0000-0000000000a1', '00000000-0000-0000-0000-00000000000a', 'm1', 'k1');

    -- 4. Tenant 1 cannot write under tenant 2's project.
    BEGIN
        INSERT INTO models (id, project_id, name, object_key)
        VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-00000000000b', 'x', 'k');
        RAISE EXCEPTION 'cross-tenant insert was allowed';
    EXCEPTION WHEN insufficient_privilege THEN
        NULL; -- RLS violation (SQLSTATE 42501) is the expected outcome
    END;

    -- 5. Tenant 1 cannot read tenant 2's models.
    SELECT count(*) INTO n FROM models WHERE project_id = '00000000-0000-0000-0000-00000000000b';
    IF n <> 0 THEN RAISE EXCEPTION 'tenant 1 read % foreign models', n; END IF;

    -- 6. Status CHECK constraints.
    BEGIN
        INSERT INTO clash_checks (id, project_id, status)
        VALUES ('00000000-0000-0000-0000-0000000000c1', '00000000-0000-0000-0000-00000000000a', 'bogus');
        RAISE EXCEPTION 'invalid clash status accepted';
    EXCEPTION WHEN check_violation THEN NULL;
    END;
    BEGIN
        INSERT INTO issues (id, project_id, title, status, created_by)
        VALUES ('00000000-0000-0000-0000-0000000000d1', '00000000-0000-0000-0000-00000000000a', 't', 'bogus', '00000000-0000-0000-0000-0000000000ee');
        RAISE EXCEPTION 'invalid issue status accepted';
    EXCEPTION WHEN check_violation THEN NULL;
    END;

    RAISE NOTICE 'RLS and constraint checks passed';
END $$;

RESET ROLE;
