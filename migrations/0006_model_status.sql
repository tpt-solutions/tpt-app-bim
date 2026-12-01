-- SPDX-License-Identifier: MIT OR Apache-2.0
-- A model is inserted as pending before its file is uploaded, then marked ready.
-- Clients see only ready models. A pending row left behind by a crash is removed by the sweep,
-- together with its blob, after a grace period (see `tpt-app-bim-server sweep`).
ALTER TABLE models
    ADD COLUMN status TEXT NOT NULL DEFAULT 'ready' CHECK (status IN ('pending', 'ready'));

CREATE INDEX models_pending_created_idx ON models (created_at) WHERE status = 'pending';
