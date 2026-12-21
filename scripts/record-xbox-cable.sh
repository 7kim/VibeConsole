#!/bin/sh
# v9 ticket 02: record what an Xbox controller on the cable says, for the driver's decoder.
# Listens only (usbmon); nothing is sent to the controller. Stops the login service so your
# presses fire no keys, and starts it again when you press Enter or after 10 minutes.
# Run: sh scripts/record-xbox-cable.sh   (sudo asks for your password once)
set -eu
bus=$(lsusb | awk '/ 045e:/ {print $2; exit}' | sed 's/^0*//')
if [ -z "$bus" ]; then
    echo "No Xbox controller on USB: plug it in by cable first." >&2
    exit 1
fi
out="$HOME/xbox-cable-$(date +%Y%m%d-%H%M%S).pcap"
sudo -v
recorder=
systemctl --user stop vibeconsole.service
trap 'sudo pkill -INT -P "${recorder:-0}" 2>/dev/null || true; systemctl --user start vibeconsole.service; echo "Login service: $(systemctl --user is-active vibeconsole.service)"' EXIT
sudo timeout 600 tcpdump -i "usbmon$bus" -U -s 0 -Z "$(id -un)" -w "$out" 2>/dev/null &
recorder=$!
sleep 1
echo "Recording to $out (login service stopped)."
echo "Now: replug the controller, press every control, circle the sticks, then leave it 30 s."
printf "Press Enter when done... "
read -r _
sleep 1
echo "Saved $out"
