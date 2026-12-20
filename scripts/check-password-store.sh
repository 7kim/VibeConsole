#!/usr/bin/env bash
# v9 ticket 01: the saved passwords' real system store (Secret Service), on a private D-Bus session
# with a throwaway GNOME Keyring in a temporary home, then on a bus with no store at all. The
# user's own keyring and session bus are never reached.
set -euo pipefail
cd "$(dirname "$0")/.."
test=the_system_store_keeps_replaces_and_forgets_or_says_it_is_missing
binary=$(cargo test --locked -p vibeconsole-core --lib --no-run 2>&1 | sed -n 's/.*(\(target[^)]*\)).*/\1/p')
[ -x "$binary" ] || { echo "build: no test binary; run cargo test" >&2; exit 1; }
home=$(mktemp -d)
trap 'rm -rf -- "$home"' EXIT
mkdir -m 700 "$home/run"
# No service folders: nothing on this bus can start another keyring by itself.
cat > "$home/bus.conf" <<CONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:tmpdir=$home/run</listen>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
CONF
private=(env -u DBUS_SESSION_BUS_ADDRESS -u GNOME_KEYRING_CONTROL HOME="$home" XDG_RUNTIME_DIR="$home/run"
  XDG_DATA_HOME="$home/data" dbus-run-session --config-file="$home/bus.conf" --)
run="$binary --ignored --exact passwords::tests::$test"
VIBECONSOLE_STORE_CHECK=keyring timeout 30 "${private[@]}" bash -c \
  "printf test | gnome-keyring-daemon --unlock --components=secrets >/dev/null; $run"
VIBECONSOLE_STORE_CHECK=missing timeout 30 "${private[@]}" $run
echo "ok: the store keeps, replaces and forgets; a missing one is refused"
