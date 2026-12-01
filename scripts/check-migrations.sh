#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Apply migrations/*.sql in order to an empty database, then run tests/sql/*.sql.
# Usage: DATABASE_URL=postgres://user@host:port/db ./scripts/check-migrations.sh
# The target database must be empty and disposable: this script does not drop tables.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${DATABASE_URL:?set DATABASE_URL to a disposable, empty database}"
PSQL="${PSQL:-psql}"

for f in migrations/*.sql; do
    echo "applying $f"
    "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -q -f "$f"
done
for f in tests/sql/*.sql; do
    echo "running $f"
    "$PSQL" "$DATABASE_URL" -v ON_ERROR_STOP=1 -q -f "$f"
done
echo "migration checks passed"
