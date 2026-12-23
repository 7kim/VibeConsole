---
name: vibeconsole-why-silent
description: Use when a pad or Xbox button did nothing: walks the screens and states where VibeConsole deliberately fires nothing and names the cause.
---

# Why did my pad not fire?

Ask which screen VibeConsole was on and whether the header said RUNNING. Then find the most specific row (a later, narrower row beats "Any tab"):

| Where | Fires? | Why |
|---|---|---|
| Any tab, Running | yes | normal |
| `/configure`, Agents and the other menus | yes | mapped controls run there, except while the program has piano-key mappings: those need Resume's safety question first, so go back to the tabs to use them. Changing the Akai's program keeps `/configure` open; its pads fire again once the new program is detected |
| VibeConsole's own window in front | Xbox D-pad, Ⓐ, Ⓑ, LB, RB: no | they move its menus; the other buttons and the pads fire |
| Header says PAUSED | no | a pause releases keys and stops output, and the header names its cause; pick ▶ Resume in 1 Live |
| Program unverified (Akai) | no | choose the program with `/prog-select`; the Xbox alone still runs |
| Learn, shortcut recording | no | the press is captured, not fired |
| The editor opened from a menu | no | output is suspended |
| `/detect` | no | shows buttons live, fires nothing |
| `/practice`, or Try in Practice in a 0 AI review | no | it only lists what each press would do. Go back (Esc), then press again |
| `/prog-select`, `/program-name`, `/feedback-idle`, `/feedback-check` | Akai: no; Xbox: yes, except during a write | they use the Akai's own port |
| First press after a transition | yes, the next one | queued presses are dropped on purpose; press again |
| "Flow is still being reopened" (up to about 8 s after a cancelled Flow repair) | no | actions are refused, never run later; press again once Flow is back. Shortcuts still fire |
| A risky control tapped | no | hold it one second |
| The Xbox button (Guide) with the D-pad, or held alone for a second | no | with the D-pad it cycles profiles; the hold locks one, unless the button has its own hold mapping |

Then check, in order: `vibeconsole doctor`, `vibeconsole list` (is the control mapped in this program?), the active profile (the focused app may have its own override).

To see which mapping wins for a control, the program's or a profile's override:

1. For another app's profile, lock it first, because `/practice` puts VibeConsole's own window in front: with that app in front and no profile locked, hold the Xbox button one second. After `/practice`, the same hold unlocks it. Without an Xbox controller, read the profile's overrides in 6 Apps & profiles instead.
2. Open 5 Devices › `/practice` and press the control. Its line names the control, the program or profile that wins, and the action.
