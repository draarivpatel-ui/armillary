set -euo pipefail
export CARGO_TARGET_DIR="$RUNNER_TEMP/build" CARGO_PROFILE_DEV_DEBUG=0 RUST_TEST_THREADS=1
proof="$PWD/proof"
stage="$RUNNER_TEMP/history"
mkdir "$stage"
prepare() {
  git archive "$1" | tar -x -C "$stage"
  cp "$proof/upgrade.rs" "$stage/crates/archive/tests/"
  echo "SOURCE $1"
}
run() {
  (cd "$stage"; timeout -k 3 420 cargo test --locked -j 2 -p orrery-archive --test upgrade -- "$@" --nocapture)
}
for sha in 80132131d14282d4fc64c61b022ad16ef3fd54f4 d0983f25664ca7373ae8cc3e01628f235acee1de; do
  stage="$RUNNER_TEMP/$sha"
  mkdir "$stage"
  prepare "$sha"
  P="$RUNNER_TEMP/${sha:0:7}-db" EXTRA=write run both_writers
done
stage="$RUNNER_TEMP/history"
prepare "$CANDIDATE"
exercise() {
  local failed=0
  for tag in 8013213 d0983f2; do
    P="$RUNNER_TEMP/$tag-db" EXTRA=read run both_writers || failed=1
    P="$RUNNER_TEMP/$tag-db" EXTRA=read run upgrade_while_the_file_is_changing || failed=1
  done
  run same_lines_are_not_same_messages || failed=1
  (cd "$stage"; timeout -k 3 300 cargo test --locked -j 2 --no-fail-fast -p orrery-archive -p orrery-adapters --test aider_restore --test pi_links --test test_pi) || failed=1
  return "$failed"
}
if [[ ${TRIAL:-no} == yes ]]; then
  cp "$proof/"{archive,moved_home}.rs "$stage/crates/archive/src/"
  cp "$proof/"{pi_links,aider_restore}.rs "$stage/crates/archive/tests/"
  cp "$proof/pi.rs" "$stage/crates/adapters/src/modules/"
  cp "$proof/pi.toml" "$stage/crates/adapters/src/builtins/"
  cp "$proof/test_pi.rs" "$stage/crates/adapters/tests/"
elif [[ ${PROPOSAL:-no} == yes ]]; then
  cp "$proof/test_pi.rs" "$stage/crates/adapters/tests/"
  cp "$proof/pi_links.rs" "$stage/crates/archive/tests/"
  echo BASELINE
  exercise || echo "baseline red"
  (cd "$stage"; git apply "$proof/proposed.diff")
  echo PROPOSAL
fi
exercise
