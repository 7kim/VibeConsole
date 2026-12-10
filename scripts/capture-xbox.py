# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Read-only capture of an Xbox controller's evdev reports (v7.8 ticket 04, v7.9 ticket 17). Sends
nothing to the device, never grabs it and switches no driver: the login service keeps reading it.

    uv run scripts/capture-xbox.py [seconds]   (default 20)

Prints each of the controller's input devices with its link, bound driver, udev input tags (a
device tagged ID_INPUT_KEY or ID_INPUT_KEYBOARD may reach the desktop as keys) and declared keys,
every axis with its range, then each event with its code name while you press the controls your
ticket names. Paste the output into the ticket.
"""
import fcntl
import os
from pathlib import Path
import select
import struct
import sys
import time

ABS = {0: "ABS_X", 1: "ABS_Y", 2: "ABS_Z", 3: "ABS_RX", 4: "ABS_RY", 5: "ABS_RZ", 6: "ABS_THROTTLE",
       7: "ABS_RUDDER", 8: "ABS_WHEEL", 9: "ABS_GAS", 10: "ABS_BRAKE", 16: "ABS_HAT0X", 17: "ABS_HAT0Y",
       0x21: "ABS_PROFILE", 0x28: "ABS_MISC"}
KEYS = {0x58: "KEY_F12", 0xA7: "KEY_RECORD", 0x130: "BTN_A", 0x131: "BTN_B", 0x133: "BTN_X", 0x134: "BTN_Y", 0x136: "BTN_TL", 0x137: "BTN_TR",
        0x13A: "BTN_SELECT", 0x13B: "BTN_START", 0x13C: "BTN_MODE", 0x13D: "BTN_THUMBL", 0x13E: "BTN_THUMBR"}


def controllers():
    for block in Path("/proc/bus/input/devices").read_text().split("\n\n"):
        lines = dict(line.split(": ", 1) for line in block.splitlines() if ": " in line)
        name = lines.get("N", "")
        if ("xbox" in name.lower() or "045e" in lines.get("I", "").lower()) and "emulator" not in name.lower():
            # "Handlers=event28 js0": the first handler follows "Handlers=" (v7.9 ticket 17: the
            # Bluetooth gamepad's event node was skipped).
            handlers = lines.get("H", "").removeprefix("Handlers=").split()
            event = next((h for h in handlers if h.startswith("event")), None)
            if event:
                yield lines.get("I", ""), name, f"/dev/input/{event}"


def main():
    seconds = float(sys.argv[1]) if len(sys.argv) > 1 else 20
    found = list(controllers())
    if not found:
        raise SystemExit("No Xbox controller in /proc/bus/input/devices; connect it and try again.")
    fds = {}
    for ids, name, node in found:
        print(f"{node}: {name} | {ids}")
        fd = os.open(node, os.O_RDONLY | os.O_NONBLOCK)
        link = "Bluetooth" if "Bus=0005" in ids else "USB"
        driver = Path(f"/sys/class/input/{Path(node).name}/device/device/driver")
        driver = driver.resolve().name if driver.exists() else "unknown"
        udev = Path(f"/run/udev/data/c13:{os.minor(os.stat(node).st_rdev)}")
        tags = [l[2:] for l in udev.read_text().splitlines() if l.startswith("E:ID_INPUT")] if udev.exists() else ["unknown"]
        print(f"  link {link}, driver {driver}, udev {' '.join(tags)}")
        keys = bytearray(96)
        fcntl.ioctl(fd, 0x80604521, keys)  # EVIOCGBIT(EV_KEY, 96)
        print("  keys " + " ".join(KEYS.get(c, hex(c)) for c in range(768) if keys[c // 8] >> (c % 8) & 1))
        bits = bytearray(8)
        fcntl.ioctl(fd, 0x80084523, bits)  # EVIOCGBIT(EV_ABS, 8)
        for code in range(64):
            if bits[code // 8] >> (code % 8) & 1:
                info = bytearray(24)
                fcntl.ioctl(fd, 0x80184540 + code, info)  # EVIOCGABS(code)
                value, low, high, fuzz, flat, _ = struct.unpack("6i", info)
                print(f"  axis {ABS.get(code, hex(code))}: {low}..{high} (fuzz {fuzz}, flat {flat}, now {value})")
        fds[fd] = node
    print(f"Capturing {seconds:.0f} s: press what your ticket names (17: Share, then the Xbox button).")
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        for fd in select.select(list(fds), [], [], 0.2)[0]:
            data = os.read(fd, 24 * 64)
            for i in range(0, len(data), 24):
                _, _, kind, code, value = struct.unpack("llHHi", data[i:i + 24])
                if kind == 3:
                    print(f"  {fds[fd]} {ABS.get(code, hex(code))} {value}")
                elif kind == 1:
                    print(f"  {fds[fd]} {KEYS.get(code, hex(code))} {value}")
    for fd in fds:
        os.close(fd)


if __name__ == "__main__":
    main()
