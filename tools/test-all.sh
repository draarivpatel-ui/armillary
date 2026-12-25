#!/usr/bin/env bash
# Runs every test suite in the repo and prints one total, summed with awk.
# Usage: tools/test-all.sh [log-dir] [suite...]   (default log dir: ./test-logs under the repo root)
# Set ARMILLARY_OFFLINE=1 to run cargo without network access (crates must already be cached).
# Suites: crates (the Rust workspace, crates/*), app (the Tauri app crate, app/src-tauri, its own
# workspace), web (vitest in app, design, ui/orrery, ui/folio and ui/firstrun) and release (the release
# script). Without a suite all four run, one after the other. CI runs them on machines of their own.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LOG="${1:-$ROOT/test-logs}"
[ $# -gt 0 ] && shift
[ $# -gt 0 ] || set -- crates app web release
SUITES=" $* "
for s in "$@"; do
  case "$s" in crates|app|web|release) ;; *) echo "unknown suite: $s (use crates, app, web or release)" >&2; exit 2 ;; esac
done
wants() { case "$SUITES" in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
OFFLINE_FLAG=""; [ "${ARMILLARY_OFFLINE:-0}" = 1 ] && OFFLINE_FLAG="--offline"
mkdir -p "$LOG"
LOG="$(cd "$LOG" && pwd)"
rm -f "$LOG"/cargo-workspace.txt "$LOG"/cargo-app*.txt "$LOG"/vitest-*.txt "$LOG/build-release.txt"
status=0

if wants crates; then
  (cd "$ROOT" && cargo test ${OFFLINE_FLAG:+$OFFLINE_FLAG} 2>&1) > "$LOG/cargo-workspace.txt" || status=1
fi

# The test programs of the app crate mostly wait (for files, processes and timers), so three run side by side.
if wants app; then
  APP="$ROOT/app/src-tauri"
  if (cd "$APP" && cargo test ${OFFLINE_FLAG:+$OFFLINE_FLAG} --no-run 2>&1) > "$LOG/cargo-app-build.txt"; then
    {
      echo "--bins"
      for t in "$APP"/tests/*.rs; do echo "--test=$(basename "$t" .rs)"; done
    } | (cd "$APP" && LOG="$LOG" OFFLINE_FLAG="$OFFLINE_FLAG" xargs -P 3 -I '{}' sh -c '
      cargo test ${OFFLINE_FLAG:+$OFFLINE_FLAG} "$1" > "$LOG/cargo-app$(echo "$1" | sed "s/^--\(test=\)*/-/").txt" 2>&1' _ '{}') || status=1
    # Every test program cargo built must have run, or a new kind of test would be left out without a word.
    built=$(grep -c "^ *Executable " "$LOG/cargo-app-build.txt")
    ran=$(cat "$LOG"/cargo-app-*.txt | grep -c "^ *Running ")
    if [ "$built" -eq 0 ] || [ "$built" -ne "$ran" ]; then
      echo "FAIL: cargo built $built test programs for the app, but $ran ran" | tee -a "$LOG/cargo-app-build.txt"; status=1
    fi
  else
    status=1
  fi
  cat "$LOG"/cargo-app-*.txt > "$LOG/cargo-app.txt"
fi

if wants web; then
  for p in app design ui/orrery ui/folio ui/firstrun; do
    name="vitest-$(echo "$p" | tr / -)"
    (cd "$ROOT/$p" && npx vitest run 2>&1) > "$LOG/$name.txt" || status=1
  done
fi

if wants release; then
  # The release script, in a folder with a space (prints its own ok or FAIL line)
  bash "$ROOT/tools/build-release.test.sh" > "$LOG/build-release.txt" 2>&1 || status=1
  tail -1 "$LOG/build-release.txt"
fi

echo "suite                    passed  failed  ignored"
for f in "$LOG"/cargo-workspace.txt "$LOG"/cargo-app.txt; do
  [ -f "$f" ] || continue
  grep -h "^test result:" "$f" | awk -v n="$(basename "$f" .txt)" '
    { for (i = 1; i <= NF; i++) { if ($i ~ /^passed;?$/) p += $(i-1); if ($i ~ /^failed;?$/) fl += $(i-1); if ($i ~ /^ignored;?$/) ig += $(i-1) } }
    END { printf "%-24s %6d  %6d  %7d\n", n, p, fl, ig }'
done
rm -f "$LOG/vitest-summary.txt"
for f in "$LOG"/vitest-*.txt; do
  [ -f "$f" ] || continue
  # vitest prints e.g. "      Tests  96 passed (96)" or "Tests  2 failed | 94 passed (96)"
  sed 's/\x1b\[[0-9;]*m//g' "$f" | grep -E "^ +Tests +" | tail -1 | awk -v n="$(basename "$f" .txt)" '
    { p = 0; fl = 0; for (i = 1; i <= NF; i++) { if ($i == "passed") p = $(i-1); if ($i == "failed") fl = $(i-1) } }
    END { printf "%-24s %6d  %6d  %7d\n", n, p, fl, 0 }'
done | tee "$LOG/vitest-summary.txt" >/dev/null
cat "$LOG/vitest-summary.txt"
{
  for f in "$LOG"/cargo-workspace.txt "$LOG"/cargo-app.txt; do [ -f "$f" ] && grep -h "^test result:" "$f"; done | awk '
    { for (i = 1; i <= NF; i++) { if ($i ~ /^passed;?$/) p += $(i-1); if ($i ~ /^failed;?$/) fl += $(i-1) } }
    END { print p, fl }'
  awk '{ p += $2; fl += $3 } END { print p, fl }' "$LOG/vitest-summary.txt"
} | awk '{ p += $1; fl += $2 } END { printf "TOTAL                    %6d  %6d\n", p, fl }'
exit $status
