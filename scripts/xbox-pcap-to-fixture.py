#!/usr/bin/env python3
"""v9 ticket 02: turn a recording from scripts/record-xbox-cable.sh into a scrubbed test fixture.

Keeps only the controller's GIP data transfers (interrupt OUT 0x02 / IN 0x82), one per line:
`<ms since first> <in|out> <hex>`. Zeroes the payload of what identifies the one controller:
the Hello's device ID (type 0x02, first 8 bytes), the serial-number reply (type 0x1E from the
device) and the security exchange (type 0x06, both ways). Then checks no zeroed value is left.
Run: python3 scripts/xbox-pcap-to-fixture.py ~/xbox-cable-<date>.pcap > testdata/xbox/<name>.txt
Stdlib only.
"""
import struct
import sys


def packets(path):
    """(time, 'S'|'C', transfer type, endpoint, device, data) from a usbmon pcap (64-byte header)."""
    b = open(path, "rb").read()
    if struct.unpack("<I", b[:4])[0] not in (0xA1B2C3D4, 0xA1B23C4D):
        sys.exit("not a pcap file")
    at = 24
    while at + 16 <= len(b):
        sec, usec, incl, _ = struct.unpack("<IIII", b[at:at + 16])
        rec = b[at + 16:at + 16 + incl]
        at += 16 + incl
        if len(rec) >= 64:
            cap = struct.unpack("<I", rec[36:40])[0]
            yield sec + usec / 1e6, chr(rec[8]), rec[9], rec[10], rec[11], rec[64:64 + cap]


def varint(data, at):
    value = shift = 0
    while True:
        byte = data[at]
        value |= (byte & 0x7F) << shift
        at += 1
        if not byte & 0x80:
            return value, at
        shift += 7


def scrub(data, inbound, secrets):
    """Zero the identifying payloads of every message in one transfer; collect what was zeroed."""
    data = bytearray(data)
    at = 0
    while at + 3 < len(data):
        kind, flags = data[at], data[at + 1]
        length, body = varint(data, at + 3)
        if flags & 0x80:
            _, body = varint(data, body)
        start, end = body, body + length
        if kind == 0x02 and inbound and not flags & 0x80:
            start, end = body, body + 8
        if kind == 0x06 or (kind == 0x02 and inbound) or (kind == 0x1E and inbound):
            if end - start >= 6 and any(data[start:end]):
                secrets.add(bytes(data[start:end]))
            data[start:end] = bytes(end - start)
        at = body + length
    return bytes(data)


def main():
    rows = [r for r in packets(sys.argv[1]) if r[2] == 1 and r[5] and r[3] in (0x02, 0x82)]
    if not rows:
        sys.exit("no Xbox GIP transfers in this recording")
    first, secrets, out = rows[0][0], set(), []
    for t, kind, _, ep, _, data in rows:
        inbound = ep == 0x82
        if (kind == "C") != inbound:
            continue  # keep the device's completions and the host's submissions only
        out.append(f"{round((t - first) * 1000)} {'in' if inbound else 'out'} {scrub(data, inbound, secrets).hex()}")
    text = "\n".join(out) + "\n"
    for secret in secrets:
        if secret.hex() in text.replace(" ", ""):
            sys.exit("a scrubbed value is still in the fixture")
    sys.stdout.write(text)


if __name__ == "__main__":
    main()
