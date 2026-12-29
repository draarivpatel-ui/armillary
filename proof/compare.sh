set -euo pipefail
first=$1
last=$((first+249))
export ARMILLARY_SEEDS=$first-$last
for v in main joined; do
  bin/$v --exact a_chat_and_its_copy_that_both_go_on_keep_every_message_where_it_is --nocapture > "$v-$first.log" 2>&1 || { tail -20 "$v-$first.log"; exit 1; }
  grep -E '^(IMPORT|REPEAT|DONE) ' "$v-$first.log" > "$v-$first.trace"
  test "$(grep -c '^DONE ' "$v-$first.trace")" = 250
done
if ! cmp "main-$first.trace" "joined-$first.trace"; then
  diff -U1 "main-$first.trace" "joined-$first.trace" | head -20
  exit 1
fi
echo "MATCH $first $last $(grep -c '^IMPORT ' "joined-$first.trace") $(grep -c '^REPEAT ' "joined-$first.trace") $(grep -c '^DONE .* false' "joined-$first.trace")"
rm "main-$first.log" "main-$first.trace" "joined-$first.log" "joined-$first.trace"
