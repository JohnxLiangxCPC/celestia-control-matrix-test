#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 tests/e2e/test_review_runtime.py
CELESTIA_REVIEW_ONLY=1 bash tests/db/run.sh
