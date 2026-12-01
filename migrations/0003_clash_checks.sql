-- SPDX-License-Identifier: MIT OR Apache-2.0
-- spec.txt §8: clash_checks. status: pending | running | completed | failed
CREATE TABLE clash_checks (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES projects(id),
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'completed', 'failed')),
    result_key TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at TIMESTAMPTZ
);

CREATE INDEX clash_checks_project_id_idx ON clash_checks (project_id);
