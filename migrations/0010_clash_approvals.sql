-- SPDX-License-Identifier: MIT OR Apache-2.0
-- ADR-0016: a reviewer accepts a pair of clashing elements as known. Approvals are keyed by the
-- element pair, not by a check, so they apply to every check of the project that finds the pair.
-- Element ids are derived from IFC GlobalIds, so they match across re-uploads of one design.
CREATE TABLE clash_approvals (
    project_id UUID NOT NULL REFERENCES projects(id),
    a_element UUID NOT NULL,
    b_element UUID NOT NULL,
    reason TEXT CHECK (reason IS NULL OR char_length(reason) <= 500),
    approved_by UUID NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (project_id, a_element, b_element),
    CHECK (a_element <> b_element)
);

-- Row-level security follows the project, as for issues and clash checks (migration 0005).
ALTER TABLE clash_approvals ENABLE ROW LEVEL SECURITY;
ALTER TABLE clash_approvals FORCE ROW LEVEL SECURITY;
CREATE POLICY clash_approvals_tenant ON clash_approvals
    USING (EXISTS (SELECT 1 FROM projects p WHERE p.id = clash_approvals.project_id))
    WITH CHECK (EXISTS (SELECT 1 FROM projects p WHERE p.id = clash_approvals.project_id));
