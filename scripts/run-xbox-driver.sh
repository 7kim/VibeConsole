#!/bin/sh
# v9 ticket 02: run VibeConsole's own Xbox driver by hand, on the cable. Stops the login service
# while it runs (its presses would fire VibeConsole keys twice) and starts it again on exit.
# Ctrl+C stops the driver; the controller goes back to the kernel driver by itself.
# Run: sh scripts/run-xbox-driver.sh   (sudo asks for your password once)
# Two controllers: --list shows them (nothing is stopped or taken), then --serial <serial> or
# --port <port> takes that one.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --quiet -p vibeconsole-xbox
case " $* " in *" --list "*) exec target/release/vibeconsole-xbox "$@" ;; esac
# Refused here (a bad argument, no such controller, another driver): the service keeps running.
# The lock file is owner-only, so --check runs as root.
sudo -v
sudo target/release/vibeconsole-xbox --check "$@"
systemctl --user stop vibeconsole.service
# Ctrl+C is for the driver: the script waits for it, then restarts the service.
trap ':' INT
trap 'systemctl --user start vibeconsole.service; echo "Login service: $(systemctl --user is-active vibeconsole.service)"' EXIT
sudo target/release/vibeconsole-xbox "$@" || status=$?
exit "${status:-0}"
