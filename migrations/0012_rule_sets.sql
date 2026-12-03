-- SPDX-License-Identifier: MIT OR Apache-2.0
-- ADR-0019: a project's library of declarative rule sets (ADR-0014). A rule set is stored once per
-- (rule set id, version) and never changed, so a result can always be traced to the exact rules that
-- produced it. The body is the rule set's JSON, validated when it is stored.
CREATE TABLE rule_sets (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES projects(id),
    rule_set_id TEXT NOT NULL CHECK (char_length(rule_set_id) BETWEEN 1 AND 200),
    version TEXT NOT NULL CHECK (char_length(version) BETWEEN 1 AND 50),
    title TEXT NOT NULL,
    source TEXT NOT NULL,
    body TEXT NOT NULL CHECK (char_length(body) <= 262144),
    created_by UUID NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (project_id, rule_set_id, version)
);

ALTER TABLE rule_sets ENABLE ROW LEVEL SECURITY;
ALTER TABLE rule_sets FORCE ROW LEVEL SECURITY;
CREATE POLICY rule_sets_tenant ON rule_sets
    USING (EXISTS (SELECT 1 FROM projects p WHERE p.id = rule_sets.project_id))
    WITH CHECK (EXISTS (SELECT 1 FROM projects p WHERE p.id = rule_sets.project_id));
