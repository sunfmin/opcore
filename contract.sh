#!/bin/sh
# The contract with real 1Password, run by hand, never in the gate (ADR 0001):
# signs in to the vault sesame-scratch with OP_SERVICE_ACCOUNT_TOKEN, then
# create_all(51), list, get_all, edit, archive_all, delete_all, list again
# (examples/contract.rs checks each answer). For each step: its wall time and
# the token's read and write deltas from `op service-account ratelimit`.
# It reads the item opcore wrote with `op item get` and checks it is what op
# would have written. Everything it makes is tagged opcore-contract and
# deleted, also on failure. OPCORE_FIXTURE=1 also writes the Core's raw answer
# for that item to tests/fixtures/item.json.
set -eu
cd "$(dirname "$0")"
VAULT=sesame-scratch
TAG=opcore-contract
: "${OP_SERVICE_ACCOUNT_TOKEN:?the token of the sesame-scratch service account}"
# The Budget's counters settle a few seconds after a call.
SETTLE=${SETTLE:-6}

cargo build --quiet --release --example contract --example signin
dir=$(mktemp -d)
pid=
cleanup() {
	[ -n "$pid" ] && kill "$pid" 2>/dev/null || true
	# Whatever a failed run left: op, by the fixed tag, archived ones too.
	for id in $(op item list --vault "$VAULT" --tags "$TAG" --include-archive --format json 2>/dev/null | jq -r '.[].id'); do
		op item delete "$id" --vault "$VAULT" && echo "cleanup: deleted $id"
	done
	rm -rf "$dir"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

used() { op service-account ratelimit --format json | jq -r --arg a "$1" '.[] | select(.type=="token" and .action==$a) | .used'; }

mkfifo "$dir/in" "$dir/out"
./target/release/examples/contract "$VAULT" <"$dir/in" >"$dir/out" &
pid=$!
exec 3>"$dir/in" 4<"$dir/out"
printf '%-16s %8s %6s %6s  %s\n' step ms reads writes checked
failed=0
while read -r kind name rest <&4; do
	case $kind in
	step)
		sleep "$SETTLE"
		r0=$(used read) w0=$(used write)
		echo >&3
		;;
	made) made="$name $rest" ;;
	"done" | fail)
		ms=${rest%% *} what=${rest#* }
		sleep "$SETTLE"
		r1=$(used read) w1=$(used write)
		printf '%-16s %8s %6s %6s  %s\n' "$name" "$ms" $((r1 - r0)) $((w1 - w0)) "$what"
		[ "$kind" = fail ] && failed=1
		if [ "$kind:$name" = "done:get_all" ]; then
			a=${made%% *}
			# What op reads of the item opcore wrote, outside the counts of the steps (labels sorted: the Core sorts fields).
			got=$(op item get "$a" --vault "$VAULT" --format json)
			want='{"labels":[["password","CONCEALED","Section One"],["username","STRING",null]],"notes":"contract notes"}'
			have=$(printf '%s' "$got" | jq -c '{labels: [.fields[] | select(.purpose == null) | [.label, .type, .section.label]] | sort, notes: (.fields[] | select(.purpose == "NOTES") | .value)}')
			if [ "$have" = "$want" ]; then
				echo "op item get: labels, types, section and notes are op's: $have"
			else
				echo "op item get: expected $want, got $have"
				failed=1
			fi
			if [ "${OPCORE_FIXTURE:-}" = 1 ]; then
				vid=$(printf '%s' "$got" | jq -r .vault.id)
				./target/release/examples/signin ItemsGetAll "{\"vault_id\":\"$vid\",\"item_ids\":[\"$a\"]}" 2>/dev/null |
					jq '.individualResponses[0].content' >tests/fixtures/item.json
				echo "fixture: tests/fixtures/item.json"
			fi
		fi
		;;
	esac
done
wait "$pid" || failed=1
pid=
left=$(op item list --vault "$VAULT" --tags "$TAG" --include-archive --format json | jq length)
echo "left in $VAULT tagged $TAG: $left"
[ "$failed" = 0 ] && [ "$left" = 0 ]
