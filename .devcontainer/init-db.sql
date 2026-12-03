-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Development roles, created once when the database volume is first initialised.
-- The owner runs migrations and is not a superuser. The app role has no privileges until
-- `migrate` runs with TPT_APP_ROLE=tpt_app (see docs/runbook.md, Database grants).
CREATE ROLE tpt_owner LOGIN PASSWORD 'tpt_owner_dev' CREATEROLE;
CREATE ROLE tpt_app LOGIN PASSWORD 'tpt_app_dev';
CREATE DATABASE tpt OWNER tpt_owner;
