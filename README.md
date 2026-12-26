<h1 align="center">🎛️ VibeConsole</h1>

<p align="center">
  <b>Vibecode with the gear you already own.<br/>Your MIDI keyboard or game controller becomes the control surface for your AI coding agents.</b>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-MIT-brightgreen" />
  <img src="https://img.shields.io/badge/language-Rust%202024-orange" />
  <img src="https://img.shields.io/badge/devices-MIDI%20%7C%20Xbox-blueviolet" />
  <img src="https://img.shields.io/badge/agents-Claude%20Code%20%7C%20Codex-black" />
  <img src="https://img.shields.io/badge/desktop-Fedora%20GNOME%20Wayland-2563EB" />
</p>

<p align="center">
  <img src="assets/readme/hero.webp" width="70%" alt="Akai MPK Mini MK3" />
</p>

---

## 💡 Why

You talk to your AI agent now. Speech-to-text writes the prompt, and the agent writes the code. What's left for your hands is a handful of moves: talk, send, approve, switch agent, stop. You don't need 104 keys for that.

OpenAI and Work Louder made the **Codex Micro** for this: a $230, limited-edition keypad for driving AI agents. It inspired VibeConsole. You probably already own something with buttons, knobs and sticks: a MIDI keyboard on your desk, a game controller in a drawer. VibeConsole turns it into your own Codex Micro, for free and in the open.

---

## ✨ What it does

- 🎙️ **Hold a pad to talk.** Push-to-talk for Wispr Flow, Handy, OpenWhispr or Vocalinux, so you dictate instead of typing.
- 🤖 **Drive your agents.** Send saved prompts to Claude Code or Codex, step through a prompt sequence one tap at a time, and run commands. Risky actions fire only after a one-second hold.
- 🚦 **See what your agents are doing.** Controller lights show when an agent is thinking, needs you, or has finished.
- ⌨️ **Shortcuts and apps.** Any key combo, app launcher, volume or mic mute on any pad, button, knob or stick.
- 🗂️ **Profiles per app.** Your controls change with the focused app, like Logitech G HUB does for games.

---

## 🎮 Supported devices

| Device | Status |
|---|---|
| 🎹 Akai MPK Mini MK3 | ✅ Supported, with pad lights, octave and tempo as status lights |
| 🎹 Any MIDI controller | ✅ Supported |
| 🎮 Xbox controllers (USB) | ✅ Supported, with rumble, Xbox button light and headset |
| 🎮 Xbox controllers over Bluetooth | ✅ Buttons, sticks, rumble and battery level; no headset sound or Xbox button light (both need USB) |
| 🔘 Numpads, pedals, macro pads and presenters | ✅ Supported, up to 4, every key a control |
| ⌨️ Your keyboard's Caps, Num and Scroll lights | ✅ As status lights |
| 🎮 PlayStation 5 DualSense | 🔜 Planned |
| 🕹️ Steam Deck | 🔜 Planned |

Use a MIDI controller and an Xbox controller at the same time if you like.

---

## 🚀 Quick start

VibeConsole runs on x86-64 Linux. Install the latest release with:

```bash
curl -fsSL https://github.com/7kim/VibeConsole/releases/latest/download/install.sh | sh
```

It installs the `.deb` on Debian and Ubuntu, the `.rpm` on Fedora, and the AppImage in `~/.local/bin` elsewhere. It checks the download against the release's `SHA256SUMS` and asks before using sudo. To read it first, download [install.sh](https://github.com/7kim/VibeConsole/releases/latest/download/install.sh) and run `sh install.sh`, or pick a file on the [releases page](https://github.com/7kim/VibeConsole/releases/latest). Run it again to upgrade.

### From source

Building from source needs [mise](https://mise.jdx.dev), which installs the Rust and uv versions pinned in `mise.toml`. It's tested on Fedora with GNOME on Wayland.

```bash
sudo dnf install alsa-lib-devel systemd-devel alsa-utils usbutils acl tmux wl-clipboard
git clone https://github.com/7kim/VibeConsole.git && cd VibeConsole
mise install             # the pinned Rust, uv and jq; builds nothing
mise run install         # builds and installs to ~/.local/bin
vibeconsole doctor       # checks your setup
vibeconsole what-works   # what works on this desktop, what doesn't and why
vibeconsole              # plug in your controller and go
```

Open **Configure**, press a pad or button, and choose what it does.

---

## 🛣️ Coming next

- A desktop app with a tray icon and a hints window that shows your controller in 3D, with what each button does.
- A Windows build.

PlayStation 5 DualSense and Steam Deck support are planned, with no version set yet.

---

## 🎫 Tickets

The tickets VibeConsole is built from are on the [tickets board](https://github.com/users/7kim/projects/5), grouped by version in the [milestones](https://github.com/7kim/VibeConsole/milestones). They are a mirror of the local tracker, which stays the source of truth.

---

## 🤝 Contributing

VibeConsole is open source under the [MIT license](LICENSE), and contributions are welcome. The third-party 3D models in `assets/devices/split/` keep their own licences, listed in [CREDITS.md](assets/devices/split/CREDITS.md). Commands, configuration, architecture and testing are in [README-DEVELOPER.md](README-DEVELOPER.md).
