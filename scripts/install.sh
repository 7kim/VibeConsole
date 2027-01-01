#!/usr/bin/env bash
# Build the release binary and install it to ~/.local/bin.
# Builds first, so a failed build leaves VibeConsole running. Then it stops every running
# VibeConsole: the login service, and any terminal session (SIGTERM is its clean quit: keys
# released, controller feedback restored). It installs, then starts the login service again
# if it was running. A terminal session isn't reopened.
set -euo pipefail
cd "$(dirname "$0")/.."
unit=vibeconsole.service
active() { systemctl --user is-active --quiet "$unit"; }

# `vibeconsole --version` names the spec version, last ticket and commit of this build.
VIBECONSOLE_BUILD=$(scripts/build-stamp.sh)
export VIBECONSOLE_BUILD
cargo build --release --locked

restart=0
if active; then restart=1; systemctl --user stop "$unit"; fi
if pids=$(pgrep -x vibeconsole); then
    echo "Stopping VibeConsole terminal session(s): $(echo $pids)"
    kill -TERM $pids
    for _ in $(seq 50); do pgrep -x vibeconsole >/dev/null || break; sleep 0.2; done
    if pgrep -x vibeconsole >/dev/null; then
        echo "install: VibeConsole is still running ($(pgrep -x vibeconsole | xargs)); quit it and run again" >&2
        exit 1
    fi
fi
# A quitting terminal session hands back to the login service (ticket 20): stop that too.
if active; then restart=1; systemctl --user stop "$unit"; fi

./target/release/vibeconsole install
# mise ticket 10: the installed build's skills into ~/.claude/skills and (v7.9 ticket 85) ~/.agents/skills.
# A failure is reported and doesn't stop the login service from starting again.
"$HOME/.local/bin/vibeconsole" install-skills || echo "install: skills not updated (see above); the program is installed" >&2
if [ "$restart" = 1 ]; then
    systemctl --user start "$unit"
    sleep 2
    echo "Login service: $(systemctl --user is-active "$unit")"
fi
# v9 ticket 70: the Xbox driver's service runs its own copy, which only root can replace.
if [ -f /usr/local/bin/vibeconsole-xbox ] && ! cmp -s target/release/vibeconsole-xbox /usr/local/bin/vibeconsole-xbox; then
    echo "The Xbox driver's service runs an older build; to update it: sudo $PWD/target/release/vibeconsole-xbox install"
fi
