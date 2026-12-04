#!/usr/bin/env bash
# What `vibeconsole --version` names after the version (`VIBECONSOLE_BUILD`): the spec version,
# last ticket and commit of the tree, "+changes" when src, core or Cargo files differ from it.
# Used by install.sh and build-debug.sh (v7.9 ticket 139).
set -euo pipefail
cd "$(dirname "$0")/.."
ticket=$(git log --format=%s | scripts/build-ticket.sh)
commit=$(git rev-parse --short HEAD)$(git diff --quiet HEAD -- src core Cargo.toml Cargo.lock || echo "+changes")
echo "${ticket:-no ticket}, commit $commit"
