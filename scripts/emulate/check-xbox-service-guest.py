#!/usr/bin/python3
# v9 ticket 70, run as root inside the virtual machine by scripts/check-xbox-service.sh:
# `first` up to the restart, `second` after it.
import glob, json, os, pathlib, select, signal, socket, struct, subprocess, sys, time

UNIT = "vibeconsole-xbox@*.service"
NEW = "/root/vibeconsole-xbox"


def sh(command, check=True):
    done = subprocess.run(command, shell=True, text=True, capture_output=True)
    if check and done.returncode:
        raise SystemExit(f"FAILED: {command}\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


def ok(text, passed, more=""):
    print(("ok      " if passed else "FAILED  ") + text, flush=True)
    if not passed:
        print(more)
        print(sh("journalctl -b --no-pager -o short-monotonic | grep -v audit | tail -60; cat /proc/bus/input/devices", False))
        sys.exit(1)


def holder():
    """Who holds the USB controller, and which gamepads there are."""
    interface = glob.glob("/sys/bus/usb/devices/*:1.0/bInterfaceSubClass")
    interface = [os.path.dirname(f) for f in interface if open(f).read() == "47\n"]
    driver = interface and os.path.exists(interface[0] + "/driver") and os.path.basename(os.readlink(interface[0] + "/driver"))
    pads = [os.path.dirname(os.path.dirname(f)) for f in glob.glob("/sys/class/input/input*/id/product") if open(f).read() == "0b12\n"]
    return driver, [os.path.realpath(p) for p in pads]


def press(pad):
    """Whether an A press arrives from this gamepad."""
    event = os.path.basename(glob.glob(pad + "/event*")[0])
    fd = os.open("/dev/input/" + event, os.O_RDONLY | os.O_NONBLOCK)
    end = time.time() + 3
    try:
        while time.time() < end and select.select([fd], [], [], 0.5)[0] is not None:
            try:
                data = os.read(fd, 24 * 64)
            except BlockingIOError:
                continue
            for at in range(0, len(data), 24):
                if struct.unpack("HHi", data[at + 16 : at + 24]) == (1, 304, 1):
                    return True
    except OSError:
        pass
    finally:
        os.close(fd)
    return False


def works(by, text, seconds=12):
    """One gamepad, held by `by` (usbfs is our driver), whose presses arrive."""
    driver = pads = None
    end = time.time() + seconds
    while time.time() < end:
        try:
            driver, pads = holder()
            if driver == by and len(pads) == 1 and ("/virtual/" in pads[0]) == (by == "usbfs") and press(pads[0]):
                return ok(text, True)
        except (OSError, IndexError):
            pass  # it is just being plugged in or out
        time.sleep(0.1)
    ok(text, False, f"held by {driver}, gamepads {pads}")


def resets():
    """How often the controller was told to start over."""
    return sum(l.startswith("05 20") and l.endswith("01 07") for l in sh("cat /run/xbox-usb.log").splitlines())


def unit():
    return sh(f"systemctl list-units --all --plain --no-legend '{UNIT}'").split(" ")[0]


def show(prop):
    return sh(f"systemctl show -P {prop} {unit()}")


def first():
    works("xpad", "before: the kernel's xpad has the controller")
    sh(f"{NEW} install")
    works("usbfs", "install: the service has it, one controller, presses arrive")
    user = sh(f"ps -o user:32= -p {show('MainPID')}")
    ok("it runs under its own account", user == "vibeconsole-xbox", user)
    before = resets()
    sh(f"systemctl stop {unit()}")
    works("xpad", "stop: xpad has it again")
    ok("the controller was reset", resets() > before)
    sh(f"{NEW} install")
    works("usbfs", "install again: the service has it")

    socks = glob.glob("/run/vibeconsole-xbox/*/sock")
    sh(f"runuser -u nobody -- python3 -c \"import socket; socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM).sendto(b'triggers 42 300', '{socks[0]}')\"")
    time.sleep(0.5)
    ok("any user's trigger pulse plays", "0f 2a 2a 00 00" in sh("cat /run/xbox-usb.log"), sh("tail -n 5 /run/xbox-usb.log"))

    sh(f"runuser -u nobody -- python3 -c \"import socket; s = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM); s.sendto(b'light 77 20', '{socks[0]}'); s.sendto(b'light 4 30', '{socks[0]}')\"")
    time.sleep(0.5)
    lights = [l[9:] for l in sh("cat /run/xbox-usb.log").splitlines() if l.startswith("0a 20")]
    ok("any user's light request shows, one out of range doesn't", lights[-2:] == ["03 00 01 14", "03 00 04 1e"], lights)

    # In the service's own sandbox and account: every device node it can open.
    drop = pathlib.Path("/run/systemd/system/vibeconsole-xbox@.service.d/probe.conf")
    drop.parent.mkdir(parents=True)
    pathlib.Path("/usr/local/lib/probe.py").write_text(PROBE)
    drop.write_text("[Service]\nExecStartPre=/usr/bin/python3 -I /usr/local/lib/probe.py\n")
    sh(f"systemctl daemon-reload; systemctl restart {unit()}")
    works("usbfs", "restart: the service has it")
    node = "/dev/bus/usb/" + unit().split("@")[1].split(".")[0].replace("-", "/")
    line = sh(f"journalctl -b -u {unit()} -o cat | grep '^PROBE'")
    opened, tried = json.loads(line[5:])
    pseudo = {"/dev/null", "/dev/zero", "/dev/full", "/dev/random", "/dev/urandom", "/dev/tty", "/dev/ptmx", "/dev/pts/ptmx"}
    others = len([t for t in tried if t.startswith("/dev/bus/usb/")]) - 1
    ok(f"of {len(tried)} device nodes ({others} other USB devices) it opens only the controller and uinput",
       others >= 2 and set(opened) - pseudo == {node, "/dev/uinput"}, f"{opened}")
    drop.unlink()
    sh("systemctl daemon-reload")

    sh(f"systemctl reset-failed '{UNIT}'")  # this check's own starts don't count as crashes
    # Not `systemctl kill --kill-whom=all`: its cgroup.kill also took systemd's own ExecStopPost
    # (systemd 259, 1 Jan 2027); the service then had the controller again a second later.
    for kill, text in [("kill -9 {}", "crash (kill -9)"), ("pkill -9 -f '^/usr/local/bin/vibeconsole-xbox '", "crash (kill -9 of the driver and its watcher)")]:
        log = len(sh(f"journalctl -b -u {unit()} -o cat").splitlines())
        sh(kill.format(show("MainPID")))
        time.sleep(0.5)
        works("usbfs", f"{text}: it started again and has the controller")
        said = sh(f"journalctl -b -u {unit()} -o cat").splitlines()[log:]
        ok(f"{text}: xpad had it in between", any("back to xpad" in s for s in said), "\n".join(said))
    sh("pkill -9 -f '^/usr/local/bin/vibeconsole-xbox --watch'")
    before = resets()
    sh(f"systemctl stop {unit()}")
    works("xpad", "only the watcher killed, then stop: xpad has it again")
    ok("only the watcher killed, then stop: the controller was reset", resets() > before)
    sh(f"{NEW} install")
    works("usbfs", "installed again: the service has it")
    end = time.time() + 40
    while show("ActiveState") != "failed" and time.time() < end:
        sh(f"systemctl kill -s KILL --kill-whom=main {unit()}", False)
        time.sleep(0.3)
    works("xpad", "crash after crash: the service gives up and xpad keeps it")
    sh(f"{NEW} install")
    works("usbfs", "installed again after that: the service has it")
    sh("systemctl restart xbox-usb")
    works("usbfs", "unplugged and plugged in: the service has it again")
    sh("systemd-run --unit=second-usb /usr/local/bin/xbox-usb 1")
    time.sleep(3)
    pads = holder()[1]
    ok("two controllers: each has its own service and virtual controller, and presses arrive from both",
       len(pads) == 2 and all("/virtual/" in p and press(p) for p in pads) and len(glob.glob("/run/vibeconsole-xbox/*/sock")) == 2, pads)
    sh("systemctl stop second-usb xbox-usb")
    time.sleep(2)
    left = sh(f"systemctl list-units --all --plain --no-legend '{UNIT}'")
    ok("unplugged: no failed service is left", "failed" not in left and not holder()[1], left)
    sh("systemctl start xbox-usb; systemctl enable xbox-usb")
    works("usbfs", "plugged in: the service has it")


def second():
    works("usbfs", "restart: the service has the controller, nothing rebuilt")
    when = lambda u: int(sh(f"systemctl show -P ActiveEnterTimestampMonotonic {u}"))
    sessions = sh("journalctl -b -o short-monotonic -u systemd-logind | grep -m1 'New session'")
    at = float(sessions.split("]")[0].strip("[ ")) * 1e6
    ok(f"it started {(at - when(unit())) / 1e6:.1f} s before the first login", when(unit()) < at, sessions)
    sh("/usr/local/bin/vibeconsole-xbox uninstall")
    works("xpad", "uninstall: xpad has it again")
    left = sh("ls /usr/local/bin /etc/systemd/system /etc/udev/rules.d /etc/sysusers.d | grep vibeconsole", False)
    ok("uninstall: no file is left", not left, left)
    sh("systemctl restart xbox-usb")
    works("xpad", "plugged in again: xpad has it")


PROBE = r'''
import json, os, stat
opened, tried = [], []
for folder, _, names in os.walk("/dev"):
    for name in names:
        path = os.path.join(folder, name)
        mode = os.lstat(path).st_mode
        if not (stat.S_ISCHR(mode) or stat.S_ISBLK(mode)) or "watchdog" in name:
            continue
        tried.append(path)
        for flags in (os.O_RDONLY, os.O_RDWR):
            try:
                os.close(os.open(path, flags | os.O_NONBLOCK | os.O_NOCTTY))
                opened.append(path)
                break
            except OSError:
                pass
print("PROBE", json.dumps([opened, tried]))
'''

{"first": first, "second": second}[sys.argv[1]]()
