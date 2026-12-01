-- SPDX-License-Identifier: MIT OR Apache-2.0
-- BCF interchange (spec §7, §8). `bcf_guid` is the topic guid from an imported BCF markup,
-- unique within a project. `description` is the topic's free text.
ALTER TABLE issues
    ADD COLUMN description TEXT,
    ADD COLUMN bcf_guid TEXT;

CREATE UNIQUE INDEX issues_project_bcf_guid_idx ON issues (project_id, bcf_guid)
    WHERE bcf_guid IS NOT NULL;
