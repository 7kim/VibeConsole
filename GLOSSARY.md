# VibeConsole

VibeConsole turns MIDI pads, keys and knobs and an Xbox controller into desktop shortcuts and coding-agent actions, and shows agent status on device and desk lights. One name per idea, used the same way in code, menus, docs and tickets.

## Devices and where mappings live

**Device**:
A controller VibeConsole reads: the Akai MPK mini, another MIDI device, the Xbox controller, or a button device.
_Avoid_: Gamepad, hardware, controller (for a MIDI device)

**Button device**:
A numpad, pedal, macro pad or presenter VibeConsole takes over from the desktop, up to 4, each key a control.
_Avoid_: Macro pad (one kind of button device)

**Program**:
A numbered set of mappings on the Akai or the Xbox controller, in slots 1 to 8, which may belong to a project. Akai slot 8 is the piano. Other MIDI devices have no programs.
_Avoid_: Bank, preset

**Layer**:
On the Xbox controller, one of up to 8 sets of mappings inside a program, chosen by holding a layer button.
_Avoid_: Page, shift

**Context**:
Where a mapping applies: shared by all Akai programs, one Akai program, one other MIDI device, one Xbox program and layer, the Xbox answer layer, or the button devices.
_Avoid_: Context number, mode

**Shared mappings**:
The Akai controls that work in every Akai program, such as the knobs and the joystick.
_Avoid_: Global mappings, context 0

## What a control does

**Control**:
One physical input with its direction: a pad, key, knob, stick, trigger or button.
_Avoid_: Input, key, button (for a pad)

**Mapping**:
A control and what it does: its action, behavior, keys and whether it is risky.
_Avoid_: Binding, shortcut (a shortcut is one kind of action)

**Action**:
What fires when a mapping's control is used, one of a fixed set of kinds, written as an action word.
_Avoid_: Command (a command is one kind of action)

**Action word**:
The text form of an action, such as `volume-down:1` or `sound-combo:desk`, shared by the config, profile files, AI replies and skills.
_Avoid_: Action string, encoding

**Saved password**:
A password kept in the desktop's password store, or given by varlock at each press, and named by its action word (`password:login`); the config holds its name, the windows it may be typed into and, for varlock, the item's name.
_Avoid_: Password mapping, secret step

**PIN**:
Six presses on a controller that open the saved passwords for 15 minutes.
_Avoid_: Passcode, unlock code

**Behavior**:
How a control's press turns into firing: hold, toggle, pulse, trigger or tap.
_Avoid_: Mode, press type

**Risky control**:
A control whose action fires only after a one-second hold; releasing, pausing or clearing cancels it.
_Avoid_: Dangerous control, guarded control

**Hard press**:
A pad hit above the device's hard-press level, or a trigger pulled past its hard point, which can fire its own action.
_Avoid_: Velocity press, strong press

**Profile**:
Overrides to mappings that apply while one app has focus.
_Avoid_: App mode, app profile set

**Override**:
One entry in a profile: a context and the mapping that replaces the program's own there while the app has focus.
_Avoid_: Exception, app mapping

**Step sequence**:
A named list of steps (keys, waits, prompts, other sequences) one control runs in order.
_Avoid_: Macro, script

**Prompt sequence**:
A named list of prompts one control sends one at a time, the next on each press.
_Avoid_: Prompt chain

## Agents

**Agent**:
A coding agent VibeConsole can prompt, jump to and show the status of.
_Avoid_: Bot (alone: an Orca bot is a chat in Orca, which an agent may be), assistant, session

**Host**:
Where an agent lives: tmux, Orca, herdr, a Codex app-server, T3 Code or Rex; or it is one of Orca's bots.
_Avoid_: Backend, provider

**Agent state**:
What an agent is doing, one value per agent read by every page and light: needs a decision, needs input, thinking, finished, idle, not running, in another folder, its chosen session ended, paused or gone (an Orca bot), or unknown.
_Avoid_: Status (alone), agent mode

**Hook report**:
The state an agent's hook writes each time the agent changes state; cleared at every boot. Older than the limit the user sets (30 minutes as shipped), it counts only while the agent's host confirms the agent is there; else the agent state is unknown.
_Avoid_: Ping, heartbeat

**Project**:
A name and a folder for one piece of work, grouping its agents, prompts, light colour and up to one program on each device.
_Avoid_: Workspace (that is Orca's), repo, folder (alone)

## Running

**Session**:
One running VibeConsole: the terminal app or the login service, reading devices and firing actions.
_Avoid_: Daemon (the daemon is one way to run a session), instance

**Run mode**:
What a session is doing: starting, running, paused, configuring, detecting, practicing, reconnecting or quitting.
_Avoid_: State (alone), status

**Transition**:
Any change of run mode. Every transition releases held keys, cancels risky holds and drains queued MIDI.
_Avoid_: State change, mode switch

**Held key**:
A key VibeConsole is pressing on the desktop right now.
_Avoid_: Stuck key, pressed key

**Owned feedback**:
Device lights VibeConsole has changed and must put back when it stops.
_Avoid_: Lights state, device state

**Verified program**:
An Akai program whose contents VibeConsole has read and confirmed, the only kind it may light.
_Avoid_: Known program, checked program

**Stage**:
The step an error came from, such as load, save, device, output or agent, named in every error shown.
_Avoid_: Error type, phase
