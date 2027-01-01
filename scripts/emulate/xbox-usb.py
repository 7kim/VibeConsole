#!/usr/bin/python3
# v9 ticket 70: a virtual Xbox Series X|S controller on USB, for a VIRTUAL MACHINE only
# (scripts/check-xbox-service.sh): the kernel, xpad and vibeconsole-xbox all see a real USB device.
# Speaks the kernel's USB/IP protocol (docs.kernel.org/usb/usbip_protocol.html) to vhci_hcd.
# Like the real one it says Hello until it is started, then sends reports; here A goes down and
# up four times a second. Every message it gets goes to /run/xbox-usb.log. SIGTERM unplugs it.
import os, signal, socket, struct, subprocess, sys, threading, time

if subprocess.run(["systemd-detect-virt", "--vm", "--quiet"]).returncode:
    sys.exit("xbox-usb: only in a virtual machine: on a PC its presses would reach real programs")

DEVICE = bytes([18, 1, 0, 2, 0xFF, 0x47, 0xD0, 64]) + struct.pack("<HHH", 0x045E, 0x0B12, 0x0509) + bytes([1, 2, 3, 1])
INTERFACE = bytes([9, 4, 0, 0, 2, 0xFF, 0x47, 0xD0, 0])
ENDPOINTS = bytes([7, 5, 0x02, 3, 64, 0, 4, 7, 5, 0x82, 3, 64, 0, 4])
CONFIG = bytes([9, 2, 32, 0, 1, 1, 0, 0xA0, 250]) + INTERFACE + ENDPOINTS
STRINGS = {1: "Microsoft", 2: "Controller", 3: "VIRTUAL0001"}
HELLO = struct.pack("<6xHHHH", 0, 0, 0x045E, 0x0B12).ljust(28, b"\0")

port = int(sys.argv[1]) if sys.argv[1:] else 0  # a second controller: 1
log = open(f"/run/xbox-usb{port or ''}.log", "a", buffering=1)
kernel, ours = socket.socketpair()
lock = threading.Lock()
waiting = []  # the IN transfers the host has queued: (seqnum, devid)
started = False


def control(setup):
    kind, request, value, index, length = struct.unpack("<BBHHH", setup)
    if request == 6:  # GET_DESCRIPTOR
        which, n = value >> 8, value & 0xFF
        text = b"\x09\x04" if n == 0 else STRINGS.get(n, "").encode("utf-16-le")
        found = {1: DEVICE, 2: CONFIG, 3: bytes([len(text) + 2, 3]) + text}.get(which)
        return None if found is None else found[:length]
    return b"\x01"[:length] if request == 8 else b""


def reply(seq, devid, direction, ep, status, data, sent=None):
    length = len(data) if sent is None else sent
    ours.sendall(struct.pack(">IIIII iiiii 8x", 3, seq, 0, 0, 0, status, length, 0, 0, 0) + data)


def speak():
    n, down = 0, False
    while True:
        time.sleep(0.125)
        with lock:
            if not waiting:
                continue
            n = n % 255 + 1
            down = not down
            body = struct.pack("<HHHhhhh", 0x10 if down else 0, 0, 0, 0, 0, 0, 0).ljust(44, b"\0")
            message = bytes([0x20, 0, n, 44]) + body if started else bytes([2, 0x20, n, 28]) + HELLO
            seq, devid = waiting.pop(0)
            reply(seq, devid, 1, 2, 0, message)


def heard(data):
    global started
    log.write(data.hex(" ") + "\n")
    if data[:1] == b"\x05" and data[3:4] == b"\x01":
        started = {0: True, 7: False}.get(data[4], started)


def read(n):
    data = b""
    while len(data) < n:
        part = ours.recv(n - len(data))
        if not part:
            sys.exit(0)
        data += part
    return data


signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
with open("/sys/devices/platform/vhci_hcd.0/attach", "w") as attach:
    attach.write(f"{port} {kernel.fileno()} {65538 + port} 2")  # full speed
kernel.close()
threading.Thread(target=speak, daemon=True).start()
while True:
    head = read(48)
    command, seq, devid, direction, ep = struct.unpack(">IIIII", head[:20])
    with lock:
        if command == 2:  # unlink
            old = struct.unpack(">I", head[20:24])[0]
            gone = [w for w in waiting if w[0] == old]
            waiting[:] = [w for w in waiting if w[0] != old]
            ours.sendall(struct.pack(">IIIII i 24x", 4, seq, 0, 0, 0, -104 if gone else 0))
            continue
        length = struct.unpack(">i", head[24:28])[0]
        data = read(length) if direction == 0 and length else b""
        if ep == 0:
            answer = control(head[40:48])
            reply(seq, devid, direction, 0, -32 if answer is None else 0, answer or b"")
        elif direction == 1:
            waiting.append((seq, devid))
        else:
            heard(data)
            reply(seq, devid, 0, ep, 0, b"", length)
