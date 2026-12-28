set -euo pipefail
export PROOF_ROOT=$(mktemp -d)
base=81eec4aa5ceabccd02d4be16f5816d9b4143cdfd
tag=a17b43d9329572646c2db6ea8cf6f407494a4680
testfile=crates/archive/tests/cline_continued_tools.rs
for rev in "$base" "$tag"; do
  mkdir "$PROOF_ROOT/$rev"
  git archive "$rev" | tar -x -C "$PROOF_ROOT/$rev"
  cp "$testfile" "$PROOF_ROOT/$rev/$testfile"
  cat proof.rs >> "$PROOF_ROOT/$rev/$testfile"
done
cat proof.rs >> "$testfile"
function run_proof() {
  cargo test --locked -p orrery-archive --test cline_continued_tools "$@" -- --nocapture --test-threads=1
}
(
 cd "$PROOF_ROOT/$base"
 run_proof make_on_main
 if run_proof continued_tasks_with_tools_are_one_document >"$PROOF_ROOT/before" 2>&1; then exit 1; fi
 cat "$PROOF_ROOT/before"
 grep -q 'left: 8' "$PROOF_ROOT/before"
 if run_proof old_copies_heal >"$PROOF_ROOT/before" 2>&1; then exit 1; fi
 cat "$PROOF_ROOT/before"
 grep -q 'left: (8, 49)' "$PROOF_ROOT/before"
)
run_proof heal_on_branch
(cd "$PROOF_ROOT/$tag" && run_proof downgrade)
run_proof reopen_after_downgrade
