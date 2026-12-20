#!/usr/bin/env bash
# `cargo test` for CI: shows only what failed, and names each failing test in an annotation
# (`gh run view RUN` lists those). The terminal tests draw whole screens on the real stdout, in
# lines of up to 2 MB: `gh run view --log-failed` named the test in 2 of 11 failed runs.
# Usage: .github/scripts/cargo-test.sh [cargo test arguments]
set -uo pipefail

# As on a normal desktop: the control-socket test creates its folder with the process umask, and
# a group-writable folder is (rightly) refused.
umask 022

cargo test --no-run "$@" || exit # a compile error prints as usual
raw=$(mktemp) log=$(mktemp)
trap 'rm -f "$raw" "$log"' EXIT
timeout 15m cargo test "$@" >"$raw" 2>&1
status=$?
LC_ALL=C sed -E 's/\x1b\[[0-9;?]*[A-Za-z]//g' "$raw" | cut -b1-2000 >"$log"

grep -a '^test result:' "$log"
[ "$status" = 0 ] && exit
if [ "$status" = 124 ]; then
  echo "::error::cargo test was stopped after 15 minutes; a test that hangs is among these:"
  grep -ao 'test [^ ]* has been running for over [0-9]* seconds' "$log" | sort -u
elif grep -aq '^failures:$' "$log"; then
  # libtest ends with two parts headed "failures:": what each failing test printed, then their names.
  awk '
    /^failures:$/ { part++ }
    part { print }
    part == 1 && /^thread .* panicked at / {
      split($0, quoted, "\047"); sub(/.* panicked at /, ""); split($0, at, ":")
      getline why; print why; gsub(/%/, "%25", why)
      place[quoted[2]] = " file=" at[1] ",line=" at[2]; reason[quoted[2]] = ": " why
    }
    part == 2 && /^    [^ ]+$/ { failed[$1] }
    END { for (t in failed) print "::error" place[t] "::" t reason[t] }' "$log"
else
  tail -n 40 "$log" | cut -b1-300
  echo "::error::cargo test failed (exit $status) without naming a test; its last lines are above"
fi
exit "$status"
