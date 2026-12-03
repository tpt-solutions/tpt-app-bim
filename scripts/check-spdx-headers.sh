#!/usr/bin/env bash
# Every .rs file under crates/ and apps/ must carry
# "SPDX-License-Identifier: MIT OR Apache-2.0" on line 1 or 2.
set -euo pipefail
cd "$(dirname "$0")/.."

failed=0
while IFS= read -r file; do
    if ! head -n 2 "$file" | grep -q "SPDX-License-Identifier: MIT OR Apache-2.0"; then
        echo "ERROR: missing SPDX header: $file" >&2
        failed=1
    fi
done < <(find crates apps -name '*.rs' -not -path '*/target/*')

[ "$failed" -eq 0 ] && echo "SPDX header check: all .rs files are tagged"
exit "$failed"
