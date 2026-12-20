#!/usr/bin/env bash
# Point git at the repo's hooks (.githooks/) instead of .git/hooks/. Run once per clone.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
git config core.hooksPath .githooks
echo "hooksPath set to .githooks"
