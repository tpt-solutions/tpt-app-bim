-- SPDX-License-Identifier: MIT OR Apache-2.0
-- spec.txt §8: projects
CREATE TABLE projects (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    tenant_id UUID NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX projects_tenant_id_idx ON projects (tenant_id);
