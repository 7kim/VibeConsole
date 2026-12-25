#!/usr/bin/env bash
# v7.9 ticket 139: the debug build emulator and PTY runs use, stamped like install.sh's, then
# its `--version` line first, so a developer test's `--run` text names the commit it tested.
# v9 ticket 151: with a path, that build is copied there and the line comes from the copy (a
# check gets its own through scripts/program.py). A `cargo test` that ends meanwhile leaves its
# test-only build (core's `fakes`: never opens MIDI) in the same place: built again once, then refused.
set -euo pipefail
cd "$(dirname "$0")/.."
built="${CARGO_TARGET_DIR:-target}/debug/vibeconsole"
binary="${1:-$built}"
for _ in 1 2; do
  VIBECONSOLE_BUILD="$(scripts/build-stamp.sh)" cargo build --locked
  # A failed copy (cargo test is replacing the file right now) is one that can't be used either.
  if [ $# -gt 0 ] && ! cp "$built" "$binary"; then continue; fi
  # real_midi()'s refusal in core/src/midi.rs; only a test-only build holds it.
  if ! grep -qF "real MIDI is not opened in tests" "$binary"; then exec "$binary" --version; fi
done
echo "build: $built is a test-only build (never opens MIDI) or couldn't be copied, twice: a cargo test is replacing it; run this again" >&2
exit 1
