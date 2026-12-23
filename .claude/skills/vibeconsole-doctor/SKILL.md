---
name: vibeconsole-doctor
description: Use when the user pastes or asks about `vibeconsole doctor` output, something is "unavailable", "missing" or "unverified", a Bluetooth Xbox blinks without input, or LT/RT (L2/R2) triggers don't register: reads each line and gives the one fix.
---

# Reading `vibeconsole doctor`

`vibeconsole doctor` prints one line per area: 🟢 works, 🟡 works with limits, 🔴 missing, each with its check's own reason, then a **USB devices** part. For any 🟡 or 🔴, run `vibeconsole doctor --all` (every check's full line) and go line by line. Report only what a line says; never guess.

| Line | Meaning | Fix |
|---|---|---|
| `uinput read/write` not ready | VibeConsole can't make a virtual keyboard | `sudo modprobe uinput` and `sudo setfacl -m "u:$USER:rw" /dev/uinput` |
| `MIDI unavailable` · `is not connected` | the USB check did not find the Akai | Replug the Akai. |
| `MIDI unavailable` · `unavailable; check lsusb`, `lsusb could not run`, or `lsusb output is not UTF-8` | the USB check could not confirm the Akai | Run `lsusb -d 09e8:1049` and check its output. If the command is missing, install `usbutils`. |
| `MIDI unavailable` · `MIDI support could not be initialized` | ALSA sequencer initialization failed | Check that `/dev/snd/seq` exists and your user can read and write it. |
| `MIDI unavailable` · `no matching MIDI port` or `multiple MPK mini 3 MIDI ports found` | the Akai is on USB, but VibeConsole cannot select a unique MIDI port | Close other MIDI apps, then replug the Akai. |
| `Xbox controllers: none connected` | no controller seen | plug it in or pair it; USB or Bluetooth is named per controller |
| `Xbox headset audio` | headset audio needs a USB driver | the Bluetooth firmware carries none; on USB use the xone driver: 7 Xbox › Xbox driver |
| `Xbox button light` unavailable | the light needs the xone driver and its udev rule | 7 Xbox › Xbox driver, then 7 Xbox › Xbox button light rule |
| `Keyboard M light` / `RGB keyboard` unavailable | OpenRazer's driver isn't loaded or its files aren't writable | install OpenRazer, join the `plugdev` group, log out and in |
| `Keyboard G light` unavailable | lighting it turns on game mode, which turns off the Super key | by design |
| `Login service` | whether it starts at login | `vibeconsole startup-enable` |
| `Window control extension` | launcher pads can minimize or close | log out and in once, then `gnome-extensions enable vibeconsole@vibeconsole.local` |
| `USB devices` | what each device's USB descriptors say: firmware, serial, interfaces, drivers and endpoints. `unreadable`: that field couldn't be read; `none reported`: the device has none | nothing to fix; the serials are shown in full, so leave them out of public posts |
| hooks not installed | agent states won't update | run `vibeconsole install` |

Only one VibeConsole runs at a time: if the port is busy, run `vibeconsole startup-stop` first.

## Xbox over Bluetooth on Fedora

Start with USB unplugged. Get the Xbox address from `bluetoothctl devices`. Compare `bluetoothctl info ADDRESS` with the Xbox line in `vibeconsole doctor`.

- **Xbox light blinks and no buttons register.** Check `rfkill list bluetooth` and `bluetoothctl show` for a blocked or powered-off radio. If Fedora repeatedly connects and drops the link before a gamepad appears, check the Bluetooth journal and whether `modinfo -n hid_xpadneo` finds the driver for the running kernel. On the verified Fedora PC, a fresh pairing recovered input. Get approval before removing the Xbox bond. Remove only that address, start discovery, ask the user to hold the small pairing button until the light flashes rapidly, then pair and trust the rediscovered Xbox. Verify the gamepad appears in VibeConsole.
- **Buttons work but LT/RT are missing.** Check for `hid-generic`, vendor/product `0000:0000` and the gilrs default-mapping warning. If the installed xpadneo driver supports the Xbox ID shown in BlueZ, reconnect just the Xbox with its bond intact. Use `bluetoothctl disconnect ADDRESS` and `bluetoothctl connect ADDRESS`. If it needs waking, ask for one press of the large Xbox button. On the verified controller, doctor then showed `Bluetooth · xpadneo` and the Microsoft Xbox One Elite 2 mapping.
- **Verify both triggers.** In the session’s **5 Devices › /detect**, have the user squeeze and release LT, then RT. Check that each rises and returns to zero, or record the user's confirmation. A connected status, an A-button press or declared axis ranges alone cannot establish that both triggers work.
