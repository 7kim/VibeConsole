<h1 align="center">🎛️ VibeConsole · Developer guide</h1>

<p align="center">
  <b>Technical reference: how VibeConsole turns MIDI controllers and Xbox controllers into shortcut, desktop-action, and AI-coding controllers on Fedora GNOME Wayland.</b>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/language-Rust%202024-orange" />
  <img src="https://img.shields.io/badge/version-v7.9-blueviolet" />
  <img src="https://img.shields.io/badge/devices-MIDI%20%7C%20Xbox-blueviolet" />
  <img src="https://img.shields.io/badge/desktop-Fedora%20GNOME%20Wayland-2563EB" />
  <img src="https://img.shields.io/badge/interface-terminal-lightgrey" />
</p>

<p align="center">New here? Start with the <a href="README.md">README</a>.</p>

---

## 🧱 Layout and version

This guide describes the terminal edition: **v7.9**, the latest release (0.7.1), and the v9 work built on master since. v9, in progress, also brings a refactor of its insides and a desktop app. `vibeconsole --version` names the crate version, then the spec version, last ticket and commit of the build (for example `vibeconsole 0.7.0 (v7.9 ticket 325 +1, commit a88331f)`).

| Path | What it holds |
|---|---|
| `core/` | Library crate `vibeconsole-core`: MIDI (`midir`), gamepad (`gilrs`), keyboard state machine, mappings (`mappings.rs`, with their own `key.rs` and `context.rs`; the default agents are `AgentKind`), config (`config.rs` saves and upgrades the files, `config/files.rs` holds their typed form), the text profiles and AI replies use (`exchange.rs`), actions, status sources, Akai feedback, motion, recording, button devices and keys picked on your own keyboard (`button_devices.rs`), Codex app-server agents, usage counts, sound combos, Detect's speed test, `--record` (`replay.rs`) and the one-owner lock. Everything only Linux has (evdev, sysfs, systemd, D-Bus, `gsettings`…) is in `system/linux/`, chosen in `system.rs` when compiling; a test (`tests/system_layer.rs`) fails when such a call is written elsewhere |
| `src/` | The `vibeconsole` binary: CLI (`main.rs`), runtime and login service (`runtime.rs`), terminal UI and its scripted menu tests (`terminal/`: `mod.rs`, `tests.rs`, plus a file per page or flow, such as `prompts.rs` and `change_input.rs`), the local control socket (`control_socket.rs`), keys caught by the window extension (`keyboard_keys.rs`) and Tell an agent's listening window (`listening.rs`) |
| `extension/` | GNOME Shell extension: window state, minimize/close/restore, focused app for app profiles, catching keys picked on your own keyboard |
| `scripts/` | `install.sh` (build, stop, install, restart service), PTY and installation checks, the Akai and Xbox emulators and their checks (`emulate/`), AppImage and package builds, build stamp and mind-map page |
| `assets/devices/` | Blender scripts and renders of the 3D device models used by the v8 app |
| `testdata/` | Recorded Akai program dumps, every older config file version (`config/`), recorded sessions for the replay test (`replay/`) and a GNOME shortcut dump |

v9 (in progress) adds a Tauri tray app with a hints window and 3D device models. PlayStation 5 DualSense and Steam Deck support are planned, with no version set yet.

---

## ✨ Features

VibeConsole is a Rust terminal application that maps MIDI controllers and Xbox controllers to shortcuts, apps, audio, prompts and agent controls, with per-app profiles and status lights.

- **Devices:** any MIDI device through the ALSA sequencer; Xbox controllers over USB and over Bluetooth (xpadneo); both at once, with one owner for held keys. The Akai MPK Mini MK3 also gets program detection and musical-setting feedback. Other MIDI devices receive no device-specific messages.
- **Xbox:** every button, analog trigger, D-pad and stick; up to 8 layers, one at a time, each while its layer button is held (LB for layer 2 unless Xbox tuning picks another); eight programs; editable built-in defaults; mouse from a stick; rumble, the Xbox button light and the controller headset (the light and headset over USB only). See [Xbox controllers](#-xbox-controllers).
- **App profiles, favourites and presets:** the focused app's profile overrides Default; lock, switch from the controller, export and import; save and load whole setups; ask Claude for a profile. **Starter packs** (2 Mappings › Presets › Starter packs: Text editing, Desktop, Browser, Media, Coding) put ready-made buttons on one Xbox program's layer 1 after showing what they add, replace and leave out; Desktop reads GNOME's own shortcuts (`gsettings`) and leaves out, by name, any action GNOME has none for; Close window is a one-second hold; a layer button is left out. Coding sends saved prompts (`coding-*`, written on install, yours kept) to one agent, with Answer, Tell an agent and Hold to talk; Push and Undo are one-second holds; the voice actions are left out while no Flow shortcut is recorded. See [App profiles](#-app-profiles-favourites-and-presets).
- **Agent actions:** prompts, prompt sequences (one prompt per tap), sequences of steps, tmux commands, visible terminal commands, choice and value knobs, Orca IDE actions.
- **Status lights** on every connected device: the Akai's tempo/arpeggiator/octave, the Xbox button light and rumble, and the keyboard's Caps/Num/Scroll or Razer light.
- **Spoken feedback** (3 Agents › Spoken feedback, each phrase switched on its own, all off by default): "<Agent> needs a decision", "needs input", "finished", "Paused" / "Running", "Program <name>", "Layer <n>", "Error: <stage>" through `spd-say` (package speech-dispatcher-utils), one at a time, the newest waiting phrase winning, at least 1.5 s apart; never prompt text or what follows an error's stage.
- Learn Note-mode pads from both banks and piano keys; select shortcuts from menus or record a physical keyboard chord.
- Use hold/toggle shortcuts with shared-key ownership, duplicate suppression, release guards, and cleanup on pause, program transitions, disconnect, and handled exit.
- Configure absolute or relative knob directions/steps and calibrated joystick axes with neutral regions, hysteresis, and supported diagonals.
- Follow the controller's current hardware program automatically at startup and during use. Explicitly select any of eight hardware programs from VibeConsole when desired.
- Display and rename stored hardware programs while keeping mappings attached to their numeric program.
- Save independent idle octave, tempo, and arpeggiator preferences for each compatible program; add per-pad active feedback and restore owned settings.
- Launch installed applications and request native output-volume, output-mute, or microphone-mute changes from supported controls.
- Start Wispr Flow after the virtual keyboard is ready, or explicitly request targeted graceful repair/reopening.
- Drive AI coding agents (V5): send saved prompts to Claude Code/Codex in tmux or to the focused window, run commands in tmux, chain steps into sequences, mark risky pads hold-to-fire, switch prompts with a choice knob, write a number to a file with a value knob, and show each agent's thinking / needs-input / finished status.
- Work faster day to day (V6): launcher pads minimize, close or bring back their app on the next press (GNOME Shell extension); command pads open a terminal on the `vibe` tmux session; per-pad status feedback (sent, running, stopped, failed); a Settings pane with default agent directories and variables; a Prompts pane to read, create, edit and delete prompts.
- Status lights: while an agent thinks, needs input or has finished, the controller's tempo, arpeggiator and octave lights show it.
- Inspect MIDI/input activity and toggle state, retain the virtual keyboard through ordinary editing/reconnection, and install a command with optional login startup.

Implemented features and user-approved hardware/application behavior are distinguished in [Verification and acceptance](#-verification-and-acceptance).

---

## 🚀 Build and start

`mise install` installs the tools pinned in `mise.toml` (Rust 1.98.1 with rustfmt and clippy, through rustup; uv for the Python checks; jq for `mise run gate` without cargo-gate) and builds nothing. Connect the controller by USB, then run from the repository:

```bash
sudo dnf install alsa-lib-devel systemd-devel alsa-utils usbutils acl tmux wl-clipboard
mise install
cargo build --locked
./target/debug/vibeconsole doctor
./target/debug/vibeconsole
```

Start explicitly paused with:

```bash
./target/debug/vibeconsole --paused
```

Before your first commit, switch on the repository's commit hook: `git config core.hooksPath scripts/git-hooks`. It refuses a commit that credits an AI ([AGENTS.md](AGENTS.md), "Credit"); CI checks the same on every push.

VibeConsole reads and writes MIDI through the ALSA sequencer (the `midir` library; building needs `alsa-lib-devel`), reads Xbox controllers through `gilrs` (building needs `systemd-devel` for libudev), uses `lsusb` for device identification, and Linux uinput for keyboard output. App launching uses `gio`; audio actions require `wpctl`; optional login startup uses the native user `systemctl`. AI coding controls use `tmux` (agents, commands) and `wl-copy` (focused-window prompts, hook copying): `sudo dnf install tmux wl-clipboard`. `doctor` reports prerequisites and the last 20 mode changes from the journal without creating a keyboard, injecting events, launching applications, or changing controller settings.

To inspect the connected device:

```bash
lsusb -d 09e8:1049
aconnect -l          # ALSA sequencer ports; or: vibeconsole doctor
```

Device numbers can change. VibeConsole discovers the matching port; close other MIDI readers/editors before using it. Run VibeConsole as your desktop user, not as root.

### Keyboard permissions

VibeConsole's virtual keyboard needs read and write access to `/dev/uinput`. The `.deb` and the AUR package ship `/usr/lib/udev/rules.d/70-vibeconsole-uinput.rules` (systemd gives the signed-in user access) and `/usr/lib/modules-load.d/vibeconsole-uinput.conf` (loads the module at boot). The `.rpm`, the AppImage and a source install do not; the repair below writes the same two files under `/etc` when they are missing.

Check output access:

```bash
test -r /dev/uinput && test -w /dev/uinput && echo "uinput access ready"
```

If it is not ready, repair it so the access lasts across reboots. 8 System › Problems runs the same repair through `pkexec`:

```bash
sudo vibeconsole uinput-access install
```

The repair writes only what is missing: `/etc/modules-load.d/vibeconsole-uinput.conf` and `/etc/udev/rules.d/70-vibeconsole-uinput.rules`. It loads the module if needed, applies the rule, and checks that your account can open `/dev/uinput`. An administrator's own setting is named and kept. A failed repair is undone. `doctor` reports the same check as `uinput read/write` when it is ready, and as `uinput permission/device failure` when it is not.

### setup first time
```bash
vibeconsole
```
setup first time
```bash

vibeconsole startup-enable
vibeconsole startup-start
```

Physical shortcut recording separately needs read access to the detected `/dev/input/event*` keyboard nodes. Recording errors identify the missing access; menu-based key selection remains available.

---

## 🎚️ Programs and automatic detection

This section is about the Akai MPK Mini MK3. Other MIDI devices have no program detection: their mappings apply directly. Xbox programs are in [Xbox controllers](#-xbox-controllers). 5 Devices › **MIDI device** picks which MIDI device VibeConsole opens (takes effect next launch).

The interactive app starts with **running intent**, but mapped effects wait until the current hardware program is identified. `--paused` performs detection while retaining PAUSED. Empty programs have no mapped effects. Piano programs retain the explicit Run confirmation for physical arpeggiator Off and intended octave.

The **controller's current state takes priority** over the last program selected in VibeConsole. For example, selecting Program 3 in VibeConsole, quitting, physically selecting Program 1, and reopening should use Program 1 when its RAM matches uniquely. This uses the hardware as the source of truth; it does not blindly restore a saved program number.

VibeConsole reads the eight stored presets and compares their complete payloads with current RAM. One exact match identifies the numeric program; names alone do not. Programs with identical names can still be distinguished by different settings. Identical full presets or externally edited RAM can be ambiguous: mapped output stays inactive and `/prog-select` remains the explicit recovery path.

`/prog-select` deliberately selects a hardware slot, reads back RAM, and enables that context only after verification. Hardware slots 1–8 correspond to saved contexts 0–7. Renaming never moves mappings between contexts.

### Why the 250 ms check exists

The observed physical program switches produced no unsolicited MIDI notification. VibeConsole therefore asks for current RAM periodically through the existing coordinated MIDI response stream.

- The worker **sleeps for 250 ms between idle checks**, then requests RAM. This is approximately four periodic checks per second at most, excluding other operation-specific queries.
- If the reply differs from VibeConsole's last confirmed state, VibeConsole clears old ownership and re-identifies the program. It recognizes its own confirmed temporary feedback changes.
- **250 ms is not an extra delay after detection**, and it is not an artificial delay on ordinary pad/key events. MIDI release handling runs separately from the query worker.
- Total visible switching time includes the polling wait, MIDI response time, re-identification, and UI processing. Wait for the header to show the new verified program before using mapped controls.
- The worker waits rather than busy-spinning. Some CPU and MIDI traffic is added, but **CPU usage and timing have not been benchmarked**; no measured percentage or guaranteed response time is claimed. The interval is currently fixed in code, not a menu preference.

On a physical switch, old feedback ownership is discarded: VibeConsole must not restore the previous program's snapshot into the newly selected preset. On a VibeConsole-requested switch, outgoing owned feedback is restored before selection. Held keys/toggles start inactive in the incoming program; explicit pause is preserved. Hardware changes during configuration can interrupt the operation rather than silently save under a different context.

External octave/arpeggiator/tempo edits can invalidate exact matching. This affects the remaining piano-transposition test, which needs review before continuing. Automatic following belongs to the interactive session; the optional legacy daemon still has the narrower original-pad scope described below.

---

## ⌨️ Terminal commands

Highlight commands with Up/Down and press Enter. These are menu entries, not shell commands. They sit on ten tabs, picked with the number keys; Up/Down skip the headings, and the Details pane describes the highlighted command.

| Tab | Main rows (each tab has more) |
|---|---|
| 1 Live | Resume or Pause, Release all, Quit, Quit until next login; your agents; Other agents, the ones VibeConsole didn't start |
| 2 Mappings | `/configure` (learn controls; edit, save or remove assignments), `/list`, Favourites, Presets, Undo last change, History, Reload from disk, Reset settings |
| 3 Agents | What needs me? (who waits on you, the oldest first, then the rest; a pad or button can open it), Agents (add, edit or remove; prompts; Claude Code and Codex status hooks), Install agents, Install /skills, Status lights, their sources and patterns, Default agent directory, the app tmux agents are shown in |
| 4 Prompts | Saved prompts and sequences |
| 5 Devices | `/prog-select` and `/program-name` (Akai and Xbox), `/feedback-idle`, `/feedback-check`, `/detect`, `/get`, `/practice` (lists what each press would do; sends nothing; ← → try another app profile), MIDI device, Hard-press level, add or remove a button device |
| 6 Apps & profiles | App profiles, and Ask Claude for a profile |
| 7 Xbox | Xbox tuning: sticks, triggers, mouse, rumble, button light, headset and driver |
| 8 System | What works here, Start at login, Start Wispr Flow with VibeConsole, Start or repair Wispr Flow, Dictation app, Push-to-talk shortcut, Dictation health, Sound combos, Saved passwords, Startup and user variables |
| 9 Insights | What you used most, from your usage counts, for today, 7, 30, 60 or 90 days, or all time: actions by family (Enter lists each shortcut, prompt or app with its count), what each control fired, a recap, tiles and a heatmap; What do you know about me? writes it as a Markdown report |
| 0 AI | Ask your agent for mappings, a profile, a prompt, a prompt sequence, a preset, a whole setup or an action family; to set up or map agents; to add, rename or remove one; about your setup; or how to improve VibeConsole. Create a skill, and run, edit, rename or delete yours. What do you know about me? (a usage report in a folder you choose). AI Recommendations |

Esc cancels/returns; Ctrl+C performs handled shutdown. Configuration has learning and saved-assignment panes, with Tab/Left/Right navigation. The interface supports narrow layouts, a minimum 40×16 terminal size, and `NO_COLOR=1`. Only changed screen rows are redrawn.

Every screen uses one tiled layout: a header, the Commands pane, a Details pane for the active screen, errors and notices, a Live pane for held controls and toggles, and a key-hint status line. At 160+ columns the three panes sit side by side; at 100–159 Live sits below Details; narrower terminals stack them, showing only the active command and hiding Live while another screen is open. The header shows MIDI connection, input activity, selected program, verification, and run/pause state. Quick Note taps remain visible for 200 ms. The Toggles pane shows actual synthetic latch state; `/list` shows the full list when the preview is too small. These indicators do not establish application response or physical LED control. Routine keyboard startup diagnostics no longer print over the menu; selecting Run before identification shows guidance instead of treating missing selection as an operation failure.

---

## 🎹 Configure controls and shortcuts

1. Open `/configure` and choose Learn a pad, Learn a piano key, Learn a knob, or Learn joystick. Observe the requested press/release or calibration sequence.
2. Choose the action family: Keyboard shortcut, Launch application, Music & Sound (volume, mute, media keys), and the others, where supported.
3. For a shortcut, use Select keys or Record shortcut. Review the result, then save. Select keys lets you choose behavior and optional feedback for one chord. A recording on a pad, button or piano key plays all its chords once per activation.
4. Save and configure another, or Save and finish. Cancel and failed validation preserve earlier successful saves; removal requires confirmation.

| Input | Supported behavior and conditions |
|---|---|
| Pads | Learn Note-mode pads in either bank; hold/toggle shortcuts or discrete Trigger actions |
| Piano | Identity follows emitted channel/note; arpeggiator Off, explicit Run confirmation, and no musical feedback in that context |
| Knobs | Choose Absolute or Relative. Absolute requires non-wrapping endpoint confirmation; Relative changes the stored program and RAM, then requires observed ticks in both directions. Assign a direction and step. |
| Joystick | Observe each axis's endpoints and released neutral; configure supported sides, neutral region, hysteresis, and physical labels |

Original bank labels describe the tested channel-10 notes 36–51; they are not universal preset identities. Custom Note-mode pads can be learned. Identical pad/piano messages cannot become separate assignments.

Absolute knobs emit at most one immediate shortcut pulse per sample crossing a configured movement threshold. Their first post-reset sample seeds position, and large jumps do not queue a burst. Relative knobs emit signed pulses for each received tick, multiplied by the selected pulses-per-tick step; stationary input emits nothing. Joystick directions hold shortcuts until returning through the release threshold; independently mapped axes combine on diagonals. Neutral must be observed after resume/reconnect. A one-sided axis cannot provide distinct Up/Down actions if both directions emit indistinguishable messages. Motion feedback is disabled.

| Shortcut behavior | Press | Physical release | Next fresh press |
|---|---|---|---|
| Hold | Hold assigned keys | Release this control's ownership | Hold again |
| Toggle | Latch assigned keys | Keep them held | Release the latch |

Shared keys remain down until their final owner releases them. Modifiers go down before other chord keys and come up afterward. Pressure and duplicate presses do not acquire extra ownership. Startup/resume/program transitions/reconnect never replay old toggles or earlier presses. The first press after a transition fires; a pad held through the transition fires only when pressed again. An Xbox press still unread at a transition is dropped too (except at a layer change). The focused window and app and the controller's details are asked on threads every half second (`src/terminal/refresh.rs`), so a press never waits for them; no answer in 2 seconds reads as "can't tell".

Recording reads physical keyboard devices only for the capture step, excludes virtual keyboards, and keeps no keystroke log. Release all keys, then type up to 32 keystrokes. Each keystroke captures the modifiers held at the time. Stop by waiting 2 seconds or pressing Enter twice to finish with those two presses omitted. Use, Record again, and Back are available after capture closes. The recording screen times out after 60 seconds. Physical shortcuts still reach the desktop. Escape can be recorded. Use Select keys for Ctrl+C because it exits the session.

### Supported shortcut keys

| Group | Keys |
|---|---|
| Letters, digits, function keys | `A`–`Z`, `0`–`9`, `F1`–`F12` |
| Modifiers | `Ctrl`, `Shift`, `Alt`, `Meta`, `RightCtrl`, `RightShift`, `RightAlt`, `RightMeta` |
| Editing | `Escape`, `Enter`, `Tab`, `Space`, `Backspace`, `Delete`, `Insert`, `CapsLock` |
| Navigation | `Home`, `End`, `PageUp`, `PageDown`, `Up`, `Down`, `Left`, `Right` |
| Punctuation | `Minus`, `Equal`, `LeftBracket`, `RightBracket`, `Backslash`, `Semicolon`, `Apostrophe`, `Grave`, `Comma`, `Period`, `Slash` |

Aliases: `Control`/`LeftCtrl` → `Ctrl`, `LeftShift` → `Shift`, `LeftAlt` → `Alt`, `Super`/`Win`/`LeftMeta` → `Meta`, `AltGr` → `RightAlt`, `Esc` → `Escape`, `Return` → `Enter`, `Del` → `Delete`, and `Ins` → `Insert`.

Names represent physical keyboard keys; the desktop layout determines the resulting characters. Shortcuts are simultaneous held keys, with no timed macros, text expansion, or shell commands.

---

## 🎮 Xbox controllers

Plug an Xbox controller in over USB. `gilrs` reads it (evdev underneath); MIDI and Xbox events share one stream, and each event carries its device. `/configure` has a **MIDI keyboard** pane and an **Xbox controller** pane; Xbox controls are listed by kind (button, trigger, D-pad, stick), never as pad notes.

- **Defaults:** a built-in layout works on first plug-in. /configure lists it; you can edit a default, or **Remove** it to silence it.
- **Reserved buttons:** the **layer buttons** (LB for layer 2 by default; 7 Xbox › Layer buttons changes one, adds layers 3 to 8, or removes any layer; any button but the Xbox button, View and Menu) are the layer keys: held, every other button uses that layer. One layer at a time: the first held wins; another pressed meanwhile does nothing until it's let go and pressed again. A button with assignments, or already a layer button, can't become one; removing a layer lists its assignments (every program and app profile) and moves them to a layer you pick (a clash is named and replaced only if you say so) or clears them; the layers above move down one with their buttons and assignments, in one save. Learning a button asks its layer first. The **Xbox button** held with the D-pad cycles app profiles (right/down forward, left/up back); held alone for a second it toggles the profile lock. That is its default: it can be mapped like any other button (tap, hold, double-tap). A mapped **hold** (in the program, layer or app profile in use) replaces the lock hold; a tap or double-tap alone keeps it, so holding the button still locks (since v7.9 ticket 31; a config from before that maps only its tap is told so once, at the first start after the update). Xbox + D-pad still cycles profiles (so a locked profile can always be left from the controller); 7 Xbox › Restore Xbox button defaults clears every Xbox-button assignment. On Detect and Learn pages it is shown as a plain press and the D-pad never switches profiles.
- **Programs:** eight Xbox programs, picked with **View** or **Menu** held plus LB, LT, RB or RT, or with Devices › `/prog-select (Xbox)`, and named. The program you pick becomes the startup program. If that can't be saved, the switch still happens and the notice ends "startup program not saved". View and Menu fire their own mapping on **release**, and only when no program combo was used while they were held. **View + Menu together** are the VibeConsole combo, read in every state (also paused) and never sending a key: let go before two seconds, it pauses or resumes (a resume runs on the main screen, or once you're back there; a second tap cancels it); held two seconds, it panics (every key and mouse button released, rumble stopped, lights restored, paused). Neither button's own mapping fires after it. Detect and Learn ignore it. **Open VibeConsole** (Launch application) opens the terminal session from the login service; from a terminal session it says "VibeConsole is already open in a terminal".
- **Tap, hold and double-tap:** a button (not LT, RT, View, Menu, the Xbox button or a layer button) can have a press, a hold and a double-tap on each layer; Learn's layer question lists each layer's hold and double-tap after the layers. A button with only a press fires on the press, as always. One with a hold or double-tap decides after the press: held for the hold time (Xbox tuning, 200–900 ms, 400 by default), its hold goes down until you let go; let go sooner, its press (sent as one quick press), or with a double-tap, a second press within the double-tap time (150–500 ms, 300) is the double-tap and a single press fires once that time has passed. Any transition drops a decision in progress; nothing replays. A saved press that holds its keys, or a risky one, can't share a button with a hold or double-tap (refused, naming the button); a built-in default press is sent as one quick press. A risky hold fires one second after the hold is recognised.
- **Akai pads and piano keys** take the same tap, hold and double-tap, with the same rules and times (no controller needed; `mappings.json` v15). Learn the assigned pad again: beside Cancel and Replace, **Give it a hold** and **Give it a double-tap** show what each does now. Hit hard, a pad's tap is its hard press (when it has one); its hold and double-tap ignore how hard. A free pad or pedal: Learn lists **Give it a hold** and **Give it a double-tap** last in the action families, so it can have a hold or double-tap alone (a quick press then fires nothing). A **sustain pedal** takes them too (`mappings.json` v18): learn it again, as for a pad; its hold and double-tap are saved labelled apart ("… hold", "… double-tap").
- **Triggers and sticks:** a trigger fires at a set percent of travel. A stick works as directions, angle ranges, or gestures in angle mode (half/full circle, quarter turn clockwise or counter-clockwise, flick, hold per range); ranges a gesture passes through don't fire.
- **Mouse:** 7 Xbox › **Mouse** lets the left or right stick move the pointer through uinput, set per Xbox program (older setups keep their one setting in every program), with a speed of 1–50.

**7 Xbox** holds the stick dead zone (0–90%), the trigger fire point (1–100%), the stick modes, mouse and speed, and:

| Row | What it does |
|---|---|
| Rumble when an agent finishes or needs you | Rumble only while VibeConsole owns the controller; stopped on pause, unplug and exit; by USB and over Bluetooth |
| Use the controller headset as speaker and mic | Makes the controller's PipeWire sink and source the defaults; restores the old ones on unplug, option off and quit |
| Xbox driver (xpad is the default) | After a confirm, switches between the **installed** `xpad` and `xone` drivers as root through pkexec (`vibeconsole xbox-driver <xpad\|xone>`). It unbinds the controller, binds the new driver, writes only `/etc/modprobe.d/vibeconsole-xbox-driver.conf`, and rolls back on a failed load. On Bluetooth (xpadneo) and on the USB dongle (xone only) there is nothing to switch; `xbox-driver xpad` refuses on the dongle and changes nothing. When xone binds the controller but it doesn't announce itself, the switch re-enumerates its own USB device (`authorized` 0, then 1); if it still doesn't, it switches the controller's own hub port off for a second and on again (the port's `disable` file), as a replug would. "Switched" means the controller has an input device again, not only that the driver loaded; otherwise the result names what the switch read back and asks for a replug. `vibeconsole xbox-driver-switch <xpad\|xone>` does the same switch from a terminal after a `[y/N]` yes. VibeConsole never installs, builds or signs a kernel driver. With VibeConsole's own driver (below) there is nothing to switch |
| Test speaker / Test mic | Plays a test sound, or records 5 s and plays it back, through the headset (xone only) |
| Xbox button light rule | Installs or removes the udev rule that makes xone's Xbox button light writable (`vibeconsole xbox-light-rule <install\|remove>`) |
| Layer buttons | One button per layer 2–8, held for that layer: LB for layer 2 by default, any but the Xbox button, View and Menu; a button with assignments or already a layer button is refused, and any layer can be removed, its assignments moved to a layer you pick or cleared, the layers above moving down one |
| Rumbles use the trigger motors | Off by default. VibeConsole's rumbles pulse the two trigger motors at the same strength and length, and never change a game's own rumble. Agent rumbles still need **Rumble when an agent finishes or needs you** on. With this driver the main motors play too, added to a game's rumble. Only while VibeConsole's own Xbox driver holds the controller (on the cable). Run by hand it listens on `/run/vibeconsole-xbox.sock`, owned by root and writable by the group of the user who started it with sudo; its service listens on `/run/vibeconsole-xbox/<controller>/sock`, which any local user may write to. It takes `triggers <percent 0-100> <ms 0-6000>` (`0 0` stops) |
| Rumble strength / Rumble length / Test rumble | Light, medium (default) or strong; 100–2000 ms (default 300; a long pattern is three times it); Test plays one rumble with them on the controller this session owns |

**VibeConsole's own Xbox driver** (`xbox/`, a normal program, no kernel module) holds a Series X|S controller (045e:0b12) on the cable, so there is nothing to switch or rebuild after a kernel update. Try it by hand with `sh scripts/run-xbox-driver.sh`. To have it start with the PC, before anyone logs in:

```sh
cargo build --release --locked -p vibeconsole-xbox
sudo target/release/vibeconsole-xbox install     # again after an update
sudo vibeconsole-xbox uninstall
```

It needs systemd, udev and `setfacl` (package `acl`). udev starts one `vibeconsole-xbox@<bus>-<device>` service for each controller, under the account `vibeconsole-xbox`, which can open that controller and `/dev/uinput` and no other device. When it stops, crashes, or is uninstalled, the kernel's driver (`xone` or `xpad`, left installed) gets the controller back; after five crashes in a minute it stays off until the controller is plugged in again. It has no headset sound. A game's rumble follows Linux force feedback: the play event's value is how many times to play, `replay.delay` is waited before every repetition, stop (`value` 0) and erase cancel a delayed or repeating play, and a length of 0 plays until stopped. The Xbox button light follows your agents as on xone, with no light rule: VibeConsole asks for it on the driver's socket (`light <pattern 0-4, 8 or 9> <brightness 0-50>`). Logs: `journalctl -u 'vibeconsole-xbox@*'`. `scripts/check-xbox-service.sh` checks all this in a virtual machine with a virtual controller (needs podman and KVM).

Headset audio over the 3.5 mm jack needs `xone`; under `xpad` it's reported as unavailable. On Bluetooth (xpadneo) the controller's buttons, sticks and battery level work; `vibeconsole doctor` says when LT and RT may not register (gilrs's default mapping). Rumble works there too: VibeConsole plays plain rumble (FF_RUMBLE) on the controller's own event device, which xpadneo and VibeConsole's own driver both take. It has no headset sound there (its firmware carries none over Bluetooth) and no Xbox button light (that needs xone over USB, cable or dongle); doctor names both. Unplugging releases held keys; after replugging, only the next fresh press fires.

---

## 📁 App profiles, favourites and presets

**App profiles** (**6 Apps & profiles**) work like Logitech G HUB: while an app is focused, its profile applies. A profile has a name, one or more app IDs (desktop IDs such as `firefox.desktop`) and **overrides only**: buttons it doesn't set keep their Default meaning. An app with no profile uses Default. The focused app comes from VibeConsole's GNOME extension; without it, the focused app is unavailable and Default applies. Switching profiles releases held keys first and rebuilds status lights.

- **Lock** pins one profile whatever is focused (also the Xbox button held for a second).
- **Export / import** write and read one file per profile. An import is validated in full before anything is saved.

**Favourites** (★, v7.8). In /configure, press **F** on a family or an action row to star it. Press **F** again to unstar it. Starred rows come first. **★ Favourites** opens each action's usual setup and marks missing rows as unavailable. Stars live in the config and survive assignment removal. Press **F** in App profiles to star a profile. Stars from v7 control slots move the first time Configure opens.

**Presets** save the whole setup by name and load it later, for one program or all programs. **Ask Claude for a profile** runs your installed `claude -p` and validates the reply like an import, then shows it for review; nothing is saved unvalidated and no API key is stored.

---

## 🔊 Application and audio actions

Launch application lists installed visible desktop entries by name and saves their exact identifier/path. GIO performs native desktop launching; VibeConsole does not run a parsed `Exec` line as a shell command. A successful launch request is separate from an observed window or application readiness. A failed launch says whether the entry is **missing** (file gone), **rejected** (hidden, NoDisplay, not for this desktop, or its TryExec program is missing) or **failed to start** (GIO's error). **Start or repair Wispr Flow** is also selectable here.

**Keys on your own keyboard (v7.9 ticket 333).** `/configure` → **Learn a key on your keyboard** turns a key such as Numpad 7 or F9 into a control with every action and gesture a pad has (Default only). The keyboard is never taken over: while VibeConsole runs, the window extension (version 5) catches only the picked keys, so the rest type as usual, and so does a picked key with Ctrl, Shift, Alt or Super. Pause, quit, a crash and the lock screen give the keys back. While you pick, a keyboard that can't be read (unplugged or busy) is skipped and a key on another still counts; the pick fails only when no keyboard can be read. Modifiers, lock keys, Esc, Tab, Enter and the arrows can't be picked. GNOME catches a picked key whichever keyboard sends it, VibeConsole's own too, so before VibeConsole presses a picked key itself (a shortcut, a step, a media key, a saved password) it takes that key out of the catch, and catches it again 250 ms after its last press, once it is let go (v9 ticket 117). A picked key can't send itself (GNOME ignores a second press of a key that is down), and a saved password waits until the picked keys are up. If GNOME doesn't answer, a saved password types nothing and says so; any other key is sent anyway. `vibeconsole doctor` has a **Keyboard keys** line. `scripts/emulate/check-keyboard-keys.py` checks the extension and the catching in an isolated GNOME.

**Second press (window control).** A launcher pad also chooses **Minimize** or **Close**. Each press asks the VibeConsole GNOME Shell extension about the app's windows: none → launch; minimized or behind other windows → restore and raise; focused → minimize or close (a polite close; the app may ask to save). GNOME on Wayland lets no ordinary app do this, so the extension does it inside GNOME Shell and offers it on the session bus as `org.vibeconsole.Windows`. `vibeconsole install` copies it to `~/.local/share/gnome-shell/extensions/vibeconsole@vibeconsole.local`; log out and in once, then run `gnome-extensions enable vibeconsole@vibeconsole.local`. `vibeconsole doctor` reports whether it answers. Without it, a launcher pad still launches and reports that minimize/close is unavailable. Windows are matched to the app by GNOME's own app tracking, so a press acts on all of that app's windows, including ones you opened yourself. Sequence steps only launch.

Audio choices are **Output volume up**, **Output volume down**, **Output mute**, and **Microphone mute**. Volume steps are selectable from 1–100%; ordinary output volume is capped at 100%. `wpctl` resolves the current default sink/source at activation, changes that exact object, and reads it back. Calibrated knob directions support audio actions per movement step.

These actions use **Trigger**, not synthetic hold/toggle semantics. A fresh pad/key press makes one request; holding, pressure, duplicate input, and stationary knobs do not repeatedly activate it. Configuration and explicit pause suppress mapped effects. Bounded/cancellable dispatch keeps key release responsive; pause/disconnect cancel pending work. Cleanup does not close launched applications or undo intentional audio changes.

---

## 🤖 AI coding controls

**Orca bots** can be agents too: 3 Agents › Add agent, then Orca bot, and pick one by name. It is saved by its Orca ID, so a new name in Orca changes nothing. Its row shows Orca's name for it and what it does: idle, working, finished, paused, gone (deleted in Orca) or unknown. Orca doesn't say when you have read a finished chat, so a finish older than the stale limit shows as idle. Only this computer's bots are listed. While a paired computer is off, Orca's list takes about 4 seconds: a bot's row then follows a few seconds later, and Esc stops the wait when you pick one. A prompt to a bot lands in its Home Chat as your own message (`orca agent send`), also while it is paused; a busy one takes it after its current turn. The notice says accepted only when Orca did, and nothing is sent twice. Go to it, or its jump (Orca › Jump to an agent), opens that chat. A bot takes only whole messages (Enter on). Tell an agent dictates to it too, unless its chat is asking you something (answer that in Orca first) or Orca can't tell.

**Agents** (3 Agents › **Agents**) have a name, a launch command, and a tmux window name; defaults are `claude` and `codex`. All agents run in one tmux session, `vibe`, which VibeConsole creates as needed: watch it with `tmux attach -t vibe`.

New actions in `/configure` → **Action family**:

| Action | What a press does |
|---|---|
| **Prompt** | Sends a saved prompt file. Target an agent (starts its window if missing, pastes with tmux bracketed paste, then optional Enter) or the **focused window** (copies with `wl-copy`, presses Ctrl+V or Ctrl+Shift+V on VibeConsole's keyboard, then optional Enter). Focus decides where a focused-window prompt lands; the clipboard's earlier text is put back after the paste (an empty or non-text clipboard keeps the prompt). |
| **Sequence of steps** | Runs up to 32 steps in order: ensure agent, prompt, command, launch application, shortcut, wait 100–60000 ms. A failing step stops the rest; a re-press while running is ignored. |
| **Choice knob** | Splits an absolute knob into 2–16 zones, one prompt each (e.g. `/model opus`). Resting 300 ms in a new zone sends that prompt once; sweeping sends nothing. |
| **Value knob** | Writes the knob position, scaled to min–max with chosen decimals, to a file as `0.42` plus newline (atomic replace), for your own scripts. The file must be inside your home folder; any other path is refused. |
| **Prompt sequence** | Tap 1 sends step 1, tap 2 step 2, and so on, with no size limit. Each step is a saved prompt or one written only in this sequence. After the last step, taps send nothing until the pad is held for one second, which starts over without sending. Sequences are saved by name and reused on any pad, each pad with its own position; a used one can't be deleted. Drained or replayed events never move the position. |
| **Terminal command** | Runs one command line with `sh -c` in a new `vibe` window named after the pad, in a chosen absolute directory, for example `sudo dnf update` (sudo asks for the password there; VibeConsole never stores one). The window stays open after it exits. If no terminal is attached to `vibe`, VibeConsole opens one (Ptyxis, else the first installed terminal entry) running `tmux attach-session -t =vibe`; if that fails the notice says **sent to tmux, not shown**. Risky: fires only after a one-second hold (every command, v7.9). |
| **Answer the waiting agent** (Agents) | Picks the tmux agent that needs you most (a decision before input, the longest wait first), selects its window (opening a terminal on `vibe` when none shows it) and turns the Xbox controller into the **answer layer**: D-pad arrows, A Enter, B Escape, X Shift+Tab (Claude Code's "allow for this session"), Y the next waiting agent, sent with `tmux send-keys` to the agent's own pane (the pane its hook last ran in, by pane id; a lone pane needs no proof), never to the focused window or the window's other panes. A split window whose agent pane can't be told is reported unavailable and gets nothing. A accepts with a tap only while the app named in 3 Agents › **My tmux agents are shown in** is focused and a tmux client shows `vibe`; otherwise A needs a one-second hold. It ends when no agent waits any more, when B is held one second, and on pause, a layer or program change and reconnect. The answer layer is edited like any layer (Learn an Xbox button › Answer layer). An agent in Rex or herdr-core (v9 ticket 164) is answered through its host's own command, `rex send-key` or `herdr-core keys`, to its own terminal by id, and shown as Go to shows it; one that can't be shown (no `zrex`) is still answered, and the screen says why. Just before each key the host must say that terminal still holds the agent: ended, a shell brought back or unreadable sends nothing and ends Answer mode with the reason, and so does a host that takes 2 seconds to answer. Whether you see it can't be told, so A and X always need the hold there. Only the arrows, Enter, Escape, Tab, Shift+Tab, Space, Backspace, Delete, Home, End, Page Up and Down, letters and digits can be sent; another key is refused by name. An agent on the app server, in T3 Code or in the older herdr can't be answered here: it is opened instead, or named by host. VibeConsole never reads, shows or speaks the question. No digits: Claude Code sends them to a question's "Other" row. |
| **Orca** | Orca IDE actions: **needs me** (`Ctrl+J`, then `Ctrl+1`), **jump to an agent** (`orca terminal list --json` resolves the handle, then `orca terminal switch`), and Orca's own shortcuts, sent only while Orca is focused. Runs Orca IDE's CLI only, never GNOME's screen reader `orca`. Orca-hosted agents light their own octave. When several sessions of one agent share a folder, adding the agent asks which one it is, and 3 Agents › the agent › **Choose session** changes it: state, jumps and prompts then follow that session (saved by Orca's session ID). If it ends, the row says SESSION ENDED and prompts are refused; no other session is taken. **Jump to an agent** lists such agents by name, so each can have its own pad. |

A launcher pad can also **hold to quit**: holding it for one second while the app's window is open and not minimized closes the app; letting go early cancels. Shortcuts can be **one-tap**: they fire once per press, however long it's held. The T3 Code family presses the keys of T3 Code's own key file, and an agent can live in T3 Code, Rex or herdr (3 Agents › Add agent; a new one starts out in Rex when it is installed). The herdr family goes to an agent in herdr or gives its app's open window a command through `herdr-app do`, never by keys; `scripts/emulate/check-herdr-real.py` runs it all against a real herdr-core. An agent VibeConsole starts gets a tab in Herdr's open window; when that has no space, VibeConsole makes one in the agent's folder (Herdr puts a shell in it), and Go to says so when it still gets none. The **Rex agent** family opens an agent that lives in Rex in a terminal with `zrex`; it is also a sequence step. It never starts the agent: one that was removed, moved to another host or isn't running, or a missing `rex` or `zrex`, opens nothing and is named. A second press while the terminal is still opening is ignored; a later one may open another. The **Codex and Claude apps** family opens a new session by the app's own link (`codex://new`, `claude://code/new`) with a saved prompt and a folder filled in, or goes back to a Codex chat by its pasted link (Ctrl+Alt+L in the app). You press send. A prompt too long for a link is refused (Claude: over 13,000 characters; Codex: a link over 120,000), and an app that isn't installed is named; Anthropic doesn't offer the Claude app for Fedora.

Prompts are plain UTF-8 files in `$XDG_CONFIG_HOME/vibeconsole/prompts/` (default `~/.config/vibeconsole/prompts/`); **New/Edit** opens a box inside VibeConsole (Enter: new line, Ctrl+S: save, Esc: cancel); Ctrl+E there opens `$VISUAL`, `$EDITOR`, or `nano` on the draft. Editing a saved prompt also shows Single use · on/off; Ctrl+T switches it, saved with the text on Ctrl+S. Content is read at press time; empty or missing files show an error and send nothing.

Any pad or piano mapping can fire **Held for 1 second (risky)**: an earlier release sends nothing, the screen shows arming progress, and pause, program change, disconnect, and exit cancel it. Prompt, command, and sequence actions fire once per press; pause cancels work not yet sent.

**Settings on other tabs** (each on the tab named):

- **Enter on an agent** (1 Live and 3 Agents): go to it, send it a saved prompt, close it when it has finished, or close it now (hold Enter or Ⓐ for one second). When something is wrong with it, the title says the cause and the fix, in the words of `doctor --all`; only tmux is asked then, for a second at most, so what another app hasn't told yet is "not known yet". 3 Agents adds its own rows: Edit, Remove, and what the host has (Choose session, Read last reply, Read its screen). "Close when finished" shows on the row in both and Enter undoes it; an agent that asks something is never closed by it. On one of the Other agents Enter offers only Go to it, and only when it is the one agent at work in its folder and runs in herdr or Orca; for the rest it says how to add an agent.
- **tmux and Rex agents pop up** (3 Agents, off as shipped; `tmux_popup` in settings.json): on, a tmux agent you start or go to shows in a terminal on session `vibe`, and a Rex agent VibeConsole starts opens in a terminal through `zrex` after its prompt is sent. A start by itself can also open a terminal. Each job opens its own terminals, and pausing cancels pending opens. A later prompt opens nothing. Off, they stay in the background. Opening one leaves its state as it is.
- **My tmux agents are shown in** (3 Agents): the app whose window shows tmux session `vibe`; answering an agent, A is a tap only while it's focused and tmux says a terminal shows the session (asked every half second without holding up a press; no answer in 2 seconds counts as no).
- **Default agent directory** (3 Agents): agents start there. Each agent can override it in 3 Agents › Agents (**Working directory**). Override, else default, else tmux's own default. A directory must exist when you save it.
- **Start Wispr Flow with VibeConsole** (8 System).
- **Start at login** (8 System › Login service): On/Off, the same as `startup-enable` / `startup-disable`; On also brings VibeConsole back after you quit (**Quit until next login** skips that). The row always shows the state read from `systemctl`.
- **Startup variables** (8 System; `NAME=value`): exported with `tmux -e` into every agent and command VibeConsole starts.
- **User variables** (8 System): `${NAME}` in a command's directory or an agent directory is replaced by the user variable, else the startup variable; an unknown name is refused when you save. Both lists are also exported into every agent's and command's environment, so command lines use them as ordinary shell variables (`"$NAME"`, quoted as you need). VibeConsole never rewrites a command line, so shell variables like `${f}` in a loop keep working.

Names are letters, digits and `_`, not starting with a digit; values are one line. Every save is atomic. An invalid entry shows **Not saved: …** and changes nothing.

**Caps Lock and saved passwords.** VibeConsole reads Caps Lock from the GNOME Shell extension before typing, even with no physical keyboard connected. It compensates for Caps Lock by swapping Shift for letters. When the extension cannot report the state, VibeConsole can use the keyboard LEDs if they agree and still reflect Caps Lock. LEDs used for VibeConsole status or an XKB layout indicator cannot serve as that fallback. If no reliable source is available, VibeConsole types nothing and says why. It also refuses to type with Caps Lock on if the XKB options are unreadable or change how Shift affects case. VibeConsole never presses Caps Lock to type a password. Recorded key sequences still follow the desktop's lock state.

**Passwords from varlock (v9 ticket 27).** A saved password can come from [varlock](https://varlock.dev), which reads encrypted `.env` files, Vault, Proton Pass and Bitwarden: 8 System › Saved passwords › **New password from varlock**. The config holds the folder and the item's name; after the PIN each press runs `varlock load --format json-full --filter <item> --path <folder>/`, types the value and drops it. varlock is found on PATH or in its own `bin` folder. A locked, missing or slow (15 s) varlock types nothing and says so; its own words are never shown, since they can quote a value. Forgetting the PIN also forgets which items were chosen, and from then on adding one means typing that password once. A varlock key file that no TPM or keyring protects is refused, before and after the call (`core/src/varlock.rs`; `cargo test -p vibeconsole-core real_varlock -- --ignored` tries the real one in a HOME of its own).

**Prompts** (**4 Prompts**) lists the saved prompts. **Read** shows one, **New** and **Edit** open your editor on a hidden copy that replaces the prompt only when the editor succeeds and the text is not empty, and **Delete** asks first and names every mapping or sequence that uses the prompt. Names cannot contain `/` or start with `.`. A prompt's text may say `${VARLOCK:NAME}` (v9 ticket 27: an item varlock gives when the control fires; one varlock calls a secret is refused and nothing is sent), `${SELECTION}` (what's highlighted) and `${CLIPBOARD}` (what was last copied). The last two are read with `wl-paste` when the control fires, and none is ever expanded again, saved, logged or spoken. Nothing highlighted or copied, over 20,000 characters or not text: nothing is sent and the notice gives only the size. Every focused-window prompt puts the clipboard's earlier text back 200 ms after pasting (text only, the same limits; an empty or non-text clipboard keeps the prompt), so Ctrl+V and the next `${CLIPBOARD}` still give what you copied. **Known limit:** nothing tells VibeConsole when the window has read the clipboard; an app that reads it later than 200 ms after Ctrl+V pastes your earlier clipboard text instead of the prompt, and with Enter on, submits it. Any of them in a command, directory, agent launch or name is refused at save. **Known limit:** a prompt to an Orca agent reaches Orca as `orca terminal send --text <prompt>`, so while that command runs (well under a second) another process of your own user could read the filled-in text in `/proc`; Orca's CLI (1.4.305) documents no stdin or file option for it. Mind that before sending a copied secret to an Orca agent.

**Single-use prompts.** A new prompt written as **Write your own, single use** or **Draft with AI, single use** is used up by its first successful send, by its own pad or as a step of a step sequence that succeeded: every assignment of it is cleared (as a Delete does), the file moves to the prompts folder's `done/`, and a note in `done/notes/` says which agent it went to, when, and the session id of that agent's latest hook event (an Orca agent's: the latest from its one live Orca pane; none for the focused window, or an Orca agent whose pane can't be told). A failed send changes nothing. **Prompts › Done** lists them: Read, **Open the note** to write the result, and **Restore** to put one back as a normal prompt (refused while that name is taken). The note is saved, the config change is one atomic save, and the file moves last; a failure undoes all of it. VibeConsole never reads the agent's reply. `mappings.json` v14 keeps which prompts are single use; older files have none.

**Status feedback.** Commands, prompts to an agent, sequences, launchers and Wispr Flow can show their state in the live pane (`Status Bank A Pad 5: running`). Turn it on per mapping in `/configure` (after **Fire when**). States: **sent** (press accepted, worker not done), **running** (the command's or agent's tmux pane is alive, the sequence is still queued or running, the app has windows per the window extension, or Flow's app process runs), **stopped** (none of that, e.g. after `tmux kill-server`), **failed** (the last press failed), **unavailable** (state cannot be read, e.g. launcher without the window extension). Running is re-read every 500 ms, never stored. Shortcuts, focused-window prompts, audio actions and knob dials have no observable state, so the option is not offered for them.

**Agent status.** 3 Agents › Reporting › the **Claude Code** / **Codex** row shows whether the hooks are installed and offers **Install (merge, with backup)**: it adds only VibeConsole's missing entries to `~/.claude/settings.json` (or `$CLAUDE_CONFIG_DIR/settings.json`) and `~/.codex/hooks.json` (or `$CODEX_HOME/hooks.json`), keeps every other setting and hook, writes `<file>.bak-vibeconsole-<time>` first, and refuses a file that is not valid JSON. **Remove** (shown only while something of VibeConsole's is in the file; v9) takes out `vibeconsole agent-event …` and the old `agent-status - …` entries, and puts back the Claude Code status line Install had wrapped (or takes `statusLine` out when there was none). Every other hook, setting, the key order and the file's permissions stay, after a backup like Install's. **Copy with wl-copy** is still there if you prefer to merge by hand. `vibeconsole doctor` reports both, so a reinstall that wiped `~/.claude` shows up as missing hooks. Codex runs new hooks only after you trust them in Codex; restart running agents after installing. Hooks call `vibeconsole agent-event claude` (or `codex`) with the hook's JSON on stdin (at most 1 MiB). It keeps only `hook_event_name`, `session_id` (letters, digits, `-`, `_`) and `cwd` (an absolute path) and drops the rest, prompt text and tool input included, unsaved and unlogged; the state comes from the event name. Install replaces the old `agent-status - <state>` entries, which still work. In a VibeConsole window it only reports from a live pane in that agent's own `vibe` window (VibeConsole sets `VIBECONSOLE_AGENT` there), so other Claude/Codex sessions, and processes that outlive the window such as Codex's shared app-server daemon, do not change status. A busy agent whose window is gone (it exited, or `tmux kill-server`) goes back to idle. **Old reports (v9):** Live, 3 Agents and every light read one state per agent. A report older than **Agent status unknown after** (3 Agents › Status light patterns, 1–1440 minutes, 30 as shipped) counts only while the agent's app confirms the agent is there (its tmux window, Orca, herdr, its app-server; for an outside session its process); otherwise it shows **STATUS UNKNOWN** with how old the report is, and lights nothing. The screen shows busy agents only, for example `Agents: claude thinking · VibeConsole NEEDS INPUT`. A finished agent is waiting for you, so it reads **NEEDS INPUT**, like a permission question; idle and exited agents are left out. Finished clears when the attached `vibe` session shows that agent's window or a mapping sends to that agent.

**Status lights** (3 Agents › **Status lights**, default On): while any agent is not idle, the controller's tempo, arpeggiator and octave lights show it. In v7 they show on every connected device, and keep showing on the others when one is unplugged: the Xbox button light and rumble have their own patterns per state, and your keyboard's Scroll Lock (or Caps/Num Lock) LED or a Razer light can show agent status too (put back on pause and quit). The RGB lights (a Razer keyboard, Nommo speakers and Firefly mousepad with OpenRazer's driver, and a Logitech G502's logo with logirgb) follow **one shared effect per state** and one shared **resting effect** (v7.7): pick the effect (off, static, breath with one colour, two colours or random, reactive, wave, spectrum, each with its settings), then its colour: a named one, **your own** (**Red**, **Green** and **Blue**, each 0–255, asked one after another), or a **Hex code** (`#rrggbb`). The shared list offers only effects every switched-on light shows; **Per device** gives one light its own effects instead, from everything it shows. An effect a light lacks is named and never written. **Keep effects in step** (on by default) makes breath and spectrum pulse together: VibeConsole writes them to the speakers and mousepad as colour frames from one clock (about 20 a second), and the G502 gets the same period. A Razer keyboard runs its own effect instead, sent once, so it may pulse out of time: that many frames made one answer wrongly and drop off USB. For the same reason its M light and lock lights stay on instead of blinking: only the RGB colour tells the states apart, and pressing a lock key can put a lock light out until the lights next change. Its RGB, M light and the lock lights wait until it has been connected for 5 s; a drop after that doubles the wait (up to 5 minutes, until 10 minutes pass without one), a drop during it starts it again, and the lights come back by themselves. An effect that sets none uses the **In-step period** row (1–20 s, default 4 s). A light whose frame write takes longer than a frame is named as unable to stay in step. Off, each light runs its own firmware effect. Status light patterns' first row, **Test the lights**, shows each state for 10 seconds on every light. Because nothing can read a Razer effect back, it goes back to the resting effect when idle, paused and on quit, with your keyboard brightness restored (the Razer keyboard shows each state at its own brightness, 0–255 per state; an outside session still busy or finished counts, so the keyboard rests only when every agent and session is idle); the G502 goes back to its own stored lighting. **Held keys (v9):** a key a pad or button holds down for 0.3 s shows on every switched-on light until it is let go: the Razer keyboard lights that key (white, or blue on a bright colour) on the state's colour; the speakers, mousepad and G502 turn that one colour, the Xbox button light goes to full brightness (half, where it already is full) and the lock LED lights. While an agent waits for you, the lights with one colour keep its signal instead, and so does the keyboard when that state's effect has no single colour. **Show held keys on the lights** in Status light patterns (on by default) turns this off for all of them; agent states still show. The Akai keeps its own pad feedback. The Razer G light is reported unavailable: lighting it turns on game mode. The **tempo** light says what the agent is doing; the **octave** light says which agent or folder it is (each agent's octave, ±1..±4, is set when you edit the agent; Claude +1, Codex −1). When every agent is idle, the program's own idle/pad feedback comes back; pausing, changing program and quitting restore the controller as usual. Status lights stay off in programs with piano mappings. They work the same in the login service as in a terminal, as `vibeconsole compare-modes` lists.

**Status light patterns** (3 Agents › **Status light patterns**) also set the Xbox button light per state: any of the controller's modes (**off, steady, blink, fast-blink, slow-blink, slow-pulse, fast-pulse**), **tempo-slow / tempo-fast** (VibeConsole blinks it at the slow or fast BPM, like the MPK's tempo light, at most 8 changes a second), and a **brightness 0–50** (xone starts at 20; running and paused keep the brightness it had). slow-blink is also the paused light. Keyboard rows offer only off, steady, slow-pulse, fast-blink and blink. For the MPK they choose what each state shows: the tempo light **off / slow / fast** (two BPM values on the same screen, default 50 and 240) and the octave light **off / steady / blink / alternate** (the agent's octave and its opposite, twice a second). Defaults:

| State | Claude's signal | Tempo | Octave | On screen |
|---|---|---|---|---|
| Needs a decision | asks a multiple-choice question (`PreToolUse` on `AskUserQuestion`) | fast | alternate ± | `DECISION` |
| Needs input | asks permission (`PermissionRequest`, reported at once) or opens a form | fast | steady | `NEEDS INPUT` |
| Thinking | prompt sent, or a tool finished (`PostToolUse`) | slow | off | `thinking` |
| Finished | answered, waiting for your next message | off | blink | `NEEDS INPUT` |

An agent in tmux says finished for at least 5 seconds, and until you go to it, prompt it, or use a terminal that shows its window (a key, a click, or coming back to it when tmux's `focus-events` is on). A terminal that is only open doesn't count.

The most urgent busy state that has a tempo sets the shared tempo light (decision > needs input > thinking > finished). For the octave, alternate beats steady beats blink; when several agents show the same pattern they take turns about once a second. A state whose octave is off can't tell you which agent it is, and the screen says so. Codex has no decision signal, so it uses the other three. Blink speeds have not been checked on the controller yet (archive/tests/v5/07).

**Pi, OpenCode and Oh My Pi (v9):** these have no hook settings, so Install writes one file of VibeConsole's own that the agent loads by itself, and changes nothing else: `~/.pi/agent/extensions/vibeconsole-pi.ts` (or under `$PI_CODING_AGENT_DIR`), `~/.config/opencode/plugins/vibeconsole/tui.js` (or under `$OPENCODE_CONFIG_DIR`; OpenCode 2), `~/.omp/agent/extensions/vibeconsole.ts`. **Remove** takes it away; a changed copy is kept as a backup, never deleted. The files are `core/agents/*`; they send event names to `vibeconsole agent-event`, and context, model and cost to `vibeconsole statusline`. A `pi -p` run reports nothing; as the default agent, Pi answers an Ask with read-only tools. OpenCode's part runs in its window and reports the session shown there, because its server plugins run in one background service for all windows. An agent with no hook starts like any other; its state comes from the app it runs in (Orca, Rex, herdr, T3 Code). Another agent that can report needs one entry in `status::TOOLS`.

**Sessions outside VibeConsole** (3 Agents › **Status light sources**): Claude Code and Codex sessions VibeConsole did not start, for example in VS Code or another terminal, can light the controller too. Add a **folder** (absolute; sessions working in it or below count, the most specific folder wins) with its own octave; a new folder gets the first unused octave. **Every other session** (default Off) catches sessions no folder matches. The octave says which source, the tempo says the state, so give each source its own octave (the list warns when two share one; there are 8). These sessions report through the same hooks: each hook sends its `session_id` and working directory, VibeConsole keeps one state per session, and a source shows its most urgent session. A session ends on its `SessionEnd` hook or when its Claude/Codex process is gone. Installs from before this need **Install** once more to add the newer hooks (`SessionEnd`, `PreToolUse`, `PermissionRequest`, `PostToolUse`); `doctor` names any that are missing. On screen, a session is named by its project: a listed folder's last component, or for Every other session the session's own folder (`/home/you/Documents/VibeConsole` shows as `VibeConsole thinking`). It disappears from the line when that Claude or Codex exits. Every other session also counts the editor you are working in (for example Claude Code in VS Code), so its lights follow that session too.

---

## 🏷️ Program names and musical feedback

`/program-name` accepts **1–16 printable ASCII characters**, requires review, changes only the stored name field, and verifies readback. Empty, unsupported, and overlong names are rejected without truncation. Duplicate names are allowed because numeric slots identify mappings. Stored renaming does not itself refresh current RAM; reselect deliberately when that refresh is wanted. Power-cycle persistence is separate from successful readback.

`/feedback-idle` saves independent preferences for each compatible program. Old single-program idle settings migrate to Program 1 only; other programs default to Unchanged. Optional per-pad feedback supports octave offsets or absolute octave (-4..+4), tempo (1..300 BPM), and arpeggiator On/Off.

Offsets use the fresh controller baseline and do not accumulate. The most recently activated remaining owner wins independently for each setting; release falls back to the remaining owner or idle settings. Active tempo feedback forces arpeggiator On. Idle tempo with arpeggiator Off may be stored without requesting blinking.

These are **real musical settings**, not independent pad LEDs. Temporary feedback writes current RAM (protocol target 0), not stored programs 1–8. Piano contexts reject musical feedback. Pause returns compatible feedback to idle; handled quit restores owned original fields when the controller remains available. Fresh reads protect unrelated fields and reject stale settings. Disconnect cannot guarantee restoration over a missing connection; forced termination cannot execute cleanup.

`/feedback-check` remains a bounded trial for the confirmed original Program 1 Note-mode setup. Its snapshot, sent-update, readback, and restoration messages are separate from physical observations. Protocol “Program 0” means RAM, not a ninth selectable program. The tested octave +1 was not retained across USB power loss; computer-reboot and tempo/arpeggiator persistence remain unmeasured.

---

## 🎙️ Wispr Flow

**Hold to talk** (2 Mappings › /configure › Voice) holds Flow's push-to-talk shortcut while its control is held and lets go on release and on every transition (pause, layer, program, reconnect, quit). Record the shortcut once in 8 System › Hold to talk › **Push-to-talk shortcut**: VibeConsole can't read Flow's own setting. Each Dictation app keeps its own there (settings.json: `flow_shortcut`, and `app_shortcuts` for Handy, OpenWhispr and Vocalinux): with one recorded, Hold to talk holds it instead of asking that app itself. **Check that speech becomes text**, below it, asks for three random words in an empty box and passes only when two of them arrive as text; nothing of it is saved or logged. A shortcut Flow can't use is refused with the reason, as Flow's docs give its rules: it needs a modifier (or is Caps Lock alone), has at most three keys and never both the left and right version of one key; a settings.json holding one loads with none recorded and a notice. The official AppImage on Wayland takes its shortcut through the desktop's GlobalShortcuts portal, which can't bind modifiers alone (Shift, Ctrl+Shift): recording one there saves nothing and offers Ctrl+Space or Caps Lock, for VibeConsole only (set the same in Flow); one saved earlier stays and is listed in 8 System › Problems and `doctor`. On GNOME, the keys the user approved in the desktop's dialog start dictation, whatever Flow's own settings show. VibeConsole reads them (`gsettings`, only the push-to-talk entries in Flow's `linux-helper-approved-shortcuts`, so stale ones don't count) and warns in the same places when the recorded shortcut is none of them, naming both; nothing is changed. It counts left and right modifiers as one, and says "Not verified" when the keys can't be read or compared (another desktop, a key it has no name for, GNOME keyboard options that may move keys, or letters and the right Alt when any layout but US is set up). The old RPM and X11 take modifiers as before, and where the Flow package, session or portal can't be established the menu says "Not verified". With none recorded, or Flow not running, a press is refused with the reason, nothing is held and Flow isn't started. A quick double press reaches Flow as its double tap (hands-free), so Hold to talk can't share an Xbox button, pad or pedal with a double-tap. A **sustain pedal** on the Akai is a button (Learn a knob, press it a few times: a control that only sends 0 and 127 is offered as a pedal; pressed at 64 or above) and takes any action a pad takes. Or, with the old RPM or on X11, map a pad to **Shift / hold** with Flow's Shift push-to-talk binding. **Start or repair Wispr Flow** (menu or pad action) creates/retains the virtual keyboard, releases keys and pauses output, starts Flow if it is not running or performs one graceful quit/reopen if it is, then checks its helper: the old unofficial RPM's must open the current device; the official AppImage's opens no keyboard device (it takes keys through the desktop's GlobalShortcuts portal), so only its start is checked and whether Flow hears VibeConsole's keyboard is reported as not checkable. On confirmed capture the session returns to running if it was running; on failure it stays paused and shows the failed stage. Mappings saved with the old separate start/repair actions load as this command.

**Handy** (github.com/cjpais/Handy, offline) can replace Flow: 8 System › Hold to talk › **Dictation app** › Handy. Hold to talk then sends `handy --toggle-transcription` on the press and again on the release (only when VibeConsole sent the first); Handy has no separate start and stop. Any transition while it records sends `handy --cancel`, and the release after it sends nothing. With Handy not running a press is refused ("unavailable: Handy isn't running") and nothing is sent. Every Handy call is limited to two seconds (`timeout`; one that ignores the stop is killed a second later, so the session waits three seconds at most): a hung Handy is stopped and Hold to talk says "process: Handy didn't answer in time". A press that timed out also says to check Handy's recording indicator: the late toggle may have reached it, and nothing more is sent to a Handy that just hung. `doctor` names the dictation app and whether it's running. Handy's README says its Wayland support is limited.

Automatic Flow startup is On by default. VibeConsole creates its keyboard first, starts Flow if closed, or performs one graceful quit/reopen if the old RPM's Flow is already running; an official AppImage Flow already running with its helper is left as it is (its shortcut portal hears new keyboards); a helper still missing after about 5 seconds gets the same quit/reopen, once, and only when Flow is seen not recording (unknown leaves it alone). Output waits for the helper check; `--paused` stays paused. If Flow is not installed, startup continues and the header reports it. The menu setting controls both interactive and service startup.

The repair path requests the intended app's graceful quit, waits boundedly for the app/helper to stop, and launches it again. It does not force-kill processes, reset settings, modify third-party files, or restart unrelated apps, and it never retries in a loop.

Ordinary configuration, pause/run, context changes, and MIDI reconnect retain the virtual keyboard without another automatic Flow repair. If startup recovery fails, its stage and manual fallback are reported and output stays paused: fully quit Flow, keep VibeConsole's keyboard ready, reopen Flow, test your Flow push-to-talk key, then select Run. Neither helper check is proof of listening or dictated text.

VibeConsole finds Flow by its launcher, preferring the official `ai.wispr.Flow.desktop` (install: `curl -fsSL https://dl.wisprflow.com/wispr-flow/linux/install.sh | bash`) over the old unofficial RPM's `wispr-flow.desktop`, and starts it through GIO, so the login service needs no `~/.local/bin` on its PATH. A repair keeps the Flow that runs: it reopens it with a launcher whose `Exec` names that same installation, whichever is preferred. It quits nothing when no visible launcher does (a launcher that runs a script doesn't say which Flow it opens) or when the running Flow changed meanwhile. Another Flow coming up instead is reported as a failure and left running. The official app and helper run from a mount folder (`.mount_Wispr…`) that changes at each launch; they are matched by that layout, never a fixed path. Without FUSE an AppImage runs extracted (`appimage_extracted_…`): VibeConsole sees that Flow running, but repair refuses to quit it, since the copies share one folder that is deleted on exit. Its graceful quit runs the AppImage that started it (its AppRun's `APPIMAGE`, trusted only when that process's `APPDIR` is Flow's own mount folder) with `--quit-app`, as the launcher's own Quit action does. The RPM adapter keeps its inspected `/usr/lib/wispr-flow` paths. `doctor --all` names the launcher it would open and whether Flow runs. Flow updates may require rechecking both. An app profile for Flow uses `ai.wispr.Flow.desktop` (its window class `wispr-flow` matches the launcher's `StartupWMClass`). Manual Start/Repair and ordinary continuity passed V2 user acceptance in guides 13–15; automatic startup awaits its V3 live guide.

---

## 💻 CLI commands and installation

Use `./target/debug/vibeconsole` for the current local build. After installation, use `vibeconsole`. Equivalent Cargo invocation: `cargo run --locked -- COMMAND` (omit `-- COMMAND` for the default session).

| CLI command | Purpose |
|---|---|
| `vibeconsole` | Interactive session with automatic detection and running intent |
| `vibeconsole --paused` | Interactive detection with output explicitly paused |
| `vibeconsole run` | Start the interactive run workflow |
| `vibeconsole --needs-me` | Interactive session, opened on What needs me? in 3 Agents. What the button "What needs me?" starts from the login service |
| `vibeconsole list` | Read saved assignments without opening MIDI |
| `vibeconsole detect` | Direct Note/event detection view |
| `vibeconsole get` | Direct Note inspection in the original context; use interactive `/get` for others |
| `vibeconsole configure` | Direct configuration menus; use the interactive session for program-aware setup |
| `vibeconsole feedback-read` | Read/validate current RAM musical settings without changing them |
| `vibeconsole agent-event <claude\|codex>` | Report a hook's event from its JSON on stdin; keeps only event name, session id and folder (called by hooks; opens no MIDI or keyboard) |
| `vibeconsole agent-status <agent\|-> <state>` | Record `idle`, `thinking`, `needs-input`, `needs-decision`, `finished` or `ended` for an agent (called by hooks; opens no MIDI or keyboard) |
| `vibeconsole agent-add [--save] --bot <name> \| --self [--name <agent>]` | Add an Orca bot, or the session it runs in (Orca, tmux session `vibe`, herdr or Rex), as an agent on a free octave light. Shows the change; saves on a yes in a terminal, or with `--save`. `--self` is refused, with the reason, when VibeConsole wouldn't find this same session again. The skill `vibeconsole-add-agent` runs it and the next two ("add yourself") |
| `vibeconsole agent-rename [--save] <agent> <new name>` | Rename an agent in every mapping, profile, sequence, jump and light that names it, in one save |
| `vibeconsole agent-remove [--save] <agent> [--clear \| --move-to <agent>]` | Remove an agent. Lists what names it, then clears that or moves it to another agent |
| `vibeconsole needs-me` | What waits on you, the oldest first, then what finished, is paused, unknown, working or at rest, for every row of 3 Agents, with the same states. The skill `vibeconsole-what-needs-me` reads it ("what needs me?"). Read-only: it prints no prompt or reply, only a conversation's title |
| `vibeconsole catch-up` | What finished, failed and waits on you since the last catch-up, or today (`--today`: always today), each agent once, with the start of its last reply: from Orca, from T3 Code, or from the end of the session file Claude or Codex keeps (found by the session's ID). Several you started by hand that finished in one folder are one row, with each one's reply, time and program under it: the newest five told, the rest counted. What can't be read is listed with the reason, such as another program's agent, a turn that still runs or a compressed file. Only the time is kept, in `~/.local/state/vibeconsole/catch-up`. The skill `vibeconsole-catch-me-up` sums it up ("catch me up") |
| `vibeconsole what-works` | The list of 8 System › What works here as plain text, to paste into a question or a bug report: the version, the counts, then every feature as ✓ works, ! needs a step (with what to do after →) or ✗ unavailable, with why. The page and the command use the same rules and words. Read-only: it starts, sends and repairs nothing, runs beside the login service, and says a fact it can't read is unknown |
| `vibeconsole doctor` | A checklist, one line per area (🟢 works, 🟡 works with limits, 🔴 missing, with the reason); the first line says whether the installed build matches this source when run in the repo. `doctor --all`: every check's line (session, devices, configuration, prerequisites, the window extension, each agent tool's status hooks, with "CLI not found" when its program isn't on PATH), and each agent with the state 3 Agents shows, what Orca reports for it, the one cause when they differ or it isn't there, and the fix; Orca's terminals and bots that no agent stands for come last, or one line that they couldn't be listed, unless an agent's line says so; without Orca IDE it isn't asked. A cause it can't prove is "cause unknown". A program counts as installed when an absolute PATH folder has a file of that name that can be run; 8 System and the actions look the same way. The Agent hooks row turns 🟡 only for a tool whose CLI is installed |
| `vibeconsole install` | Copy the invoking executable to `~/.local/bin/vibeconsole` |
| `vibeconsole uninstall` | Remove managed installation/service; preserve mappings |
| `vibeconsole startup-enable` | Opt into the managed user service without starting it immediately; old flags are accepted and ignored |
| `vibeconsole startup-start` | Start the managed service |
| `vibeconsole config check` | List the config's warnings and what the next save would upgrade; changes nothing |
| `vibeconsole config restore` | Bring back the files from before the last upgrade (asks first; VibeConsole must be closed) |
| `vibeconsole startup-status` | Show service status, then `Run state:` running (with the program) or paused and why, as the service reports it; while it retries Wispr Flow at login, the try (`trying Wispr Flow, try 3 of 12`; slow tries make fewer) and the seconds since the first one |
| `vibeconsole startup-stop` | Stop the service |
| `vibeconsole startup-disable` | Disable and stop the service |
| `vibeconsole daemon` | Headless program-following runtime used by the optional service; old flags are accepted and ignored |
| `vibeconsole xbox-driver <xpad\|xone>` | Switch the Xbox controller's driver (as root; 7 Xbox › Xbox driver runs it through pkexec) |
| `vibeconsole xbox-driver-switch <xpad\|xone>` | The 7 Xbox page's switch from a terminal: asks `[y/N]`, then says which driver holds the controller |
| `vibeconsole xbox-light-rule <install\|remove>` | The udev rule that makes xone's Xbox button light writable (as root) |
| `vibeconsole uinput-access install` | Load uinput if needed and add the udev rule that lets the signed-in user send keys, after reboots too (as root; 8 System › Problems runs it through pkexec) |
| `vibeconsole --help` / `-h` / `help` | Show grouped CLI help (colored in a terminal; plain when piped or with `NO_COLOR`) |
| `vibeconsole --version` / `-V` / `-v` / `version` | Show the version, spec version, last ticket and commit |

`mise run install` (it runs `scripts/install.sh`) does a full update in one step: it builds the release binary, stops the login service and any terminal session cleanly, installs, and starts the service again if it was running.

Install/update after quitting the running VibeConsole session:

```bash
cargo build --locked
./target/debug/vibeconsole install
~/.local/bin/vibeconsole doctor
```

Ensure `~/.local/bin` is on PATH. Rebuilding alone does not update the installed executable. Installation does not enable/start login startup. One runtime owns MIDI, keyboard output, and editing. If the login service owns them, `vibeconsole` pauses the service for the session and starts it again when you quit; any other second session is refused. `list`, `doctor`, `agent-status` and the `startup-*` commands never stop the service. Keep ordinary editing in the same foreground session to preserve keyboard continuity.

### Local control socket

The terminal session and login service expose `$XDG_RUNTIME_DIR/vibeconsole/control.sock` with mode `0600` in a `0700` folder owned by this user. Send one UTF-8 line per connection and read one reply. The socket accepts up to ten requests per second across clients. Requests while paused or transitioning get an `error` reply and expire with the connection.

- `state` returns `ok running` with the active MIDI and Xbox programs and Xbox layer.
- `agent <name> <state>` updates a configured agent using the same states as `vibeconsole agent-status`.
- `press xbox:A` taps the active assignment for Xbox A. Use names from Detect, such as `xbox:D-pad up`, or `pad:1` through `pad:16` for Bank A then Bank B of the verified Akai program. Risky assignments and controls that are already held are refused.

`agent` and `press` return `ok` when accepted. A refusal starts with `error` and gives the reason.

### Optional login service

The service follows the controller's verified program, applies saved feedback only after verification, and uses the saved Flow startup setting. Unmatched programs stay inactive; piano mappings require interactive confirmation and remain inactive in the service. Re-run `startup-enable` to replace an older managed unit that passed flags.

```bash
vibeconsole startup-enable
vibeconsole startup-start
vibeconsole startup-status
journalctl --user -u vibeconsole.service
vibeconsole startup-stop
vibeconsole startup-disable
```

Only opt in when this scope matches your setup. Live login behavior remains unverified. Service configuration is inspectable/removable, unmanaged units are not overwritten, and mappings survive uninstall. Opening `vibeconsole` while the service runs hands over: the service stops cleanly, the session opens, and the service starts again when you quit. Each handover creates a new keyboard, so Flow is restarted once each way.

**Running in the background.** The service has no screen: notices, errors and status feedback lines (`Status Bank A Pad 5: running`) go to `journalctl --user -u vibeconsole.service`. When it starts the `vibe` tmux server or opens a terminal, it does so in its own systemd scope (`systemd-run --user --scope`), because stopping a service kills everything left in its group. Agents, commands and opened terminals therefore survive `vibeconsole startup-stop`. Apps launched from pads (including Wispr Flow) and `wl-copy`'s clipboard owner get their own scope too, so they also survive a stop. After a Flow pad's capture, the service resumes output for any detected non-piano program.

---

## 💾 Saved configuration

The configuration lives in `$XDG_CONFIG_HOME/vibeconsole/`, or `~/.config/vibeconsole/` when the variable is unset/empty, as one JSON file per topic (v7.7): `mappings.json` (mappings, grouped by Akai program, other MIDI device, and Xbox program and layer, each program with its own idle feedback, name and mouse; profiles, lock, favourites, saved sequences, user variables), `devices.json` (MIDI devices, stick tuning, headset), `lights.json` (every status light and RGB device), `agents.json` (agents, their default folder, the default agent) and `settings.json` (theme, Agents view, AI usage sharing, Flow at start, Flow's push-to-talk shortcut, the app tmux agents are shown in, the dictation app, startup variables, the minutes after which an agent's status is unknown). Each carries its own `version`, is validated in full (an invalid file is refused naming the file and the field, and stays as it was) and is saved atomically; a save writes only the files that changed, all or none, and History keeps the files each save replaced as one step, with the names of a prompt the save renamed, so Undo renames its file and presets back too. The defaults ship in `core/defaults/*.json`, built into the program. The configuration directory must be absolute.

**A new format (v9 ticket 11).** The first save after an update that changes a file's `version` first copies the old files to `history/before-upgrade-<time>/`. `vibeconsole config check` says what that save will change and lists the config's warnings (two controls with the same shortcut in one program, a prompt with no file, an unknown `${VAR}`, a sequence that runs a command without a hold), and changes nothing. `vibeconsole config restore` puts the newest such copy back after you type `yes`, with VibeConsole closed; the files it replaces are kept in `history/before-restore-<time>/`. A save of several files is first written to `.unfinished-save.json`; the next start puts back the files from before a save that was cut off (a file changed since is left as it is), and the read-only commands read through it.

On its first start a v7.7 build moves an existing `mappings.tsv` (any version) into the five files once: it writes them, loads them back and compares, and writes nothing if anything differs. `mappings.tsv` is left exactly as it was, as the backup, and is never read again; `vibeconsole doctor` lists each file and whether it loaded. Hooks and the read-only commands (`describe`, `compare-modes`, `doctor`) read an unmoved `mappings.tsv` as it is and leave the move to the session.

VibeConsole was previously named **KeyAI**. On first start, an existing `keyai/mappings.tsv` is copied to the new location (the old file stays as a backup) and old `keyai-mappings-v*` headers remain readable. An earlier install is replaced with `keyai uninstall`, then `vibeconsole install`.

Every older `mappings.tsv` remains readable for the move: up to version 34 (v7.7 added the speakers, mousepad and mouse RGB lines) the TSV held, from v7 (versions 16–31), devices, Xbox layers and programs, app profiles, prompt sequences, keyboard lights, Xbox light brightness and modes and more, versions 16–31). Up to version 15 that covered: status-light patterns and the slow/fast tempos (ticket 17; older files take the first agent's tempos), status-light folder sources and Every other session (ticket 16), the Status lights setting and each agent's status-light octave (ticket 14), on top of the Settings pane's agent directories and variables, the launcher second-press choice and status-feedback column (V6), agents, the risky flag, the V5 actions, relative-knob mode, the automatic Flow startup setting (default On), per-program idle preferences, numeric contexts, labels, input calibration, actions, shortcuts, and feedback. Older files load with the default agents, nothing risky, Status lights On and Claude +1 / Codex −1. Builds older than v7.7 cannot read the JSON files; they still read the kept `mappings.tsv`, which no longer gets your changes. Agent status lives in `$XDG_RUNTIME_DIR/vibeconsole/agent-<name>`, not in the configuration. Validation precedes saving; each private temporary file is written/synced before replacing its file. Failed saves preserve the prior valid files. Active holds and toggle states are never saved.

Do not concurrently edit an active configuration. A process killed during a save leaves all the old files or all the new ones; a power loss is not tested. The manual test setup (`docs/README.md`, local only) backs up the configuration first so test assignments do not overwrite everyday mappings.

---

## 🩺 Troubleshooting and limits

| Symptom | Action or explanation |
|---|---|
| No controller / no port | Check USB and `vibeconsole doctor` (MIDI identity); close MIDI editors that reconfigure the controller |
| Current program unresolved | Wait for detection; identical presets or edited RAM may require explicit `/prog-select` |
| First tap does nothing | Check the header says `RUNNING` and the program is verified; a pad held through Run/resume fires only when pressed again |
| Unexpected pad identity | Inspect emitted channel/note/release; do not assume the original bank labels apply to every preset |
| Cannot create keyboard | Repair `/dev/uinput` access in 8 System › Problems, or run `sudo vibeconsole uinput-access install`; do not run the full application as root |
| Cannot record shortcut | Check the named physical keyboard node's read permission or select keys through menus |
| Shift works in an editor but not Flow | Use **Start or repair Wispr Flow**; verify actual push-to-talk separately. Official AppImage: check Flow's shortcut was approved in GNOME's shortcut dialog (`doctor --all` says whether it is the one recorded in VibeConsole) |
| Installed command behaves differently | Rebuild, quit VibeConsole, then install the new local executable |
| Program changes feel delayed | Allow polling plus response/re-identification time; check the verified header before playing mapped controls |
| "Knob turned faster than its action runs; extra steps skipped" | A fast knob turn sent more steps than the action queue holds; the extra steps were dropped and output keeps running. Turn more slowly for exact steps |
| "Flow is still being reopened; press again in a moment" | A cancelled Flow repair is still closing or reopening Flow (up to about 8 s). Actions pressed meanwhile are refused and never run later; shortcuts, pause and Panic still work |
| A launcher pad does not minimize, close or restore | Check `vibeconsole doctor` says the window extension is answering; after installing or updating it, log out and in once |
| Status lights do not show | 3 Agents › **Status lights** must be On, and the header `RUNNING` on a verified program without piano mappings |
| Xbox controller not seen | Check `vibeconsole doctor`; another program (for example Steam) may hold it; try the other driver in 7 Xbox › Xbox driver |
| Xbox headset or button light unavailable | Both need the `xone` driver; the light also needs **Xbox button light rule** installed |
| Buttons do something else in one app | That app has a profile; check 6 Apps & profiles, or unlock a locked profile |

Unsupported or unverified areas include live relative-knob editor acceptance, wrapping absolute knobs, absolute-volume mapping, CC/Program Change pad holds, joystick system actions, indistinguishable joystick directions, brightness actions, hardware-verified status-light blink rates, readiness detection for agents (sequence waits are fixed), independent pad LED control, and direct Flow listening-state integration. The desktop app (v9) is not available yet. Other desktop environments and MIDI devices other than the Akai have not been verified live.

Suspend/resume, forced-kill recovery, real output-backend failure recovery, and full daily-use acceptance remain open. Exact program matching also means externally transposed/edited RAM may need deliberate recovery; do not treat the older piano-transposition procedure as approved under the new monitor.

---

## ✅ Verification and acceptance

`mise run check` runs formatting, check, the Rust tests, Ruff's undefined-name check, the PTY terminal check and the installation check, the last two under bwrap, safe to run with the login service running. `mise run pty` refuses to start without bwrap (`scripts/needs-bwrap.sh`). Reproduce with `mise run check` (`mise run gate`: cargo-gate, or the same stages with plain cargo where it isn't installed; then `mise run pty`), or step by step:

```bash
mise run gate
cargo build --locked
uv run scripts/check-terminal.py
uv run scripts/check-installation.py
uv run scripts/emulate/check-akai.py
uv run scripts/emulate/check-xbox.py
uv run scripts/emulate/check-crash.py
uv run scripts/emulate/check-login-service.py
```

**Emulators (v7.8 ticket 01).** `scripts/emulate/akai.py` plays an Akai MPK mini 3 from Python (`akai.pad(1)`, `akai.knob(3, 64)`, `akai.joystick(0, 1)`, `akai.key(60)`, `akai.program(2)`) on an ALSA port named `VibeConsole emulator · MPK mini 3`, and answers the program read/write/select SysEx from `testdata/mpk-mini3-programs.hex`. `vibeconsole --emulated <dir> [session command]` (or `daemon`, the login service's own loop, v9 ticket 195) is the only run that picks it: HOME and XDG_RUNTIME_DIR move into `<dir>`, no owner lock is taken (the login service keeps running), keys and pointer moves go to `<dir>/output.log`, external programs are recorded in `<dir>/tools.log` instead of run, journal lines are kept in `<dir>/journal.log`, and no light, LED or rumble reaches a real device. A normal run and the login service never pick the emulator's port. `scripts/emulate/xbox.py` (ticket 02) is a uinput Xbox controller named `VibeConsole emulator · Xbox Controller` with the user's xone controller's codes, ranges and ids (`xbox.press("A")`, `xbox.stick("left", 0, 1)`, `xbox.trigger("RT", 0.5)`, `xbox.dpad("up")`, `xbox.guide()`); every program sees a uinput device, so it refuses to start while any running VibeConsole was built before commit 7d505be (which skips emulated gamepads by their kernel name). Checks drive the run through `scripts/emulate/run.py`, which reads the PTY all the time (a full PTY blocks the app's draw and its loop). gilrs 0.11 drops a trigger's first pull when it lands on exactly 1.0 in one report; the checks step through 0.5.

**Checks side by side (v9 ticket 151).** Each terminal, installation and emulator check runs its own copy of the debug build (`scripts/program.py`; `target/vibeconsole-check-*`, removed when the check ends), so a `cargo test` beside it can't swap the program; a test-only build is refused before anything starts. A check with an Akai emulator is alone among the emulated runs: the others wait for their turn (`scripts/emulate/turns.py`, up to 5 minutes, naming the process they wait for). Checks without one run side by side. `VIBECONSOLE_BINARY` runs a check on another build, as it is. Only `kill -9` leaves a copy behind; delete it by hand.

**Other systems (v9 ticket 14).** VibeConsole runs on Linux only. Each push to master runs `cargo check` for Windows and macOS (`.github/workflows/windows-check.yml`) and shows how many errors are left in the log and the run's summary; it never marks master red. `.github/scripts/count-errors.sh Windows x86_64-pc-windows-msvc` counts them here, after `rustup target add x86_64-pc-windows-msvc`.

An emulator pass is an agent-test pass only; anything seen on real hardware stays a developer test.

**The refactor's safety net (v9 ticket 09).** `cargo test` compares today's behaviour with what is stored: the recordings in `testdata/replay/` (keys, actions, the status light, changed config lines, with hard trigger pulls, stick gestures and Xbox button combos on the session's stopped clock; `REPLAY_UPDATE=1 cargo test recorded_sessions` rewrites them), the ten tabs in `src/terminal/snapshots/` (`INSTA_UPDATE=always cargo test main_menus_look`), and the design guard's numbers (`the_design_only_gets_simpler`), which only go down. By hand: `mise run press-times` (how long an emulated press takes to become a key) and `mise run real-config` (your own config, only read, saves back unchanged). The refactor's decisions are in `docs/adr/`.

The mise tasks: `install` (build, stop, install, restart the login service), `check` (it also runs `python-names`, Ruff's undefined-name check on the emulator scripts), and `pty` (debug build, then the PTY and installation checks through uv). A git-ignored `mise.local.toml` can add personal tasks.

Rust checks use recorded/simulated MIDI, keyboard, feedback, application/audio, and Flow operations. PTY checks isolate configuration/runtime paths and block access to real MIDI. Installation checks use isolated paths/fake service requests. These checks do not establish physical indicator changes, actual desktop effects, or working dictation. The release-timing check needs local Unix socket support.

| Area | User-observed acceptance |
|---|---|
| Existing pads, recording, hold/toggle/shared keys, pause/release, feedback/restoration and MIDI reconnect | Approved within the recorded original/ticket-specific scopes |
| Program contexts and piano hold/toggle/shared ownership | Approved; guide 07 passive arpeggiator observation approved; octave transposition remains pending |
| Hardware selection, naming/validation/restore, independent idle and feedback cleanup | Guides 01–05 approved for the tested build; later automatic-following behavior is separate |
| Automatic detection/following while paused | **Guide 23A approved:** physical Program 3 detected at startup; physical Program 1 followed while retaining PAUSED |
| Automatic following while running, offline switch/restart, and held cleanup in the new flow | **Guide 23B/C approved** |
| Knobs, app launching, output audio, microphone mute, Flow start/repair/continuity, and installed startup/ownership | V2 guides 08 and 10–16 approved; V3 automatic Flow startup and multi-program service await live guides |
| V5 AI coding controls (agents/tmux prompts, focused-window prompts, commands and risky hold, sequences, choice/value knobs, agent status) | Built in V5; prompts to agents, step sequences and agent status from hooks were since checked live in v7.7–v7.9 developer tests |
| V6 (stage-named errors, first-press pads, one Flow command, replace warning, launcher errors and window control, command terminals, status feedback, Settings, variables, Prompts pane) | **All 13 V6 live tests passed** (2026-10-23/24) on the MPK mini 3 under GNOME 50.5 Wayland, including the knob-queue, launcher-restore and dialog-wrap fixes found during testing |
| Status lights (V5 ticket 14) | Seen live since: the Akai's tempo and octave lights following an agent under the login service (v7.7 developer test 186, 25 Nov 2026) |
| v7 (any MIDI, Xbox, app profiles, prompt sequences, Orca, presets, keyboard lights, Xbox driver switch) | Built and tested in simulation; live checks are v7 developer tests. Those not yet checked live are marked `ready-for-human` in `docs/v7/` |
| Joystick, transposition, final integration, controlled failures, forced termination, suspend and remaining persistence | Joystick guide 09 partially observed; USB reconnect fix awaits live retest. Others unperformed or blocked; optional login guide 17 deferred |

➡️ Specs, tickets and tests live in `docs/<version>/` and `archive/` (both local only, not in the public repo). V1–V6 history: `archive/tickets/SPEC.md`, `archive/tickets/README.md`, `archive/tests/README.md`. v7 and v8 are listed in `docs/README.md`. Only update acceptance checkboxes after the user's approval.
