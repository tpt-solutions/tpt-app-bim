-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Clash checks compare two models of one project (spec §7, §8). The results are stored as JSON in
-- object storage under result_key. `error` holds the reason a check failed, for the caller to see.
ALTER TABLE clash_checks
    ADD COLUMN model_a UUID REFERENCES models(id),
    ADD COLUMN model_b UUID REFERENCES models(id),
    ADD COLUMN tolerance DOUBLE PRECISION NOT NULL DEFAULT 0,
    ADD COLUMN error TEXT;

CREATE INDEX clash_checks_project_created_idx ON clash_checks (project_id, created_at);
