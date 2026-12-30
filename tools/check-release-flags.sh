#!/usr/bin/env bash
# Checks that a built frontend (app/dist by default) is a release build (V-REG-7): neither of the
# build flags VITE_ARMILLARY_PRESENTATION or VITE_ARMILLARY_CAPTURE was on.
#   tools/check-release-flags.sh [<dist-dir>]
# - Presentation: no sample snapshot marker and no bridge chunk.
# - Capture: none of the capture runner's commands.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="${1:-$ROOT/app/dist}"
ASSETS="$DIST/assets"
[ -d "$ASSETS" ] || { echo "FAIL: no built assets in $ASSETS" >&2; exit 1; }
fail=0
if grep -rqs "armillary.presentation.v1" "$ASSETS" || ls "$ASSETS" | grep -q '^bridge-'; then
  echo "FAIL: the presentation snapshot or bridge was built in (VITE_ARMILLARY_PRESENTATION was set)" >&2; fail=1
fi
if grep -rqs "capture_config" "$ASSETS"; then
  echo "FAIL: the capture runner was built in (VITE_ARMILLARY_CAPTURE was set)" >&2; fail=1
fi
[ "$fail" = 0 ] && echo "ok: release build flags are off in $DIST"
exit "$fail"
