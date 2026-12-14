#!/usr/bin/env bash
# Release build wrapper. All logic lives in lib/build-common.sh (see LIB-README.md).
set -Eeuo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec bash "$ROOT/lib/build-common.sh" release "$@"
