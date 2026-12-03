#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Apply the migrations with the real runner (`tpt-app-bim-server migrate`), then run
# the SQL row-level-security checks in tests/sql/.
# Usage: DATABASE_URL=postgres://owner@host:port/db ./scripts/check-migrations.sh
# DATABASE_URL must be the schema owner's role and point at a disposable database.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${DATABASE_URL:?set DATABASE_URL to a disposable database, as the schema owner}"
PSQL="${PSQL:-psql}"

echo "applying migrations with the runner"
TPT_MIGRATION_DATABASE_URL="$DATABASE_URL" cargo run -q -p tpt-app-bim-server -- migrate

for f in tests/sql/*.sql; do
    echo "running $f"
    "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -q -f "$f"
done
echo "migration checks passed"
