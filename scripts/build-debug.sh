#!/usr/bin/env bash
# v7.9 ticket 139: the debug build emulator and PTY runs use, stamped like install.sh's, then
# its `--version` line first, so a developer test's `--run` text names the commit it tested.
set -euo pipefail
cd "$(dirname "$0")/.."
VIBECONSOLE_BUILD="$(scripts/build-stamp.sh)" cargo build --locked
target/debug/vibeconsole --version
