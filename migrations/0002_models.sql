-- SPDX-License-Identifier: MIT OR Apache-2.0
-- spec.txt §8: models. Files live in S3-compatible storage; this table holds keys only.
CREATE TABLE models (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES projects(id),
    name TEXT NOT NULL,
    object_key TEXT NOT NULL,            -- S3-compatible object store
    neutral_model_key TEXT,              -- serialized tpt-c-model JSON
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX models_project_id_idx ON models (project_id);
