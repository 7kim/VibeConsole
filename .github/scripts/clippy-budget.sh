#!/usr/bin/env bash
# Clippy warning budget for CI (a ratchet, not -D warnings yet).
# Master had 16 clippy warnings on 13 Dec 2026, all in app code (lib + bin); test code was
# cleared to 0 in ticket 314. CI fails when the workspace (app and test code) has MORE
# warnings than warning_budget in Cargo.toml ([workspace.metadata.clippy]), so no new warning
# lands, and asks to lower the budget when there are fewer. Clippy's deny-level lints fail the earlier clippy step.
# Run locally: .github/scripts/clippy-budget.sh (cargo-gate checks the same budget)
set -euo pipefail

budget="$(cargo metadata --no-deps --format-version 1 | jq '.metadata.clippy.warning_budget')"
if ! [[ "$budget" =~ ^[0-9]+$ ]]; then
  echo "::error title=Clippy budget::No usable warning_budget under [workspace.metadata.clippy] in Cargo.toml (read: $budget)."
  exit 1
fi

# One line per distinct warning (lint code and primary span), so a warning shared by the
# bin and its test build counts once.
warnings() {
  cargo clippy --locked --workspace "$@" --message-format=json 2>/dev/null |
    jq -r 'select(.reason == "compiler-message" and .message.level == "warning"
                  and (.message.spans | length) > 0)
           | .message as $m
           | ($m.spans[] | select(.is_primary)) as $s
           | "\($s.file_name):\($s.line_start):\($s.column_start)\t\($m.code.code // "warning")\t\($m.message)"' |
    sort -u
}

app="$(warnings)"
all="$(warnings --all-targets)"
app_count=$(grep -c . <<<"$app" || true)
all_count=$(grep -c . <<<"$all" || true)
test_count=$((all_count - app_count))

{
  echo "### Clippy warning budget"
  echo
  echo "| Code | Warnings | Budget |"
  echo "| --- | --- | --- |"
  echo "| App (lib + bin) | $app_count | |"
  echo "| Tests only | $test_count | |"
  echo "| Total | $all_count | $budget |"
} >>"${GITHUB_STEP_SUMMARY:-/dev/null}"

echo "Clippy warnings: $all_count (budget $budget): app code $app_count, test-only $test_count"
if [ -n "$all" ]; then
  printf '%s\n' "$all" | sed 's/^/  /'
fi

if [ "$all_count" -gt "$budget" ]; then
  echo "::error title=Clippy budget::The workspace has $all_count clippy warnings, over the budget of $budget. Fix the new ones (listed above) or, if one is deliberate, allow it at the call site with a reason."
  exit 1
fi
if [ "$all_count" -lt "$budget" ]; then
  echo "::notice title=Clippy budget::Down to $all_count clippy warnings. Lower warning_budget in Cargo.toml to $all_count to lock that in."
fi
