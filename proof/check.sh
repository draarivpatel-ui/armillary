set -euo pipefail
mkdir "$RUNNER_TEMP/invented"
clean() {
  env -i HOME="$RUNNER_TEMP/invented" PATH="$PATH" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    CARGO_HOME="$RUNNER_TEMP/invented/.cargo" CARGO_TARGET_DIR="$RUNNER_TEMP/build" \
    P="${P:-}" EXTRA="${EXTRA:-}" CARGO_PROFILE_DEV_DEBUG=0 RUST_TEST_THREADS=1 "$@"
}
proof="$PWD/proof"
stage="$RUNNER_TEMP/history"
mkdir "$stage"
prepare() {
  git archive "$1" | tar -x -C "$stage"
  cp "$proof/upgrade.rs" "$stage/crates/archive/tests/"
  echo "SOURCE $1"
}
run() {
  (cd "$stage"; clean timeout -k 3 420 cargo test --locked -j 2 -p orrery-archive --test upgrade -- "$@" --nocapture)
}
for sha in 80132131d14282d4fc64c61b022ad16ef3fd54f4 d0983f25664ca7373ae8cc3e01628f235acee1de; do
  stage="$RUNNER_TEMP/$sha"
  mkdir "$stage"
  prepare "$sha"
  P="$RUNNER_TEMP/${sha:0:7}-db" EXTRA=write run both_writers
done
stage="$RUNNER_TEMP/history"
prepare "$CANDIDATE"
if [[ ${TRIAL:-no} != yes ]]; then
  cat "$proof/tokens.rs" >> "$stage/crates/archive/tests/upgrade.rs"
  for tag in 8013213 d0983f2; do
    P="$RUNNER_TEMP/$tag-db" EXTRA=read run counts_both_readings
  done
fi
exercise() {
  local failed=0
  for tag in 8013213 d0983f2; do
    P="$RUNNER_TEMP/$tag-db" EXTRA=read run both_writers || failed=1
  done
  (cd "$stage"; clean timeout -k 3 300 cargo test --locked -j 2 -p orrery-archive --test aider_restore) || failed=1
  return "$failed"
}
if [[ ${TRIAL:-no} == yes ]]; then
  cp "$proof/aider_restore.rs" "$stage/crates/archive/tests/"
  echo PINNED
  exercise || echo 'expected in-place update on pinned head'
  cp "$proof/removal-only.rs" "$stage/crates/archive/src/archive.rs"
  echo REMOVAL_ONLY
  exercise || echo 'check for dropped original'
  cp "$proof/archive.rs" "$stage/crates/archive/src/"
  echo PRESERVE_ORIGINAL_LIST
fi
exercise
