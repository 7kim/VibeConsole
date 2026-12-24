#!/usr/bin/env bash
# Prints how many errors `cargo check` finds for a target; the errors themselves are no failure.
#   count-errors.sh Windows x86_64-pc-windows-msvc
# Exits 1 only when the check never got to the code (no network, a broken toolchain).
set -euo pipefail
system=$1 target=$2
log=$(mktemp)
trap 'rm -f "$log"' EXIT

passed=yes
cargo check --locked --workspace --keep-going --target "$target" 2>&1 | tee "$log" || passed=no
# Each crate that fails ends with "could not compile `X` (lib) due to 6 previous errors".
failed=$(grep -E '^error: could not compile' "$log" || true)
count=$(sed -nE 's/.* due to ([0-9]+) previous error.*/\1/p' <<<"$failed" | awk '{n += $1} END {print n + 0}')
if [ "$passed" = no ] && [ "$count" = 0 ]; then
  echo "$system: couldn't count: cargo check failed before the code (see above)"
  exit 1
fi
{
  echo "$system errors: $count"
  if [ -n "$failed" ]; then sed 's/^error: /- /' <<<"$failed"; fi
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
