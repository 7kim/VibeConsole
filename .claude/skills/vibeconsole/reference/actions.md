# Every action

Generated from the code (`UPDATE_SKILLS=1 cargo test vibeconsole_skills`). `<US>` joins steps. A pad's default is `shortcut`.

- `shortcut`: Press the keys in the keys field (a pad's default)
- `sequence:keys:Ctrl+T<US>wait:500<US>keys:Ctrl+L`: Run steps in order: keys, waits, prompts, commands
- `saved-sequence:name`: Run a saved prompt sequence by name
- `nothing`: Silence a control
- `orca-keys:keys:Ctrl+K<US>wait:200`: Press keys inside Orca IDE only while it is focused
- `choice:prompt:a:@ctrl-v:paste<US>prompt:b:@ctrl-v:paste`: A knob that picks one of 2-16 prompts
- `value:2:0:100:/tmp/value`: A knob that writes a number between min and max to a file
- `prompt:review:@ctrl-v:paste`: Paste (or send with Enter) a saved prompt into an agent or the focused window
- `prompt-own:step1:@ctrl-v:paste:6869`: A sequence step's own prompt text (hex)
- `prompts:prompt:a:@ctrl-v:paste<US>prompt:b:@ctrl-v:paste`: Send prompts one per press
- `command:dev:/tmp:cargo test`: Type a command line in a tmux window (needs a one-second hold)
- `app:/usr/share/applications/firefox.desktop`: Launch an installed app
- `app-toggle:minimize:/usr/share/applications/firefox.desktop`: Launch it, or minimize it when focused
- `app-toggle:close:/usr/share/applications/firefox.desktop`: Launch it, or close it when focused
- `app-toggle:minimize+hold-quit:/usr/share/applications/firefox.desktop`: Tap launches or minimizes; a one-second hold quits
- `app-quit:/usr/share/applications/firefox.desktop`: Quit an app (needs a one-second hold)
- `volume-up:5`: Raise the default output volume by a percent
- `volume-down:5`: Lower the default output volume by a percent
- `output-mute`: Toggle the default output mute
- `microphone-mute`: Toggle the microphone mute
- `flow`: Start or repair Wispr Flow
- `hold-to-talk`: Use the selected Dictation app (Wispr Flow, Handy, OpenWhispr or Vocalinux) while held
- `openwhispr-assistant`: Tell an agent: use OpenWhispr's Voice Assistant while held
- `answer`: Answer the waiting agent: the Xbox controller answers the tmux, Orca, Rex or herdr agent that needs you most (arrows, A Enter, B Escape, X Shift+Tab, Y next), in its window only; pressed again it goes on to the next, and one on the app server, T3 Code or the older herdr is opened there
- `open-vibeconsole`: Open VibeConsole: from the login service, the terminal session in a visible terminal
- `orca-jump:claude:/tmp`: Jump to an agent in Orca IDE for a folder
- `t3:chat.new`: Run a T3 Code command only while T3 Code is focused
- `herdr-focus:claude`: Focus a herdr agent
- `herdr:agent.next`: Show the next agent in herdr's open window (also `agent.prev`, `tab.new` and `sidebar`)
- `new-chat:codex:review:${PROJECT_DIR}`: Open a new session in the Codex app (or `claude`: the Claude app) with a saved prompt filled in, in a folder (here the current project's); the user presses send
- `codex-chat:0199a213-81c0-7800-8aa1-bbab2a035a53`: Open a chat of the Codex app again, by its ID
- `tmux-jump:claude`: Bring a tmux agent's window to the front
- `password:login`: Type the password saved by that name into its allowed windows (`:enter` at the end presses Enter too); the password itself is never in the config
- `project:name`: Start a project from the Projects list: its Orca workspace, its agents and its Xbox program, and make it the current project
- `needs-me:project`: Answer the current project's agent that needs you most, as `answer` does for every agent
- `handoff:name`: Ask a project's idle agent to write a dated handoff note into the project folder
