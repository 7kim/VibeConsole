mod change_input;
mod crash;
mod dictation;
mod history;
mod passwords;
mod practice;
mod prompts;
mod refresh;
mod remove_many;
mod run_mode;
mod screen_lock;
mod show_lights;
#[cfg(test)]
pub(crate) use screen_lock::LockSources;
pub(crate) use screen_lock::{screen_lock_asking, screen_lock_line, screen_lock_now};
mod speaker;
mod typed;

use crate::actions::strings;
use crate::status::{AgentState, Spoken};
use crate::{
    Control, Detector, Event, Result,
    mappings::{self, Mapping},
    midi,
};
use change_input::change_input;
use dictation::{Cancelled, Dictation};
use history::*;
use passwords::{Passwords, Varlock, password_action, passwords_menu};
use prompts::*;
use refresh::Refresh;
use speaker::Speaker;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use vibeconsole_core::config::{PROGRAM, preset_files, preset_name};
use vibeconsole_core::session::agents::*;
use vibeconsole_core::session::families::*;
use vibeconsole_core::session::lights::Lights;
use vibeconsole_core::session::pages::*;
use vibeconsole_core::session::pause::{Opener, PauseCause};
use vibeconsole_core::session::run_mode::{ModeCause, Modes, Page, RunMode};
use vibeconsole_core::system::clock::local;
use vibeconsole_core::system::desktop::{AS_ADMIN, SETTINGS, SPEAK, on_bus};
use vibeconsole_core::system::terminal as tty;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Up,
    Down,
    Tab,
    /// Shift+Tab (`ESC [ Z`): the previous tab (v7.7 ticket 150).
    BackTab,
    /// A left click at (column, row), both from 1 (v7.7 ticket 159, SGR mouse reporting).
    /// A click is a key, never a mapped control.
    Click(u16, u16),
    Left,
    Right,
    Enter,
    Space,
    Escape,
    Other,
    Character(u8),
    /// v7.8 ticket 49: a non-ASCII character (UTF-8), typed or pasted.
    Unicode(char),
    /// v7.8 ticket 49: Ctrl+S (save the prompt box) and Ctrl+E (open it in the editor).
    CtrlS,
    CtrlE,
    /// v7.9 ticket 284: Ctrl+T switches a saved prompt's Single use on its Edit page.
    CtrlT,
    Backspace,
    InvalidInput,
    /// v7.9 ticket 26: Page Up and Page Down (`ESC [ 5 ~`, `ESC [ 6 ~`), and LB and RB while
    /// VibeConsole's screen has focus: a page of a list, or the previous or next tab.
    PageUp,
    PageDown,
    /// v7.9 ticket 26: the terminal's focus report (`ESC [ I` in, `ESC [ O` out); `key` takes
    /// it, never a menu.
    Focus(bool),
}

/// What a Learn page saw (v7 ticket 45): a press (a pad, a piano key, an Xbox button, or a
/// first movement of a knob or the joystick), or a calibrated knob or joystick.
#[derive(Clone, Debug, PartialEq)]
enum Learned {
    Press(Control),
    Motion(Control, mappings::Input, String),
}

#[derive(Clone, Copy)]
enum XboxLearn {
    Waiting(Instant),
    Pressed(Control, Instant),
    Chosen(Control),
}

impl XboxLearn {
    fn event(&mut self, event: &Event, at: Instant, window: Duration, layers: &[u8]) {
        match (*self, event) {
            (Self::Waiting(since), Event::Press(button)) if at >= since => {
                *self = Self::Pressed(*button, at);
            }
            (Self::Pressed(first, down_at), Event::Press(second))
                if at.saturating_duration_since(down_at) <= window
                    && !layers.contains(&first.id)
                    && !layers.contains(&second.id) =>
            {
                if let Some(combo) = crate::gamepad::button_combo(first, *second) {
                    *self = Self::Chosen(combo);
                }
            }
            (Self::Pressed(first, _), Event::Release(button, _)) if first == *button => {
                *self = Self::Chosen(first);
            }
            _ => {}
        }
    }

    fn control(self) -> Option<Control> {
        match self {
            Self::Waiting(_) => None,
            Self::Pressed(control, _) | Self::Chosen(control) => Some(control),
        }
    }
}

/// v7.8 ticket 19: an Xbox control's name in the hints: Ⓐ Ⓑ Ⓧ Ⓨ, LB, RB, LT, RT, View,
/// Menu, D-pad (any direction), LS and RS; others (stick directions) by their label.
/// v7.9 ticket 94: a View or Menu tap fires on release (`gamepad::ProgramKeys`): said so.
fn xbox_hint_name(control: Control) -> String {
    if let Some([first, second]) = crate::gamepad::combo_buttons(control) {
        return format!("{} + {}", xbox_hint_name(first), xbox_hint_name(second));
    }
    if crate::gamepad::is_hard_trigger(control) {
        return format!("{} hard press", crate::gamepad::button_name(control.id));
    }
    let name = (control.message == crate::Message::Button)
        .then(|| crate::gamepad::BUTTONS.get(usize::from(control.id)))
        .flatten()
        .map(|(_, name)| *name);
    match name {
        Some("A") => "Ⓐ".into(),
        Some("B") => "Ⓑ".into(),
        Some("X") => "Ⓧ".into(),
        Some("Y") => "Ⓨ".into(),
        Some("Left stick press") => "LS".into(),
        Some("Right stick press") => "RS".into(),
        Some(name @ ("View" | "Menu")) if control.direction == 0 => format!("{name} (on release)"),
        Some(name) if name.starts_with("D-pad") => "D-pad".into(),
        Some(name) => name.into(),
        None => crate::gamepad::button_name(control.id),
    }
}
/// v7.9 ticket 26: the menu key an Xbox button is while VibeConsole's screen has focus: the
/// D-pad moves, A confirms, B goes back, LB and RB page. Its plain press only (no gesture).
fn menu_pad_key(control: Control) -> Option<Key> {
    if control.message != crate::Message::Button || control.direction != 0 {
        return None;
    }
    let (_, name) = crate::gamepad::BUTTONS.get(usize::from(control.id))?;
    Some(match *name {
        "D-pad up" => Key::Up,
        "D-pad down" => Key::Down,
        "D-pad left" => Key::Left,
        "D-pad right" => Key::Right,
        "A" => Key::Enter,
        "B" => Key::Escape,
        "LB" => Key::PageUp,
        "RB" => Key::PageDown,
        _ => return None,
    })
}

/// v7.9 ticket 06: one hint per screen key, from what `mapped` saves as it (named by `name`,
/// each name once), else "no button for" it. Never the mouse stick.
fn saved_hints(
    mapped: &[Mapping],
    mouse: mappings::MouseStick,
    keys: &[(&str, &[&str])],
    name: impl Fn(Control) -> String,
) -> Vec<String> {
    keys.iter()
        .map(|(meaning, keys)| {
            let mut names = Vec::new();
            for control in mappings::controls_saved_as(mapped, keys, mouse) {
                let name = name(control);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            match names.is_empty() {
                true => format!("no button for {meaning}"),
                false => format!("{} {meaning}", names.join(" / ")),
            }
        })
        .collect()
}
/// The keys the tab menu and the other screens answer, by meaning.
const MENU_KEYS: [(&str, &[&str]); 7] = [
    ("Tabs", &["Tab", "Left", "Right"]),
    ("Move", &["Up", "Down"]),
    ("Enter", &["Enter", "Return"]),
    ("Select", &["Space"]),
    ("Find", &["slash", "/"]),
    ("Back", &["Escape", "Esc"]),
    ("Quit", &["Ctrl+C"]),
];
const SCREEN_KEYS: [(&str, &[&str]); 5] = [
    ("Move", &["Up", "Down"]),
    ("Enter", &["Enter", "Return"]),
    ("Select", &["Space"]),
    ("Back", &["Escape", "Esc"]),
    ("Quit", &["Ctrl+C"]),
];
/// v7.9 ticket 07: the prompt-writing page's keys, by meaning, and the key each one is on
/// the page (same order). A controller press saved as one of them does that on the page.
const PAGE_KEYS: [(&str, &[&str]); 4] = [
    ("New line", &["Enter", "Return"]),
    ("Save", &["Ctrl+S"]),
    ("Cancel", &["Escape", "Esc"]),
    ("Editor", &["Ctrl+E"]),
];
const PAGE_KEY_PRESSES: [Key; 4] = [Key::Enter, Key::CtrlS, Key::Escape, Key::CtrlE];
/// The prompt-writing page's keyboard line.
const PROMPT_KEYS: &str = "Enter: new line | Ctrl+S: save | Esc: cancel | Ctrl+E: external editor";

/// v7.8 ticket 26: one device on Detect's speed rows.
#[derive(Default)]
struct SpeedDevice {
    /// Its name (kept results are filed under it) and its header line (name and details).
    name: String,
    header: String,
    connection: String,
    link: String,
    /// The last press: its name and how long after the computer got it VibeConsole handled
    /// it (None: a clock changed in between).
    press: Option<(String, Option<f64>)>,
    /// The speed test's line while it runs and after.
    test: String,
    /// The Akai link test's line. Other MIDI inputs have only a press test.
    knob_test: Option<String>,
}
/// v7.8 ticket 57: armed by T; its three seconds start with the first knob report after it.
struct KnobTest {
    armed: Instant,
    first: Option<Instant>,
    source: Option<(u8, u8)>,
    stamps: Vec<u64>,
}
/// v7.8 ticket 26: Detect's link and speed test (only while Detect is open, never while Run
/// sends keys).
#[derive(Default)]
struct Speed {
    xbox: Option<SpeedDevice>,
    akai: Option<SpeedDevice>,
    /// The Xbox test's start; the pad collects right-stick stamps until it ends.
    xbox_since: Option<Instant>,
    akai_knob: Option<KnobTest>,
    /// The Akai test's press delays.
    akai_delays: Option<Vec<f64>>,
    kept: Vec<crate::speed::Kept>,
}
const LINK_TEST: Duration = Duration::from_secs(3);
const KNOB_WAITS: &str = "ready: turn one knob; the 3 s start with its first report";
const AKAI_PRESSES: usize = 10;

type OrcaWorkspaceProbe = Box<dyn FnOnce() -> Option<bool> + Send>;

/// Drawing and reading keys: what most menus need.
/// Split out of `Ui`, like `Devices` and `Host` (see `Ui` below).
trait Screen {
    fn draw(&mut self, text: &str) -> Result<()>;
    fn key(&mut self) -> Result<Option<Key>>;
    fn details_row_at(&self, _column: u16, _row: u16) -> Option<usize> {
        None
    }
    /// v7.7 ticket 211: time since the program started; tests pass a clock.
    fn clock(&mut self) -> Duration {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }
    /// v7.7 ticket 206: the row last opened in each list, by the list's name, in memory only.
    fn rows_left(&mut self) -> Option<&mut BTreeMap<String, (usize, String)>> {
        None
    }
    fn height(&self) -> usize {
        24
    }
    fn width(&self) -> usize {
        80
    }
}
/// The controllers and the session that drives them: learning controls, lights,
/// rumble, programs and layers, Run and pause.
trait Devices {
    /// v7.7 ticket 211: every light shows `state` as an agent in it would (None: the agents'
    /// own states again). Returns what can't show it, or None once a transition stopped it.
    fn light_test(&mut self, _state: Option<AgentState>) -> Result<Option<Vec<String>>> {
        Ok(Some(vec!["No lights are driven from this screen.".into()]))
    }
    /// v7.7 ticket 236: output is paused (Run would start it).
    fn paused(&self) -> bool {
        false
    }
    /// Run, exactly as the Run command does (its gates and confirmations).
    fn run_now(&mut self) -> Result<()> {
        Ok(())
    }
    /// v9 ticket 12: Practice, on `candidate` instead of the saved setup if there is one.
    fn practice(&mut self, _candidate: Option<&mappings::Config>) -> Result<()> {
        Err("Practice: unavailable here".into())
    }
    /// v7.9 ticket 07: the prompt-writing page opens (`on`) or closes. While it is open a
    /// controller press fires nothing; one saved as Enter, Ctrl+S, Escape or Ctrl+E comes
    /// back from `key` as that key. Opening is a transition: held keys are released and
    /// queued presses dropped.
    fn prompt_page(&mut self, _on: bool) -> Result<()> {
        Ok(())
    }
    /// v9 ticket 01: the PIN entered on the controller, under `title`; None: Esc.
    fn enter_pin(&mut self, _title: &str) -> Result<Option<String>> {
        Err("MIDI device: unavailable here".into())
    }
    /// v7.9 ticket 07: the page's hint line for each connected device ("Xbox: Ⓐ New line · …").
    fn page_hints(&self) -> Vec<String> {
        Vec::new()
    }
    fn context(&self) -> mappings::Context {
        mappings::Context::FIRST
    }
    fn program(&self) -> Option<(crate::mappings::Context, crate::feedback::Payload)> {
        None
    }
    fn label(&mut self, control: Control, _current: &[Mapping]) -> Result<Option<String>> {
        Ok(Some(control.label()))
    }
    /// An assignment was saved or removed inside `/configure` (v7 ticket 112): the session
    /// uses it from the next press.
    fn applied(&mut self) -> Result<()> {
        Ok(())
    }
    /// v9 ticket 10: a prompt was renamed, `old` to `new`: no sequence starts over for it.
    fn renamed_prompt(&mut self, _old: &mappings::Config, _new: &mappings::Config) {}
    /// The first control pressed (a note or an Xbox button) or moved (a CC or pitch bend).
    fn learn(&mut self) -> Result<Option<Control>>;
    /// "Learn an Xbox button" (v7 ticket 45): like `learn`, under its own title.
    fn learn_button(&mut self) -> Result<Option<Control>> {
        self.learn()
    }
    /// Whether an Xbox controller is connected now (v7.8 ticket 39: Edit and Remove then ask
    /// the device first even when no Xbox assignment is saved).
    fn xbox_connected(&self) -> bool {
        false
    }
    /// v7.9 ticket 41: whether Configure can learn a key without first adding a device.
    fn button_devices_added(&self) -> bool {
        false
    }
    fn enroll_button_device(&mut self, _path: &Path) -> Result<bool> {
        Ok(false)
    }
    /// v7.9 ticket 41: "Learn a numpad or button key": a key pressed and let go on an added device.
    fn learn_key(&mut self) -> Result<Option<Control>> {
        self.learn()
    }
    /// v7.9 ticket 333: "Learn a key on your keyboard": a key pressed and let go on the user's
    /// own keyboard.
    fn learn_keyboard_key(&mut self) -> Result<Option<Control>> {
        self.learn()
    }
    /// v7.8 ticket 23: the layer buttons (Xbox tuning; LB for layer 2 by default; v7.9 ticket
    /// 11: index 0 for layer 2 up to index 6 for layer 8), as `gamepad::BUTTONS` indexes.
    fn layer_buttons(&self) -> Vec<u8> {
        vec![crate::gamepad::LAYER_DEFAULT]
    }
    /// v7.8 ticket 24: Xbox tuning's Test: one rumble with `tuning`, on the controller this
    /// session owns; what was done, in words (never that it was felt).
    fn test_rumble(&mut self, _tuning: &mappings::Tuning) -> Result<String> {
        Ok("No controller open in this session: nothing played".into())
    }
    /// The Xbox program in use (v7 ticket 115): Learn saves an Xbox button there.
    fn xbox_program(&self) -> u8 {
        1
    }
    /// v7.7 ticket 267: the Akai's program names as read from it (else "Program N").
    fn program_names(&self) -> Vec<String> {
        (1..=8).map(|n| format!("Program {n}")).collect()
    }
    /// v7 ticket 129: the driver holding the Xbox controller now, and ALSA's card list.
    fn xbox_audio(&self) -> (Option<&'static str>, String) {
        (None, String::new())
    }
    /// v7.9 ticket 32: the hard-press meter: `on` starts listening (presses fire nothing),
    /// off stops; `next_hit` gives each new pad or key press's velocity.
    fn meter_mode(&mut self, _on: bool, _device: Option<&str>) -> Result<()> {
        Ok(())
    }
    fn next_hit(&mut self) -> Result<Option<u8>> {
        Ok(None)
    }
    /// v7.9 ticket 32: the learning press on `control` was hard: (its velocity, the level).
    fn hard_hit(&self, _control: Control) -> Option<(u8, u8)> {
        None
    }
    /// v7.9 ticket 16: the Xbox controller's link and the driver holding it, read now.
    fn xbox_link(&self) -> (Option<crate::gamepad::Link>, Option<String>) {
        (None, None)
    }
    fn learn_knob(&mut self) -> Result<Option<Learned>> {
        Err("knob learning unavailable".into())
    }
    fn learn_joystick(&mut self) -> Result<Option<Learned>> {
        Err("joystick learning unavailable".into())
    }
    fn learn_piano(&mut self) -> Result<Option<Control>> {
        Err("piano learning unavailable".into())
    }
    fn record(&mut self) -> Result<Vec<crate::actions::Step>> {
        Err("recording unavailable; use Select keys".into())
    }
}
/// Programs, files and tools outside VibeConsole (systemctl, herdr, Orca, T3 Code, the
/// journal). Defaults that run something real stay as they were; an implementer that
/// should never start a program overrides them.
trait Host {
    fn edit_file(&mut self, _path: &Path) -> Result<()> {
        Err("file I/O: editor unavailable".into())
    }
    fn applications(&self) -> Result<Vec<(String, String)>> {
        crate::actions::catalog()
    }
    /// v9 ticket 01: where saved passwords are kept.
    fn password_store(&self) -> Arc<dyn vibeconsole_core::passwords::Store> {
        vibeconsole_core::passwords::system_store()
    }
    /// v9 ticket 27: where varlock is asked.
    fn varlock(&self) -> Varlock {
        Varlock::system()
    }
    /// v7 ticket 129: runs a program with fixed arguments (pkexec, speaker-test, arecord,
    /// aplay); unavailable unless the real terminal provides it.
    fn run(&mut self, _args: &[&str]) -> Result<String> {
        Err("unavailable here".into())
    }
    /// Run the confirmed driver switch while the terminal keeps servicing input.
    fn run_driver_switch(&mut self, args: &[&str]) -> Result<String> {
        self.run(args)
    }
    /// wispr-flow ticket 03: which push-to-talk shortcuts Flow can bind here (read only).
    fn flow_shortcuts(&mut self) -> crate::flow::Shortcuts {
        crate::flow::Shortcuts::Unknown("unavailable here".into())
    }
    /// What doctor says of dictation with `config`. None when the user leaves while checking.
    fn dictation_health(&mut self, _config: &mappings::Config) -> Result<Option<Vec<String>>> {
        Ok(Some(vec!["Dictation health: unavailable here".into()]))
    }
    fn orca_workspace_probe(&mut self, args: &[&str; 9]) -> OrcaWorkspaceProbe {
        let answer = orca_workspace_answer(self.run(args));
        Box::new(move || answer)
    }
    /// v9 ticket 13: `agent`'s state in words; the session answers with what it shows.
    fn agent_words(&self, agent: &mappings::Agent) -> String {
        agent_state(agent).label().into()
    }
    /// v7 ticket 130: whether VibeConsole's Xbox light rule is installed.
    fn light_rule(&self) -> bool {
        false
    }
    /// v7.9 ticket 244: whether the password-free driver switch is set up.
    fn driver_helper(&self) -> bool {
        false
    }
    /// v7.9 ticket 278: whether its copy of VibeConsole differs from the installed one.
    fn driver_helper_stale(&self) -> std::io::Result<bool> {
        Ok(false)
    }
    /// v7.9 ticket 290: why this program may not set up, refresh or remove the helper, if not.
    fn installed_program(&self) -> std::io::Result<()> {
        Ok(())
    }
    /// Settings -> Login service; the session overrides this with systemctl (ticket 21).
    fn login(&mut self, _request: crate::runtime::Login) -> Result<bool> {
        Err("login service unavailable".into())
    }
    /// v7.8 ticket 13: the paired Bluetooth devices (address, name); read only. The session
    /// asks bluetoothctl; tests answer from their script.
    fn paired_bluetooth(&mut self) -> Result<Vec<(String, String)>> {
        Err("Bluetooth devices unavailable".into())
    }
    /// v7.8 ticket 25: run `pw-dump` or `wpctl` (`argv`: the program, then one argument
    /// each, no shell) for 8 System › Sound combos. The session runs it; tests answer from
    /// their script.
    fn sound_tool(&mut self, argv: &[&str]) -> Result<String> {
        Err(format!("{}: unavailable", argv.first().unwrap_or(&"sound")).into())
    }
    /// v7.7 ticket 255: what Quit did about the login service, and why: to the journal now,
    /// and on the terminal once its screen is restored.
    fn quit_note(&mut self, _line: &str) {}
    /// v7.9 ticket 279: one line to the journal now (the driver switch's stages); a failed
    /// write changes nothing.
    fn journal_line(&mut self, _line: &str) {}
    /// v7 ticket 26: the user's own `claude -p` (their login, no key stored), 3 minutes at
    /// most. Tests answer with a fake reply.
    /// v7.7 ticket 146: where the usage log lives (None: nothing counted).
    fn usage_dir(&self) -> Option<PathBuf> {
        None
    }
    /// The runtime folder (`XDG_RUNTIME_DIR`, None when unset or empty) where Test mic keeps
    /// its recording. Tests give their own folder.
    fn runtime_dir(&self) -> Option<PathBuf> {
        std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    /// v7.7 ticket 168: where Set up agents looks: `PATH` and the home folder (read; nothing
    /// found there is run). v7.7 ticket 169: and the working folder (its `.claude/skills`).
    fn lookup_env(&self) -> (String, Option<PathBuf>, Option<PathBuf>) {
        (
            std::env::var("PATH").unwrap_or_default(),
            std::env::var_os("HOME").map(PathBuf::from),
            std::env::current_dir().ok(),
        )
    }
    /// v9 ticket 98: the highlighted (`primary`) or copied text, for a skill run here.
    fn read_pasted(&mut self, primary: bool) -> Result<Vec<u8>> {
        #[cfg(test)]
        {
            Err(format!("wl-paste: not started in tests ({primary})").into())
        }
        #[cfg(not(test))]
        crate::actions::read_pasted(primary)
    }
    /// v7.7 ticket 170: run a program (each argument one argument, no shell) in tmux window
    /// `window` in `dir`, shown in a terminal. Tests never start it.
    fn show_in_terminal(&mut self, window: &str, dir: &str, argv: &[&str]) -> Result<String> {
        #[cfg(test)]
        {
            let _ = (window, dir);
            Err(format!("{}: not started in tests", argv[0]).into())
        }
        #[cfg(not(test))]
        crate::actions::show_program(window, dir, argv)
    }
    /// v7.7 ticket 175: the default agent's one-shot command (`mappings::one_shot`: its
    /// binary, fixed arguments, then the request as one argument), 3 minutes at most, through
    /// the injected runner: no shell. Tests answer with a fake reply.
    fn ask_agent(&mut self, argv: &[String]) -> Result<String> {
        let mut args = vec!["timeout", "180"];
        args.extend(argv.iter().map(String::as_str));
        self.run(&args)
            .map_err(|e| format!("{} (the default agent): {e}", argv[0]).into())
    }
    /// v9 ticket 98: the same with the request on the agent's standard input.
    fn ask_agent_piped(&mut self, argv: &[String], request: &str) -> Result<String> {
        #[cfg(test)]
        {
            Err(format!("{}: not started in tests ({request})", argv[0]).into())
        }
        #[cfg(not(test))]
        {
            let mut args = vec!["timeout", "180"];
            args.extend(argv.iter().map(String::as_str));
            crate::gamepad::run_with_input(&args, Some(request))
                .map_err(|e| format!("{} (the default agent): {e}", argv[0]).into())
        }
    }
    /// The free-key helper's write (v7 ticket 19): backup first, then an atomic write.
    fn write_t3_key_file(&mut self, text: &str) -> Result<String> {
        crate::actions::write_t3_key_file(text).map(|backup| backup.display().to_string())
    }
    /// herdr's agent names (v7 ticket 18).
    fn herdr_agents(&mut self) -> Result<Vec<String>> {
        let output = vibeconsole_core::program("herdr")
            .args(["agent", "list"])
            .output()
            .map_err(|e| format!("herdr isn't available: {e}"))?;
        Ok(
            crate::status::herdr_agents(&String::from_utf8_lossy(&output.stdout))
                .into_iter()
                .map(|(name, _, _)| name)
                .collect(),
        )
    }
    /// T3 Code's key file (v7 ticket 17).
    fn t3_key_file(&mut self) -> Result<String> {
        let path = crate::actions::t3_key_file()?;
        std::fs::read_to_string(&path)
            .map_err(|e| format!("T3 key file {}: {e}", path.display()).into())
    }
    /// Orca's agent terminals as (agent, folder) (v7 ticket 15).
    fn orca_agents(&mut self) -> Result<Vec<(String, String)>> {
        // v7 ticket 102: Orca IDE's CLI, never the screen reader.
        let output = vibeconsole_core::program(crate::actions::orca_program()?)
            .args(["terminal", "list", "--json"])
            .output()
            .map_err(|e| format!("Orca CLI unavailable: {e}"))?;
        let mut agents = crate::actions::orca_terminals(&String::from_utf8_lossy(&output.stdout))?
            .into_iter()
            .map(|(agent, folder, _)| (agent, folder))
            .collect::<Vec<_>>();
        agents.sort();
        agents.dedup();
        Ok(agents)
    }
    /// Settings -> MIDI device: connected other MIDI devices (v7 ticket 06).
    fn midi_devices(&mut self) -> Result<Vec<String>> {
        crate::midi::other_devices()
    }
}

/// Everything a full screen offers: the three traits together. Code that needs all of
/// them keeps taking `impl Ui`; code that needs less can ask for `impl Screen` alone.
trait Ui: Screen + Devices + Host {}
/// A blanket impl: any type with all three is a `Ui`, with nothing more to write.
impl<T: Screen + Devices + Host> Ui for T {}

type ConfigFileStamp = std::result::Result<((u64, u64), std::time::SystemTime), io::ErrorKind>;

struct DetectXbox {
    files: [ConfigFileStamp; vibeconsole_core::config::FILES.len()],
    legacy: ConfigFileStamp,
    program: u8,
    layer: u8,
    profile: Option<String>,
    program_name: String,
    guide_mapped: Option<bool>,
    lock: Option<String>,
}

/// An answer goes only to the terminal resolved when Answer mode entered.
struct Answering {
    agent: String,
    target: AnswerTarget,
    in_front: bool,
}

enum AnswerTarget {
    Tmux {
        /// The agent's own pane (`%N`), where every answer key goes (ticket 261).
        pane: String,
        attached: bool,
        app: Option<String>,
    },
    Orca {
        handle: String,
        pane: crate::status::OrcaSession,
        navigated: bool,
    },
}

/// v7.9 ticket 36: held this long, B leaves answer mode.
const ANSWER_LEAVE: Control = Control {
    message: crate::Message::Button,
    channel: 1,
    id: 1,
    direction: 0,
};

/// Capture started by one held control. A release or transition consumes it once.
enum DictationCapture {
    Handy,
    /// v7.9 tickets 108, 109: the release goes to the owner the press went to.
    Bus(crate::actions::BusOwner, crate::actions::BusApp),
}

struct VoiceCapture {
    window: crate::listening::Listener,
    control: Control,
    agent: String,
    selection: Option<String>,
    review: bool,
    phase: VoicePhase,
}

enum VoicePhase {
    Opening(Vec<vibeconsole_core::key::Key>),
    Recording,
    Released,
}

/// v9 ticket 05: whether a status pad's action runs: `Ok(None)` can't be known, `Err` the
/// probe failed, and why.
type Sample = std::result::Result<Option<bool>, String>;
type ClashProbe = (Vec<String>, std::sync::mpsc::Receiver<Vec<String>>);
struct StatusProbe {
    /// Each with the action it was taken for: a layer change may have given the control another.
    mappings: BTreeMap<Control, (crate::actions::Action, Sample)>,
    speakers: Option<std::result::Result<crate::keyboard::RgbKeyboards, String>>,
}

struct Terminal {
    context: mappings::Context,
    /// v7.9 ticket 36: Answer the waiting agent's answer mode, while it lasts.
    answer: Option<Answering>,
    /// Another MIDI device by name (v7 ticket 06); None is the Akai. It never gets
    /// device-specific messages and has no programs to verify.
    device: Option<String>,
    /// Xbox controllers (v7 ticket 07), opened by real sessions only.
    gamepad: Option<crate::gamepad::Pad>,
    button_source: vibeconsole_core::button_devices::Source,
    button_devices: vibeconsole_core::button_devices::Owned,
    approved_buttons: Vec<vibeconsole_core::button_devices::Identity>,
    button_scan_at: Option<Instant>,
    /// v7.9 ticket 333: the keys picked on the user's own keyboard (the saved config's), and
    /// the window extension catching them while running. `catch_at`: the next try.
    picked_keys: Vec<u16>,
    picked: std::rc::Rc<std::cell::RefCell<crate::keyboard_keys::Picked>>,
    catch_at: Option<Instant>,
    /// What the last try said, so the same reason isn't announced every two seconds.
    catch_said: String,
    /// Detect's saved Xbox labels, refreshed before a frame is drawn.
    detect_xbox: Option<DetectXbox>,
    /// v7 ticket 108: the controller headset as default speaker and mic; dropping it puts
    /// the old defaults back. None until the option is first on.
    headset_audio: Option<crate::gamepad::HeadsetAudio>,
    /// LB held: Xbox buttons use layer 2 (v7 ticket 09). v7.9 ticket 11: the layer in use
    /// (1–8) and the layer button holding it; the first held one wins.
    layer: u8,
    layer_key: Option<Control>,
    layer_tap_press: Option<u64>,
    /// v7 ticket 115: the Xbox program in use (1–8), its View/Menu picker, and whether the
    /// last control used was the Xbox controller's (the header names that device's program).
    xbox_program: u8,
    /// v7.8 ticket 06: " · <link> · <driver>" of the controller in use, asked on connect
    /// and at each refresh (`refresh.rs`).
    xbox_link: String,
    program_keys: crate::gamepad::ProgramKeys,
    last_xbox: bool,
    /// v7.9 ticket 18: when Share was last pressed: over Bluetooth it also sends F12, which
    /// arrives in the terminal as a key it can't name (once per press, as an echo).
    share_echo: Option<Instant>,
    /// v7.8 ticket 19: the key VibeConsole sent for the last Xbox press, and when: that key
    /// arriving back in the terminal keeps the Xbox hints. Ticket 38: a combination too.
    /// v7.9 ticket 51: the Akai's too.
    sent: Option<(Vec<String>, Instant)>,
    /// v7.9 ticket 51: an Akai press was the last input (until a typed key or an Xbox press).
    akai_last: bool,
    /// v7.8 ticket 19: the Xbox hint lines (tab menu, other screens), built with `hint_line`.
    xbox_hints: [String; 2],
    /// v7.9 ticket 07: the prompt-writing page is open, and its hint lines for the Akai and
    /// the Xbox (`PAGE_KEYS`).
    prompt_page: bool,
    /// v9 ticket 57: the selected 4 Prompts row is a prompt M moves (its hint shows).
    prompt_move_hint: bool,
    page_hints: [String; 2],
    /// The keys controller presses gave (ticket 07's page keys, ticket 26's menu keys), not
    /// read yet, and whether the last key read was one of them.
    pad_keys: std::collections::VecDeque<Key>,
    pad_key: bool,
    /// v7.9 ticket 26: the terminal's last focus report (None: none yet, as from a terminal
    /// that doesn't report focus), and since when B is down on Learn or Detect.
    terminal_focus: Option<bool>,
    leave_hold: Option<Instant>,
    /// The focused app's profile (v7 ticket 12); None is Default.
    profile: Option<String>,
    /// Real sessions follow the focused app; tests never call the desktop.
    follow_apps: bool,
    /// "focused app unavailable" was shown; shown once until it comes back.
    focus_unavailable: bool,
    /// The app focused at the last refresh: profiles follow focus *changes*, so one picked
    /// from the controller stays until another app is focused (v7 ticket 13).
    last_focus: Option<String>,
    /// The Xbox-button gesture (cycle profiles, toggle the lock).
    guide: crate::gamepad::Guide,
    /// v7.9 ticket 27: buttons with a hold or double-tap deciding which.
    taps: crate::gamepad::Taps,
    button_combos: crate::gamepad::ButtonCombos,
    /// The time taps, holds and double-tap waits (Xbox buttons and pads), the Xbox button's
    /// lock and cycle, and View/Menu program picks are decided by: the system clock, or a
    /// test's stopped clock.
    clock: crate::gamepad::Clock,
    /// v7.9 ticket 28: the hold and double-tap times with no controller (read on a pad press).
    tap_times: (u16, u16),
    /// v7.9 ticket 44: spoken feedback (`speaker.rs`).
    speaker: Speaker,
    /// Each prompt-sequence pad's next step (v7 ticket 20); step 1 after a restart.
    positions: crate::actions::Positions,
    /// Hold-to-quit launcher pads being held (v7 ticket 21).
    holds: crate::actions::Holds,
    /// The mouse stick's pointer (v7 ticket 22): created when first needed.
    pointer: Option<crate::gamepad::Pointer>,
    pointer_carry: (f32, f32),
    pointer_at: Instant,
    follow_programs: bool,
    follow_retry: Instant,
    /// v7.9 ticket 232: since when the connected Akai has had no MIDI port.
    port_missing_since: Option<Instant>,
    program_names: Vec<String>,
    program_snapshot: Option<crate::feedback::Payload>,
    original: Option<tty::Settings>,
    typed: typed::Typed,
    stop: Arc<AtomicBool>,
    signals: Vec<signal_hook::SigId>,
    /// v7.7 ticket 226: which signal set `stop` (0: none, or a stop from inside).
    stopped_by: Arc<std::sync::atomic::AtomicUsize>,
    /// The stop line is written once.
    stop_journaled: bool,
    input: Option<midi::Input>,
    /// v7.8 ticket 26: Detect's link and speed test; Some only while Detect is open.
    speed: Option<Speed>,
    detector: Detector,
    /// v7.9 ticket 32: the hard-press level of the MIDI device in use, from the config.
    hard_level: u8,
    motion: crate::motion::Motion,
    capture: Option<Vec<[u8; 3]>>,
    output: Option<crate::keyboard::Output>,
    control_socket: Option<crate::control_socket::Server>,
    actions: crate::actions::Dispatcher,
    /// Wispr Flow dictation (`dictation.rs`).
    dictation: Dictation,
    /// Status-feedback pads: what the last press did, and the derived running state.
    phases: BTreeMap<Control, Phase>,
    probed: BTreeMap<Control, (crate::actions::Action, Sample)>,
    /// v7 ticket 54: the Xbox layout's status buttons on the current layer and profile.
    xbox_status: Vec<Mapping>,
    /// A background status probe in flight: tmux/gdbus/proc never block the session loop.
    probe: Option<std::sync::mpsc::Receiver<StatusProbe>>,
    /// v7.9 ticket 25: View + Menu asked to resume; done on the main screen, as Flow's.
    combo_resume: bool,
    /// v9 ticket 39: whether the screen is locked, and the resume its unlock owes.
    screen_lock: screen_lock::ScreenLock,
    /// v7.9 ticket 320: each agent knob's latest queued line, until answered: its job id,
    /// agent, line and level. An older line's result changes nothing.
    knob_lines: std::collections::HashMap<Control, (u64, String, String, usize)>,
    /// v7.9 ticket 327: knob lines a cancel overtook, by job id, until they say if they ran.
    /// ponytail: one a layer change dropped never says (its line was unsent then) and stays
    /// here; a touch in the few ms before a not-yet-run line says so needs one more touch.
    overtaken_knob_lines: std::collections::HashMap<u64, (Control, String, String, usize)>,
    /// v9 ticket 116: why presses are refused while Flow reopens was said; once a repair.
    reopening_said: bool,
    /// Status lights' own state and Test the lights (`lights.rs`).
    lights: Lights,
    agents: Agents,
    pages: Pages,
    /// v7.7 ticket 225: the pointer stick is off centre, so the wait for a key is short.
    pointer_moving: bool,
    /// v7.7 ticket 224: where the login service keeps its run state for `startup-status`
    /// (None in every other session), and the state last written there.
    run_state_file: Option<PathBuf>,
    stated: String,
    /// v7.7 ticket 269: why the pads wait while the program is unverified (ticket 253's
    /// recovery, or why detection can't run), kept apart from later notices.
    waiting: String,
    /// v7.8 ticket 72: the Xbox controller's last ready, connected or unavailable notice, kept
    /// in front of MIDI detection's status notices until another notice replaces it.
    xbox_notice: String,
    /// v7.7 ticket 255: what Quit did about the login service, printed once the screen is back.
    quit_note: String,
    /// How the last Live row was opened: Enter, a click, or Find (it put the cursor there).
    opened_by: Opener,
    /// v7.9 ticket 106: whether Handy is running (`actions::handy_running`; tests fake it).
    handy_running: fn() -> Result<bool>,
    dictation_capture: Option<(Control, DictationCapture)>,
    voice: Option<VoiceCapture>,
    voice_draining: bool,
    /// v9 ticket 01: the saved password being typed, and the PIN that opens them.
    passwords: Passwords,
    /// v7.9 ticket 253: the Listening notice Hold to talk showed, while it's held; cleared
    /// on release and on every transition, and only when it is still the notice shown.
    listening: Option<String>,
    /// Tests: act as a terminal run, though opened headless.
    #[cfg(test)]
    terminal_run: bool,
    /// v7.7 ticket 151: the status control pressed last and when, for its lit line.
    pressed: Option<(Control, Instant)>,
    /// v7.7 ticket 156: a MIDI press was seen (with `last_xbox`: the device used last); an
    /// Xbox controller was connected at some point; the hint line for the device used last.
    midi_used: bool,
    xbox_seen: bool,
    /// The Akai's hint lines (tab menu, other screens; v7.9 ticket 51), built with `hints_for`.
    hint_line: [String; 2],
    /// v7.9 ticket 52: the config's save count the hints were last built at.
    seen_saves: u64,
    problems_at: Option<Instant>,
    clash_keys: Vec<String>,
    clash_at: Option<Instant>,
    clash_probe: Option<ClashProbe>,
    lookup_path: Option<String>,
    #[cfg(test)]
    lookup_home: Option<PathBuf>,
    /// v7.9 ticket 143: the app-server agents Go to opens once their Ensure agent step is
    /// done; a cancel forgets them.
    codex_go_to: std::collections::BTreeSet<String>,
    /// v7.7 ticket 164: the usage log's folder (a temporary one in tests), the counts not
    /// written yet, when they were last written, and Insights' panes (read on 9 Insights).
    usage_dir: Option<PathBuf>,
    usage_pending: crate::usage::Day,
    usage_at: Instant,
    insights_at: Option<Instant>,
    status_at: Instant,
    controller: Option<crate::feedback::Controller>,
    resolver: Option<crate::feedback::Resolver>,
    idle: crate::feedback::Settings,
    path: PathBuf,
    run_mappings: Vec<Mapping>,
    /// What the session is doing and wants to do; only `run_mode` opens and closes its screens.
    modes: Modes,
    /// A Program Change or an input error met while draining: the next tick handles it.
    kept_midi: Option<Result<[u8; 3]>>,
    /// v9 ticket 12: the Practice page's presses and unsaved setup, while it's open.
    practice: Option<practice::Practice>,
    crash: crash::Crash,
    crashed_in: Option<RunMode>,
    /// Tests only: scripted keys and controller events instead of stdin.
    #[cfg(test)]
    script: Option<tests::Play>,
    /// Ticket 180: a scripted session's now. It starts at the first scripted read of the
    /// clock and moves only on `Step::Advance`, so timed reads never depend on the wall clock.
    #[cfg(test)]
    test_now: Option<Instant>,
    retry: Option<Instant>,
    connecting: bool,
    reconnected: bool,
    feedback_allowed: bool,
    error: String,
    notice: String,
    last_press: Option<Control>,
    xbox_learn: Option<XboxLearn>,
    last_event: String,
    input_flash: Option<Instant>,
    note_flashes: BTreeMap<Control, Instant>,
    cc_values: BTreeMap<(u8, u8), u8>,
    bend: Option<(u8, u16)>,
    at_menu: bool,
    menu: usize,
    /// The active tab (v7.7 ticket 150); `menu` is the selected row inside it.
    tab: usize,
    /// v7.7 ticket 177: the row each tab was left on, in memory only.
    tab_rows: [usize; 10],
    /// v7.7 ticket 205: no key has reached Live yet, so its cursor follows the most urgent
    /// agent (else Release all), never Pause.
    live_start: bool,
    /// v7.7 ticket 206: see [`Screen::rows_left`].
    rows_left: BTreeMap<String, (usize, String)>,
    /// v7.7 ticket 208: whether VibeConsole's own terminal is focused; None when the window
    /// extension can't tell. `own_title` is the title this run gives its terminal.
    own_focus: Option<bool>,
    own_focus_at: Instant,
    refresh: Refresh,
    own_title: String,
    rendered: String,
    rendered_size: (usize, usize),
    /// v7.7 ticket 213: the first frame is drawn; input typed before it was dropped.
    drawn: bool,
    /// An Enter that was held when the first frame came: its repeats are dropped while they
    /// keep coming, the last one at this time.
    held_enter: Option<Instant>,
    /// v7.7 ticket 203: the status line last written to the journal.
    journaled: String,
}

impl Terminal {
    fn run_label(&self) -> String {
        (self.modes).label(self.retry.is_some() || self.connecting)
    }

    /// v7.7 ticket 224: the run state `startup-status` shows: running, with the program and
    /// what it waits for, or paused with why (the error, else the notice, else "no reason
    /// recorded"; never guessed).
    fn run_state(&self) -> String {
        let program = format!(
            "{} {}",
            mappings::program_label(self.context),
            if self.modes.context_verified {
                "verified"
            } else {
                "unverified"
            }
        );
        let label = self.run_label();
        match label.strip_prefix("RUNNING") {
            Some("") => format!("running ({program})"),
            // v7.7 ticket 253: unverified, the notice says why and how to recover.
            // v7.7 ticket 269: the kept reason first, whatever notice came after it.
            Some(more)
                if !self.modes.context_verified
                    && !(self.waiting.is_empty() && self.notice.is_empty()) =>
            {
                format!(
                    "running ({program}; {}): {}",
                    more.trim().trim_matches(['(', ')']),
                    if self.waiting.is_empty() {
                        &self.notice
                    } else {
                        &self.waiting
                    }
                )
            }
            Some(more) => format!(
                "running ({program}; {})",
                more.trim().trim_matches(['(', ')'])
            ),
            None => {
                // v7.7 ticket 204: the cause first, then what went wrong (the error, which
                // names its stage), else the notice.
                let mut why = self
                    .modes
                    .pause_cause
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>();
                if !self.error.is_empty() {
                    why.push(self.error.clone());
                }
                let why = match (why.is_empty(), self.notice.is_empty()) {
                    (false, _) => why.join(" · "),
                    (true, false) => self.notice.clone(),
                    (true, true) => "no reason recorded".into(),
                };
                format!("paused: {why}")
            }
        }
    }
    /// v7.7 ticket 224: `state` to the service's run-state file, only when it changed.
    fn write_state(&mut self, state: String) {
        self.write_state_lasting(state, Duration::ZERO);
    }
    /// v9 ticket 93: a state that has already lasted `lasted`.
    fn write_state_lasting(&mut self, state: String, lasted: Duration) {
        let Some(file) = self
            .run_state_file
            .as_ref()
            .filter(|_| state != self.stated)
        else {
            return;
        };
        if let Err(error) = write_run_state(file, &state, lasted) {
            eprintln!("run state not written for startup-status: {error}");
        }
        self.stated = state;
    }
    /// v7.7 ticket 203: a terminal run leaves its status changes in the journal, as the login
    /// service does: run state, program, notice and error, one line per change. Notices and
    /// errors name controls, actions and prompt files, never what was pasted or typed.
    fn journal_status(&mut self) {
        let program = format!(
            "{} {}",
            mappings::program_label(self.context),
            if self.modes.context_verified {
                "verified"
            } else {
                "unverified"
            }
        );
        let line = [
            "Terminal run",
            &program,
            &self.run_label(),
            &self.notice,
            &self.error,
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
        if line != self.journaled {
            self.journal(&line);
            self.journaled = line;
        }
    }
    /// The service has no screen and logs on its own; tests keep the lines in their script.
    fn journal(&mut self, line: &str) {
        #[cfg(test)]
        if let Some(play) = &mut self.script {
            play.journal.push(line.into());
        }
        #[cfg(not(test))]
        if self.original.is_some() {
            crate::runtime::journal(line);
        }
    }

    fn name(&self, control: Control) -> String {
        let program = self.program();
        match self.run_mappings.iter().find(|m| m.control == control) {
            Some(mapping) => mapping.name(program.as_ref()),
            None => mappings::control_name(control, None, self.context, program.as_ref()),
        }
    }
    /// v7.9 ticket 93: an Akai control's name in the hints: its place in the verified
    /// program, else the label saved with its assignment ("Bank A Pad 2"), never the raw note
    /// with why it is unverified. Display only.
    fn hint_name(&self, control: Control) -> String {
        let program = self.program();
        match self.run_mappings.iter().find(|m| m.control == control) {
            Some(m) if !matches!(m.input, mappings::Input::Joystick { .. }) => {
                mappings::physical_name(control, Some(m.input), self.context, program.as_ref())
                    .unwrap_or_else(|_| m.label.clone())
            }
            _ => self.name(control),
        }
    }

    fn draw_frame(&mut self, text: &str) -> Result<()> {
        // v7.7 ticket 213: what the shell left queued (the Enter that started VibeConsole, its
        // repeats, a CRLF) is not a key for the first screen. Dropped once, as queued MIDI is.
        if !self.drawn && self.original.is_some() {
            let mut left = [0; 4096];
            let count = tty::read(&mut left).unwrap_or(0);
            if left[..count].iter().any(|b| matches!(b, b'\r' | b'\n')) {
                self.held_enter = Some(Instant::now());
            }
        }
        self.drawn = true;
        self.journal_status();
        let size = self.size();
        let screen = self.screen(text).render(
            size.0,
            size.1,
            std::env::var_os("NO_COLOR").is_none()
                && std::env::var("TERM").as_deref() != Ok("dumb"),
        );
        if screen != self.rendered {
            // v8 ticket 203: a closed terminal is an error that ends the run through its normal
            // cleanup, never a panic (`print!` panics on EIO).
            let mut out = io::stdout().lock();
            if self.rendered_size != size {
                write!(out, "\x1b[2J\x1b[H{screen}").map_err(stage(Stage::FileIo))?;
            } else {
                let mut previous = self.rendered.lines();
                for (index, row) in screen.lines().enumerate() {
                    if previous.next() != Some(row) {
                        write!(out, "\x1b[{};1H{row}\x1b[K", index + 1)
                            .map_err(stage(Stage::FileIo))?;
                    }
                }
            }
            out.flush().map_err(stage(Stage::FileIo))?;
            self.rendered = screen;
            self.rendered_size = size;
        }
        Ok(())
    }

    /// The controller used last, as the status line names it; `level_shown`: with 2
    /// Mappings' hard-press level.
    fn controller_used(&self, level_shown: bool) -> Used {
        if self.last_xbox && self.gamepad.is_some() {
            // v7 ticket 115; v7.8 ticket 06: its name (or Program N), link and driver.
            let name = match &self.detect_xbox {
                Some(xbox) => xbox.program_name.clone(),
                None => mappings::load_config(&self.path)
                    .map(|c| mappings::xbox_program_name(&c, self.xbox_program))
                    .unwrap_or_default(),
            };
            // v7.9 ticket 11: the layer in use, while a layer button holds one.
            let layer = match self.layer_key {
                Some(key) if self.layer > 1 => {
                    format!(" · layer {} ({})", self.layer, layer_label(key.id))
                }
                _ => String::new(),
            };
            let link = format!("{layer}{}", self.xbox_link);
            return Used::Xbox(xbox_header(&name, self.xbox_program, &link));
        }
        // Stored names are only shown while the MPK is connected (ticket 85).
        let stored = (self.program_names)
            .get(usize::from(self.context.slot().unwrap_or(u8::MAX)))
            .filter(|_| self.input.is_some());
        let program = match (&self.device, stored) {
            (Some(device), _) => format!("MIDI device {device}"),
            (None, Some(name)) => format!("Akai MPK mini · {}", named_program(name)),
            (None, None) => format!("Akai MPK mini · {}", mappings::program_label(self.context)),
        };
        let level = self.hard_level;
        let hit = self.detector.velocity.map(|(_, hit)| hit);
        // v7.9 ticket 84: on 1 Live, the hard-press level, and the last hit's strength once
        // there is one; ticket 163: hard or soft, by the session's own test. Other tabs keep
        // their rows.
        let hard = match hit {
            Some(hit) if level_shown => format!(" · hard ≥{level} · hit {hit}"),
            None if level_shown => format!(" · hard ≥{level}"),
            _ if self.tab != 0 => String::new(),
            Some(hit) => {
                let kind = hit_kind(hit, level);
                format!(" · hard press from {level} · last hit {hit} ({kind})")
            }
            None => format!(" · hard press from {level}"),
        };
        Used::Akai {
            program,
            verified: self.modes.context_verified,
            hard,
        }
    }
    /// Tiled layout for `text` in the details pane (SPEC-UI layout).
    fn screen(&self, text: &str) -> crate::screen::Screen {
        let size = self.size();
        let state = self
            .output
            .as_ref()
            .map(|o| o.keyboard.status(|control| self.name(control)))
            .unwrap_or_else(|| format!("PAUSED | {} saved assignments", self.run_mappings.len()));
        let state = state.replacen("PAUSED", &self.run_label(), 1);
        let feedback = if !self.feedback_allowed
            && (self.idle.enabled() || self.run_mappings.iter().any(|m| m.feedback.enabled()))
        {
            "Saved feedback off: select and verify hardware with /prog-select."
        } else {
            ""
        };
        let connection = self
            .input
            .as_ref()
            .map(|input| format!("connected {}", input.port))
            .unwrap_or_else(|| "closed/disconnected".into());
        let mut state_lines = state.lines();
        let input_on = self.input.is_some() && self.input_light(Instant::now());
        let midi_status = if self.connecting {
            "preparing fresh snapshot"
        } else if self.retry.is_some() {
            "waiting/retrying"
        } else {
            &connection
        };
        let connection_line = if size.0 < 75 {
            format!(
                "{} | MIDI {} | Input {}",
                if self.dictation.missing() {
                    "Flow not installed"
                } else {
                    "VibeConsole"
                },
                crate::screen::bulb(self.input.is_some()),
                crate::screen::bulb(input_on)
            )
        } else {
            format!(
                "{} | MIDI {} {midi_status} | Input {}",
                if self.dictation.missing() {
                    "VibeConsole: Wispr Flow not installed"
                } else {
                    "VibeConsole"
                },
                crate::screen::bulb(self.input.is_some()),
                crate::screen::bulb(input_on)
            )
        };
        // v7.7 ticket 160: the app profile in use, as a chip.
        let chip = self.profile_chip();
        let run = state_lines.next().unwrap_or_default();
        let line = |short| status_line(&self.controller_used(short), &chip, run);
        // v7.9 ticket 164 (in 163): Mappings names the hard-press level only when its row still
        // fits, so Configure keeps every row (narrow_resize at 19x100).
        let status = (self.tab == 1 && !(self.last_xbox && self.gamepad.is_some()))
            .then(|| line(true))
            .filter(|long| long.chars().count() < size.0)
            .unwrap_or_else(|| line(false));
        let header = format!("{connection_line}\n{status}");
        let mut live = state_lines.map(String::from).collect::<Vec<_>>();
        let notice = if !self.error.is_empty() {
            format!("Error: {}", self.error.replace('\n', " "))
        } else if !self.notice.is_empty() {
            self.notice.replace('\n', " ")
        } else if !feedback.is_empty() {
            feedback.into()
        } else {
            self.controller
                .as_ref()
                .map(|c| format!("Feedback: {}", c.status))
                .unwrap_or_default()
        };
        let hints = match (self.at_menu, size.0 < 75) {
            (true, true) => "Tab 1–0 · ↑↓ · Enter · Esc · Ctrl+C: quit",
            (true, false) => {
                "Tab ←→ 1–0: tabs | Up/Down: move | Enter: open | /: find | z: focus | Esc: quit | Ctrl+C: quit"
            }
            (false, true) => "↑↓ · Enter · Space · Esc · Ctrl+C: quit",
            (false, false) => {
                "Up/Down: move | Enter: confirm | Space: select | Esc: back | Ctrl+C: quit"
            }
        };
        // v7.8 ticket 19: after an Xbox press its buttons; else the Akai's or the keys'.
        let xbox = &self.xbox_hints[usize::from(!self.at_menu)];
        let akai = &self.hint_line[usize::from(!self.at_menu)];
        let hints = if self.prompt_page {
            // v7.9 ticket 07: the prompt-writing page's own keys, for the device used last.
            match (self.last_xbox, self.akai_last) {
                (true, _) => &self.page_hints[1],
                (false, true) => &self.page_hints[0],
                (false, false) => PROMPT_KEYS,
            }
        } else if self.last_xbox && self.menu_pad_on() {
            PAD_MENU_HINTS // v7.9 ticket 26: the controller drives the menus
        } else if self.last_xbox && !xbox.is_empty() {
            xbox
        } else if (self.at_menu || self.akai_last) && !akai.is_empty() {
            akai // v7.9 ticket 51: other screens too, after an Akai press
        } else {
            hints
        };
        // v7.9 ticket 96: the Xbox line, and focus unknown is the only reason the menus
        // don't follow the controller (Learn, Detect, a speed capture and voice take it anyway).
        let hints = if self.last_xbox
            && !self.prompt_page
            && !xbox.is_empty()
            && self.voice.is_none()
            && !self.modes.detecting()
            && self.speed.is_none()
            && self.terminal_focus.or(self.own_focus).is_none()
        {
            format!("{hints} · menus: unavailable (no focus report)")
        } else {
            hints.to_owned()
        };
        let hints = if self.at_menu && self.tab == 3 && self.prompt_move_hint {
            format!("M: next category · {hints}")
        } else {
            hints
        };
        // v7.7 ticket 156: badges while their state lasts.
        let waiting = (self.agent_rows().iter())
            .filter(|row| row.state.asks())
            .count();
        let unplugged = self.input.is_none()
            || (self.xbox_seen
                && self
                    .gamepad
                    .as_ref()
                    .is_some_and(|p| p.connected().is_empty()));
        let mut tabs = TABS
            .iter()
            .map(|(label, _)| (*label).to_owned())
            .collect::<Vec<_>>();
        if waiting > 0 {
            tabs[2] += &format!(" ●{waiting}");
        }
        if unplugged {
            tabs[4] += " !";
        }
        if !self.pages.problems.is_empty() {
            tabs[7] += &format!(" !{}", self.pages.problems.len());
        }
        let mut screen = crate::screen::Screen {
            tabs,
            groups: TAB_GROUPS.to_vec(),
            active_tab: self.tab,
            header,
            commands: Vec::new(),
            anchor: self.menu,
            focus_commands: self.at_menu,
            details: text.into(),
            notice,
            live: Vec::new(),
            hints,
            panes: Vec::new(),
        };
        // `> ` marks the selection only on the menu; a command's screen shows it as `• `.
        let selected = if self.at_menu { self.menu } else { usize::MAX };
        let panes = self.tab_panes(self.tab, crate::screen::pane_width(size.0), selected);
        if self.at_menu {
            let mut number = 0;
            for (title, entries) in panes {
                let mut pane = crate::screen::Pane {
                    title,
                    rows: Vec::new(),
                    anchor: 0,
                    focused: false,
                };
                for (lines, _) in entries {
                    pane.rows.extend(lines);
                    if number == self.menu {
                        pane.anchor = pane.rows.len() - 1;
                        pane.focused = true;
                    }
                    number += 1;
                }
                screen.panes.push(pane);
            }
            return screen;
        }
        // A command's own screen: the tab's rows on the left, the one that opened it marked.
        let rows = panes
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .enumerate();
        for (index, (lines, open)) in rows {
            for line in lines {
                let line = match line.strip_prefix("  ") {
                    Some(rest) if index == self.menu && open.is_some() => format!("• {rest}"),
                    _ => line,
                };
                screen.commands.push(line);
            }
        }
        let (width, height) = screen.live_size(size.0, size.1);
        live.extend(self.status_lines());
        live.extend(self.toggle_preview(width, height.saturating_sub(live.len())));
        screen.live = live;
        screen
    }

    /// v7.9 ticket 32: a MIDI message as a note event; a press at or above the level on a
    /// pad or key with a hard mapping (in the mappings in use) is its hard press.
    fn note_event(&mut self, message: [u8; 3]) -> Option<Event> {
        let hard = (self.run_mappings.iter())
            .filter(|m| m.control.message == crate::Message::Note && m.control.direction == 1)
            .map(|m| Control {
                direction: 0,
                ..m.control
            })
            .collect();
        self.detector.hard = Some((self.hard_level, hard));
        self.detector.observe(message)
    }
    fn reset_input_lights(&mut self) {
        self.kept_midi = None;
        self.detector = Detector::default();
        self.input_flash = None;
        self.note_flashes.clear();
        self.cc_values.clear();
        self.bend = None;
        if let Some(speed) = &mut self.speed
            && speed.akai_knob.take().is_some()
            && let Some(row) = speed
                .akai
                .as_mut()
                .and_then(|device| device.knob_test.as_mut())
        {
            *row = "knob, 3 s: not measured: MIDI input changed, press T to retry".into();
        }
    }

    fn note_light(&self, control: Control, now: Instant) -> bool {
        self.detector.down.contains(&control)
            || self
                .note_flashes
                .get(&control)
                .is_some_and(|deadline| now < *deadline)
    }

    fn input_light(&self, now: Instant) -> bool {
        !self.detector.down.is_empty() || self.input_flash.is_some_and(|deadline| now < deadline)
    }

    fn observe_light(&mut self, event: Option<&Event>, now: Instant) {
        self.input_flash = Some(now + Duration::from_millis(200));
        if let Some(Event::Press(control)) = event {
            // v7 ticket 44: Xbox buttons flash in detect like notes.
            if matches!(
                control.message,
                crate::Message::Note | crate::Message::Button
            ) {
                self.note_flashes
                    .insert(*control, now + Duration::from_millis(200));
            }
        }
    }

    /// `[●] Toggle N: <physical name> (<shortcut>)` per toggle mapping, in saved order (SPEC-UI story 5).
    fn toggle_preview(&self, width: usize, height: usize) -> Vec<String> {
        let toggles = self
            .run_mappings
            .iter()
            .filter(|mapping| mapping.behavior == mappings::Behavior::Toggle)
            .collect::<Vec<_>>();
        if toggles.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let mut count = 0;
        for (index, mapping) in toggles.iter().enumerate() {
            let on = self
                .output
                .as_ref()
                .is_some_and(|output| output.keyboard.active(mapping.control));
            let line = crate::screen::toggle_line(
                index + 1,
                &self.name(mapping.control),
                &mapping.action_label(),
                on,
            );
            let rows = crate::screen::wrap(&line, width);
            if lines.len() + rows.len() >= height {
                break;
            }
            lines.extend(rows);
            count += 1;
        }
        // ponytail: the pane shows what fits; /list shows every mapping/state in large setups.
        let mut rows = vec![format!("Toggles {count}/{} · /list", toggles.len())];
        rows.extend(lines);
        rows
    }

    /// Bank A | Bank B panes over piano, knobs and joystick; one Unidentified pane when the
    /// program is unverified (SPEC-UI story 4). `live` gates bulbs on an open MIDI input.
    fn detection_view(&self, (columns, rows): (usize, usize), live: bool) -> String {
        use crate::screen::{bulb, fit, grid, group, wrap};
        let now = Instant::now();
        let width = self.screen("").details_size(columns, rows).0;
        let lit = |control| fit(bulb(live && self.note_light(control, now)), 6);
        let raw = |c: Control| format!("{} Note ch{} #{}", lit(c), c.channel, c.id);
        let value = |v: Option<String>| v.unwrap_or_else(|| "–".into());
        let mut measurements = self
            .speed_rows()
            .iter()
            .flat_map(|row| wrap(row, width))
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        // v7.8 ticket 58: first, so a short terminal never clips it.
        if let Some(n) = self.speed.as_ref().map(|s| s.kept.len()).filter(|n| *n > 0) {
            rows.push(format!(
                "K: kept results ({n}), each with its device, connection and date"
            ));
        }
        if self.speed.as_ref().is_some_and(|speed| {
            [&speed.akai, &speed.xbox]
                .into_iter()
                .flatten()
                .any(|device| !device.test.is_empty())
        }) {
            rows.append(&mut measurements);
        }
        let Some((_, payload)) = self.program() else {
            let mut items = self
                .note_flashes
                .keys()
                .filter(|c| c.message == crate::Message::Note)
                .map(|c| raw(*c))
                .collect::<Vec<_>>();
            items.extend(
                self.cc_values
                    .iter()
                    .map(|((channel, id), v)| format!("CC ch{channel} #{id}: {v}")),
            );
            items.extend(
                self.bend
                    .map(|(channel, v)| format!("Bend ch{channel}: {v}")),
            );
            rows.extend(group(
                "Unidentified",
                &grid(&items, width.saturating_sub(4)),
                width,
            ));
            rows.extend(self.xbox_rows(width, live));
            rows.append(&mut measurements);
            rows.push(fit(&self.last_event, width).trim_end().into());
            return rows.join("\n");
        };
        let pads = mappings::pad_controls(&payload);
        // As on the MPK Mini MK3: Pads 5–8 above Pads 1–4, each a name / bulb / note cell,
        // boxed where 10-column boxes fit (stacked, 160+) and a plain grid otherwise.
        let bank = |title, first: usize, width: usize| {
            let cell = width.saturating_sub(4) / 4;
            let boxed = cell >= 10;
            let pad = " ".repeat(cell.saturating_sub(10) / 2); // centres each box in its cell
            let edge =
                |left, right| fit(&format!("{pad}{left}{}{right}", "─".repeat(8)), cell).repeat(4);
            let mut lines = Vec::new();
            for row in [4, 0] {
                let cells = |text: &dyn Fn(usize) -> String| {
                    (row..row + 4)
                        .map(|n| {
                            let text = text(n);
                            fit(
                                &if boxed {
                                    format!("{pad}│ {} │", fit(&text, 6))
                                } else {
                                    text
                                },
                                cell,
                            )
                        })
                        .collect::<String>()
                };
                if boxed {
                    lines.push(edge('┌', '┐'));
                } else if row == 0 {
                    lines.push(String::new());
                }
                lines.push(cells(&|n| format!("Pad {}", n + 1)));
                lines.push(cells(&|n| match pads[first + n] {
                    Some(c) => lit(c),
                    None => bulb(false).into(),
                }));
                lines.push(cells(&|n| match pads[first + n] {
                    Some(c) => format!("#{}", c.id),
                    None => "none".into(),
                }));
                if boxed {
                    lines.push(edge('└', '┘'));
                }
            }
            group(title, &lines, width)
        };
        if columns >= 100 {
            let half = width / 2;
            let right = bank("Bank B", 8, width - half);
            for (a, b) in bank("Bank A", 0, half).iter().zip(&right) {
                rows.push(format!("{a}{b}"));
            }
        } else {
            rows.extend(bank("Bank A", 0, width));
            rows.extend(bank("Bank B", 8, width));
        }
        let knobs = (0..8).map(|k| payload[0x55 + 20 * k]).collect::<Vec<_>>();
        let mut items = knobs
            .iter()
            .enumerate()
            .map(|(k, id)| {
                let v = self.cc_values.iter().find(|((_, cc), _)| cc == id);
                format!(
                    "Knob {} · CC {id}: {}",
                    k + 1,
                    value(v.map(|(_, v)| v.to_string()))
                )
            })
            .collect::<Vec<_>>();
        items.push(format!(
            "Joystick X: {}",
            value(self.bend.map(|(_, v)| v.to_string()))
        ));
        items.extend(
            self.cc_values
                .iter()
                .filter(|((_, id), _)| !knobs.contains(id))
                .map(|((channel, id), v)| format!("CC ch{channel} #{id}: {v}")),
        );
        // Notes off the pad table, e.g. piano keys; mapped ones keep their saved physical name.
        items.extend(
            self.note_flashes
                .keys()
                .filter(|c| c.message == crate::Message::Note && !pads.contains(&Some(**c)))
                .map(|c| {
                    if self.run_mappings.iter().any(|m| m.control == *c) {
                        format!("{} {}", lit(*c), self.name(*c))
                    } else {
                        raw(*c)
                    }
                }),
        );
        rows.extend(group(
            "Piano · Knobs · Joystick",
            &grid(&items, width.saturating_sub(4)),
            width,
        ));
        rows.extend(self.xbox_rows(width, live));
        rows.append(&mut measurements);
        rows.push(fit(&self.last_event, width).trim_end().into());
        rows.join("\n")
    }
    /// The detect screen's Xbox section for the controller this session has open.
    fn xbox_rows(&self, width: usize, live: bool) -> Vec<String> {
        let now = Instant::now();
        let connected = self.gamepad.as_ref().map(|pad| pad.connected());
        let xbox = self
            .gamepad
            .as_ref()
            .zip(connected.as_deref())
            .map(|(pad, names)| (names, &pad.down, pad.analog));
        let warnings = (self.gamepad.as_ref()).map_or_else(Vec::new, |pad| pad.mapping_warnings());
        let (guide, lock) = self
            .detect_xbox
            .as_ref()
            .map_or((None, None), |xbox| (xbox.guide_mapped, xbox.lock.clone()));
        let lit = |c| live && self.note_light(c, now);
        let share = self.gamepad.as_ref().and_then(|pad| pad.share_key());
        xbox_group(xbox, &warnings, guide, lock, share, lit, width)
    }
    fn refresh_detect_xbox(&mut self) {
        if self.gamepad.is_none() {
            self.detect_xbox = None;
            return;
        }
        // The in-process save count cannot see config edits and replacements by another process.
        let stamp = |path: &Path| {
            path.metadata()
                .map(|file| {
                    use vibeconsole_core::system::files;
                    (files::identity(&file), files::changed(&file))
                })
                .map_err(|error| error.kind())
        };
        let dir = self.path.parent().unwrap_or(Path::new(""));
        let files = vibeconsole_core::config::FILES.map(|name| stamp(&dir.join(name)));
        let legacy = stamp(&self.path);
        if self.detect_xbox.as_ref().is_some_and(|xbox| {
            xbox.files == files
                && xbox.legacy == legacy
                && xbox.program == self.xbox_program
                && xbox.layer == self.layer
                && xbox.profile == self.profile
        }) {
            return;
        }

        let mut xbox = DetectXbox {
            files,
            legacy,
            program: self.xbox_program,
            layer: self.layer,
            profile: self.profile.clone(),
            program_name: String::new(),
            guide_mapped: None,
            lock: None,
        };
        if let Ok(config) = mappings::load_config(&self.path) {
            xbox.program_name = mappings::xbox_program_name(&config, self.xbox_program);
            xbox.guide_mapped =
                Some(self.xbox_layout_in(&config).iter().any(|m| {
                    m.control.direction == 2 && crate::gamepad::is_guide_press(m.control)
                }));
            xbox.lock = config.lock.map(|lock| match lock {
                mappings::Lock::Default => "Default".into(),
                mappings::Lock::Profile(name) => name,
            });
        }
        self.detect_xbox = Some(xbox);
    }

    fn detect(&mut self) -> Result<()> {
        self.suspend(ModeCause::Opened(Page::Detect))?;
        if self.input.is_none() && !self.scripted() {
            match self.open_input() {
                Ok(input) => {
                    self.input = Some(input);
                    self.reset_input_lights();
                }
                // v7 ticket 44: an Xbox controller alone is enough to detect.
                Err(_) if self.gamepad.is_some() => {}
                Err(error) => return Err(error),
            }
        }
        // v7.8 ticket 26: the speed rows live only on this page; leaving (or an error) ends
        // any test, so nothing is measured while Run sends keys.
        self.speed = Some(self.speed_devices());
        if let Some(pad) = &mut self.gamepad {
            pad.button_reported_at.clear();
        }
        let result = self.detect_loop();
        self.detect_xbox = None;
        self.speed = None;
        self.because(ModeCause::Closed(Page::Detect));
        if let Some(pad) = &mut self.gamepad {
            pad.reports = None;
        }
        result
    }
    fn detect_loop(&mut self) -> Result<()> {
        loop {
            self.tick()?;
            self.speed_tick();
            self.refresh_detect_xbox();
            let live = self.input.is_some() || self.gamepad.is_some();
            let view = self.detection_view(self.size(), live);
            self.draw_frame(&view)?;
            if self.input.is_none() && self.gamepad.is_none() && !self.scripted() {
                return Err(stage(Stage::ControllerIo)(&self.error));
            }
            match self.key()? {
                Some(Key::Enter | Key::Escape) => return Ok(()),
                // Only the keyboard's T: controller buttons are what Detect is showing.
                Some(Key::Character(b't' | b'T')) => self.speed_start(),
                Some(Key::Character(b'k' | b'K')) => self.kept_view()?,
                _ => {}
            }
        }
    }
    /// v7.8 ticket 58: Detect's kept results on a page of their own (Up/Down scroll; K, Esc
    /// or Enter: back to live Detect). Only reads speed-tests.tsv: no test starts or is kept.
    fn kept_view(&mut self) -> Result<()> {
        let mut first = 0;
        loop {
            self.tick()?;
            let (text, last) = self.kept_text(self.size(), first);
            first = first.min(last);
            self.draw(&text)?;
            match self.key()? {
                Some(Key::Escape | Key::Enter | Key::Character(b'k' | b'K')) => return Ok(()),
                Some(Key::Up) => first = first.saturating_sub(1),
                Some(Key::Down) => first = (first + 1).min(last),
                _ => {}
            }
        }
    }
    /// The kept results' page from row `first` at this terminal size, and the last first row.
    fn kept_text(&self, (columns, rows): (usize, usize), first: usize) -> (String, usize) {
        let (width, height) = self.screen("").details_size(columns, rows);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let kept = self.speed.as_ref().map_or(&[][..], |s| &s.kept[..]);
        let mut lines = vec![
            format!(
                "Kept results ({}) · {}",
                kept.len(),
                self.speed_file().display()
            ),
            "Up/Down: scroll | K or Esc: back to live Detect".into(),
            String::new(),
        ];
        let head = lines.len();
        if kept.is_empty() {
            lines.push("None kept yet: T on live Detect runs a test and keeps its result.".into());
        }
        for record in kept {
            lines.push(format!(
                "{} · {} · {}",
                record.device,
                record.connection,
                crate::speed::date(record.when, now)
            ));
            lines.push(match &record.result {
                crate::speed::Kind::Link(link) => format!("  Link: {}", link.text()),
                crate::speed::Kind::Presses { low, high, average } => format!(
                    "  Presses: handled after {low:.0}–{high:.0} ms, average {average:.0} ms"
                ),
            });
        }
        let lines = (lines.iter())
            .flat_map(|line| crate::screen::wrap(line, width))
            .collect::<Vec<_>>();
        let room = height.saturating_sub(head).max(1);
        let last = lines.len().saturating_sub(head + room);
        let first = first.min(last);
        let shown = (lines[..head].iter())
            .chain(lines[head..].iter().skip(first).take(room))
            .cloned()
            .collect::<Vec<_>>();
        (shown.join("\n"), last)
    }

    /// v7.8 ticket 26: the devices Detect measures: how each is connected (read-only), and
    /// the results kept for it.
    fn speed_devices(&self) -> Speed {
        let sys = Path::new(vibeconsole_core::system::SYS);
        let emulated = vibeconsole_core::emulated().is_some();
        let xbox = self.gamepad.as_ref().and_then(|pad| {
            let name = pad.connected().into_iter().next()?;
            let details = pad.details();
            let connection = details
                .first()
                .cloned()
                .unwrap_or_else(|| "unknown link".into());
            let measured = "its report timing can't be read, so it's measured below";
            let link = if emulated {
                "an emulator: no link to read".into()
            } else if connection == crate::gamepad::Link::Bluetooth.text() {
                format!("Bluetooth · {measured}")
            } else {
                pad.usb_ids()
                    .and_then(|(vendor, product)| crate::speed::usb_link(sys, &vendor, &product))
                    .unwrap_or_else(|| format!("{connection} · {measured}"))
            };
            Some(SpeedDevice {
                header: format!("{name}{}", link_text(&details)),
                name,
                connection,
                link,
                ..SpeedDevice::default()
            })
        });
        let akai = self.input.as_ref().map(|input| {
            let name = if input.akai {
                "Akai MPK mini 3".to_owned()
            } else {
                midi::device_name(&input.port)
            };
            let usb = (input.akai && !emulated)
                .then(|| crate::speed::usb_link(sys, "09e8", "1049"))
                .flatten();
            SpeedDevice {
                header: name.clone(),
                name,
                connection: if usb.is_some() { "USB" } else { "MIDI" }.into(),
                link: usb.map_or_else(
                    || "MIDI · its link can't be read here".into(),
                    |usb| format!("{usb} · MIDI read as it arrives"),
                ),
                knob_test: input.akai.then(String::new),
                ..SpeedDevice::default()
            }
        });
        Speed {
            xbox,
            akai,
            kept: crate::speed::load(&self.speed_file()),
            ..Speed::default()
        }
    }
    fn speed_file(&self) -> PathBuf {
        self.path.with_file_name("speed-tests.tsv")
    }
    /// T starts fresh link samples and the MIDI press test.
    fn speed_start(&mut self) {
        let Some(speed) = &mut self.speed else {
            return;
        };
        let started = Instant::now();
        if let (Some(device), Some(pad)) = (&mut speed.xbox, &mut self.gamepad) {
            pad.reports = Some(Vec::new());
            speed.xbox_since = Some(started);
            device.test = "running: keep moving the right stick (3 s left)".into();
        }
        if let Some(device) = &mut speed.akai {
            speed.akai_delays = Some(Vec::new());
            device.test = format!("running: press pads (0 of {AKAI_PRESSES})");
            if let Some(row) = &mut device.knob_test {
                speed.akai_knob = Some(KnobTest {
                    armed: started,
                    first: None,
                    source: None,
                    stamps: Vec::new(),
                });
                *row = KNOB_WAITS.into();
            }
        }
    }
    fn speed_knob(&mut self, [status, cc, _]: [u8; 3], timing: midi::Timing) {
        if status & 0xf0 != 0xb0 {
            return;
        }
        let program = self.program();
        let Some(test) = self
            .speed
            .as_mut()
            .and_then(|speed| speed.akai_knob.as_mut())
        else {
            return;
        };
        let source = (status & 0xf, cc);
        if timing.received < test.armed {
            return; // queued before T
        }
        if test.source.is_none()
            && program.is_some_and(|(_, payload)| (0..8).all(|k| payload[0x55 + 20 * k] != cc))
        {
            return;
        }
        // Use just one CC source. With no verified program, the first CC can be identified
        // only by channel and number, so the test asks the user to turn one knob.
        if *test.source.get_or_insert(source) != source {
            return;
        }
        let first = *test.first.get_or_insert(timing.received);
        if timing.received.saturating_duration_since(first) < LINK_TEST {
            test.stamps.push(timing.stamp_us);
        }
    }
    /// A press reached Detect: name it with its delay, and count it in the Akai's test.
    fn speed_press(&mut self, xbox: bool, name: String, delay: Option<f64>) {
        let Some(speed) = &mut self.speed else {
            return;
        };
        let device = if xbox {
            &mut speed.xbox
        } else {
            &mut speed.akai
        };
        if let Some(device) = device {
            device.press = Some((name, delay));
        }
        if let (false, Some(delays), Some(ms), Some(device)) =
            (xbox, &mut speed.akai_delays, delay, &mut speed.akai)
        {
            if delays.len() >= AKAI_PRESSES {
                return; // the test ends at the next tick; presses after the 10th don't count
            }
            delays.push(ms);
            device.test = format!("running: press pads ({} of {AKAI_PRESSES})", delays.len());
        }
    }
    /// Ends a test whose time or presses are up, and keeps its result (atomically; a failed
    /// save is shown on the device's row and keeps the old file).
    fn speed_tick(&mut self) {
        let path = self.speed_file();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let Some(speed) = &mut self.speed else {
            return;
        };
        let mut save = |name: &str, connection: &str, row: &mut String, result| {
            let result = crate::speed::Kept {
                device: name.into(),
                connection: connection.into(),
                when: now,
                result,
            };
            match crate::speed::keep(&path, result) {
                Ok(all) => speed.kept = all,
                Err(error) => row.push_str(&format!(" · not kept: {error}")),
            }
        };
        let mut finish_link =
            |name: &str, connection: &str, row: &mut String, control, stamps: &[u64]| {
                match crate::speed::link(stamps) {
                    Ok(link) => {
                        *row = format!("{control}, 3 s: {}", link.text());
                        save(name, connection, row, crate::speed::Kind::Link(link));
                    }
                    Err(error) => *row = format!("{control}, 3 s: not measured: {error}"),
                }
            };
        if let (Some(since), Some(device)) = (speed.xbox_since, &mut speed.xbox) {
            let left = LINK_TEST.saturating_sub(since.elapsed());
            if left.is_zero() {
                speed.xbox_since = None;
                let stamps = (self.gamepad.as_mut())
                    .and_then(|pad| pad.reports.take())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_micros() as u64)
                    .collect::<Vec<_>>();
                finish_link(
                    &device.name,
                    &device.connection,
                    &mut device.test,
                    "right stick",
                    &stamps,
                );
            } else {
                device.test = format!(
                    "running: keep moving the right stick ({} s left)",
                    left.as_secs() + 1
                );
            }
        }
        if let (Some(test), Some(device)) = (&speed.akai_knob, &mut speed.akai)
            && let Some(row) = &mut device.knob_test
        {
            match test
                .first
                .map(|first| LINK_TEST.saturating_sub(first.elapsed()))
            {
                None => *row = KNOB_WAITS.into(),
                Some(left) if left.is_zero() => {
                    let test = speed.akai_knob.take().unwrap();
                    finish_link(&device.name, &device.connection, row, "knob", &test.stamps);
                }
                Some(left) => {
                    *row = format!("running: turn one knob ({} s left)", left.as_secs() + 1)
                }
            }
        }
        if let (Some(delays), Some(device)) = (&speed.akai_delays, &mut speed.akai)
            && delays.len() >= AKAI_PRESSES
        {
            if let Some(d) = crate::speed::delays(delays) {
                device.test = d.text(delays.len());
                save(
                    &device.name,
                    &device.connection,
                    &mut device.test,
                    crate::speed::Kind::Presses {
                        low: d.low,
                        high: d.high,
                        average: d.average,
                    },
                );
            }
            speed.akai_delays = None;
        }
    }
    /// Detect's rows for each device: header, link, last press, speed test, and the last
    /// result kept for each of its connections, side by side.
    fn speed_rows(&self) -> Vec<String> {
        let Some(speed) = &self.speed else {
            return Vec::new();
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut rows = Vec::new();
        for (device, start) in [
            (&speed.xbox, "T: move the right stick for 3 s"),
            (&speed.akai, "T: then press 10 pads"),
        ] {
            let Some(device) = device else {
                continue;
            };
            rows.push(device.header.clone());
            rows.push(format!("  Link        {}", device.link));
            rows.push(format!(
                "  Last press  {}",
                match &device.press {
                    None => "–".to_owned(),
                    Some((name, Some(ms))) => {
                        format!("{name} · handled {ms:.0} ms after the computer got it")
                    }
                    Some((name, None)) => format!("{name} · {}", crate::speed::CLOCK_CHANGED),
                }
            ));
            if let Some(knob) = &device.knob_test {
                let line = if knob.is_empty() {
                    "T: turn one knob for 3 s"
                } else {
                    knob
                };
                rows.push(format!("  Link test   {line}"));
            }
            rows.push(format!(
                "  Speed test  {}",
                if device.test.is_empty() {
                    start
                } else {
                    &device.test
                }
            ));
            let mut before = Vec::new();
            for kept in speed.kept.iter().filter(|k| k.device == device.name) {
                if device.knob_test.is_some()
                    && let crate::speed::Kind::Link(link) = &kept.result
                {
                    rows.push(format!(
                        "  Kept link   {} ({}): {}",
                        kept.connection,
                        crate::speed::date(kept.when, now),
                        link.text()
                    ));
                } else {
                    before.push(kept.text(now));
                }
            }
            if !before.is_empty() {
                rows.push(format!("  Kept        {}", before.join(" · ")));
            }
        }
        if !rows.is_empty() {
            rows.push("Measured inside this computer. The time inside the device and over the air can't be measured without extra hardware.".into());
        }
        rows
    }

    fn size(&self) -> (usize, usize) {
        #[cfg(test)]
        if let Some(size) = self.script.as_ref().and_then(|play| play.size) {
            return size;
        }
        let or = |size: usize, usual| if size > 0 { size } else { usual };
        let (columns, rows) = tty::size();
        (or(columns, 80), or(rows, 24))
    }
    fn open(path: &Path) -> Result<Self> {
        Self::open_mode(path, false)
    }
    fn open_mode(path: &Path, headless: bool) -> Result<Self> {
        let original = match headless {
            true => None,
            false => Some(
                tty::Settings::now().map_err(|_| "interactive mode needs a terminal on stdin")?,
            ),
        };
        let mut terminal = Self {
            context: mappings::Context::FIRST,
            device: None,
            gamepad: None,
            #[cfg(not(test))]
            button_source: Box::new(vibeconsole_core::button_devices::scan),
            #[cfg(test)]
            button_source: Box::new(|| Ok(Vec::new())),
            button_devices: Default::default(),
            approved_buttons: mappings::read_config(path)
                .map_or_else(|_| Vec::new(), |c| c.button_devices),
            button_scan_at: None,
            picked_keys: mappings::read_config(path)
                .map_or_else(|_| Vec::new(), |c| mappings::picked_keys(&c)),
            picked: std::rc::Rc::new(std::cell::RefCell::new(crate::keyboard_keys::Picked::new(
                #[cfg(not(test))]
                Box::new(crate::keyboard_keys::catch),
                #[cfg(test)]
                Box::new(|_| Err("no window extension in a test".into())),
            ))),
            catch_at: None,
            catch_said: String::new(),
            detect_xbox: None,
            headset_audio: None,
            layer: 1,
            layer_key: None,
            layer_tap_press: None,
            xbox_program: 1,
            xbox_link: String::new(),
            program_keys: crate::gamepad::ProgramKeys::default(),
            last_xbox: false,
            share_echo: None,
            sent: None,
            akai_last: false,
            xbox_hints: [String::new(), String::new()],
            prompt_page: false,
            prompt_move_hint: false,
            page_hints: Default::default(),
            pad_keys: Default::default(),
            pad_key: false,
            terminal_focus: None,
            leave_hold: None,
            answer: None,
            profile: None,
            follow_apps: false,
            focus_unavailable: false,
            last_focus: None,
            guide: crate::gamepad::Guide::default(),
            taps: crate::gamepad::Taps::default(),
            button_combos: crate::gamepad::ButtonCombos::default(),
            clock: crate::gamepad::Clock::default(),
            tap_times: (400, 300),
            speaker: Speaker::default(),
            positions: crate::actions::Positions::default(),
            holds: crate::actions::Holds::default(),
            pointer: None,
            pointer_carry: (0.0, 0.0),
            pointer_at: Instant::now(),
            follow_programs: false,
            follow_retry: Instant::now(),
            port_missing_since: None,
            program_names: (1..=8).map(|n| format!("Program {n}")).collect(),
            program_snapshot: None,
            original,
            typed: Default::default(),
            stop: Arc::new(AtomicBool::new(false)),
            stopped_by: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stop_journaled: false,
            signals: Vec::new(),
            input: None,
            speed: None,
            detector: Detector::default(),
            hard_level: vibeconsole_core::HARD_LEVEL,
            motion: crate::motion::Motion::default(),
            capture: None,
            output: None,
            control_socket: None,
            actions: crate::actions::Dispatcher::new(),
            dictation: Dictation::default(),
            combo_resume: false,
            screen_lock: Default::default(),
            phases: BTreeMap::new(),
            probed: BTreeMap::new(),
            xbox_status: Vec::new(),
            probe: None,
            knob_lines: Default::default(),
            overtaken_knob_lines: Default::default(),
            reopening_said: false,
            #[cfg(test)]
            agents: Agents::default(),
            #[cfg(not(test))]
            agents: Agents {
                codex_sessions: (crate::status::TOOLS[1].hooks_file().ok())
                    .and_then(|file| Some(file.parent()?.join("sessions"))),
                ask_processes: true,
                ..Agents::default()
            },
            // Tests never start the real logirgb; they put a fake one in `lights.mouse`.
            #[cfg(test)]
            lights: Lights::new(|| Box::new(|_: &[&str]| Err("logirgb: not run in tests".into()))),
            #[cfg(not(test))]
            lights: Lights::new(crate::keyboard::logirgb_runner),
            pages: Pages::default(),
            pointer_moving: false,
            run_state_file: None,
            stated: String::new(),
            waiting: String::new(),
            xbox_notice: String::new(),
            quit_note: String::new(),
            opened_by: Opener::Enter,
            #[cfg(not(test))]
            handy_running: crate::actions::handy_running,
            #[cfg(test)]
            handy_running: || Ok(false),
            dictation_capture: None,
            voice: None,
            voice_draining: false,
            passwords: Passwords::new(vibeconsole_core::passwords::system_store()),
            listening: None,
            #[cfg(test)]
            terminal_run: false,
            pressed: None,
            midi_used: false,
            xbox_seen: false,
            hint_line: Default::default(),
            seen_saves: 0,
            problems_at: None,
            clash_keys: Vec::new(),
            clash_at: None,
            clash_probe: None,
            lookup_path: None,
            #[cfg(test)]
            lookup_home: None,
            codex_go_to: Default::default(),
            #[cfg(test)]
            usage_dir: Some(std::env::temp_dir().join(format!(
                "vibeconsole-test-usage-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ))),
            #[cfg(not(test))]
            usage_dir: crate::usage::dir().ok(),
            usage_pending: crate::usage::Day::default(),
            usage_at: Instant::now(),
            insights_at: None,
            status_at: Instant::now(),
            controller: None,
            resolver: None,
            idle: crate::feedback::Settings::default(),
            path: path.to_path_buf(),
            run_mappings: Vec::new(),
            modes: Modes::started(),
            kept_midi: None,
            practice: None,
            crash: crash::Crash::default(),
            crashed_in: None,
            #[cfg(test)]
            script: None,
            #[cfg(test)]
            test_now: None,
            retry: None,
            connecting: false,
            reconnected: false,
            feedback_allowed: false,
            error: String::new(),
            notice: String::new(),
            last_press: None,
            xbox_learn: None,
            last_event: String::new(),
            input_flash: None,
            note_flashes: BTreeMap::new(),
            cc_values: BTreeMap::new(),
            bend: None,
            at_menu: false,
            menu: 0,
            tab: 0,
            tab_rows: [0; 10],
            live_start: true,
            rows_left: BTreeMap::new(),
            own_focus: None,
            // v7.9 ticket 103: due on the first tick, so the menus follow the controller
            // from launch, not half a second later.
            own_focus_at: Instant::now()
                .checked_sub(STATUS_EVERY)
                .unwrap_or_else(Instant::now),
            refresh: Refresh::default(),
            own_title: format!("VibeConsole-{}", std::process::id()),
            rendered: String::new(),
            rendered_size: (0, 0),
            drawn: false,
            held_enter: None,
            journaled: String::new(),
        };
        for signal in [
            signal_hook::consts::SIGINT,
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGHUP,
            signal_hook::consts::SIGQUIT,
        ] {
            terminal.signals.push(signal_hook::flag::register(
                signal,
                Arc::clone(&terminal.stop),
            )?);
            // v7.7 ticket 226: and which one it was, for the journal.
            terminal.signals.push(signal_hook::flag::register_usize(
                signal,
                Arc::clone(&terminal.stopped_by),
                signal as usize,
            )?);
        }
        #[cfg(not(test))]
        match crate::status::state_dir().and_then(|dir| crate::control_socket::Server::bind(&dir)) {
            Ok(socket) => terminal.control_socket = Some(socket),
            Err(error) => crate::note(format_args!("control socket unavailable: {error}")),
        }
        let Some(original) = original else {
            return Ok(terminal);
        };
        original.session().apply()?; // Drop restores the original
        // v7.7 ticket 208: the terminal's title names this run, so the window extension can
        // tell its window from every other; the old title is pushed and comes back on quit.
        write!(
            io::stdout(),
            "\x1b[?1049h\x1b[?25l{REPORTS_ON}\x1b[22;0t\x1b]2;{}\x07",
            terminal.own_title
        )?;
        io::stdout().flush()?;
        Ok(terminal)
    }

    /// Re-derive running state for status pads; never stored across presses (SPEC). The
    /// probes run on a thread, one at a time; results land on a later tick.
    fn probe_status(&mut self) {
        if let Some(probe) = &self.probe {
            match probe.try_recv() {
                Ok(probed) => {
                    self.probed = probed.mappings;
                    if let Some(speakers) = probed.speakers
                        && self.lights.speakers_on()
                    {
                        match speakers {
                            Ok(rgb) => {
                                if self.lights.speakers_unavailable.take().is_some() {
                                    self.lights.accessories_failed[0] = false;
                                }
                                if self.lights.accessories[0].is_none()
                                    && !self.lights.accessories_failed[0]
                                {
                                    self.lights.accessories[0] = Some(rgb);
                                }
                            }
                            Err(error) => {
                                self.lights.speakers_unavailable = Some(error);
                                if let Some(rgb) = self.lights.accessories[0].take() {
                                    rgb.disconnected();
                                }
                            }
                        }
                        if !self.at_menu || self.tab != 7 {
                            self.refresh_speaker_problem();
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
            self.probe = None;
        }
        self.refresh_xbox_status();
        let pads = self
            .status_mappings()
            .map(|m| (m.control, m.action.clone()))
            .collect::<Vec<_>>();
        let speakers_on = !cfg!(test) && self.lights.speakers_on();
        if pads.is_empty() && !speakers_on {
            return;
        }
        // Sequences are answered here: the dispatcher knows what it has queued.
        let sequences = pads
            .iter()
            .filter(|(_, action)| matches!(action, crate::actions::Action::Sequence(_)))
            .map(|(pad, action)| {
                let running = Ok(Some(self.actions.sequence_running(action)));
                (*pad, (action.clone(), running))
            })
            .collect::<BTreeMap<_, _>>();
        // v9 ticket 05: Flow is asked as the dictation asks it, so a failure keeps its words.
        let flow = self.dictation.running_probe();
        let agents = self
            .agents
            .states
            .iter()
            .map(|(name, window, _)| (name.clone(), window.clone()))
            .collect::<Vec<_>>();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut probed = sequences;
            for (pad, action) in pads {
                probed.entry(pad).or_insert_with(|| {
                    let sample = match action {
                        crate::actions::Action::Flow => flow().map(Some).map_err(|e| e.to_string()),
                        _ => Ok(crate::actions::running(&action, &agents)),
                    };
                    (action, sample)
                });
            }
            let speakers = speakers_on.then(|| {
                let (_, label, model) = crate::status::ACCESSORIES[0];
                crate::keyboard::RgbKeyboards::open_accessory(
                    Path::new(crate::keyboard::RAZER_ACCESSORY),
                    crate::status::Rgb::Off,
                    label,
                    model,
                )
                .map_err(|error| error.to_string())
            });
            let _ = sender.send(StatusProbe {
                mappings: probed,
                speakers,
            });
        });
        self.probe = Some(receiver);
    }
    /// Status pads: the open program's, then the Xbox buttons' on the current layer (v7
    /// ticket 54). A command an Xbox button started keeps its line if the controller goes.
    fn status_mappings(&self) -> impl Iterator<Item = &Mapping> {
        self.run_mappings
            .iter()
            .chain(&self.xbox_status)
            .filter(|m| m.status)
    }
    /// v9 ticket 05: the last sample of `m`'s own action; None until one lands.
    fn sample(&self, m: &Mapping) -> Option<&Sample> {
        (self.probed.get(&m.control))
            .filter(|(action, _)| *action == m.action)
            .map(|(_, sample)| sample)
    }
    fn refresh_xbox_status(&mut self) {
        let layout = self.xbox_layout().unwrap_or_default();
        if let Some(pad) = &mut self.gamepad {
            pad.set_hard_triggers(&layout);
        }
        self.xbox_status = layout.into_iter().filter(|m| m.status).collect();
    }
    /// v7.7 ticket 151: `<control> · <what it does> · <state>` per status pad, in plain
    /// words; the one pressed in the last second starts `◆ ` and ends `← pressed`.
    fn status_lines(&self) -> Vec<String> {
        let now = Instant::now();
        self.status_mappings()
            .map(|m| {
                let word = status_word(self.phases.get(&m.control).copied(), self.sample(m));
                let line = format!("{} · {} · {word}", self.name(m.control), m.action_label());
                let lit = self.pressed.is_some_and(|(control, at)| {
                    control == m.control && now.duration_since(at) < Duration::from_secs(1)
                });
                if lit {
                    format!("◆ {line}  ← pressed")
                } else {
                    format!("  {line}")
                }
            })
            .collect()
    }
    /// v7.7 ticket 151: every agent and outside session, most urgent first: needs input,
    /// decision, working, idle, finished (stable within a state).
    fn agent_rows(&self) -> Vec<AgentRow> {
        self.agents.rows_at(Instant::now(), &self.lights)
    }
    /// v7.7 ticket 164: a press, and what it fired: its family, the keys a shortcut typed, the
    /// prompt it sent. Counts and names only, never the text.
    fn count_press(&mut self, control: Control, fired: Option<&Mapping>) {
        let name = self.name(control);
        let day = &mut self.usage_pending;
        day.add("press", &name, 1);
        let Some(mapping) = fired else {
            return;
        };
        day.add("family", mapping.action.family(), 1);
        if mapping.action == crate::actions::Action::Shortcut {
            let keys = mapping.keys.iter().map(|k| k.split('+').count() as u64);
            day.add("keys", "-", keys.sum());
        }
        for prompt in mapping.action.prompt_files() {
            day.add("prompt", prompt, 1);
        }
    }
    /// v7.7 ticket 164: write the counts gathered since the last write into today's file.
    fn flush_usage(&mut self) {
        self.usage_at = Instant::now();
        let Some(dir) = &self.usage_dir else {
            return;
        };
        match crate::usage::flush(dir, crate::usage::today(), &self.usage_pending) {
            Ok(()) => self.usage_pending = crate::usage::Day::default(),
            Err(error) => self.notice = format!("usage: {error}; counts kept for the next try"),
        }
    }
    /// v7.7 ticket 164: Insights' panes from the last 40 weeks of day files.
    fn read_insights(&mut self) {
        use crate::usage::load;
        self.insights_at = Some(Instant::now());
        let Some(dir) = self.usage_dir.clone() else {
            return;
        };
        let today = crate::usage::today();
        let (days, notices) = load(&dir, today, 280);
        if let Some(notice) = notices.first() {
            self.notice = notice.clone();
        }
        self.pages.insights = insights(&days, today);
    }
    /// v7.7 ticket 151: Enter on an agent: Orca jump or herdr focus through the dispatcher,
    /// tmux `select-window` through the runner, identifiers as single arguments. Going to a
    /// finished agent attends to it.
    fn go_to_agent(&mut self, row: &AgentRow) -> Result<()> {
        use crate::actions::Action;
        match row.host {
            Some(mappings::Host::Orca) => {
                let (session, _) = self
                    .agents
                    .orca_places
                    .get(&row.name)
                    .and_then(OrcaPlace::live)
                    .ok_or_else(|| self.no_orca_pane(&row.name))?;
                self.actions.submit(
                    Action::OrcaJump {
                        agent: session.kind.clone(),
                        folder: session.workspace.clone(),
                        pane: Some(session.pane.clone()),
                    },
                    None,
                )?;
            }
            Some(mappings::Host::Herdr) => self
                .actions
                .submit(Action::HerdrFocus(row.name.clone()), None)?,
            Some(mappings::Host::Tmux) => {
                // v7.9 ticket 154: by its id, looked up by exact name (`2` isn't index 2);
                // ticket 220: through the shared lookup.
                let mut tmux = |args: &[&str]| {
                    Host::run(self, &[&["tmux"][..], args].concat()).map(|out| (true, out))
                };
                let id = crate::actions::vibe_window(&row.window, &mut tmux);
                let Some(id) = id.ok().flatten() else {
                    // v7.7 ticket 257: no tmux server, no `vibe` session or no window of its
                    // own: say so and offer its start (Ensure agent).
                    return self.offer_agent_start(&row.name);
                };
                Host::run(self, &["tmux", "select-window", "-t", &id])?;
            }
            // v7.9 ticket 143: Ensure agent first (it starts the server when none runs); its
            // result opens Codex's terminal (`take_results`).
            Some(mappings::Host::AppServer) => {
                use crate::actions::Step;
                let ensure = Action::Sequence(vec![Step::Agent(row.name.clone())]);
                self.actions.submit_own(ensure)?;
                self.codex_go_to.insert(row.name.clone());
                self.notice = format!("Opening {} in Codex's terminal.", row.name);
                return Ok(());
            }
            None => return Err("a session VibeConsole didn't start; open it where it runs".into()),
        }
        self.clear_finished(std::slice::from_ref(&row.name));
        self.notice = format!("Went to {}.", row.name);
        Ok(())
    }
    /// v7.9 ticket 143: Codex's terminal on the app-server agent's thread, in tmux window
    /// vibe:<agent>: `codex resume --remote unix://<socket> <thread>`, each argument one
    /// argument (tmux runs them without a shell). A window already open is selected; one
    /// started on another thread is reopened on the saved one only once asked (ticket 155).
    /// A plain `codex resume` (a second process) is never run; nothing is typed into Codex.
    fn open_codex_terminal(&mut self, name: &str) -> Result<()> {
        #[cfg(test)]
        let dir = match &self.lookup_home {
            Some(home) => home.join("run"),
            None => crate::status::state_dir()?,
        };
        #[cfg(not(test))]
        let dir = crate::status::state_dir()?;
        let thread = crate::app_server::saved_thread(&dir, name)
            .ok_or_else(|| format!("codex resume: {name} has no valid saved thread"))?;
        let socket = crate::app_server::socket_path(&dir, name);
        let socket = format!(
            "unix://{}",
            socket
                .to_str()
                .ok_or("codex resume: socket path is not UTF-8")?
        );
        // v7.9 ticket 155: each window's id, name and the command tmux started it with (what
        // VibeConsole ran, never Codex's output): an open window is found by exact name.
        // Not `vibe_window` (ticket 220): that lists no start command, which this needs.
        let format = "#{window_id}\t#{window_name}\t#{pane_start_command}";
        let list = ["tmux", "list-windows", "-t", "=vibe", "-F", format];
        let resume = ["codex", "resume", "--remote", &socket, &thread];
        let listed = Host::run(self, &list);
        let open = listed.as_deref().ok().and_then(|out| {
            out.lines()
                .filter_map(|line| line.split_once('\t'))
                .find_map(|(id, rest)| {
                    let (window, started) = rest.split_once('\t').unwrap_or((rest, ""));
                    (window == name).then(|| (id.to_owned(), started.to_owned()))
                })
        });
        let shown = match (listed, open) {
            (_, Some((id, started))) => {
                let shows = started
                    .strip_prefix("codex resume --remote ")
                    .and_then(|rest| rest.rsplit_once(' '))
                    .map(|(_, shows)| shows);
                let shown = match shows {
                    Some(shows) if shows == thread => {
                        format!("Went to {name} (its open Codex window on thread {thread}).")
                    }
                    Some(older) => {
                        let asked = format!(
                            "{name}'s Codex window shows an older thread ({older}): reopen it \
                             on thread {thread}?"
                        );
                        let reopen = format!("Reopen on {thread}");
                        // A dialog over the command list shows only with the list closed.
                        let at_menu = std::mem::replace(&mut self.at_menu, false);
                        let picked = question(self, &asked, &["Cancel".into(), reopen]);
                        self.at_menu = at_menu;
                        if picked? == Some(1) {
                            let respawn = ["tmux", "respawn-window", "-k", "-t", &id];
                            Host::run(self, &[&respawn[..], &resume].concat())?;
                            format!("Reopened {name}'s Codex window on thread {thread}.")
                        } else {
                            format!(
                                "Went to {name} (its Codex window, still on the older thread {older})."
                            )
                        }
                    }
                    None => format!(
                        "Went to {name} (its open window; which Codex thread it shows can't be told)."
                    ),
                };
                Host::run(self, &["tmux", "select-window", "-t", &id])?;
                shown
            }
            (Ok(_), None) => Host::run(
                self,
                &[
                    &["tmux", "new-window", "-t", "=vibe:", "-n", name][..],
                    &resume,
                ]
                .concat(),
            )
            .map(|_| format!("Went to {name} (Codex's terminal on thread {thread})."))?,
            // No `vibe` session (or no tmux server): a new, detached session holds the window.
            (Err(_), None) => Host::run(
                self,
                &[
                    &["tmux", "new-session", "-d", "-s", "vibe", "-n", name][..],
                    &resume,
                ]
                .concat(),
            )
            .map(|_| {
                format!(
                    "Opened {name}'s Codex terminal (thread {thread}) in a new tmux session; \
                     run tmux attach -t vibe to see it."
                )
            })?,
        };
        self.clear_finished(&[name.to_owned()]);
        self.notice = shown;
        Ok(())
    }
    /// v7.7 ticket 257: the agent isn't running in tmux: start it through its Ensure agent
    /// step (its own launch, identifiers only) once asked; Cancel and Esc start nothing.
    fn offer_agent_start(&mut self, name: &str) -> Result<()> {
        use crate::actions::{Action, Step};
        let asked = format!("{name} isn't running in tmux yet: start it?");
        let start = format!("Start {name}");
        // A dialog over the command list shows only with the list closed (as Problem rows).
        let at_menu = std::mem::replace(&mut self.at_menu, false);
        let picked = question(self, &asked, &["Cancel".into(), start]);
        self.at_menu = at_menu;
        if picked? != Some(1) {
            self.notice = format!("{name} isn't running in tmux yet; nothing started.");
            return Ok(());
        }
        let ensure = Action::Sequence(vec![Step::Agent(name.into())]);
        self.actions.submit_own(ensure)?; // v7.9 ticket 156: no pad's
        self.notice = format!("Starting {name} in tmux.");
        Ok(())
    }
    fn refresh_speaker_problem(&mut self) {
        let label = "Speakers RGB";
        let message = if self.lights.accessories_failed[0] {
            Some("Speakers RGB: a lighting effect could not be written")
        } else {
            self.lights.speakers_unavailable.as_deref()
        };
        let existing = self
            .pages
            .problems
            .iter()
            .position(|problem| problem.stage == label);
        match (existing, message.filter(|_| self.lights.speakers_on())) {
            (Some(index), Some(message)) => {
                if self.pages.problems[index].message != message {
                    self.pages.problems[index].message = message.into();
                }
            }
            (Some(index), None) => {
                self.pages.problems.remove(index);
            }
            (None, Some(message)) => {
                self.pages
                    .problems
                    .push(crate::runtime::light_problem(label, message.into()));
            }
            (None, None) => {}
        }
    }
    /// v7.7 ticket 157: doctor's problems, probed now (the extension through the runner).
    fn read_problems(&mut self) {
        let extension =
            Host::run(self, &crate::runtime::EXTENSION_PROBE).is_ok_and(|out| out.contains("true"));
        let exe = std::env::current_exe().ok();
        let clashes = self
            .pages
            .problems
            .extract_if(.., |p| p.stage == SHORTCUT_CLASH)
            .collect::<Vec<_>>();
        self.pages.problems = crate::runtime::problems(
            vibeconsole_core::uinput::check(Path::new("/")),
            crate::runtime::on_path,
            extension,
            exe.as_deref().and_then(Path::to_str),
        );
        // v7.7 ticket 192: a light switched on in Status light patterns that this run found
        // unavailable (no probe here: the mouse's would take half a second). The Xbox button
        // light and the M light keep no such record; doctor checks those.
        if let Some(lights) = &self.lights.devices {
            let mouse = self.lights.mouse.as_ref().is_some_and(|m| m.unavailable());
            let failed = [
                self.lights.button_light_failed,
                self.lights.lock_failed,
                self.lights.macro_missing,
                self.lights.rgb_failed,
                false, // The background speaker probe refreshes its own row.
                self.lights.accessories_failed[1],
                mouse,
            ];
            for ((label, on), failed) in crate::runtime::light_switches(true, lights)
                .into_iter()
                .zip(failed)
            {
                if on && failed {
                    self.pages.problems.push(crate::runtime::light_problem(
                        label,
                        format!("{label}: unavailable when this run tried it; vibeconsole doctor says why"),
                    ));
                }
            }
        }
        // v7.7 ticket 230: GNOME Shell still runs an older window extension than installed.
        let running = crate::actions::running_extension_version(|args| {
            let mut argv = vec![vibeconsole_core::system::desktop::BUS];
            argv.extend(args.iter().map(String::as_str));
            Host::run(self, &argv)
        });
        let installed = crate::runtime::installed_extension_version();
        if let Some((_, Some(problem))) = crate::runtime::extension_age(installed, running) {
            self.pages.problems.push(problem);
        }
        // v7.7 ticket 250: this run's Xbox watcher couldn't start: presses show within 50 ms.
        if let Some(why) = crate::wake::watcher_error() {
            self.pages.problems.push(crate::runtime::Problem {
                stage: "Xbox wake",
                message: crate::wake::line(Err(why.to_owned())),
                fix: crate::runtime::Fix::Show(
                    "vibeconsole doctor shows the Xbox controllers line and why".into(),
                ),
            });
        }
        // v7.7 ticket 242: the login service's note that Flow can't hear its keyboard, from
        // the file doctor reads; no file, nothing listed.
        // Another Dictation app selected: no repair to offer (wispr-flow ticket 11).
        let config = mappings::load_config(&self.path).ok();
        if let Some(note) = self.dictation.note()
            && config.as_ref().is_none_or(|c| c.dictation.repairable())
        {
            self.pages.problems.push(crate::runtime::Problem {
                stage: "Wispr Flow",
                message: note,
                fix: crate::runtime::Fix::Flow,
            });
        }
        // wispr-flow tickets 03, 08: a saved shortcut Flow can't bind here, or not the one the
        // desktop approved for it.
        let keys = config
            .filter(|c| c.dictation.repairable())
            .map_or_else(Vec::new, |c| c.flow_shortcut);
        if !keys.is_empty()
            && let crate::flow::Verdict::Bad(why, approved) =
                (self.dictation.desktop_shortcuts()).verdict(&keys)
        {
            self.pages.problems.push(crate::runtime::Problem {
                stage: "Flow shortcut",
                message: why,
                fix: crate::runtime::Fix::Show(format!(
                    "{}\nHold to talk keeps holding the saved one until you change it.",
                    flow_shortcut_advice(approved.as_deref())
                )),
            });
        }
        self.refresh_speaker_problem();
        if keys == self.clash_keys {
            self.pages.problems.extend(clashes);
        } else {
            self.clash_keys = keys;
            self.clash_at = None;
        }
        // System refreshes every status interval while open. Keep GNOME reads off the loop.
        if !self.clash_keys.is_empty()
            && self.clash_probe.is_none()
            && self
                .clash_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            let keys = self.clash_keys.clone();
            let requested = keys.clone();
            let scan = self.dictation.clashes;
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || drop(sender.send(scan(&keys))));
            self.clash_at = Some(Instant::now());
            self.clash_probe = Some((requested, receiver));
        }
        self.problems_at = Some(Instant::now());
    }
    fn take_shortcut_clashes(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some((requested, probe)) = &self.clash_probe else {
            return;
        };
        let lines = match probe.try_recv() {
            Ok(lines) => lines,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        let current = *requested == self.clash_keys
            && mappings::load_config(&self.path)
                .is_ok_and(|c| c.dictation.repairable() && c.flow_shortcut == *requested);
        self.clash_probe = None;
        if !current {
            return;
        }
        self.pages.problems.retain(|p| p.stage != SHORTCUT_CLASH);
        self.pages
            .problems
            .extend(lines.into_iter().filter_map(|line| {
                let shown = line.strip_prefix("Problem · ")?;
                let (message, fix) = shown.rsplit_once("; ")?;
                message.strip_prefix("Shortcut clash: ")?;
                Some(crate::runtime::Problem {
                    stage: SHORTCUT_CLASH,
                    message: message.into(),
                    fix: crate::runtime::Fix::Show(fix.into()),
                })
            }));
    }
    /// v7.7 ticket 157: Enter on a problem: a fixed command asks first and runs through the
    /// runner (one argument each, never a shell); a shown fix says what to run.
    fn fix_problem(&mut self, index: usize) -> Result<()> {
        use crate::runtime::Fix;
        let Some(problem) = self.pages.problems.get(index).cloned() else {
            return Ok(());
        };
        match &problem.fix {
            Fix::Run { args, ask } => {
                let text = format!("{}\n\n{ask}", problem.message);
                if question(self, &text, &strings(&["Cancel", "Fix"]))? == Some(1) {
                    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
                    let said = match Host::run(self, &args) {
                        Err(e) if e.to_string().contains("dismissed") => {
                            self.notice = format!(
                                "{}: polkit: the password prompt was cancelled; nothing changed",
                                problem.stage
                            );
                            return Ok(());
                        }
                        said => said.map_err(|e| format!("{}: {e}", problem.stage))?,
                    };
                    self.read_problems();
                    // Probed again, never assumed (wispr-flow ticket 01).
                    let said = match said.trim() {
                        _ if self.pages.problems.iter().any(|p| p.stage == problem.stage) => {
                            "fix run, but it is still listed"
                        }
                        "" => "fix run",
                        said => said,
                    };
                    self.notice = format!("{}: {said}", problem.stage);
                }
            }
            Fix::Show(text) => {
                choose(
                    self,
                    &format!("{}\n\n{text}", problem.message),
                    &strings(&["Back"]),
                )?;
            }
            Fix::Flow => {
                self.request_flow()
                    .map_err(|e| format!("{}: {e}", problem.stage))?;
                self.read_problems();
            }
        }
        Ok(())
    }
    /// v7.7 ticket 159: what the click at (column, row) lands on in the frame on screen: a
    /// tab in the tab bar, or a row of the tab's panes (the longest row text it shows).
    fn clicked(&self, column: u16, row: u16) -> Option<Clicked> {
        let rows = plain_rows(&self.rendered);
        let line = rows.get(usize::from(row).checked_sub(1)?)?;
        let column = usize::from(column).checked_sub(1)?;
        if row == 1 {
            let chars = line.chars().collect::<Vec<_>>();
            let text = |from: usize| chars[from..].iter().collect::<String>();
            return (0..TABS.len()).find_map(|tab| {
                let label = TABS[tab].0;
                let start = (0..chars.len()).find(|&at| text(at).starts_with(label))?;
                (start <= column && column < start + label.chars().count())
                    .then_some(Clicked::Tab(tab))
            });
        }
        let size = self.size();
        let entries = (self.tab_panes(self.tab, crate::screen::pane_width(size.0), usize::MAX))
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .collect::<Vec<_>>();
        let shown = line.trim_matches(|c: char| " │║".contains(c));
        let shown = shown
            .strip_prefix("> ")
            .unwrap_or(shown)
            .trim_end_matches('…');
        let mut best: Option<(usize, usize)> = None;
        for (index, (lines, open)) in entries.iter().enumerate() {
            if open.is_none() {
                continue;
            }
            for text in lines {
                let text = text.trim_start_matches("  ").trim();
                let hit = !shown.is_empty()
                    && (line.contains(text) || (shown.len() >= 4 && text.starts_with(shown)));
                if hit && best.is_none_or(|(_, len)| text.len() > len) {
                    best = Some((index, text.len()));
                }
            }
        }
        best.map(|(index, _)| Clicked::Entry(index))
    }
    /// v7.7 ticket 165: Find's `>` actions: the argument-free actions the dispatcher knows
    /// (volume, mutes) and every action a mapping uses, by label, family and control. Never
    /// listed: risky mappings, commands, app quits, Flow, shortcuts (the keyboard's), knob
    /// kinds and silenced controls.
    fn action_matches(&self, query: &str) -> Vec<(String, crate::actions::Action)> {
        use crate::actions::Action;
        let words = query.to_lowercase();
        let words = words.split_whitespace().collect::<Vec<_>>();
        let config = self.pages.view.clone().unwrap_or_default();
        let mapped = (self.run_mappings.iter().cloned())
            .chain(self.xbox_layout_in(&config))
            .collect::<Vec<_>>();
        let unsafe_family = |a: &Action| {
            matches!(
                a.family(),
                "shortcut"
                    | "nothing"
                    | "command"
                    | "app-toggle-quit"
                    | "app-quit"
                    | "flow"
                    | "choice"
                    | "value"
            )
        };
        let mut actions = vec![
            Action::Volume { up: true, step: 5 },
            Action::Volume { up: false, step: 5 },
            Action::OutputMute,
            Action::MicrophoneMute,
        ];
        for m in &mapped {
            if !m.risky && !unsafe_family(&m.action) && !actions.contains(&m.action) {
                actions.push(m.action.clone());
            }
        }
        actions
            .into_iter()
            .filter(|a| !mapped.iter().any(|m| m.action == *a && m.risky))
            .map(|action| {
                let control = (mapped.iter())
                    .find(|m| m.action == action)
                    .map_or("no control".into(), |m| self.name(m.control));
                let label = format!(
                    "{} · {} · on {control}",
                    action.description(),
                    action.family()
                );
                (label, action)
            })
            .filter(|(label, _)| {
                let label = label.to_lowercase();
                words.iter().all(|w| label.contains(w))
            })
            .collect()
    }
    /// v7.7 ticket 155: `/` Find: type (at most 64 characters), ↑↓ choose, Enter goes to
    /// that tab and selects the row, Esc closes. Find opens nothing and fires nothing itself.
    fn find(&mut self) -> Result<()> {
        let mut query = String::new();
        let mut at = 0;
        self.at_menu = false;
        let picked = loop {
            // v7.7 ticket 165: `>` lists actions; Enter runs one once, through the dispatcher.
            if let Some(rest) = query.strip_prefix('>') {
                let actions = self.action_matches(rest);
                at = at.min(actions.len().saturating_sub(1));
                let mut text = format!(
                    "/ {query}▌ · {} actions · Enter runs it now · risky actions need their pad (one-second hold)\n",
                    actions.len()
                );
                for (index, (label, _)) in actions.iter().enumerate().take(60) {
                    text += &format!("\n{}{label}", if index == at { "> " } else { "  " });
                }
                self.draw(&text).inspect_err(|_| self.at_menu = true)?;
                match self.key().inspect_err(|_| self.at_menu = true)? {
                    Some(Key::Escape) => break None,
                    Some(Key::Enter) => {
                        if let Some((label, action)) = actions.get(at) {
                            self.notice = if self.output.is_some()
                                && self.modes.wanted_run
                                && !self.modes.suspended
                            {
                                match self.actions.submit(action.clone(), None) {
                                    Ok(()) => format!("Ran {label}"),
                                    Err(error) => format!("find: {error}"),
                                }
                            } else {
                                "Paused: nothing fires. Resume first.".into()
                            };
                        }
                        break None;
                    }
                    Some(Key::Up) => at = at.saturating_sub(1),
                    Some(Key::Down) => at = (at + 1).min(actions.len().saturating_sub(1)),
                    Some(Key::Backspace) => {
                        query.pop();
                        at = 0;
                    }
                    Some(Key::Character(c)) if query.len() < 64 => query.push(char::from(c)),
                    Some(Key::Space) if query.len() < 64 => query.push(' '),
                    _ => {}
                }
                continue;
            }
            let matches = self.pages.find(&query, &self.page_run(0, 80));
            at = at.min(matches.len().saturating_sub(1));
            let mut tabs = matches.iter().map(|m| m.1).collect::<Vec<_>>();
            tabs.dedup();
            let mut text = format!(
                "/ {query}▌ · {} matches in {} tabs · Enter opens · Esc closes\n",
                matches.len(),
                tabs.len()
            );
            for (index, (label, _, _)) in matches.iter().enumerate().take(60) {
                text += &format!("\n{}{label}", if index == at { "> " } else { "  " });
            }
            if let Err(error) = self.draw(&text) {
                self.at_menu = true;
                return Err(error);
            }
            match self.key() {
                Err(error) => {
                    self.at_menu = true;
                    return Err(error);
                }
                Ok(Some(Key::Escape)) => break None,
                Ok(Some(Key::Enter)) => break matches.get(at).map(|m| (m.1, m.2)),
                Ok(Some(Key::Up)) => at = at.saturating_sub(1),
                Ok(Some(Key::Down)) => at = (at + 1).min(matches.len().saturating_sub(1)),
                Ok(Some(Key::Backspace)) => {
                    query.pop();
                    at = 0;
                }
                Ok(Some(Key::Character(c))) if query.len() < 64 => {
                    query.push(char::from(c));
                    at = 0;
                }
                Ok(Some(Key::Space)) if query.len() < 64 => query.push(' '),
                _ => {}
            }
        };
        self.at_menu = true;
        if let Some((tab, entry)) = picked {
            self.tab = tab;
            self.menu = entry;
            self.opened_by = Opener::Find; // v7.7 ticket 204: Enter there pauses as /pause
            self.read_view(None);
        }
        Ok(())
    }
    /// v7.7 ticket 154: theme `index`, saved (config v33 `theme`, an atomic save) and drawn at
    /// once; it only changes the terminal's colours, never the controller's lights.
    fn pick_theme(&mut self, index: usize) -> Result<()> {
        let name = *mappings::THEMES.get(index).ok_or("no such theme")?;
        let mut config = mappings::load_config(&self.path)?;
        config.look.theme = name.into();
        mappings::save_config(&self.path, &config)?;
        self.read_view(Some(config));
        Ok(())
    }
    /// v7.7 ticket 151: Table ↔ Gallery, saved as `agents-view` (an atomic save; a failure
    /// keeps the file and the view).
    fn switch_agents_view(&mut self) -> Result<()> {
        let mut config = mappings::load_config(&self.path)?;
        config.look.agent_cards = !self.pages.agent_cards;
        mappings::save_config(&self.path, &config)?;
        self.pages.agent_cards = config.look.agent_cards;
        Ok(())
    }
    /// v7.7 ticket 152: what the tabs list, from `config` (or the file). Xbox tuning's rows
    /// read the driver and the light rule, so only while 7 Xbox is open.
    fn read_view(&mut self, config: Option<mappings::Config>) {
        let Some(config) = config.or_else(|| mappings::load_config(&self.path).ok()) else {
            return;
        };
        if self.tab == 7 {
            self.read_problems();
        }
        self.read_config_view(config);
    }
    fn read_config_view(&mut self, config: mappings::Config) {
        self.pages.my_skills = crate::skills::mine(&self.path);
        self.pages.deleted_skills = crate::skills::deleted(&self.path).len();
        if let Ok(dir) = crate::actions::prompts_dir_for(&self.path) {
            self.pages.prompt_names = prompt_files(&dir).unwrap_or_default();
            self.pages.done_names = done_files(&dir).unwrap_or_default();
        } else {
            self.pages.prompt_names.clear();
            self.pages.done_names.clear();
        }
        if self.tab == 6 {
            self.pages.tuning_rows = tuning_items(self, &config);
        }
        if self.tab == 8
            && self
                .insights_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
        {
            self.read_insights();
        }
        if self.tab == 1 {
            self.pages.undo_row = match last_change(&self.path, &config) {
                Ok(Some((_, change))) => change,
                Ok(None) => "nothing to undo yet".into(),
                Err(error) => error.to_string(),
            };
        }
        if self.tab == 2 || self.tab == 9 {
            self.pages.skills_installed =
                home_dir().is_some_and(|h| crate::runtime::skills_installed(&h));
            let (path_var, home, _) = self.lookup_env();
            self.pages.agents_found = mappings::AgentKind::ALL
                .iter()
                .map(|agent| agent_install_status(&path_var, home.as_deref(), agent.binary()))
                .collect();
            let choice = mappings::load_config(&self.path)
                .map(|c| c.look.agent_installer)
                .unwrap_or_default();
            self.pages.install_plans = mappings::AgentKind::ALL
                .into_iter()
                .map(|agent| {
                    mappings::pick_installer(choice, agent, |m| {
                        installer_missing(&path_var, home.as_deref(), m)
                    })
                })
                .collect();
            self.pages.installer_tools = ["curl", "bun", "npm", "pnpm", "mise"]
                .into_iter()
                .filter(|tool| mappings::executable_on_path(&path_var, tool))
                .collect();
            self.pages.reporting = self.reporting_rows();
        }
        if self.tab == 2 {
            let previous = self.pages.orca_check.take();
            self.pages.orca_check = Some(orca_folder_check(self, previous, &config));
        } else {
            self.pages.orca_check = None;
        }
        if self.tab == 7 {
            // v7.7 ticket 179: asked each time, never a saved copy (ticket 21).
            self.pages.login_on = self.login(crate::runtime::Login::Enabled).ok();
        }
        self.pages.agent_cards = config.look.agent_cards;
        crate::screen::set_theme(&config.look.theme); // v7.7 ticket 154
        if self.pages.prompt_sequence_use_counts.get().is_some()
            && self.pages.view.as_ref() != Some(&config)
        {
            self.pages.prompt_sequence_use_counts = OnceCell::new();
        }
        self.pages.view = Some(config);
    }
    /// v7.8 ticket 66: F on 6 Apps & profiles: star or unstar the profile row `command` opens
    /// (other rows: nothing), saved atomically as `profile:<name>`; the cursor follows it.
    fn star_profile(&mut self, command: usize) {
        let (Some(config), Some(profile)) = (&self.pages.view, self.pages.profile_at(command))
        else {
            return;
        };
        let key = mappings::profile_favourite_key(&profile.name);
        let starred = config.favourites.contains(&key);
        if let Err(error) = set_star(&self.path, &key, !starred) {
            self.notice = format!("{error}; nothing saved");
        }
        self.read_view(None);
        if let Some(row) = (self.tab_panes(5, 80, usize::MAX).into_iter())
            .flat_map(|(_, entries)| entries.into_iter().map(|(_, open)| open))
            .position(|open| open == Some(Open::Command(command)))
        {
            self.menu = row;
        }
    }
    /// v7.8 ticket 50: for each agent tool (v7.8 ticket 74: `status::TOOLS`), whether the
    /// CLI was found, whether its settings hold every VibeConsole hook, and the last report a
    /// hook sent from it.
    /// The settings file `tool` reads its hooks from; in tests, under `lookup_home`.
    fn hooks_file(&self, tool: crate::status::Tool) -> Result<PathBuf> {
        #[cfg(test)]
        if let Some(home) = &self.lookup_home {
            return Ok(home.join(tool.folder).join(tool.file));
        }
        tool.hooks_file()
    }
    /// v7.9 ticket 319: turns typed in Codex's terminal reach Live only through Codex's
    /// status hooks (ticket 146): what an app-server agent's note says while they aren't
    /// installed, "unavailable" when the check can't tell, nothing when they are.
    /// Ticket 322: installed hooks run only once trusted in Codex, so only a report from
    /// Codex newer than the hooks file proves they do. Codex trusts each user hook by a hash
    /// of its entry, in every folder (codex-rs/hooks/src/engine/discovery.rs, 15 Dec 2026), so
    /// one report covers every app-server agent.
    fn codex_hooks_note(&self) -> Option<String> {
        let tool = *crate::status::TOOLS.iter().find(|t| t.program == "codex")?;
        let file = self.hooks_file(tool);
        match file.as_ref().map(|path| tool.hooks_summary(path)) {
            // Old entries still report.
            Ok(hooks) if hooks == "hooks installed" || hooks.starts_with("hooks out of date") => {
                // Its change time: a copy that keeps an old mtime (`cp -a`, a restored backup)
                // is still newer than the last report.
                let written = (file.ok())
                    .and_then(|path| std::fs::metadata(path).ok())
                    .map(|m| vibeconsole_core::system::files::changed(&m));
                let reported = (self.reports_dir().ok())
                    .and_then(|dir| crate::status::last_report(&dir, tool.program));
                match (written, reported) {
                    (Some(written), Some((at, _))) if at > written => None,
                    _ => Some(
                        ": unavailable until Codex reports (trust VibeConsole's hooks in Codex)"
                            .into(),
                    ),
                }
            }
            Ok(hooks) if hooks == "hooks unreadable" => {
                Some(": unavailable (Codex status hooks unreadable)".into())
            }
            Ok(hooks) => Some(format!(
                " aren't seen: Codex status {hooks}; Agents → Status hooks installs them"
            )),
            Err(error) => Some(format!(": unavailable ({error})")),
        }
    }
    /// Where hooks' last reports are kept; in tests, under `lookup_home`.
    fn reports_dir(&self) -> Result<PathBuf> {
        #[cfg(test)]
        if let Some(home) = &self.lookup_home {
            return Ok(home.join("run"));
        }
        crate::status::state_dir()
    }
    fn reporting_rows(&self) -> [String; crate::status::TOOLS.len()] {
        let hooks = |tool| self.hooks_file(tool);
        reporting_rows(self.reports_dir().ok(), &self.pages.agents_found, hooks)
    }
    /// A page's panes as this terminal draws them: entry `selected` (counted over every pane)
    /// gets `> `, or a double border when it is an agent card.
    fn tab_panes(&self, tab: usize, width: usize, selected: usize) -> Vec<(String, Vec<Entry>)> {
        let mut number = 0;
        (self
            .pages
            .rows(tab, width, &self.page_run(tab, width))
            .into_iter())
        .map(|(title, rows)| {
            let entries = rows.into_iter().map(|row| {
                let (mut lines, chosen) = (row.lines, number == selected);
                number += 1;
                if let Some(name) = &row.card {
                    lines = crate::screen::card(name, &lines, width, chosen && row.open.is_some());
                } else if row.open.is_some() && lines.len() == 1 {
                    lines[0].insert_str(0, if chosen { "> " } else { "  " });
                }
                (lines, row.open)
            });
            (title, entries.collect())
        })
        .collect()
    }
    /// The run as page `tab` shows it.
    fn page_run(&self, tab: usize, width: usize) -> Run<'_> {
        Run {
            running: self.modes.wanted_run,
            start_flow: self.dictation.start_enabled(),
            skills: (crate::runtime::SKILLS.iter())
                .filter(|(path, _)| path.ends_with("/SKILL.md"))
                .count(),
            agents: &self.agents,
            lights: &self.lights,
            now: Instant::now(),
            live: match tab {
                0 => self.live(width),
                _ => Live::default(),
            },
        }
    }
    fn live(&self, width: usize) -> Live {
        let toggles = (self.run_mappings.iter())
            .filter(|m| m.behavior == mappings::Behavior::Toggle)
            .map(|m| {
                let on = (self.output.as_ref()).is_some_and(|o| o.keyboard.active(m.control));
                (self.name(m.control), m.action_label(), on)
            });
        Live {
            pads: self.status_lines(),
            toggles: toggles.collect(),
            map: (self.pages.view.as_ref())
                .map(|config| self.map_rows(config, width))
                .unwrap_or_default(),
            // v7.9 ticket 60: the layer in use, from the session's own held layer button.
            layer: match self.layer_key {
                Some(key) => format!("Layer {} ({} held)", self.layer, layer_label(key.id)),
                None => "Layer 1".into(),
            },
            focus_unknown: (self.original.is_some() || self.scripted()) && self.own_focus.is_none(),
        }
    }
    /// The controller map's rows, as pressed, running and switched on now.
    fn map_rows(&self, config: &mappings::Config, width: usize) -> Vec<String> {
        let now = Instant::now();
        let mark = |m: &Mapping| {
            if self.pressed.is_some_and(|(control, at)| {
                control == m.control && now.duration_since(at) < Duration::from_secs(1)
            }) {
                '◆'
            } else if matches!(self.sample(m), Some(Ok(Some(true)))) {
                '▶'
            } else if m.behavior == mappings::Behavior::Toggle
                && (self.output.as_ref()).is_some_and(|o| o.keyboard.active(m.control))
            {
                '●'
            } else {
                ' '
            }
        };
        ControllerMap {
            akai: &self.run_mappings,
            pads: (self.program().as_ref())
                .filter(|(slot, _)| *slot == self.context)
                .map(|(_, payload)| mappings::pad_controls(payload)),
            xbox: &self.xbox_layer_in(config, self.pages.map_layer),
            bank_b: self.pages.map_bank_b,
            shown_layer: self.pages.map_layer,
            held_layer: self.layer_key,
            last_xbox: self.last_xbox,
            mark: &mark,
        }
        .rows(config, width)
    }
    fn refresh_agent_states(&mut self) {
        let Ok(config) = mappings::load_config(&self.path) else {
            self.approved_buttons.clear();
            self.picked_keys.clear();
            return;
        };
        self.approved_buttons.clone_from(&config.button_devices);
        self.picked_keys = mappings::picked_keys(&config);
        let before = self.lights.sources(&self.agents.states);
        self.speaker.set_switches(config.look.spoken.clone());
        self.lights.agents = config.status_lights.then(|| config.agents.clone());
        self.lights.devices = config.status_lights.then(|| config.device_lights.clone());
        // v7.8 ticket 28: an unknown agent loads as every agent, said once.
        let unknown = (crate::status::FOLLOWERS
            .iter()
            .zip(&config.device_lights.follows))
        .filter_map(|((_, device), name)| {
            let name = name.as_deref()?;
            (!config.agents.iter().any(|a| a.name == name))
                .then(|| format!("{device} follows {name}"))
        })
        .collect::<Vec<_>>();
        if unknown != self.lights.unknown_follows && !unknown.is_empty() {
            self.notice = format!(
                "Lights: {}, not in the Agents list: showing every agent",
                unknown.join(", ")
            );
        }
        self.lights.unknown_follows = unknown;
        self.hard_level = config.hard_level(); // v7.9 ticket 32
        self.agents.stale_after = Duration::from_secs(60 * u64::from(config.stale_after_minutes));
        // Settings -> Xbox tuning applies within a status refresh; a stick mode change is a
        // transition (v7 ticket 75).
        // v7.8 ticket 23: so is a new layer 2 button (layer 1 again, held keys released).
        let layer =
            (self.gamepad.as_ref()).is_some_and(|pad| pad.tuning.layers != config.tuning.layers);
        let trigger_points = self.gamepad.as_ref().is_some_and(|pad| {
            pad.tuning.trigger != config.tuning.trigger
                || pad.tuning.hard_point != config.tuning.hard_point
        });
        let combo_time = self
            .gamepad
            .as_ref()
            .is_some_and(|pad| pad.tuning.combo_ms != config.tuning.combo_ms);
        let modes = (self.gamepad.as_mut()).is_some_and(|pad| {
            pad.set_gestures(&config.mappings); // v7 ticket 76
            pad.set_tuning(config.tuning_in(self.xbox_program)) // v7.9 ticket 10
        });
        if modes || layer || trigger_points || combo_time {
            let notice = match layer {
                true => format!(
                    "Layer buttons are now {}: held keys released",
                    layer_names(&config.tuning.layers)
                ),
                false if trigger_points => "Trigger tuning changed: held keys released".into(),
                false if combo_time => "Combo time changed: held keys released".into(),
                false => "Stick mode changed: held keys released".into(),
            };
            if let Err(error) = self.gamepad_transition(notice) {
                self.notice = format!("Xbox tuning change: {error}");
            }
        }
        // v7 ticket 108: the controller headset follows its option and the plugged-in card.
        if config.tuning.headset || self.headset_audio.as_ref().is_some_and(|h| h.holding()) {
            let cards = crate::gamepad::sound_cards();
            let audio = self.headset_audio.get_or_insert_with(|| {
                crate::gamepad::HeadsetAudio::new(crate::gamepad::run_program())
            });
            if let Err(error) =
                audio.follow(config.tuning.headset, crate::gamepad::headset_card(&cards))
            {
                self.notice = error.to_string();
            }
        }
        self.lights.patterns = config.light_patterns;
        #[cfg(not(test))]
        let live = orca_snapshot;
        #[cfg(test)]
        let live = || None;
        let hosted = self.agents.hear(&config, live, &mut self.lights);
        self.pages.agent_cards = config.look.agent_cards;
        self.xbox_seen |= self
            .gamepad
            .as_ref()
            .is_some_and(|p| !p.connected().is_empty());
        self.refresh_hints(&config);
        if !(self.at_menu && self.tab == 7)
            && (self.tab == 7
                || self
                    .problems_at
                    .is_none_or(|at| at.elapsed() >= Duration::from_secs(30)))
        {
            self.read_problems();
        }
        self.read_config_view(config.clone());
        self.agents.read(&config, &self.lights);
        let app_server = (config.agents.iter()).filter(|a| a.host.backend().threads);
        if let Some(note) = app_server
            .clone()
            .next()
            .and_then(|_| self.codex_hooks_note())
        {
            for agent in app_server {
                let line = format!("{}: turns typed in Codex's terminal{note}", agent.name);
                self.agents.turn_notes.push(line);
            }
        }
        self.follow_tmux_agents();
        self.agents
            .settle(&hosted, &self.lights, |name| self.refresh.tmux_there(name)); // v9 ticket 13: after the tmux checks
        // v7.7 tickets 161, 164: needs you → anything else is an answer, with its wait.
        for wait in self.agents.track(Instant::now(), &self.lights) {
            let secs = wait.as_secs().to_string();
            self.usage_pending.add("answered", &secs, 1);
        }
        if self.usage_at.elapsed() >= Duration::from_secs(30) {
            self.flush_usage(); // v7.7 ticket 164
        }
        self.agents.read_contexts();
        self.rumble_since(&before);
    }
    /// v7.9 ticket 44: a named agent that moved into needs-decision, needs-input or finished.
    /// The first reading after start only records (no stale "finished").
    fn speak_agents(&mut self, before: &[(String, AgentState)]) {
        if self.lights.testing() {
            return;
        }
        if !self.speaker.hear_agents() {
            return;
        }
        let changed = (self.agents.states.iter())
            .filter(|(name, _, state)| !before.iter().any(|(n, s)| n == name && s == state))
            .filter_map(|(name, _, state)| crate::status::agent_phrase(name, *state))
            .collect::<Vec<_>>();
        for (switch, phrase) in changed {
            self.speaker.say(switch, phrase);
        }
    }
    /// v7.9 ticket 44: Paused or Running, a program or layer change, a new error's stage. The
    /// first reading only records.
    fn speak_changes(&mut self) {
        self.speaker.run(self.modes.wanted_run);
        let programs = (self.context, self.xbox_program);
        match self.speaker.programs(programs) {
            Some((_, xbox)) if xbox != programs.1 => {
                let name = mappings::load_config(&self.path)
                    .map(|c| mappings::xbox_program_name(&c, programs.1))
                    .unwrap_or_else(|_| format!("Program {}", programs.1));
                let phrase = if name.starts_with("Program ") {
                    name
                } else {
                    format!("Program {name}")
                };
                self.speaker.say(Spoken::Program, phrase);
            }
            Some((akai, _)) if akai != programs.0 && self.modes.context_verified => {
                self.speaker
                    .say(Spoken::Program, mappings::program_label(programs.0));
            }
            _ => {}
        }
        self.speaker.layer(self.layer);
        // Two fields of `self` at once: `speaker` mutably, `error` shared. Rust allows it
        // because they are different fields.
        self.speaker.error(&self.error);
    }
    /// v7.9 ticket 44: when the phrase in flight is done (and the gap passed), say the next.
    fn speak_next(&mut self) {
        let now = Instant::now();
        let Some(phrase) = self.speaker.next(now) else {
            return;
        };
        match self.start_speaking(&phrase) {
            Ok(child) => self.speaker.started(child, now),
            Err(error) => {
                self.speaker.started(None, now);
                self.notice = format!("Spoken feedback unavailable: {error}");
            }
        }
    }
    /// `spd-say --wait -- <phrase>`, one argument, no shell; tests record it.
    fn start_speaking(&mut self, phrase: &str) -> Result<Option<std::process::Child>> {
        #[cfg(test)]
        {
            let Some(play) = &mut self.script else {
                return Err("spd-say: not started in tests".into());
            };
            play.ran.push(format!("spd-say --wait -- {phrase}"));
            Ok(None)
        }
        #[cfg(not(test))]
        vibeconsole_core::program(SPEAK)
            .args(["--wait", "--", phrase])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(Some)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => SPD_SAY_MISSING.into(),
                _ => format!("spd-say: {e}").into(),
            })
    }
    /// Why there is no pane to go to for an Orca agent.
    fn no_orca_pane(&self, agent: &str) -> String {
        match self.agents.orca_places.get(agent) {
            Some(OrcaPlace::Ended) => format!(
                "Orca: the session chosen for {agent} has ended; choose another in 3 Agents"
            ),
            _ => format!("Orca: no unique live pane for {agent}"),
        }
    }
    /// v7 tickets 11 and 86: rumble as a source newly enters a state whose Xbox pattern
    /// rumbles, under the Status lights and Xbox switches.
    fn rumble_since(&mut self, before: &[(String, AgentState)]) {
        self.speak_agents(before);
        let rumble = self.lights.devices.as_ref().filter(|p| p.on[1]).map_or(
            crate::status::Rumble::Off,
            |p| {
                crate::status::rumble_for(
                    &self.lights.states_for(1, before),
                    &self
                        .lights
                        .states_for(1, &self.lights.sources(&self.agents.states)),
                    p,
                )
            },
        );
        if let Some(pad) = &mut self.gamepad
            && let Err(error) = pad.rumble(rumble)
        {
            self.notice = stage(Stage::ControllerIo)(error).to_string();
        }
    }
    /// v7.7 ticket 211: each light that won't show Test the lights, and why. Never guessed:
    /// a device is named only from what VibeConsole knows of it.
    fn light_test_notes(&self) -> Vec<String> {
        let Some(d) = &self.lights.devices else {
            return vec!["Status lights are off, so no light shows the test.".into()];
        };
        let mut notes = Vec::new();
        if !(self.output.is_some() && !self.modes.suspended) {
            notes.push("Paused: the lights show states only while running.".into());
        }
        let piano = (self.run_mappings.iter()).any(|m| m.input == mappings::Input::Piano);
        let no_octave = self.lights.agents.as_ref().is_none_or(Vec::is_empty);
        notes.extend(
            match () {
                _ if !d.on[0] => Some("MPK lights: off."),
                _ if self.controller.is_none() => Some("MPK: not connected."),
                _ if !(self.modes.context_verified && self.feedback_allowed) => {
                    Some("MPK: no verified program, so nothing shows on it.")
                }
                _ if piano => Some("MPK: a piano program keeps its own lights."),
                _ if no_octave => Some("MPK: no agents, so no octave to light."),
                _ => None,
            }
            .map(String::from),
        );
        if !d.on[1] {
            notes.push("Xbox lights and rumble: off.".into());
        } else if !self.xbox_connected() {
            notes.push("Xbox: not connected.".into());
        }
        if !d.keyboard_on {
            notes.push("Keyboard light: off.".into());
        } else if self.lights.lock_failed {
            notes.push("Keyboard light: unavailable.".into());
        }
        for (j, (_, label, _)) in crate::status::RGB_DEVICES.iter().enumerate() {
            let label = label.split(" (").next().unwrap_or(label);
            let missing = match j {
                0 => self.lights.rgb_failed,
                1 => {
                    self.lights.accessories_failed[0] || self.lights.speakers_unavailable.is_some()
                }
                2 => self.lights.accessories_failed[1],
                _ => self.lights.mouse.as_ref().is_some_and(|m| m.unavailable()),
            };
            if !d.rgb_devices[j].on {
                notes.push(format!("{label}: off."));
            } else if missing {
                notes.push(format!("{label}: not found."));
            }
        }
        notes
    }
    /// Attending to an agent (its tmux window, or a mapping sent to it) clears its finished state.
    fn clear_finished(&mut self, agents: &[String]) {
        // The file too: a tmux agent that just finished shows as thinking (`refresh.rs`).
        let finished = |name: &str| crate::status::read(name) == AgentState::Finished;
        self.to_idle(|(name, _, state)| {
            agents.contains(name) && (*state == AgentState::Finished || finished(name))
        });
    }
    /// The agents `which` names go to idle, in their state files too.
    fn to_idle(&mut self, which: impl Fn(&(String, String, AgentState)) -> bool) {
        for agent in self.agents.states.iter_mut().filter(|a| which(a)) {
            match crate::status::write(&agent.0, AgentState::Idle) {
                Ok(()) => agent.2 = AgentState::Idle,
                Err(error) => self.error = format!("Agent status not cleared: {error}"),
            }
        }
    }
    /// Ticket 14: what the status lights should show now. None gives the controller back to the
    /// program's own feedback: Status lights Off, every agent idle, output not running on a
    /// verified program, or a piano program (octave/arpeggiator change the notes).
    /// v7.7 ticket 186: the login service lights them too, as the v7 spec decided ("agent
    /// lights work outside tmux after boot"); ticket 14's terminal-only rule kept the Akai dark
    /// whenever VibeConsole ran in the background. Every other gate stays.
    fn wanted_lights(&self) -> Option<crate::feedback::Settings> {
        let agents = self.lights.agents.as_ref()?;
        if !self.lights.devices.as_ref().is_some_and(|p| p.on[0]) // the MPK's own switch
            || !self.modes.wanted_run
            || self.modes.suspended
            || !self.modes.context_verified
            || !self.feedback_allowed
            || self
                .run_mappings
                .iter()
                .any(|m| m.input == mappings::Input::Piano)
        {
            return None;
        }
        if let Some(state) = self.lights.test() {
            // v7.7 ticket 211: every agent's octave shows the tested state.
            let states = agents.iter().map(|a| (state, a.octave)).collect::<Vec<_>>();
            return self.lights.octaves(&states);
        }
        // v7.8 ticket 28: following one agent, only its octave light (no folder sessions).
        let follows = self.lights.follows(0);
        let states = self
            .agents
            .states
            .iter()
            .zip(agents)
            .filter(|((name, _, _), agent)| *name == agent.name)
            .filter(|((name, _, _), _)| follows.is_none_or(|f| name == f))
            .map(|((_, _, state), agent)| (*state, agent.octave))
            .chain(
                (self.lights.sessions.iter())
                    .filter(|_| follows.is_none())
                    .map(|(_, state, octave)| (*state, *octave)),
            )
            .collect::<Vec<_>>();
        self.lights.octaves(&states)
    }
    fn status_lights(&mut self) -> Result<()> {
        let wanted = self.wanted_lights();
        match &mut self.controller {
            // No writes before the controller's snapshot is validated.
            Some(controller) => match (wanted, controller.verified()) {
                (Some(lights), Some(verified)) => controller.light(&verified, lights),
                (None, _) => controller.unlight(),
                (Some(_), None) => Ok(()),
            },
            None => Ok(()),
        }
    }
    fn dialed(&mut self, dialed: crate::motion::Dialed) {
        if self.modes.practicing() {
            return self.practised(dialed.to_string());
        }
        match dialed {
            crate::motion::Dialed::Send(action, zone, count, control) => {
                let choice = format!("Choice {}/{count}: {}", zone + 1, action.description());
                let submitted = self.actions.submit(action, None);
                if self.refused_by_flow(&submitted) {
                    return;
                }
                self.motion.choice_sent(control, zone);
                self.notice = choice;
                if let Err(error) = submitted {
                    self.error = format!("Choice not sent: {error}");
                }
            }
            // v7.9 ticket 107: typed only while the agent waits at its prompt (a finished
            // turn, or idle); never into a question or permission, never while it works, never
            // queued for later.
            crate::motion::Dialed::Slash {
                control,
                agent,
                line,
                zone,
                count,
            } => {
                let what = if line.starts_with("/effort") {
                    "Effort"
                } else {
                    "Model"
                };
                let state = (self.agents.states.iter())
                    .find(|(name, _, _)| *name == agent)
                    .map(|(_, _, state)| *state);
                let why = match state {
                    Some(AgentState::Finished | AgentState::Idle) => None,
                    Some(AgentState::Thinking) => Some("is working"),
                    Some(AgentState::NeedsInput | AgentState::NeedsDecision) => {
                        Some("is asking you something")
                    }
                    Some(AgentState::NotRunning | AgentState::SessionEnded) => {
                        Some("isn't running")
                    }
                    _ => Some("has no known state"),
                };
                if let Some(why) = why {
                    self.notice = format!("{what} not sent: {agent} {why}");
                    return;
                }
                // v7.9 ticket 184: idle is also an agent that isn't running; the send would
                // start it.
                if state == Some(AgentState::Idle)
                    && let Some(why) = self.not_running(&agent)
                {
                    self.notice = format!("{what} not sent: {why}");
                    return;
                }
                let action = crate::actions::Action::PromptOwn {
                    file: what.to_lowercase(),
                    target: crate::actions::Target::Agent(agent.clone()),
                    enter: true,
                    text: line.clone(),
                };
                // v7.9 ticket 183: its own job, so its result says what it typed (take_results).
                let submitted = self.actions.submit_own(action);
                if self.refused_by_flow(&submitted) {
                    return;
                }
                self.notice = format!("{what} {}/{count}: {line} → {agent}", zone + 1);
                match submitted {
                    Ok(id) => {
                        self.motion.sent(control, &agent, &line, zone);
                        if let Some(id) = id {
                            self.knob_lines.insert(control, (id, agent, line, zone));
                        }
                    }
                    Err(error) => self.error = format!("{what} not sent: {error}"),
                }
            }
            crate::motion::Dialed::Write(path, text) => {
                // v7.9 ticket 80: an older config's knob may point outside the home folder.
                let allowed = match self.lookup_env().1 {
                    Some(home) => crate::actions::value_path_allowed(&path, &home),
                    None => Err("Value knob: refused: no home folder is known".into()),
                };
                if let Err(error) = allowed {
                    self.error = format!("Value not written to {path}: {error}");
                } else if let Err(error) = crate::actions::write_atomic(Path::new(&path), &text) {
                    self.error = format!("Value not written to {path}: {error}");
                } else {
                    self.notice = format!("Value {} → {path}", text.trim_end());
                }
            }
        }
    }
    /// v7.9 ticket 184: why idle `agent` can't take a knob's line without being started: its
    /// tmux window is gone, or (Orca, app-server) whether it runs can't be told. herdr refuses
    /// an agent that isn't running by itself. None: send.
    fn not_running(&mut self, agent: &str) -> Option<String> {
        let found = (mappings::load_config(&self.path).ok())
            .and_then(|c| c.agents.into_iter().find(|a| a.name == agent));
        match found.map(|a| (a.host, a.window)) {
            Some((mappings::Host::Tmux, window)) => {
                // v7.9 ticket 201: its panes asked by the window's id (`2` isn't index 2).
                let mut tmux = |args: &[&str]| {
                    Host::run(self, &[&["tmux"][..], args].concat()).map(|out| (true, out))
                };
                let id = crate::actions::vibe_window(&window, &mut tmux)
                    .ok()
                    .flatten();
                let alive = id.is_some_and(|id| {
                    let panes = ["tmux", "list-panes", "-t", &id, "-F", "#{pane_dead}"];
                    Host::run(self, &panes).is_ok_and(|out| crate::actions::pane_alive(true, &out))
                });
                (!alive).then(|| format!("{agent} isn't running"))
            }
            Some((mappings::Host::Herdr, _)) => None,
            _ => Some(format!("whether {agent} runs can't be told")),
        }
    }
    fn tap(&mut self, keys: &[vibeconsole_core::key::Key]) -> Result<()> {
        self.output
            .as_mut()
            .ok_or("virtual keyboard unavailable")?
            .tap(keys)
    }
    /// v7.7 ticket 214: the line for a service resume after Flow work ended without the
    /// keyboard: why, what paused it, and whether Flow's helper has the keyboard open now
    /// (asked, never assumed). A "can't hear" is kept for `doctor` until Flow hears it.
    fn flow_rescued(&mut self, why: &str) -> String {
        let cause = std::mem::take(&mut self.error);
        let node = self.output.as_ref().map(|o| o.node.clone());
        let flow = self.dictation.check_after_rescue(node.as_deref(), why);
        let cancelled = why == dictation::WORK_CANCELLED;
        let recheck = cancelled.then(|| self.clock.now() + FLOW_START_GRACE);
        self.dictation.recheck_at(recheck);
        format!(
            "{why}{}; held keys released, queued presses dropped; output resumed. {flow}.",
            if cause.is_empty() {
                String::new()
            } else {
                format!(" ({cause})")
            }
        )
    }
    /// The login service: no terminal, so no one to select Run.
    fn service(&self) -> bool {
        #[cfg(test)]
        if self.terminal_run {
            return false;
        }
        self.original.is_none()
    }
    /// v7.9 ticket 320: knob lines not yet answered may never run: unsent, so the knob's
    /// next touch at that level sends them again.
    fn unsend_knob_lines(&mut self) {
        for (&control, (_, agent, line, zone)) in &self.knob_lines {
            self.motion.unsent(control, agent, line, *zone);
        }
    }
    fn cancel_actions(&mut self) {
        self.actions.cancel();
        self.actions_cancelled();
    }
    fn actions_cancelled(&mut self) {
        // v7.9 ticket 327: a cancelled knob line counts as sent until its job says it didn't
        // run (take_results): one pasted before the cancel is entered, never sent again.
        for (control, (id, agent, line, zone)) in self.knob_lines.drain() {
            (self.overtaken_knob_lines).insert(id, (control, agent, line, zone));
        }
        // v7.9 ticket 143: their results are dropped; nothing opens later.
        self.codex_go_to.clear();
        // v7.7 ticket 214: the service has no Run: it resumes once the work has stopped.
        match self.dictation.cancel(self.service()) {
            // v7.7 ticket 224: said while it waits, not "Flow operation pending".
            Cancelled::Resumes => {
                self.error = "Flow work cancelled; output resumes once it has stopped".into()
            }
            Cancelled::Paused => {
                self.error = "Flow work cancelled; output remains paused. If Flow was already quit, it opens again once it has closed; not back in 10 seconds, open it yourself. Test your Flow push-to-talk key, then Run.".into()
            }
            Cancelled::Nothing => {}
        }
        // Cancelled work never answers: let the derived state show instead of a stale "sent".
        self.phases.retain(|_, phase| *phase != Phase::Sent);
    }
    /// v7.9 ticket 25: the VibeConsole combo (View + Menu) tapped: pause, or resume, also
    /// while paused (on the main screen; elsewhere once you're back there). A second tap
    /// before that cancels the resume. Detect and Learn capture every press: nothing here.
    fn combo_toggle(&mut self) -> Result<()> {
        if self.modes.detecting() || self.speed.is_some() {
            return Ok(());
        }
        if self.modes.wanted_run {
            self.pause(PauseCause::Combo)?;
            self.notice = "Paused (View + Menu): press both again to resume".into();
        } else if std::mem::take(&mut self.combo_resume) {
            self.notice = "Resume cancelled (View + Menu): still paused".into();
        } else {
            self.combo_resume = true;
            self.notice = if self.at_menu {
                "Resuming (View + Menu)…"
            } else {
                "Resuming when you're back on the main screen (View + Menu)"
            }
            .into();
        }
        Ok(())
    }
    /// v7.9 ticket 25: View + Menu held two seconds: release every key and mouse button,
    /// stop rumble, restore owned lights (all `suspend`'s), pause; a pending resume is dropped.
    fn combo_panic(&mut self) -> Result<()> {
        if self.modes.detecting() || self.speed.is_some() {
            return Ok(());
        }
        self.combo_resume = false;
        self.pause(PauseCause::PanicHold)?;
        self.notice = "Panic: every key released, rumble stopped, lights restored; paused. View + Menu resumes.".into();
        Ok(())
    }
    /// Resume from `tick` without Run's questions (Flow's resume, v7.9 ticket 25's combo).
    /// Piano mappings need Run's confirmation: refused. A failed service resume pauses with
    /// `cause`.
    fn resume_from_tick(
        &mut self,
        why: ModeCause,
        cause: PauseCause,
    ) -> Result<std::result::Result<(), Resume>> {
        // v9 ticket 39: never behind the lock; the unlock resumes.
        if self.held_by_lock()? {
            return Ok(Err(Resume::Refused(
                "the screen is locked; it resumes when you unlock",
            )));
        }
        // Piano mappings need an explicit Run confirmation; never prompt from tick.
        if self
            .run_mappings
            .iter()
            .any(|m| m.input == mappings::Input::Piano)
        {
            return Ok(Err(Resume::Refused(
                "Piano mappings: select Run to confirm",
            )));
        }
        // v7.9 ticket 89: no verified program: resume as startup does (v7 ticket 40). The
        // Xbox runs alone (`gamepad_only`, later in this tick); pads wait for their program.
        self.drain_midi(); // nothing queued before the resume fires
        if !self.modes.context_verified {
            self.wants_run(why);
            return Ok(Ok(()));
        }
        self.because(why);
        if !self.service() {
            return Ok(self
                .run_mode(&self.run_mappings.clone(), false)
                .map_err(|e| Resume::Failed(e.to_string())));
        }
        // Service: resume as program detection does; run_mode's interactive-only guards
        // would keep every program but Program 1 paused.
        self.wants_run(why);
        self.modes.suspended = false;
        self.connecting = true;
        if let Err(error) = self.prepare_connection() {
            self.pause(cause)?;
            self.connecting = false;
            return Ok(Err(Resume::Failed(error.to_string())));
        }
        Ok(Ok(()))
    }
    /// v7.7 ticket 204: Live's ❚❚ Pause, named by the key, the click, or Find's /pause.
    fn pause_by(&mut self, opened_by: Opener) -> Result<()> {
        self.pause(PauseCause::LivePause(opened_by))
    }
    fn reset_confirmed(&mut self, current: &mut Vec<Mapping>) -> Result<PathBuf> {
        self.pause(PauseCause::ResetSettings)?;
        if let Some(mut controller) = self.controller.take() {
            self.resolver = None;
            controller.finish()?;
            self.input = None;
            self.reconnected = true;
        }
        let backup = reset_file(&self.path)?;
        self.output = None;
        self.run_mappings.clear();
        current.clear();
        self.idle = crate::feedback::Settings::default();
        self.dictation.set_start_enabled(true);
        self.retry = None;
        self.connecting = false;
        self.error.clear();
        self.notice = format!("Settings reset. Backup: {}", backup.display());
        Ok(backup)
    }

    // A deferral is a notice. A command failure would pause output and release the dictation key.
    fn flow_can_quit(&mut self, running: bool) -> bool {
        if self.listening.is_some() || self.voice.is_some() {
            self.notice = format!("{}: finish dictating first", crate::flow::DEFERRED);
            return false;
        }
        if running && let Err(error) = (self.dictation.check_quit)() {
            self.notice = error.to_string();
            return false;
        }
        true
    }

    /// wispr-flow ticket 11: whether Wispr Flow is the selected Dictation app, read from the
    /// saved config now. If not, the notice says so and Flow isn't asked about or touched.
    fn flow_selected(&mut self) -> Result<bool> {
        let app = (mappings::load_config(&self.path).map_err(stage(Stage::FileIo))?).dictation;
        if !app.repairable() {
            self.notice = format!(
                "Wispr Flow left alone: {} is the Dictation app; VibeConsole starts and repairs only a selected Wispr Flow.",
                app.name()
            );
        }
        Ok(app.repairable())
    }

    /// v9 ticket 116: an error while a cancelled repair still reopens Flow: a second one could
    /// open it twice. Asked before anything is paused or released.
    fn no_flow_reopening(&self) -> Result<()> {
        match self.actions.flow_reopening() {
            true => Err(crate::actions::FLOW_REOPENING.into()),
            false => Ok(()),
        }
    }
    /// v9 ticket 116: whether `submitted` was refused because Flow is still being reopened;
    /// said once a repair, however many presses.
    fn refused_by_flow<T>(&mut self, submitted: &Result<T>) -> bool {
        let refused =
            (submitted.as_ref()).is_err_and(|e| e.to_string() == crate::actions::FLOW_REOPENING);
        if refused && !std::mem::replace(&mut self.reopening_said, true) {
            self.notice = crate::actions::FLOW_REOPENING.into();
        }
        refused
    }

    fn request_flow(&mut self) -> Result<()> {
        // v9 ticket 116: a notice, as an error here pauses. One still pending is left to
        // finish: starting another pauses first, which would cancel it.
        if self.dictation.pending() || self.actions.flow_reopening() {
            self.notice = match self.dictation.pending() {
                true => "A Flow repair is already running; Esc or pause cancels it",
                false => crate::actions::FLOW_REOPENING,
            }
            .into();
            return Ok(());
        }
        if self.service() {
            return self.start_flow();
        }
        if !self.flow_selected()? {
            return Ok(());
        }
        let confirmed = match self.dictation.running() {
            Ok(running) => running,
            Err(error) => {
                self.notice = error.to_string();
                return Ok(());
            }
        };
        if !self.flow_can_quit(confirmed) {
            return Ok(());
        }
        let title = if confirmed {
            "Flow is running. Dictation activity is unknown. Finish dictating before restarting Flow. During repair, held keys are released and output pauses."
        } else {
            "Start Wispr Flow? During startup, held keys are released and output pauses."
        };
        if question(
            self,
            title,
            &strings(&["Cancel", "Start or repair Wispr Flow"]),
        )? != Some(1)
        {
            return Ok(());
        }
        // Both asked again: either may have changed while the question was open.
        if !self.flow_selected()? || !self.flow_can_quit(confirmed) {
            return Ok(());
        }
        self.start_flow_with(confirmed)
    }
    fn start_flow(&mut self) -> Result<()> {
        self.no_flow_reopening()?;
        if !self.flow_selected()? {
            return Ok(());
        }
        if self.dictation.running()? || self.listening.is_some() || self.voice.is_some() {
            self.notice = format!(
                "{}: finish dictating and confirm repair in System",
                crate::flow::DEFERRED
            );
            return Ok(());
        }
        self.start_flow_with(false)
    }
    fn start_flow_with(&mut self, confirmed: bool) -> Result<()> {
        if self.output.is_none() {
            self.output = Some(crate::keyboard::Output::new(
                &self.with_gamepad(&self.run_mappings)?,
            )?);
        }
        let node = self.output.as_ref().map(|o| o.node.clone());
        self.begin_flow_with(node, confirmed)
    }
    /// Keys are released and output stays paused until capture is confirmed; a confirmed
    /// capture returns to running if the session was running (see `tick`).
    #[cfg(test)]
    fn begin_flow(&mut self, node: Option<PathBuf>) -> Result<()> {
        self.begin_flow_with(node, false)
    }
    fn begin_flow_with(&mut self, node: Option<PathBuf>, confirmed: bool) -> Result<()> {
        self.no_flow_reopening()?;
        self.reopening_said = false;
        // v7.7 ticket 241: a repair started by hand allows one automatic repair again.
        self.dictation.allow_auto_repair();
        let resume = self.modes.wanted_run;
        self.pause(PauseCause::FlowRepair)?;
        self.retry = None;
        self.connecting = false;
        if confirmed {
            self.actions.submit_confirmed_flow(node)
        } else {
            self.actions.submit(crate::actions::Action::Flow, node)
        }
        .map_err(stage(Stage::Process))?;
        self.dictation.started(resume);
        self.error =
            "Flow operation pending; output stays paused. Esc/pause cancels pending work.".into();
        Ok(())
    }
    fn startup_flow(&mut self) -> Result<()> {
        if !self.dictation.start_enabled() {
            return Ok(());
        }
        if vibeconsole_core::emulated().is_some() {
            self.notice = "Wispr Flow: not started in an emulated run.".into(); // v7.8 ticket 01
            return Ok(());
        }
        if !self.flow_selected()? {
            self.error.clear(); // an earlier try's
            return Ok(());
        }
        if !self.dictation.installed().map_err(|e| {
            format!("Flow launcher probe: {e}; check the installed desktop launcher and retry")
        })? {
            self.dictation.set_missing();
            self.notice = "Wispr Flow not installed; automatic startup skipped.".into();
            return Ok(());
        }
        // A running Flow that needs no restart for VibeConsole's new keyboard stays open.
        // v9 ticket 63: on the session clock, so a test runs the real grace on test time.
        let mut started = self.clock.now();
        // v9 ticket 95: the desktop may be opening this Flow at the same moment, and its app
        // shows only seconds later: launched now, two would stay open.
        let mut awaiting_login_flow = self.service() && self.dictation.login_flow_due();
        if awaiting_login_flow {
            self.pause(PauseCause::FlowRepair)?;
        }
        let stuck = loop {
            let ready = self.dictation.ready_as_is().map_err(|e| {
                format!("Flow process probe failed: {e}; check the running Flow apps and retry")
            })?;
            if ready == Some(true) {
                self.dictation.mark(None); // an earlier "can't hear" no longer applies
                self.error.clear();
                self.notice = format!(
                    "Wispr Flow already running; not restarted. {}",
                    crate::flow::READY_AS_IS
                );
                return Ok(());
            }
            if self.stop.load(Ordering::Relaxed) {
                return Err("session stopped during Flow startup".into());
            }
            if awaiting_login_flow && (ready.is_some() || self.dictation.running()?) {
                awaiting_login_flow = false; // it came: its own full grace from here
                started = self.clock.now();
            } else if (ready.is_none() && !awaiting_login_flow)
                || self.clock.now() - started >= FLOW_START_GRACE
            {
                break ready.is_some();
            }
            self.tick()?;
            self.clock.sleep(Duration::from_millis(20));
        };
        // v9 ticket 63: one still not ready is quit and reopened, once until Flow is started
        // by hand (the login service tries again), and only when it is seen not recording.
        let repaired = self.dictation.auto_repaired();
        let begun = if stuck && !repaired {
            if !self.flow_selected()? || !self.flow_can_quit(false) {
                return Ok(());
            }
            if let Err(error) = (self.dictation.check_quit_unasked)() {
                self.notice = error.to_string();
                return Ok(());
            }
            self.start_flow_with(true)
        } else {
            self.start_flow()
        };
        if stuck || repaired {
            self.dictation.repaired_automatically(); // `begin_flow_with` allows one again
        }
        begun?;
        if !self.dictation.pending() {
            return Ok(());
        }
        match self.await_flow() {
            // Review: a dictation begun just before the quit leaves Flow as it was.
            Err(error) if stuck && error.to_string().contains(crate::flow::DEFERRED) => {
                self.error.clear();
                self.notice = error.to_string();
                Ok(())
            }
            // v9 ticket 95: Flow opened itself just before the launch: waited for like any other.
            Err(error) if error.to_string().contains(crate::flow::DEFERRED) => self.startup_flow(),
            ended => ended,
        }
    }
    /// Waits for the Flow request `begin_flow` submitted.
    fn await_flow(&mut self) -> Result<()> {
        while self.dictation.pending() && !self.stop.load(Ordering::Relaxed) {
            self.tick()?;
            std::thread::sleep(Duration::from_millis(20));
        }
        if self.stop.load(Ordering::Relaxed) {
            return Err("session stopped during Flow startup".into());
        }
        if self.dictation.failed() {
            return Err(self.error.clone().into());
        }
        // The notice is the Flow action's own result: what was seen of the Flow now open.
        self.error.clear();
        Ok(())
    }
    /// v8 ticket 118: the login service tries Flow again every `every` until `window` has
    /// passed, instead of staying paused after one failure (e.g. a desktop not up yet). Each
    /// try goes through `begin_flow`, which pauses: held keys are released and MIDI drained.
    /// Lights keep updating between tries; a stop ends the wait at once. True once Flow is up.
    fn retry_flow_startup(
        &mut self,
        every: Duration,
        window: Duration,
        mut attempt: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<bool> {
        // v9 ticket 04: the session clock, so a test runs the real timings on test time.
        let began = self.clock.now();
        let deadline = began + window;
        let most = (window.as_millis())
            .div_ceil(every.as_millis().max(1))
            .max(1);
        let mut tries = 0;
        loop {
            tries += 1;
            // v9 ticket 64: the service's main loop, which writes the state, starts after this.
            if self.dictation.start_enabled() {
                let state = format!("paused: trying Wispr Flow, try {tries} of {most}");
                // v9 ticket 93: the tries are one wait.
                self.write_state_lasting(state, self.clock.now() - began);
            }
            let mut error = match attempt(self) {
                Ok(()) => return Ok(true),
                Err(error) => error,
            };
            if self.stop.load(Ordering::Relaxed) {
                break; // v9 ticket 04: stopped during the try, not a Flow failure
            }
            // No try at the deadline itself: every 5 s for 60 s is twelve, the last at 55 s.
            let last = self.clock.now() + every >= deadline;
            if !last
                && !error.to_string().contains(crate::flow::DEFERRED)
                && !self.stop.load(Ordering::Relaxed)
            {
                crate::note(format_args!(
                    "Automatic Flow startup failed (try {tries}), retrying: {error}"
                ));
                let next = self.clock.now() + every;
                while self.clock.now() < next && !self.stop.load(Ordering::Relaxed) {
                    if let Err(e) = self.tick() {
                        error = e; // e.g. the controller unplugged: paused, as before retries
                        break;
                    }
                    self.clock.sleep(Duration::from_millis(20));
                }
                if self.stop.load(Ordering::Relaxed) {
                    break; // quit or SIGTERM: no further launch
                }
                if self.clock.now() >= next {
                    continue;
                }
            }
            self.pause(PauseCause::FlowStartupFailed)?;
            self.error = format!("Automatic Flow startup failed after {tries} tries: {error}");
            crate::note(&self.error);
            return Ok(false);
        }
        self.pause(PauseCause::FlowStartupStopped)?;
        self.error = format!("Automatic Flow startup stopped after {tries} tries");
        crate::note(&self.error);
        Ok(false)
    }
    /// v7.9 ticket 13: `steps` with each saved step sequence run in place (its steps, nested
    /// ones too) and each prompt-sequence step as that sequence's next prompt for `pad` (the
    /// pad pressed keeps its own place; the user, 30 Nov 2026: "Per pad; step uses its pad"),
    /// read from the saved config now. `advanced` collects the prompt sequences to move on
    /// once sent; one already finished is left out and named, and a one-second hold of `pad`
    /// starts them over.
    fn expand_steps(
        &mut self,
        pad: Control,
        steps: &[crate::actions::Step],
        advanced: &mut Vec<(String, Vec<crate::actions::Action>)>,
    ) -> Result<Vec<crate::actions::Step>> {
        use crate::actions::{Place, Step};
        if !steps
            .iter()
            .any(|s| matches!(s, Step::Run(_) | Step::NextPrompt(_)))
        {
            return Ok(steps.to_vec());
        }
        let config = mappings::load_config(&self.path)?;
        let mut out = Vec::new();
        let mut finished = Vec::new();
        // The saved config refuses cycles; the depth bound only guards a hand-made one.
        let mut stack = vec![(steps.to_vec(), 0usize)];
        while let Some((mut rest, depth)) = stack.pop() {
            if rest.is_empty() {
                continue;
            }
            let step = rest.remove(0);
            stack.push((rest, depth));
            match step {
                Step::Run(name) => {
                    let inner = (config.step_sequences.iter())
                        .find(|(n, _)| *n == name)
                        .ok_or_else(|| format!("validation: saved step sequence {name} is gone"))?;
                    if depth >= 16 {
                        return Err("validation: saved step sequences nest too deep".into());
                    }
                    stack.push((inner.1.clone(), depth + 1));
                }
                Step::NextPrompt(name) => {
                    let prompts = mappings::saved_sequence(&config, &name)
                        .ok_or_else(|| format!("validation: prompt sequence {name} is gone"))?;
                    // The same prompt sequence twice in one press takes two prompts.
                    let taken = advanced.iter().filter(|(n, _)| *n == name).count();
                    let at = (self
                        .positions
                        .current(Place::Step(pad, name.clone()), prompts))
                    .map(|at| at + taken)
                    .filter(|at| *at < prompts.len());
                    match at {
                        Some(at) => {
                            out.push(Step::Do(prompts[at].clone()));
                            advanced.push((name, prompts.to_vec()));
                        }
                        None => finished.push(name),
                    }
                }
                step => out.push(step),
            }
        }
        if !finished.is_empty() {
            self.holds.press(pad, Instant::now());
            self.notice = format!(
                "Prompt sequence {} finished, so its step was skipped · hold this pad 1 s to start over",
                finished.join(", ")
            );
        }
        Ok(out)
    }
    fn act(&mut self, pad: Control, active: bool) -> Result<()> {
        let fired = self.fired(pad)?;
        let done = self.act_as(pad, active, fired.as_ref());
        // v9 ticket 116: refused, not failed: said, and output keeps running.
        if self.refused_by_flow(&done) {
            return Ok(());
        }
        done
    }

    fn act_as(&mut self, pad: Control, active: bool, fired: Option<&Mapping>) -> Result<()> {
        // v7.9 ticket 36: an answer-layer key goes to the agent's window, on the press.
        if let Some(m) = fired.filter(|m| {
            m.context == mappings::Context::Answer && m.action == crate::actions::Action::Shortcut
        }) {
            // B's key waits for its release: held one second, B leaves without sending it.
            if active && pad != ANSWER_LEAVE {
                self.answer_keys(pad, &m.keys);
            }
            return Ok(());
        }
        if fired.is_some_and(|m| m.action == crate::actions::Action::Answer) {
            if active {
                self.answer_next()?;
            }
            return Ok(());
        }
        if let Some(action) = fired.map(|m| m.action.clone()) {
            if let crate::actions::Action::TellAgent {
                agent,
                selection,
                review,
            } = action
            {
                if active {
                    self.no_flow_reopening()?; // before the dictation, not after it
                }
                if active && let Err(error) = self.start_voice(pad, agent, selection, review) {
                    self.notice = format!("Tell an agent: {error}");
                }
                return Ok(());
            }
            if let crate::actions::Action::Password { name, enter } = action {
                if active {
                    self.password_press(name, enter);
                }
                return Ok(());
            }
            if matches!(
                action,
                crate::actions::Action::HoldToTalk | crate::actions::Action::OpenWhisprAssistant
            ) {
                return self.dictation_transition(pad, active, action);
            }
            if action != crate::actions::Action::Shortcut {
                if active {
                    let agents = action
                        .agents()
                        .into_iter()
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    if !self.actions.flow_reopening() {
                        self.clear_finished(&agents); // a refused press attends to no one
                    }
                    let status = fired.is_some_and(|m| m.status);
                    // v7 ticket 20: a prompt sequence sends its current step, and moves on
                    // only once that step was sent. Ticket 88: once finished, a tap sends
                    // nothing, and a one-second hold starts it over.
                    // v7 ticket 116: a saved sequence's steps come from the library, so an edit
                    // reaches every pad using it.
                    let action = match action {
                        crate::actions::Action::SavedSequence(name) => {
                            let config = mappings::load_config(&self.path)?;
                            let steps =
                                mappings::saved_sequence(&config, &name).ok_or_else(|| {
                                    format!("validation: saved sequence {name} is gone")
                                })?;
                            crate::actions::Action::PromptSequence(steps.to_vec())
                        }
                        // v7.8 ticket 17: one step per press, through the same positions.
                        crate::actions::Action::PressSequence(steps) => {
                            crate::actions::Action::PromptSequence(
                                crate::actions::Action::per_press(&steps),
                            )
                        }
                        action => action,
                    };
                    let sequence = match &action {
                        crate::actions::Action::PromptSequence(steps) => Some(steps.clone()),
                        _ => None,
                    };
                    let action = match action {
                        crate::actions::Action::PromptSequence(steps) => {
                            match self.positions.current(pad, &steps) {
                                Some(at) => steps[at].clone(),
                                None => {
                                    self.holds.press(pad, Instant::now());
                                    self.notice = format!(
                                        "{}: sequence finished · hold 1 s to start over",
                                        self.name(pad)
                                    );
                                    return Ok(());
                                }
                            }
                        }
                        action => action,
                    };
                    if action == crate::actions::Action::Nothing {
                        return Ok(()); // v7 ticket 111: a silenced built-in default
                    }
                    // v7.9 ticket 13: saved step sequences run in place; a prompt sequence used
                    // as a step sends its next prompt (its place moves on once sent).
                    let mut advanced = Vec::new();
                    let action = match action {
                        crate::actions::Action::Sequence(steps) => {
                            let steps = self.expand_steps(pad, &steps, &mut advanced)?;
                            if steps.is_empty() {
                                return Ok(()); // only finished prompt sequences: said already
                            }
                            crate::actions::Action::Sequence(steps)
                        }
                        action => action,
                    };
                    // v7.9 ticket 25: a terminal session pauses the login service while it
                    // runs, so this one is the session to open.
                    if action == crate::actions::Action::OpenVibeConsole && !self.service() {
                        self.notice = "VibeConsole is already open in a terminal".into();
                        return Ok(());
                    }
                    let submitted = if action.flow() {
                        let started = self.start_flow();
                        if started.is_ok() && !self.dictation.pending() {
                            return Ok(()); // refused or deferred: the notice says why
                        }
                        started
                    } else {
                        self.actions.submit(action, None)
                    };
                    if let (Some(steps), Ok(_)) = (sequence, &submitted) {
                        self.positions.sent(pad, &steps);
                    }
                    if submitted.is_ok() {
                        for (name, steps) in advanced {
                            self.positions
                                .sent(crate::actions::Place::Step(pad, name), &steps);
                        }
                    }
                    let knob = fired.is_some_and(|m| {
                        matches!(
                            m.input,
                            mappings::Input::Knob { .. } | mappings::Input::RelativeKnob { .. }
                        )
                    });
                    // A fast turn sends steps faster than the worker runs them; drop the
                    // extra steps instead of pausing. A rejected pad press still pauses.
                    if knob
                        && submitted
                            .as_ref()
                            .is_err_and(|e| e.to_string() == crate::actions::QUEUE_FULL)
                    {
                        self.notice =
                            "Knob turned faster than its action runs; extra steps skipped".into();
                        return Ok(());
                    }
                    if status {
                        let phase = if submitted.is_ok() {
                            Phase::Sent
                        } else {
                            Phase::Failed
                        };
                        self.phases.insert(pad, phase);
                        self.pressed = Some((pad, Instant::now()));
                    }
                    return submitted;
                }
                // Letting go before one second cancels a finished sequence's start-over hold.
                if matches!(
                    action,
                    crate::actions::Action::PromptSequence(_)
                        | crate::actions::Action::SavedSequence(_)
                        | crate::actions::Action::PressSequence(_)
                ) {
                    self.holds.release(pad, Instant::now());
                }
                return Ok(());
            }
        }
        if let Some(resolver) = &mut self.resolver
            && let Some(settings) = resolver.transition(pad, active)?
            && let Some(controller) = &mut self.controller
        {
            controller.set(settings)?;
        }
        Ok(())
    }

    fn voice_focus(&mut self) -> Result<String> {
        crate::actions::focused_title(on_bus(|args| Host::run(self, args)))
    }

    fn voice_activate(&mut self, title: &str) -> Result<bool> {
        vibeconsole_core::listen_probe::activate_title(title, on_bus(|args| Host::run(self, args)))
    }

    fn voice_waiting(&mut self, agent: &str) -> bool {
        let waiting = |state| matches!(state, AgentState::NeedsDecision | AgentState::NeedsInput);
        if self
            .agents
            .states
            .iter()
            .any(|(name, _, state)| name == agent && waiting(*state))
        {
            return true;
        }
        #[cfg(not(test))]
        self.refresh_agent_states();
        waiting(crate::status::read(agent))
            || self
                .agents
                .states
                .iter()
                .any(|(name, _, state)| name == agent && waiting(*state))
    }

    fn start_voice(
        &mut self,
        control: Control,
        agent: String,
        add_selection: bool,
        review: bool,
    ) -> Result<()> {
        if self.voice_waiting(&agent) {
            return Err(format!("{agent} is waiting; use Answer mode").into());
        }
        let config = mappings::load_config(&self.path).map_err(stage(Stage::FileIo))?;
        let target = config
            .agents
            .iter()
            .find(|a| a.name == agent)
            .ok_or("selected agent is unavailable")?;
        if target.host.backend().named {
            return Err("this action is unavailable on herdr".into());
        }
        if config.flow_shortcut.is_empty() {
            return Err(
                "record Wispr Flow's push-to-talk shortcut in 8 System → Hold to talk".into(),
            );
        }
        if !self.dictation.running().map_err(stage(Stage::CheckFlow))? {
            return Err("Wispr Flow is not running".into());
        }
        let keys = config
            .flow_shortcut
            .iter()
            .map(|key| crate::keyboard::key_code(key))
            .collect::<Result<Vec<_>>>()?;
        #[cfg(not(test))]
        let selection = add_selection
            .then(crate::actions::dictated_selection)
            .transpose()?;
        #[cfg(test)]
        let selection = add_selection
            .then(|| {
                Host::run(
                    self,
                    &["wl-paste", "--no-newline", "--type", "text", "--primary"],
                )
            })
            .transpose()?;
        let previous = self.voice_focus().map_err(stage(Stage::ReadFocus))?;
        if previous.is_empty() {
            return Err("the window extension could not identify the current window".into());
        }
        if let Err(error) = self.release_all(ModeCause::TellAgent) {
            self.output = None;
            self.pause(PauseCause::BeforeListening)?;
            self.error = format!("Tell an agent: release before listening: {error}");
            return Ok(());
        }
        #[cfg(not(test))]
        let window = crate::listening::Listener::open(previous, &agent, review)
            .map_err(stage(Stage::OpenListening))?;
        #[cfg(test)]
        let window = self
            .script
            .as_mut()
            .and_then(|play| play.voice_window.take())
            .ok_or("no listening window scripted")?;
        self.voice = Some(VoiceCapture {
            window,
            control,
            agent,
            selection,
            review,
            phase: VoicePhase::Opening(keys),
        });
        self.notice = "Opening listening window…".into();
        Ok(())
    }

    fn close_voice(&mut self) {
        if let Some(voice) = self.voice.take() {
            if let Some(output) = &mut self.output
                && let Err(error) = output.clear()
            {
                self.output = None;
                self.error = format!("Tell an agent: release listening shortcut: {error}");
            }
            self.voice_draining = true;
            // Once recording starts the child stays up through any late Flow paste.
            let restore = matches!(voice.phase, VoicePhase::Opening(_));
            self.finish_voice(voice, restore);
        }
    }

    fn finish_voice(&mut self, voice: VoiceCapture, restore: bool) {
        let previous = voice.window.previous.clone();
        drop(voice);
        if restore && !self.voice_focus().is_ok_and(|title| title == previous) {
            match self.voice_activate(&previous) {
                Ok(true) => {}
                Ok(false) => {
                    self.error =
                        "return listening window focus: previous window is unavailable".into()
                }
                Err(error) => self.error = format!("return listening window focus: {error}"),
            }
        }
    }

    fn poll_voice(&mut self) -> Result<()> {
        if let Some(voice) = &self.voice
            && !matches!(voice.phase, VoicePhase::Released)
            && crate::gamepad::trigger_side(voice.control).is_some()
            && self.gamepad.as_ref().is_some_and(|pad| {
                !pad.down.contains(&Control {
                    direction: 0,
                    ..voice.control
                })
            })
        {
            self.voice_event(&Event::Release(voice.control, crate::ReleaseType::ButtonUp))?;
        }
        let Some(mut voice) = self.voice.take() else {
            return Ok(());
        };
        let now = Instant::now();
        let mut restore = true;
        let polled = (|| -> Result<Option<crate::listening::Outcome>> {
            let connected = voice
                .window
                .connect()
                .map_err(stage(Stage::ListeningSocket))?;
            if connected
                && let Some(result) = voice
                    .window
                    .result()
                    .map_err(stage(Stage::ListeningResult))?
            {
                return Ok(Some(result));
            }
            if now >= voice.window.deadline {
                return match voice.phase {
                    VoicePhase::Opening(_) => {
                        Err("window focus: the listener did not take focus".into())
                    }
                    _ => Ok(Some(crate::listening::Outcome::Cancelled)),
                };
            }
            if now < voice.window.next_focus_check {
                return Ok(None);
            }
            voice.window.next_focus_check = now + Duration::from_millis(100);
            let focused = self.voice_focus().map_err(stage(Stage::VerifyListening))?;
            if let VoicePhase::Opening(keys) = &voice.phase {
                if !connected {
                    return Ok(None);
                }
                if focused != voice.window.title {
                    self.voice_activate(&voice.window.title)
                        .map_err(stage(Stage::ActivateListening))?;
                    return Ok(None);
                }
                voice
                    .window
                    .command(b's')
                    .map_err(stage(Stage::StartListening))?;
                self.output
                    .as_mut()
                    .ok_or("keyboard output: unavailable")?
                    .hold_chord(keys)?;
                voice.phase = VoicePhase::Recording;
                voice.window.deadline = now + Duration::from_secs(120);
                self.notice = format!("Listening for {}… release to stop", voice.agent);
            } else if focused != voice.window.title {
                // Receive a completed answer before treating focus movement as interruption.
                if let Some(result) = voice
                    .window
                    .result()
                    .map_err(stage(Stage::ListeningResult))?
                {
                    return Ok(Some(result));
                }
                restore = false; // the user moved focus to another window
                return Err("window focus: the listener lost focus; dictation cancelled".into());
            }
            Ok(None)
        })();
        match polled {
            Ok(None) => self.voice = Some(voice),
            result => {
                let agent = voice.agent.clone();
                let selection = voice.selection.take();
                let released = matches!(voice.phase, VoicePhase::Released);
                let recording = matches!(voice.phase, VoicePhase::Recording);
                let release = self.release_all(ModeCause::TellAgent);
                self.finish_voice(voice, restore && !recording);
                release?;
                self.notice = match result {
                    Ok(Some(crate::listening::Outcome::Send(text))) if released => {
                        if self.voice_waiting(&agent) {
                            format!("{agent} is waiting; use Answer mode")
                        } else {
                            let text = match selection {
                                Some(selection) => format!("{text}\n\n{selection}"),
                                None => text,
                            };
                            let count = text.chars().count();
                            self.clear_finished(std::slice::from_ref(&agent));
                            self.actions
                                .submit_own(crate::actions::Action::DictatedPrompt {
                                    agent: agent.clone(),
                                    text,
                                })
                                .map_or_else(
                                    |e| format!("queue dictation: {e}"),
                                    |_| {
                                        format!(
                                            "Sending dictation to {agent} ({count} characters)…"
                                        )
                                    },
                                )
                        }
                    }
                    Ok(Some(crate::listening::Outcome::Empty)) => {
                        "Tell an agent: nothing heard".into()
                    }
                    Err(error) => format!("Tell an agent: {error}"),
                    _ => "Tell an agent: cancelled".into(),
                };
            }
        }
        Ok(())
    }

    /// While the listener is open, only the owned release and review controls are routed.
    fn voice_event(&mut self, event: &Event) -> Result<bool> {
        let Some(voice) = &mut self.voice else {
            if self.voice_draining
                && matches!(event, Event::Release(..) | Event::UnmatchedRelease(_))
                && let Some(output) = &mut self.output
            {
                output.observe(event.clone())?;
            }
            return Ok(self.voice_draining);
        };
        let same = |control: &Control| {
            (control.message, control.channel, control.id)
                == (
                    voice.control.message,
                    voice.control.channel,
                    voice.control.id,
                )
        };
        if let Event::Release(control, _) | Event::UnmatchedRelease(control) = event
            && let Some(output) = &mut self.output
        {
            output.observe(event.clone())?;
            if same(control) && *control != voice.control {
                output.observe(Event::UnmatchedRelease(voice.control))?;
            }
        }
        match event {
            Event::Release(control, _) | Event::UnmatchedRelease(control) if same(control) => {
                match voice.phase {
                    VoicePhase::Opening(_) => {
                        self.release_all(ModeCause::TellAgent)?;
                        self.notice = "Tell an agent: released before the window was ready".into();
                    }
                    VoicePhase::Recording => {
                        self.output
                            .as_mut()
                            .ok_or("keyboard output: unavailable")?
                            .clear()?;
                        if let Err(error) = voice.window.command(b'r') {
                            self.release_all(ModeCause::TellAgent)?;
                            self.notice =
                                format!("Tell an agent: release listening window: {error}");
                        } else {
                            voice.phase = VoicePhase::Released;
                        }
                    }
                    VoicePhase::Released => {}
                }
            }
            Event::Press(control)
                if !same(control) || matches!(voice.phase, VoicePhase::Released) =>
            {
                match menu_pad_key(*control) {
                    Some(key @ (Key::Enter | Key::Escape))
                        if matches!(voice.phase, VoicePhase::Released)
                            && voice.review
                            && voice.window.review_ready =>
                    {
                        let title = voice.window.title.clone();
                        if self.voice_focus().is_ok_and(|focused| focused == title) {
                            self.tap(&[if key == Key::Enter {
                                vibeconsole_core::key::Key::KEY_ENTER
                            } else {
                                vibeconsole_core::key::Key::KEY_ESC
                            }])?;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(true)
    }

    fn dictation_transition(
        &mut self,
        pad: Control,
        active: bool,
        action: crate::actions::Action,
    ) -> Result<()> {
        use crate::actions::Action;
        use mappings::Dictation;

        if !active {
            if self
                .dictation_capture
                .as_ref()
                .is_some_and(|(control, _)| *control == pad)
            {
                self.stop_dictation(false);
            } else if self.dictation_capture.is_none() {
                self.end_listening();
            }
            return Ok(());
        }
        if self.dictation_capture.is_some() {
            return Ok(());
        }
        let app = mappings::load_config(&self.path)
            .map_err(stage(Stage::FileIo))?
            .dictation;
        let assistant = action == Action::OpenWhisprAssistant;
        let label = if assistant {
            "Tell an agent"
        } else {
            "Hold to talk"
        };
        if assistant && app != Dictation::OpenWhispr {
            self.notice = format!(
                "{}: {label}: select OpenWhispr as the Dictation app",
                self.name(pad)
            );
            return Ok(());
        }
        // v7.9 ticket 277: Flow's shortcut is held by the keyboard; Handy is its CLI; every
        // other app is a `BusApp`.
        if let Some(mut bus) = app.bus() {
            if assistant {
                bus = crate::actions::OPENWHISPR_ASSISTANT;
            }
            let owner = match crate::actions::bus_owner(bus.bus, |argv| Host::run(self, argv)) {
                Ok(Some(owner)) => owner,
                Ok(None) => {
                    self.notice = format!("{}: {label}: process: {}", self.name(pad), bus.off);
                    return Ok(());
                }
                Err(error) => {
                    self.notice = format!(
                        "{}: {label}: process: {}'s D-Bus owner couldn't be checked: {}",
                        self.name(pad),
                        bus.name,
                        vibeconsole_core::unstaged(&error)
                    );
                    return Ok(());
                }
            };
            if let Err(error) =
                crate::actions::bus_call(&owner, &bus, bus.start, |argv| Host::run(self, argv))
            {
                self.notice = format!(
                    "{}: {label}: process: {} {}",
                    self.name(pad),
                    bus.name,
                    bus.start_failed
                        .replace("{error}", &vibeconsole_core::unstaged(&error))
                );
                return Ok(());
            }
            self.dictation_capture = Some((pad, DictationCapture::Bus(owner, bus)));
        } else if app == Dictation::Handy {
            if let Err(error) = handy(self, "--toggle-transcription") {
                // Review of ticket 265: a late toggle may still have reached Handy and
                // started it recording. A second call to a Handy that just hung would stall
                // the session again (and could cancel the user's own recording), so the
                // user is told to look instead.
                let late = match error.to_string() == HANDY_LATE {
                    true => "; check Handy's recording indicator",
                    false => "",
                };
                self.notice = format!("{}: Hold to talk: process: {error}{late}", self.name(pad));
                return Ok(());
            }
            self.dictation_capture = Some((pad, DictationCapture::Handy));
        }
        self.notice = format!(
            "{}: Listening… {}. Let go to stop.",
            self.name(pad),
            if assistant {
                "OpenWhispr Voice Assistant"
            } else {
                app.name()
            }
        );
        self.listening = Some(self.notice.clone());
        if let Some(gamepad) = &mut self.gamepad
            && let Err(error) = gamepad.rumble(crate::status::Rumble::Short)
        {
            self.notice = stage(Stage::ControllerIo)(error).to_string();
        }
        Ok(())
    }

    /// v7.9 ticket 253: Hold to talk let go: its Listening notice goes, unless another
    /// notice took its place.
    fn end_listening(&mut self) {
        if self
            .listening
            .take()
            .is_some_and(|shown| shown == self.notice)
        {
            self.notice.clear();
        }
    }

    fn cancel_dictation(&mut self) {
        self.close_voice();
        self.stop_dictation(true);
        self.end_listening();
    }

    fn stop_dictation(&mut self, interrupted: bool) {
        let Some((_, capture)) = self.dictation_capture.take() else {
            return;
        };
        let (result, app, failed) = match capture {
            DictationCapture::Handy => {
                let command = if interrupted {
                    "--cancel"
                } else {
                    "--toggle-transcription"
                };
                let result = match (self.handy_running)() {
                    Ok(false) => Ok(()),
                    _ => handy(self, command),
                };
                (result, "Handy", "didn't confirm the end of recording")
            }
            DictationCapture::Bus(owner, app) => (
                crate::actions::bus_call(&owner, &app, app.stop, |argv| Host::run(self, argv)),
                app.name,
                app.stop_failed,
            ),
        };
        if let Err(error) = result {
            let line = format!(
                "process: {app} {failed} ({}); check the app's recording indicator",
                vibeconsole_core::unstaged(&error)
            );
            self.journal(&format!("Terminal run | {line}"));
            self.notice = line;
        }
        self.end_listening();
    }
    /// wispr-flow ticket 11: whether the keyboard holds keys for Hold to talk on `pad` when
    /// the config saved now wants none, or the reverse. An unreadable one is `talk_refused`'s.
    fn talk_keys_stale(&self, pad: Control) -> bool {
        let Some(keyboard) = self.output.as_ref().map(|o| &o.keyboard) else {
            return false;
        };
        keyboard.controls().any(|c| c == pad)
            && mappings::load_config(&self.path).is_ok_and(|c| {
                let keys = c.dictation == mappings::Dictation::Flow && !c.flow_shortcut.is_empty();
                keyboard.has_keys(pad) != keys
            })
    }
    /// v7.9 ticket 33: why Hold to talk can't hold Flow's shortcut now, if it can't.
    fn talk_refused(&self) -> Option<String> {
        match mappings::load_config(&self.path) {
            Err(error) => return Some(stage(Stage::FileIo)(error).to_string()),
            // v7.9 ticket 106: Handy needs no shortcut, only to be running.
            Ok(c) if c.dictation == mappings::Dictation::Handy => {
                return match (self.handy_running)() {
                    Ok(true) => None,
                    Ok(false) => Some(
                        "process: unavailable: Handy isn't running; start Handy, then hold again"
                            .into(),
                    ),
                    Err(error) => Some(format!(
                        "process: whether Handy is running is unknown: {}",
                        vibeconsole_core::unstaged(&error)
                    )),
                };
            }
            // v7.9 tickets 108, 109: a D-Bus app's owner is checked at the press.
            Ok(c) if c.dictation.bus().is_some() => return None,
            Ok(c) if c.flow_shortcut.is_empty() => {
                return Some("no Wispr Flow push-to-talk shortcut recorded; record it in 8 System › Hold to talk › Push-to-talk shortcut".into());
            }
            // `with_gamepad`'s v7 ticket 112 rule: modifiers alone never reach this terminal.
            Ok(c)
                if self.own_focus.unwrap_or(self.modes.configuring())
                    && crate::flow::only_modifiers(&c.flow_shortcut) =>
            {
                return Some("not while VibeConsole's own window is in front: Flow's shortcut is only modifiers, which never reach it".into());
            }
            Ok(_) => {}
        }
        match self.dictation.running() {
            Ok(true) => None,
            Ok(false) => Some(
                "Wispr Flow isn't running; start it (8 System › Start or repair Wispr Flow)".into(),
            ),
            Err(error) => Some(format!(
                "process: whether Wispr Flow is running is unknown: {error}"
            )),
        }
    }
    /// The keyboard's mappings: the MIDI context's plus, with a controller open, the Xbox
    /// layout (saved buttons over the defaults), active beside any program.
    /// v7.9 ticket 33: Hold to talk becomes a held shortcut of Flow's recorded keys.
    fn with_gamepad(&self, mappings: &[Mapping]) -> Result<Vec<Mapping>> {
        // v7 ticket 40: until a program is verified, MIDI pads stay out of the keyboard.
        let mut all = if self.modes.context_verified && !self.modes.akai_owned() {
            mappings.to_vec()
        } else {
            Vec::new()
        };
        if self.gamepad.is_some() {
            all.extend(self.xbox_layout()?);
        }
        // v7.9 ticket 41: the added button devices' keys, beside whichever MIDI program.
        if !self.approved_buttons.is_empty() || !self.picked_keys.is_empty() {
            let config = mappings::load_config(&self.path)?;
            all.extend(
                (config.mappings.into_iter()).filter(|m| m.context == mappings::Context::Buttons),
            );
        }
        // v7.9 ticket 33: Hold to talk holds Flow's recorded shortcut, so the keyboard lets it
        // go on release and on every transition like any held key. None recorded: it stays an
        // action with no keys, refused at the press (`talk_refused`).
        if all
            .iter()
            .any(|m| m.action == crate::actions::Action::HoldToTalk)
        {
            // v7.9 ticket 106: Handy is toggled by the session, so its control stays keyless.
            let config = mappings::load_config(&self.path)?;
            let keys = match config.dictation {
                mappings::Dictation::Flow => config.flow_shortcut,
                _ => Vec::new(),
            };
            for m in all.iter_mut() {
                if m.action == crate::actions::Action::HoldToTalk && !keys.is_empty() {
                    m.action = crate::actions::Action::Shortcut;
                    m.keys = keys.clone();
                }
            }
        }
        // v7.9 ticket 36: the answer layer's keys go to the agent's tmux window (the session
        // sends them), so the keyboard only reports the press. Any key but moving or
        // cancelling may accept (Enter, Shift+Tab's "allow for this session", a letter), so it
        // waits for the one-second hold unless the agent's app is known to be in front.
        if let Some(answer) = &self.answer {
            let keys = all.iter_mut().filter(|m| {
                m.context == mappings::Context::Answer
                    && m.action == crate::actions::Action::Shortcut
            });
            for m in keys {
                m.risky = answer_key_risky(m, answer.in_front);
                m.action = crate::actions::Action::Nothing;
                m.keys.clear();
                m.behavior = mappings::Behavior::Trigger;
                m.feedback = Default::default();
            }
        }
        // v7 ticket 112: Shift, Ctrl, Alt or Super alone never type into VibeConsole. v7.7
        // ticket 208: with its own terminal's focus known, they are held back only while that
        // terminal is focused, on every screen; unknown, only inside menus, as before (ticket
        // 144's menus share /configure's rule). Wispr Flow's Shift hold then works on Status
        // light patterns while another app is focused.
        if self.own_focus.unwrap_or(self.modes.configuring()) {
            all.retain(|m| !crate::flow::only_modifiers(&m.keys));
        }
        Ok(all)
    }
    /// The Xbox layout on the current layer (saved buttons over the defaults), with the
    /// focused app's profile on top.
    fn xbox_layout(&self) -> Result<Vec<Mapping>> {
        Ok(self.xbox_layout_in(&self.config()?))
    }
    fn xbox_layout_in(&self, config: &mappings::Config) -> Vec<Mapping> {
        // v7.9 ticket 36: while answering, the answer layer replaces every layer and profile.
        if self.answer.is_some() {
            return crate::gamepad::answer_layer(&config.mappings);
        }
        self.xbox_layer_in(config, self.layer)
    }
    fn xbox_layer_in(&self, config: &mappings::Config, layer_n: u8) -> Vec<Mapping> {
        let mut layer = crate::gamepad::layer_in(&config.mappings, self.xbox_program, layer_n);
        // Layer keys only tap when explicitly assigned, including if their button
        // normally ships with a default action.
        layer.retain(|m| {
            !crate::gamepad::is_layer_key(m.control, &config.tuning.layers)
                || mappings::default_on(config, m.context, m.control).is_some()
        });
        let profile = self
            .profile
            .as_deref()
            .and_then(|name| config.profile(name));
        let context = mappings::Context::xbox(self.xbox_program, layer_n);
        mappings::overlay(&layer, profile, context)
    }
    /// v7.7 ticket 156: the tab menu's hints for the keyboard, or after an Akai press the
    /// pads its open program saves as each key (v7.9 ticket 06: else "no button for" it).
    /// Never fires anything. The Xbox has its own lines (`xbox_hints_for`).
    /// v7.9 ticket 51: `menu` the tab menu's keys, else another screen's (empty before any
    /// Akai press: the keyboard's fixed line shows there).
    fn hints_for(&self, menu: bool) -> String {
        match (self.midi_used, menu) {
            (false, true) => return "Keys: tabs 1–0 · Tab · ←→ | find / | move ↑↓ | open Enter | select Space | back Esc | quit Ctrl+C".into(),
            (false, false) => return String::new(),
            _ => {}
        }
        let keys: &[(&str, &[&str])] = if menu { &MENU_KEYS } else { &SCREEN_KEYS };
        let mouse = mappings::MouseStick::Off; // the Akai has no mouse stick
        let parts = saved_hints(&self.run_mappings, mouse, keys, |c| self.hint_name(c));
        format!("Akai (used last): {}", parts.join(" · "))
    }
    /// v7.8 ticket 19: the hint line while the Xbox is the device used last: the buttons
    /// the active Xbox program, layer and profile save as each key (v7.9 ticket 06: Ⓐ Enter,
    /// never the mouse stick, else "no button for" it). `menu`: the tab menu's keys.
    fn xbox_hints_for(&self, config: &mappings::Config, menu: bool) -> String {
        let keys: &[(&str, &[&str])] = if menu { &MENU_KEYS } else { &SCREEN_KEYS };
        let mapped = self.xbox_layout_in(config);
        saved_hints(&mapped, self.xbox_mouse_in(config), keys, |control| {
            let name = xbox_hint_name(control);
            if crate::gamepad::is_layer_key(control, &config.tuning.layers) {
                format!("{name} (on release)")
            } else {
                name
            }
        })
        .join(" · ")
    }
    /// The active Xbox program's mouse stick.
    fn xbox_mouse_in(&self, config: &mappings::Config) -> mappings::MouseStick {
        config.xbox_mouse[usize::from(self.xbox_program.clamp(1, mappings::XBOX_PROGRAMS) - 1)]
    }
    /// The hint lines for each device, rebuilt with the status refresh (never while drawing).
    fn refresh_hints(&mut self, config: &mappings::Config) {
        self.hint_line = [true, false].map(|menu| self.hints_for(menu));
        self.xbox_hints = [true, false].map(|menu| self.xbox_hints_for(config, menu));
        // v7.9 ticket 07: a risky control needs its one-second hold, which the page doesn't
        // take, so it is never offered there.
        let mut akai = self.run_mappings.clone();
        akai.retain(|m| !m.risky);
        let mut xbox = self.xbox_layout_in(config);
        xbox.retain(|m| !m.risky);
        let mouse = mappings::MouseStick::Off; // the Akai has no mouse stick
        self.page_hints = [
            saved_hints(&akai, mouse, &PAGE_KEYS, |c| self.hint_name(c)).join(" · "),
            saved_hints(
                &xbox,
                self.xbox_mouse_in(config),
                &PAGE_KEYS,
                xbox_hint_name,
            )
            .join(" · "),
        ];
    }
    /// v7.9 ticket 07: the key a press of `control` is on the prompt-writing page: what its
    /// mapping (this program, layer and profile) saves, if that is one of `PAGE_KEYS`. Never
    /// the mouse stick or a risky control.
    fn page_key(&self, control: Control) -> Result<Option<Key>> {
        let xbox;
        let (mapped, mouse) = if control.message == crate::Message::Button {
            let config = mappings::load_config(&self.path)?;
            xbox = self.xbox_layout_in(&config);
            (&xbox, self.xbox_mouse_in(&config))
        } else {
            (&self.run_mappings, mappings::MouseStick::Off)
        };
        let Some(mapping) = mapped.iter().find(|m| m.control == control && !m.risky) else {
            return Ok(None);
        };
        let mapping = std::slice::from_ref(mapping);
        Ok(PAGE_KEYS
            .iter()
            .zip(PAGE_KEY_PRESSES)
            .find(|((_, keys), _)| !mappings::controls_saved_as(mapping, keys, mouse).is_empty())
            .map(|(_, key)| key))
    }
    /// v7.9 ticket 26: the D-pad, A, B, LB and RB drive VibeConsole's menus: its screen has
    /// focus (the terminal said so) and no Learn, Detect or prompt page captures presses.
    /// Ticket 95: until the terminal's first focus report, the window extension's answer.
    fn menu_pad_on(&self) -> bool {
        self.voice.is_none()
            && self.terminal_focus.or(self.own_focus) == Some(true)
            && !self.modes.detecting()
            && !self.captures_presses()
    }
    /// Learn, Detect and Practice take each press; Ⓑ held one second leaves them.
    fn captures_presses(&self) -> bool {
        (self.modes.detecting() && !self.prompt_page)
            || self.speed.is_some()
            || self.modes.practicing()
    }
    /// Mapped presses are decided (tap, hold, combo): output runs, or Practice lists them.
    fn decides_presses(&self) -> bool {
        self.modes.wanted_run && (!self.modes.suspended || self.modes.practicing())
    }
    /// v7.9 ticket 26: an Xbox event for the menus. With the screen in focus, a press of the
    /// D-pad, A, B, LB or RB queues its menu key, and the event (press or release) goes no
    /// further: its mapping never fires. On Learn and Detect every press is captured as
    /// before, and B down starts the one-second hold that leaves (`key`). Focus never
    /// reported: a press while nothing fires says why the menus don't follow it. Returns
    /// whether the event was taken.
    fn menu_pad(&mut self, event: &Event) -> bool {
        let (Event::Press(control)
        | Event::Release(control, _)
        | Event::DuplicatePress(control)
        | Event::UnmatchedRelease(control)) = event
        else {
            return false;
        };
        let Some(key) = menu_pad_key(*control) else {
            return false;
        };
        let pressed = matches!(event, Event::Press(_));
        if self.captures_presses() {
            match event {
                Event::Press(_) if key == Key::Escape => self.leave_hold = Some(Instant::now()),
                Event::Release(..) | Event::UnmatchedRelease(_) if key == Key::Escape => {
                    self.leave_hold = None
                }
                _ => {}
            }
            return false;
        }
        if self.menu_pad_on() {
            if pressed {
                self.pad_keys.push_back(key);
            }
            return true;
        }
        let firing = self.output.is_some() && self.modes.wanted_run && !self.modes.suspended;
        if pressed
            && self.terminal_focus.or(self.own_focus).is_none()
            && !firing
            && !self.prompt_page
            && (self.original.is_some() || self.scripted())
        {
            self.notice = FOCUS_UNAVAILABLE.into();
        }
        false
    }
    /// v7.9 ticket 26: a focus report. Whether the D-pad, A, B, LB and RB drive the menus or
    /// fire their mappings changes only here: a transition (held keys released, held buttons
    /// wait for a fresh press, the layer back to 1).
    fn focus_report(&mut self, focused: bool) -> Result<()> {
        let before = self.menu_pad_on();
        self.terminal_focus = Some(focused);
        if self.voice.is_some() {
            return Ok(());
        }
        self.menu_pad_follows(before)
    }
    /// The menus' buttons changed hands (ticket 95: also by the window extension's answer).
    fn menu_pad_follows(&mut self, before: bool) -> Result<()> {
        if self.terminal_focus.or(self.own_focus).is_some() && self.notice == FOCUS_UNAVAILABLE {
            self.notice.clear();
        }
        if self.menu_pad_on() == before {
            return Ok(());
        }
        self.release_all(ModeCause::MenuButtons)?;
        if self.layer != 1 {
            self.layer_key = None;
            self.set_layer(1)?;
        }
        Ok(())
    }
    /// v7.8 ticket 19: an Xbox event: the hints follow the Xbox, and a press remembers the
    /// key (ticket 38: or combination) its mapping sends, which then arrives back in the
    /// terminal.
    fn xbox_used(&mut self, event: &Event) {
        self.last_xbox = true;
        self.akai_last = false;
        if *event == Event::Press(Control::button(crate::gamepad::SHARE)) {
            self.share_echo = Some(Instant::now());
        }
        if let Event::Press(control) = event
            && let Ok(Some(m)) = self.fired(*control)
            && m.action == crate::actions::Action::Shortcut
            && !m.keys.is_empty()
        {
            self.sent = Some((m.keys, Instant::now()));
        }
    }
    /// v7.9 ticket 51: an Akai event: its hints on every screen; a press remembers the key
    /// its pad sends, which then arrives back in the terminal (as for the Xbox).
    fn akai_used(&mut self, event: &Event) {
        self.last_xbox = false; // v7 ticket 115: the header follows the device used
        self.midi_used = true;
        if let Event::Press(control) = event {
            self.akai_last = true;
            if let Ok(Some(m)) = self.fired(*control)
                && m.action == crate::actions::Action::Shortcut
                && !m.keys.is_empty()
            {
                self.sent = Some((m.keys, Instant::now()));
            }
        }
    }
    /// v7.8 ticket 19: a terminal key: the keyboard is the device used last, unless it is
    /// the key (ticket 38: or combination) VibeConsole sent for an Xbox press in the last
    /// 250 ms.
    fn keyboard_used(&mut self, key: &Key) {
        if matches!(key, Key::Click(..)) {
            return;
        }
        // v7.9 ticket 18: Share's F12 is the controller's own, not the keyboard's: Detect
        // stays on the Xbox controller instead of jumping to the Akai.
        if *key == Key::Other
            && (self.share_echo.take()).is_some_and(|at| at.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        let name = match key {
            Key::Enter => "Enter".to_owned(),
            Key::Escape => "Escape".into(),
            Key::Up => "Up".into(),
            Key::Down => "Down".into(),
            Key::Left => "Left".into(),
            Key::Right => "Right".into(),
            Key::Tab => "Tab".into(),
            Key::Space => "Space".into(),
            Key::Backspace => "Backspace".into(),
            Key::Character(c) => char::from(*c).to_string(),
            Key::Unicode(c) => c.to_string(),
            _ => String::new(),
        };
        // Ticket 38: a combination (RB's built-in Ctrl+Tab) arrives as its last key when the terminal
        // drops the modifiers, or as the form its modifiers give it: a CSI `u`/`~` report
        // (any modifier), Shift+Tab, Ctrl+letter's control byte, Alt's ESC prefix.
        let echo = (self.sent.as_ref()).is_some_and(|(sent, at)| {
            let Some((last, modifiers)) = sent.split_last() else {
                return false;
            };
            let has = |m: &str| modifiers.iter().any(|k| k.trim_start_matches("Right") == m);
            // Ctrl+letter's control byte, read as `key` reads it (Ctrl+I is \t, M and J end
            // a line, H is Backspace; the rest are InvalidInput).
            let ctrl_byte = match last.as_bytes() {
                [letter] if has("Ctrl") && letter.is_ascii_alphabetic() => {
                    Some(letter.to_ascii_uppercase() & 0x1f)
                }
                _ => None,
            };
            let modified = match key {
                Key::Other => !modifiers.is_empty(),
                Key::BackTab => last == "Tab" && has("Shift"),
                Key::Escape => has("Alt"),
                Key::Tab => ctrl_byte == Some(b'\t'),
                Key::Enter => matches!(ctrl_byte, Some(b'\n' | b'\r')),
                Key::Backspace => ctrl_byte == Some(8),
                Key::CtrlS => ctrl_byte == Some(0x13),
                Key::CtrlE => ctrl_byte == Some(0x05),
                Key::CtrlT => ctrl_byte == Some(0x14),
                Key::InvalidInput => ctrl_byte.is_some_and(|b| ![8, 9, 10, 13].contains(&b)),
                _ => false,
            };
            at.elapsed() < Duration::from_millis(250)
                && (last.eq_ignore_ascii_case(&name)
                    || !name.is_empty()
                        && (self.refresh.layout.as_ref())
                            .is_some_and(|l| l.typed(sent).is_some_and(|typed| typed == name))
                    || modified)
        });
        if echo {
            self.sent = None; // one echo per press
        } else {
            // (The tab menu's Akai line, v7.7 ticket 156, stays.)
            self.last_xbox = false;
            self.akai_last = false; // v7.9 ticket 51: other screens show the keyboard's again
        }
    }
    /// The mapping a press fires, as the keyboard has it: the open context's, or for an Xbox
    /// button the Xbox layout's (v7 ticket 43: `run_mappings` holds the MIDI context only).
    fn fired(&self, control: Control) -> Result<Option<Mapping>> {
        if control.message == crate::Message::Button {
            // ponytail: reads the config per Xbox press; cache the layout beside the
            // keyboard's set if that ever shows up in a profile.
            return Ok(self
                .xbox_layout()?
                .into_iter()
                .find(|m| m.control == control));
        }
        if let crate::Message::Key(_) = control.message {
            return Ok(self
                .config()?
                .mappings
                .into_iter()
                .find(|m| m.context == mappings::Context::Buttons && m.control == control));
        }
        Ok(self
            .run_mappings
            .iter()
            .find(|m| m.control == control)
            .cloned())
    }
    /// The open context's mappings with the focused app's profile on top (v7 ticket 12).
    fn context_mappings(&self, all: &[Mapping]) -> Vec<Mapping> {
        let config = self.profile.as_ref().and_then(|_| self.config().ok());
        let profile = config
            .as_ref()
            .zip(self.profile.as_deref())
            .and_then(|(config, name)| config.profile(name));
        mappings::overlay(all, profile, self.context)
    }
    /// The keyboard takes a new mapping set (layer or profile change): a transition. Held
    /// keys are released, held pads and buttons wait for a fresh press.
    fn reload_keyboard(&mut self) -> Result<()> {
        self.layer_tap_press = None;
        self.button_combos.cancel_at(self.clock.now());
        self.discard_keys();
        self.refuse_control_socket("session is transitioning");
        self.refresh_xbox_status();
        if let Some(pad) = &mut self.gamepad {
            pad.cancel_pulls_and_gestures();
        }
        let all = self.with_gamepad(&self.run_mappings)?;
        // Unverified, `all` holds the Xbox layout only (ticket 40), so it may run.
        let resume = self.modes.wanted_run && !self.modes.suspended;
        let paused = self
            .output
            .as_mut()
            .map(|output| output.pause())
            .transpose();
        self.cancel_dictation();
        paused?;
        if let Some(output) = &mut self.output {
            output
                .keyboard
                .prepare_connection(&all, &self.detector.down, &mut false)?;
            if resume {
                output.keyboard.resume();
            }
        }
        // v7.9 ticket 104: the new set's hints on the next screen. A config that fails to
        // load keeps the old hints; any error the transition itself hit is returned above.
        if let Ok(config) = mappings::load_config(&self.path) {
            self.refresh_hints(&config);
        }
        Ok(())
    }
    /// v7.7 ticket 208: whether this run's own terminal is focused, from the focused window's
    /// title. A change is a transition: held keys are released, then modifier-only mappings
    /// are held back or let through.
    fn follow_own_focus(&mut self, title: Option<String>) -> Result<()> {
        let own = title.map(|title| title == self.own_title);
        // Only a change in what the keyboard holds back is a transition: going from "another
        // window" to "can't tell" (a title the extension can't report) changes nothing, and
        // released keys and paused output on every such flip.
        let before = self.own_focus.unwrap_or(self.modes.configuring());
        let pad = self.menu_pad_on();
        self.own_focus = own;
        self.menu_pad_follows(pad)?;
        if own.unwrap_or(self.modes.configuring()) == before {
            return Ok(());
        }
        self.release_all(ModeCause::MenuButtons)?;
        self.reload_keyboard()
    }
    /// The focused window's title; None when it can't be told (no extension method, the
    /// service, which has no terminal). Tests read their script's.
    fn focused_title(&mut self) -> Option<String> {
        #[cfg(test)]
        if let Some(play) = &self.script {
            return play.focus.clone();
        }
        self.original.as_ref()?;
        crate::actions::focused_title(crate::actions::gdbus_output).ok()
    }
    /// Follow the focused app (v7 ticket 12): its profile, or Default. Without the window
    /// extension the focused app is "unavailable" and Default applies.
    fn follow_focus(
        &mut self,
        config: &mappings::Config,
        answer: refresh::Answer<Option<String>>,
    ) -> Result<()> {
        let focused = match answer {
            Ok(app) => {
                self.focus_unavailable = false;
                app
            }
            Err(error) => {
                if !self.focus_unavailable && !config.profiles.is_empty() {
                    self.notice = format!("{error}; Default applies");
                }
                self.focus_unavailable = true;
                None
            }
        };
        let changed = focused != self.last_focus;
        self.last_focus = focused.clone();
        if changed && let Some(practice) = &mut self.practice {
            practice.before = None;
        }
        // A lock pins its profile whatever is focused; otherwise only a focus change moves.
        if config.lock.is_some() || changed {
            self.set_profile(config.choice(focused.as_deref()))?;
        }
        Ok(())
    }
    /// The Xbox-button gesture's actions (v7 ticket 13). Cycling while locked moves the lock.
    fn guide_action(&mut self, action: crate::gamepad::GuideAction) -> Result<()> {
        if self.modes.practicing() {
            self.practised("Xbox button: would change the profile or its lock".into());
            return Ok(());
        }
        // v7.9 ticket 31: the gesture took the press; a mapped tap, hold or double-tap still
        // deciding on it fires nothing.
        if let Some(guide) = crate::gamepad::guide() {
            self.taps.cut(guide);
        }
        let mut config = mappings::load_config(&self.path)?;
        match action {
            crate::gamepad::GuideAction::Cycle { forward } => {
                let next = config.cycle(self.profile.as_deref(), forward);
                if config.lock.is_some() {
                    config.lock = Some(lock_on(next.as_deref()));
                    mappings::save_config(&self.path, &config)?;
                }
                self.set_profile(next)?;
            }
            crate::gamepad::GuideAction::ToggleLock => {
                config.lock = match config.lock {
                    Some(_) => None,
                    None => Some(lock_on(self.profile.as_deref())),
                };
                mappings::save_config(&self.path, &config)?;
                self.notice = match &config.lock {
                    Some(_) => format!(
                        "Locked on {}: focus changes are ignored",
                        self.profile.as_deref().unwrap_or("Default")
                    ),
                    None => "Unlocked: profiles follow the focused app".into(),
                };
            }
        }
        Ok(())
    }
    /// The saved set for this context and profile becomes the running one: the keyboard and
    /// (v7 ticket 53) the Akai lights follow it. Held keys were released by the caller.
    fn take_saved_mappings(&mut self) -> Result<()> {
        let config = self.config()?;
        self.run_mappings = self.context_mappings(&config.mappings);
        if let Some(resolver) = &mut self.resolver
            && let Some(settings) = resolver.replace(&self.run_mappings)?
            && let Some(controller) = &mut self.controller
        {
            controller.set(settings)?;
        }
        self.practice_ready()?;
        self.reload_keyboard()
    }
    /// v7.9 ticket 15: single-use prompts were just sent, each to its target (one pad's send,
    /// or every prompt step of a step sequence, ticket 269). Each one's note (the agent, the
    /// time, the session id of the agent's latest hook event) is written into `done/notes/`,
    /// every assignment of them cleared in one config save, then the files move to `done/`
    /// last; any failure undoes all of it and changes nothing. The cleared controls leave the
    /// keyboard (a transition). The agent's reply is never read.
    fn use_up(&mut self, sent: &[(&str, &crate::actions::Target)]) -> Result<String> {
        let mut config = mappings::load_config(&self.path).map_err(stage(Stage::FileIo))?;
        let mut used: Vec<(&str, &crate::actions::Target)> = Vec::new();
        for &(file, target) in sent {
            if config.single_use.iter().any(|n| n == file) && used.iter().all(|(f, _)| *f != file) {
                used.push((file, target));
            }
        }
        if used.is_empty() {
            return Ok(String::new());
        }
        let old = config.clone();
        let dir = crate::actions::prompts_dir_for(&self.path).map_err(stage(Stage::FileIo))?;
        let (done, notes) = (dir.join(DONE), dir.join(DONE).join("notes"));
        // v9 ticket 83: a failure also removes the folders this made, if empty (`remove_dir`).
        let missing = |dir: &Path| (!dir.exists()).then(|| dir.to_path_buf());
        let (new_done, new_history) = (
            [&notes, &done].map(|d| missing(d)),
            missing(&mappings::history_dir(&self.path)),
        );
        std::fs::create_dir_all(&notes).map_err(stage(Stage::FileIo))?;
        #[cfg(test)]
        let state = (self.lookup_home.as_ref())
            .map_or_else(crate::status::state_dir, |h| Ok(h.join("run")));
        #[cfg(not(test))]
        let state = crate::status::state_dir();
        let state = state.ok();
        // (file, its name in Done, its note), in the order sent.
        let mut moves: Vec<(&str, String, PathBuf)> = Vec::new();
        let forget = |moves: &[(&str, String, PathBuf)]| {
            for (_, _, note) in moves {
                let _ = std::fs::remove_file(note);
            }
            for made in new_done.iter().flatten() {
                let _ = std::fs::remove_dir(made);
            }
        };
        for &(file, target) in &used {
            // An earlier prompt of the same name may be in Done: this one gets -2, -3, ….
            let mut name = file.to_owned();
            for n in 2.. {
                let taken = moves.iter().any(|(_, m, _)| *m == name);
                if !taken && !done.join(&name).exists() && !notes.join(&name).exists() {
                    break;
                }
                name = format!("{file}-{n}");
            }
            let (agent, session) = match target {
                crate::actions::Target::Agent(agent) => {
                    // Review of ticket 268: by the agent's host, so an old tmux session of the
                    // same name never stands in for an Orca agent's.
                    let orca = (config.agents.iter())
                        .any(|a| a.name == *agent && a.host.backend().workspaces);
                    let session = state.as_deref().and_then(|d| match orca {
                        true => {
                            let (pane, _) = self.agents.orca_places.get(agent)?.live()?;
                            crate::status::orca_last_session_in(d, &pane.pane, &pane.kind)
                        }
                        false => crate::status::last_session_in(d, agent).map(|(id, _)| id),
                    });
                    (agent.clone(), session)
                }
                focused => (focused.description(), None),
            };
            let note = format!(
                "Prompt: {file}\nSent to: {agent}\nSent at: {}\nSession: {}\n\nResult (yours to write):\n",
                sent_at(),
                session
                    .as_deref()
                    .unwrap_or("none (no hook event gave one)")
            );
            let note_file = notes.join(&name);
            if let Err(error) = crate::actions::write_atomic(&note_file, &note) {
                forget(&moves);
                return Err(stage(Stage::FileIo)(error));
            }
            moves.push((file, name, note_file));
        }
        let names = |a: &crate::actions::Action| {
            (a.prompt_files().iter()).any(|f| used.iter().any(|(u, _)| u == f))
        };
        let cleared = mappings::uses_of(&config, None, &names).len();
        // Review of ticket 270: a use-up undone leaves no undo step for what never happened.
        let history = mappings::history(&self.path);
        let unrecord = || {
            for (entry, _) in mappings::history(&self.path) {
                if history.iter().all(|(kept, _)| *kept != entry) {
                    let _ = std::fs::remove_file(entry);
                }
            }
            if let Some(made) = &new_history {
                let _ = std::fs::remove_dir(made);
            }
        };
        config
            .single_use
            .retain(|n| used.iter().all(|(u, _)| u != n));
        // v9 ticket 26: it leaves its category too, so a restored one is in Saved prompts.
        for (_, prompts) in &mut config.prompt_categories {
            prompts.retain(|p| used.iter().all(|(u, _)| u != p));
        }
        let saved = mappings::clear_uses(&mut config, &names)
            .map_err(stage(Stage::Validation))
            .and_then(|()| {
                mappings::save_config(&self.path, &config).map_err(stage(Stage::ConfigSave))
            });
        if let Err(error) = saved {
            forget(&moves);
            return Err(format!("stays where it was: {error}").into());
        }
        for (i, (file, name, _)) in moves.iter().enumerate() {
            if let Err(error) = std::fs::rename(dir.join(file), done.join(name)) {
                // Review: a file that can't come back is named, never reported as unchanged.
                let stuck = (moves[..i].iter())
                    .filter(|(file, name, _)| {
                        std::fs::rename(done.join(name), dir.join(file)).is_err()
                    })
                    .map(|(file, name, _)| format!("{file} (still in Done as {name})"))
                    .collect::<Vec<_>>();
                forget(&moves);
                let back = mappings::save_config(&self.path, &old);
                if back.is_ok() {
                    // ponytail: a full history (10) already dropped its oldest step for this
                    // save; that step isn't brought back.
                    unrecord();
                }
                if !stuck.is_empty() {
                    return Err(format!(
                        "file I/O: {file} couldn't move to Done ({error}), and {} couldn't be moved back",
                        stuck.join(", ")
                    )
                    .into());
                }
                return Err(match back {
                    Ok(()) => format!("stays where it was: file I/O: {file}: {error}").into(),
                    Err(undo) => format!(
                        "file I/O: {file} couldn't move to Done ({error}), and config save: the {cleared} cleared assignment(s) couldn't be put back ({undo})"
                    )
                    .into(),
                });
            }
        }
        // Review of tickets 15 and 269: a saved prompt sequence that lost a prompt goes on
        // from where each place was, never from its first prompt again (no replay).
        for (name, steps) in &old.sequences {
            if let Some((_, now)) = config.sequences.iter().find(|(n, _)| n == name)
                && now != steps
            {
                self.positions.carry(steps, now, &names);
            }
        }
        // The cleared controls leave the keyboard; held keys go first. Other queued sends
        // aren't cancelled (`release_all` would).
        let applied = match &mut self.output {
            Some(output) => output.clear().map_err(stage(Stage::KeyboardOutput)),
            None => Ok(()),
        }
        .and_then(|()| {
            self.take_saved_mappings()
                .map_err(stage(Stage::KeyboardOutput))
        });
        let names = moves.iter().map(|(_, n, _)| n.as_str()).collect::<Vec<_>>();
        let moved = format!(
            "moved to Prompts › Done as {}, {cleared} assignment(s) cleared",
            names.join(", ")
        );
        match applied {
            Ok(()) => Ok(format!("; single use: {moved}")),
            Err(error) => Err(format!("{moved}, but {error}").into()),
        }
    }
    fn set_profile(&mut self, profile: Option<String>) -> Result<()> {
        if self.profile == profile {
            return Ok(());
        }
        self.release_unjournaled()?;
        self.profile = profile;
        self.take_saved_mappings()?;
        self.error.clear(); // v7 ticket 103: a switch replaces an old error
        self.notice = format!("Profile: {}", self.profile.as_deref().unwrap_or("Default"));
        Ok(())
    }
    fn open_gamepad(&mut self) {
        match crate::gamepad::Pad::open() {
            Ok(pad) => {
                self.use_gamepad(pad);
                self.open_button_light();
            }
            Err(error) => {
                self.notice = error.to_string();
                self.xbox_notice = self.notice.clone();
            }
        }
    }
    /// A controller opened (v7.9 ticket 57: or a test's stand-in): this program's tuning
    /// (ticket 10: its own mouse stick), the saved gestures and hard triggers.
    fn use_gamepad(&mut self, mut pad: crate::gamepad::Pad) {
        if let Ok(config) = mappings::load_config(&self.path) {
            pad.tuning = config.tuning_in(self.xbox_program);
            pad.set_gestures(&config.mappings);
            pad.set_hard_triggers(&self.xbox_layout_in(&config));
        }
        if let Some(name) = pad.first_os_name() {
            self.notice = format!("Xbox controller ready: {name}");
            self.xbox_notice = self.notice.clone();
        }
        self.refresh.link.forget(); // it was asked of the one before
        self.xbox_link = link_text(&pad.details());
        #[cfg(test)]
        {
            pad.time = self.clock.clone();
        }
        self.gamepad = Some(pad);
    }
    /// v7.8 ticket 72: a status notice (detecting the program, waiting to detect it) keeps the
    /// Xbox controller's notice in front while that notice is still showing; a notice set in
    /// between replaced it, so it isn't brought back.
    fn status_notice(&mut self, status: String) {
        if self.xbox_notice.is_empty() || !self.notice.contains(&self.xbox_notice) {
            self.xbox_notice.clear();
            self.notice = status;
        } else {
            self.notice = format!("{} · {status}", self.xbox_notice);
        }
    }
    /// The light exists only while a controller on xone is plugged in; unavailable is
    /// shown by `doctor` and Xbox tuning, not as a session error.
    fn open_button_light(&mut self) {
        self.lights.button_light = crate::gamepad::ButtonLight::reopen(
            self.lights.button_light.take(),
            std::path::Path::new(crate::gamepad::LEDS),
        );
        if self.lights.button_light.is_some() {
            self.lights.button_light_failed = false; // ticket 228: it works again
        }
    }
    /// v7 ticket 40: Run with no verified MIDI program (none connected, or not detected yet)
    /// still drives a connected Xbox controller, with the Xbox layout only, so MIDI pads
    /// can't fire. A program verified later suspends first (held keys released) and Run takes
    /// over with the full set. Only on the command list, as every resume.
    fn gamepad_only(&mut self, connected: bool) -> Result<()> {
        let idle = self.output.is_none() || self.modes.suspended;
        // v7.9 ticket 41: taken-over button devices run on their own as well.
        let keys = !self.button_devices.is_empty() || !self.picked_keys.is_empty();
        if !((connected || keys) && idle && self.modes.wanted_run && self.at_menu)
            || self.modes.context_verified
            || self.dictation.pending()
        {
            return Ok(());
        }
        self.refuse_control_socket("session is not running");
        // Unverified, this is the Xbox layout and the keys, never the pads (ticket 40).
        let layout = self.with_gamepad(&self.run_mappings)?;
        match &mut self.output {
            Some(output) => output.keyboard.replace(&layout)?,
            None => self.output = Some(crate::keyboard::Output::new(&layout)?),
        }
        if let Some(pad) = &mut self.gamepad {
            self.button_combos.cancel_at(self.clock.now());
            pad.set_hard_triggers(&layout);
            pad.cancel_pulls_and_gestures();
        }
        if let Some(output) = &mut self.output {
            output.keyboard.resume();
        }
        self.modes.else_because(ModeCause::WithoutProgram);
        self.modes.suspended = false;
        // v7.7 ticket 265: keep why the pads wait (e.g. ticket 253's recovery hint), once.
        const ALONE: &str = "No verified MIDI program: the Xbox controller runs on its own; pads wait for their program.";
        const KEYS: &str = "No verified MIDI program: picked keys and button devices run on their own; pads wait for their program.";
        let alone = if connected { ALONE } else { KEYS };
        let why = self
            .notice
            .split(alone)
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        self.notice = if why.is_empty() {
            alone.into()
        } else {
            format!("{why} {alone}")
        };
        Ok(())
    }
    /// Whether button devices and picked keys are controls now. An unverified Akai keeps its
    /// mappings inactive, but other devices can run.
    fn keys_run(&self) -> bool {
        self.modes.wanted_run
            && !self.dictation.pending()
            && !self.modes.detecting()
            && !self.modes.configuring()
            && (self.decides_presses() || (self.at_menu && !self.modes.context_verified))
    }

    /// A transition drops whatever key was pressed before it.
    fn discard_keys(&mut self) {
        self.button_devices.discard();
        if let Some(caught) = &mut self.picked.borrow_mut().caught {
            // An error or a closed socket shows again at the next poll.
            let _ = caught.drain();
        }
    }

    /// v7.9 ticket 333: gives the picked keys back to the desktop, releasing what they hold.
    fn give_keys_back(&mut self) -> Result<()> {
        let caught = self.picked.borrow_mut().let_go();
        if caught {
            self.release_all(ModeCause::ButtonDevices)?;
        }
        Ok(())
    }

    /// v7.9 ticket 333: while running, the window extension catches the picked keys and their
    /// presses run like a button device's. A refused or lost catch never pauses the session:
    /// the keys type as usual, the notice says why, and it is tried again every two seconds
    /// (the screen lock turns the extension off and on).
    fn poll_keyboard_keys(&mut self) -> Result<()> {
        // The running keyboard's keys: one another program just saved waits for the reload that
        // gives it its mapping.
        let keys = (self.output.as_ref()).map_or_else(Vec::new, |output| {
            mappings::picked_keys_of(output.keyboard.controls())
        });
        if !self.keys_run() || keys.is_empty() {
            self.catch_at = None;
            self.catch_said.clear();
            return self.give_keys_back();
        }
        // Lost while VibeConsole pressed a key: only what the picked keys hold is let go, so the
        // press goes on.
        let lost = self.picked.borrow_mut().take_lost();
        if let Some(lost) = lost {
            self.catch_at = Some(Instant::now() + lost.wait);
            let slot = vibeconsole_core::button_devices::KEYBOARD;
            return self.fire_keys(lost.down.into_iter().map(|code| (slot, code, false)));
        }
        let other = {
            let picked = self.picked.borrow();
            picked.caught.is_some() && !picked.is_for(&keys)
        };
        if other {
            self.give_keys_back()?;
            self.catch_at = None;
        }
        // v9 ticket 117: whatever the output presses gets past the catch.
        if let Some(output) = (self.output.as_mut()).filter(|o| o.give_back.is_none()) {
            let picked = std::rc::Rc::clone(&self.picked);
            output.give_back = Some(Box::new(move |keys| picked.borrow_mut().give_back(keys)));
        }
        if self.picked.borrow().caught.is_none() {
            if (self.catch_at).is_some_and(|at| Instant::now() < at) {
                return Ok(());
            }
            let started = Instant::now();
            let caught = (self.picked.borrow_mut().catch)(&keys);
            self.catch_at = Some(Instant::now() + crate::keyboard_keys::next_try(started));
            let said = match caught {
                Ok(caught) => {
                    let names = (caught.refused.iter())
                        .map(|&key| vibeconsole_core::button_devices::key_name(key))
                        .collect::<Vec<_>>();
                    self.picked.borrow_mut().caught = Some(caught);
                    match names.is_empty() {
                        true => String::new(),
                        false => format!(
                            "Keyboard keys: {} unavailable: another desktop shortcut has it.",
                            names.join(", ")
                        ),
                    }
                }
                Err(error) => format!("Keyboard keys: unavailable: {error}. They type as usual."),
            };
            if said != self.catch_said {
                if !said.is_empty() || self.notice == self.catch_said {
                    self.notice.clone_from(&said); // caught again: what it said is over
                }
                self.catch_said = said;
            }
            return Ok(());
        }
        let drained = {
            let mut picked = self.picked.borrow_mut();
            let output = self.output.as_ref();
            // Refused: the catch is lost, which the next poll sees; the next try says why.
            let _ = picked.catch_again(|key| output.is_some_and(|o| o.keyboard.holds(key)));
            (picked.caught.as_mut()).map_or(Ok(Some(Vec::new())), |caught| caught.drain())
        };
        match drained {
            Ok(Some(keys)) => {
                let slot = vibeconsole_core::button_devices::KEYBOARD;
                self.fire_keys(keys.into_iter().map(|(code, down)| (slot, code, down)))
            }
            Ok(None) => self.give_keys_back(),
            Err(error) => {
                self.give_keys_back()?;
                self.notice = format!("Keyboard keys: {error}");
                Ok(())
            }
        }
    }

    fn fire_keys(&mut self, keys: impl IntoIterator<Item = (u8, u16, bool)>) -> Result<()> {
        for (slot, code, down) in keys {
            let key = Control::key(slot, code);
            let event = match down {
                true => Event::Press(key),
                false => Event::Release(key, crate::ReleaseType::ButtonUp),
            };
            let cleared = self.button_combos.cleared_at();
            self.key_event(event)?;
            if self.button_combos.cleared_at() != cleared {
                break; // a transition drops the rest of the batch
            }
        }
        Ok(())
    }

    fn poll_button_devices(&mut self) -> Result<()> {
        if !self.keys_run() || self.approved_buttons.is_empty() {
            if !self.button_devices.is_empty() {
                let released = self.release_all(ModeCause::ButtonDevices);
                self.button_devices.clear();
                released?;
            }
            self.button_scan_at = None;
            return Ok(());
        }
        let mut owned = std::mem::take(&mut self.button_devices);
        let saved = self.approved_buttons.clone();
        let mut moved = false;
        let result = (|| -> Result<Vec<(u8, u16, bool)>> {
            let keys = owned.drain(&saved, || {
                moved = true;
                self.release_all(ModeCause::ButtonDevices)
            })?;
            if self
                .button_scan_at
                .is_none_or(|at| at.elapsed() >= Duration::from_millis(200))
            {
                self.button_scan_at = Some(Instant::now());
                let devices = (self.button_source)()?;
                // A topology change releases other mapped output before changing the grab.
                owned.sync(&saved, devices, || {
                    moved = true;
                    self.release_all(ModeCause::ButtonDevices)
                })?;
            }
            Ok(keys)
        })();
        if moved {
            owned.discard(); // what came before the transition never fires
        }
        self.button_devices = owned;
        match result {
            Err(error) => {
                self.pause(PauseCause::ButtonDeviceFailed)?;
                self.error = format!("button device: {error}");
            }
            Ok(keys) if !moved => self.fire_keys(keys)?,
            Ok(_) => {}
        }
        Ok(())
    }

    /// v7.9 ticket 41: a button-device key takes the Xbox buttons' path: a combo with another
    /// key on its device first, then its hold or double-tap.
    fn key_event(&mut self, event: Event) -> Result<()> {
        let now = self.clock.now();
        if self.passwords.takes(&event, now) {
            return Ok(());
        }
        if self.modes.detecting()
            || self.speed.is_some()
            || self.prompt_page
            || self.answer.is_some()
            || !self.decides_presses()
        {
            return self.handle_gestures(vec![(event, now)]);
        }
        let combos = match &event {
            Event::Press(_) => (self.config()?.mappings.into_iter())
                .filter(|m| m.context == mappings::Context::Buttons)
                .map(|m| m.control)
                .filter(|&control| crate::gamepad::combo_buttons(control).is_some())
                .collect(),
            _ => Vec::new(),
        };
        // shortcut: without an Xbox controller the combo time is the default, not the saved
        // one; read the saved tuning here if a key-only setup needs another time.
        let events = (self.button_combos).event(event, now, self.combo_time(), &combos);
        self.handle_gestures(events)
    }

    /// v7.9 ticket 41: takes over the added button devices until one key is pressed and let
    /// go, then gives them back. Esc here, losing focus or 45 seconds cancels.
    fn learn_device_key(&mut self) -> Result<Option<Control>> {
        let saved = self.approved_buttons.clone();
        let mut owned = vibeconsole_core::button_devices::Owned::default();
        let devices = (self.button_source)()?;
        owned.sync(&saved, devices, || {
            self.release_all(ModeCause::ButtonDevices)
        })?;
        if owned.is_empty() {
            choose(
                self,
                "No added button device is connected with its keys up.",
                &strings(&["Back"]),
            )?;
            return Ok(None);
        }
        self.draw(
            "Learn a numpad or button key\nPress a key on an added button device. Esc cancels.",
        )?;
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut pressed = None;
        while Instant::now() < deadline && !owned.is_empty() {
            if self.key()? == Some(Key::Escape) || self.terminal_focus == Some(false) {
                return Ok(None);
            }
            for (slot, code, down) in owned.drain(&saved, || Ok(()))? {
                let key = Control::key(slot, code);
                match pressed {
                    None if down => pressed = Some(key),
                    // Given back only once it is up, so its release never reaches the desktop.
                    Some(first) if first == key && !down => return Ok(Some(key)),
                    _ => {}
                }
            }
        }
        Ok(None)
    }

    /// v7.9 ticket 333: reads the user's own keyboard until one key is pressed and let go.
    /// Nothing is grabbed or caught here. Esc, losing focus or 45 seconds cancels.
    fn pick_keyboard_key(&mut self) -> Result<Option<u16>> {
        let mut boards = vibeconsole_core::button_devices::Keyboards::new((self.button_source)()?)?;
        self.draw(
            "Learn a key on your keyboard\nPress the key. While VibeConsole runs, that key alone does only what you map;\nwith Ctrl, Shift, Alt or Super it types as usual. Esc cancels.",
        )?;
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut pressed = None;
        while Instant::now() < deadline {
            // The typed character also reaches this terminal: read and dropped here.
            if self.key()? == Some(Key::Escape) || self.terminal_focus == Some(false) {
                return Ok(None);
            }
            for (code, down) in boards.poll()? {
                match pressed {
                    None if down => pressed = Some(code),
                    Some(first) if first == code && !down => return Ok(Some(code)),
                    _ => {}
                }
            }
        }
        Ok(None)
    }

    fn add_button_device(&mut self, path: &Path) -> Result<()> {
        use vibeconsole_core::button_devices::{Enrollment, LIMIT, Selection};
        let mut config = mappings::load_config(path)?;
        if config.button_devices.len() >= LIMIT {
            return not_saved(
                self,
                &format!("at most {LIMIT} button devices; remove one first"),
            );
        }
        let selected = self.detecting(Page::ButtonDevice, |ui| {
            let mut setup = Enrollment::new((ui.button_source)()?)?;
            let mut title = format!(
                "Press a key on the USB or Bluetooth button input to add.\nEsc on a keyboard or B on a gamepad cancels.\n\n{}",
                setup.available().collect::<Vec<_>>().join("\n")
            );
            ui.draw(&title)?;
            let deadline = Instant::now() + Duration::from_secs(45);
            while Instant::now() < deadline {
                if ui.key()? == Some(Key::Escape) || ui.terminal_focus == Some(false) {
                    return Ok(None);
                }
                match setup.poll(&config.button_devices)? {
                    Selection::Waiting => {}
                    Selection::Cancelled => return Ok(None),
                    Selection::Picked(name) => {
                        if ui.size().0 < 40 || ui.size().1 < 16 {
                            return Err("the terminal is too small to display the selected device".into());
                        }
                        title = format!("Add {name}?\nPress Enter on a different physical keyboard or A on a gamepad. Esc or B cancels.");
                        ui.draw(&title)?;
                        setup.clear_pending()?;
                    }
                    Selection::Refused(reason) => ui.draw(&format!("{title}\n{reason}"))?,
                    Selection::Confirmed(id) => {
                        // Global input can identify the hardware but cannot prove the wizard has focus.
                        let focused = ui.focused_title().map(|title| title == ui.own_title)
                            .or(ui.terminal_focus);
                        if focused != Some(true) {
                            return Err("cannot confirm button device ownership without terminal focus".into());
                        }
                        return Ok(Some(id));
                    }
                }
            }
            Err("button device selection timed out".into())
        });
        // The same physical presses were also delivered by the desktop to this tty.
        if self.original.is_some() {
            self.drop_typed();
        }
        if let Some(id) = selected? {
            let name = id.name.clone();
            config.button_devices.push(id);
            mappings::save_config(path, &config).map_err(stage(Stage::FileIo))?;
            self.approved_buttons = config.button_devices;
            self.notice = format!("Added {name}. Takeover waits until its keys are released.");
        }
        Ok(())
    }

    fn remove_button_device(&mut self, path: &Path) -> Result<()> {
        let mut config = mappings::load_config(path)?;
        if config.button_devices.is_empty() {
            choose(
                self,
                "No button devices have been added.",
                &strings(&["Back"]),
            )?;
            return Ok(());
        }
        let connected = (self.button_source)()?;
        let mut labels = config
            .button_devices
            .iter()
            .map(|id| {
                format!(
                    "{} · {}",
                    id.label(),
                    if self.button_devices.contains(id) {
                        "taken over"
                    } else {
                        if connected.iter().any(|d| d.matches(id)) {
                            "available to the desktop"
                        } else {
                            "disconnected or unreadable"
                        }
                    }
                )
            })
            .collect::<Vec<_>>();
        labels.push("Back".into());
        if let Some(i) = choose(self, "Remove which button device?", &labels)?
            && i < config.button_devices.len()
        {
            let id = mappings::remove_button_device(&mut config, i);
            mappings::save_config(path, &config).map_err(stage(Stage::FileIo))?;
            self.approved_buttons = config.button_devices;
            let released = self.release_all(ModeCause::ButtonDevices);
            self.button_devices.remove(&id);
            self.button_scan_at = None;
            released?;
            // Later devices' keys moved down a place: the keyboard takes the saved set.
            if self.output.is_some() {
                self.reload_keyboard()?;
            }
            self.notice = format!(
                "Removed {}. Its keys are available to the desktop when connected.",
                id.name
            );
        }
        Ok(())
    }

    /// Plugging or unplugging a controller is a transition: held keys are released, queued
    /// buttons dropped, and the next fresh press fires.
    fn gamepad_transition(&mut self, notice: String) -> Result<()> {
        self.end_answer("")?; // v7.9 ticket 36: plugging or unplugging leaves answer mode
        self.layer_key = None; // a held layer button waits for a fresh press
        self.set_layer(1)?;
        self.release_all(ModeCause::XboxController)?;
        if let Some(pad) = &mut self.gamepad {
            pad.drain();
        }
        // v7.8 ticket 97: Detect's Xbox row follows the controller (connected, gone, or on
        // another link); a stick test spanning the change ends and is never kept.
        if self.speed.is_some() {
            let xbox = self.speed_devices().xbox;
            if let Some(speed) = &mut self.speed {
                speed.xbox = xbox;
                speed.xbox_since = None;
            }
            if let Some(pad) = &mut self.gamepad {
                pad.reports = None;
            }
        }
        if self.xbox_learn.is_some() {
            self.xbox_learn = Some(XboxLearn::Waiting(self.clock.now()));
            self.last_press = None;
        }
        self.xbox_notice = notice.clone();
        self.notice = notice;
        Ok(())
    }

    fn refuse_control_socket(&mut self, reason: &'static str) {
        if let Some(server) = &mut self.control_socket {
            server.refuse(reason);
        }
    }

    fn control_unavailable(&self) -> Option<&'static str> {
        if self.stop.load(Ordering::Relaxed) {
            Some("session is stopping")
        } else if self.voice.is_some() {
            Some("listening window is active")
        } else if self.modes.suspended
            || self.modes.detecting()
            || (!self.modes.wanted_run && self.modes.pause_cause.is_some())
        {
            Some("session paused")
        } else if !(self.modes.wanted_run
            && self.output.as_ref().is_some_and(|o| o.keyboard.running()))
        {
            Some("session is not running")
        } else {
            None
        }
    }

    fn poll_control_socket(&mut self) {
        let Some(mut server) = self.control_socket.take() else {
            return;
        };
        if let Some(reason) = self.control_unavailable() {
            server.refuse(reason);
        } else {
            server.poll(|line, dir| self.control_request(line, dir));
            if let Some(reason) = self.control_unavailable() {
                server.refuse(reason);
            }
        }
        self.control_socket = Some(server);
    }

    fn control_request(&mut self, line: &str, dir: &Path) -> Result<String> {
        if let Some(reason) = self.control_unavailable() {
            return Err(reason.into());
        }
        if line.chars().any(char::is_control) {
            return Err("request contains control characters".into());
        }
        if line == "state" {
            let midi = if self.modes.context_verified {
                mappings::program_label(self.context)
            } else {
                "unverified".into()
            };
            return Ok(format!(
                "ok running | MIDI {midi} | Xbox Program {} layer {}",
                self.xbox_program, self.layer
            ));
        }
        if let Some(args) = line.strip_prefix("agent ") {
            let mut args = args.split_ascii_whitespace();
            let (Some(name), Some(state), None) = (args.next(), args.next(), args.next()) else {
                return Err("usage: agent <name> <state>".into());
            };
            let config = mappings::read_config(&self.path)?;
            crate::status::named_agent(&config.agents, name)?;
            // The socket line is an edge: its word becomes an `AgentState` here.
            let state = crate::status::reported(state).map_err(|e| format!("agent state: {e}"))?;
            crate::status::write_in(dir, name, state).map_err(|e| format!("agent state: {e}"))?;
        } else if let Some(name) = line.strip_prefix("press ") {
            self.press_from_socket(name)?;
        } else {
            return Err("expected state, agent <name> <state>, or press <control name>".into());
        }
        Ok("ok".into())
    }

    fn press_from_socket(&mut self, name: &str) -> Result<()> {
        use crate::actions::Action;
        let config = mappings::read_config(&self.path)?;
        let mut mapping = if let Some(name) = name.strip_prefix("xbox:") {
            self.xbox_layout_in(&config).into_iter().find(|m| {
                m.control
                    .label()
                    .strip_prefix("Xbox ")
                    .is_some_and(|label| label.eq_ignore_ascii_case(name))
            })
        } else if let Some(slot) = name.strip_prefix("pad:") {
            let slot = slot
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=16).contains(n))
                .ok_or("pad name must be pad:1 through pad:16")?;
            let (_, program) = self
                .program()
                .filter(|_| !self.modes.akai_owned())
                .ok_or("no verified Akai program is active")?;
            let control = mappings::pad_controls(&program)[slot - 1];
            self.run_mappings
                .iter()
                .find(|m| Some(m.control) == control && m.input == mappings::Input::Pad)
                .cloned()
        } else {
            return Err("unknown control name: use xbox:<name> or pad:<1–16>".into());
        }
        .ok_or("no active assignment for that control")?;

        // Use the checked action for the whole tap, including saved sequences that can be edited.
        if let Action::SavedSequence(name) = &mapping.action {
            let steps =
                mappings::saved_sequence(&config, name).ok_or("saved sequence is unavailable")?;
            mapping.action = Action::PromptSequence(steps.to_vec());
        }
        if mapping.risky || socket_risky(&mapping.action) {
            return Err("risky assignment requires physical input".into());
        }
        if mapping.action == Action::Nothing {
            return Err("control has no action assigned".into());
        }
        // v7.9 ticket 33: a tap can't hold Flow's shortcut while someone speaks.
        if matches!(
            mapping.action,
            Action::HoldToTalk | Action::OpenWhisprAssistant | Action::TellAgent { .. }
        ) {
            return Err("dictation needs a control held down, not a tap".into());
        }
        let control = mapping.control;
        let physical = Control {
            direction: 0,
            ..control
        };
        if self.detector.down.contains(&control)
            || self
                .gamepad
                .as_ref()
                .is_some_and(|p| p.down.contains(&physical))
        {
            return Err("control is already physically held".into());
        }
        self.output
            .as_ref()
            .ok_or("keyboard output: keyboard is unavailable")?
            .keyboard
            .can_tap_control(&mapping)?;
        self.count_press(control, Some(&mapping));
        self.pressed = Some((control, Instant::now()));
        let mut refused = false;
        let result = (|| -> Result<()> {
            for event in [
                Event::Press(control),
                Event::Release(control, crate::ReleaseType::ButtonUp),
            ] {
                let output =
                    (self.output.as_mut()).ok_or("keyboard output: keyboard is unavailable")?;
                if let Some((_, active)) = output.observe(event)? {
                    let done = self.act_as(control, active, Some(&mapping));
                    // v9 ticket 116: the caller is told; the release still follows, no pause.
                    if self.refused_by_flow(&done) {
                        refused = true;
                        continue;
                    }
                    done.map_err(|e| format!("action: {e}"))?;
                }
            }
            self.holds.release(control, Instant::now());
            Ok(())
        })();
        if let Err(error) = result {
            self.pause(PauseCause::ControlSocketFailed)?;
            self.error = format!("control socket: {error}");
            return Err(error);
        }
        if refused {
            return Err(crate::actions::FLOW_REOPENING.into());
        }
        Ok(())
    }
    /// Pad, key and button events into the keyboard and actions (MIDI and Xbox alike).
    fn handle_events(&mut self, events: Vec<Event>) -> Result<()> {
        for event in events {
            if self.voice_event(&event)? {
                if self.voice.is_none() {
                    break;
                }
                continue;
            }
            // v7.9 ticket 26: the menus' buttons while the screen has focus.
            if self.menu_pad(&event) {
                continue;
            }
            self.observe_light(Some(&event), Instant::now());
            self.last_event = crate::describe_event(&event, |control| self.name(control));
            // v7.9 ticket 32: Detect shows how hard a pad or key was hit.
            if let (Event::Press(c), Some((pressed, velocity))) = (&event, self.detector.velocity)
                && c.message == crate::Message::Note
                && (Control { direction: 0, ..*c }) == pressed
            {
                // v7.9 ticket 203: hard or soft, by the session's own test (as 1 Live's header),
                // right after the press: the line is cut to the width, so it shows at 50 columns.
                let level = self.hard_level;
                let kind = hit_kind(velocity, level);
                let hit = format!(" · hit {velocity}/127 · {kind} (hard press from {level})");
                let at = self.last_event.find(" | ").unwrap_or(self.last_event.len());
                self.last_event.insert_str(at, &hit);
            }
            if let Event::Press(pad) = &event {
                self.last_press = Some(*pad);
                self.pressed = Some((*pad, Instant::now())); // v7.7 ticket 160: the map's ◆
            }
            if self.modes.practicing() {
                self.practice_event(&event)?;
                continue;
            }
            // v7.9 ticket 07: on the prompt-writing page a press is the page's key or nothing;
            // nothing fires and nothing reaches the desktop.
            if self.prompt_page {
                if let Event::Press(control) = &event
                    && let Some(key) = self.page_key(*control)?
                {
                    self.pad_keys.push_back(key);
                }
                continue;
            }
            // v7.9 ticket 36: B held one second leaves answer mode (`quit_holds`) without
            // answering; let go sooner, it sends its key (Escape) then.
            if self.answer.is_some() {
                match &event {
                    Event::Press(pad) if *pad == ANSWER_LEAVE => {
                        self.holds.press(*pad, Instant::now())
                    }
                    Event::Release(pad, _)
                        if *pad == ANSWER_LEAVE && self.holds.release(*pad, Instant::now()) =>
                    {
                        if let Some(mapping) = self
                            .fired(*pad)?
                            .filter(|m| m.context == mappings::Context::Answer)
                            .filter(|m| m.action == crate::actions::Action::Shortcut)
                        {
                            if answer_key_risky(&mapping, self.answer_in_front()) {
                                self.notice =
                                    "B cannot send that key while it needs a one-second hold"
                                        .into();
                            } else {
                                self.answer_keys(*pad, &mapping.keys);
                            }
                        }
                    }
                    _ => {}
                }
            }
            // v7 ticket 21: hold-to-quit pads decide on release (tap) or at one second (quit).
            if let Event::Press(pad) | Event::Release(pad, _) = &event {
                let fired = self.fired(*pad)?;
                if let (Event::Press(_), Some(mapping)) = (&event, &fired) {
                    let firing =
                        self.output.is_some() && self.modes.wanted_run && !self.modes.suspended;
                    self.count_press(*pad, firing.then_some(mapping));
                } else if matches!(event, Event::Press(_)) {
                    self.count_press(*pad, None);
                }
                let quit = fired.and_then(|m| match m.action {
                    crate::actions::Action::AppToggleQuit(path) => Some(path),
                    _ => None,
                });
                if let Some(path) = quit {
                    let running =
                        self.output.is_some() && self.modes.wanted_run && !self.modes.suspended;
                    match event {
                        Event::Press(pad) if running => self.holds.press(pad, Instant::now()),
                        Event::Release(pad, _) if self.holds.release(pad, Instant::now()) => {
                            self.submit_quiet(crate::actions::Action::AppToggleQuit(path))
                        }
                        _ => {}
                    }
                    continue;
                }
            }
            // wispr-flow ticket 11: the keyboard still has the Dictation app's keys from before
            // another process changed it. A transition: this press drives neither app, the
            // next one the app selected now.
            if let Event::Press(pad) = &event
                && self.output.is_some()
                && self.modes.wanted_run
                && !self.modes.suspended
                && (self.fired(*pad)?)
                    .is_some_and(|m| m.action == crate::actions::Action::HoldToTalk)
                && self.talk_keys_stale(*pad)
            {
                self.reload_keyboard()?;
                self.notice = format!(
                    "{}: Hold to talk: the Dictation app changed; press again",
                    self.name(*pad)
                );
                continue;
            }
            // v7.9 ticket 33: Hold to talk with no shortcut recorded or Flow not running is
            // refused before the keyboard sees the press: nothing is held (its release is then
            // one whose press wasn't seen) and Flow isn't started.
            if let Event::Press(pad) = &event
                && self.output.is_some()
                && self.modes.wanted_run
                && !self.modes.suspended
                && (self.fired(*pad)?)
                    .is_some_and(|m| m.action == crate::actions::Action::HoldToTalk)
                && let Some(why) = self.talk_refused()
            {
                self.notice = format!("{}: Hold to talk: {why}", self.name(*pad));
                continue;
            }
            // v7 ticket 101: a prompt sequence is a trigger, so its release never reaches
            // `transition`; letting go here cancels a finished sequence's start-over hold.
            if let Event::Release(pad, _) | Event::UnmatchedRelease(pad) = &event {
                let sequence = self.fired(*pad)?.is_some_and(|m| {
                    matches!(
                        m.action,
                        crate::actions::Action::PromptSequence(_)
                            | crate::actions::Action::SavedSequence(_)
                            | crate::actions::Action::PressSequence(_)
                    )
                });
                if sequence {
                    self.holds.release(*pad, Instant::now());
                }
            }
            if let Some(output) = &mut self.output {
                match output.observe(event) {
                    Ok(Some((pad, active))) => {
                        if let Err(error) = self.act(pad, active) {
                            self.pause(PauseCause::ActionRejected)?;
                            self.error = format!("Action/feedback rejected: {error}; paused");
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.error = error.to_string();
                        self.output = None;
                        self.pause(PauseCause::KeyboardOutputFailed)?;
                        break;
                    }
                }
            }
            // v7 ticket 99: a hold-to-fire control let go early explains itself.
            if let Some(pad) = self
                .output
                .as_mut()
                .and_then(crate::keyboard::Output::take_early)
            {
                let fired = self.fired(pad)?;
                let what = fired
                    .as_ref()
                    .map(Mapping::action_label)
                    .unwrap_or_default();
                self.notice = match fired.is_some_and(|m| m.context == mappings::Context::Answer) {
                    // v7.9 ticket 36
                    true => format!(
                        "{}: hold 1 s to accept: the agent's app isn't known to be in front",
                        self.name(pad)
                    ),
                    false => format!("{}: hold 1 s to run {what}", self.name(pad)),
                };
            }
        }
        Ok(())
    }
    /// v7 ticket 115: switch the Xbox program: a transition (held keys released, the next
    /// press fires fresh); nothing is written to the controller.
    fn set_xbox_program(&mut self, program: u8) -> Result<()> {
        let program = program.clamp(1, mappings::XBOX_PROGRAMS);
        let config = mappings::load_config(&self.path);
        if self.xbox_program != program {
            // v7.9 ticket 10: the program's own mouse stick; one that stops or starts moving
            // the pointer drops its held directions and waits for the centre.
            if let (Some(pad), Ok(config)) = (self.gamepad.as_mut(), &config) {
                pad.set_tuning(config.tuning_in(program));
            }
            self.release_all(ModeCause::XboxProgram(program))?;
            self.answer = None; // v7.9 ticket 36
            self.xbox_program = program;
            self.reload_keyboard()?;
        }
        let name = config
            .map(|c| mappings::xbox_program_name(&c, self.xbox_program))
            .unwrap_or_default();
        self.notice = xbox_header(&name, self.xbox_program, "");
        Ok(())
    }
    /// Switch the Xbox program, then save it as the startup program. A config that can't be
    /// read or saved doesn't undo the switch: the controller keeps working, the notice says
    /// what wasn't saved, and the returned text is that problem (for a caller that sets its
    /// own notice afterwards).
    fn remember_xbox_program(&mut self, program: u8) -> Result<Option<String>> {
        self.set_xbox_program(program)?;
        let program = self.xbox_program;
        let saved = mappings::load_config(&self.path).and_then(|mut config| {
            if config.xbox_startup_program != program {
                config.xbox_startup_program = program;
                mappings::save_config(&self.path, &config)?;
            }
            Ok(())
        });
        Ok(saved.map_err(stage(Stage::ConfigSave)).err().map(|error| {
            let unsaved = format!("{error}; startup program not saved");
            self.notice = format!("{} · {unsaved}", self.notice);
            unsaved
        }))
    }
    /// v7.7 ticket 152: Devices' `/prog-select (Xbox)`: the 8 programs by name; picking one
    /// switches through [`Self::remember_xbox_program`] (a transition: held keys released).
    fn pick_xbox_program(&mut self) -> Result<()> {
        let config = mappings::load_config(&self.path)?;
        let names = (1..=mappings::XBOX_PROGRAMS)
            .map(|p| mappings::xbox_program_name(&config, p))
            .collect::<Vec<_>>();
        let at = usize::from(self.xbox_program.saturating_sub(1));
        let picked = self.menu_fires(Page::XboxProgSelect, false, |ui| {
            choose_at(ui, "/prog-select (Xbox): which Xbox program?", &names, at)
        })?;
        match picked {
            Some(at) => self.remember_xbox_program(u8::try_from(at + 1)?).map(drop),
            None => Ok(()),
        }
    }
    /// LB pressed or let go (v7 ticket 09): a transition. Held keys are released, held pads
    /// and buttons wait for a fresh press, and the keyboard gets the other layer (v7.9 ticket
    /// 11: 1–8).
    fn set_layer(&mut self, layer: u8) -> Result<()> {
        if self.layer == layer {
            return Ok(());
        }
        // v7.9 ticket 298: letting go of LB right after a layer-2 press cancelled the paste
        // it fired, and its single-use prompt was never used up. Held keys still go.
        self.release(false)?;
        self.answer = None; // v7.9 ticket 36: a layer change leaves answer mode
        self.layer = layer;
        self.reload_keyboard()?;
        self.refresh_xbox_status(); // v9 ticket 05: its rows at once, checking until sampled
        if self.passwords.asking() {
            return Ok(()); // v9 ticket 01: "enter your PIN" stays when its layer is let go
        }
        self.notice = match self.layer_key {
            Some(key) if layer > 1 => format!("Xbox layer {layer} ({} held)", layer_label(key.id)),
            _ => format!("Xbox layer {layer}"),
        };
        Ok(())
    }
    /// v7.9 ticket 11: a layer button pressed or let go: one layer at a time
    /// ([`crate::gamepad::layer_holder`]).
    fn layer_key_event(&mut self, control: Control) -> Result<()> {
        let Some(pad) = &self.gamepad else {
            return Ok(());
        };
        let held = pad.down.contains(&control);
        let serial = pad.press_serial;
        let holder =
            crate::gamepad::layer_holder(self.layer_key, control, held, &pad.tuning.layers);
        let layer = holder.and_then(|k| pad.layer_of(k)).unwrap_or(1);
        let was_holder = self.layer_key == Some(control);
        let arm = held
            && holder == Some(control)
            && !was_holder
            && self.decides_presses()
            && (self.output.is_some() || self.modes.practicing())
            && !self.modes.detecting()
            && self.speed.is_none()
            && !self.prompt_page
            && self.answer.is_none();
        let tap = !held && was_holder && self.layer_tap_press.take() == Some(serial);

        self.layer_key = holder;
        self.set_layer(layer)?;
        if arm {
            self.layer_tap_press = Some(serial);
        }
        if tap && self.fired(control)?.is_some() {
            self.handle_events(vec![
                Event::Press(control),
                Event::Release(control, crate::ReleaseType::ButtonUp),
            ])?;
        }
        Ok(())
    }
    /// The mouse stick moves the pointer while output runs (v7 ticket 22); paused, it never
    /// moves.
    fn move_pointer(&mut self) {
        let dt = self.pointer_at.elapsed().as_secs_f32().min(0.1);
        self.pointer_at = Instant::now();
        self.pointer_moving = false; // set again below only while it moves
        let Some(pad) = &self.gamepad else {
            return;
        };
        let stick = match pad.tuning.mouse {
            mappings::MouseStick::Off => return,
            mappings::MouseStick::Left => pad.analog.left,
            mappings::MouseStick::Right => pad.analog.right,
        };
        if !(self.output.is_some() && self.modes.wanted_run && !self.modes.suspended) {
            self.pointer_carry = (0.0, 0.0);
            return;
        }
        let step = crate::gamepad::pointer_step(stick, &pad.tuning, dt, &mut self.pointer_carry);
        self.pointer_moving = stick != Default::default(); // v7.7 ticket 225
        if step == (0, 0) {
            return;
        }
        if self.pointer.is_none() {
            match crate::gamepad::Pointer::new() {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(error) => {
                    self.error = error.to_string();
                    return;
                }
            }
        }
        if let Some(Err(error)) = self.pointer.as_mut().map(|p| p.move_by(step)) {
            self.error = format!("Pointer move failed: {error}");
            self.pointer = None;
        }
    }
    /// v7.9 ticket 36: the tmux agents waiting on the user, a decision before input, the
    /// longest wait first.
    fn waiting_agents(&self) -> Vec<(String, String, AgentState, mappings::Host)> {
        let now = Instant::now();
        let mut waiting = self
            .agents
            .states
            .iter()
            .enumerate()
            .filter_map(|(i, (name, window, state))| {
                let host = self
                    .agents
                    .places
                    .get(i)
                    .map_or(mappings::Host::Tmux, |p| p.0);
                (state.asks() && host.backend().answers)
                    .then(|| (name.clone(), window.clone(), *state, host))
            })
            .collect::<Vec<_>>();
        waiting.sort_by_key(|(name, _, state, _)| {
            let since = (self.agents.since.get(name))
                .filter(|(s, _)| s == state)
                .map_or(now, |(_, at)| *at);
            (*state != AgentState::NeedsDecision, since)
        });
        waiting
    }

    /// v7.9 ticket 263: the agents waiting where answer mode can't reach them, by host, e.g.
    /// "answering is unavailable on herdr (a, b) and app-server (c)"; None when none waits.
    fn waiting_elsewhere(&self) -> Option<String> {
        let elsewhere = mappings::Host::ALL
            .into_iter()
            .filter(|h| !h.backend().answers);
        let hosts = elsewhere.map(|host| {
            let names = (self.agents.states.iter().zip(&self.agents.places))
                .filter(|((_, _, state), (h, _))| *h == host && state.asks())
                .map(|((name, ..), _)| name.as_str())
                .collect::<Vec<_>>();
            (!names.is_empty()).then(|| format!("{} ({})", host.text(), names.join(", ")))
        });
        let hosts = hosts.flatten().collect::<Vec<_>>();
        (!hosts.is_empty()).then(|| format!("answering is unavailable on {}", hosts.join(" and ")))
    }
    /// v7.9 ticket 36: Answer the waiting agent: the one that needs the user most, or while
    /// answering, the next one waiting.
    fn answer_next(&mut self) -> Result<()> {
        let waiting = self.waiting_agents();
        let now = self.answer.as_ref().map(|a| a.agent.clone());
        let at = now
            .as_ref()
            .and_then(|now| waiting.iter().position(|(name, ..)| name == now));
        let next = match at {
            Some(at) if waiting.len() == 1 => {
                self.notice = format!(
                    "No other agent is waiting; still answering {}",
                    waiting[at].0
                );
                return Ok(());
            }
            Some(at) => waiting[(at + 1) % waiting.len()].clone(),
            None => match waiting.into_iter().next() {
                Some(first) => first,
                None => {
                    self.notice = self.waiting_elsewhere().map_or_else(
                        || "No agent is waiting".into(),
                        |elsewhere| format!("No tmux or Orca agent is waiting; {elsewhere}"),
                    );
                    return Ok(());
                }
            },
        };
        // v9 ticket 116: it needs the worker to show session `vibe`; refused before it half
        // starts.
        if next.3 == mappings::Host::Tmux && self.actions.flow_reopening() && !self.tmux_attached()
        {
            return self.no_flow_reopening();
        }
        self.answer_agent(next)?;
        Ok(())
    }
    /// Switch by exact terminal address, then enter the answer layer.
    fn answer_agent(
        &mut self,
        (agent, window, state, host): (String, String, AgentState, mappings::Host),
    ) -> Result<bool> {
        let target = match host {
            mappings::Host::Tmux => {
                let mut tmux = |args: &[&str]| {
                    Host::run(self, &[&["tmux"][..], args].concat()).map(|out| (true, out))
                };
                let id = crate::actions::vibe_window(&window, &mut tmux)
                    .ok()
                    .flatten();
                let Some(id) = id else {
                    self.notice = format!("tmux: agent {agent} isn't running (no window {window})");
                    return Ok(false);
                };
                // v7.9 ticket 261: keys go to the pane the agent's own hook ran in, so a window
                // the user split never gets them in its other pane. A lone pane needs no proof.
                let panes =
                    match Host::run(self, &["tmux", "list-panes", "-t", &id, "-F", "#{pane_id}"]) {
                        Ok(panes) => panes,
                        Err(error) => {
                            self.notice = format!("tmux: {error}");
                            return Ok(false);
                        }
                    };
                #[cfg(test)]
                let state = (self.lookup_home.as_ref())
                    .map_or_else(crate::status::state_dir, |h| Ok(h.join("run")));
                #[cfg(not(test))]
                let state = crate::status::state_dir();
                let kept = (state.ok()).and_then(|d| crate::status::agent_pane_in(&d, &agent));
                let panes = panes.lines().map(str::trim).collect::<Vec<_>>();
                let pane = match (kept, panes.as_slice()) {
                    (Some(kept), _) => panes.contains(&kept.as_str()).then_some(kept),
                    (None, [lone]) if lone.starts_with('%') => Some((*lone).to_owned()),
                    (None, _) => None,
                };
                let Some(pane) = pane else {
                    self.notice = format!(
                        "Answering {agent} is unavailable: its own pane in tmux window {window} can't be told"
                    );
                    return Ok(false);
                };
                let app = mappings::load_config(&self.path)?.tmux_app;
                self.release_all(ModeCause::AnswerMode)?;
                if let Err(error) = Host::run(self, &["tmux", "select-window", "-t", &id]) {
                    self.notice = format!("tmux: {error}");
                    return Ok(false);
                }
                let attached = self.tmux_attached();
                if !attached {
                    let show = crate::actions::Action::TmuxJump(window);
                    if let Err(error) = self.actions.submit_own(show) {
                        self.error = format!("tmux: session vibe not shown: {error}");
                    }
                }
                AnswerTarget::Tmux {
                    pane,
                    attached,
                    app,
                }
            }
            mappings::Host::Orca => {
                let Some(pane) = self
                    .agents
                    .orca_places
                    .get(&agent)
                    .and_then(OrcaPlace::live)
                    .map(|(pane, _)| pane.clone())
                else {
                    self.notice = self.no_orca_pane(&agent);
                    return Ok(false);
                };
                let worktree = format!("path:{}", pane.workspace);
                let handle = orca_answer_command(self, &["list", "--worktree", &worktree])
                    .and_then(|reply| {
                        crate::actions::orca_terminal_handle(
                            &reply,
                            &pane.kind,
                            &pane.workspace,
                            Some(&pane.pane),
                        )
                    });
                let handle = match handle {
                    Ok(handle) => handle,
                    Err(error) => {
                        self.notice =
                            format!("Orca terminal list: {}", stage(Stage::Process)(error));
                        return Ok(false);
                    }
                };
                self.release_all(ModeCause::AnswerMode)?;
                match orca_answer_command(self, &["switch", "--terminal", &handle]) {
                    Ok(reply) => AnswerTarget::Orca {
                        handle,
                        pane,
                        navigated: reply["result"]["navigated"] == true,
                    },
                    Err(error) => {
                        self.notice =
                            format!("Orca terminal switch: {}", stage(Stage::Process)(error));
                        return Ok(false);
                    }
                }
            }
            _ => {
                self.notice = format!("Answering {agent} is unavailable on {}", host.text());
                return Ok(false);
            }
        };
        self.refresh.tmux.restart(self.clock.now()); // asked for the target before
        self.answer = Some(Answering {
            agent: agent.clone(),
            target,
            in_front: false,
        });
        let in_front = self.answer_in_front();
        if let Some(answer) = &mut self.answer {
            answer.in_front = in_front;
        }
        self.reload_keyboard()?;
        let what = match state {
            AgentState::NeedsDecision => "needs a decision",
            _ => "needs input",
        };
        let accept = match in_front {
            true => "A accepts",
            false => "A held 1 s accepts",
        };
        self.notice = format!(
            "Answering {agent} ({what}): D-pad moves, {accept}, B cancels, X allows for the session, Y next; hold B 1 s to leave"
        );
        Ok(true)
    }
    /// The window extension must prove the agent's app is in front.
    fn answer_in_front(&self) -> bool {
        let known = !self.refresh.app.old(self.clock.now());
        known
            && self.answer.as_ref().is_some_and(|a| match &a.target {
                AnswerTarget::Tmux { attached, app, .. } => {
                    *attached && app.is_some() && self.last_focus == *app
                }
                AnswerTarget::Orca { navigated, .. } => {
                    *navigated
                        && crate::actions::orca_in_front(Ok(self.last_focus.clone()))
                            .unwrap_or(false)
                }
            })
    }

    fn answer_keys(&mut self, pad: Control, keys: &[String]) {
        let Some(answer) = self.answer.as_ref() else {
            return;
        };
        let result = match &answer.target {
            AnswerTarget::Tmux { pane, .. } => {
                let Some(key) = crate::actions::tmux_key(keys) else {
                    self.notice = format!(
                        "{}: {} is unavailable on tmux",
                        self.name(pad),
                        keys.join("+")
                    );
                    return;
                };
                let pane = pane.clone();
                Host::run(self, &["tmux", "send-keys", "-t", &pane, &key])
                    .map(drop)
                    .map_err(|e| format!("tmux: {e}"))
            }
            AnswerTarget::Orca { handle, pane, .. } => {
                if !self.orca_answer_pane_matches(&answer.agent, pane) {
                    self.notice = "Answer mode: the Orca pane changed".into();
                    return;
                }
                let Some(key) = orca_answer_key(keys) else {
                    self.notice = format!(
                        "{}: {} is unavailable on Orca",
                        self.name(pad),
                        keys.join("+")
                    );
                    return;
                };
                let handle = handle.clone();
                let mut args = vec!["send", "--terminal", &handle];
                if let Some(text) = key.as_deref() {
                    args.extend(["--text", text]);
                } else {
                    args.push("--enter");
                }
                orca_answer_command(self, &args)
                    .and_then(|reply| {
                        if reply["result"]["accepted"] == false {
                            return Err("input refused".into());
                        }
                        Ok(())
                    })
                    .map_err(|e| format!("Orca terminal send: {}", stage(Stage::Process)(e)))
            }
        };
        if let Err(error) = result {
            self.notice = error;
        }
    }

    fn orca_answer_pane_matches(&self, agent: &str, pane: &crate::status::OrcaSession) -> bool {
        self.agents
            .orca_places
            .get(agent)
            .and_then(OrcaPlace::live)
            .is_some_and(|(current, _)| {
                current.pane == pane.pane
                    && current.kind == pane.kind
                    && current.workspace == pane.workspace
            })
    }
    /// v7.9 ticket 36: the answered agent moved on: the next one waiting, or back to normal.
    /// Its app coming in front or leaving changes A (a transition).
    fn follow_answer(&mut self) -> Result<()> {
        let Some(answer) = &self.answer else {
            return Ok(());
        };
        if let AnswerTarget::Orca { pane, .. } = &answer.target
            && !self.orca_answer_pane_matches(&answer.agent, pane)
        {
            return self.end_answer("Answer mode ended: the Orca pane changed");
        }
        let waits = (self.agents.states.iter())
            .any(|(name, _, state)| *name == answer.agent && state.asks());
        if !waits {
            let waiting = self.waiting_agents();
            let none = waiting.is_empty();
            for next in waiting {
                if self.answer_agent(next)? {
                    return Ok(());
                }
            }
            let ended = match (none, self.waiting_elsewhere()) {
                (true, Some(elsewhere)) => format!("Answer mode ended: {elsewhere}"),
                (true, None) => "No agent waits any more: the controller is back".into(),
                (false, _) => {
                    "Answer mode ended: no waiting agent's terminal can be reached".into()
                }
            };
            self.end_answer(&ended)?;
            return Ok(());
        }
        // v9 ticket 135: it would end a dictation; afterwards, what that sends isn't cancelled.
        let in_front = self.answer_in_front();
        if self.voice.is_none() && self.answer.as_ref().is_some_and(|a| a.in_front != in_front) {
            self.release_but_dictated()?;
            if let Some(answer) = &mut self.answer {
                answer.in_front = in_front;
            }
            self.reload_keyboard()?;
        }
        Ok(())
    }
    /// v7.9 ticket 36: leave answer mode: a transition, then the layout it replaced.
    fn end_answer(&mut self, notice: &str) -> Result<()> {
        if self.answer.is_none() {
            return Ok(());
        }
        self.release_all(ModeCause::AnswerMode)?;
        self.answer = None;
        self.reload_keyboard()?;
        if !notice.is_empty() {
            self.notice = notice.into();
        }
        Ok(())
    }
    /// Holds that reached one second: hold-to-quit pads quit (v7 ticket 21); a finished
    /// prompt sequence starts over at step 1, sending nothing (ticket 88).
    fn quit_holds(&mut self) {
        for pad in self.holds.due(Instant::now()) {
            if self.modes.practicing() {
                if let Err(error) = self.practice_held(pad) {
                    self.error = error.to_string();
                }
                continue;
            }
            if pad == ANSWER_LEAVE && self.answer.is_some() {
                if let Err(error) = self.end_answer("Left answer mode (B held 1 s)") {
                    self.error = format!("Answer mode: {error}");
                }
                continue;
            }
            match self.fired(pad).ok().flatten().map(|m| m.action) {
                Some(crate::actions::Action::AppToggleQuit(path)) => {
                    self.submit_quiet(crate::actions::Action::AppQuit(path))
                }
                // v7.9 ticket 13: its prompt-sequence steps start over.
                Some(crate::actions::Action::Sequence(_)) => {
                    self.positions.restart_steps(pad);
                    self.notice = format!(
                        "{}: its prompt-sequence steps start over at their first prompt",
                        self.name(pad)
                    );
                }
                Some(
                    crate::actions::Action::PromptSequence(_)
                    | crate::actions::Action::SavedSequence(_)
                    | crate::actions::Action::PressSequence(_),
                ) => {
                    self.positions.restart(pad);
                    self.notice = format!("{}: sequence starts over at step 1", self.name(pad));
                }
                _ => {}
            }
        }
    }
    fn submit_quiet(&mut self, action: crate::actions::Action) {
        let submitted = self.actions.submit(action, None);
        if !self.refused_by_flow(&submitted)
            && let Err(error) = submitted
        {
            self.error = format!("Action rejected: {error}");
        }
    }
    fn open_input(&self) -> Result<midi::Input> {
        #[cfg(test)]
        if let Some(fail) = self.script.as_ref().and_then(|play| play.midi) {
            return Err(fail());
        }
        midi::Input::open_device(self.device.as_deref())
    }
    /// Settings -> MIDI device chose another device: its own context, nothing to verify,
    /// no feedback (v7 ticket 06).
    fn use_device(&mut self, config: &mappings::Config, current: &[Mapping]) -> Result<()> {
        let Some(name) = config.midi_active.clone() else {
            return Ok(());
        };
        let context = config
            .device_context(&name)
            .ok_or("the active MIDI device isn't listed")?;
        self.device = Some(name);
        self.context = context;
        self.idle = config.idle_for(context); // not Program 1's, which the start set
        self.modes.context_verified = true;
        self.follow_programs = false;
        self.feedback_allowed = false;
        self.run_mappings = self.context_mappings(current);
        Ok(())
    }
    /// A start that wants to run another device runs it now, as Resume does: no program
    /// detection opens its input (found 15 Dec 2026: its pads stayed dead until Pause and
    /// Resume). A run it can't take pauses, naming its stage, as Flow's startup does.
    fn start_device(&mut self) -> Result<()> {
        if !self.modes.wanted_run || self.device.is_none() {
            return Ok(());
        }
        let mappings = self.run_mappings.clone();
        if let Err(error) = self.run(&mappings) {
            self.pause(PauseCause::MidiStartFailed)?;
            self.error = error.to_string();
        }
        Ok(())
    }

    fn controller(&mut self) -> Result<()> {
        crate::midi::akai_only(self.device.is_none())?;
        if self.input.is_none() {
            self.input = Some(self.open_input()?);
        }
        if self.controller.is_none() {
            self.controller = Some(if self.follow_programs {
                crate::feedback::Controller::start_follow(
                    self.input.as_mut().unwrap(),
                    self.context.slot().zip(self.program_snapshot),
                )?
            } else {
                crate::feedback::Controller::start_verified(
                    self.input.as_mut().unwrap(),
                    self.program_snapshot,
                )?
            });
        }
        Ok(())
    }

    fn program_connection(&mut self, why: ModeCause) -> Result<()> {
        self.suspend(why)?;
        self.retry = None;
        self.connecting = false;
        self.resolver = None;
        if let Some(mut controller) = self.controller.take() {
            let restored = controller.finish();
            self.input = None;
            if let Err(error) = restored {
                self.modes.context_verified = false;
                self.feedback_allowed = false;
                self.program_snapshot = None;
                return Err(error);
            }
        }
        if self.input.is_none() {
            self.input = Some(self.open_input()?);
        }
        self.reconnected = true;
        self.reset_input_lights();
        Ok(())
    }
    fn akai_program_names(&mut self) -> Result<Vec<String>> {
        midi::akai_only(self.device.is_none())?;
        if self.controller.is_some() {
            // The watcher owns SysEx. Use its names while keeping its input and snapshot.
            return Ok(self.program_names.clone());
        }
        let names = match &mut self.input {
            Some(input) => crate::feedback::names(input)?,
            None => crate::feedback::names(&mut self.open_input()?)?,
        };
        self.program_names.clone_from(&names);
        Ok(names)
    }

    fn select_program(&mut self, xbox_connected: bool, current: &[Mapping]) -> Result<()> {
        let was_running = self.modes.wanted_run;
        let xbox = if xbox_connected {
            let config = mappings::load_config(&self.path)?;
            (1..=mappings::XBOX_PROGRAMS)
                .map(|p| mappings::xbox_program_name(&config, p))
                .collect()
        } else {
            Vec::new()
        };
        let akai = match self.akai_program_names() {
            Ok(names) => names,
            Err(_) if !xbox.is_empty() => Vec::new(),
            Err(error) => return Err(error),
        };
        let at = if self.last_xbox && !xbox.is_empty() {
            Picked::Xbox(self.xbox_program)
        } else {
            Picked::Akai(self.context)
        };
        let picked = self.menu_fires(Page::ProgSelect, true, |ui| {
            program_select(ui, &akai, &xbox, at)
        })?;
        let xbox_notice = match picked {
            Some(Picked::Xbox(program)) => {
                let unsaved = self.remember_xbox_program(program)?;
                let name = &xbox[usize::from(program - 1)];
                Some(match unsaved {
                    Some(unsaved) => format!("Xbox · {name} · {unsaved}"),
                    None => format!("Xbox · {name}"),
                })
            }
            Some(Picked::Akai(context @ mappings::Context::Akai(slot))) => {
                let slot = slot.get();
                self.program_connection(ModeCause::Closed(Page::ProgSelect))?;
                self.modes.context_verified = false;
                self.feedback_allowed = false;
                let input = self
                    .input
                    .as_mut()
                    .ok_or("MIDI input: disconnected during program selection")?;
                let snapshot = crate::feedback::select(input, slot)?;
                // Bound draining even if the controller generates continuous arpeggiator traffic.
                for _ in 0..1024 {
                    if input.next()?.is_none() {
                        break;
                    }
                }
                if input.next()?.is_some() {
                    return Err(
                        "validation: continuous MIDI input during selection; stop input and select again"
                            .into(),
                    );
                }
                self.program_snapshot = Some(snapshot);
                self.context = context;
                self.modes.context_verified = true;
                self.because(ModeCause::ProgramChosen(context));
                self.notice.clear();
                self.feedback_allowed = true;
                self.idle = mappings::load_config(&self.path)?.idle_for(context);
                self.run_mappings = self.context_mappings(current);
                let all = self.with_gamepad(&self.run_mappings)?;
                if let Some(output) = &mut self.output {
                    output.keyboard.replace(&all)?;
                }
                self.reconnected = true;
                None
            }
            Some(Picked::Akai(_)) | None => None,
        };
        if self.modes.context_verified {
            if was_running {
                self.run_mode(&self.context_mappings(current), false)?;
            } else {
                self.selected_idle()?;
            }
        }
        if let Some(notice) = xbox_notice {
            self.notice = notice;
        }
        Ok(())
    }

    fn selected_idle(&mut self) -> Result<()> {
        if !self.feedback_enabled() {
            return Ok(());
        }
        self.controller()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            self.tick()?;
            if !self.modes.context_verified {
                return Err(stage(Stage::ControllerIo)(&self.error));
            }
            if let Some(baseline) = self.controller.as_ref().and_then(|c| c.baseline) {
                let mut resolver =
                    crate::feedback::Resolver::new(&self.run_mappings, baseline, self.idle)?;
                if let Some(settings) = resolver.clear()? {
                    self.controller
                        .as_mut()
                        .ok_or("controller I/O: Feedback unavailable")?
                        .set(settings)?;
                }
                self.resolver = Some(resolver);
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(
                    "controller I/O: Feedback baseline timed out; select program again".into(),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// The Akai's program names. v7.7 ticket 152: the Xbox has its own row
    /// (`/program-name (Xbox)`), so no device question.
    fn rename_program(&mut self) -> Result<()> {
        self.program_connection(ModeCause::Opened(Page::ProgramName))?;
        let names = crate::feedback::names(self.input.as_mut().ok_or("MIDI input: disconnected")?)?;
        self.program_names = names.clone();
        // v7 ticket 144: the Xbox fires while the names are chosen; the write below runs
        // with output suspended.
        let renamed = self.menu_fires(Page::ProgramName, true, |ui| {
            let Some(context) = choose_at(
                ui,
                "Rename stored program (current RAM stays unchanged)",
                &names,
                ui.context.slot().unwrap_or_default().into(),
            )?
            else {
                return Ok(None);
            };
            let Some(name) = program_name_prompt(ui, &names[context])? else {
                return Ok(None);
            };
            let sure = question(
                ui,
                &format!(
                    "Rename {} to {name:?}?\nOnly the stored name changes. Reselect via /prog-select to refresh current RAM.",
                    names[context]
                ),
                &strings(&["Cancel", "Rename"]),
            )? == Some(1);
            Ok(sure.then_some((context, name)))
        })?;
        if let Some((context, name)) = renamed {
            crate::feedback::rename(
                self.input.as_mut().ok_or("MIDI input: disconnected")?,
                context as u8 + 1,
                &name,
            )?;
            self.program_names[context] = format!("Program {} — {name}", context + 1);
            self.error = "Stored name readback verified; current RAM unchanged; power-cycle persistence unmeasured.".into();
        }
        Ok(())
    }

    fn feedback_trial(&mut self) -> Result<()> {
        self.menu_fires(Page::FeedbackCheck, true, Self::feedback_trial_screens)
    }
    fn feedback_trial_screens(&mut self) -> Result<()> {
        use crate::feedback::Settings;
        self.suspend(ModeCause::Opened(Page::FeedbackCheck))?;
        self.retry = None;
        self.connecting = false;
        self.resolver = None;
        if question(
            self,
            "Program 1 hardware check. Changes musical settings, not independent LEDs.\nSelect the trial's Program 1/current note-mode setup on the controller.\nProgram queries cannot establish physical program selection.",
            &strings(&["Cancel", "Use this intended Program 1 setup"]),
        )? != Some(1)
        {
            return Ok(());
        }
        self.error.clear();
        self.controller()?;
        let result = (|| {
            loop {
                self.draw(
                    "Reading original settings. No write until snapshot is validated. Esc cancels.",
                )?;
                if self.controller.as_ref().and_then(|c| c.baseline).is_some() {
                    break;
                }
                if self.controller.is_none() {
                    return Err(self.error.clone().into());
                }
                if self.key()? == Some(Key::Escape) {
                    return Ok(());
                }
            }
            let mut trial = Settings::default();
            let mut cursor = 0;
            loop {
                let baseline = self
                    .controller
                    .as_ref()
                    .ok_or_else(|| self.error.clone())?
                    .baseline
                    .unwrap();
                let Some(choice) = choose_at(
                    self,
                    &format!(
                        "Original: {baseline}\nUpdates are bounded and read back. Finish/Esc restores owned fields."
                    ),
                    &strings(&[
                        "Set absolute octave",
                        "Set tempo (enables arpeggiator)",
                        "Set arpeggiator",
                        "Alternate octave (V5 status-light gate probe)",
                        "Finish and restore",
                    ]),
                    cursor,
                )?
                else {
                    break;
                };
                cursor = choice;
                let settings = match choice {
                    0 => {
                        let values = (-4..=4)
                            .map(|v| format!("Absolute octave {v:+}"))
                            .collect::<Vec<_>>();
                        let Some(index) = choose_at(
                            self,
                            "Octave (-4..+4)",
                            &values,
                            (trial.octave.unwrap_or(baseline.octave) + 4) as usize,
                        )?
                        else {
                            continue;
                        };
                        Settings {
                            octave: Some(index as i8 - 4),
                            ..trial
                        }
                    }
                    1 => {
                        let Some(bpm) = number(
                            self,
                            "Tempo BPM (1..300), arpeggiator On",
                            trial.tempo.unwrap_or(baseline.tempo) as i32,
                            1,
                            300,
                        )?
                        else {
                            continue;
                        };
                        Settings {
                            tempo: Some(bpm as u16),
                            arp: Some(true),
                            ..trial
                        }
                    }
                    2 => {
                        let Some(index) = choose_at(
                            self,
                            "Arpeggiator",
                            &strings(&["Off", "On"]),
                            usize::from(trial.arp.unwrap_or(baseline.arp)),
                        )?
                        else {
                            continue;
                        };
                        Settings {
                            arp: Some(index == 1),
                            ..trial
                        }
                    }
                    3 => {
                        let Some(step) = number(self, "Alternate octave 0 ↔ this value", 1, -4, 4)?
                        else {
                            continue;
                        };
                        let Some(ms) = number(
                            self,
                            "Interval between changes (ms); runs 10 s",
                            1000,
                            100,
                            3000,
                        )?
                        else {
                            continue;
                        };
                        // Same bounded octave writes as above; Finish/Esc restores as usual.
                        let started = Instant::now();
                        let mut next = started;
                        let mut requests = 0;
                        while started.elapsed() < Duration::from_secs(10) {
                            if Instant::now() >= next {
                                requests += 1;
                                let octave = if requests % 2 == 1 { step as i8 } else { 0 };
                                trial = Settings {
                                    octave: Some(octave),
                                    ..trial
                                };
                                self.controller
                                    .as_mut()
                                    .ok_or_else(|| self.error.clone())?
                                    .set(trial)?;
                                next += Duration::from_millis(ms as u64);
                            }
                            let status = self
                                .controller
                                .as_ref()
                                .map_or(String::new(), |c| c.status.clone());
                            self.draw(&format!(
                                "Alternating octave 0 ↔ {step:+} every {ms} ms: {requests} requests in {:.1} s.\nCount the octave light changes; note any skipped or late ones. Esc stops.\nStatus: {status}",
                                started.elapsed().as_secs_f32()
                            ))?;
                            if self.key()? == Some(Key::Escape) {
                                break;
                            }
                        }
                        continue;
                    }
                    _ => break,
                };
                trial = settings;
                self.controller
                    .as_mut()
                    .ok_or_else(|| self.error.clone())?
                    .set(settings)?;
                choose(
                    self,
                    "Update requested; status shows transmission/read-back separately.\nObserve the indicators. Persistence across unplug/reboot remains unmeasured.",
                    &strings(&["Continue"]),
                )?;
            }
            Ok(())
        })();
        let restored = if let Some(mut controller) = self.controller.take() {
            controller.finish()
        } else {
            Err(self.error.clone().into())
        };
        self.input = None;
        self.reset_input_lights();
        self.reconnected = self.output.is_some();
        match restored {
            Ok(message) => {
                if self.stop.load(Ordering::Relaxed) {
                    crate::note(&message); // v8 ticket 203: the terminal may be gone
                }
                // v7 ticket 103: a restore result is a notice; a failed one is the Err below.
                self.error.clear();
                self.notice = message;
            }
            Err(error) => {
                self.error = error.to_string();
                return Err(error);
            }
        }
        result
    }

    fn abandon_program(&mut self, why: ModeCause) -> Result<()> {
        self.resolver = None;
        self.waiting.clear(); // v7.7 ticket 269: a new detection gives its own reason
        self.modes.program_changing();
        self.suspend(why)?; // release keys before joining any controller work
        self.modes.context_verified = false;
        self.feedback_allowed = false;
        self.program_snapshot = None;
        if let Some(mut controller) = self.controller.take() {
            controller.abandon()?;
        }
        self.input = None;
        self.reset_input_lights();
        self.reconnected = true;
        self.connecting = false;
        self.retry = None;
        self.follow_retry = Instant::now();
        Ok(())
    }

    fn follow_controller(&mut self) -> Result<()> {
        if !self.follow_programs {
            return Ok(());
        }
        let here = self.at_menu || self.modes.follows_programs();
        if here
            && self.controller.is_none()
            && Instant::now() >= self.follow_retry
            && let Err(error) = self.controller()
        {
            self.follow_retry = Instant::now() + Duration::from_secs(1);
            self.waiting = format!("Waiting to detect controller program: {error}");
            self.status_notice(self.waiting.clone());
            return Ok(());
        }
        let Some(controller) = &mut self.controller else {
            return Ok(());
        };
        controller.poll()?;
        let Some(observation) = controller.program.take() else {
            return Ok(());
        };
        if !here
            && !self.modes.context_verified
            && matches!(
                observation,
                crate::feedback::ProgramObservation::Detected { .. }
            )
        {
            // Initial detection can finish while a guidance dialog is open; adopt on return to Commands.
            // v7.8 ticket 52: its names are shown at once (an open program picker refreshes
            // them); only names: no program is adopted and nothing is sent.
            if let crate::feedback::ProgramObservation::Detected { names, .. } = &observation {
                self.program_names.clone_from(names);
            }
            controller.program = Some(observation);
            return Ok(());
        }
        self.observe_program(observation)
    }

    fn observe_program(&mut self, observation: crate::feedback::ProgramObservation) -> Result<()> {
        // v9 ticket 12: a program changed on the Akai in Configure is followed there.
        let here = self.at_menu || self.modes.follows_programs();
        match observation {
            crate::feedback::ProgramObservation::Changed => {
                self.abandon_program(ModeCause::ProgramChanged)?;
                self.notice = "Controller settings changed; detecting current program. Old holds/toggles cleared.".into();
                if !here {
                    return Err(
                        "controller I/O: Controller changed during operation; return to commands for detection"
                            .into(),
                    );
                }
            }
            crate::feedback::ProgramObservation::Detected {
                context,
                payload,
                names,
            } => {
                let context = context.map(mappings::Context::akai);
                self.program_names = names;
                if self.modes.context_verified
                    && context == Some(self.context)
                    && self.program_snapshot == Some(payload)
                {
                    return Ok(()); // worker restarted after an explicit selection/menu
                }
                if !here {
                    self.abandon_program(ModeCause::ProgramChanged)?;
                    return Err("controller I/O: Controller changed during operation; configuration interrupted; return to commands for detection".into());
                }
                self.resolver = None;
                self.suspend(ModeCause::ProgramDetected(context))?;
                let Some(context) = context else {
                    self.modes.program_detected();
                    self.modes.context_verified = false;
                    self.feedback_allowed = false;
                    self.program_snapshot = None;
                    // v7.7 ticket 253: say how to recover. A program picked on the Akai changes
                    // its RAM; the controller watch sees that and detects again (no replug).
                    self.notice = if self.original.is_none() {
                        "Current RAM matches no single stored program, so output stays inactive. To fix it: select Program 1 on the Akai (Prog Select), or unplug and replug it."
                    } else {
                        "Current RAM matches no single stored program, so output stays inactive. To fix it: select Program 1 on the Akai (Prog Select), or use /prog-select."
                    }.into();
                    self.waiting = self.notice.clone();
                    return Ok(());
                };
                self.context = context;
                self.program_snapshot = Some(payload);
                self.modes.context_verified = true;
                self.waiting.clear();
                self.feedback_allowed = true;
                self.error.clear();
                let config = self.config()?;
                self.idle = config.idle_for(context);
                let profile = self
                    .profile
                    .as_deref()
                    .and_then(|name| config.profile(name));
                self.run_mappings = mappings::overlay(&config.mappings, profile, context);
                // Piano safety confirmation still needs an explicit Run; never prompt recursively from draw/tick.
                let piano = self
                    .run_mappings
                    .iter()
                    .any(|m| m.input == mappings::Input::Piano);
                let service_piano = piano && self.original.is_none();
                // `/configure` and Practice only stay silent for one; Run asks after them.
                if piano && !service_piano && !self.modes.follows_programs() {
                    self.modes.wanted_run = false;
                    // v7.7 ticket 204: this pause names its cause too (suspend follows).
                    self.modes.pause_cause = Some(PauseCause::PianoNeedsRun);
                }
                // In a menu the next key read resumes output (`resume_configure`).
                self.modes.suspended = !self.modes.wanted_run || service_piano || !self.at_menu;
                let all = self.with_gamepad(&self.run_mappings)?;
                if self.output.is_none()
                    && self.modes.wanted_run
                    && !self.modes.suspended
                    && !all.is_empty()
                {
                    self.output = Some(crate::keyboard::Output::new(&all)?);
                }
                if let Some(output) = &mut self.output {
                    output.keyboard.replace(&all)?;
                }
                // Drop queued input collected before identifying this preset. Never replay it into new mappings.
                if let Some(input) = &self.input {
                    for _ in 0..1024 {
                        if input.next()?.is_none() {
                            break;
                        }
                    }
                    if input.next()?.is_some() {
                        return Err(
                            "validation: continuous MIDI input during detection; stop controls and retry"
                                .into(),
                        );
                    }
                }
                self.reset_input_lights();
                self.reconnected = true;
                self.modes.program_detected();
                if self.at_menu {
                    self.connecting = true;
                    self.prepare_connection()?;
                }
                self.practice_ready()?;
                self.notice = format!(
                    "Detected {} from current hardware.{}",
                    (context.slot())
                        .and_then(|slot| self.program_names.get(usize::from(slot)))
                        .cloned()
                        .unwrap_or_else(|| mappings::program_label(context)),
                    if self
                        .run_mappings
                        .iter()
                        .any(|m| m.input == mappings::Input::Piano)
                    {
                        if self.original.is_none() {
                            " Piano mappings inactive: interactive Run confirmation required."
                        } else {
                            " Piano mappings: confirm arpeggiator Off and intended octave through Run."
                        }
                    } else {
                        " Pads fire on their next press."
                    }
                );
            }
        }
        Ok(())
    }

    /// Finished actions: their status phase, Flow's state, and their text (v7 ticket 103: a
    /// result is a notice and clears an old error; a failure is the error).
    fn take_results(&mut self) {
        loop {
            let next = self.actions.notice();
            // v7.9 ticket 327: the knob lines a cancel overtook, before what came after them; a
            // newer line on the same knob settles it instead.
            for (id, ok) in self.actions.overtaken() {
                if let Some((control, agent, line, zone)) = self.overtaken_knob_lines.remove(&id)
                    && !self.knob_lines.contains_key(&control)
                {
                    if ok {
                        self.motion.sent(control, &agent, &line, zone);
                    } else {
                        self.motion.unsent(control, &agent, &line, zone);
                    }
                }
            }
            let Some((action, ok, notice, job)) = next else {
                break;
            };
            let own = job.is_some();
            // v7.9 ticket 320: a knob's latest line: a failure is unsent, a success sent.
            let knob = (self.knob_lines.iter()).find(|(_, (id, ..))| job == Some(*id));
            if let Some((&control, _)) = knob
                && let Some((_, agent, line, zone)) = self.knob_lines.remove(&control)
            {
                if ok {
                    self.motion.sent(control, &agent, &line, zone);
                } else {
                    self.motion.unsent(control, &agent, &line, zone);
                }
            }
            // v7.9 ticket 156: Go to's own job is no pad's.
            let done = self
                .status_mappings()
                .filter(|m| !own && m.action == action)
                .map(|m| m.control)
                .collect::<Vec<_>>();
            for control in done {
                let phase = if ok { Phase::Done } else { Phase::Failed };
                self.phases.insert(control, phase);
            }
            let notice: String = notice
                .chars()
                .filter(|c| !c.is_control())
                .take(2000)
                .collect();
            // v7.9 ticket 183: an agent knob's send (the session's own inline prompt) says the
            // line it typed, not the inline prompt's wording, which a sequence step keeps.
            let notice = match &action {
                crate::actions::Action::PromptOwn { file, text, .. } if own && ok => notice
                    .replacen(&format!("Prompt {file}"), text, 1)
                    .replace("; tmux attach -t vibe", "")
                    .replace(" (Edited in this sequence)", ""),
                crate::actions::Action::PromptOwn { text, .. } if own => {
                    format!("{text} not sent: {notice}")
                }
                _ => notice,
            };
            if action.flow() {
                let service = self.service();
                self.dictation.finished(ok, service, &notice);
                if !ok {
                    self.dictation.mark(Some(&notice));
                }
            }
            // v7.9 ticket 36: answer mode's own terminal on session vibe keeps "Answering …".
            if ok
                && own
                && self.answer.is_some()
                && matches!(action, crate::actions::Action::TmuxJump(_))
            {
                continue;
            }
            // v7 ticket 103: a result ("Restored …", "Launched …") is a notice and clears an
            // old error; only a failure is an error.
            if ok {
                self.error.clear();
                self.notice = notice;
            } else {
                self.error = notice;
            }
            // v7.9 ticket 15: a single-use prompt is used up by its first successful send;
            // ticket 269: so is each one a step sequence sent (its run: and next-prompt: steps
            // were expanded to these before it was sent).
            let sent = match (ok, &action) {
                (false, _) => Vec::new(),
                (true, crate::actions::Action::Sequence(steps)) => (steps.iter())
                    .filter_map(|step| match step {
                        crate::actions::Step::Do(prompt) => Some(prompt),
                        _ => None,
                    })
                    .collect(),
                (true, prompt) => vec![prompt],
            };
            let sent = (sent.into_iter())
                .filter_map(|action| match action {
                    crate::actions::Action::Prompt { file, target, .. } => {
                        Some((file.as_str(), target))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            if !sent.is_empty() {
                let files = sent.iter().map(|(f, _)| *f).collect::<Vec<_>>().join(", ");
                match self.use_up(&sent) {
                    Ok(moved) => self.notice.push_str(&moved),
                    Err(error) => self.error = format!("single-use prompt {files}: {error}"),
                }
            }
            // v7.9 ticket 143: Go to's Ensure agent step for an app-server agent is done; a
            // failed one (its error shown above) opens nothing.
            let ensured = match &action {
                crate::actions::Action::Sequence(steps) if own => match steps.as_slice() {
                    [crate::actions::Step::Agent(name)] => self.codex_go_to.take(name),
                    _ => None,
                },
                _ => None,
            };
            if let Some(name) = ensured
                && let Err(error) = ok.then(|| self.open_codex_terminal(&name)).transpose()
            {
                self.error = format!("go to agent {name}: {error}");
            }
        }
    }
    /// One Xbox change through the session's path: Detect's delay, the menus, View and Menu,
    /// the Xbox button, layer buttons, then tap, hold and double-tap (v7.9 ticket 27).
    fn xbox_change(&mut self, change: crate::gamepad::Change) -> Result<()> {
        if let crate::gamepad::Change::Event(event) | crate::gamepad::Change::TriggerAction(event) =
            &change
            && self.passwords.takes(event, self.clock.now())
        {
            // v9 ticket 01: a PIN press; View + Menu still pause.
            return match std::mem::take(&mut self.passwords.pause_asked) {
                true => self.combo_toggle(),
                false => Ok(()),
            };
        }
        // v7.8 ticket 26: on Detect, a button's delay from the kernel's stamp to now (a wrong
        // stamp shows as not measured).
        if let (Some(_), crate::gamepad::Change::Event(Event::Press(control))) =
            (&self.speed, &change)
            && let Some(stamp) =
                (self.gamepad.as_mut()).and_then(|p| p.button_reported_at.remove(control))
        {
            let delay = stamp.and_then(|stamp| {
                let us = self
                    .clock
                    .now()
                    .saturating_duration_since(stamp)
                    .as_micros();
                crate::speed::delay_ms(us as u64, 0)
            });
            self.speed_press(true, control.label(), delay);
        }
        if let crate::gamepad::Change::Event(event) | crate::gamepad::Change::TriggerAction(event) =
            &change
        {
            if self.voice_draining && self.voice.is_none() {
                self.voice_event(event)?;
                return Ok(());
            }
            self.xbox_used(event);
            // v7.9 ticket 26: with the screen in focus the D-pad, A, B, LB and RB are the
            // menus', before program picks and layers.
            if matches!(change, crate::gamepad::Change::Event(_)) && self.menu_pad(event) {
                return Ok(());
            }
            if self.xbox_learn.is_some() {
                let now = self.clock.now();
                let at = self.xbox_report_time(event, now);
                let window = Duration::from_millis(self.combo_time().into());
                if let (Some(learn), Some(pad)) = (&mut self.xbox_learn, &self.gamepad) {
                    learn.event(event, at, window, &pad.tuning.layers);
                }
                return self.handle_events(vec![event.clone()]);
            }
            // v7 ticket 115: View/Menu held + LB/LT/RB/RT picks an Xbox program; a tap of
            // View or Menu alone fires its own mapping on release.
            let program = if matches!(change, crate::gamepad::Change::Event(_)) {
                self.program_keys.event(event, self.clock.now())
            } else {
                crate::gamepad::ProgramStep::Pass
            };
            match program {
                crate::gamepad::ProgramStep::Pass => {}
                crate::gamepad::ProgramStep::Swallow => return Ok(()),
                crate::gamepad::ProgramStep::Select(program) if self.modes.practicing() => {
                    self.practised(format!("Would pick Xbox program {program}"));
                    return Ok(());
                }
                crate::gamepad::ProgramStep::Select(program) => {
                    self.remember_xbox_program(program)?;
                    return Ok(());
                }
                crate::gamepad::ProgramStep::TogglePause => {
                    self.combo_toggle()?;
                    return Ok(());
                }
                crate::gamepad::ProgramStep::Tap(control) => {
                    self.handle_events(vec![
                        Event::Press(control),
                        Event::Release(control, crate::ReleaseType::ButtonUp),
                    ])?;
                    return Ok(());
                }
            }
            if self.voice_event(event)? {
                return Ok(());
            }
            // v7.9 tickets 19, 31: an Xbox-button tap, hold or double-tap (this program,
            // layer and profile) takes its press; only a hold replaces the lock hold; Xbox +
            // D-pad still cycles (ticket 63). Detect and Learn pages only show: no gesture.
            let (mapped, lock) = match event {
                Event::Press(c) if crate::gamepad::is_guide(*c) => {
                    use crate::gamepad::{Press, with_press};
                    let hold = self.fired(with_press(*c, Press::Hold))?.is_some();
                    let other = self.fired(*c)?.is_some()
                        || self.fired(with_press(*c, Press::Double))?.is_some();
                    (hold || other, !hold)
                }
                _ => (false, true),
            };
            let (action, gesture) = if self.modes.detecting() || self.speed.is_some() {
                (None, false)
            } else {
                self.guide.event(event, self.clock.now(), mapped, lock)
            };
            if let Some(action) = action
                && let Err(error) = self.guide_action(action)
            {
                self.error = format!("Profile switch failed: {error}");
            }
            if gesture {
                return Ok(());
            }
        }
        match change {
            crate::gamepad::Change::Event(Event::Press(control) | Event::Release(control, _))
                if !self.modes.detecting()
                    && self.speed.is_none()
                    && self
                        .gamepad
                        .as_ref()
                        .is_some_and(|p| p.is_layer_key(control)) =>
            {
                self.layer_key_event(control)?;
            }
            crate::gamepad::Change::Event(
                Event::DuplicatePress(control) | Event::UnmatchedRelease(control),
            ) if !self.modes.detecting()
                && self.speed.is_none()
                && self
                    .gamepad
                    .as_ref()
                    .is_some_and(|p| p.is_layer_key(control)) => {}
            crate::gamepad::Change::Event(event) => self.xbox_gesture(event)?,
            crate::gamepad::Change::TriggerAction(event) => self.handle_events(vec![event])?,
            crate::gamepad::Change::Connected(name) => {
                self.refresh.link.forget();
                self.xbox_link.clear();
                self.ask_link();
                self.gamepad_transition(format!(
                    "Xbox controller connected: {name}; buttons fire on their next press"
                ))?;
                self.open_button_light();
            }
            crate::gamepad::Change::Disconnected(name) => {
                self.refresh.link.forget();
                self.gamepad_transition(format!(
                    "Xbox controller disconnected: {name}; held keys released"
                ))?;
                self.open_button_light();
            }
        }
        Ok(())
    }
    /// Give a mapped combo first use of its buttons, then decide any individual gestures.
    fn xbox_gesture(&mut self, event: Event) -> Result<()> {
        let now = self.clock.now();
        if self.modes.detecting()
            || self.speed.is_some()
            || self.prompt_page
            || self.answer.is_some()
            || !self.decides_presses()
        {
            return self.handle_gestures(vec![(event, now)]);
        }
        let combos = if matches!(&event, Event::Press(button) if crate::gamepad::takes_combo(*button))
        {
            self.xbox_layout()?
                .into_iter()
                .map(|m| m.control)
                .filter(|&control| crate::gamepad::combo_buttons(control).is_some())
                .collect()
        } else {
            Vec::new()
        };
        let at = self.xbox_report_time(&event, now);
        let events = self
            .button_combos
            .event(event, at, self.combo_time(), &combos);
        self.handle_gestures(events)
    }

    fn xbox_report_time(&mut self, event: &Event, now: Instant) -> Instant {
        // Compare report times even if the press and release edges were buffered.
        match event {
            Event::Press(button) | Event::Release(button, _)
                if crate::gamepad::takes_combo(*button) =>
            {
                self.gamepad
                    .as_mut()
                    .and_then(|pad| pad.button_reported_at.remove(button)?)
                    .unwrap_or(now)
            }
            _ => now,
        }
    }

    fn combo_time(&self) -> u16 {
        self.gamepad
            .as_ref()
            .map_or(mappings::DEFAULT_COMBO_MS, |p| p.tuning.combo_ms)
    }

    fn gesture_times(&self) -> (u16, u16) {
        self.gamepad
            .as_ref()
            .map_or(self.tap_times, |p| (p.tuning.hold_ms, p.tuning.double_ms))
    }

    fn handle_gestures(&mut self, events: Vec<(Event, Instant)>) -> Result<()> {
        let cleared_at = self.button_combos.cleared_at();
        let (hold, double) = self.gesture_times();
        for (event, at) in events {
            if let Event::Press(button) = &event
                && crate::gamepad::takes_combo(*button)
            {
                // Resolve an earlier tap against this press's original time. The combo
                // window may have kept the second press past the double-tap deadline.
                let expired = self
                    .taps
                    .tick(at, hold, double, |control| control != *button);
                self.handle_events(expired)?;
                if self.button_combos.cleared_at() != cleared_at {
                    break;
                }
            }
            let decided = self.gestures(event, at)?;
            self.handle_events(decided)?;
            if self.button_combos.cleared_at() != cleared_at {
                break; // an action transitioned, so the rest of the old batch is dropped
            }
        }
        Ok(())
    }

    /// A mapped hold or double-tap decides after the press. Detect and Learn see it as is.
    fn gestures(&mut self, event: Event, at: Instant) -> Result<Vec<Event>> {
        if self.voice.is_some() || self.modes.detecting() || self.speed.is_some() {
            return Ok(vec![event]);
        }
        let mapped = match &event {
            Event::Press(c) if crate::gamepad::takes_presses(crate::gamepad::decides_as(*c)) => {
                let press = |p| crate::gamepad::with_press(crate::gamepad::decides_as(*c), p);
                (
                    self.fired(press(crate::gamepad::Press::Hold))?.is_some(),
                    self.fired(press(crate::gamepad::Press::Double))?.is_some(),
                )
            }
            _ => (false, false),
        };
        // Ticket 28: with no controller, a pad's times are the saved ones, read once a press.
        if mapped != (false, false) && self.gamepad.is_none() {
            let tuning = mappings::load_config(&self.path)
                .map_err(stage(Stage::FileIo))?
                .tuning;
            self.tap_times = (tuning.hold_ms, tuning.double_ms);
        }
        Ok(self.taps.event(&event, at, |_| mapped))
    }
    /// A MIDI Program Change from the Akai: a transition (held keys released, a pad still
    /// deciding its tap, hold or double-tap dropped). Whether reading stops (followed programs
    /// are read again from the device).
    fn program_change(&mut self) -> Result<bool> {
        if self.follow_programs {
            self.abandon_program(ModeCause::ProgramChanged)?;
            return Ok(true);
        }
        self.resolver = None; // no idle update under an unverified preset transition
        self.suspend(ModeCause::ProgramChanged)?;
        self.modes.context_verified = false;
        self.feedback_allowed = false;
        self.program_snapshot = None;
        self.retry = None;
        self.connecting = false;
        if let Some(mut controller) = self.controller.take() {
            let restored = controller.abandon(); // never restore an old preset after an external switch
            self.input = None;
            self.reconnected = true;
            self.error = restored.unwrap_or_else(|e| e.to_string());
        }
        self.error = "Program Change observed: preset transition unverified; select matching /prog-select to continue; no release inferred.".into();
        Ok(false)
    }
    /// One MIDI message from the Akai once program changes are dealt with: knobs, the
    /// joystick and a pedal (ticket 272: a pedal through its tap, hold and double-tap), then a
    /// note (through its tap, hold and double-tap, ticket 28).
    fn midi_message(&mut self, message: [u8; 3]) -> Result<()> {
        if self.voice.is_some() || self.voice_draining {
            let [status, id, value] = message;
            if let Some(control) = self.voice.as_ref().map(|voice| voice.control)
                && control.message == crate::Message::Cc
                && status & 0xf0 == 0xb0
                && (status & 0x0f) + 1 == control.channel
                && id == control.id
                && value < 64
            {
                self.voice_event(&Event::Release(control, crate::ReleaseType::ButtonUp))?;
            } else if let Some(event) = self.note_event(message) {
                self.voice_event(&event)?;
            }
            return Ok(());
        }
        for dialed in self.motion.dial(message, self.clock.now()) {
            self.dialed(dialed);
        }
        let mut events = Vec::new();
        match self.motion.observe(message) {
            Ok(observed) => {
                for event in observed {
                    // What was decided before a failure still goes out (releases included).
                    match self.gestures(event, self.clock.now()) {
                        Ok(decided) => events.extend(decided),
                        Err(error) => {
                            self.handle_events(events)?;
                            return Err(error);
                        }
                    }
                }
            }
            Err(error) => {
                self.pause(PauseCause::KnobRejected)?;
                self.error = error.to_string();
            }
        }
        if let Some(event) = self.note_event(message) {
            if matches!(event, Event::Press(_)) {
                self.layer_tap_press = None;
            }
            self.akai_used(&event);
            events.extend(self.gestures(event, self.clock.now())?);
        }
        self.handle_events(events)
    }
    /// One MIDI message as the session reads it (v7.10 enhancement 18: recorded with
    /// `--record`, and where a replay feeds it back); true when reading stops (a followed
    /// program change).
    fn midi_in(&mut self, message: [u8; 3]) -> Result<bool> {
        if self.passwords.takes_midi(message, self.clock.now()) {
            return Ok(false); // v9 ticket 01: a PIN press
        }
        crate::replay::midi(message);
        if let Some(capture) = &mut self.capture {
            if capture.len() >= 4096 {
                return Err(
                    "validation: input capture limit reached; retry shorter movement".into(),
                );
            }
            capture.push(message);
        }
        self.last_event = format!(
            "MIDI {:02X} {:02X} {:02X} | type {:02X}, channel {}",
            message[0],
            message[1],
            message[2],
            message[0] & 0xf0,
            (message[0] & 15) + 1
        );
        self.observe_light(None, Instant::now());
        let channel = (message[0] & 15) + 1;
        if self.speed.is_some()
            && let Some(timing) = self.input.as_ref().and_then(midi::Input::timing)
        {
            if message[0] & 0xf0 == 0x90 && message[2] > 0 {
                let delay = crate::speed::delay_ms(timing.received.elapsed().as_micros() as u64, 0);
                let name = Control::from_note(channel, message[1])
                    .map_or_else(|| format!("Note #{}", message[1]), |c| self.name(c));
                self.speed_press(false, name, delay);
            } else {
                self.speed_knob(message, timing);
            }
        }
        match message[0] & 0xf0 {
            0xb0 => {
                self.cc_values.insert((channel, message[1]), message[2]);
            }
            0xe0 => self.bend = Some((channel, u16::from(message[1]) | u16::from(message[2]) << 7)),
            _ => {}
        }
        if message[0] & 0xf0 == 0xc0 && self.program_change()? {
            return Ok(true);
        }
        self.midi_message(message)?;
        Ok(false)
    }
    fn tick(&mut self) -> Result<()> {
        self.stop_if_crashed()?;
        if self.stop.load(Ordering::Relaxed) {
            let signal = match self.stopped_by.load(Ordering::Relaxed) as i32 {
                signal_hook::consts::SIGINT => "SIGINT (Ctrl+C)",
                signal_hook::consts::SIGTERM => "SIGTERM",
                signal_hook::consts::SIGHUP => "SIGHUP (terminal closed)",
                signal_hook::consts::SIGQUIT => "SIGQUIT",
                _ => "a stop request",
            };
            self.pause(PauseCause::Stopped(signal))?;
            // v7.7 ticket 226: held keys are released (above); then the journal gets the
            // pause and which signal stopped the run, once, before Drop's quit line.
            if self.drawn && !self.stop_journaled {
                self.stop_journaled = true;
                self.journal_status();
                self.journal(&format!(
                    "Terminal run | stopped by {signal} | held keys released"
                ));
            }
            return Err(STOPPED.into());
        }
        if !self.at_menu || self.tab != 7 {
            self.take_shortcut_clashes();
        }
        if let Err(error) = self.follow_controller() {
            self.abandon_program(ModeCause::ProgramWatchFailed)?;
            self.program_lost()?;
            self.follow_retry = Instant::now() + Duration::from_secs(1);
            self.error = error.to_string();
            if !self.at_menu {
                return Err(error);
            }
        }
        // v7.9 ticket 211: on Learn (a command, so the program watch waits for the command
        // list) only the lost input reopens, every second: nothing is written to the device;
        // the watch starts on it back at the command list.
        if self.modes.midi_lost
            && self.modes.detecting()
            && self.follow_programs
            && !self.at_menu
            && !self.midi_open()
            && Instant::now() >= self.follow_retry
        {
            self.follow_retry = Instant::now() + Duration::from_secs(1);
            match self.open_input() {
                Ok(input) => {
                    self.input = Some(input);
                    self.reset_input_lights();
                    self.port_missing_since = None;
                }
                // v7.9 ticket 210's rule: only an absent device is waited for (232: and a
                // replugged Akai's port, through a grace).
                Err(error) if self.waits_for_midi(&*error) => {
                    self.error = format!("Waiting for MIDI (retry every second): {error}");
                }
                Err(error) => {
                    self.pause(PauseCause::MidiReconnectFailed)?;
                    self.modes.midi_lost = false;
                    self.error = error.to_string();
                }
            }
        }
        if self.midi_open() && std::mem::take(&mut self.modes.midi_lost) {
            self.because(ModeCause::DeviceBack);
        }
        if let Err(error) = self.retry_connection() {
            self.pause(PauseCause::MidiReconnectFailed)?;
            self.retry = None;
            self.connecting = false;
            self.error = error.to_string();
        }
        self.hear_refresh()?;
        // v7.9 ticket 52: a save (any path) rebuilds the hints now, not at the next refresh;
        // tick runs before every draw, and drawing itself never reads the config.
        let saves = vibeconsole_core::config::saves(&self.path);
        if saves != self.seen_saves {
            self.seen_saves = saves;
            if let Ok(config) = mappings::load_config(&self.path) {
                self.approved_buttons.clone_from(&config.button_devices);
                self.picked_keys = mappings::picked_keys(&config);
                self.refresh_hints(&config);
            } else {
                self.approved_buttons.clear();
                self.picked_keys.clear();
            }
        }
        if self.status_at.elapsed() >= STATUS_EVERY {
            self.status_at = Instant::now();
            self.ask_refresh();
            self.refresh_agent_states();
            self.probe_status();
        }
        if let Err(error) = self.follow_answer() {
            self.end_answer("")?;
            self.error = format!("Answer mode: {error}");
        }
        if let Err(error) = self.status_lights() {
            self.pause(PauseCause::LightsFailed)?;
            self.error = format!("Status lights failed: {error}; paused");
        }
        // Prompt pastes and sequence shortcuts: the worker waits for each answer.
        for (keys, reply) in self.actions.tap_requests() {
            let _ = reply.send(self.tap(&keys).map_err(|e| e.to_string()));
        }
        self.password_tick();
        self.screen_lock_tick()?;
        self.take_results();
        // Resume only on the command list: a menu that suspended output must find it paused.
        // v7.7 ticket 241: the one automatic repair, once output has resumed. It goes through
        // the normal path: held keys released, output paused while it runs.
        if self.dictation.repair_due()
            && self.service()
            && self.at_menu
            && self.modes.wanted_run
            && !self.dictation.pending()
            && !self.actions.busy()
            && (self.dictation).repair_ready(
                self.clock.now(),
                self.output.as_ref().map(|o| o.node.as_path()),
            )
        {
            self.dictation.repair_starting();
            match self.start_flow() {
                Ok(()) if !self.dictation.pending() => {}
                Ok(()) => {
                    self.notice =
                        "Flow can't hear VibeConsole's keyboard: trying one Flow repair".into()
                }
                Err(error) => self.error = format!("Flow repair not started: {error}"),
            }
            self.dictation.repaired_automatically();
        }
        if self.dictation.resume_due() && self.at_menu && !self.actions.busy() {
            let rescue = self.dictation.take_resume();
            let mut notice = std::mem::take(&mut self.notice);
            if let Some(why) = rescue {
                notice = self.flow_rescued(&why);
            }
            match self.resume_from_tick(ModeCause::FlowReady, PauseCause::FlowResumeFailed)? {
                Ok(()) => self.notice = notice,
                Err(Resume::Refused(why)) => self.notice = format!("{notice} {why}."),
                Err(Resume::Failed(error)) => {
                    self.error = format!("Flow ready, but output stays paused: {error}")
                }
            }
        }
        // v7.9 ticket 25: View + Menu's resume, on the main screen as Flow's.
        if self.combo_resume && !self.dictation.pending() && self.at_menu && !self.actions.busy() {
            self.combo_resume = false;
            match self.resume_from_tick(ModeCause::ComboResumed, PauseCause::ComboResumeFailed)? {
                Ok(()) => self.notice = "Running again (View + Menu)".into(),
                Err(Resume::Refused(why)) => self.notice = format!("Still paused: {why}."),
                Err(Resume::Failed(error)) => {
                    self.error = format!("View + Menu: {error}; still paused")
                }
            }
        }
        // Keep draining while menus are open so held pads stay tracked during configuration.
        for _ in 0..1024 {
            let message = match self.next_midi() {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(error) => {
                    self.input_lost(error);
                    break;
                }
            };
            if self.midi_in(message)? {
                break;
            }
        }
        // Use the time before draining reports to settle gesture windows. A report that
        // arrives just after the drain can still be within the window on the next tick.
        let gamepad_polled_at = self.clock.now();
        // Xbox controllers (v7 ticket 07): buttons take the same path as MIDI events.
        while let Some(change) = self
            .gamepad
            .as_mut()
            .and_then(|pad| pad.poll(self.program_keys.held()))
        {
            self.xbox_change(change)?;
        }
        let connected = self
            .gamepad
            .as_ref()
            .is_some_and(|pad| !pad.connected().is_empty());
        if let Err(error) = self.gamepad_only(connected) {
            self.pause(PauseCause::XboxOnlyFailed)?;
            self.error = format!("Xbox-only run failed: {error}; paused");
        }
        self.quit_holds();
        self.move_pointer();
        self.show_lights();
        if let Some(action) = self.guide.tick(self.clock.now())
            && let Err(error) = self.guide_action(action)
        {
            self.error = format!("Profile lock failed: {error}");
        }
        if self.program_keys.tick(self.clock.now()) {
            self.combo_panic()?;
        }
        self.speak_changes();
        self.speak_next();
        // v7.9 ticket 27: holds reached and double-tap waits over. Ticket 28: without a
        // controller (an Akai pad deciding), the saved times.
        let (hold, double) = self.gesture_times();
        let solos = self
            .button_combos
            .tick(gamepad_polled_at, self.combo_time());
        self.handle_gestures(solos)?;
        let decided = self.taps.tick(gamepad_polled_at, hold, double, |button| {
            self.button_combos.deciding(button)
        });
        if !decided.is_empty() {
            self.handle_events(decided)?;
        }
        if self.voice.is_none() {
            for dialed in self.motion.settle(self.clock.now()) {
                self.dialed(dialed);
            }
        }
        let fired = self.output.as_mut().map(|output| output.fire_due());
        match fired {
            Some(Ok(fired)) => {
                for (pad, active) in fired {
                    if let Err(error) = self.act(pad, active) {
                        self.pause(PauseCause::ActionRejected)?;
                        self.error = format!("Action/feedback rejected: {error}; paused");
                    }
                }
            }
            Some(Err(error)) => {
                self.error = error.to_string();
                self.output = None;
                self.pause(PauseCause::KeyboardOutputFailed)?;
            }
            None => {}
        }
        if let Some(controller) = &mut self.controller
            && let Err(error) = controller.poll()
        {
            self.modes.context_verified = false;
            self.feedback_allowed = false;
            self.program_snapshot = None;
            self.resolver = None;
            self.program_lost()?;
            self.error = error.to_string();
            if let Some(mut controller) = self.controller.take() {
                match controller.finish() {
                    Ok(text) => self.error.push_str(&format!("; {text}")),
                    Err(error) => self.error.push_str(&format!("; {error}")),
                }
            }
            self.input = None;
            self.reconnected = self.output.is_some();
            self.resolver = None;
            self.retry = None;
            self.connecting = false;
            self.reset_input_lights();
        }
        if self.connecting
            && let Err(error) = self.prepare_connection()
        {
            self.pause(PauseCause::MidiConnectFailed)?;
            self.retry = None;
            self.connecting = false;
            self.error = format!("Connection remains paused: {error}");
        }
        self.poll_voice().or_else(|error| {
            self.pause(PauseCause::ListeningOutputFailed)?;
            self.error = error.to_string();
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
        self.voice_draining = false;
        self.poll_button_devices()?;
        self.poll_keyboard_keys()?;
        self.poll_control_socket();
        self.journal_mode();
        Ok(())
    }

    fn feedback_enabled(&self) -> bool {
        self.modes.context_verified
            && self.feedback_allowed
            && (self.idle.enabled() || self.run_mappings.iter().any(|m| m.feedback.enabled()))
    }
    fn run(&mut self, mappings: &[Mapping]) -> Result<()> {
        self.run_mode(mappings, true)
    }
    /// v7.9 ticket 173 (174): after a menu command, what this process saved (or loaded) is
    /// the session's list; another process's change isn't taken in, so resuming refuses it.
    fn follow_own_saves(&mut self, path: &Path, current: &mut Vec<Mapping>) -> Result<()> {
        if vibeconsole_core::config::saved_here(path) {
            let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
            *current = config.mappings;
            self.dictation.set_start_enabled(config.start_flow);
        }
        Ok(())
    }
    /// v7.9 ticket 205: Mappings › Reload from disk takes in a config another process
    /// changed. A transition: held keys are released first; the list, idle feedback and the
    /// Flow setting follow the file (the app profile is read from it); resuming goes through
    /// its usual checks. A config that doesn't load changes nothing.
    fn reload_config(&mut self, path: &Path, current: &mut Vec<Mapping>) -> Result<()> {
        self.suspend(ModeCause::Reloaded)?;
        let config = vibeconsole_core::config::reload(path).map_err(stage(Stage::FileIo))?;
        self.idle = config.idle_for(self.context);
        self.dictation.set_start_enabled(config.start_flow);
        *current = config.mappings;
        // Review of ticket 205: a reassigned pad must not keep its old action's status.
        self.phases.clear();
        self.probed.clear();
        self.run_mappings = self.context_mappings(current);
        self.notice = "Reloaded the saved configuration from disk.".into();
        Ok(())
    }
    /// Resuming runs only what is saved: `mappings` (and idle) must match the file.
    fn saved_unchanged(&self, mappings: &[Mapping]) -> Result<()> {
        let config = mappings::load_config(&self.path)?;
        if self.context_mappings(&config.mappings) != mappings
            || config.idle_for(self.context) != self.idle
        {
            return Err(
                "validation: saved configuration changed outside this session; reload before running (Mappings › Reload from disk)"
                    .into(),
            );
        }
        Ok(())
    }
    fn run_mode(&mut self, mappings: &[Mapping], confirm_feedback: bool) -> Result<()> {
        // v9 ticket 39: never behind the lock; the unlock resumes.
        if self.held_by_lock()? {
            return Ok(());
        }
        if self.dictation.pending() {
            return Err(
                "validation: Flow operation still pending; wait or /pause to cancel before resuming"
                    .into(),
            );
        }
        if !self.modes.context_verified {
            return Err(
                "validation: unverified program transition; select /prog-select before resuming"
                    .into(),
            );
        }
        self.saved_unchanged(mappings)?;
        self.suspend(self.modes.why_or_resumed())?;
        let feedback = self.idle.enabled() || mappings.iter().any(|m| m.feedback.enabled());
        if self.service()
            && ((self.context != mappings::Context::FIRST && self.device.is_none())
                || mappings.iter().any(|m| m.input != mappings::Input::Pad))
        {
            return Err("validation: background startup supports the confirmed original pad setup only; configure other contexts/controls interactively".into());
        }
        // v7.9 ticket 207: piano with musical feedback is refused at save and load only;
        // `saved_unchanged` above means this set and its idle are the saved ones.
        if mappings.iter().any(|m| m.input == mappings::Input::Piano) {
            // Review of ticket 207: a future path past the config check fails in tests.
            debug_assert!(!feedback, "piano with musical feedback reached Run");
            if question(
                self,
                "Piano mappings use emitted notes, not fixed physical positions.
Arpeggiator must be OFF. Transposing requires pausing and relearning.
Changing musical settings while running is unsupported.",
                &strings(&["Cancel", "Confirm arpeggiator OFF and intended octave"]),
            )? != Some(1)
            {
                return Ok(());
            }
        }
        if feedback && !self.feedback_allowed && confirm_feedback {
            return Err(
                "validation: Select /prog-select to verify hardware before enabling saved feedback"
                    .into(),
            );
        }
        if !feedback || !self.feedback_allowed {
            self.resolver = None;
            if !self.follow_programs
                && let Some(mut controller) = self.controller.take()
            {
                self.notice = controller.finish()?; // v7 ticket 103: a result, not an error
                self.input = None;
                self.reset_input_lights();
                self.reconnected = true;
            }
        }
        self.run_mappings = mappings.to_vec();
        self.refuse_control_socket("session paused");
        self.wants_run(self.modes.why_or_resumed());
        self.modes.suspended = false;
        let all = self.with_gamepad(mappings)?;
        if all.is_empty() && !self.feedback_enabled() {
            self.motion = crate::motion::Motion::default();
            self.retry = None;
            self.connecting = false;
            if let Some(output) = &mut self.output {
                output.keyboard.replace(&all)?;
                output.keyboard.resume();
            }
            return Ok(());
        }
        if self.output.is_none() {
            self.output = Some(crate::keyboard::Output::new(&all)?);
        }
        self.retry = Some(Instant::now());
        self.tick()
    }

    fn prepare_connection(&mut self) -> Result<()> {
        self.refuse_control_socket("session is transitioning");
        self.answer = None; // v7.9 ticket 36: a reconnect leaves answer mode
        self.cancel_dictation();
        let config = mappings::load_config(&self.path)?;
        if self.context_mappings(&config.mappings) != self.run_mappings
            || config.idle_for(self.context) != self.idle
        {
            return Err(
                "file I/O: saved configuration changed/invalid; paused until reloaded".into(),
            );
        }
        let xbox = self.xbox_layout_in(&config);
        if let Some(pad) = &mut self.gamepad {
            self.button_combos.cancel_at(self.clock.now());
            pad.set_hard_triggers(&xbox);
            pad.cancel_pulls_and_gestures();
        }
        let feedback = self.feedback_enabled();
        if feedback {
            let Some(baseline) = self.controller.as_ref().and_then(|c| c.baseline) else {
                return Ok(());
            };
            let mut resolver =
                crate::feedback::Resolver::new(&self.run_mappings, baseline, self.idle)?;
            if let Some(settings) = resolver.clear()? {
                self.controller.as_mut().unwrap().set(settings)?;
            }
            self.resolver = Some(resolver);
        } else {
            self.resolver = None;
        }
        let mut reconnected = false;
        let all = self.with_gamepad(&self.run_mappings)?;
        if let Some(output) = &mut self.output {
            reconnected = output.keyboard.prepare_connection(
                &all,
                &self.detector.down,
                &mut self.reconnected,
            )?;
            if self.modes.wanted_run && !self.modes.suspended && self.modes.context_verified {
                output.keyboard.resume();
            }
        }
        // v7.9 ticket 329: Resume keeps each knob's sent level; after `input_lost` (ticket
        // 297) the motion was reset, so a reconnected knob's next rest sends.
        self.motion.renew(&self.run_mappings)?;
        self.motion.resume();
        self.connecting = false;
        self.error = if !self.modes.context_verified {
            "Reconnected but preset/input calibration is unverified; select /prog-select and confirm the matching preset before resuming.".into()
        } else {
            String::new()
        };
        self.notice = if reconnected {
            "MIDI reconnected; pads fire on their next press. A pad held through the reconnect fires once pressed again.".into()
        } else {
            String::new()
        };
        Ok(())
    }

    /// The MIDI input failed while read (the device went away): held keys are released, the
    /// program is re-confirmed and a reconnect is scheduled. v7.9 ticket 211: while one is
    /// pending (`retry`, or the program watch reopening it), `midi_lost` lets Learn say so.
    fn input_lost(&mut self, error: Box<dyn std::error::Error>) {
        let resume = self.modes.wanted_run;
        self.modes.context_verified = false;
        self.feedback_allowed = false;
        self.program_snapshot = None;
        let cleanup = self.suspend(ModeCause::DeviceLost);
        self.modes.suspended = true;
        // v7.9 ticket 297: the device went away; whether the agent's level changed meanwhile
        // can't be known, so the knobs start fresh.
        self.motion = crate::motion::Motion::default();
        self.error = format!(
            "{error}{}; hardware restoration unavailable on disconnected device",
            cleanup
                .err()
                .map(|e| format!("; key release failed: {e}"))
                .unwrap_or_default()
        );
        if let Some(mut controller) = self.controller.take() {
            match controller.finish() {
                Ok(text) => self.error.push_str(&format!("; {text}")),
                Err(error) => self.error.push_str(&format!("; {error}")),
            }
        }
        self.resolver = None;
        self.input = None;
        self.reset_input_lights();
        self.last_press = None;
        if self.output.is_some() {
            self.modes.wanted_run = resume;
            self.reconnected = true;
            self.connecting = false;
            self.retry = if self.follow_programs {
                None
            } else {
                Some(Instant::now() + Duration::from_secs(1))
            };
        }
        self.follow_retry = Instant::now() + Duration::from_secs(1);
        self.modes.midi_lost = self.retry.is_some() || self.follow_programs;
    }
    /// Whether a MIDI input is open (tests: unless a script step took it away, ticket 211).
    fn midi_open(&self) -> bool {
        #[cfg(test)]
        if let Some(play) = &self.script {
            return !play.midi_gone;
        }
        self.input.is_some()
    }

    /// Whether a run waits for MIDI after this open failure, by its type: an absent device
    /// always (ticket 210); a connected Akai without its port yet (a replug, ticket 232) only
    /// for `PORT_GRACE` from the first such failure. Anything else pauses.
    fn waits_for_midi(&mut self, error: &(dyn std::error::Error + 'static)) -> bool {
        let now = self.now();
        let waits = match error {
            e if e.is::<midi::Absent>() => {
                self.port_missing_since = None;
                return true;
            }
            e if e.is::<midi::NoPort>() => {
                now.saturating_duration_since(*self.port_missing_since.get_or_insert(now))
                    < PORT_GRACE
            }
            _ => false,
        };
        if !waits {
            self.port_missing_since = None;
        }
        waits
    }

    fn retry_connection(&mut self) -> Result<()> {
        let Some(deadline) = self.retry else {
            return Ok(());
        };
        if Instant::now() < deadline {
            return Ok(());
        }
        let config = mappings::load_config(&self.path)?;
        if self.context_mappings(&config.mappings) != self.run_mappings
            || config.idle_for(self.context) != self.idle
        {
            return Err(
                "file I/O: saved configuration changed/invalid; paused until reloaded".into(),
            );
        }
        if self.input.is_none() {
            match self.open_input() {
                Ok(input) => {
                    self.input = Some(input);
                    self.reset_input_lights();
                    self.port_missing_since = None;
                }
                Err(error) => {
                    // v7.9 ticket 210: wait only for an absent device, by the error's type.
                    if !self.waits_for_midi(&*error) {
                        return Err(error);
                    }
                    self.error = format!("Waiting for MIDI (retry every second): {error}");
                    self.retry = Some(Instant::now() + Duration::from_secs(1));
                    return Ok(());
                }
            }
        }
        self.retry = None;
        let feedback = self.feedback_enabled();
        if feedback {
            self.controller()?;
        }
        self.connecting = true;
        Ok(())
    }

    fn learn_motion(&mut self, knob: bool) -> Result<Option<Learned>> {
        let relative = if knob {
            match choose(self, "Knob mode", &strings(&["Absolute", "Relative"]))? {
                Some(mode) => mode == 1,
                None => return Ok(None),
            }
        } else {
            false
        };
        if relative && self.program().is_none() {
            return Err("select a verified program before changing knob mode".into());
        }
        if self.input.is_none() && !self.scripted() {
            self.input = Some(self.open_input()?);
        }
        self.tick()?;
        self.last_press = None;
        let motion = |learned: Option<(Control, mappings::Input, String)>| {
            learned.map(|(control, input, label)| Learned::Motion(control, input, label))
        };
        let result = (|| -> Result<Option<Learned>> {
            loop {
                self.capture = Some(Vec::new());
                loop {
                    if self.modes.program_pending() {
                        match self.program_wait()? {
                            true => continue,
                            false => return Ok(None),
                        }
                    }
                    // v7 ticket 45: a pad, key or button pressed here goes to its own page.
                    if let Some(control) = self.last_press.take() {
                        return Ok(Some(Learned::Press(control)));
                    }
                    // v7.9 ticket 233: the lost Akai is named until it is back, as on Learn a
                    // pad (211); a movement from before it returns is never learned.
                    let waiting = self.reconnecting();
                    if waiting {
                        self.capture = Some(Vec::new());
                        let device = self.device.as_deref().unwrap_or("The Akai");
                        self.draw(&format!(
                            "{device} is disconnected; waiting for it to come back. Esc cancels."
                        ))?;
                    } else {
                        self.draw(&format!(
                            "{}\n{}\nEnter finishes observation; Esc cancels. Shortcuts remain paused.",
                            if knob {
                                if relative {
                                    "Turn ONE knob both ways to identify it."
                                } else {
                                    "Turn ONE knob slowly both ways to its stops, or press a pedal a few times."
                                }
                            } else {
                                "Move ONE joystick axis to BOTH endpoints, then let it center."
                            },
                            self.last_event
                        ))?;
                    }
                    // Asked again, not `waiting`: drawing can notice the loss (as on Learn a pad).
                    if self.input.is_none() && !self.reconnecting() && !self.scripted() {
                        return Err(self.error.clone().into());
                    }
                    match self.key()? {
                        Some(Key::Escape) => return Ok(None),
                        Some(Key::Enter) if !waiting && !self.reconnecting() => break,
                        _ => {}
                    }
                }
                let samples = self.capture.take().unwrap();
                if relative {
                    return self.learn_relative_knob(samples).map(motion);
                }
                // A rejected movement is not an operation failure: nothing changed, so offer a retry.
                match calibrate_motion(self, samples, knob) {
                    Err(error) => {
                        if question(
                            self,
                            &format!(
                                "Not saved: {error}\nNothing changed. Move the control again?"
                            ),
                            &strings(&["Retry", "Cancel"]),
                        )? != Some(0)
                        {
                            return Ok(None);
                        }
                    }
                    learned => return learned.map(motion),
                }
            }
        })();
        self.capture = None;
        result
    }

    fn learn_relative_knob(
        &mut self,
        samples: Vec<[u8; 3]>,
    ) -> Result<Option<(Control, mappings::Input, String)>> {
        let (context, payload) = self
            .program()
            .ok_or("select a verified program before changing knob mode")?;
        let slot = (context.slot()).ok_or("only an Akai program has knob modes to change")?;
        let (channel, cc) = relative_source(&samples)?;
        let knobs = (0..8)
            .filter(|k| payload[0x55 + 20 * k] == cc)
            .collect::<Vec<_>>();
        let [index] = knobs.as_slice() else {
            return Err("captured CC does not identify exactly one knob in this program".into());
        };
        let knob = *index as u8 + 1;
        let old_relative = payload[0x54 + 20 * index] == 1;
        if payload[0x54 + 20 * index] > 1 {
            return Err("unknown knob mode; no controller write attempted".into());
        }
        if question(
            self,
            &format!(
                "Switch {} Knob {knob} (CC {cc}) to Relative?",
                mappings::program_label(context)
            ),
            &strings(&["Cancel", "Switch and capture ticks"]),
        )? != Some(1)
        {
            return Ok(None);
        }
        self.program_connection(ModeCause::Opened(Page::Learn))?;
        let next = crate::feedback::set_knob_mode(
            self.input.as_mut().ok_or("MIDI input: disconnected")?,
            slot,
            knob,
            cc,
            true,
        )
        .inspect_err(|_| {
            self.modes.context_verified = false;
            self.feedback_allowed = false;
            self.program_snapshot = None;
        })?;
        self.program_snapshot = Some(next);
        while self
            .input
            .as_ref()
            .ok_or("MIDI input: disconnected")?
            .next()?
            .is_some()
        {}
        self.capture = Some(Vec::new());
        let learned = (|| -> Result<Option<(Control, mappings::Input, String)>> {
            loop {
                self.draw("Turn the same knob slowly and quickly in BOTH directions. Enter confirms capture; Esc restores its former mode.")?;
                match self.key()? {
                    Some(Key::Escape) => return Ok(None),
                    Some(Key::Enter) => break,
                    _ => {}
                }
            }
            let ticks = self.capture.take().unwrap();
            confirm_relative_ticks(&ticks, channel, cc)?;
            let Some(direction) = choose(
                self,
                "Physical direction for this assignment",
                &strings(&[
                    "Clockwise / positive ticks",
                    "Counterclockwise / negative ticks",
                ]),
            )?
            else {
                return Ok(None);
            };
            Ok(Some((
                Control {
                    message: crate::Message::Cc,
                    channel,
                    id: cc,
                    direction: if direction == 0 { 1 } else { -1 },
                },
                mappings::Input::RelativeKnob { step: 1 },
                format!(
                    "Knob {knob} {}",
                    if direction == 0 {
                        "increase"
                    } else {
                        "decrease"
                    }
                ),
            )))
        })();
        self.capture = None;
        if !matches!(learned, Ok(Some(_))) && !old_relative {
            let restored = (|| -> Result<_> {
                self.program_connection(ModeCause::Closed(Page::Learn))?;
                crate::feedback::set_knob_mode(
                    self.input.as_mut().ok_or("MIDI input: disconnected")?,
                    slot,
                    knob,
                    cc,
                    false,
                )
            })();
            match restored {
                Ok(payload) => self.program_snapshot = Some(payload),
                Err(error) => {
                    self.modes.context_verified = false;
                    self.feedback_allowed = false;
                    self.program_snapshot = None;
                    return Err(format!(
                        "relative capture ended; former knob mode restoration unverified: {error}"
                    )
                    .into());
                }
            }
        }
        learned
    }

    fn learn_note(&mut self, piano: bool, xbox: bool, title: &str) -> Result<Option<Control>> {
        if self.input.is_none() && !self.scripted() {
            match self.open_input() {
                Ok(input) => self.input = Some(input),
                // An Xbox button can still be learned without a MIDI device.
                Err(_) if self.gamepad.is_some() && !piano => {}
                Err(error) => return Err(error),
            }
        }
        self.tick()?;
        self.last_press = None;
        self.xbox_learn = xbox.then(|| XboxLearn::Waiting(self.clock.now()));
        let instructions = if xbox {
            "press then release one control, or press two buttons together and release both"
        } else {
            "press then release one control (or move a knob or the joystick)"
        };
        // v7 ticket 45: a knob or the joystick moved here goes to its own page.
        let (cc_before, bend_before) = (self.cc_values.clone(), self.bend);
        let mut learned = None;
        loop {
            if self.modes.program_pending() {
                learned = None;
                match self.program_wait()? {
                    true => continue,
                    false => return Ok(None),
                }
            }
            // v7.9 ticket 211: the lost device is named until it is back.
            if self.reconnecting() {
                let device = self.device.as_deref().unwrap_or("The Akai");
                let xbox = match self.gamepad {
                    Some(_) => "\nAn Xbox button can still be learned.",
                    None => "",
                };
                self.draw(&format!("{title}: {device} is disconnected; waiting for it to come back. Esc cancels.{xbox}"))?;
            } else {
                self.draw(&format!("{title}: {instructions}.\nTurn arpeggiator OFF for piano input; hold/release must be observed.\nCC/Program Change pad mode is unsupported. Esc cancels.\n{}", self.last_event))?;
            }
            // v7.9 ticket 211: a lost device with a reconnect pending is waited for.
            if self.input.is_none()
                && self.gamepad.is_none()
                && !self.reconnecting()
                && !self.scripted()
            {
                return Err(self.error.clone().into());
            }
            if xbox {
                learned = self.xbox_learn.and_then(XboxLearn::control).or_else(|| {
                    learned
                        .or_else(|| self.last_press.take())
                        .filter(|control| control.message != crate::Message::Button)
                });
            } else if learned.is_none() {
                learned = self.last_press.take();
            }
            if learned.is_none() {
                let moved = self
                    .cc_values
                    .iter()
                    .find(|(key, value)| cc_before.get(key) != Some(value))
                    .map(|((channel, id), _)| (*channel, *id, crate::Message::Cc))
                    .or_else(|| {
                        self.bend
                            .filter(|_| self.bend != bend_before)
                            .map(|(channel, _)| (channel, 0, crate::Message::Bend))
                    });
                if let Some((channel, id, message)) = moved {
                    return Ok(Some(Control {
                        channel,
                        id,
                        message,
                        direction: 0,
                    }));
                }
            }
            if let Some(control) = learned {
                // v7.9 ticket 32: a pad's hard press is the pad itself while it's down.
                let physical = if crate::gamepad::is_hard_trigger(control)
                    || control.message == crate::Message::Note
                {
                    Control {
                        direction: 0,
                        ..control
                    }
                } else {
                    control
                };
                let pair = crate::gamepad::combo_buttons(control);
                let held = self.detector.down.contains(&physical)
                    || self.gamepad.as_ref().is_some_and(|pad| {
                        pair.unwrap_or([physical; 2])
                            .iter()
                            .any(|button| pad.down.contains(button))
                    });
                if !held {
                    self.detected(Page::Learn)?; // v7 ticket 112: detection is over; a menu again
                    self.xbox_learn = None;
                    let name = mappings::control_name(
                        control,
                        piano.then_some(mappings::Input::Piano),
                        self.context,
                        self.program().as_ref(),
                    );
                    let review = if pair.is_some() {
                        format!(
                            "Observed Xbox combo: {}",
                            control.label().trim_start_matches("Xbox ")
                        )
                    } else {
                        format!(
                            "Observed press/release: {name} (channel {} {} {}).\nConfirm this control. Identical pad/piano messages cannot be separate assignments.",
                            control.channel,
                            control.message.text(),
                            control.id
                        )
                    };
                    if question(self, &review, &strings(&["Cancel", "Use observed control"]))?
                        == Some(1)
                    {
                        return Ok(Some(control));
                    }
                    return Ok(None);
                }
            }
            if self.key()? == Some(Key::Escape) {
                return Ok(None);
            }
        }
    }

    /// Now: the wall clock, or a scripted session's test clock (`test_now`, ticket 180).
    fn now(&mut self) -> Instant {
        #[cfg(test)]
        if self.script.is_some() {
            return *self.test_now.get_or_insert_with(Instant::now);
        }
        Instant::now()
    }

    /// Tests script the controller's events (`script`); then no real device is opened.
    fn scripted(&self) -> bool {
        #[cfg(test)]
        return self.script.is_some();
        #[cfg(not(test))]
        false
    }
    /// Never confirm an action whose menu cannot be displayed.
    fn displayable(&self, key: Option<Key>) -> Option<Key> {
        if (self.size().0 < 40 || self.size().1 < 16) && key != Some(Key::Escape) {
            None
        } else {
            key
        }
    }

    /// The next key, click or focus report within `ms`. v7.7 ticket 225: a MIDI or Xbox event
    /// (`vibeconsole_core::wake`) also ends the wait, with none, so `tick` handles it at once.
    fn next_typed(&mut self, ms: i32) -> Result<Option<crossterm::event::Event>> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        if !self.typed.more {
            // Nothing woken: a negative input is never ready.
            let inputs = [tty::STDIN, crate::wake::fd().unwrap_or(-1)];
            let [key, event] = match tty::readable(inputs, ms) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(None),
                ready => ready.map_err(stage(Stage::FileIo))?,
            };
            if event.bytes {
                crate::wake::drain();
            }
            if key.closed {
                return Err("file I/O: terminal input ended".into());
            }
            if !key.any {
                return Ok(None); // the time is over, or an event woke it
            }
        }
        self.typed.next().map_err(stage(Stage::FileIo))
    }
    /// Drops what was typed and not yet handled.
    fn drop_typed(&mut self) {
        tty::drop_typed();
        self.typed.clear();
    }
}

fn socket_risky(action: &crate::actions::Action) -> bool {
    use crate::actions::{Action, Step, System};
    match action {
        Action::Command { .. }
        | Action::Playwright(_)
        | Action::AppQuit(_)
        | Action::AppToggleQuit(_)
        | Action::AppToggle { close: true, .. }
        | Action::SavedSequence(_)
        | Action::Password { .. } => true, // v9 ticket 01: only a hand on the controller
        Action::System(system) => system.risky() || *system == System::EmptyTrash,
        Action::Sequence(steps) | Action::PressSequence(steps) | Action::OrcaKeys(steps) => steps
            .iter()
            .any(|step| matches!(step, Step::Do(action) if socket_risky(action))),
        Action::PromptSequence(steps) | Action::Choice(steps) => steps.iter().any(socket_risky),
        _ => false,
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.control_socket = None;
        self.flush_usage(); // v7.7 ticket 164: the last counts
        if self.drawn {
            self.journal("Terminal run | quit");
        }
        // Release before restoring terminal settings or waiting for MIDI shutdown.
        self.output = None;
        self.cancel_dictation();
        self.button_devices.clear();
        self.actions.cancel();
        self.controller = None;
        self.input = None;
        if let Some(original) = &self.original {
            let _ = original.apply();
        }
        for signal in self.signals.drain(..) {
            signal_hook::low_level::unregister(signal);
        }
        if self.original.is_some() {
            let _ = write!(
                io::stdout(),
                "{REPORTS_OFF}\x1b[0m\x1b[?25h\x1b[?1049l\x1b[23;0t"
            );
        }
        let _ = io::stdout().flush();
        if !self.quit_note.is_empty() {
            crate::note(&self.quit_note); // v7.7 ticket 255: on the restored terminal
        }
    }
}

impl Screen for Terminal {
    fn rows_left(&mut self) -> Option<&mut BTreeMap<String, (usize, String)>> {
        Some(&mut self.rows_left)
    }
    fn draw(&mut self, text: &str) -> Result<()> {
        self.tick()?;
        self.draw_frame(text)
    }
    // Screens size themselves as if the details pane were a whole terminal:
    // 5 columns of frame and 8 rows of chrome around their text.
    fn height(&self) -> usize {
        let size = self.size();
        self.screen("").details_size(size.0, size.1).1 + DETAILS_CHROME_ROWS
    }
    fn width(&self) -> usize {
        let size = self.size();
        self.screen("").details_size(size.0, size.1).0 + 5
    }
    fn details_row_at(&self, column: u16, row: u16) -> Option<usize> {
        self.screen("")
            .details_row_at(self.size(), (usize::from(column), usize::from(row)))
    }
    fn key(&mut self) -> Result<Option<Key>> {
        self.resume_configure()?;
        self.tick()?;
        // v7.9 ticket 26: B held one second leaves Learn and Detect.
        if self.leave_hold.is_some_and(|at| at.elapsed() >= LEAVE_HOLD) {
            self.leave_hold = None;
            if self.captures_presses() {
                return Ok(Some(Key::Escape));
            }
        }
        // v7.9 tickets 07 and 26: a controller press for the prompt page or a menu, as its key.
        self.pad_key = false;
        if let Some(key) = self.pad_keys.pop_front() {
            self.pad_key = true;
            return Ok(self.displayable(Some(key)));
        }
        #[cfg(test)]
        if self.script.is_some() {
            let key = self.scripted_key()?;
            if let Some(Key::Focus(focused)) = key {
                self.focus_report(focused)?;
                return Ok(None);
            }
            if let Some(key) = &key {
                self.keyboard_used(key);
            }
            return Ok(key);
        }
        // v7.7 ticket 225: an event ends the wait at once; a moving stick pointer ticks
        // about every 16 ms (the login service's loop is 20 ms), else 50 ms when idle.
        let wait = if self.pointer_moving { 16 } else { 50 };
        let key = self.next_typed(wait)?.and_then(typed::key);
        if let Some(Key::Focus(focused)) = key {
            self.focus_report(focused)?;
            return Ok(None);
        }
        // A held starting Enter repeats every 30-ish ms; a gap or another key ends it.
        if key.is_some() {
            let repeat = key == Some(Key::Enter)
                && (self.held_enter).is_some_and(|at| at.elapsed() < HELD_REPEAT);
            self.held_enter = repeat.then(Instant::now);
            if repeat {
                return Ok(None);
            }
        }
        if let Some(key) = &key {
            self.keyboard_used(key);
        }
        Ok(self.displayable(key))
    }
}
impl Devices for Terminal {
    fn paused(&self) -> bool {
        !self.modes.wanted_run
    }
    fn run_now(&mut self) -> Result<()> {
        let saved = mappings::load_config(&self.path)?.mappings;
        let mappings = self.context_mappings(&saved);
        self.run(&mappings)
    }
    fn practice(&mut self, candidate: Option<&mappings::Config>) -> Result<()> {
        self.practise(candidate)
    }
    fn light_test(&mut self, state: Option<AgentState>) -> Result<Option<Vec<String>>> {
        if !self.lights.may_test(state) {
            return Ok(None);
        }
        if self.lights.test() != state {
            let before = self.lights.sources(&self.agents.states);
            self.lights.set_test(state);
            if state.is_some() {
                self.rumble_since(&before);
            }
            // At once, not at the next tick: the step's light, or the agents' again.
            self.show_lights();
            if let Err(error) = self.status_lights() {
                self.pause(PauseCause::LightsFailed)?;
                self.error = format!("Status lights failed: {error}; paused");
            }
        }
        Ok(Some(self.light_test_notes()))
    }
    fn xbox_program(&self) -> u8 {
        self.xbox_program
    }
    fn program_names(&self) -> Vec<String> {
        self.program_names.clone()
    }
    fn xbox_link(&self) -> (Option<crate::gamepad::Link>, Option<String>) {
        crate::gamepad::xbox_link(std::path::Path::new(vibeconsole_core::system::SYS))
    }
    fn meter_mode(&mut self, on: bool, device: Option<&str>) -> Result<()> {
        if on {
            if self.device.as_deref() != device {
                return Err("MIDI device: restart VibeConsole to use the selected device before calibrating".into());
            }
            if self.input.is_none() && !self.scripted() {
                self.input = Some(self.open_input()?);
            }
            // Held keys released; presses fire nothing.
            self.transition(RunMode::Detecting, ModeCause::Opened(Page::HardPress))?;
            self.last_press = None;
            return Ok(());
        }
        self.detected(Page::HardPress)
    }
    fn enter_pin(&mut self, title: &str) -> Result<Option<String>> {
        self.pin_page(title)
    }
    fn prompt_page(&mut self, on: bool) -> Result<()> {
        // v7.9 ticket 92: only a menu (`/configure`, `menu_fires`) resumes output after the
        // page, so running output with none around it is refused before anything changes.
        if on && self.modes.wanted_run && !self.modes.suspended && !self.modes.configuring() {
            return Err(
                "prompt page: open it from a menu; output is running and nothing would resume it; nothing changed"
                    .into(),
            );
        }
        self.prompt_page = false;
        self.pad_keys.clear();
        if on {
            self.transition(RunMode::Detecting, ModeCause::Opened(Page::Text))?;
            self.tick()?; // presses queued before the page are read and dropped: no replay
            self.pad_keys.clear();
            self.prompt_page = true;
        } else {
            self.detected(Page::Text)?; // the next menu key read resumes output
        }
        Ok(())
    }
    fn page_hints(&self) -> Vec<String> {
        let akai = self.input.is_some() || self.midi_used;
        let xbox =
            self.last_xbox || (self.gamepad.as_ref()).is_some_and(|p| !p.connected().is_empty());
        let name = self.device.as_deref().unwrap_or("Akai");
        [
            (akai, name, &self.page_hints[0]),
            (xbox, "Xbox", &self.page_hints[1]),
        ]
        .into_iter()
        .filter(|(shown, ..)| *shown)
        .map(|(_, name, line)| format!("{name}: {line}"))
        .collect()
    }
    fn next_hit(&mut self) -> Result<Option<u8>> {
        self.tick()?;
        Ok(match self.last_press.take() {
            Some(c) if c.message == crate::Message::Note => self.detector.velocity.map(|(_, v)| v),
            _ => None,
        })
    }
    fn hard_hit(&self, control: Control) -> Option<(u8, u8)> {
        (self.detector.velocity)
            .filter(|(pressed, velocity)| *pressed == control && *velocity >= self.hard_level)
            .map(|(_, velocity)| (velocity, self.hard_level))
    }
    fn xbox_audio(&self) -> (Option<&'static str>, String) {
        let bound = crate::gamepad::bound_drivers();
        let cards = crate::gamepad::sound_cards();
        (crate::gamepad::driver_in_use(&bound), cards)
    }
    fn test_rumble(&mut self, tuning: &mappings::Tuning) -> Result<String> {
        let Some(pad) = self.gamepad.as_mut().filter(|p| !p.connected().is_empty()) else {
            return Ok("No controller connected: nothing played".into());
        };
        let (motors, triggers) = pad.test_rumble(tuning)?;
        Ok(rumble_said(tuning, motors, triggers))
    }
    fn layer_buttons(&self) -> Vec<u8> {
        mappings::load_config(&self.path)
            .map(|c| c.tuning.layers)
            .unwrap_or_else(|_| vec![crate::gamepad::LAYER_DEFAULT])
    }
    fn xbox_connected(&self) -> bool {
        self.gamepad
            .as_ref()
            .is_some_and(|pad| !pad.connected().is_empty())
    }
    fn button_devices_added(&self) -> bool {
        !self.approved_buttons.is_empty()
    }
    fn enroll_button_device(&mut self, path: &Path) -> Result<bool> {
        let before = self.approved_buttons.len();
        self.add_button_device(path)?;
        Ok(self.approved_buttons.len() > before)
    }
    fn learn_key(&mut self) -> Result<Option<Control>> {
        self.detecting(Page::Learn, Terminal::learn_device_key)
    }
    fn learn_keyboard_key(&mut self) -> Result<Option<Control>> {
        use vibeconsole_core::button_devices::{KEYBOARD, types_text, unpickable};
        let picked = self.detecting(Page::Learn, Terminal::pick_keyboard_key);
        // The same presses were also delivered by the desktop to this tty.
        if self.original.is_some() {
            self.drop_typed();
        }
        let Some(code) = picked? else {
            return Ok(None);
        };
        let key = Control::key(KEYBOARD, code);
        if let Some(why) = unpickable(code) {
            let text = format!("{} can't be picked: {why}.", key.label());
            choose(self, &text, &strings(&["Back"]))?;
            return Ok(None);
        }
        if types_text(code) && !self.picked_keys.contains(&code) {
            let text = format!(
                "{} is a key you type with. While VibeConsole runs you can't type it on its own.",
                key.label()
            );
            if choose(self, &text, &strings(&["Back", "Pick it anyway"]))? != Some(1) {
                return Ok(None);
            }
        }
        Ok(Some(key))
    }
    fn record(&mut self) -> Result<Vec<crate::actions::Step>> {
        self.detecting(Page::Recording, |ui| {
            draw_recording(ui, &[])?;
            let result = (|| {
                let mut capture = crate::recording::Capture::open()?;
                let mut shown = 0;
                loop {
                    ui.tick()?;
                    if let Some(keys) = capture.poll()? {
                        return Ok(keys);
                    }
                    let preview = capture.preview();
                    if preview.len() != shown {
                        draw_recording(ui, preview)?;
                        shown = preview.len();
                    }
                    ui.next_typed(20)?; // discard terminal text; physical events supply identities
                }
            })();
            // Discard pass-through bytes on success, cancellation, and capture failures.
            ui.drop_typed();
            result
        })
    }
    fn context(&self) -> mappings::Context {
        self.context
    }
    fn program(&self) -> Option<(crate::mappings::Context, crate::feedback::Payload)> {
        self.program_snapshot
            .filter(|_| self.modes.context_verified)
            .map(|payload| (self.context, payload))
    }
    fn label(&mut self, control: Control, current: &[Mapping]) -> Result<Option<String>> {
        let program = self.program();
        if let Ok(name) = mappings::physical_name(
            control,
            Some(mappings::Input::Pad),
            self.context,
            program.as_ref(),
        ) && !current.iter().any(|mapping| {
            mapping.context == self.context && mapping.control != control && mapping.label == name
        }) {
            return Ok(Some(name));
        }
        let labels = pad_labels(control, current, self.context);
        Ok(choose(
            self,
            "Confirm physical pad label (bank is a label, not live bank state).
Labels assigned to other controls in this program are omitted.",
            &labels,
        )?
        .map(|i| labels[i].clone()))
    }
    fn applied(&mut self) -> Result<()> {
        if self.modes.configuring() {
            self.suspend(ModeCause::Saved)?; // a transition; the next menu key read resumes on the new set
        }
        Ok(())
    }
    fn renamed_prompt(&mut self, old: &mappings::Config, new: &mappings::Config) {
        for (was, now) in walked(old).iter().zip(walked(new)) {
            self.positions.carry(was, &now, &|_| false);
        }
    }
    // ponytail: knob and joystick learning stay silent from start to end (their menus sit
    // between controller writes), so they still need the keyboard's Enter.
    fn learn_knob(&mut self) -> Result<Option<Learned>> {
        self.detecting(Page::Learn, |ui| ui.learn_motion(true))
    }
    fn learn_joystick(&mut self) -> Result<Option<Learned>> {
        self.detecting(Page::Learn, |ui| ui.learn_motion(false))
    }
    fn learn(&mut self) -> Result<Option<Control>> {
        self.detecting(Page::Learn, |ui| {
            ui.learn_note(false, false, "Learn a pad in either bank")
        })
    }
    fn learn_button(&mut self) -> Result<Option<Control>> {
        let result = self.detecting(Page::Learn, |ui| {
            ui.learn_note(false, true, "Learn an Xbox button")
        });
        self.xbox_learn = None;
        result
    }
    fn learn_piano(&mut self) -> Result<Option<Control>> {
        self.detecting(Page::Learn, |ui| {
            ui.learn_note(true, false, "Learn a piano key")
        })
    }
}
type DriverSwitchReply = std::result::Result<String, String>;

impl Terminal {
    fn wait_for_driver_switch(
        &mut self,
        receiver: &std::sync::mpsc::Receiver<DriverSwitchReply>,
        read_keys: bool,
    ) -> Result<String> {
        loop {
            match receiver.try_recv() {
                Ok(result) => return result.map_err(Into::into),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err("pkexec: driver switch stopped before reporting its result".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            if read_keys {
                self.key()?;
            } else {
                self.tick()?;
                std::thread::sleep(Duration::from_millis(20));
            }
            self.draw_frame(
                "Switching the Xbox driver… Finish authentication in the password prompt if asked.",
            )?;
        }
    }
}

impl Host for Terminal {
    fn agent_words(&self, agent: &mappings::Agent) -> String {
        match self.agents.states.iter().find(|(n, ..)| *n == agent.name) {
            Some((name, _, state)) => self.agents.state_text(name, *state),
            None => agent_state(agent).label().into(), // added just now
        }
    }
    fn run_driver_switch(&mut self, args: &[&str]) -> Result<String> {
        self.release_all(ModeCause::XboxDriver)?;
        if let Some(pad) = &mut self.gamepad {
            pad.drain();
        }
        #[cfg(test)]
        {
            let Some(receiver) = self
                .script
                .as_mut()
                .and_then(|play| play.driver_wait.take())
            else {
                return Host::run(self, args);
            };
            Host::run(self, args)?;
            let result = self.wait_for_driver_switch(&receiver, true);
            self.release_all(ModeCause::XboxDriver)?;
            result
        }
        #[cfg(not(test))]
        let cancelled = AtomicBool::new(false);
        #[cfg(not(test))]
        std::thread::scope(|scope| {
            // Desktop agents own authentication. In a console, leave stdin to pkexec.
            let desktop = std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("DISPLAY").is_some();
            let mut args = crate::actions::strings(&args[1..]);
            if desktop {
                args.insert(0, "--disable-internal-agent".into());
            }
            let (send, receive) = std::sync::mpsc::channel();
            let cancelled = &cancelled;
            let worker = std::thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let result = crate::gamepad::run_driver_switch(&args, &|| {
                        cancelled.load(Ordering::Relaxed)
                    })
                    .map_err(|error| error.to_string());
                    let _ = send.send(result);
                })
                .map_err(stage(Stage::Pkexec))?;
            // pkexec asks in the console as the shell left it: the session's reads don't wait.
            let console = self.original.filter(|_| !desktop);
            if let Some(original) = console {
                let _ = original.apply();
            }
            let result = self.wait_for_driver_switch(&receive, desktop);
            cancelled.store(true, Ordering::Relaxed);
            let released = self.release_all(ModeCause::XboxDriver);
            let _ = worker.join();
            let again = console.map_or(Ok(()), |original| original.session().apply());
            released?;
            again.map_err(stage(Stage::FileIo))?;
            result
        })
    }
    fn flow_shortcuts(&mut self) -> crate::flow::Shortcuts {
        (self.dictation.shortcuts)(&mut |args| Host::run(self, args))
    }
    fn dictation_health(&mut self, config: &mappings::Config) -> Result<Option<Vec<String>>> {
        use std::sync::mpsc::TryRecvError;
        const CHECKING: &str = "Dictation health · Checking…\n> Back";
        self.draw(CHECKING)?;
        let receiver = self
            .dictation
            .health_probe(config)
            .map_err(stage(Stage::DictationProbe))?;
        let mut lines = loop {
            match receiver.try_recv() {
                Ok(lines) => break lines,
                Err(TryRecvError::Disconnected) => {
                    break vec!["Dictation health: unavailable (its check stopped)".into()];
                }
                Err(TryRecvError::Empty) => {}
            }
            match self.key()? {
                Some(Key::Escape | Key::Enter) => return Ok(None),
                Some(Key::Click(column, row)) if self.details_row_at(column, row) == Some(1) => {
                    return Ok(None);
                }
                _ => {}
            }
            self.draw_frame(CHECKING)?;
        };
        lines.push(self.dictation.last_repair());
        Ok(Some(lines))
    }
    fn usage_dir(&self) -> Option<PathBuf> {
        self.usage_dir.clone()
    }
    fn lookup_env(&self) -> (String, Option<PathBuf>, Option<PathBuf>) {
        #[cfg(test)]
        let home = self.lookup_home.clone().or_else(home_dir);
        #[cfg(not(test))]
        let home = home_dir();
        (
            self.lookup_path
                .clone()
                .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default()),
            home,
            std::env::current_dir().ok(),
        )
    }
    fn run(&mut self, args: &[&str]) -> Result<String> {
        // A scripted session never starts a real program: it records it (v7.7 ticket 151).
        #[cfg(test)]
        {
            let Some(play) = &mut self.script else {
                return Err(format!("{}: not started in tests", args[0]).into());
            };
            play.ran.push(args.join(" "));
            if args.last() == Some(&"org.vibeconsole.Windows.FocusedTitle") {
                return play
                    .focus
                    .as_ref()
                    .map(|title| format!("('{title}',)"))
                    .ok_or("no focus scripted".into());
            }
            // v9 ticket 58: GNOME's and logind's lock replies from ticket 48's recorded runner.
            if let Some(run) = &mut play.lock_runner
                && (args.last() == Some(&"org.gnome.ScreenSaver.GetActive")
                    || args.contains(&"org.freedesktop.login1"))
            {
                return run(args);
            }
            // v9 ticket 01: the window in front, the screen lock and the keyboard layout.
            match args {
                [.., "org.vibeconsole.Windows.Focused"] if play.app.is_some() => {
                    return Ok(format!("('{}',)", play.app.unwrap_or_default()));
                }
                [.., "org.gnome.ScreenSaver.GetActive"] => {
                    return play
                        .locked
                        .map(|on| format!("({on},)"))
                        .ok_or("no lock scripted".into());
                }
                ["gsettings", "get", _, "sources"] if play.layout.is_some() => {
                    return Ok(format!("[('xkb', '{}')]", play.layout.unwrap_or_default()));
                }
                _ => {}
            }
            if args.contains(&"org.vibeconsole.Windows.ActivateTitle") {
                play.focus = args.last().map(|title| title.trim_matches('\'').to_owned());
                return Ok("(uint32 1,)".into());
            }
            if args.contains(&"org.freedesktop.DBus.GetNameOwner")
                && args.last() == Some(&"com.vocalinux.Vocalinux")
            {
                return play.vocalinux_owner.map(str::to_owned).ok_or_else(|| {
                    "gdbus: Error: GDBus.Error:org.freedesktop.DBus.Error.NameHasNoOwner: The name does not have an owner".into()
                });
            }
            if let (Some(error), "pkexec") = (play.pkexec_fails, args[0]) {
                return Err(error.into());
            }
            if play.bus_fails.is_some() && args.last() == play.bus_fails.as_ref() {
                return Err("Timeout was reached".into());
            }
            if args.last().is_some_and(|method| {
                matches!(
                    *method,
                    "com.vocalinux.Vocalinux.Start" | "com.vocalinux.Vocalinux.Stop"
                )
            }) {
                return Ok("()".into());
            }
            if args.contains(&"org.freedesktop.DBus.GetNameOwner")
                && args.last() == Some(&"com.openwhispr.App")
            {
                return play.openwhispr_owner.map(str::to_owned).ok_or_else(|| {
                    "gdbus: Error: GDBus.Error:org.freedesktop.DBus.Error.NameHasNoOwner: The name does not have an owner".into()
                });
            }
            if args.last().is_some_and(|method| {
                matches!(
                    *method,
                    "com.openwhispr.App.Toggle" | "com.openwhispr.App.ToggleVoiceAgent"
                )
            }) {
                return Ok("()".into());
            }
            if let ["timeout", "--kill-after=1", "2", "orca", "terminal", ..] = args {
                play.orca_answer_calls.push(crate::actions::strings(args));
                return play
                    .orca_answer_replies
                    .pop_front()
                    .map(str::to_owned)
                    .ok_or_else(|| "no Orca answer reply scripted".into());
            }
            if let (Some(reply), ["timeout", "180", ..]) = (&play.agent, args) {
                return Ok(reply.clone());
            }
            if play.tmux_down && args[0] == "tmux" {
                return Err(
                    "error connecting to /tmp/tmux-1000/default (No such file or directory)".into(),
                );
            }
            if let (true, ["timeout", .., "handy", _]) = (play.handy_hangs, args) {
                std::thread::sleep(HANDY_LIMIT);
                return Err("timeout: ".into());
            }
            if let ["tmux", "list-windows", ..] = args {
                return Ok(play.tmux_windows.into());
            }
            if let ["tmux", "list-panes", ..] = args {
                return Ok(play.tmux_panes.into());
            }
            if let ["tmux", "list-clients", ..] = args {
                return Ok(play.tmux_clients.into());
            }
            if let (Some(refuses), [.., "show", "--worktree", worktree, "--json"]) =
                (&play.orca_refuses, args)
            {
                return match worktree.strip_prefix("path:") {
                    Some(folder) if refuses.iter().any(|r| r == folder) => {
                        Err(tests::ORCA_WORKSPACE_REFUSAL.into())
                    }
                    _ => Ok(
                        r#"{"id":"0467ddf8","ok":true,"result":{"worktree":{"id":"c1e7eb7d"}}}"#
                            .into(),
                    ),
                };
            }
            Ok(String::new())
        }
        #[cfg(not(test))]
        (crate::gamepad::run_program())(args)
    }
    fn orca_workspace_probe(&mut self, args: &[&str; 9]) -> OrcaWorkspaceProbe {
        #[cfg(test)]
        {
            let answer = orca_workspace_answer(Host::run(self, args));
            let delay = self
                .script
                .as_ref()
                .and_then(|play| play.orca_delays.get(args[7]))
                .copied();
            Box::new(move || {
                if let Some(delay) = delay {
                    std::thread::sleep(delay);
                }
                answer
            })
        }
        #[cfg(not(test))]
        {
            let args = args.map(str::to_owned);
            Box::new(move || {
                let args = args.each_ref().map(String::as_str);
                orca_workspace_answer((crate::gamepad::run_program())(&args))
            })
        }
    }
    fn password_store(&self) -> Arc<dyn vibeconsole_core::passwords::Store> {
        self.passwords.store.clone()
    }
    fn varlock(&self) -> Varlock {
        self.passwords.varlock.clone()
    }
    fn light_rule(&self) -> bool {
        crate::gamepad::light_rule_installed()
    }
    fn driver_helper(&self) -> bool {
        crate::gamepad::driver_helper_installed()
    }
    fn driver_helper_stale(&self) -> std::io::Result<bool> {
        installed_helper_stale()
    }
    fn installed_program(&self) -> std::io::Result<()> {
        crate::gamepad::installed_program(
            &std::env::current_exe()?,
            &crate::runtime::binary().map_err(|e| std::io::Error::other(e.to_string()))?,
        )
    }
    fn paired_bluetooth(&mut self) -> Result<Vec<(String, String)>> {
        #[cfg(test)]
        if self.script.is_some() {
            return Err("Bluetooth: not asked in tests".into());
        }
        let out = (vibeconsole_core::system::desktop::paired_bluetooth())
            .map_err(|e| format!("Bluetooth devices unavailable: bluetoothctl: {e}"))?;
        Ok(paired_devices(&String::from_utf8_lossy(&out.stdout)))
    }
    fn sound_tool(&mut self, argv: &[&str]) -> Result<String> {
        #[cfg(test)]
        if self.script.is_some() {
            return Err(format!("{}: not run in tests", argv[0]).into());
        }
        vibeconsole_core::gamepad::run_program()(argv).map_err(stage(Stage::Process))
    }
    fn login(&mut self, request: crate::runtime::Login) -> Result<bool> {
        // v7.7 ticket 179: a test asks the scripted login service, never systemctl.
        #[cfg(test)]
        if request == crate::runtime::Login::Enabled {
            return (self.script.as_ref().and_then(|play| play.login))
                .ok_or_else(|| "login service: not asked in tests".into());
        }
        #[cfg(test)]
        if matches!(request, crate::runtime::Login::SetRunOnQuit(_))
            && self
                .script
                .as_ref()
                .is_some_and(|play| play.login_write_fails)
        {
            return Err(io::Error::other("test login unit write failed").into());
        }
        crate::runtime::login(request)
    }
    fn quit_note(&mut self, line: &str) {
        self.journal(line);
        self.quit_note = line.to_owned();
    }
    fn journal_line(&mut self, line: &str) {
        self.journal(line);
    }
    fn edit_file(&mut self, path: &Path) -> Result<()> {
        self.suspend(ModeCause::Editor)?;
        let original = self
            .original
            .ok_or("validation: editor needs an interactive terminal")?;
        self.typed.clear(); // not for the menu after it
        original.apply().map_err(stage(Stage::FileIo))?;
        write!(io::stdout(), "{REPORTS_OFF}\x1b[0m\x1b[?25h\x1b[?1049l")
            .map_err(stage(Stage::FileIo))?;
        io::stdout().flush().map_err(stage(Stage::FileIo))?;
        let editor = std::env::var_os("VISUAL")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("EDITOR").filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "nano".into());
        let editor = editor.to_string_lossy();
        let mut parts = editor.split_whitespace();
        let program = parts.next().ok_or("validation: editor command is empty")?;
        let result = vibeconsole_core::program(program)
            .args(parts)
            .arg(path)
            .status();
        (original.session().apply()).map_err(stage(Stage::FileIo))?;
        write!(
            io::stdout(),
            "\x1b[?1049h\x1b[?25l\x1b[2J{REPORTS_ON}\x1b]2;{}\x07",
            self.own_title
        )
        .map_err(stage(Stage::FileIo))?;
        io::stdout().flush().map_err(stage(Stage::FileIo))?;
        self.rendered.clear();
        if !result.map_err(stage(Stage::Process))?.success() {
            return Err("process: editor exited unsuccessfully".into());
        }
        Ok(())
    }
}

/// Detect's Xbox section (v7 ticket 44): the controller's name, each button lit while held or
/// just pressed, and where the triggers and sticks are; "No Xbox controller" without one.
fn xbox_group(
    xbox: Option<(
        &[String],
        &std::collections::HashSet<Control>,
        crate::gamepad::Analog,
    )>,
    warnings: &[String],
    guide: Option<bool>,
    lock: Option<String>,
    share: Option<&str>,
    lit: impl Fn(Control) -> bool,
    width: usize,
) -> Vec<String> {
    use crate::screen::{bulb, grid, group, wrap};
    let Some((names, down, analog)) = xbox.filter(|(names, _, _)| !names.is_empty()) else {
        return group("Xbox", &["No Xbox controller".to_string()], width);
    };
    let light = |id: u8| {
        let control = Control::button(id);
        let on = down.contains(&control) || lit(control);
        format!("{} {}", bulb(on), crate::gamepad::button_name(id))
    };
    // v7.9 ticket 62: the Xbox button gets its own line, saying what a press does outside
    // Detect (too long for a grid cell).
    let guide_id = (0..crate::gamepad::BUTTONS.len() as u8)
        .find(|id| crate::gamepad::is_guide(Control::button(*id)));
    let mut items = (0..crate::gamepad::BUTTONS.len() as u8)
        .filter(|id| Some(*id) != guide_id)
        .map(light)
        .collect::<Vec<_>>();
    let trigger = |v: f32| (v.clamp(0.0, 1.0) * 100.0).round() as u8;
    for ((name, value), peak) in [("LT", analog.lt), ("RT", analog.rt)]
        .into_iter()
        .zip(analog.trigger_peak)
    {
        let (value, peak) = (trigger(value), trigger(peak));
        items.push(if peak > value {
            format!("{name} {value}% · peak {peak}%")
        } else {
            format!("{name} {value}%")
        });
    }
    for (name, (x, y)) in [("Left", analog.left), ("Right", analog.right)] {
        items.push(format!("{name} stick x {x:+.2} y {y:+.2}"));
    }
    let inner = width.saturating_sub(4);
    // Keep the lock hint above the button grid so short terminals show it.
    let mut lines = Vec::new();
    if let Some((profile, mapped)) = lock.zip(guide) {
        let unlock = if mapped {
            "the Xbox button's hold is mapped here: restore its default (7 Xbox or its Edit page) to unlock"
        } else {
            "hold Xbox 1 s to unlock"
        };
        lines.extend(wrap(&format!("🔒 locked on {profile} · {unlock}"), inner));
    }
    lines.extend(grid(&items, inner));
    lines.extend(guide_id.map(|id| {
        light(id)
            + match guide {
                Some(true) => " (hold mapped: lock off)",
                Some(false) => " (built-in: profiles and lock)",
                None => "",
            }
    }));
    // v7.9 ticket 18: Share, with the key it also sends: nothing stops it reaching the desktop.
    lines.push(
        light(crate::gamepad::SHARE)
            + &match share {
                Some(key) => format!(" (also the key {key}: it reaches the desktop too)"),
                None => " (not read: no Share input found on this controller)".into(),
            },
    );
    // v7.8 ticket 60: doctor's warning when LT and RT may not register (red rows).
    for warning in warnings {
        lines.extend(wrap(&format!("⚠ {warning}"), inner));
    }
    group(&format!("Xbox · {}", names.join(", ")), &lines, width)
}

/// Why `resume_from_tick` didn't resume.
enum Resume {
    /// Left paused on purpose, with the reason.
    Refused(&'static str),
    Failed(String),
}

/// v7.8 ticket 07: a program picked in program select.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Picked {
    /// The Akai's program.
    Akai(mappings::Context),
    /// The Xbox program (1–8).
    Xbox(u8),
}
/// v7.8 ticket 07: program select: the Akai's programs (`Program N — name` as read) then the
/// Xbox programs, each by its name; with both devices listed, each row says which.
/// v7.8 ticket 52: the Akai rows follow the names as they arrive (the watcher's first scan
/// can finish while it is open); the cursor stays on its row, so on the same program.
fn program_select<U: Ui>(
    ui: &mut U,
    akai: &[String],
    xbox: &[String],
    at: Picked,
) -> Result<Option<Picked>> {
    let both = !akai.is_empty() && !xbox.is_empty();
    let name = |name: &str, device: &str| match both {
        true => format!("{name} · {device}"),
        false => name.to_owned(),
    };
    let labels = |akai: &[String]| {
        (akai.iter())
            .map(|t| name(named_program(t), "Akai"))
            .chain(xbox.iter().map(|t| name(t, "Xbox")))
            .collect::<Vec<_>>()
    };
    let rows = (0..akai.len() as u8)
        .map(|slot| Picked::Akai(mappings::Context::akai(slot)))
        .chain((1..=xbox.len() as u8).map(Picked::Xbox))
        .collect::<Vec<_>>();
    let initial = rows.iter().position(|p| *p == at).unwrap_or(0);
    let title = "/prog-select — pick a program.
An Akai program replaces its RAM with the stored preset; an Xbox program switches as View/Menu + bumper does.
Running/paused mode is retained; held keys and toggles start inactive.";
    let refresh = |ui: &U| match akai.is_empty() {
        true => Vec::new(),
        false => labels(&ui.program_names()),
    };
    let picked = pick_inner(ui, title, &labels(akai), initial, true, &[], Some(&refresh))?;
    Ok(picked.map(|(i, _)| rows[i]))
}

fn choose(ui: &mut impl Screen, title: &str, options: &[String]) -> Result<Option<usize>> {
    choose_at(ui, title, options, 0)
}

fn refresh_idle_after_menu(command: usize, was_running: bool, verified: bool) -> bool {
    !was_running && verified && matches!(command, 9 | 14 | 25)
}

fn program_name_prompt(ui: &mut impl Ui, label: &str) -> Result<Option<String>> {
    let mut name = String::new();
    loop {
        ui.draw(&format!("{label}\nNew name: {name}\n1–16 printable ASCII characters. Backspace: delete; Enter: review; Esc: cancel."))?;
        match ui.key()? {
            Some(Key::Escape) => return Ok(None),
            Some(Key::Enter) => {
                if name.trim().is_empty() {
                    return Err("validation: Name cannot be blank; nothing written".into());
                }
                return Ok(Some(name));
            }
            Some(Key::Backspace) => {
                name.pop();
            }
            Some(Key::Character(b)) => name.push(char::from(b)),
            Some(Key::Space) => name.push(' '),
            Some(Key::InvalidInput | Key::Unicode(_) | Key::CtrlS | Key::CtrlE | Key::CtrlT) => {
                return Err(
                    "Unsupported name character; use printable ASCII; nothing written".into(),
                );
            }
            _ => {}
        }
        if name.len() > 16 {
            return Err("validation: Program name exceeds 16 bytes; nothing written".into());
        }
    }
}

fn reset_confirmation(ui: &mut impl Ui) -> Result<bool> {
    let mut answer = String::new();
    loop {
        ui.draw(&format!("Reset all eight programs' mappings and idle feedback?\nType reset and press Enter to confirm; Esc cancels.\n> {answer}"))?;
        match ui.key()? {
            Some(Key::Escape) => return Ok(false),
            Some(Key::Enter) => return Ok(answer == "reset"),
            Some(Key::Backspace) => {
                answer.pop();
            }
            Some(Key::Character(byte)) if answer.len() < 32 => answer.push(char::from(byte)),
            Some(Key::Space) if answer.len() < 32 => answer.push(' '),
            _ => {}
        }
    }
}

fn text_entry(ui: &mut impl Ui, title: &str, initial: &str) -> Result<Option<String>> {
    let mut value = initial.to_owned();
    loop {
        ui.draw(&format!("{title}\n> {value}\nEnter: accept | Esc: cancel"))?;
        match ui.key()? {
            Some(Key::Escape) => return Ok(None),
            Some(Key::Enter) => return Ok(Some(value)),
            Some(Key::Backspace) => {
                value.pop();
            }
            Some(Key::Character(b)) if value.len() < 4096 => value.push(char::from(b)),
            Some(Key::Space) if value.len() < 4096 => value.push(' '),
            _ => {}
        }
    }
}

/// v7.8 ticket 49: prompt text in a box inside VibeConsole, opened on `scratch`'s draft:
/// Enter is a new line, Ctrl+S accepts (the draft is then in `scratch`), Esc cancels, Ctrl+E
/// opens the configured editor on the current draft and comes back with what it saved.
/// v7.9 ticket 07: a controller press saved as one of those keys does the same; other
/// presses do nothing on the page.
/// v7.9 ticket 284: with `single`, the page shows Single use · on/off and Ctrl+T switches it.
fn prompt_box(
    ui: &mut impl Ui,
    title: &str,
    scratch: &Path,
    single: Option<&mut bool>,
) -> Result<bool> {
    // An open that fails (its tick can) still closes the page, so capture never outlives it.
    let saved = (ui.prompt_page(true)).and_then(|()| prompt_box_keys(ui, title, scratch, single));
    let left = ui.prompt_page(false);
    let saved = saved?;
    left?;
    Ok(saved)
}
fn prompt_box_keys(
    ui: &mut impl Ui,
    title: &str,
    scratch: &Path,
    mut single: Option<&mut bool>,
) -> Result<bool> {
    let mut text: Vec<char> = std::fs::read_to_string(scratch)?.chars().collect();
    let mut at = text.len();
    loop {
        let mut head = format!("{title}\n{PROMPT_KEYS}");
        if let Some(on) = single.as_deref() {
            let word = if *on { "on" } else { "off" };
            head.push_str(&format!("\nSingle use · {word} | Ctrl+T: switch"));
        }
        let devices = ui.page_hints();
        for line in &devices {
            head.push('\n');
            head.push_str(line);
        }
        let rows = ui.height().saturating_sub(11 + devices.len()).max(3);
        let width = ui.width().saturating_sub(9).max(10);
        ui.draw(&format!(
            "{head}\n\n{}",
            prompt_box_rows(&text, at, width, rows).join("\n")
        ))?;
        let line_start = |at: usize| {
            text[..at]
                .iter()
                .rposition(|c| *c == '\n')
                .map_or(0, |i| i + 1)
        };
        match ui.key()? {
            Some(Key::Escape) => return Ok(false),
            Some(Key::CtrlS) => {
                std::fs::write(scratch, String::from_iter(&text)).map_err(stage(Stage::FileIo))?;
                return Ok(true);
            }
            Some(Key::CtrlE) => {
                std::fs::write(scratch, String::from_iter(&text)).map_err(stage(Stage::FileIo))?;
                ui.edit_file(scratch)?;
                ui.prompt_page(true)?; // presses made in the editor are dropped, never replayed
                text = std::fs::read_to_string(scratch)
                    .map_err(stage(Stage::FileIo))?
                    .chars()
                    .collect();
                at = text.len();
            }
            Some(Key::CtrlT) => {
                if let Some(on) = single.as_deref_mut() {
                    *on = !*on;
                }
            }
            Some(Key::Left) => at = at.saturating_sub(1),
            Some(Key::Right) => at = (at + 1).min(text.len()),
            Some(Key::Up) => {
                let start = line_start(at);
                if start > 0 {
                    let above = line_start(start - 1);
                    at = above + (at - start).min(start - 1 - above);
                }
            }
            Some(Key::Down) => {
                let start = line_start(at);
                if let Some(end) = text[at..].iter().position(|c| *c == '\n').map(|i| at + i) {
                    let below_end = text[end + 1..]
                        .iter()
                        .position(|c| *c == '\n')
                        .map_or(text.len(), |i| end + 1 + i);
                    at = (end + 1 + at - start).min(below_end);
                }
            }
            Some(Key::Backspace) if at > 0 => {
                at -= 1;
                text.remove(at);
            }
            Some(key) => {
                let typed = match key {
                    Key::Character(b) => char::from(b),
                    Key::Unicode(c) => c,
                    Key::Space => ' ',
                    Key::Tab => '\t',
                    Key::Enter => '\n',
                    _ => continue,
                };
                text.insert(at, typed);
                at += 1;
            }
            None => {}
        }
    }
}
/// The box's rows: the text with `▌` at the cursor, tabs as four spaces, long lines wrapped
/// at `width`, the `rows` around the cursor; each row starts `│ ` (never a menu marker).
fn prompt_box_rows(text: &[char], at: usize, width: usize, rows: usize) -> Vec<String> {
    let mut shown = String::from_iter(&text[..at]);
    shown.push('▌');
    shown.extend(&text[at..]);
    let mut lines = Vec::new();
    for line in shown.replace('\t', "    ").split('\n') {
        let chars: Vec<char> = line.chars().collect();
        lines.extend(chars.chunks(width).map(String::from_iter));
        if chars.is_empty() {
            lines.push(String::new());
        }
    }
    let cursor = lines.iter().position(|l| l.contains('▌')).unwrap_or(0);
    let first = cursor.saturating_sub(rows - 1);
    lines[first..]
        .iter()
        .take(rows)
        .map(|l| format!("│ {l}"))
        .collect()
}

fn command_action(
    ui: &mut impl Ui,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    let (mut line, mut dir) = match saved {
        Some(crate::actions::Action::Command { line, dir, .. }) => (line.clone(), dir.clone()),
        _ => (
            String::new(),
            std::env::var("HOME").unwrap_or_else(|_| "/".into()),
        ),
    };
    use crate::actions::Action;
    // The window is renamed after the mapping once its label is known.
    let command = |line: &str, dir: &str| Action::Command {
        window: "command".into(),
        line: line.into(),
        dir: dir.into(),
    };
    loop {
        let Some(entered) = text_entry(
            ui,
            "Command line (runs with sh -c in a new tmux window of session vibe)",
            &line,
        )?
        else {
            return Ok(None);
        };
        line = entered;
        if let Err(error) = command(&line, "/").validate() {
            not_saved(ui, &stage(Stage::Validation)(error))?;
            continue;
        }
        while let Some(entered) = text_entry(ui, "Working directory (absolute path)", &dir)? {
            dir = entered;
            let action = command(&line, &dir);
            match action.validate() {
                Ok(()) => return Ok(Some(action)),
                Err(error) => not_saved(ui, &stage(Stage::Validation)(error))?,
            }
        }
    }
}

/// 2–16 prompts, one per equal knob zone from the knob's low end.
fn choice_menu(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::Action;
    let mut choices = match saved {
        Some(Action::Choice(choices)) => choices.clone(),
        _ => Vec::new(),
    };
    loop {
        let mut rows = choices
            .iter()
            .enumerate()
            .map(|(i, c)| format!("Zone {}: {}", i + 1, c.description()))
            .collect::<Vec<_>>();
        rows.extend(strings(&["Add choice", "Done", "Cancel"]));
        let Some(index) = choose(
            ui,
            "Choice knob: the knob range is split into equal zones; resting 300 ms in a new zone sends its prompt",
            &rows,
        )?
        else {
            return Ok(None);
        };
        match index.checked_sub(choices.len()) {
            Some(0) if choices.len() < 16 => {
                if let Some(prompt) = prompt_action(ui, path, None, false)? {
                    choices.push(prompt);
                }
            }
            Some(0) => return Err("a choice knob holds at most 16 prompts".into()),
            Some(1) => {
                let action = Action::Choice(choices);
                action.validate()?;
                return Ok(Some(action));
            }
            Some(_) => return Ok(None),
            None => match choose(
                ui,
                &format!("Zone {}: {}", index + 1, choices[index].description()),
                &strings(&["Move up", "Move down", "Remove", "Back"]),
            )? {
                Some(0) if index > 0 => choices.swap(index, index - 1),
                Some(1) if index + 1 < choices.len() => choices.swap(index, index + 1),
                Some(2) => {
                    choices.remove(index);
                }
                _ => {}
            },
        }
    }
}

/// v7.9 ticket 107: an Effort knob (Claude Code's five levels) or a Model knob (the names
/// the user lists), for one agent. A refused model list says why and asks again.
fn agent_knob_menu(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::{Action, EFFORTS};
    let (slash, agent, models) = match saved {
        Some(Action::AgentKnob {
            agent,
            slash,
            choices,
        }) => (
            Some(usize::from(slash == "model")),
            Some(agent.as_str()),
            (slash == "model").then(|| choices.join(", ")),
        ),
        _ => (None, None, None),
    };
    let Some(kind) = choose_saved(
        ui,
        "Agent knob: each zone types its line and Enter, only while the agent waits for input",
        vec![
            format!("Effort knob (/effort {})", EFFORTS.join(", ")),
            "Model knob (/model, the names you list)".to_string(),
        ],
        slash,
    )?
    else {
        return Ok(None);
    };
    let agents = (mappings::load_config(path)
        .map_err(stage(Stage::FileIo))?
        .agents)
        .into_iter()
        .map(|a| a.name)
        .collect::<Vec<_>>();
    if agents.is_empty() {
        return Err("validation: no agents in 3 Agents; add one first".into());
    }
    let at = agent.and_then(|a| agents.iter().position(|n| n == a));
    let Some(pick) = choose_saved(ui, "Which agent?", agents.clone(), at)? else {
        return Ok(None);
    };
    let agent = agents[pick].clone();
    if kind == 0 {
        return Ok(Some(Action::AgentKnob {
            agent,
            slash: "effort".into(),
            choices: EFFORTS.iter().map(|e| e.to_string()).collect(),
        }));
    }
    let mut typed = models.unwrap_or_default();
    loop {
        let Some(entered) = text_entry(
            ui,
            "Model names, low end first, separated by commas (e.g. haiku, sonnet, opus)",
            &typed,
        )?
        else {
            return Ok(None);
        };
        let action = Action::AgentKnob {
            agent: agent.clone(),
            slash: "model".into(),
            choices: entered.split(',').map(|m| m.trim().to_string()).collect(),
        };
        match action.validate() {
            Ok(()) => return Ok(Some(action)),
            Err(error) => not_saved(ui, &stage(Stage::Validation)(error))?,
        }
        typed = entered;
    }
}

fn value_menu(
    ui: &mut impl Ui,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::{Action, fixed};
    let (path, min, max, decimals) = match saved {
        Some(Action::Value {
            path,
            min,
            max,
            decimals,
        }) => (
            path.clone(),
            fixed(*min, *decimals),
            fixed(*max, *decimals),
            *decimals,
        ),
        _ => (String::new(), "0.0".into(), "1.0".into(), 2),
    };
    let Some(path) = text_entry(
        ui,
        "Value file (absolute path; written as `0.42` + newline)",
        &path,
    )?
    else {
        return Ok(None);
    };
    let Some(min) = text_entry(ui, "Minimum (knob low end)", &min)? else {
        return Ok(None);
    };
    let Some(max) = text_entry(ui, "Maximum (knob high end)", &max)? else {
        return Ok(None);
    };
    let Some(decimals) = number(ui, "Decimal places", i32::from(decimals), 0, 6)? else {
        return Ok(None);
    };
    let scale = |text: &str| -> Result<i64> {
        let value: f64 = text.trim().parse()?;
        let scaled = (value * 10f64.powi(decimals)).round();
        if !scaled.is_finite() || scaled.abs() > 1e12 {
            return Err("value out of range".into());
        }
        Ok(scaled as i64)
    };
    // v7.9 ticket 80: only inside the home folder; refused before anything is saved.
    let home = ui
        .lookup_env()
        .1
        .ok_or("validation: Value knob: no home folder is known")?;
    if let Err(error) = crate::actions::value_path_allowed(&path, &home) {
        not_saved(ui, &stage(Stage::Validation)(error))?;
        return Ok(None);
    }
    let action = Action::Value {
        path,
        min: scale(&min)?,
        max: scale(&max)?,
        decimals: decimals as u8,
    };
    action.validate()?;
    Ok(Some(action))
}

/// Edit an ordered step list: add, move, remove. Returns None when cancelled.
/// "Add step"'s kinds, in menu order (v7.9 ticket 77: `mind_map()` reads them too).
const STEP_KINDS: [&str; 16] = [
    "Ensure agent running",
    "Prompt",
    "Command",
    "Launch application",
    "Shortcut",
    "Wait",
    "Music & Sound",
    "Mouse action",
    "Fedora System",
    "Browser or Playwright",
    "Orca",
    "T3 Code",
    "herdr agent",
    "tmux agent",
    "Saved step sequence (runs its steps here)",
    "Prompt sequence (sends its next prompt, as a tap on it does)",
];

fn sequence_menu(
    ui: &mut impl Ui,
    path: &Path,
    steps: Vec<crate::actions::Step>,
) -> Result<Option<Vec<crate::actions::Step>>> {
    step_editor(ui, path, steps, &mut Vec::new())
}

/// The step editor; `renamed` logs every saved step sequence rename (old, new) made in it
/// or in an editor opened from it, so each open editor follows them (v7.9 ticket 130).
fn step_editor(
    ui: &mut impl Ui,
    path: &Path,
    mut steps: Vec<crate::actions::Step>,
    renamed: &mut Vec<(String, String)>,
) -> Result<Option<Vec<crate::actions::Step>>> {
    use crate::actions::{Action, MAX_SEQUENCE_STEPS, Step};
    loop {
        let mut rows = steps
            .iter()
            .enumerate()
            .map(|(i, step)| format!("{}. {}", i + 1, step.description()))
            .collect::<Vec<_>>();
        rows.extend(strings(&["Add step", "Done", "Cancel"]));
        // v7.9 ticket 13: keep these steps by name, to use them as a step elsewhere.
        rows.push("Save these steps by name (then any sequence can run them as one step)".into());
        // v7.9 ticket 68: list, edit, rename and delete them.
        // A failed read only drops the count; the steps being built stay.
        rows.push(match mappings::load_config(path) {
            Ok(config) => format!("Saved step sequences ({})", config.step_sequences.len()),
            Err(_) => "Saved step sequences".into(),
        });
        let Some(index) = choose(
            ui,
            "Sequence steps (run in order; a failing step stops the rest)",
            &rows,
        )?
        else {
            return Ok(None);
        };
        match index.checked_sub(steps.len()) {
            Some(3) => {
                if let Err(error) = save_step_sequence(ui, path, &steps) {
                    not_saved(ui, &error)?;
                }
            }
            Some(4) => {
                // A rename or delete there reaches these unsaved steps: renamed in order,
                // then steps that run a sequence no longer saved are removed and named.
                // Logged before an error can stop the list, so no rename is lost.
                let from = renamed.len();
                let listed = saved_step_sequences(ui, path, renamed);
                for (old, new) in &renamed[from..] {
                    for step in &mut steps {
                        if matches!(step, Step::Run(n) if *n == *old) {
                            *step = Step::Run(new.clone());
                        }
                    }
                }
                listed?;
                let library = mappings::load_config(path)
                    .map_err(stage(Stage::FileIo))?
                    .step_sequences;
                let before = steps.len();
                steps
                    .retain(|s| !matches!(s, Step::Run(n) if !library.iter().any(|(l, _)| l == n)));
                let removed = before - steps.len();
                if removed > 0 {
                    let s = if removed == 1 { "" } else { "s" };
                    choose(
                        ui,
                        &format!(
                            "Removed {removed} step{s} that ran a saved step sequence renamed or deleted elsewhere."
                        ),
                        &strings(&["Back"]),
                    )?;
                }
            }
            Some(0) if steps.len() < MAX_SEQUENCE_STEPS => {
                // v7.8 ticket 16: every family but knobs and sequences.
                let Some(kind) = choose(ui, "Step", &strings(&STEP_KINDS))? else {
                    continue;
                };
                if kind == 4 {
                    if let Some(shortcut) = shortcut(ui, &[])? {
                        let added = match shortcut {
                            ShortcutInput::Selected(keys) => vec![Step::Keys(keys)],
                            ShortcutInput::Recorded(steps) => steps,
                        };
                        if steps.len() + added.len() <= MAX_SEQUENCE_STEPS {
                            steps.extend(added);
                        } else {
                            not_saved(
                                ui,
                                &format!("a sequence holds at most {MAX_SEQUENCE_STEPS} steps"),
                            )?;
                        }
                    }
                    continue;
                }
                let step = match kind {
                    0 => {
                        let names = mappings::load_config(path)?
                            .agents
                            .into_iter()
                            .map(|a| a.name)
                            .collect::<Vec<_>>();
                        choose(ui, "Agent", &names)?.map(|i| Step::Agent(names[i].clone()))
                    }
                    1 => prompt_action(ui, path, None, false)?.map(Step::Do),
                    2 => command_action(ui, None)?.map(Step::Do),
                    3 => action_menu(ui, 1, mappings::Input::Pad, None, false, None)?.map(Step::Do),
                    5 => number(ui, "Wait (milliseconds)", 1000, 100, 60000)?
                        .map(|ms| Step::Wait(ms as u16)),
                    6 => action_menu(ui, 2, mappings::Input::Pad, None, false, None)?.map(Step::Do),
                    7 => {
                        let rows = mappings::MOUSE_KEYS.map(|(_, l)| l.to_string());
                        choose(ui, "Mouse action (one click or one scroll step)", &rows)?
                            .map(|i| Step::Keys(vec![mappings::MOUSE_KEYS[i].0.into()]))
                    }
                    8 => fedora_system(ui, None, None)?.map(Step::Do),
                    9 => browser_action(ui, path, None)?.map(Step::Do),
                    10 => {
                        let any = Control::from_note(vibeconsole_core::PAD_CHANNEL, 36)
                            .ok_or("no pad")?;
                        orca_mapping(ui, path, any, mappings::Input::Pad, None)?
                            .map(|m| Step::Do(m.action))
                    }
                    11 => t3_action(ui, None)?.map(Step::Do),
                    12 => {
                        let agents = ui.herdr_agents()?;
                        choose(ui, "Focus which herdr agent?", &agents)?
                            .map(|i| Step::Do(Action::HerdrFocus(agents[i].clone())))
                    }
                    13 => {
                        let windows = (mappings::load_config(path)?.agents.into_iter())
                            .filter(|a| a.host.backend().windows)
                            .map(|a| a.window)
                            .collect::<Vec<_>>();
                        choose(ui, "Go to which tmux agent?", &windows)?
                            .map(|i| Step::Do(Action::TmuxJump(windows[i].clone())))
                    }
                    // v7.9 ticket 13: by saved name; the saved config refuses a cycle.
                    14 => {
                        let names = (mappings::load_config(path)?.step_sequences.into_iter())
                            .map(|(n, _)| n)
                            .collect::<Vec<_>>();
                        if names.is_empty() {
                            choose(
                                ui,
                                "No saved step sequences yet: build one, then \"Save these steps by name\".",
                                &strings(&["Back"]),
                            )?;
                            None
                        } else {
                            choose(ui, "Run which saved step sequence?", &names)?
                                .map(|i| Step::Run(names[i].clone()))
                        }
                    }
                    _ => {
                        let names = (mappings::load_config(path)?.sequences.into_iter())
                            .map(|(n, _)| n)
                            .collect::<Vec<_>>();
                        if names.is_empty() {
                            choose(
                                ui,
                                "No saved prompt sequences yet (Prompt sequence family › save one).",
                                &strings(&["Back"]),
                            )?;
                            None
                        } else {
                            choose(ui, "Send the next prompt of which prompt sequence?", &names)?
                                .map(|i| Step::NextPrompt(names[i].clone()))
                        }
                    }
                };
                if let Some(step) = step {
                    Action::Sequence(vec![step.clone()]).validate()?;
                    steps.push(step);
                }
            }
            Some(0) => {
                return Err(format!("a sequence holds at most {MAX_SEQUENCE_STEPS} steps").into());
            }
            Some(1) if steps.is_empty() => {
                return Err("validation: add at least one step".into());
            }
            Some(1) => return Ok(Some(steps)),
            Some(_) => return Ok(None),
            None => match choose(
                ui,
                &format!("Step {}: {}", index + 1, steps[index].description()),
                &strings(&["Move up", "Move down", "Remove", "Back"]),
            )? {
                Some(0) if index > 0 => steps.swap(index, index - 1),
                Some(1) if index + 1 < steps.len() => steps.swap(index, index + 1),
                Some(2) => {
                    steps.remove(index);
                }
                _ => {}
            },
        }
    }
}

/// v7.9 ticket 13: keep `steps` in the saved step sequences under a name (asks before
/// replacing one); the whole config is checked, so a cycle is refused by name and the last
/// valid file stays.
fn save_step_sequence(ui: &mut impl Ui, path: &Path, steps: &[crate::actions::Step]) -> Result<()> {
    if steps.is_empty() {
        return Err("validation: add at least one step".into());
    }
    let Some(name) = text_entry(ui, "Name for these steps (letters, digits, - and _)", "")? else {
        return Ok(());
    };
    let name = name.trim().to_owned();
    if !mappings::simple_name(&name) {
        return Err("validation: a saved step sequence's name is letters, digits, - and _".into());
    }
    store_step_sequence(ui, path, &name, steps, true)
}

/// Keep `steps` as saved step sequence `name`; `ask` before replacing one (v7.9 ticket 68:
/// Edit steps doesn't ask).
fn store_step_sequence(
    ui: &mut impl Ui,
    path: &Path,
    name: &str,
    steps: &[crate::actions::Step],
    ask: bool,
) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    match config.step_sequences.iter().position(|(n, _)| *n == name) {
        None if !ask => {
            return Err(format!(
                "file I/O: saved step sequence {name} was renamed or deleted meanwhile; nothing saved"
            )
            .into());
        }
        Some(at) => {
            if ask
                && question(
                    ui,
                    &format!(
                        "Replace saved step sequence {name}? Every sequence that runs it changes too."
                    ),
                    &strings(&["Cancel", "Replace"]),
                )? != Some(1)
            {
                return Ok(());
            }
            config.step_sequences[at].1 = steps.to_vec();
        }
        None => config
            .step_sequences
            .push((name.to_owned(), steps.to_vec())),
    }
    // v7.9 ticket 81: controls that run it unheld while it now holds a step that must be
    // held: list them and ask to hold them all, in the same save.
    let library = config.step_sequences.clone();
    let unheld = |m: &Mapping| !m.risky && mappings::held_run(&library, &m.action).is_some();
    let program = ui.program();
    // v7.9 ticket 98: named like the uses list (ticket 55), from the verified program only.
    let runner_name = |m: &Mapping| m.uses_name(program.as_ref());
    let mut runners = (config.mappings.iter().filter(|m| unheld(m)))
        .map(runner_name)
        .collect::<Vec<_>>();
    for profile in &config.profiles {
        runners.extend(
            (profile.mappings.iter().filter(|m| unheld(m)))
                .map(|m| format!("{} in profile {}", runner_name(m), profile.name)),
        );
    }
    if !runners.is_empty() {
        if question(
            ui,
            &format!(
                "{name} now holds a step that must be held for one second, and these run it \
                 without the hold: {}. Hold every pad that runs it? Nothing is saved otherwise.",
                runners.join(", ")
            ),
            &strings(&["Cancel", "Hold every pad that runs it"]),
        )? != Some(1)
        {
            return Ok(());
        }
        let controls = (config.mappings.iter_mut()).chain(
            config
                .profiles
                .iter_mut()
                .flat_map(|p| p.mappings.iter_mut()),
        );
        for m in controls.filter(|m| unheld(m)) {
            m.risky = true;
        }
    }
    config.validate().map_err(stage(Stage::Validation))?;
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))?;
    ui.applied().map_err(stage(Stage::ControllerIo))?;
    if ask {
        choose(
            ui,
            &format!("Saved as {name}: Add step › Saved step sequence runs it."),
            &strings(&["Back"]),
        )?;
    }
    Ok(())
}

/// v7.9 ticket 68: the saved step sequences, each with its step count and where it runs;
/// open one to edit its steps, rename or delete it. A rename or delete is one atomic save.
/// Logs the renames made here or in an editor opened from here, in order (old, new).
fn saved_step_sequences(
    ui: &mut impl Ui,
    path: &Path,
    renamed: &mut Vec<(String, String)>,
) -> Result<()> {
    use crate::actions::Step;
    loop {
        let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        if config.step_sequences.is_empty() {
            choose(
                ui,
                "No saved step sequences yet: build one, then \"Save these steps by name\".",
                &strings(&["Back"]),
            )?;
            return Ok(());
        }
        // v7.9 ticket 131: a row counts its uses, so it fits 80 columns; the opened one names them.
        let program = ui.program();
        let line = |index: usize, full: bool| {
            let (name, steps) = &config.step_sequences[index];
            let users = mappings::step_sequence_users(&config, name, program.as_ref());
            let used = match (users.len(), full) {
                (0, _) => "not used".to_owned(),
                (_, true) => format!("used by: {}", users.join(", ")),
                (n, false) => format!("used by {n}"),
            };
            format!("{name} ({} steps) · {used}", steps.len())
        };
        let rows = (0..config.step_sequences.len())
            .map(|i| line(i, false))
            .collect::<Vec<_>>();
        let Some(index) = choose(ui, "Saved step sequences", &rows)? else {
            return Ok(());
        };
        let (name, steps) = config.step_sequences[index].clone();
        let result = match choose(
            ui,
            &format!("Saved step sequence {}", line(index, true)),
            &strings(&["Edit steps", "Rename", "Delete", "Back"]),
        )? {
            Some(0) => match step_editor(ui, path, steps, renamed) {
                Ok(Some(steps)) => store_step_sequence(ui, path, &name, &steps, false),
                other => other.map(|_| ()),
            },
            Some(1) => (|| {
                let Some(new) = text_entry(ui, "New name (letters, digits, - and _)", &name)?
                else {
                    return Ok(());
                };
                if new.trim() == name {
                    return Ok(());
                }
                mappings::rename_step_sequence(&mut config, &name, new.trim())?;
                config.validate().map_err(stage(Stage::Validation))?;
                mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
                renamed.push((name.clone(), new.trim().to_owned()));
                ui.applied().map_err(stage(Stage::ControllerIo))
            })(),
            Some(2) => (|| {
                let runs = |s: &Step| matches!(s, Step::Run(n) if *n == name);
                let users = mappings::drop_steps(&mut config, &runs, |m| {
                    m.learned_name(program.as_ref())
                        .unwrap_or_else(|| m.name(None))
                })
                .map_err(stage(Stage::Validation))?;
                let warning = match users.is_empty() {
                    true => "Nothing runs it.".to_owned(),
                    false => format!(
                        "Used by: {}. Deleting removes those steps; a sequence left with no \
                         steps goes too and a control left with no steps is cleared.",
                        users.join(", ")
                    ),
                };
                if question(
                    ui,
                    &format!("Delete saved step sequence {name}?\n{warning}"),
                    &strings(&["Cancel", "Delete"]),
                )? != Some(1)
                {
                    return Ok(());
                }
                config.step_sequences.retain(|(n, _)| *n != name);
                config.validate().map_err(stage(Stage::Validation))?;
                mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
                if !users.is_empty() {
                    ui.applied().map_err(stage(Stage::ControllerIo))?;
                }
                Ok(())
            })(),
            _ => Ok(()),
        };
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}

/// A tmux window name made from a mapping's display name, e.g. "Bank A Pad 1" → "Bank-A-Pad-1".
fn window_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(80)
        .collect();
    if name.is_empty() {
        "command".into()
    } else {
        name
    }
}

/// The longest gap between a held key's repeats (GNOME's default interval is 30 ms).
const HELD_REPEAT: Duration = Duration::from_millis(150);
const STATUS_EVERY: Duration = Duration::from_millis(500);
/// v7.9 ticket 232: how long a run waits for a replugged Akai's MIDI port before pausing.
const PORT_GRACE: Duration = Duration::from_secs(5);

/// What a status pad's last press did: sent until the worker answers, then done or failed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Sent,
    Done,
    Failed,
}

/// v7.9 ticket 15: `YYYY-MM-DD HH:MM` local time now, for a single-use prompt's note.
fn sent_at() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let (y, m, d) = crate::usage::civil(crate::usage::today());
    format!(
        "{y:04}-{m:02}-{d:02} {}",
        clock(now.map_or(0, |t| t.as_secs()))
    )
}
/// The home folder, when HOME is an absolute path. In tests a temporary folder: no test may
/// write into the real home (v7.7 ticket 158).
fn home_dir() -> Option<PathBuf> {
    #[cfg(test)]
    return Some(
        std::env::temp_dir().join(format!("vibeconsole-test-home-{}", std::process::id())),
    );
    #[cfg(not(test))]
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}
/// v7.7 ticket 159: SGR mouse reporting, and v7.9 ticket 26: focus reporting, on while
/// VibeConsole draws and off whenever the terminal is handed back (quit, error, signal,
/// `$EDITOR`).
const REPORTS_ON: &str = "\x1b[?1000h\x1b[?1006h\x1b[?1004h";
const REPORTS_OFF: &str = "\x1b[?1004l\x1b[?1006l\x1b[?1000l";
/// v7.9 ticket 26: B held this long leaves Learn and Detect.
const LEAVE_HOLD: Duration = Duration::from_secs(1);
/// Shown only when neither source can say which window is in front (ticket 95; worded by 102).
const FOCUS_UNAVAILABLE: &str = "Menus from the controller: unavailable: neither this terminal nor \
     the window extension reports focus";
/// v7.9 ticket 26: the Xbox hint line while the controller drives the menus.
const PAD_MENU_HINTS: &str = "D-pad Move · Ⓐ Enter · Ⓑ Back · LB/RB Page";
/// A frame without its colour codes, as rows of what is on screen.
fn plain_rows(frame: &str) -> Vec<String> {
    let mut out = String::new();
    let mut chars = frame.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out.split('\n').map(String::from).collect()
}
/// What a click lands on (v7.7 ticket 159).
#[derive(Debug, PartialEq)]
enum Clicked {
    Tab(usize),
    Entry(usize),
}
/// A tab entry: its lines (one row, or an agent card) and what Enter does.
type Entry = (Vec<String>, Option<Open>);
/// A failed press stays failed until the next press; otherwise the derived state wins, so a
/// stopped process or killed server never shows a stale "running".
/// v9 ticket 05: `sample` None is no sample yet (checking), never unavailable.
fn status_word(phase: Option<Phase>, sample: Option<&Sample>) -> String {
    match (phase, sample) {
        (Some(Phase::Failed), _) => "failed".into(),
        (_, Some(Ok(Some(true)))) => "running".into(),
        (Some(Phase::Sent), _) => "sent".into(),
        (_, None) => "checking".into(),
        (_, Some(Err(why))) => format!("check failed: {why}"),
        (_, Some(Ok(None))) => "unavailable".into(),
        _ => "stopped".into(),
    }
}

fn agents_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut previous = None;
    loop {
        let config = mappings::load_config(path)?;
        let check = orca_folder_check(ui, previous, &config);
        let mut choices = config
            .agents
            .iter()
            .map(|a| {
                let host = match a.host {
                    mappings::Host::Tmux => format!("{} | tmux {}", a.launch, a.window),
                    mappings::Host::Orca => format!(
                        "Orca {} in {}",
                        a.launch,
                        a.dir.as_deref().unwrap_or("the default folder")
                    ),
                    mappings::Host::Herdr => "herdr".into(),
                    mappings::Host::AppServer => format!(
                        "app-server {} in {}",
                        a.launch,
                        a.dir.as_deref().unwrap_or("the default folder")
                    ),
                };
                let mark = check.mark(a.host, config.agent_directory(a).ok().flatten().as_deref());
                // Keep the warning visible when a narrow pane cuts the folder path.
                format!("{}{mark} | {host} | {}", a.name, ui.agent_words(a))
            })
            .collect::<Vec<_>>();
        choices.push("Add agent".into());
        choices.extend(crate::status::TOOLS.map(|tool| format!("{} status hooks", tool.name)));
        choices.push(format!(
            "Status lights: {} (tempo, arpeggiator and octave lights follow agent status)",
            if config.status_lights { "On" } else { "Off" }
        ));
        choices.push("Prompts".into());
        let mut title = String::from("Agents | tmux attach -t vibe");
        if let Some(notice) = check.notice() {
            title.push('\n');
            title.push_str(&notice);
        }
        let Some(index) = choose(ui, &title, &choices)? else {
            return Ok(());
        };
        previous = Some(check);
        agent_choice(ui, path, index)?;
    }
}
/// One row of the Agents list (v7.7 ticket 152: also a row of 3 Agents): agent `index`,
/// then Add agent, each agent tool's hooks (`status::TOOLS`), Status lights, Prompts.
fn agent_choice(ui: &mut impl Ui, path: &Path, index: usize) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let lights = config.agents.len() + crate::status::TOOLS.len() + 1;
    if index == lights + 1 {
        prompts_menu(ui, path)?;
        return Ok(());
    }
    if index == lights {
        config.status_lights = !config.status_lights;
        if let Err(error) = mappings::save_config(path, &config) {
            not_saved(ui, &error)?;
        }
        return Ok(());
    }
    // v7.8 ticket 74: one row per agent tool, after the agents.
    if let Some(tool) = (index.checked_sub(config.agents.len() + 1))
        .and_then(|i| crate::status::TOOLS.get(i))
        .copied()
    {
        let hooks = tool.hooks();
        let (words, install) = tool.install_words();
        let shown = if tool.shows_hooks() {
            format!("\n\n{hooks}")
        } else {
            String::new()
        };
        let text = format!("{}\n{words}{shown}", tool.hooks_status());
        match question(ui, &text, &strings(&[install, "Copy with wl-copy", "Back"]))? {
            Some(0) => match tool.install_hooks().and_then(|note| {
                if !tool.statusline {
                    return Ok(note);
                }
                // v7.7 ticket 162: Claude Code's status line reports context and tokens.
                let line = crate::status::install_statusline(
                    &tool.hooks_file()?,
                    &crate::runtime::statusline_saved()?,
                )
                .unwrap_or_else(|e| format!("Status line not changed: {e}"));
                Ok(format!("{note}\n{line}"))
            }) {
                Ok(note) => {
                    choose(ui, &note, &strings(&["Back"]))?;
                }
                Err(error) => not_saved(ui, &error)?,
            },
            Some(1) => crate::actions::copy_text(&hooks)?,
            _ => {}
        }
        return Ok(());
    }
    let existing = config.agents.get(index).cloned();
    let operation = if existing.is_some() {
        let mut rows = strings(&["Edit", "Remove"]);
        if existing.as_ref().map(|a| a.host) == Some(mappings::Host::Orca) {
            rows.push("Choose session".into());
        }
        let session = rows.len();
        rows.push("Back".into());
        let picked = choose(ui, "Agent", &rows)?;
        if session == 3 && picked == Some(2) {
            return choose_orca_session(ui, path, index, true);
        }
        picked
    } else {
        Some(0)
    };
    if operation == Some(1) {
        if question(
            ui,
            "Remove this agent? Its prompt mappings become invalid.",
            &strings(&["Cancel", "Remove"]),
        )? == Some(1)
        {
            let removed = config.agents.remove(index);
            // v7.8 ticket 28: its devices go back to every agent, in the same save.
            for follows in &mut config.device_lights.follows {
                if follows.as_deref() == Some(removed.name.as_str()) {
                    *follows = None;
                }
            }
            if let Err(error) = mappings::save_config(path, &config) {
                not_saved(ui, &error)?;
            }
        }
        return Ok(());
    }
    if operation != Some(0) {
        return Ok(());
    }
    let Some(name) = text_entry(ui, "Agent name", existing.as_ref().map_or("", |a| &a.name))?
    else {
        return Ok(());
    };
    // v7 ticket 49: where the agent lives. T3 Code has no supported way to send a prompt.
    let hosts = mappings::Host::ALL;
    let Some(host) = choose_saved(
        ui,
        "Where does this agent live?",
        strings(&[
            "tmux (VibeConsole starts it in its own tmux window)",
            "Orca (a terminal in an Orca workspace; started with orca agent launch)",
            "herdr (an agent herdr runs, by its herdr name; start it in herdr)",
            "app-server (Codex only: VibeConsole runs it with codex app-server in its folder)",
            "T3 Code",
        ]),
        existing
            .as_ref()
            .and_then(|a| hosts.iter().position(|h| *h == a.host)),
    )?
    else {
        return Ok(());
    };
    let Some(&host) = hosts.get(host) else {
        not_saved(
            ui,
            &"validation: T3 Code can't host an agent: it has no supported way to send a prompt (no CLI); use tmux, Orca or herdr",
        )?;
        return Ok(());
    };
    let (launch, window, dir) = match host {
        mappings::Host::Herdr => (name.clone(), name.clone(), String::new()),
        _ => {
            let orca = host.backend().workspaces;
            let app_server = host.backend().threads;
            let Some(launch) = text_entry(
                ui,
                if orca {
                    "Orca agent kind (e.g. claude, codex)"
                } else if app_server {
                    "Launch command (codex)"
                } else {
                    "Launch command"
                },
                existing.as_ref().map_or("", |a| &a.launch),
            )?
            else {
                return Ok(());
            };
            let window = if orca || app_server {
                name.clone()
            } else {
                let Some(window) = text_entry(
                    ui,
                    "tmux window name",
                    existing.as_ref().map_or("", |a| &a.window),
                )?
                else {
                    return Ok(());
                };
                window
            };
            let Some(dir) = text_entry(
                ui,
                if orca {
                    "Orca workspace folder (absolute path or ${NAME}; empty uses the Settings default)"
                } else if app_server {
                    "Codex's folder (absolute path or ${NAME}; empty uses the Settings default)"
                } else {
                    "Working directory (absolute path or ${NAME}; empty uses the Settings default)"
                },
                existing
                    .as_ref()
                    .and_then(|a| a.dir.as_deref())
                    .unwrap_or(""),
            )?
            else {
                return Ok(());
            };
            (launch, window, dir)
        }
    };
    let defaults = mappings::Agent::new(&name, &launch, &window).ok();
    let light = existing.as_ref().or(defaults.as_ref());
    let Some(octave) = number(
        ui,
        "Status light octave (−4..−1 or +1..+4; Claude +1, Codex −1; tempo is set per state in Status light patterns)",
        light.map_or(1, |a| a.octave.into()),
        -4,
        4,
    )?
    else {
        return Ok(());
    };
    let mut dir = dir;
    loop {
        let mut unchecked = None;
        let mut refused = false;
        let saved = (|| -> Result<()> {
            let mut agent = mappings::Agent::new(&name, &launch, &window)?;
            agent.octave = crate::status::valid_octave(octave.try_into()?)?;
            agent.host = host;
            if !dir.trim().is_empty() {
                existing_directory(&dir, &config)?;
                agent.dir = Some(dir.clone());
            }
            if host.backend().workspaces {
                let folder = config.agent_directory(&agent)?;
                let checked = check_orca_agent_folder(ui, &name, folder.as_deref());
                refused = folder.is_some() && checked.is_err();
                unchecked = checked?;
            }
            if let Some(old) = &existing
                && (old.host, &old.launch, &old.dir) == (agent.host, &agent.launch, &agent.dir)
            {
                agent.session = old.session.clone();
            }
            if let Some(old) = &existing {
                // v7.8 ticket 28: a rename keeps the devices that follow it, in the same save.
                for follows in &mut config.device_lights.follows {
                    if follows.as_deref() == Some(old.name.as_str()) {
                        *follows = Some(agent.name.clone());
                    }
                }
                config.agents[index] = agent;
            } else {
                config.agents.push(agent);
            }
            mappings::save_config(path, &config)
        })();
        match (saved, unchecked) {
            (Err(error), _) => {
                // v7.9 ticket 127: a folder Orca refused offers the ones it has; a pick goes
                // through the same check and save again.
                let folders = if refused {
                    orca_workspace_folders(ui)
                } else {
                    Vec::new()
                };
                if folders.is_empty() {
                    not_saved(ui, &error)?;
                } else if let Some(picked) = choose_orca_workspace(
                    ui,
                    &error,
                    folders,
                    &config,
                    existing.as_ref().map(|agent| agent.name.as_str()),
                )? {
                    dir = picked;
                    continue;
                }
            }
            (Ok(()), Some(notice)) => {
                choose(ui, &notice, &strings(&["Back"]))?;
            }
            (Ok(()), None) if host.backend().workspaces => {
                choose_orca_session(ui, path, index, false)?;
            }
            (Ok(()), None) => {}
        }
        return Ok(());
    }
}

/// v9 ticket 102: which Orca session agent `index` is, among the live ones of its kind in its
/// folder. Saved by Orca's ID, so a new title changes nothing. Not `asked` (after a save): only
/// when there is something to choose.
fn choose_orca_session(ui: &mut impl Ui, path: &Path, index: usize, asked: bool) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let agent = config.agents.get(index).ok_or("no such agent")?;
    if !asked && agent.session.is_some() {
        return Ok(());
    }
    let folder = config.agent_directory(agent)?.unwrap_or_default();
    #[cfg(test)]
    let program: Result<String> = Ok("orca".into()); // scripted runners never start it
    #[cfg(not(test))]
    let program = crate::actions::orca_program();
    let live = program
        .and_then(|orca| {
            ui.run(&[
                "timeout",
                "--kill-after=1",
                "3",
                &orca,
                "worktree",
                "ps",
                "--json",
            ])
        })
        .ok()
        .and_then(|reply| crate::status::orca_live_sessions(&reply));
    let Some(live) = live else {
        return match asked {
            true => not_saved(ui, &format!("process: {ORCA_NO_ANSWER}")),
            false => Ok(()),
        };
    };
    let sessions = (live.iter())
        // Without a folder of its own it matches anywhere, as `orca_place` does.
        .filter(|s| {
            s.kind == agent.launch
                && (agent.dir.is_none() || Path::new(&s.workspace).starts_with(&folder))
        })
        .filter_map(|s| Some((s.id.clone()?, s)))
        .collect::<Vec<_>>();
    if !asked && sessions.len() < 2 {
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut rows = vec![format!("None: the only {} session running", agent.launch)];
    rows.extend(sessions.iter().map(|(_, s)| {
        let mut row = format!(
            "{} · {}",
            s.title.as_deref().unwrap_or("(no title)"),
            s.state.label()
        );
        if let Some(at) = s.updated {
            let age = now.saturating_sub(Duration::from_millis(at));
            row += &format!(" · {}", age_text(age));
        }
        if s.workspace != folder {
            row += &format!(" · {}", folder_name(&s.workspace));
        }
        row
    }));
    let mut title = format!(
        "Which session is {}?\nIts state, jumps and prompts follow the one you choose.",
        agent.name
    );
    let saved = match &agent.session {
        None => Some(0),
        Some(id) => sessions
            .iter()
            .position(|(live, _)| live == id)
            .map(|at| at + 1),
    };
    if let (None, Some(id)) = (saved, &agent.session) {
        title += &match crate::status::orca_session(&live, &agent.launch, id) {
            Err(error) => format!("\n{error}"),
            Ok(_) => "\nThe session chosen before has ended.".into(),
        };
    }
    let Some(picked) = choose_saved(ui, &title, rows, saved)? else {
        return Ok(());
    };
    config.agents[index].session = picked.checked_sub(1).map(|at| sessions[at].0.clone());
    if let Err(error) = mappings::save_config(path, &config) {
        not_saved(ui, &error)?;
    }
    Ok(())
}

/// v7.9 ticket 127: the folders Orca has as workspaces (`orca worktree list`, 3 s at most,
/// through the injected runner), read from each row's `path` only. Review checkouts Orca
/// keeps inside a repo's `.git` and folders not on this disk are left out. Empty when Orca
/// can't be asked.
fn orca_workspace_folders(ui: &mut impl Ui) -> Vec<String> {
    #[cfg(test)]
    let program = String::from("orca"); // scripted runners never start it
    #[cfg(not(test))]
    let Ok(program) = crate::actions::orca_program() else {
        return Vec::new();
    };
    let args = [
        "timeout",
        "--kill-after=1",
        "3",
        &program,
        "worktree",
        "list",
        "--json",
    ];
    let reply: serde_json::Value = (ui.run(&args).ok())
        .and_then(|output| serde_json::from_str(&output).ok())
        .unwrap_or_default();
    let Some(rows) = reply["result"]["worktrees"].as_array() else {
        return Vec::new();
    };
    (rows.iter())
        .filter_map(|row| row["path"].as_str())
        .filter(|path| !path.contains("/.git/") && Path::new(path).is_dir())
        .map(String::from)
        .collect()
}

fn choose_orca_workspace(
    ui: &mut impl Ui,
    error: &dyn std::fmt::Display,
    folders: Vec<String>,
    saved: &mappings::Config,
    editing: Option<&str>,
) -> Result<Option<String>> {
    let mut users = BTreeMap::<_, Vec<_>>::new();
    for agent in &saved.agents {
        if agent.host.backend().workspaces
            && Some(agent.name.as_str()) != editing
            && let Ok(Some(folder)) = saved.agent_directory(agent)
        {
            users.entry(folder).or_default().push(agent.name.as_str());
        }
    }
    let width = ui.width().saturating_sub(7); // menu padding and cursor
    let mut labels = folders
        .iter()
        .map(|folder| {
            let Some(agents) = users.get(folder) else {
                return folder.clone();
            };
            let note = format!(" · used by {}", agents.join(", "));
            let path_width = width.saturating_sub(note.chars().count()).max(width / 3);
            let path = crate::screen::fit(folder, path_width);
            if path.trim_end() == folder {
                format!("{folder}{note}")
            } else {
                let tail = crate::screen::fit(&format!("…/{}", folder_name(folder)), path_width);
                format!("{}{note}", tail.trim_end())
            }
        })
        .collect::<Vec<_>>();
    labels.push("Back".into());
    let title = format!("Not saved: {error}\nOrca has these folders open:");
    let choice = choose(ui, &title, &labels)?;
    Ok(choice.and_then(|index| folders.into_iter().nth(index)))
}

/// With a folder present, an error means Orca confirmed that it isn't a workspace.
fn check_orca_agent_folder(
    ui: &mut impl Ui,
    name: &str,
    folder: Option<&str>,
) -> Result<Option<String>> {
    let folder = folder.ok_or_else(|| {
        format!("validation: Orca agent {name} needs a folder (its Orca workspace)")
    })?;
    match orca_workspace(ui, folder) {
        Ok(true) => Ok(None),
        Ok(false) => Err(format!(
            "validation: Orca agent {name}: {folder} isn't an Orca workspace; pick a project folder Orca has open"
        ).into()),
        Err(e) => Ok(Some(format!("Saved {name}; folder not checked ({folder}): {e}"))),
    }
}

/// Retry the whole proposed save after each replacement. Back returns false without saving.
fn save_changed_agent_folders(
    ui: &mut impl Ui,
    path: &Path,
    current: &mappings::Config,
    next: mappings::Config,
) -> Result<bool> {
    let save = &mut |next: &_| mappings::save_config(path, next);
    save_with_agent_folders(ui, current, next, save)
}
/// The same, saved by `save`.
fn save_with_agent_folders(
    ui: &mut impl Ui,
    current: &mappings::Config,
    mut next: mappings::Config,
    save: &mut dyn FnMut(&mappings::Config) -> Result<()>,
) -> Result<bool> {
    let mut picked = BTreeSet::new();
    'retry: loop {
        let mut unchecked = Vec::new();
        let mut moved = Vec::new();
        for (index, agent) in next
            .agents
            .iter()
            .enumerate()
            .filter(|(_, a)| a.host.backend().workspaces)
        {
            let folder = next.agent_directory(agent)?;
            let previous = current
                .agents
                .iter()
                .find(|a| a.name == agent.name && a.host.backend().workspaces)
                .map(|a| current.agent_directory(a))
                .transpose()?;
            // A picked folder still needs a fresh check if it matches the agent's old folder.
            if previous.as_ref() == Some(&folder) && !picked.contains(&index) {
                continue;
            }
            // v9 ticket 102: the session chosen in the old folder isn't this one's.
            if previous.as_ref() != Some(&folder)
                && (current.agents.iter())
                    .any(|a| a.name == agent.name && a.session == agent.session)
            {
                moved.push(index);
            }
            match check_orca_agent_folder(ui, &agent.name, folder.as_deref()) {
                Ok(notice) => unchecked.extend(notice),
                Err(error) if folder.is_some() => {
                    let folders = orca_workspace_folders(ui);
                    if folders.is_empty() {
                        return Err(error);
                    }
                    let Some(dir) =
                        choose_orca_workspace(ui, &error, folders, current, Some(&agent.name))?
                    else {
                        return Ok(false);
                    };
                    existing_directory(&dir, &next).map_err(stage(Stage::Validation))?;
                    next.agents[index].dir = Some(dir);
                    picked.insert(index);
                    continue 'retry;
                }
                Err(error) => return Err(error),
            }
        }
        for index in moved {
            next.agents[index].session = None;
        }
        save(&next)?;
        if !unchecked.is_empty() {
            choose(ui, &unchecked.join("\n"), &strings(&["Back"]))?;
        }
        return Ok(true);
    }
}

/// [`OrcaFolderCheck`] for `config`: `previous` while its folders are the same.
fn orca_folder_check(
    ui: &mut impl Ui,
    previous: Option<OrcaFolderCheck>,
    config: &mappings::Config,
) -> OrcaFolderCheck {
    let folders = config
        .agents
        .iter()
        .filter(|agent| agent.host.backend().workspaces)
        .filter_map(|agent| config.agent_directory(agent).ok().flatten())
        .collect();
    previous
        .filter(|check| check.folders == folders)
        .unwrap_or_else(|| {
            let (refused, unchecked) = check_orca_folders(ui, &folders);
            OrcaFolderCheck {
                folders,
                refused,
                unchecked,
            }
        })
}

const ORCA_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
const ORCA_NO_ANSWER: &str = "Orca didn't answer (is it running?)";

/// One request per folder, with one deadline for the entire list.
fn check_orca_folders(
    ui: &mut impl Ui,
    folders: &BTreeSet<String>,
) -> (BTreeSet<String>, Option<String>) {
    let mut refused = BTreeSet::new();
    if folders.is_empty() {
        return (refused, None);
    }
    let program = match orca_ui_program() {
        Ok(program) => program,
        Err(error) => return (refused, Some(error.to_string())),
    };
    let deadline = Instant::now() + ORCA_CHECK_TIMEOUT;
    let (send, recv) = std::sync::mpsc::channel();
    for folder in folders {
        let worktree = format!("path:{folder}");
        let probe =
            ui.orca_workspace_probe(&orca_workspace_args(&program, &worktree, "--signal=KILL"));
        let send = send.clone();
        let folder = folder.clone();
        // A failed spawn or an expired command contributes no answer.
        let _ = std::thread::Builder::new().spawn(move || {
            if Instant::now() < deadline
                && let Some(has_workspace) = probe()
                && Instant::now() < deadline
            {
                let _ = send.send((folder, has_workspace));
            }
        });
    }
    drop(send);
    let mut answered = 0;
    for _ in folders {
        let Ok((folder, has_workspace)) =
            recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        answered += 1;
        if !has_workspace {
            refused.insert(folder);
        }
    }
    let unchecked = if answered == folders.len() {
        None
    } else if answered == 0 {
        Some(ORCA_NO_ANSWER.to_owned())
    } else {
        Some("some workspace requests got no reply".into())
    };
    (refused, unchecked)
}

/// v7.9 ticket 67: whether Orca has `folder` as a workspace (`orca worktree show`, 3 s at
/// most, through the injected runner; the folder is one argument). Ok(false): Orca refused
/// it; Err: Orca couldn't be asked.
fn orca_workspace(ui: &mut impl Ui, folder: &str) -> Result<bool> {
    let program = orca_ui_program()?;
    let worktree = format!("path:{folder}");
    orca_workspace_answer(ui.run(&orca_workspace_args(&program, &worktree, "--kill-after=1")))
        .ok_or_else(|| ORCA_NO_ANSWER.into())
}

fn orca_ui_program() -> Result<String> {
    #[cfg(test)]
    return Ok("orca".into()); // scripted runners never start it
    #[cfg(not(test))]
    crate::actions::orca_program()
}

fn orca_workspace_args<'a>(program: &'a str, worktree: &'a str, signal: &'a str) -> [&'a str; 9] {
    [
        "timeout",
        signal,
        "3",
        program,
        "worktree",
        "show",
        "--worktree",
        worktree,
        "--json",
    ]
}

fn orca_workspace_answer(reply: Result<String>) -> Option<bool> {
    let (output, succeeded) = match reply {
        Ok(output) => (output, true),
        Err(error) => (error.to_string(), false),
    };
    // The runner prefixes Orca's refusal JSON with the command name on exit 1.
    let json = output.strip_prefix("timeout: ").unwrap_or(&output);
    let reply: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    if reply["ok"] == false && reply["error"]["code"] == "selector_not_found" {
        Some(false)
    } else if succeeded && reply["ok"] == true {
        Some(true)
    } else {
        None
    }
}

/// A rejected Settings/Agents/Prompts entry: nothing changed, so a note, not a failure that pauses.
fn not_saved(ui: &mut impl Ui, error: &dyn std::fmt::Display) -> Result<()> {
    let error = stage(Stage::Validation)(error);
    choose(ui, &format!("Not saved: {error}"), &strings(&["Back"]))?;
    Ok(())
}

/// A directory field that must exist now (checked before saving).
fn existing_directory(dir: &str, config: &mappings::Config) -> Result<String> {
    let expanded = mappings::absolute_directory(dir, config)?;
    if !Path::new(&expanded).is_dir() {
        return Err(format!("validation: directory {expanded} is missing").into());
    }
    Ok(expanded)
}

/// The old Settings list, kept for the tests that open a Settings row by its place in it;
/// since v7.7 ticket 150 each row is a tab row that calls [`setting`].
#[cfg(test)]
fn settings_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let config = mappings::load_config(path)?;
        let rows = vec![
            format!(
                "Default agent directory: {}",
                config
                    .agent_dir
                    .as_deref()
                    .unwrap_or("not set (tmux default)")
            ),
            format!(
                "Start Wispr Flow with VibeConsole: {} (takes effect next launch)",
                if config.start_flow { "On" } else { "Off" }
            ),
            format!(
                "Startup variables ({}): exported into tmux sessions and commands",
                config.env.len()
            ),
            format!(
                "User variables ({}): ${{NAME}} in commands and directories",
                config.vars.len()
            ),
            format!(
                "Status light sources ({} folders; every other session {}): agents outside VibeConsole's tmux",
                config.light_folders.len(),
                if config.light_other_on { "On" } else { "Off" }
            ),
            format!(
                "Status light patterns (slow {} BPM, fast {} BPM): what each agent state shows",
                config.light_patterns.slow, config.light_patterns.fast
            ),
            login_row(ui),
            format!(
                "MIDI device: {} (takes effect next launch)",
                config.midi_active.as_deref().unwrap_or("Akai MPK mini 3")
            ),
            format!(
                "Xbox tuning: stick dead zone {}%, triggers fire at {}%",
                config.tuning.dead_zone, config.tuning.trigger
            ),
            format!(
                "Favourites ({}): ★ assignments and profiles, listed first",
                config.favourites.len()
            ),
            "Presets: save the whole setup by name, load it later".to_string(),
        ];
        let Some(choice) = choose(ui, "Settings", &rows)? else {
            return Ok(());
        };
        // v7.8 ticket 74: App profiles (9) is only the 6 Apps & profiles tab now.
        setting(ui, path, choice + usize::from(choice >= 9))?;
    }
}

/// v7.9 ticket 44: what to say when `spd-say` isn't installed.
const SPD_SAY_MISSING: &str =
    "spd-say isn't installed: install it with sudo dnf install speech-dispatcher-utils";
/// v7.9 ticket 44: 3 Agents › Spoken feedback: each phrase switched on or off (Enter), saved
/// at once. Turning one on without `spd-say` on PATH is refused, naming what to install.
fn spoken_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut at = 0;
    loop {
        let mut config = mappings::load_config(path)?;
        let mut rows = (Spoken::ALL.iter())
            .map(|switch| {
                let on = config.look.spoken.contains(switch);
                format!("[{}] {}", if on { "x" } else { " " }, switch.row())
            })
            .collect::<Vec<_>>();
        rows.push("Back".into());
        let Some(row) = pick(
            ui,
            "Spoken feedback: VibeConsole says these out loud with spd-say, one at a time (never prompt text). Enter switches one.",
            &rows,
            at,
            false,
        )?
        else {
            return Ok(());
        };
        let Some(&switch) = Spoken::ALL.get(row) else {
            return Ok(());
        };
        at = row;
        let spoken = &mut config.look.spoken;
        if let Some(i) = spoken.iter().position(|s| *s == switch) {
            spoken.remove(i);
        } else {
            let (path_var, _, _) = ui.lookup_env();
            if !mappings::executable_on_path(&path_var, SPEAK) {
                return Err(format!("validation: unavailable: {SPD_SAY_MISSING}").into());
            }
            // In `Spoken::ALL` order, so the file reads the same way each time.
            spoken.push(switch);
            spoken.sort_by_key(|s| Spoken::ALL.iter().position(|a| a == s));
        }
        mappings::save_config(path, &config).map_err(stage(Stage::FileIo))?;
    }
}

/// Settings row `choice` (v7.7 ticket 150: also opened from its tab); a failure is shown as
/// "Not saved" and leaves the file as it was.
fn setting(ui: &mut impl Ui, path: &Path, choice: usize) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let result = match choice {
        0 => {
            let Some(dir) = text_entry(
                ui,
                "Default agent directory (absolute path or ${NAME}; empty clears)",
                config.agent_dir.as_deref().unwrap_or(""),
            )?
            else {
                return Ok(());
            };
            (|| {
                let mut next = config.clone();
                next.agent_dir = if dir.trim().is_empty() {
                    None
                } else {
                    existing_directory(&dir, &config)?;
                    Some(dir)
                };
                save_changed_agent_folders(ui, path, &config, next).map(|_| ())
            })()
        }
        1 => {
            config.start_flow = !config.start_flow;
            mappings::save_config(path, &config)
        }
        2 | 3 => variables_menu(ui, path, choice == 3),
        4 => light_sources_menu(ui, path),
        5 => light_patterns_menu(ui, path),
        6 => login_menu(ui),
        7 => midi_device_menu(ui, path),
        8 => tuning_menu(ui, path),
        10 => favourites_menu(ui, path),
        12 => sound_menu(ui, path),
        13 => installer_menu(ui, path),
        14 => spoken_menu(ui, path),
        15 => hard_level_menu(ui, path),
        16 => flow_shortcut_menu(ui, path),
        17 => tmux_app_menu(ui, path),
        18 => dictation_menu(ui, path),
        21 => passwords_menu(ui, path),
        22 => dictation_health(ui, path),
        23 => categories_menu(ui, path),
        _ => presets_menu(ui, path),
    };
    if let Err(error) = result {
        not_saved(ui, &error)?;
    }
    Ok(())
}

/// v7.9 ticket 33: 8 System › Hold to talk › Push-to-talk shortcut. VibeConsole can't read
/// Flow's own setting, so the user records the same shortcut here with the shortcut recorder;
/// Hold to talk holds it. Clear removes it (Hold to talk then refuses, saying why).
fn flow_shortcut_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let now = match config.flow_shortcut.is_empty() {
        true => "none recorded".to_owned(),
        false => config.flow_shortcut.join("+"),
    };
    // wispr-flow ticket 03: checked only while Flow is the Dictation app (ticket 11).
    let desktop = match config.dictation.repairable() {
        true => ui.flow_shortcuts(),
        false => crate::flow::Shortcuts::Any,
    };
    let limit = match (desktop.verdict(&config.flow_shortcut), &desktop) {
        (crate::flow::Verdict::Bad(why, approved), _) => {
            format!("\n{why}. {}", flow_shortcut_advice(approved.as_deref()))
        }
        (crate::flow::Verdict::Unverified(why), _) => format!("\nNot verified: {why}."),
        (_, crate::flow::Shortcuts::Portal(Ok(approved))) => format!(
            "\nThe desktop approved {} for Flow's push-to-talk.",
            approved.shown()
        ),
        _ => String::new(),
    };
    let title = format!(
        "Push-to-talk shortcut: {now}{limit}\nVibeConsole can't read Wispr Flow's own setting: record the shortcut Flow uses for push-to-talk (Flow › Settings › Shortcuts). Hold to talk holds it while its control is held."
    );
    let rows = strings(&["Record or select the shortcut", "Clear", "Back"]);
    config.flow_shortcut = match choose(ui, &title, &rows)? {
        Some(0) => match shortcut(ui, &config.flow_shortcut)? {
            Some(ShortcutInput::Selected(keys)) => keys,
            Some(ShortcutInput::Recorded(steps)) => match steps.as_slice() {
                [crate::actions::Step::Keys(keys)] => keys.clone(),
                _ => {
                    return Err(
                        "validation: Flow's push-to-talk shortcut is one chord; record it again"
                            .into(),
                    );
                }
            },
            None => return Ok(()),
        },
        Some(1) => Vec::new(),
        _ => return Ok(()),
    };
    mappings::flow_rules(&config.flow_shortcut).map_err(stage(Stage::Validation))?;
    if let Err(why) = desktop.check(&config.flow_shortcut) {
        let mut rows = vec![format!("Keep {now} (nothing is saved)")];
        rows.extend((crate::flow::COMPATIBLE.iter()).map(|keys| format!("Use {}", keys.join("+"))));
        let refusal = [
            format!("Not saved: {}", stage(Stage::Validation)(why)),
            "Use saves it in VibeConsole only: set the same shortcut in Flow (Flow › Settings › Shortcuts).".into(),
        ];
        let picked = question_listing(ui, &refusal.join("\n"), "See why", &refusal, 2, &rows)?;
        let Some(keys) = picked.and_then(|i| crate::flow::COMPATIBLE.get(i.checked_sub(1)?)) else {
            return Ok(());
        };
        config.flow_shortcut = crate::actions::strings(keys);
    }
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
/// wispr-flow tickets 03, 08: what to do about a saved shortcut Flow can't hear here:
/// `approved` is the one the desktop gave it, when known.
fn flow_shortcut_advice(approved: Option<&str>) -> String {
    if let Some(approved) = approved {
        return format!(
            "Record {approved} in 8 System › Hold to talk › Push-to-talk shortcut, or change it in Flow (Flow › Settings › Shortcuts) and approve it in the desktop's dialog."
        );
    }
    let [a, b] = crate::flow::COMPATIBLE.map(|keys| keys.join("+"));
    format!(
        "Set {a} or {b} in Flow (Flow › Settings › Shortcuts), then record the same one in 8 System › Hold to talk › Push-to-talk shortcut."
    )
}
/// v9 ticket 05: 8 System › Hold to talk › Dictation health: doctor's dictation lines, read
/// when it opens, on Refresh and after another Dictation app is picked. Read only: it starts,
/// repairs and saves nothing itself.
fn dictation_health(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let Some(lines) = ui.dictation_health(&config)? else {
            return Ok(());
        };
        let problems = lines.iter().filter(|l| l.starts_with("Problem · ")).count();
        let head = match problems {
            0 => "Nothing found that stops it. Only a test in an editor shows it types.".to_owned(),
            1 => "Not ready: 1 problem below, with what to do.".to_owned(),
            n => format!("Not ready: {n} problems below, each with what to do."),
        };
        let lines = (lines.iter())
            .map(|l| {
                l.strip_prefix("Problem · ")
                    .map_or(l.clone(), |p| format!("! {p}"))
            })
            .collect::<Vec<_>>();
        // Rows, so a narrow terminal scrolls them instead of cutting them short.
        let rows = wrapped_rows(ui, &lines);
        let actions = strings(&["Refresh", "Dictation app…", "Back"]);
        let title = format!("Dictation health\n{head}");
        match choose_at(ui, &title, &[&rows[..], &actions].concat(), rows.len())? {
            Some(at) if at == rows.len() + 1 => dictation_menu(ui, path)?,
            Some(at) if at == rows.len() + 2 => return Ok(()),
            Some(_) => {} // Refresh, or a line: read again
            None => return Ok(()),
        }
    }
}
/// v7.9 ticket 106: 8 System › Hold to talk › Dictation app: what Hold to talk drives. Wispr
/// Flow holds its recorded shortcut; Handy is toggled (`handy --toggle-transcription`) on the
/// press and the release.
fn dictation_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let title = format!(
        "Dictation app: {}\nWispr Flow uses its recorded push-to-talk shortcut. Handy and OpenWhispr toggle recording on press and release. On GNOME, set OpenWhispr's Activation Mode to toggle for controller Hold to talk. Leave OpenWhispr idle before pressing the control. Vocalinux starts on the press and stops on the release; turn on External Activation in Vocalinux (Settings → Shortcuts), and on GNOME set its Clipboard Paste Shortcut to Ctrl+Shift+V.",
        config.dictation.name()
    );
    let mut rows: Vec<String> = mappings::Dictation::ALL
        .iter()
        .map(|d| d.name().to_owned())
        .collect();
    rows.push("Back".into());
    let Some(&picked) = choose(ui, &title, &rows)?.and_then(|i| mappings::Dictation::ALL.get(i))
    else {
        return Ok(());
    };
    config.dictation = picked;
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
/// v7.9 ticket 36: 3 Agents › My tmux agents are shown in: the app whose window shows tmux
/// session `vibe`. Answer mode's A accepts with a tap only while it's focused; VibeConsole
/// can't tell otherwise, so without one A needs the one-second hold.
fn tmux_app_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let now = config.tmux_app.as_deref().unwrap_or("not set").to_owned();
    let title = format!(
        "My tmux agents are shown in: {now}\nThe app (a terminal) whose window shows tmux session vibe. While answering an agent, A accepts with a tap only while this app is focused; otherwise A needs a one-second hold."
    );
    let rows = strings(&["Choose the app", "Clear", "Back"]);
    config.tmux_app = match choose(ui, &title, &rows)? {
        Some(0) => match pick_app(ui)? {
            Some(id) => Some(id),
            None => return Ok(()),
        },
        Some(1) => None,
        _ => return Ok(()),
    };
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
/// v7.9 ticket 32: a level between the soft and the hard hits: the middle of the widest gap
/// between them (above the softest of the two groups, at most the hardest's lowest hit).
/// None until there are soft and hard hits, or when every hit reads 127 (Full Level).
fn suggest_level(hits: &[u8]) -> Option<u8> {
    let mut sorted = hits.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let (soft, hard) = (sorted.windows(2))
        .map(|w| (w[0], w[1]))
        .max_by_key(|(a, b)| b - a)?;
    (hard - soft >= 10).then(|| soft + (hard - soft).div_ceil(2))
}
/// v7.9 ticket 32: 5 Devices › Hard-press level: a live meter of the hits on the MIDI device in
/// use, a suggested level, then use it, type one, or keep the level; saved for that device.
fn hard_level_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let device = config.midi_active.clone().unwrap_or_else(|| "Akai".into());
    let level = config.hard_level();
    ui.meter_mode(true, config.midi_active.as_deref())?;
    let mut hits = Vec::new();
    let done = loop {
        while let Some(hit) = ui.next_hit()? {
            hits.push(hit);
        }
        let advice = if hits.len() >= 3 && hits.iter().all(|h| *h == 127) {
            "Every hit reads 127: the Akai's Full Level is on. Press its Full Level button to \
             turn it off, then hit again."
                .to_owned()
        } else {
            match suggest_level(&hits) {
                Some(s) => format!("Suggested level: {s} (a hit at {s} or harder is a hard press)"),
                None => "Hit a pad softly a few times, then hard a few times.".into(),
            }
        };
        let shown = hits.iter().map(u8::to_string).collect::<Vec<_>>().join(" ");
        ui.draw(&format!(
            "Hard-press level for {device}: now {level} (1–127). Enter when done, Esc to go back.\n\nHits: {shown}\n{advice}"
        ))?;
        match ui.key()? {
            Some(Key::Enter) => break true,
            Some(Key::Escape) => break false,
            _ => {}
        }
    };
    ui.meter_mode(false, config.midi_active.as_deref())?;
    if !done {
        return Ok(());
    }
    let suggested = suggest_level(&hits).filter(|_| !hits.iter().all(|h| *h == 127));
    let mut rows = Vec::new();
    if let Some(s) = suggested {
        rows.push(format!("Use {s} (suggested)"));
    }
    rows.extend(["Type a level".to_string(), format!("Keep {level}")]);
    let chosen = match choose(ui, &format!("Hard-press level for {device}"), &rows)? {
        Some(0) if suggested.is_some() => suggested,
        Some(i) if rows[i] == "Type a level" => {
            number(ui, "Hard-press level (1–127)", i32::from(level), 1, 127)?.map(|n| n as u8)
        }
        _ => None,
    };
    let Some(chosen) = chosen else {
        return Ok(());
    };
    config.hard_levels.retain(|(d, _)| *d != device);
    config.hard_levels.push((device, chosen));
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}

/// v7.8 ticket 25: 8 System › Sound combos: use, edit or delete a saved combo, or make one
/// ([`pick_combo`]). v7.9 ticket 09: Rename rewrites the
/// name in every control and sequence step that switches to it, in one atomic save; Delete
/// lists those uses, asks, and clears them with the combo in one atomic save.
fn sound_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    use vibeconsole_core::sound;
    loop {
        let config = mappings::load_config(path)?;
        let mut rows = (config.sound_combos.iter())
            .map(|c| {
                let mode = c
                    .mode
                    .as_ref()
                    .map_or(String::new(), |m| format!(" · {}", m.mode.label));
                format!("{} · {} · {}{mode}", c.name, c.speaker.label, c.mic.label)
            })
            .collect::<Vec<_>>();
        rows.extend(strings(&["New combo", "Back"]));
        let title = "Sound combos: a speaker, a microphone and a card's mode, used together.
    A Music & Sound action switches to one.";
        let Some(pick) = choose(ui, title, &rows)? else {
            return Ok(());
        };
        let count = config.sound_combos.len();
        if pick > count {
            return Ok(());
        }
        if pick < count {
            let combo = config.sound_combos[pick].clone();
            let what = strings(&["Use now", "Edit", "Rename", "Delete", "Back"]);
            let result = match choose(ui, &format!("Sound combo {}", combo.name), &what)? {
                Some(0) => {
                    let line = sound::apply(&combo, &mut |argv| ui.sound_tool(argv))
                        .unwrap_or_else(|error| error.to_string());
                    choose(ui, &line, &strings(&["Back"]))?;
                    Ok(())
                }
                Some(1) => pick_combo(ui, path, Some(&combo)),
                Some(2) => rename_combo(ui, path, config, &combo.name),
                Some(3) => delete_combo(ui, path, config, &combo.name),
                _ => Ok(()),
            };
            if let Err(error) = result {
                not_saved(ui, &error)?;
            }
            continue;
        }
        if let Err(error) = pick_combo(ui, path, None) {
            not_saved(ui, &error)?;
        }
    }
}

/// Make a sound combo, or edit `saved` in place under its own name. A cancel or a failure
/// saves nothing and puts back the card mode the picker set.
fn pick_combo(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&vibeconsole_core::sound::Combo>,
) -> Result<()> {
    use vibeconsole_core::sound;
    let mut changed = None;
    let result = pick_combo_parts(ui, path, saved, &mut changed);
    let Some((card, before, picked)) = changed.filter(|_| !matches!(result, Ok(true))) else {
        return result.map(drop);
    };
    let mut run = |argv: &[&str]| ui.sound_tool(argv);
    // The card may have been plugged in again under a new id; PipeWire unreadable (an error or
    // no card at all): the id it had.
    let id = match sound::read(&mut run) {
        Ok(now) if !now.cards.is_empty() => match now.card(&card.device.name) {
            // Another mode since, e.g. by a pad's sound combo: that one stays.
            Some(c) if c.current.is_some_and(|m| m != picked && m != before) => {
                return result.map(drop);
            }
            found => found.map(|c| c.id),
        },
        _ => Some(card.id),
    };
    let back = match id {
        Some(id) => sound::set_mode(&mut run, id, before),
        None => Err("sound: it isn't connected".into()),
    }
    .map_err(|e| format!("{}'s mode was not put back: {e}", card.device.label));
    match (result, back) {
        (Err(error), Err(back)) => Err(format!("{error}; {back}").into()),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), back) => back.map_err(stage(Stage::Process)),
    }
}

/// [`pick_combo`]'s screens: a card's mode first (set now, so the devices it brings are
/// listed), then a speaker and a microphone from what PipeWire lists, then a new combo's
/// name. Each opens on what `saved` has, listed as unavailable when PipeWire doesn't have it.
/// True once saved; `changed` is the card whose mode was set, the mode it was in and the one set.
fn pick_combo_parts(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&vibeconsole_core::sound::Combo>,
    changed: &mut Option<(vibeconsole_core::sound::Card, u32, u32)>,
) -> Result<bool> {
    use vibeconsole_core::sound::{self, CardMode, Combo, Graph, Named};
    // An edit opens on the saved row, never on the row last opened in the same list.
    let choose_row = |ui: &mut _, title: &str, rows: Vec<String>, at: Option<usize>| {
        let rows = mark_saved(rows, at);
        pick(ui, title, &rows, at.unwrap_or(0), saved.is_none())
    };
    let mut now = sound::read(&mut |argv| ui.sound_tool(argv)).map_err(stage(Stage::Process))?;
    let modes = (now.cards.iter())
        .flat_map(|c| (c.modes.iter()).map(move |(index, mode)| (c.clone(), *index, mode.clone())))
        .collect::<Vec<_>>();
    let mut rows = vec!["Leave every card's mode as it is".to_owned()];
    rows.extend((modes.iter()).map(|(c, _, mode)| format!("{}: {}", c.device.label, mode.label)));
    let saved_mode = saved.and_then(|c| c.mode.as_ref());
    let at = saved.map(|_| match saved_mode {
        None => 0,
        Some(m) => (modes.iter())
            .position(|(c, _, mode)| c.device.name == m.card.name && mode.name == m.mode.name)
            .map_or_else(
                || {
                    rows.push(format!("(unavailable) {}: {}", m.card.label, m.mode.label));
                    rows.len() - 1
                },
                |i| i + 1,
            ),
    });
    let title = "Card mode first (it is set now, so the speaker and mic it brings are listed)";
    let Some(row) = choose_row(ui, title, rows, at)? else {
        return Ok(false);
    };
    let mode = match row.checked_sub(1).map(|i| modes.get(i)) {
        None => None,
        Some(None) => saved_mode.cloned(), // unavailable: kept, not set
        Some(Some((card, index, mode))) => {
            if card.current != Some(*index) {
                let label = &card.device.label;
                let before = card.current.ok_or_else(|| {
                    format!("process: sound: {label}'s mode now can't be read, so it isn't changed")
                })?;
                *changed = Some((card.clone(), before, *index));
                sound::set_mode(&mut |argv| ui.sound_tool(argv), card.id, *index)
                    .map_err(stage(Stage::Process))?;
                #[cfg(not(test))]
                std::thread::sleep(Duration::from_millis(500)); // its devices appear
                now =
                    sound::read(&mut |argv| ui.sound_tool(argv)).map_err(stage(Stage::Process))?;
            }
            Some(CardMode {
                card: card.device.clone(),
                mode: mode.clone(),
            })
        }
    };
    let pick_device = |ui: &mut _, now: &Graph, sink: bool| -> Result<Option<Named>> {
        let mut devices = (now.nodes.iter())
            .filter(|n| n.sink == sink)
            .map(|n| n.device.clone())
            .collect::<Vec<_>>();
        let mut labels = devices.iter().map(|d| d.label.clone()).collect::<Vec<_>>();
        let at = saved.map(|c| {
            let device = if sink { &c.speaker } else { &c.mic };
            (devices.iter().position(|d| d.name == device.name)).unwrap_or_else(|| {
                labels.push(format!("(unavailable) {}", device.label));
                devices.push(device.clone());
                devices.len() - 1
            })
        });
        let what = if sink { "speaker" } else { "microphone" };
        if devices.is_empty() {
            return Err(format!("validation: sound: no {what} in PipeWire").into());
        }
        Ok(choose_row(ui, &format!("Which {what}?"), labels, at)?.map(|i| devices.swap_remove(i)))
    };
    let Some(speaker) = pick_device(ui, &now, true)? else {
        return Ok(false);
    };
    let Some(mic) = pick_device(ui, &now, false)? else {
        return Ok(false);
    };
    let mut combo = Combo {
        name: String::new(),
        speaker,
        mic,
        mode,
    };
    if let Some(saved) = saved {
        combo.name = saved.name.clone();
        let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let old = (config.sound_combos.iter_mut())
            .find(|c| c.name == saved.name)
            .ok_or_else(|| format!("file I/O: sound combo {} is gone", saved.name))?;
        *old = combo;
        mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
        return Ok(true);
    }
    // A name that is taken or invalid asks again, keeping the picks.
    let mut prompt = "Name (letters, digits, ., - and _)".to_owned();
    loop {
        let Some(name) = text_entry(ui, &prompt, "")? else {
            return Ok(false);
        };
        combo.name = name;
        let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        if let Err(error) = combo.validate() {
            prompt = format!("{error}. Name");
        } else if config.sound_combos.iter().any(|c| c.name == combo.name) {
            prompt = format!("{} is taken. Name", combo.name);
        } else {
            config.sound_combos.push(combo);
            mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
            return Ok(true);
        }
    }
}

/// v7.9 ticket 09: rename sound combo `old`: the new name is validated like any combo name
/// and refused when taken; every control (default, programs, app profiles) and sequence
/// step that switches to it follows, in one atomic save. A refusal changes nothing.
fn rename_combo(
    ui: &mut impl Ui,
    path: &Path,
    mut config: mappings::Config,
    old: &str,
) -> Result<()> {
    use crate::actions::Action;
    let Some(new) = text_entry(ui, "New name (letters, digits, ., - and _)", old)? else {
        return Ok(());
    };
    if new == old {
        return Ok(());
    }
    let Some(at) = config.sound_combos.iter().position(|c| c.name == old) else {
        return Err(format!("file I/O: sound combo {old} is gone; nothing changed").into());
    };
    if config.sound_combos.iter().any(|c| c.name == new) {
        return Err(format!("validation: sound combo {new} is taken; nothing changed").into());
    }
    config.sound_combos[at].name = new.clone();
    config.sound_combos[at]
        .validate()
        .map_err(stage(Stage::Validation))?;
    let (from, to) = (Action::SoundCombo(old.into()), Action::SoundCombo(new));
    let mut renamed = mappings::replace_step_actions(&mut config, &from, &to);
    let profiles = config
        .profiles
        .iter_mut()
        .flat_map(|p| p.mappings.iter_mut());
    for action in (config.mappings.iter_mut().chain(profiles))
        .map(|m| &mut m.action)
        .chain(
            config
                .sequences
                .iter_mut()
                .flat_map(|(_, steps)| steps.iter_mut()),
        )
        .filter(|action| **action == from)
    {
        *action = to.clone();
        renamed = true;
    }
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    if renamed {
        ui.applied().map_err(stage(Stage::ControllerIo))?; // the session uses the new name
    }
    Ok(())
}

/// v7.9 ticket 09: delete sound combo `name`: list every use (ticket 08's `uses_of`), ask,
/// then clear those assignments and remove the combo in one atomic save. The controls stay,
/// unassigned. Cancel changes nothing.
fn delete_combo(
    ui: &mut impl Ui,
    path: &Path,
    mut config: mappings::Config,
    name: &str,
) -> Result<()> {
    let gone = crate::actions::Action::SoundCombo(name.into());
    let names = |a: &crate::actions::Action| *a == gone;
    let users = mappings::uses_of(&config, ui.program().as_ref(), &names);
    if !confirm_delete(ui, path, &config, &names, "sound combo", name, &users)? {
        return Ok(());
    }
    mappings::clear_uses(&mut config, &names).map_err(stage(Stage::Validation))?;
    config.sound_combos.retain(|c| c.name != name);
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    if !users.is_empty() {
        ui.applied().map_err(stage(Stage::ControllerIo))?;
    }
    Ok(())
}

/// One row of 6 Apps & profiles (v7.7 ticket 152; v7.8 ticket 74: the only profiles list):
/// profile `choice`, then New profile, Import a profile file, Ask Claude for a profile. While
/// one of a profile's apps is focused, its pads and buttons replace Default (v7 ticket 12).
fn profile_choice(ui: &mut impl Ui, path: &Path, choice: usize) -> Result<()> {
    let config = mappings::load_config(path)?;
    let result = match config.profiles.get(choice) {
        Some(profile) => profile_menu(ui, path, &profile.name),
        None if choice == config.profiles.len() => new_profile(ui, path),
        None if choice == config.profiles.len() + 1 => import_profile_file(ui, path),
        None => ask_for(ui, path, AskKind::Profile),
    };
    if let Err(error) = result {
        not_saved(ui, &error)?;
    }
    Ok(())
}
fn answer_key_risky(mapping: &Mapping, in_front: bool) -> bool {
    const MOVES: [&str; 9] = [
        "Up", "Down", "Left", "Right", "Escape", "Home", "End", "PageUp", "PageDown",
    ];
    mapping.risky
        || (!in_front && !matches!(mapping.keys.as_slice(), [k] if MOVES.contains(&k.as_str())))
}

/// Use only local, explicit terminal targets and bounded CLI calls.
fn orca_answer_command(ui: &mut impl Ui, terminal_args: &[&str]) -> Result<serde_json::Value> {
    let program = orca_ui_program()?;
    let mut args = vec!["timeout", "--kill-after=1", "2", &program, "terminal"];
    args.extend_from_slice(terminal_args);
    args.extend(["--environment", "local", "--json"]);
    let reply: serde_json::Value = match ui.run(&args) {
        Ok(text) => serde_json::from_str(&text)?,
        Err(error) => {
            let text = error.to_string();
            let Some(json) = text
                .strip_prefix("timeout: ")
                .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                .filter(|json| json["ok"] == false)
            else {
                return Err(error);
            };
            json
        }
    };
    if reply["ok"] != true {
        return Err(reply["error"]["message"]
            .as_str()
            .unwrap_or("Orca refused the request")
            .to_owned()
            .into());
    }
    Ok(reply)
}

/// None for an unsupported chord; Some(None) sends Orca's bare Enter.
fn orca_answer_key(keys: &[String]) -> Option<Option<String>> {
    match keys {
        [key] => Some(Some(
            match key.as_str() {
                "Enter" => return Some(None),
                "Up" => "\x1b[A",
                "Down" => "\x1b[B",
                "Right" => "\x1b[C",
                "Left" => "\x1b[D",
                "Escape" => "\x1b",
                "Tab" => "\t",
                "Space" => " ",
                "Backspace" => "\x7f",
                "Delete" => "\x1b[3~",
                "Home" => "\x1b[H",
                "End" => "\x1b[F",
                "PageUp" => "\x1b[5~",
                "PageDown" => "\x1b[6~",
                key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
                    return Some(Some(key.to_ascii_lowercase()));
                }
                _ => return None,
            }
            .into(),
        )),
        [shift, key] if matches!(shift.as_str(), "Shift" | "RightShift") && key == "Tab" => {
            Some(Some("\x1b[Z".into()))
        }
        _ => None,
    }
}

/// v7.9 ticket 265: how long a Handy call may take. Its remote flags hand over to the running
/// Handy and exit; a hung one is stopped then (killed a second later if it ignores that), so
/// the event loop, quit and held-key cleanup (keys are let go before Handy is called) wait
/// three seconds at most on one call, never indefinitely.
/// A just-started Flow was seen ready about one second after its app appeared; a busy login
/// may be slower. Also how long its app may take to appear at login (v9 ticket 95): an
/// AppImage was seen to take about two seconds.
const FLOW_START_GRACE: Duration = Duration::from_secs(5);
const HANDY_LIMIT: Duration = Duration::from_secs(2);
const HANDY_LATE: &str = "Handy didn't answer in time";
/// One time-limited Handy call with a fixed flag, no shell. `timeout` stops it at the limit,
/// so a failure that took the whole limit is Handy not answering in time.
fn handy(ui: &mut impl Ui, flag: &str) -> Result<()> {
    let limit = HANDY_LIMIT.as_secs().to_string();
    let asked = Instant::now();
    match ui.run(&["timeout", "--kill-after=1", &limit, "handy", flag]) {
        Ok(_) => Ok(()),
        Err(_) if asked.elapsed() >= HANDY_LIMIT => Err(HANDY_LATE.into()),
        Err(error) => Err(format!(
            "Handy didn't answer: {}",
            vibeconsole_core::unstaged(&error)
        )
        .into()),
    }
}
/// An installed app's desktop ID, picked from the app list.
fn pick_app(ui: &mut impl Ui) -> Result<Option<String>> {
    let apps = ui.applications()?;
    let names = apps
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let Some(index) = choose(ui, "Which app?", &names)? else {
        return Ok(None);
    };
    crate::actions::desktop_id(&apps[index].1)
        .map(Some)
        .ok_or_else(|| "validation: that app has no desktop ID".into())
}
/// v7.9 ticket 56: each saved preset whose mappings `names`, with its uses, and each preset
/// that can't be read, as unreadable. Presets are only read, never changed. Ticket 105: only
/// what loading brings in (`apply_preset`: mappings and app profiles), never a preset's own
/// saved sequences. Ticket 181: but with `config`'s (the main config's) sequences, which loading
/// keeps, so a control running one the delete empties is listed; those sequences' own steps
/// are the main config's uses, listed once under "Used by", never under a preset. Ticket 308:
/// `program`, the verified program, names a preset's pads as it does the main config's.
fn preset_uses(
    path: &Path,
    config: &mappings::Config,
    program: Option<&(crate::mappings::Context, crate::feedback::Payload)>,
    names: &dyn Fn(&crate::actions::Action) -> bool,
) -> Vec<String> {
    let dir = beside(path, "presets");
    let mut main = config.clone();
    main.mappings.clear();
    main.profiles.clear();
    let own = mappings::uses_of(&main, program, names);
    let mut found = Vec::new();
    for file in preset_files(&dir) {
        let name = preset_name(&file);
        match mappings::load_config(&dir.join(&file)) {
            Ok(mut preset) => {
                preset.sequences = config.sequences.clone();
                preset.step_sequences = config.step_sequences.clone();
                let mut uses = mappings::uses_of(&preset, program, names);
                uses.retain(|used| !own.contains(used));
                if !uses.is_empty() {
                    found.push(format!("preset {name}: {}", uses.join(", ")));
                }
            }
            Err(_) => found.push(format!("preset {name}: unreadable")),
        }
    }
    found
}

/// Settings -> Presets (v7 tickets 25, 47): a program preset is the selected program's
/// mappings and loads back into the selected program only; an all-programs preset is the
/// whole setup (mappings, app profiles and their MIDI devices) and replaces it, keeping
/// settings. A bad or wrong-kind file is refused whole; a load says it succeeded.
fn presets_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let dir = beside(path, "presets");
        let files = preset_files(&dir);
        let context = ui.context();
        let program = mappings::program_label(context);
        let mut items = files
            .iter()
            .map(|file| {
                let kind = if file.ends_with(PROGRAM) {
                    "one program"
                } else {
                    "all programs"
                };
                format!("{file} ({kind})")
            })
            .collect::<Vec<_>>();
        items.push(format!("Save Program Preset ({program})"));
        items.push("Save All Programs Preset".into());
        items.push(format!("Starter packs ({})", mappings::PACKS.join(", ")));
        let Some(choice) = choose(ui, &format!("Presets ({})", dir.display()), &items)? else {
            return Ok(());
        };
        let result = if choice == files.len() + 2 {
            starter_packs(ui, path)
        } else if choice >= files.len() {
            let one = choice == files.len();
            (|| {
                let Some(name) = text_entry(ui, "Preset name", "")? else {
                    return Ok(());
                };
                if !mappings::valid_profile_name(&name) {
                    return Err("validation: a preset name is 1–32 printable characters".into());
                }
                std::fs::create_dir_all(&dir).map_err(stage(Stage::FileIo))?;
                let config = mappings::load_config(path)?;
                let (file, preset) = if one {
                    (
                        mappings::program_preset_file_name(name.trim()),
                        mappings::program_preset(&config, context),
                    )
                } else {
                    (mappings::preset_file_name(name.trim()), config)
                };
                // Presets have no history: replacing one is asked first.
                if dir.join(&file).exists()
                    && question(
                        ui,
                        &format!("Replace preset {file}?"),
                        &strings(&["Cancel", "Replace"]),
                    )? != Some(1)
                {
                    return Ok(());
                }
                mappings::save_config(&dir.join(file), &preset)
            })()
        } else {
            let file = dir.join(&files[choice]);
            let one = files[choice].ends_with(PROGRAM);
            let name = preset_name(&files[choice]).to_owned();
            let load = if one {
                format!("Load it into {program} (replaces this program's mappings only)")
            } else {
                "Load it (replaces mappings and app profiles; settings stay)".into()
            };
            match choose(
                ui,
                &format!("Preset {}", files[choice]),
                &[load, "Delete it".into(), "Back".into()],
            )? {
                Some(0) => (|| {
                    let refused = |e: &dyn std::fmt::Display| {
                        format!("{}: {e}; nothing loaded", files[choice])
                    };
                    let preset = mappings::load_config(&file).map_err(|e| refused(&e))?;
                    let config = mappings::load_config(path)?;
                    let next = if one {
                        mappings::apply_program_preset(&config, &preset, context)
                            .map_err(|e| refused(&e))?
                    } else {
                        mappings::apply_preset(&config, &preset)
                    };
                    mappings::save_config(path, &next)?;
                    choose(
                        ui,
                        &format!("Loaded {name} preset successfully"),
                        &strings(&["Back"]),
                    )?;
                    Ok(())
                })(),
                Some(1)
                    if question(
                        ui,
                        &format!("Delete preset {}? Presets have no history.", files[choice]),
                        &strings(&["Cancel", "Delete"]),
                    )? == Some(1) =>
                {
                    std::fs::remove_file(&file).map_err(stage(Stage::FileIo))
                }
                _ => Ok(()),
            }
        };
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}

/// v7.9 ticket 42: Settings › Presets › Starter packs: a pack (and for Browser, which
/// browser) into the Xbox program picked, layer 1. What it adds, replaces and leaves out is
/// shown; nothing is saved without Install, and a pack the setup refuses changes nothing.
fn starter_packs(ui: &mut impl Ui, path: &Path) -> Result<()> {
    use crate::actions::Browser;
    let Some(pack) = choose(
        ui,
        "Starter packs: ready-made buttons for one Xbox program (layer 1)",
        &strings(&mappings::PACKS),
    )?
    else {
        return Ok(());
    };
    let name = mappings::PACKS[pack];
    let browser = if pack == 2 {
        let names = Browser::ALL.map(|b| b.name().to_owned());
        match choose(
            ui,
            "Which browser? Its tab keys are sent only while it is focused",
            &names,
        )? {
            Some(i) => Browser::ALL[i],
            None => return Ok(()),
        }
    } else {
        Browser::Firefox
    };
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    // v7.9 ticket 43: the Coding pack's prompts and Tell an agent go to one agent.
    let mut agent = String::new();
    if pack == 4 {
        let agents = (config.agents.iter())
            .filter(|a| a.host.backend().takes_text)
            .map(|a| a.name.clone())
            .collect::<Vec<_>>();
        if agents.is_empty() {
            return Err("validation: add a supported agent in 3 Agents first".into());
        }
        let title = "Coding pack: which agent do its prompts and Tell an agent go to?";
        match choose(ui, title, &agents)? {
            Some(i) => agent.clone_from(&agents[i]),
            None => return Ok(()),
        }
    }
    let programs = (1..=mappings::XBOX_PROGRAMS)
        .map(|p| mappings::xbox_program_name(&config, p))
        .collect::<Vec<_>>();
    // v7.9 ticket 66: the program in use is marked.
    let rows = (1..)
        .zip(&programs)
        .map(|(p, name)| match p == ui.xbox_program() {
            true => format!("{name} (in use)"),
            false => name.clone(),
        })
        .collect::<Vec<_>>();
    let Some(at) = choose(
        ui,
        &format!("Install {name} into which Xbox program?"),
        &rows,
    )?
    else {
        return Ok(());
    };
    let program = u8::try_from(at + 1)?;
    // The Desktop pack reads GNOME's own shortcuts (identifiers, through the injected runner).
    let mut read = |schema: &str, key: &str| ui.run(&[SETTINGS, "get", schema, key]).ok();
    let (pack_mappings, left_out) =
        mappings::starter_pack(pack, program, &config, browser, &agent, &mut read)
            .map_err(|e| format!("validation: {name} pack: {e}; nothing saved"))?;
    // v7.9 ticket 43: the prompts it sends, saved on Install; one already saved is kept.
    let prompts_dir = crate::actions::prompts_dir_for(path).map_err(stage(Stage::FileIo))?;
    let new_prompts = (mappings::CODING_PROMPTS.iter())
        .filter(|(file, _)| {
            pack_mappings
                .iter()
                .any(|m| m.action.prompt_files().contains(file))
                && !prompts_dir.join(file).exists()
        })
        .collect::<Vec<_>>();
    let prompt_rows = (mappings::CODING_PROMPTS.iter())
        .filter(|(file, _)| {
            pack_mappings
                .iter()
                .any(|m| m.action.prompt_files().contains(file))
        })
        .map(
            |(file, _)| match new_prompts.iter().any(|(f, _)| f == file) {
                true => format!("{file}: new"),
                false => format!("{file}: yours, kept as it is"),
            },
        )
        .collect::<Vec<_>>();
    let (next, added, replaced) = mappings::install_pack(&config, &pack_mappings)
        .map_err(|e| format!("validation: {name} pack refused: {e}; nothing saved"))?;
    let mut text = format!("Install {name} into {} (layer 1)?", programs[at]);
    // v7.9 ticket 66: a key the menus need that no Xbox button in this program's layer 1
    // would send after the install (one did before), looked up as the hints are. First, so
    // a long page cuts the lists before it; a short one can cut it too (ticket 121 then
    // lists it).
    let saved_as = |config: &mappings::Config, key: &str| {
        let layout = crate::gamepad::layout_in(&config.mappings, program);
        !mappings::controls_saved_as(&layout, &[key], config.xbox_mouse[at]).is_empty()
    };
    let mut notes = Vec::new();
    for (key, need) in [("Enter", "confirm"), ("Escape", "go back")] {
        if saved_as(&config, key) && !saved_as(&next, key) {
            notes.push(format!(
                "⚠ After this, no Xbox button is {key} in {}: you'll need the keyboard to {need} in VibeConsole's menus.",
                programs[at]
            ));
            text += &format!("\n{}", notes[notes.len() - 1]);
        }
    }
    for (heading, rows) in [
        ("Adds", &added),
        ("Replaces", &replaced),
        ("Left out", &left_out),
        ("Prompts", &prompt_rows),
    ] {
        if !rows.is_empty() {
            text += &format!("\n{heading}:\n  {}", rows.join("\n  "));
        }
    }
    let warned = notes.len();
    if pack == 0 && config.xbox_mouse[at] != mappings::MouseStick::Off {
        notes.push("This program's mouse stick moves the pointer, so that stick's caret keys don't fire (7 Xbox › Mouse).".into());
        text += &format!("\n{}", notes[warned]);
    }
    // v7.9 ticket 121: a page cut to fit offers every line as rows: the warnings, each change
    // under its heading (N counts these), then the mouse note; Back returns to the page on
    // that row. Only Install saves.
    let changes = [
        ("Adds", &added),
        ("Replaces", &replaced),
        ("Left out", &left_out),
        ("Prompts", &prompt_rows),
    ]
    .iter()
    .flat_map(|(heading, rows)| rows.iter().map(move |r| format!("{heading} · {r}")))
    .collect::<Vec<_>>();
    let n = changes.len();
    let every = wrapped_rows(
        ui,
        &[&notes[..warned], &changes[..], &notes[warned..]].concat(),
    );
    let cut = fitted_title(ui, &text, 2) != text;
    let mut rows = strings(&["Cancel", "Install"]);
    if cut {
        rows.insert(1, format!("See every change ({n})"));
    }
    let mut cursor = 0;
    loop {
        match pick(ui, &text, &rows, cursor, false)? {
            Some(1) if cut => {
                let title = format!(
                    "Every change: Install {name} into {} (layer 1)",
                    programs[at]
                );
                choose(ui, &title, &[every.clone(), strings(&["Back"])].concat())?;
                cursor = 1;
            }
            Some(row) if row + 1 == rows.len() => break,
            _ => return Ok(()),
        }
    }
    // New prompts first (each renamed into place), then the config; a failure removes the
    // prompts this install wrote, so nothing partial is left.
    let mut written = Vec::new();
    let saved = (|| -> Result<()> {
        std::fs::create_dir_all(&prompts_dir)?;
        for (file, text) in &new_prompts {
            let scratch = prompts_dir.join(format!(".{file}.pack"));
            std::fs::write(&scratch, format!("{text}\n"))?;
            // A link never replaces: a prompt saved since the page was shown is kept.
            let linked = std::fs::hard_link(&scratch, prompts_dir.join(file));
            std::fs::remove_file(&scratch)?;
            match linked {
                Ok(()) => written.push(prompts_dir.join(file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        mappings::save_config(path, &next)
    })();
    if let Err(error) = saved {
        let scratch = (new_prompts.iter()).map(|(f, _)| prompts_dir.join(format!(".{f}.pack")));
        for file in written.into_iter().chain(scratch) {
            let _ = std::fs::remove_file(file);
        }
        return Err(stage(Stage::FileIo)(error));
    }
    choose(
        ui,
        &format!("Installed {name} into {}", programs[at]),
        &strings(&["Back"]),
    )?;
    Ok(())
}

/// Profile files are shared through one folder beside the config (v7 ticket 14); names
/// come from its listing, never typed paths.
/// `presets`, `profiles` or `families`, next to the config.
fn beside(path: &Path, folder: &str) -> PathBuf {
    path.parent().unwrap_or(Path::new(".")).join(folder)
}
fn import_profile_file(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let dir = beside(path, "profiles");
    let mut files = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".profile"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    files.sort();
    if files.is_empty() {
        return Err(format!("file I/O: no .profile files in {}", dir.display()).into());
    }
    let Some(index) = choose(ui, "Import which profile file?", &files)? else {
        return Ok(());
    };
    let file = dir.join(&files[index]);
    if std::fs::metadata(&file)
        .map_err(stage(Stage::FileIo))?
        .len()
        > 1 << 20
    {
        return Err("validation: profile file is larger than 1 MB".into());
    }
    let text = std::fs::read_to_string(&file).map_err(stage(Stage::FileIo))?;
    let mut config = mappings::load_config(path)?;
    let profile = vibeconsole_core::exchange::import_profile(&text, &config)
        .map_err(|e| format!("validation: {}: {e}; nothing imported", files[index]))?;
    config.profiles.push(profile);
    mappings::save_config(path, &config)
}
/// v7 ticket 26: ask Claude for a profile; its reply is checked in full like an import and
/// shown for review; nothing is saved unless confirmed.
/// v7 ticket 141: pick one or more devices (Space toggles, Enter confirms); none picked or
/// Esc cancels.
fn pick_devices(
    ui: &mut impl Ui,
    devices: &[mappings::ProfileDevice],
) -> Result<Option<Vec<usize>>> {
    let (mut cursor, mut picked) = (0, Vec::new());
    loop {
        let rows = devices
            .iter()
            .enumerate()
            .map(|(i, d)| {
                format!(
                    "{} [{}] {}",
                    if i == cursor { ">" } else { " " },
                    if picked.contains(&i) { "x" } else { " " },
                    d.name
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        ui.draw(&format!(
            "Which devices is the profile for?\nSpace: toggle | Enter: continue | Esc: cancel\n{rows}"
        ))?;
        match ui.key()? {
            Some(Key::Up) => cursor = (cursor + devices.len() - 1) % devices.len(),
            Some(Key::Down) => cursor = (cursor + 1) % devices.len(),
            Some(Key::Space) if picked.contains(&cursor) => picked.retain(|i| *i != cursor),
            Some(Key::Space) => picked.push(cursor),
            Some(Key::Enter) if !picked.is_empty() => return Ok(Some(picked)),
            Some(Key::Escape) => return Ok(None),
            _ => {}
        }
    }
}
fn ask_for(ui: &mut impl Ui, path: &Path, kind: AskKind) -> Result<()> {
    match kind {
        AskKind::Profile => ai_profile(ui, path),
        AskKind::Mappings | AskKind::MapAgents | AskKind::Preset | AskKind::Setup => {
            ask_mappings(ui, path, kind)
        }
        AskKind::Prompt => ask_prompt(ui, path),
        AskKind::Sequence => ask_sequence(ui, path),
        AskKind::Family => ask_family(ui, path),
        AskKind::Improve => ask_improve(ui, ""),
        AskKind::CreateSkill => ask_create_skill(ui, path),
        AskKind::SetupAgents => ask_setup_agents(ui, path),
        AskKind::About => ask_about(ui, path),
        AskKind::Recommendations => ask_recommendations(ui, path),
    }
}
/// v7.7 ticket 175: ask the default agent (3 Agents › Default agent) through its one-shot
/// command. Whoever answers, the reply gets the same checks.
/// v7.7 ticket 183: the request carries its kind's own skill (ticket 184), from the copy
/// built into VibeConsole, so every agent gets the same context; Claude Code with the
/// skills installed is also told to use it by name.
fn ask(ui: &mut impl Ui, path: &Path, kind: AskKind, request: &str) -> Result<String> {
    let config = mappings::load_config(path)?;
    let home = ui.lookup_env().1;
    let named = config.look.default_agent == mappings::AgentKind::ClaudeCode
        && home.is_some_and(|h| crate::runtime::skills_installed(&h));
    // v7.7 ticket 267: every ask knows the programs by the user's names.
    let programs = mappings::programs_summary(
        &config,
        &ui.program_names(),
        ui.context(),
        ui.xbox_program(),
    );
    ui.ask_agent(&mappings::one_shot(
        &config.look,
        &with_skill(kind, named, &format!("{programs}\n{request}")),
    )?)
    .map_err(stage(Stage::Process))
}
/// v7.7 ticket 185: the AI tab's asks as AI settings names them, each with its kind.
/// v7.7 ticket 183: `request` with its kind's skill text in front (and, when `named`, the
/// line telling Claude Code to use that skill). The request's own rules come last and win.
fn with_skill(kind: AskKind, named: bool, request: &str) -> String {
    let name = skill_name(kind);
    let text = crate::runtime::SKILLS
        .iter()
        .find(|(p, _)| p.strip_suffix("/SKILL.md") == Some(name))
        .map_or("", |(_, text)| text);
    format!(
        "VibeConsole's instructions for this ask (the {name} skill):\n\n{text}\n---\n\n{}{request}",
        if named {
            format!("Use the {name} skill.\n\n")
        } else {
            String::new()
        }
    )
}
/// v7.7 ticket 183: what each review says went with the request.
fn sent_skill(kind: AskKind) -> String {
    format!("VibeConsole's {} skill went with it.", skill_name(kind))
}
/// v7.7 ticket 146: what the consent screen says leaves the computer.
const SHARE_TEXT: &str = "AI Recommendations sends your usage counts to your default agent through your own login: how many times you pressed each control and how many times each action family fired, over the last 30 days, and what each mapped control does (its keys, or only the kind of action). Never prompt text, keys typed, folder paths or agent output. Asked once; turn it off again in 0 AI › AI settings.";
/// v7.7 ticket 146: the counts a recommendations request may hold, and nothing else:
/// `press <control> <n>` and `family <family> <n>` for the last 30 days.
fn usage_counts(dir: &Path) -> String {
    let (days, _) = crate::usage::load(dir, crate::usage::today(), 30);
    let mut all = crate::usage::Day::default();
    for (_, day) in &days {
        all.merge(day);
    }
    ["press", "family"]
        .iter()
        .flat_map(|kind| {
            all.of(kind)
                .map(move |(key, n)| format!("{kind}\t{key}\t{n}\n"))
        })
        .collect()
}
/// v7.7 ticket 146: AI Recommendations asks first (once): without a yes, or with sharing off
/// again, nothing is sent; with it, only the counts go.
fn ask_recommendations(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    if !config.look.share_usage {
        let consent = question(
            ui,
            &format!("Share usage counts?\n\n{SHARE_TEXT}"),
            &strings(&["No, send nothing", "Yes, share the counts"]),
        )?;
        if consent != Some(1) {
            return Ok(());
        }
        config.look.share_usage = true;
        mappings::save_config(path, &config)?;
    }
    let Some(usage) = ui.usage_dir() else {
        choose(
            ui,
            "No usage counted yet: use VibeConsole for a while first.",
            &strings(&["Back"]),
        )?;
        return Ok(());
    };
    // v7.7 ticket 171: the last reply is kept beside the usage log until R asks again;
    // a recommendation put off with Space stays hidden for 30 days.
    let state = usage.parent().unwrap_or(&usage).to_path_buf();
    let (cache, hidden_file) = (
        state.join("recommendations.txt"),
        state.join("recommendations-hidden.tsv"),
    );
    let mut reply = std::fs::read_to_string(&cache).ok();
    let mut cursor = 0;
    loop {
        let text = match &reply {
            Some(text) => text.clone(),
            None => {
                let counts = usage_counts(&usage);
                if counts.is_empty() {
                    choose(
                        ui,
                        "No usage counted yet: use VibeConsole for a while first.",
                        &strings(&["Back"]),
                    )?;
                    return Ok(());
                }
                let pad = Control::from_note(10, 36).ok_or("no example pad")?;
                let example = vibeconsole_core::exchange::export_profile(&mappings::Profile {
                    name: "AI".into(),
                    apps: Vec::new(),
                    mappings: vec![Mapping::new(pad, "Ctrl+T", "hold")?],
                })?;
                let request = format!(
                    "You help with VibeConsole, which maps an Akai MPK mini and an Xbox controller to keys, prompts and apps. From these usage counts (last 30 days) and mappings, suggest up to three changes that would save presses. For each, write one line `recommendation<TAB><what to change, one sentence><TAB><why, one sentence>`, then the change as a file in VibeConsole's tab-separated format with exactly one override line: for a Default mapping keep the profile name AI and the app field -; for an app's profile give a new profile name and the app's desktop ID. Example:\n{example}\nOverrides use the action word shortcut with keys in the 9th field. Terminal commands (`command:`) and risky actions are not available to you: VibeConsole refuses a reply that has one.\n\nCounts:\n{counts}\nMappings:\n{}",
                    mappings::mappings_summary(&mappings::load_config(path)?)
                );
                ui.draw("Asking your agent… this can take a minute.")?;
                let text = ask(ui, path, AskKind::Recommendations, &request)?;
                std::fs::create_dir_all(&state).map_err(stage(Stage::FileIo))?;
                crate::actions::write_atomic(&cache, &text).map_err(stage(Stage::FileIo))?;
                reply = Some(text.clone());
                text
            }
        };
        let today = crate::usage::today();
        let hidden_text = std::fs::read_to_string(&hidden_file).unwrap_or_default();
        let hidden = hidden_text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .filter(|(day, _)| day.parse::<i64>().is_ok_and(|d| today - d < 30))
            .map(|(_, what)| what.to_owned())
            .collect::<Vec<_>>();
        let shown = mappings::recommendations_from_reply(&text)
            .into_iter()
            .filter(|r| !hidden.contains(&r.what))
            .collect::<Vec<_>>();
        cursor = cursor.min(shown.len().saturating_sub(1));
        let agent = mappings::load_config(path)?.look.default_agent;
        let rows = if shown.is_empty() {
            "  No recommendations now. R asks again.".to_owned()
        } else {
            shown
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    format!(
                        "{} {}\n    {}",
                        if i == cursor { ">" } else { " " },
                        r.what,
                        r.why
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        ui.draw(&format!(
            "AI Recommendations · Enter: review and save · A: apply all · Space: not now · R: refresh · Esc: back\n{rows}\n\nWritten by {agent} from your usage counts (Insights) and mappings. {}",
            sent_skill(AskKind::Recommendations)
        ))?;
        let hide = |whats: &[String]| -> Result<()> {
            let mut kept = hidden_text
                .lines()
                .filter(|l| {
                    l.split_once('\t')
                        .is_some_and(|(d, _)| d.parse::<i64>().is_ok_and(|d| today - d < 30))
                })
                .map(|l| format!("{l}\n"))
                .collect::<String>();
            for what in whats {
                kept += &format!("{today}\t{what}\n");
            }
            std::fs::create_dir_all(&state).map_err(stage(Stage::FileIo))?;
            crate::actions::write_atomic(&hidden_file, &kept).map_err(stage(Stage::FileIo))
        };
        match ui.key()? {
            Some(Key::Up) => cursor = cursor.saturating_sub(1),
            Some(Key::Down) if cursor + 1 < shown.len() => cursor += 1,
            Some(Key::Space) if !shown.is_empty() => hide(&[shown[cursor].what.clone()])?,
            Some(Key::Enter) if !shown.is_empty() => {
                match review_recommendation(ui, path, &shown[cursor]) {
                    Ok(true) => hide(&[shown[cursor].what.clone()])?,
                    Ok(false) => {}
                    Err(error) => not_saved(ui, &error)?,
                }
            }
            // v7.7 ticket 266: every recommendation in one review and one save.
            Some(Key::Character(b'a' | b'A')) if !shown.is_empty() => {
                match apply_all_recommendations(ui, path, &shown) {
                    Ok(applied) => hide(&applied)?,
                    Err(error) => not_saved(ui, &error)?,
                }
            }
            Some(Key::Character(b'r' | b'R')) => reply = None,
            Some(Key::Escape) => return Ok(()),
            _ => {}
        }
    }
}
/// v7.7 ticket 266: one recommendation's change put into `config`, checked like any AI
/// reply (an app profile, or Default mappings whose replacements are asked), in words.
/// Nothing is saved here.
fn stage_recommendation(
    ui: &mut impl Ui,
    config: &mut mappings::Config,
    recommendation: &mappings::Recommendation,
    devices: &[mappings::ProfileDevice],
) -> Result<Vec<String>> {
    let profile = recommendation.text.lines().nth(1).unwrap_or_default();
    if profile.split('\t').nth(2) != Some("-") {
        let text = vibeconsole_core::exchange::profile_text_from_reply(&recommendation.text)
            .ok_or("the reply has no profile in VibeConsole's format")?;
        let mut profile = vibeconsole_core::exchange::import_profile(&text, config)?;
        mappings::check_profile_controls(&mut profile, devices)?;
        mappings::refuse_risky(&profile.mappings)?;
        let words = vec![mappings::profile_in_words(&profile)];
        config.profiles.push(profile);
        return Ok(words);
    }
    let new = mappings::mappings_from_reply(&recommendation.text, config, devices)?;
    merge_default(ui, config, new, true)
}
/// v7.7 ticket 266: A on AI Recommendations: every change staged in turn (a refused one is
/// left out with its reason), shown in one review, saved in one atomic save on Save all.
/// Returns what was applied.
fn apply_all_recommendations(
    ui: &mut impl Ui,
    path: &Path,
    shown: &[mappings::Recommendation],
) -> Result<Vec<String>> {
    let mut config = mappings::load_config(path)?;
    let devices = mappings::profile_devices(&config, ui.context(), ui.program().as_ref());
    let (mut applied, mut changes, mut left) = (Vec::new(), Vec::new(), Vec::new());
    for recommendation in shown {
        let mut staged = config.clone();
        match stage_recommendation(ui, &mut staged, recommendation, &devices) {
            Ok(words) if !words.is_empty() => {
                config = staged;
                applied.push(recommendation.what.clone());
                changes.push(format!("{}\n  {}", recommendation.what, words.join("\n  ")));
            }
            Ok(_) => left.push(format!(
                "  {}: you kept what it does now",
                recommendation.what
            )),
            Err(error) => left.push(format!("  {}: {error}", recommendation.what)),
        }
    }
    if applied.is_empty() {
        choose(
            ui,
            &format!("Nothing to apply; nothing saved.\n{}", left.join("\n")),
            &strings(&["Back"]),
        )?;
        return Ok(Vec::new());
    }
    let left = if left.is_empty() {
        String::new()
    } else {
        format!("\nLeft out:\n{}", left.join("\n"))
    };
    if !practice::review(
        ui,
        &format!(
            "Apply all {} recommendation{}?\n\n{}{left}",
            applied.len(),
            if applied.len() == 1 { "" } else { "s" },
            changes.join("\n")
        ),
        "Save all",
        &config,
    )? {
        return Ok(Vec::new());
    }
    mappings::save_config(path, &config)?;
    Ok(applied)
}
/// v7.7 ticket 171: one recommendation's change, reviewed like any AI reply: a Default
/// mapping (its replacement needs its yes) or an app profile; true when saved.
fn review_recommendation(
    ui: &mut impl Ui,
    path: &Path,
    recommendation: &mappings::Recommendation,
) -> Result<bool> {
    let mut config = mappings::load_config(path)?;
    let devices = mappings::profile_devices(&config, ui.context(), ui.program().as_ref());
    let profile = recommendation.text.lines().nth(1).unwrap_or_default();
    if profile.split('\t').nth(2) != Some("-") {
        return review_profile(
            ui,
            path,
            config,
            &recommendation.text,
            &devices,
            AskKind::Recommendations,
        );
    }
    let new = mappings::mappings_from_reply(&recommendation.text, &config, &devices)
        .map_err(|e| format!("the recommendation: {e}; nothing saved"))?;
    let words = merge_default(ui, &mut config, new, true)?;
    if words.is_empty() {
        return Ok(false);
    }
    if !practice::review(
        ui,
        &format!(
            "{}\n{}\n\n{}",
            recommendation.what,
            recommendation.why,
            words.join("\n")
        ),
        "Save",
        &config,
    )? {
        return Ok(false);
    }
    mappings::save_config(path, &config)?;
    Ok(true)
}
fn agent_install_status(path: &str, home: Option<&Path>, binary: &str) -> Option<String> {
    let on_path = mappings::executable_path(path, binary);
    if binary == "omp"
        && let Some(bin) = home.map(|home| home.join(".bun/bin"))
        && let Some(launcher) = mappings::executable_path(bin.to_str()?, binary)
    {
        let uses_bun = on_path.as_ref().is_some_and(|found| {
            std::fs::canonicalize(found)
                .ok()
                .zip(std::fs::canonicalize(launcher).ok())
                .is_some_and(|(found, launcher)| found == launcher)
        });
        if on_path.is_none() || (uses_bun && !mappings::executable_on_path(path, "bun")) {
            return Some("installed · unavailable on this PATH".into());
        }
    }
    on_path.map(|_| format!("installed ({binary} on PATH)"))
}

/// v7.8 ticket 47: why `method`'s tool can't install here (None: it can). Bun links what
/// it installs into ~/.bun/bin, so that folder must be on PATH for the agent to be found.
fn installer_missing(
    path: &str,
    home: Option<&Path>,
    method: mappings::Installer,
) -> Option<String> {
    let tool = method.tool()?;
    if !mappings::executable_on_path(path, tool) {
        return Some(format!(
            "{} needs {tool}, which isn't on PATH",
            method.word()
        ));
    }
    let bun_bin = home.map(|home| home.join(".bun/bin"));
    if method == mappings::Installer::Bunx
        && !bun_bin.is_some_and(|bin| std::env::split_paths(path).any(|p| p == bin))
    {
        return Some("bunx needs ~/.bun/bin on PATH, where Bun puts what it installs".into());
    }
    None
}
/// v7.8 ticket 47: 3 Agents › Agent installer. Each method with whether its tool is here
/// (looked up, never run); picking one saves it (Auto or a method, kept until changed); the
/// last rows install bun (with bunx), npm or pnpm with mise, only after a confirm.
fn installer_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    use mappings::Installer;
    loop {
        let mut config = mappings::load_config(path)?;
        let (path_var, home, _) = ui.lookup_env();
        let mut rows = Installer::ALL
            .map(|method| {
                let mark = if method == config.look.agent_installer { "●" } else { "○" };
                let here = match (method, installer_missing(&path_var, home.as_deref(), method)) {
                    (Installer::Auto, _) => "the first with a reviewed recipe that's here".into(),
                    (Installer::Bunx, None) => "found · bunx alone only runs from Bun's cache, so this installs with bun install -g".into(),
                    (_, None) => "found".to_string(),
                    (_, Some(why)) => why,
                };
                format!("{mark} {} · {here}", installer_label(method))
            })
            .to_vec();
        rows.extend(strings(&[
            "Provision bun (and bunx) with mise",
            "Provision npm (Node.js LTS) with mise",
            "Provision pnpm with mise",
        ]));
        let Some(choice) = choose(
            ui,
            "Agent installer: how 3 Agents › Install agents installs. Nothing is installed until you confirm.",
            &rows,
        )?
        else {
            return Ok(());
        };
        match Installer::ALL.get(choice) {
            Some(&method) => {
                config.look.agent_installer = method;
                mappings::save_config(path, &config)?;
            }
            None => {
                if let Err(error) =
                    provision(ui, ["bun", "npm", "pnpm"][choice - Installer::ALL.len()])
                {
                    not_saved(ui, &error)?;
                }
            }
        }
    }
}
/// v7.8 ticket 47: install `tool` with `mise use -g` after a confirm, then look for it on
/// PATH again: found, or still missing (said so, never claimed installed).
fn provision(ui: &mut impl Ui, tool: &str) -> Result<()> {
    let (spec, needs): (&str, &[&str]) = match tool {
        "bun" => ("bun@latest", &["bun", "bunx"]),
        "npm" => ("node@lts", &["npm"]),
        _ => ("pnpm@latest", &["pnpm"]),
    };
    let (path_var, _, _) = ui.lookup_env();
    if !mappings::executable_on_path(&path_var, "mise") {
        return Err(format!("validation: mise: not found on PATH, so {tool} can't be provisioned here; install mise (mise.jdx.dev) or {tool} yourself").into());
    }
    if question(
        ui,
        &format!("Install {tool} with mise?\n  mise use -g {spec}"),
        &strings(&["Cancel", "Install"]),
    )? != Some(1)
    {
        return Ok(());
    }
    ui.draw(&format!(
        "Installing {tool} with mise… this can take a minute."
    ))?;
    ui.run(&["mise", "use", "-g", spec])
        .map_err(|e| format!("mise: {e}; nothing else changed"))?;
    let (path_var, _, _) = ui.lookup_env();
    let missing = (needs.iter())
        .filter(|t| !mappings::executable_on_path(&path_var, t))
        .copied()
        .collect::<Vec<_>>();
    let note = if missing.is_empty() {
        format!("mise installed {tool}: {} found on PATH.", needs.join(", "))
    } else {
        format!(
            "mise finished, but {} isn't on PATH yet: activate mise in your shell (mise activate) or add its shims folder, then reopen VibeConsole.",
            missing.join(", ")
        )
    };
    choose(ui, &note, &strings(&["Back"]))?;
    Ok(())
}
/// v7.7 ticket 176: install a missing agent in a visible terminal after confirmation;
/// v7.8 ticket 47: with the saved installer's method, shown before it runs, or why none can.
/// A method that started and failed is never swapped for another.
fn install_agent(ui: &mut impl Ui, path: &Path, index: usize) -> Result<()> {
    let agent = *mappings::AgentKind::ALL.get(index).ok_or("no such agent")?;
    let (name, binary) = (agent.name(), agent.binary());
    let (path_var, home, _) = ui.lookup_env();
    if let Some(status) = agent_install_status(&path_var, home.as_deref(), binary) {
        choose(ui, &format!("{name} is {status}."), &strings(&["Back"]))?;
        return Ok(());
    }
    let choice = mappings::load_config(path)?.look.agent_installer;
    let (method, install) = match mappings::pick_installer(choice, agent, |m| {
        installer_missing(&path_var, home.as_deref(), m)
    }) {
        Ok(found) => found,
        Err(why) => {
            choose(
                ui,
                &format!(
                    "Can't install {name} with {}: {why}.\nChoose another method or provision a tool in 3 Agents › Agent installer.",
                    installer_label(choice)
                ),
                &strings(&["Back"]),
            )?;
            return Ok(());
        }
    };
    if question(
        ui,
        &format!(
            "Install {name} with {}?\n\nThis runs in a visible terminal, where you see every line and answer any password prompt:\n  {install}",
            method.word()
        ),
        &strings(&["Cancel", "Install in a terminal"]),
    )? != Some(1)
    {
        return Ok(());
    }
    let dir = home.unwrap_or_else(|| PathBuf::from("/"));
    let shown = ui.show_in_terminal(
        &format!("install-{binary}"),
        &dir.display().to_string(),
        &["sh", "-c", install],
    )?;
    choose(
        ui,
        &format!(
            "{shown}.\n3 Agents shows {name} as installed only once {binary} is found on PATH; if it isn't after the install, add the folder the {} install used to PATH.",
            method.word()
        ),
        &strings(&["Back"]),
    )?;
    Ok(())
}
/// v7.7 ticket 175: 3 Agents › Default agent: Enter moves to the next agent that is on PATH
/// and has a one-shot command (looked up, never run); Ollama asks for its model first, and
/// Esc keeps the current agent.
fn next_agent(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let (path_var, _, _) = ui.lookup_env();
    let next = config
        .look
        .default_agent
        .next_default(|binary| mappings::executable_on_path(&path_var, binary));
    if next == config.look.default_agent && next != mappings::AgentKind::Ollama {
        choose(
            ui,
            &format!(
                "No other installed agent has a one-shot command; {} stays the default. Install one in 3 Agents › Install agents.",
                config.look.agent_label()
            ),
            &strings(&["Back"]),
        )?;
        return Ok(());
    }
    let model = if next == mappings::AgentKind::Ollama {
        let Some(model) = text_entry(ui, "Ollama model to ask (e.g. llama3.2)", "")? else {
            return Ok(());
        };
        let model = model.trim().to_owned();
        if !mappings::valid_model(&model) {
            return Err(
                "validation: an Ollama model is one word of letters, digits, . _ : / and -; nothing saved"
                    .into(),
            );
        }
        model
    } else {
        String::new()
    };
    config.look.default_agent = next;
    config.look.agent_model = model;
    mappings::save_config(path, &config)
}
/// v7.7 ticket 146: the AI settings switch: sharing on or off (config v33 `ai-share-usage`).
fn switch_share(path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    config.look.share_usage = !config.look.share_usage;
    mappings::save_config(path, &config)
}
/// v7.7 ticket 148: a free question about the setup ("Why didn't Pad 6 fire?"), answered in
/// words from what `vibeconsole describe` and doctor's problems say (read-only). The answer
/// changes nothing; a profile it proposes goes through the same review, saved only on Save.
fn ask_about(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(question) = text_entry(ui, "Ask about your setup (e.g. Why didn't Pad 6 fire?)", "")?
    else {
        return Ok(());
    };
    let question = question.trim().chars().take(500).collect::<String>();
    if question.is_empty() {
        return Ok(());
    }
    let config = mappings::load_config(path)?;
    let describe = mappings::describe_text(&config, None, &[]);
    let problems = crate::runtime::problems(
        vibeconsole_core::uinput::check(Path::new("/")),
        crate::runtime::on_path,
        true,
        None,
    )
    .iter()
    .map(|p| format!("- {}: {}", p.stage, p.message))
    .collect::<Vec<_>>()
    .join("\n");
    let request = format!(
        "You help with VibeConsole, which maps an Akai MPK mini and an Xbox controller to keys, prompts and apps. Answer the question in plain words, short, from the facts below only; say when they don't tell. Change nothing yourself. If a change would help, you may add one app profile in VibeConsole's format in a ``` block (overrides use the word shortcut; terminal commands and risky actions are not available).\n\nQuestion: {question}\n\nThe setup (vibeconsole describe):\n{describe}\nProblems doctor sees:\n{}\n",
        if problems.is_empty() {
            "none".to_string()
        } else {
            problems
        }
    );
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(ui, path, AskKind::About, &request)?;
    let answer = reply
        .split("```")
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut lines = crate::screen::wrap(&answer, ui.width().saturating_sub(6));
    let proposal = vibeconsole_core::exchange::profile_text_from_reply(&reply);
    lines.push(String::new());
    lines.push(sent_skill(AskKind::About));
    if proposal.is_some() {
        lines.push("Review the change it proposes".into());
    }
    lines.push("Back".into());
    let picked = choose(ui, "The answer · nothing was changed", &lines)?;
    match (proposal, picked) {
        (Some(text), Some(at)) if at + 2 == lines.len() => {
            let devices = mappings::profile_devices(&config, ui.context(), ui.program().as_ref());
            review_profile(ui, path, config, &text, &devices, AskKind::About).map(drop)
        }
        _ => Ok(()),
    }
}
fn ai_profile(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(app) = pick_app(ui)? else {
        return Ok(());
    };
    let Some(wish) = text_entry(ui, "What should the pads do in this app? (optional)", "")? else {
        return Ok(());
    };
    let config = mappings::load_config(path)?;
    // v7 ticket 141: which devices the profile is for; Claude is given each one's controls.
    let all = mappings::profile_devices(&config, ui.context(), ui.program().as_ref());
    let Some(picked) = pick_devices(ui, &all)? else {
        return Ok(());
    };
    let devices = all
        .into_iter()
        .enumerate()
        .filter(|(i, _)| picked.contains(i))
        .map(|(_, d)| d)
        .collect::<Vec<_>>();
    let request = mappings::profile_request(&app, &wish, &devices)?;
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(ui, path, AskKind::Profile, &request)?;
    let text = vibeconsole_core::exchange::profile_text_from_reply(&reply)
        .ok_or("Claude's reply has no profile in VibeConsole's format; nothing saved")?;
    review_profile(ui, path, config, &text, &devices, AskKind::Profile).map(drop)
}
/// v7.7 ticket 168: Ask for mappings (fills empty Default controls) and Ask to map agents
/// (jump buttons, needs-me, octave lights). The reply is checked in full like an import;
/// each replacement is shown old → new and needs its own yes; saved only on Save.
/// v7.7 ticket 169: a whole setup is the same ask for a goal (replacements still need their
/// yes); a preset is saved to Presets under its name with the changes, not applied.
fn ask_mappings(ui: &mut impl Ui, path: &Path, kind: AskKind) -> Result<()> {
    let agents = kind == AskKind::MapAgents;
    let preset = match kind {
        AskKind::Preset => {
            let Some(name) = text_entry(ui, "Preset name (1–32 characters)", "")? else {
                return Ok(());
            };
            let name = name.trim().to_owned();
            if !mappings::valid_profile_name(&name) {
                return Err("a preset name is 1–32 printable characters; nothing saved".into());
            }
            let file = beside(path, "presets").join(mappings::preset_file_name(&name));
            if file.exists() {
                return Err(format!("preset {name} exists; nothing saved").into());
            }
            Some(file)
        }
        _ => None,
    };
    let Some(wish) = text_entry(
        ui,
        match kind {
            AskKind::MapAgents => "What should the agent buttons do? (optional)",
            AskKind::Setup => "What is the setup for? (e.g. I stream, I code with Claude)",
            AskKind::Preset => "What should the preset do?",
            _ => "What should your empty buttons do? (optional)",
        },
        "",
    )?
    else {
        return Ok(());
    };
    let wish = match kind {
        AskKind::Setup | AskKind::Preset if wish.trim().is_empty() => return Ok(()),
        AskKind::Setup => format!(
            "A whole setup for: {}. Controls in use may be replaced where the goal needs them.",
            wish.trim()
        ),
        AskKind::Preset => format!(
            "A whole setup saved as a preset for later: {}. Controls in use may be replaced.",
            wish.trim()
        ),
        _ => wish,
    };
    let mut config = mappings::load_config(path)?;
    let all = mappings::profile_devices(&config, ui.context(), ui.program().as_ref());
    let Some(picked) = pick_devices(ui, &all)? else {
        return Ok(());
    };
    let devices = all
        .into_iter()
        .enumerate()
        .filter(|(i, _)| picked.contains(i))
        .map(|(_, d)| d)
        .collect::<Vec<_>>();
    let request = if agents {
        mappings::map_agents_request(&wish, &devices, &config)?
    } else {
        mappings::mappings_request(&wish, &devices, &config)?
    };
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(ui, path, kind, &request)?;
    let refused = |e: Box<dyn std::error::Error>| format!("the reply: {e}; nothing saved");
    let new = mappings::mappings_from_reply(&reply, &config, &devices).map_err(refused)?;
    let octaves = if agents {
        mappings::check_agent_mappings(&reply, &new, &config).map_err(refused)?
    } else {
        Vec::new()
    };
    let mut words = merge_default(ui, &mut config, new, preset.is_none())?;
    for (name, octave) in octaves {
        if let Some(agent) = config.agents.iter_mut().find(|a| a.name == name)
            && agent.octave != octave
        {
            words.push(format!(
                "Agent {name}: octave light {} → {octave}",
                agent.octave
            ));
            agent.octave = octave;
        }
    }
    if words.is_empty() {
        choose(ui, "Nothing to change; nothing saved.", &strings(&["Back"]))?;
        return Ok(());
    }
    let sent = devices
        .iter()
        .map(|d| d.name)
        .collect::<Vec<_>>()
        .join(" and ");
    if !practice::review(
        ui,
        &format!(
            "{} suggests:\n{}\n\nSent: the controls of the {sent} and what each does now{}. {}",
            config.look.default_agent,
            words.join("\n"),
            match &preset {
                _ if agents => ", and your agents' names, hosts and folders".to_owned(),
                Some(file) => format!(
                    "\nSaved to Presets as {}, not applied: load it from 2 Mappings › Presets.",
                    file.display()
                ),
                None => String::new(),
            },
            sent_skill(kind)
        ),
        "Save",
        &config,
    )? {
        return Ok(());
    }
    match preset {
        Some(file) => {
            std::fs::create_dir_all(beside(path, "presets")).map_err(stage(Stage::FileIo))?;
            mappings::save_config(&file, &config)
        }
        None => mappings::save_config(path, &config),
    }
}
/// v7.7 ticket 168: AI mappings into Default: an empty control is filled; a control in use
/// is replaced only after its own yes (when `ask` is set). Returns each change in words.
fn merge_default(
    ui: &mut impl Ui,
    config: &mut mappings::Config,
    new: Vec<Mapping>,
    ask: bool,
) -> Result<Vec<String>> {
    let mut words = Vec::new();
    for m in new {
        // v7.7 ticket 268: a built-in Xbox default counts as what it does now.
        match mappings::doing_now(config, m.context, m.control) {
            None => words.push(format!("{}: {} (was empty)", m.label, m.action_label())),
            Some(old) => {
                let change = format!("{}: {} → {}", m.label, old.action_label(), m.action_label());
                if ask
                    && question(
                        ui,
                        &format!("Replace?\n{change}"),
                        &strings(&["Keep what it does now", "Replace it"]),
                    )? != Some(1)
                {
                    continue;
                }
                config
                    .mappings
                    .retain(|x| !(x.context == m.context && x.control == m.control));
                words.push(change);
            }
        }
        config.mappings.push(m);
    }
    Ok(words)
}
/// v7.7 ticket 168: Ask to set up agents. Agent CLIs are looked up on PATH (never run) and
/// git folders found under home; only their names and paths are sent. Each proposed agent
/// is checked like Add agent; saved only on Save.
fn ask_setup_agents(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(wish) = text_entry(ui, "Anything about your agents? (optional)", "")? else {
        return Ok(());
    };
    let (path_var, home, _) = ui.lookup_env();
    let clis = mappings::clis_on_path(&path_var);
    let folders = home
        .as_deref()
        .map(mappings::git_folders)
        .unwrap_or_default();
    let config = mappings::load_config(path)?;
    let request = mappings::setup_agents_request(&wish, &clis, &folders, &config);
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(ui, path, AskKind::SetupAgents, &request)?;
    let (new, words) = mappings::agent_setup_from_reply(&reply, &clis, &folders, &config)
        .map_err(|e| format!("the reply: {e}; nothing saved"))?;
    if question(
        ui,
        &format!(
            "{} suggests:\n{}\n\nSent: the names of the agent CLIs found on PATH ({}) and the paths of {} project folders under your home folder. Nothing was run. {}",
            config.look.default_agent,
            words.join("\n"),
            if clis.is_empty() {
                "none".into()
            } else {
                clis.join(", ")
            },
            folders.len(),
            sent_skill(AskKind::SetupAgents)
        ),
        &strings(&["Cancel", "Save"]),
    )? != Some(1)
    {
        return Ok(());
    }
    save_changed_agent_folders(ui, path, &config, new).map(|_| ())
}
/// v7.7 ticket 169: Ask for a prompt: what it's for, up to three questions from the agent
/// (each answered in a text entry), then the prompt it writes; Name it opens it in the prompt box
/// and saves it under a checked name. Esc at any step saves nothing.
fn ask_prompt(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(wish) = text_entry(ui, "What should the prompt do?", "")? else {
        return Ok(());
    };
    let wish = wish.trim().chars().take(500).collect::<String>();
    if wish.is_empty() {
        return Ok(());
    }
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(
        ui,
        path,
        AskKind::Prompt,
        &format!(
            "You help write a prompt for a coding agent; VibeConsole sends it from a controller pad. The user wants: {wish}\n\nBefore writing it, ask up to three short questions whose answers you need, one per line, each starting with `Q:`. Reply with only the questions."
        ),
    )?;
    let mut answers = String::new();
    for question in mappings::questions_from_reply(&reply) {
        let Some(answer) = text_entry(ui, &question, "")? else {
            return Ok(());
        };
        answers += &format!(
            "Q: {question}\nA: {}\n",
            answer.trim().chars().take(500).collect::<String>()
        );
    }
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(
        ui,
        path,
        AskKind::Prompt,
        &format!(
            "Write the prompt. The user wants: {wish}\n{answers}\nReply with only the prompt text: no code fences, nothing before or after it."
        ),
    )?;
    let body = prompt_from_reply(&reply);
    if body.is_empty() {
        return Err("the reply has no prompt; nothing saved".into());
    }
    if choose(
        ui,
        &format!(
            "{} wrote this prompt:\n\n{body}\n\n{}",
            mappings::load_config(path)?.look.default_agent,
            sent_skill(AskKind::Prompt)
        ),
        &strings(&["Cancel", "Name it, then edit it"]),
    )? != Some(1)
    {
        return Ok(());
    }
    let Some(name) = text_entry(ui, "Prompt name", "")? else {
        return Ok(());
    };
    let dir = crate::actions::prompts_dir_for(path)?;
    if prompt_files(&dir)?.iter().any(|f| f == name.trim()) {
        return Err(format!("prompt {} already exists; nothing saved", name.trim()).into());
    }
    edit_prompt_from(ui, &dir, name.trim(), Some(&body), None).map(|_| ())
}
/// v9 ticket 97: Create a skill: what it should do, up to three questions, then the skill and
/// its prompt to read; each shell command in it needs its own yes, then Save. Esc or Cancel at
/// any step saves nothing. What VibeConsole can't do yet is said, with the way to ask for it.
fn ask_create_skill(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(wish) = text_entry(ui, "What should the skill do?", "")? else {
        return Ok(());
    };
    let wish = wish.trim().chars().take(500).collect::<String>();
    if wish.is_empty() {
        return Ok(());
    }
    let mut answers = String::new();
    ui.draw("Asking your agent… this can take a minute.")?;
    let mut reply = ask(
        ui,
        path,
        AskKind::CreateSkill,
        &format!(
            "The user wants a skill: {wish}\n\nBefore writing it, ask up to three short questions whose answers you need, one per line, each starting with `Q:`. Reply with only the questions, or with only the `cannot` line."
        ),
    )?;
    let questions = mappings::questions_from_reply(&reply);
    if !questions.is_empty() || !reply.lines().any(|l| l.starts_with("cannot\t")) {
        for question in questions {
            let Some(answer) = text_entry(ui, &question, "")? else {
                return Ok(());
            };
            answers += &format!(
                "Q: {question}\nA: {}\n",
                answer.trim().chars().take(500).collect::<String>()
            );
        }
        ui.draw("Asking your agent… this can take a minute.")?;
        reply = ask(
            ui,
            path,
            AskKind::CreateSkill,
            &format!(
                "Write the skill. The user wants: {wish}\n{answers}\nReply with only the skill in the reply format, or with only the `cannot` line."
            ),
        )?;
    }
    let skill = match crate::skills::from_reply(&reply)? {
        crate::skills::Reply::Skill(skill) => skill,
        crate::skills::Reply::Cannot(why) => {
            let title = format!("VibeConsole can't do this yet: {why}\nNothing was saved.");
            let rows = strings(&["Back", "Ask how to improve VibeConsole"]);
            return match choose(ui, &title, &rows)? {
                Some(1) => ask_improve(ui, &wish),
                _ => Ok(()),
            };
        }
    };
    let (programs, home, _) = ui.lookup_env();
    let home = home.ok_or("validation: no home folder to save the skill in; nothing saved")?;
    skill.check_name(path, &home)?;
    let agent = mappings::load_config(path)?.look.default_agent;
    let title = format!(
        "{agent} wrote this. {}\n\n{}",
        sent_skill(AskKind::CreateSkill),
        skill.review()
    );
    let every = title.lines().map(str::to_owned).collect::<Vec<_>>();
    let commands = skill.commands(&programs);
    let save = match commands.len() {
        0 => "Save".to_owned(),
        n => format!("Save (asks about its {n} shell commands first)"),
    };
    let rows = ["Cancel".to_owned(), save];
    if question_listing(
        ui,
        &title,
        "See the whole skill",
        &every,
        every.len(),
        &rows,
    )? != Some(1)
    {
        return Ok(());
    }
    if !keep_commands(ui, &commands)? {
        return Ok(());
    }
    let saved = skill.save(path, &home)?;
    choose(ui, &saved, &strings(&["Back"]))?;
    Ok(())
}
/// Shows each shell command of a skill in full; whether every one got its own yes.
fn keep_commands(ui: &mut impl Ui, commands: &[String]) -> Result<bool> {
    for command in commands {
        let title = format!("The skill tells the agent to run this shell command:\n{command}");
        let every = command.lines().map(str::to_owned).collect::<Vec<_>>();
        let rows = strings(&["Cancel", "Yes, keep this command"]);
        let see = "See the whole command";
        if question_listing(ui, &title, see, &every, every.len(), &rows)? != Some(1) {
            return Ok(false);
        }
    }
    Ok(true)
}
/// v9 ticket 98: one skill the user made: run, read, edit, rename or delete it.
fn my_skill(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let mut name = name.to_owned();
    if let Err(error) = crate::skills::file(path, &name) {
        return not_saved(ui, &error);
    }
    loop {
        let agent = mappings::load_config(path)?.look.default_agent;
        let run = format!("Run with {agent}");
        let rows = strings(&[&run, "Read", "Edit", "Rename", "Delete", "Back"]);
        let picked = choose(ui, &format!("Skill {name}"), &rows)?;
        let result = match picked {
            Some(0) => run_skill(ui, path, &name),
            Some(1) => crate::skills::file(path, &name).and_then(|file| {
                let text = std::fs::read_to_string(file).map_err(stage(Stage::FileIo))?;
                let lines = text.lines().map(str::to_owned).collect::<Vec<_>>();
                let rows = [wrapped_rows(ui, &lines), strings(&["Back"])].concat();
                choose(ui, &format!("Skill {name}"), &rows).map(drop)
            }),
            Some(2) => edit_skill(ui, path, &name),
            Some(3) => match rename_skill(ui, path, &name) {
                Ok(Some(new)) => {
                    name = new;
                    Ok(())
                }
                other => other.map(drop),
            },
            Some(4) => match delete_skill(ui, path, &name) {
                Ok(true) => return Ok(()),
                other => other.map(drop),
            },
            _ => return Ok(()),
        };
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}
/// The skill's file in the prompt box, checked like a new one: the name stays, the rule for
/// highlighted and copied text comes back, a new shell command needs its own yes. A refused
/// text stays in the box.
fn edit_skill(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let file = crate::skills::file(path, name)?;
    let old = std::fs::read_to_string(&file).map_err(stage(Stage::FileIo))?;
    let programs = ui.lookup_env().0;
    let known =
        crate::skills::edited(&old, &old, name).map_or(Vec::new(), |s| s.commands(&programs));
    let scratch = file.with_file_name(".SKILL.md.edit");
    let result = (|| -> Result<()> {
        std::fs::write(&scratch, &old).map_err(stage(Stage::FileIo))?;
        while prompt_box(ui, &format!("Skill {name}"), &scratch, None)? {
            let new = std::fs::read_to_string(&scratch).map_err(stage(Stage::FileIo))?;
            match crate::skills::edited(&old, &new, name) {
                Err(error) => not_saved(ui, &error)?,
                Ok(skill) => {
                    let mut commands = skill.commands(&programs);
                    commands.retain(|c| !known.contains(c));
                    if keep_commands(ui, &commands)? {
                        return crate::skills::save_edit(path, &old, &skill);
                    }
                }
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&scratch);
    result
}
/// What uses skill `name`: the prompts and skills that name it, then the pads and presets that
/// send one, and the sequence steps whose own text names it.
fn skill_uses(
    ui: &impl Ui,
    path: &Path,
    name: &str,
    users: &[crate::skills::User],
) -> Result<Vec<String>> {
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let program = ui.program();
    let of = |names: &dyn Fn(&crate::actions::Action) -> bool| {
        let mut uses = mappings::uses_of(&config, program.as_ref(), names);
        uses.extend(preset_uses(path, &config, program.as_ref(), names));
        // These lists are worded for a delete that clears them; a skill's never does.
        for used in &mut uses {
            for end in ["deleted", "cleared"] {
                *used = used.replace(&format!(" (left with no steps, {end})"), "");
            }
        }
        uses
    };
    let sends = |file: &&str| users.iter().any(|u| u.prompt.as_deref() == Some(*file));
    let mut uses = users.iter().map(|u| u.what.clone()).collect::<Vec<_>>();
    uses.extend(of(&|a| a.prompt_files().iter().any(sends)));
    let own =
        of(&|a| (a.own_prompt_texts().iter()).any(|text| crate::skills::names_skill(text, name)));
    uses.extend(own.into_iter().map(|used| format!("{used} (its own text)")));
    Ok(uses)
}
/// Asks `question` with what uses the skill in it; whether `yes` was picked.
fn confirm_skill(
    ui: &mut impl Ui,
    question: &str,
    uses: &[String],
    after: &str,
    yes: &str,
) -> Result<bool> {
    let used = match uses.is_empty() {
        true => "No prompt or pad uses it.".to_owned(),
        false => format!("Used by:\n{}", uses.join("\n")),
    };
    let title = format!("{question}\n{after}\n{used}");
    let rows = strings(&["Cancel", yes]);
    Ok(question_listing(ui, &title, "See every use", uses, uses.len(), &rows)? == Some(1))
}
/// Renames skill `name`; the new name once done.
fn rename_skill(ui: &mut impl Ui, path: &Path, name: &str) -> Result<Option<String>> {
    let Some(new) = text_entry(ui, &format!("New name for skill {name}"), name)? else {
        return Ok(None);
    };
    let new = new.trim();
    if new == name {
        return Ok(None);
    }
    let home = skill_home(ui)?;
    let users = crate::skills::users(path, name)?;
    let mut uses = skill_uses(ui, path, name, &users)?;
    let after = "The lines below that name it will say the new name. Prompts keep their own names, so your pads stay as they are. A step's own text isn't changed.";
    uses.extend(users.iter().flat_map(|u| u.lines(name)));
    let question = format!("Rename skill {name} to {new}?");
    if !confirm_skill(ui, &question, &uses, after, "Rename")? {
        return Ok(None);
    }
    crate::skills::rename(path, &home, name, new)?;
    Ok(Some(new.to_owned()))
}
/// Moves skill `name` to Deleted skills after one yes; whether it did.
fn delete_skill(ui: &mut impl Ui, path: &Path, name: &str) -> Result<bool> {
    let home = skill_home(ui)?;
    let users = crate::skills::users(path, name)?;
    let uses = skill_uses(ui, path, name, &users)?;
    let after = "It moves to Deleted skills, where you can restore it. What uses it stays as it is, and finds no skill until then.";
    if !confirm_skill(ui, &format!("Delete skill {name}?"), &uses, after, "Delete")? {
        return Ok(false);
    }
    crate::skills::delete(path, &home, name)?;
    Ok(true)
}
fn skill_home(ui: &impl Ui) -> Result<PathBuf> {
    Ok((ui.lookup_env().1).ok_or("validation: no home folder with the agents' skills")?)
}
/// v9 ticket 98: the deleted skills; picking one restores it for every agent.
fn deleted_skills(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let names = crate::skills::deleted(path);
    let Some(name) = choose(ui, "Deleted skills", &names)?.and_then(|i| names.get(i)) else {
        return Ok(());
    };
    let rows = strings(&["Restore", "Back"]);
    if choose(ui, &format!("Deleted skill {name}"), &rows)? != Some(0) {
        return Ok(());
    }
    let home = skill_home(ui)?;
    let name = crate::skills::restore(path, &home, name)?;
    let done = format!("Skill {name} is back for Claude Code, Codex and Oh My Pi.");
    choose(ui, &done, &strings(&["Back"])).map(drop)
}
/// An agent's prompt reply as prompt text: code fence lines dropped, trimmed.
fn prompt_from_reply(reply: &str) -> String {
    reply
        .lines()
        .filter(|l| !l.trim_start().starts_with("```"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}
/// v7.8 ticket 48: how a new prompt (4 Prompts, a prompt pad, a sequence step) is written:
/// Some((false, _)) Write your own, Some((true, _)) Draft with AI, None cancelled. v7.9
/// ticket 15: with `single`, the same two again as single use (the second value).
fn authoring(ui: &mut impl Ui, path: &Path, single: bool) -> Result<Option<(bool, bool)>> {
    let agent = mappings::load_config(path)?.look.agent_label();
    let mut rows = vec![
        "Write your own".into(),
        format!("Draft with AI (sent to {agent} when you choose)"),
    ];
    if single {
        rows.push("Write your own, single use (moves to Done once sent)".into());
        rows.push("Draft with AI, single use (moves to Done once sent)".into());
    }
    Ok(choose(
        ui,
        "New prompt: write it yourself, or start from a rough idea your agent turns into a prompt",
        &rows,
    )?
    .map(|i| (i % 2 == 1, i >= 2)))
}
/// v7.8 ticket 48: Draft with AI. A rough idea or a draft goes in the prompt box; Ctrl+S
/// sends it to the default agent (named in the title), Esc sends nothing. Its reply comes
/// back in the box to edit; Ctrl+S there gives the text, Esc gives None. A missing or failing
/// agent keeps the user's own draft in the box, to finish by hand. Nothing is saved here.
fn draft_with_ai(ui: &mut impl Ui, path: &Path, dir: &Path, name: &str) -> Result<Option<String>> {
    let agent = mappings::load_config(path)?.look.agent_label();
    let scratch = dir.join(format!(".{name}.draft"));
    let result = (|| -> Result<Option<String>> {
        let io = stage(Stage::FileIo);
        std::fs::create_dir_all(dir).map_err(&io)?;
        std::fs::write(&scratch, "").map_err(&io)?;
        let title = format!("{name}: a rough idea or a draft · Ctrl+S sends it to {agent}");
        if !prompt_box(ui, &title, &scratch, None)? {
            return Ok(None); // nothing sent
        }
        let draft = std::fs::read_to_string(&scratch).map_err(&io)?;
        if draft.trim().is_empty() {
            return Err("validation: nothing to draft from; nothing sent".into());
        }
        ui.draw(&format!("Asking {agent}… this can take a minute."))?;
        let request = format!(
            "Draft with AI: turn this rough idea or draft into a clear prompt for a coding agent; VibeConsole sends it from a controller pad. Keep what the user asked for; add nothing they didn't.\n\n{draft}\n\nReply with only the prompt text: no code fences, nothing before or after it."
        );
        let (start, title) = match ask(ui, path, AskKind::Prompt, &request)
            .map(|r| prompt_from_reply(&r))
        {
            Ok(body) if !body.is_empty() => (
                body,
                format!("{name}: {agent}'s draft · edit it, Ctrl+S keeps it, Esc saves nothing"),
            ),
            failed => {
                let why = match failed {
                    Err(error) => error.to_string(),
                    Ok(_) => "the reply has no prompt".into(),
                };
                choose(
                    ui,
                    &format!("Draft with AI failed: {why}\nYour draft is kept: finish it by hand."),
                    &strings(&["Back"]),
                )?;
                (
                    draft,
                    format!("{name}: your draft · Ctrl+S keeps it, Esc saves nothing"),
                )
            }
        };
        std::fs::write(&scratch, start).map_err(&io)?;
        if !prompt_box(ui, &title, &scratch, None)? {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&scratch).map_err(&io)?;
        if text.trim().is_empty() {
            return Err("validation: the prompt is empty; nothing saved".into());
        }
        Ok(Some(text))
    })();
    let _ = std::fs::remove_file(&scratch);
    result
}
/// v7.8 ticket 48: a new saved prompt `name` (checked by the caller): Write your own opens
/// the prompt box; Draft with AI saves the reviewed draft. Esc anywhere saves nothing.
fn write_new_prompt(ui: &mut impl Ui, path: &Path, dir: &Path, name: &str) -> Result<bool> {
    let Some((ai, single)) = authoring(ui, path, true)? else {
        return Ok(false);
    };
    if ai {
        if !prompt_name(name) {
            return Err(PROMPT_NAME_RULE.into());
        }
        let Some(text) = draft_with_ai(ui, path, dir, name)? else {
            return Ok(false);
        };
        crate::actions::write_atomic(&dir.join(name), &text).map_err(stage(Stage::FileIo))?;
    } else if !edit_prompt_from(ui, dir, name, None, None)? {
        return Ok(false);
    }
    // A failed single-use config save removes the new prompt.
    if !dir.join(name).is_file() {
        return Ok(false);
    }
    set_single_use(path, name, single).inspect_err(|_| {
        let _ = std::fs::remove_file(dir.join(name));
    })?;
    Ok(true)
}
/// v7.9 tickets 15, 271: prompt `name` single use or not, in one save of the config as it is
/// now; nothing saved when it already is.
fn set_single_use(path: &Path, name: &str, single: bool) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    if config.single_use.iter().any(|n| n == name) == single {
        return Ok(());
    }
    config.single_use.retain(|n| n != name);
    if single {
        config.single_use.push(name.to_owned());
    }
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))
}
/// v7.7 ticket 169: Ask for a prompt sequence. Only the installed skills' names and
/// one-line descriptions (`~/.claude/skills`, the working folder's `.claude/skills`) and the
/// saved prompts' names with how often each was sent (30 days) go; never prompt text. The
/// steps are reviewed, a target picked, and the sequence and its new prompts saved on Save.
fn ask_sequence(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(wish) = text_entry(ui, "What should the sequence do? (optional)", "")? else {
        return Ok(());
    };
    let wish = wish.trim().chars().take(500).collect::<String>();
    let (_, home, here) = ui.lookup_env();
    let skills = [home, here]
        .into_iter()
        .flatten()
        .flat_map(|d| mappings::skills_in(&d.join(".claude/skills")))
        .map(|(name, what)| format!("- {name}: {what}\n"))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<String>();
    let dir = crate::actions::prompts_dir_for(path)?;
    let saved = prompt_files(&dir)?;
    let mut sent = std::collections::HashMap::new();
    if let Some(usage) = ui.usage_dir() {
        let (days, _) = crate::usage::load(&usage, crate::usage::today(), 30);
        for (_, day) in &days {
            for (name, n) in day.of("prompt") {
                *sent.entry(name.to_owned()).or_insert(0) += n;
            }
        }
    }
    let mut prompts = saved
        .iter()
        .map(|p| (sent.get(p).copied().unwrap_or(0), p))
        .collect::<Vec<_>>();
    prompts.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let prompts = prompts
        .iter()
        .take(20)
        .map(|(n, p)| format!("- {p} (sent {n} times)\n"))
        .collect::<String>();
    let request = format!(
        "Build a VibeConsole prompt sequence: one pad sends step 1 on the first tap, step 2 on the next, and so on. {wish}\n\nInstalled skills:\n{}\nSaved prompts (most sent first):\n{}\n\
         Reply with tab-separated lines only:\nsequence<TAB><name>  (letters, digits, - and _)\nstep<TAB><prompt>  (1-16 steps, in order: a saved prompt, or one you make below)\nnew<TAB><prompt><TAB><one line of text>  (a new prompt; a new name)\n\
         A skill is used by writing its name as /<skill> in a new prompt's text.",
        if skills.is_empty() {
            "none\n".into()
        } else {
            skills
        },
        if prompts.is_empty() {
            "none\n".into()
        } else {
            prompts
        },
    );
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(ui, path, AskKind::Sequence, &request)?;
    let (name, steps, new) = mappings::sequence_from_reply(&reply, &saved)
        .map_err(|e| format!("the reply: {e}; nothing saved"))?;
    let mut config = mappings::load_config(path)?;
    if mappings::saved_sequence(&config, &name).is_some() {
        return Err(format!("a sequence named {name} exists; nothing saved").into());
    }
    let words = steps
        .iter()
        .enumerate()
        .map(|(i, step)| match new.iter().find(|(n, _)| n == step) {
            Some((_, text)) => format!("{}. {step} (new): {text}", i + 1),
            None => format!("{}. {step} (saved)", i + 1),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if question(
        ui,
        &format!(
            "{} suggests sequence {name}:\n{words}\n\nSent: your skills' names and descriptions and your saved prompts' names with how often each was sent; never their text. {}",
            config.look.default_agent,
            sent_skill(AskKind::Sequence)
        ),
        &strings(&["Cancel", "Pick where it sends, then Save"]),
    )? != Some(1)
    {
        return Ok(());
    }
    let Some((target, enter)) = prompt_target(ui, path, None)? else {
        return Ok(());
    };
    config.sequences.push((
        name,
        steps
            .into_iter()
            .map(|file| crate::actions::Action::Prompt {
                file,
                target: target.clone(),
                enter,
            })
            .collect(),
    ));
    config.validate()?;
    // The new prompts first; if the config can't be saved they are taken back.
    let mut written = Vec::new();
    let result = (|| -> Result<()> {
        std::fs::create_dir_all(&dir).map_err(stage(Stage::FileIo))?;
        for (name, text) in &new {
            let file = dir.join(name);
            if file.exists() || !prompt_name(name) {
                return Err(format!("prompt {name} exists").into());
            }
            crate::actions::write_atomic(&file, &format!("{text}\n"))
                .map_err(stage(Stage::FileIo))?;
            written.push(file);
        }
        mappings::save_config(path, &config)
    })();
    if result.is_err() {
        for file in written {
            let _ = std::fs::remove_file(file);
        }
    }
    result
}
/// v7.7 ticket 169: the action families made with 0 AI, beside the config.
/// v7.7 ticket 169: a family file's actions, checked in full like an import.
fn read_family(path: &Path, file: &Path) -> Result<mappings::Profile> {
    let mut bare = mappings::load_config(path)?;
    bare.profiles.clear();
    let profile = vibeconsole_core::exchange::import_profile(
        &std::fs::read_to_string(file).map_err(stage(Stage::FileIo))?,
        &bare,
    )?;
    mappings::refuse_risky(&profile.mappings)?;
    Ok(profile)
}
/// v7.7 ticket 169: Ask for an action family: a named group of existing actions (no new
/// kinds), saved under `families/` and listed in /configure; never a command or risky action.
fn ask_family(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(wish) = text_entry(
        ui,
        "What should the family group? (e.g. my browser keys)",
        "",
    )?
    else {
        return Ok(());
    };
    let wish = wish.trim().chars().take(500).collect::<String>();
    if wish.is_empty() {
        return Ok(());
    }
    let config = mappings::load_config(path)?;
    let pad = Control::from_note(10, 36).ok_or("no placeholder pad")?;
    let example = vibeconsole_core::exchange::export_profile(&mappings::Profile {
        name: "Example".into(),
        apps: Vec::new(),
        mappings: vec![Mapping::new(pad, "Ctrl+T", "hold")?],
    })?;
    let forms = crate::actions::ACTION_FORMS
        .iter()
        .filter(|(form, _)| !form.starts_with("command"))
        .map(|(form, what)| format!("- {form}: {what}\n"))
        .collect::<String>();
    let mine = config
        .mappings
        .iter()
        .filter(|m| mappings::refuse_risky(std::slice::from_ref(*m)).is_ok())
        .map(|m| format!("- {}: {}\n", m.action_label(), m.action.encode()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .take(60)
        .collect::<String>();
    let request = format!(
        "Group existing VibeConsole actions into one named action family. {wish}\n\n\
         Reply with only a file in exactly this tab-separated format: the header, one profile line with the family's name (1-32 characters) and the app field -, and whose last field is the number of lines; then one line per action (16 at most), each on the next Bank A pad (note 36, 37, … in the 7th field) as in the example, with the action's name in the 2nd field, the action in the 14th and, for a shortcut, the keys in the 9th:\n\n{example}\n\
         The action forms there are:\n{forms}\nThe user's own actions:\n{}\n\
         Terminal commands (`command:`) and risky actions are not available to you: VibeConsole refuses a reply that has one.",
        if mine.is_empty() {
            "none\n".into()
        } else {
            mine
        },
    );
    ui.draw("Asking your agent… this can take a minute.")?;
    let reply = ask(ui, path, AskKind::Family, &request)?;
    let refused = |e: Box<dyn std::error::Error>| format!("the reply: {e}; nothing saved");
    let text = vibeconsole_core::exchange::profile_text_from_reply(&reply)
        .ok_or("the reply has no family in VibeConsole's format; nothing saved")?;
    let mut bare = config.clone();
    bare.profiles.clear();
    let family = vibeconsole_core::exchange::import_profile(&text, &bare).map_err(refused)?;
    mappings::refuse_risky(&family.mappings).map_err(refused)?;
    let file = beside(path, "families").join(mappings::family_file_name(&family.name));
    if file.exists() {
        return Err(format!("a family named {} exists; nothing saved", family.name).into());
    }
    let words = family
        .mappings
        .iter()
        .map(|m| format!("  {}: {}", m.label, m.action_label()))
        .collect::<Vec<_>>()
        .join("\n");
    if question(
        ui,
        &format!(
            "{} suggests family {}:\n{words}\n\nSaved under {}; pick it in /configure › Action family. {}",
            config.look.default_agent,
            family.name,
            file.display(),
            sent_skill(AskKind::Family)
        ),
        &strings(&["Cancel", "Save"]),
    )? != Some(1)
    {
        return Ok(());
    }
    std::fs::create_dir_all(beside(path, "families")).map_err(stage(Stage::FileIo))?;
    crate::actions::write_atomic(&file, &vibeconsole_core::exchange::export_profile(&family)?)
        .map_err(stage(Stage::FileIo))
}
/// v7.7 ticket 169: /configure's "Your families": one action of a family made with 0 AI,
/// copied onto the learned control like a favourite.
fn custom_family_files(path: &Path) -> Vec<PathBuf> {
    let dir = beside(path, "families");
    let mut files = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "family"))
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn custom_family_name(file: &Path) -> String {
    file.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn family_mapping(
    ui: &mut impl Ui,
    path: &Path,
    pad: Control,
    input: mappings::Input,
) -> Result<Option<Mapping>> {
    let files = custom_family_files(path);
    if files.is_empty() && JUMP.with(|jump| jump.borrow().is_none()) {
        return Err("validation: no families yet; ask for one in 0 AI".into());
    }
    let names = files
        .iter()
        .map(|f| custom_family_name(f))
        .collect::<Vec<_>>();
    let Some(index) = family_list(ui, Some(path), 14, "Your families", names.clone(), None)? else {
        return Ok(None);
    };
    let family = read_family(path, &files[index])
        .map_err(|e| format!("validation: {}: {e}", names[index]))?;
    let Some(entry) = choose(
        ui,
        &format!("Family {}", family.name),
        &family
            .mappings
            .iter()
            .map(|m| format!("{}: {}", m.label, m.action_label()))
            .collect::<Vec<_>>(),
    )?
    else {
        return Ok(None);
    };
    let chosen = &family.mappings[entry];
    if !families(input).contains(&action_family(chosen)) {
        return Err(format!(
            "validation: {} is a \"{}\" action, which this control can't take",
            chosen.label,
            FAMILIES[action_family(chosen)]
        )
        .into());
    }
    let mut copy = chosen.clone();
    copy.control = pad;
    copy.input = input;
    copy.label = pad.label();
    Ok(Some(copy))
}
/// v7.7 ticket 170: where VibeConsole's source is cloned from.
const SOURCE_URL: &str = "https://github.com/7kim/vibeconsole";
/// v7.7 ticket 170: Ask how to improve VibeConsole: the source is cloned (or updated) under
/// `~/.local/share/vibeconsole/source` and Claude Code opens on it in a visible terminal with
/// the wish as its first message. Every program gets its arguments one by one, never through
/// a shell. VibeConsole saves nothing.
/// `start`: the wish to open with (v9 ticket 97: what Create a skill couldn't do).
fn ask_improve(ui: &mut impl Ui, start: &str) -> Result<()> {
    let Some(wish) = text_entry(ui, "What should VibeConsole do better?", start)? else {
        return Ok(());
    };
    // A leading `-` would read as an option of `claude`.
    let wish = wish
        .trim()
        .trim_start_matches('-')
        .trim()
        .chars()
        .take(1000)
        .collect::<String>();
    if wish.is_empty() {
        return Ok(());
    }
    let (_, home, _) = ui.lookup_env();
    let source = home
        .ok_or("no home folder to keep the source in")?
        .join(".local/share/vibeconsole/source");
    let dir = source
        .to_str()
        .ok_or("the source folder isn't valid UTF-8")?
        .to_owned();
    ui.draw("Getting VibeConsole's source…")?;
    if source.join(".git").is_dir() {
        // Best effort: an offline or diverged clone still opens as it is.
        let _ = ui.run(&["git", "-C", &dir, "pull", "--ff-only"]);
    } else {
        std::fs::create_dir_all(source.parent().unwrap_or(Path::new("/")))
            .map_err(stage(Stage::FileIo))?;
        ui.run(&["git", "clone", "--depth", "1", SOURCE_URL, &dir])
            .map_err(|e| format!("process: git clone {SOURCE_URL}: {e}"))?;
    }
    let message = with_skill(AskKind::Improve, false, &wish);
    let shown = ui.show_in_terminal("improve", &dir, &["claude", &message])?;
    choose(
        ui,
        &format!(
            "{shown}.\nClaude Code is open on a clone of {SOURCE_URL} in {dir}, with your wish as its first message. {} VibeConsole saved nothing.",
            sent_skill(AskKind::Improve)
        ),
        &strings(&["Back"]),
    )?;
    Ok(())
}
/// The one review every AI profile goes through (v7.7 tickets 147, 148, 167): checked in full
/// like an import, against the devices' controls, never a command or a risky action, shown
/// by device and in plain words; saved only on Save.
fn review_profile(
    ui: &mut impl Ui,
    path: &Path,
    mut config: mappings::Config,
    text: &str,
    devices: &[mappings::ProfileDevice],
    kind: AskKind,
) -> Result<bool> {
    let mut profile = vibeconsole_core::exchange::import_profile(text, &config)
        .map_err(|e| format!("Claude's profile: {e}; nothing saved"))?;
    mappings::check_profile_controls(&mut profile, devices)
        .map_err(|e| format!("Claude's profile: {e}; nothing saved"))?;
    // v7.7 ticket 147: never a terminal command or a risky action from Claude.
    mappings::refuse_risky(&profile.mappings)
        .map_err(|e| format!("Claude's profile: {e}; nothing saved"))?;
    // By device, every control by its name, then the whole thing in plain words.
    let mut summary = String::new();
    for device in devices {
        let rows = profile
            .mappings
            .iter()
            .filter(|m| device.holds(m.context))
            .map(|m| format!("  {}: {}\n", m.label, m.action_label()))
            .collect::<String>();
        if !rows.is_empty() {
            summary += &format!("{}:\n{rows}", device.name);
        }
    }
    summary += &format!(
        "\nIn plain words:\n{}\n\n{}",
        mappings::profile_in_words(&profile),
        sent_skill(kind)
    );
    let text = format!(
        "Claude suggests profile {} for {}:\n{summary}",
        profile.name,
        profile.apps.join(", ")
    );
    config.profiles.push(profile);
    if !practice::review(ui, &text, "Save this profile", &config)? {
        return Ok(false);
    }
    mappings::save_config(path, &config)?;
    Ok(true)
}
fn new_profile(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let Some(name) = text_entry(ui, "Profile name (1–32 characters)", "")? else {
        return Ok(());
    };
    let Some(app) = pick_app(ui)? else {
        return Ok(());
    };
    let mut config = mappings::load_config(path)?;
    config.profiles.push(mappings::Profile {
        name: name.trim().to_owned(),
        apps: vec![app],
        mappings: Vec::new(),
    });
    mappings::save_config(path, &config)
}
fn profile_menu(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let items = strings(&[
        "Edit its pads and buttons",
        "Add an app",
        "Delete profile",
        "Export to a file",
        "Back",
    ]);
    match choose(ui, &format!("Profile {name}"), &items)? {
        Some(0) => {
            let config = mappings::load_config(path)?;
            let mut current = config
                .profile(name)
                .ok_or("validation: this profile no longer exists")?
                .mappings
                .clone();
            configure_for(ui, path, &mut current, Some(name))
        }
        Some(1) => {
            let Some(app) = pick_app(ui)? else {
                return Ok(());
            };
            let mut config = mappings::load_config(path)?;
            let profile = config
                .profiles
                .iter_mut()
                .find(|p| p.name == name)
                .ok_or("validation: this profile no longer exists")?;
            if !profile.apps.contains(&app) {
                profile.apps.push(app);
            }
            mappings::save_config(path, &config)
        }
        Some(2) => {
            if question(
                ui,
                &format!("Delete profile {name}? Its apps go back to Default."),
                &strings(&["Cancel", "Delete profile"]),
            )? != Some(1)
            {
                return Ok(());
            }
            let mut config = mappings::load_config(path)?;
            config.profiles.retain(|p| p.name != name);
            mappings::save_config(path, &config)
        }
        Some(3) => {
            let config = mappings::load_config(path)?;
            let text = vibeconsole_core::exchange::export_profile(
                config
                    .profile(name)
                    .ok_or("validation: this profile no longer exists")?,
            )?;
            let dir = beside(path, "profiles");
            std::fs::create_dir_all(&dir).map_err(stage(Stage::FileIo))?;
            let file = dir.join(mappings::profile_file_name(name));
            crate::actions::write_atomic(&file, &text).map_err(stage(Stage::FileIo))?;
            choose(
                ui,
                &format!("Exported to {}", file.display()),
                &strings(&["Back"]),
            )?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// v7.9 ticket 243: how long the driver page waits for the new driver to hold the controller.
/// Ticket 326: 30 s, was 10 s. On 16 Dec a wired controller came back on xone 22 s after its
/// port was switched on (8 s in the root side's wait, then 14 s here).
/// ponytail: one measured case; lengthen if a slower controller is seen. Escape stops it.
const SWITCH_WAIT: Duration = Duration::from_secs(30);
/// v7 ticket 129: switch the Xbox driver. Confirm first; the switch itself runs as root
/// through pkexec (`vibeconsole xbox-driver <xpad|xone>`), which asks for the password.
/// Afterwards it says which driver holds the controller now.
/// v7.9 ticket 16: by link. USB offers xpad and xone; Bluetooth shows the driver in use
/// (xpadneo) with nothing to switch; v7.9 ticket 70: so does the USB dongle (xone only).
/// The link and driver are read again just before the switch and after it, never assumed.
/// v7.9 ticket 243: after it, the page waits up to [`SWITCH_WAIT`], drawing and reading keys.
fn driver_menu(ui: &mut impl Ui) -> Result<()> {
    use crate::gamepad::Link;
    let driver = loop {
        let (link, now) = ui.xbox_link();
        // v7.9 tickets 70, 134: Bluetooth and the dongle (xone only) have nothing to switch.
        if let Some(fixed @ (Link::Bluetooth | Link::UsbDongle)) = link {
            let text = fixed_link_text(fixed, now.as_deref());
            choose(ui, &text, &strings(&["Back"]))?;
            return Ok(());
        }
        let Some(choice) = choose_at(
            ui,
            &format!(
                "Xbox driver on {} (now: {}). xpad: no headset, no button light. xone: headset and light.",
                link.unwrap_or(Link::Usb),
                now.as_deref().unwrap_or("no controller connected")
            ),
            &strings(&[
                "xpad",
                "xone",
                if !ui.driver_helper() {
                    "Switch without a password (set up once…)"
                } else {
                    match ui.driver_helper_stale() {
                        Ok(false) => "Password-free switching: on (Remove…)",
                        Ok(true) => "Password-free switching: out of date (Refresh…)",
                        Err(_) => "Password-free switching: not checked (Why…)",
                    }
                },
                "Back",
            ]),
            usize::from(now.as_deref() == Some("xone")),
        )?
        else {
            return Ok(());
        };
        let driver = match choice {
            0 => "xpad",
            1 => "xone",
            2 => {
                driver_helper_menu(ui)?;
                continue;
            }
            _ => return Ok(()),
        };
        if Some(driver) == now.as_deref() {
            choose(
                ui,
                &format!("{driver} already holds the controller."),
                &strings(&["Back"]),
            )?;
            continue;
        }
        if driver == "xone" && !crate::gamepad::xone_installed(&mut |args| ui.run(args)) {
            choose(
                ui,
                "xone: unavailable: it isn't installed. Install it yourself (github.com/dlundqvist/xone, its README), then come back.",
                &strings(&["Back"]),
            )?;
            continue;
        }
        let warning = if driver == "xone" {
            "The Xbox button light needs the light rule (ticket 130) to work on xone."
        } else {
            "The controller headset stops working, and this controller has no Xbox button light on xpad."
        };
        let skipped = helper_skipped(ui, "this page");
        let asks = if ui.driver_helper() && skipped.is_none() {
            "This confirm is the only check"
        } else {
            "You're asked for your password"
        };
        let why = skipped.map(|why| format!("\n{why}")).unwrap_or_default();
        let confirm = format!(
            "Switch the Xbox driver to {driver}? {warning} {asks}; the choice stays after a reboot.{why}"
        );
        let yes = format!("Yes, switch to {driver}");
        if question(
            ui,
            &confirm,
            &strings(&[&yes, "Back (discard: nothing changes)"]),
        )? != Some(0)
        {
            continue;
        }
        // Recheck right before the real switch: the controller may have moved or changed.
        let (link_now, held) = ui.xbox_link();
        if (link_now, held.as_deref()) != (link, now.as_deref()) {
            choose(
                ui,
                &format!(
                    "Not switched: the controller changed since this page opened (now: {} on {}). Nothing changed.",
                    held.as_deref().unwrap_or("no driver"),
                    link_now.map_or("no link", Link::text)
                ),
                &strings(&["Back"]),
            )?;
            continue;
        }
        break driver;
    };
    let message = switch_and_read_back(ui, driver)?;
    choose(ui, &message, &strings(&["Back"]))?;
    Ok(())
}
/// v7.9 ticket 291: why a set-up password-free helper isn't used for a switch: its copy isn't
/// this VibeConsole, or can't be compared (never guess). None when it runs or isn't set up.
/// Ticket 294: `page` is where to go: "this page" on the page itself.
fn helper_skipped(ui: &impl Ui, page: &str) -> Option<String> {
    if !ui.driver_helper() {
        return None;
    }
    match ui.driver_helper_stale() {
        Ok(false) => None,
        Ok(true) => Some(format!(
            "Password-free switching is out of date (it runs an older VibeConsole); asking for \
             your password instead. Refresh it on {page}."
        )),
        Err(e) => Some(format!(
            "Password-free switching couldn't be checked against this VibeConsole ({e}); asking \
             for your password instead. Why… on {page} says more."
        )),
    }
}
/// v7.9 tickets 16, 70, 134: what the driver page and `xbox-driver-switch` say on Bluetooth and
/// the dongle, where there is nothing to switch.
fn fixed_link_text(fixed: crate::gamepad::Link, driver: Option<&str>) -> String {
    use crate::gamepad::Link;
    let driver = driver.unwrap_or("an unknown driver");
    match fixed {
        Link::Bluetooth => {
            let only = if driver == "xpadneo" {
                ", the only Bluetooth driver installed"
            } else {
                ""
            };
            format!(
                "Xbox driver on Bluetooth: {driver} in use{only}. Nothing to switch on \
                 Bluetooth; plug in the USB cable to choose xpad or xone."
            )
        }
        _ => format!(
            "Xbox driver on the USB dongle: {driver} in use. The dongle works only with \
             xone, so there is nothing to switch; plug in the USB cable to choose xpad or \
             xone."
        ),
    }
}
/// v7 ticket 129, v7.9 tickets 243, 244: run the switch (the helper once set up, else
/// `pkexec <exe> xbox-driver <driver>`), then wait up to [`SWITCH_WAIT`] for the new driver,
/// drawing and reading keys, and say which driver holds the controller, read back.
/// v7.9 ticket 279: the outcome always reaches the journal, an error too.
fn switch_and_read_back(ui: &mut impl Ui, driver: &str) -> Result<String> {
    let result = run_and_read_back(ui, driver);
    let outcome = match &result {
        Ok(message) => message.clone(),
        Err(error) => format!("failed: {error}"),
    };
    ui.journal_line(&format!("Xbox driver switch to {driver}: {outcome}"));
    result
}
fn run_and_read_back(ui: &mut impl Ui, driver: &str) -> Result<String> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or("this program's path isn't text")?
        .to_owned();
    ui.draw(&format!(
        "Switching the Xbox driver to {driver}… The controller disconnects; held keys are released."
    ))?;
    // v7.9 ticket 291: the helper only while its copy is this VibeConsole.
    let helper = ui.driver_helper() && helper_skipped(ui, "").is_none();
    // v7.9 ticket 279: before pkexec, so a freeze during it still shows the switch started.
    let how = match (helper, ui.driver_helper()) {
        (true, _) => " (password-free helper)",
        (false, true) => " (password: the password-free helper is out of date or unchecked)",
        (false, false) => "",
    };
    ui.journal_line(&format!(
        "Xbox driver switch to {driver}: starting pkexec{how}"
    ));
    // v7.9 ticket 244: once set up, pkexec runs the root-owned helper with no password.
    let result = if helper {
        let helper = crate::gamepad::driver_helper_path();
        ui.run_driver_switch(&[AS_ADMIN, &helper.to_string_lossy(), driver])
    } else {
        ui.run_driver_switch(&[AS_ADMIN, &exe, "xbox-driver", driver])
    };
    let message = match result {
        Err(error) => format!(
            "Not switched: {}",
            if error.to_string().contains("126") || error.to_string().contains("dismissed") {
                "polkit: the password prompt was cancelled; nothing changed".to_owned()
            } else {
                error.to_string()
            }
        ),
        Ok(said) => {
            // v7.9 ticket 243: the controller leaves and may come back on the new driver; the
            // page keeps drawing and reading keys (the session's tick runs in `key`) meanwhile.
            let start = ui.clock();
            let (found, waited) = loop {
                let found = ui.xbox_link().1;
                let waited = ui.clock().saturating_sub(start);
                if found.as_deref() == Some(driver) || waited >= SWITCH_WAIT {
                    break (found, waited);
                }
                ui.draw(&format!(
                    "Switching to {driver}: waiting for {driver} to pick up the controller \
                     ({} s of {} s; now: {}).\nEscape stops waiting; the switch itself is done.",
                    waited.as_secs(),
                    SWITCH_WAIT.as_secs(),
                    found.as_deref().unwrap_or("no controller"),
                ))?;
                if ui.key()? == Some(Key::Escape) {
                    break (ui.xbox_link().1, ui.clock().saturating_sub(start));
                }
            };
            // v7.9 ticket 296: the driver is read from the controller's input device, so
            // none means no usable input yet, whatever the module switch itself reported.
            let holds = match found {
                Some(found) if found == driver => None,
                Some(found) => Some(format!("{found} still holds the controller")),
                None => Some("the controller has no input device".into()),
            };
            let said = said.trim().trim_end_matches('.');
            let said = match said.is_empty() {
                true => String::new(),
                false => format!(" The switch read back: {said}."),
            };
            match holds {
                None => {
                    format!("Switched: {driver} holds the controller (read back from the system).")
                }
                Some(holds) => format!(
                    "Asked for {driver}, but {holds} after {} s (read back from the \
                     system).{said} Unplug the controller's USB cable and plug it back in, so \
                     {driver} picks it up.",
                    waited.as_secs()
                ),
            }
        }
    };
    Ok(message)
}
/// v7.9 ticket 245: `vibeconsole xbox-driver-switch <xpad|xone>`, the driver page's switch from
/// the command line: the same checks, a `[y/N]` confirm in the terminal (`ask` gets the
/// question and returns the answer), the same switch and the same read-back. Anything but y or
/// yes changes nothing; so does stdin not being a terminal.
fn switch_command(
    ui: &mut impl Ui,
    driver: &str,
    terminal: bool,
    ask: &mut dyn FnMut(&str) -> Result<String>,
) -> Result<String> {
    use crate::gamepad::Link;
    if !matches!(driver, "xpad" | "xone") {
        return Err("xbox-driver-switch: choose xpad or xone; nothing changed".into());
    }
    if !terminal {
        return Err(
            "xbox-driver-switch: confirm: not a terminal, so it can't ask; nothing changed".into(),
        );
    }
    let (link, now) = ui.xbox_link();
    if let Some(fixed @ (Link::Bluetooth | Link::UsbDongle)) = link {
        return Ok(fixed_link_text(fixed, now.as_deref()));
    }
    if now.as_deref() == Some(driver) {
        return Ok(format!(
            "{driver} already holds the controller. Nothing to switch."
        ));
    }
    if driver == "xone" && !crate::gamepad::xone_installed(&mut |args| ui.run(args)) {
        return Err("xbox-driver-switch: unavailable: xone isn't installed (github.com/dlundqvist/xone, its README); nothing changed".into());
    }
    let skipped = helper_skipped(ui, "the Xbox driver page");
    let asks = if ui.driver_helper() && skipped.is_none() {
        "no password"
    } else {
        "you're asked for your password"
    };
    let why = skipped.map(|why| format!("{why} ")).unwrap_or_default();
    let question = format!(
        "Xbox driver on {} (now: {}). Switch the Xbox driver to {driver}? The controller \
         disconnects; {asks}; the choice stays after a reboot. {why}[y/N] ",
        link.unwrap_or(Link::Usb),
        now.as_deref().unwrap_or("no controller connected")
    );
    let answer = ask(&question)?;
    if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        return Ok("Not switched: nothing changed.".into());
    }
    // Recheck right before the real switch: the controller may have moved or changed.
    let (link_now, held) = ui.xbox_link();
    if (link_now, held.as_deref()) != (link, now.as_deref()) {
        return Err(format!(
            "xbox-driver-switch: link: the controller changed since the question (now: {} on {}); nothing changed",
            held.as_deref().unwrap_or("no driver"),
            link_now.map_or("no link", Link::text)
        )
        .into());
    }
    switch_and_read_back(ui, driver)
}
/// The command line as a [`Ui`] for [`switch_command`]: lines on stderr, no keys (Ctrl+C stops).
struct Cli(String);
impl Screen for Cli {
    fn draw(&mut self, text: &str) -> Result<()> {
        let line = text.lines().next().unwrap_or_default();
        if line != self.0 {
            eprintln!("{line}");
            self.0 = line.to_owned();
        }
        Ok(())
    }
    fn key(&mut self) -> Result<Option<Key>> {
        std::thread::sleep(Duration::from_millis(250));
        Ok(None)
    }
}
impl Devices for Cli {
    fn learn(&mut self) -> Result<Option<Control>> {
        Err("unavailable here".into())
    }
    fn xbox_link(&self) -> (Option<crate::gamepad::Link>, Option<String>) {
        crate::gamepad::xbox_link(Path::new(vibeconsole_core::system::SYS))
    }
}
impl Host for Cli {
    fn run(&mut self, args: &[&str]) -> Result<String> {
        crate::gamepad::run_program()(args)
    }
    fn driver_helper(&self) -> bool {
        crate::gamepad::driver_helper_installed()
    }
    // Review of ticket 291: the command checks the copy too, never the trait's Ok(false).
    fn driver_helper_stale(&self) -> std::io::Result<bool> {
        installed_helper_stale()
    }
    fn journal_line(&mut self, line: &str) {
        crate::runtime::journal(line);
    }
}
/// v7.9 ticket 278: whether the helper's copy differs from the installed VibeConsole.
fn installed_helper_stale() -> std::io::Result<bool> {
    crate::gamepad::driver_helper_stale(
        &crate::runtime::binary().map_err(|e| std::io::Error::other(e.to_string()))?,
        Path::new(crate::gamepad::HELPER_DIR),
    )
}
/// v7.9 ticket 245: `vibeconsole xbox-driver-switch <xpad|xone>`; refused unless stdin is a
/// terminal.
pub fn driver_switch_command(driver: &str) -> Result<String> {
    use std::io::{BufRead, IsTerminal, Write};
    let mut ask = |question: &str| -> Result<String> {
        print!("{question}");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        Ok(answer)
    };
    let terminal = std::io::stdin().is_terminal();
    switch_command(&mut Cli(String::new()), driver, terminal, &mut ask)
}
/// v7 ticket 130: install or remove the udev rule that lets the user write xone's Xbox
/// button light, after a confirm, as root through pkexec (`vibeconsole xbox-light-rule`).
fn light_rule_menu(ui: &mut impl Ui) -> Result<()> {
    let (action, what) = if ui.light_rule() {
        (
            "remove",
            "Remove the Xbox button light rule? The light goes back to root-only, so VibeConsole can't change it.",
        )
    } else {
        (
            "install",
            "Install the Xbox button light rule? It writes /etc/udev/rules.d/70-vibeconsole-xbox-light.rules, \
          which lets the input group (you) set xone's controller light. You're asked for your password.",
        )
    };
    let note = if ui.xbox_audio().0 == Some("xpad") {
        "\nOn xpad this controller has no light; the rule takes effect once you switch to xone."
    } else {
        ""
    };
    let verb = if action == "install" {
        "Install"
    } else {
        "Remove"
    };
    let yes = format!("Yes, {}", verb.to_lowercase());
    if question(
        ui,
        &format!("{what}{note}"),
        &strings(&[&yes, "Back (discard: nothing changes)"]),
    )? != Some(0)
    {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or("this program's path isn't text")?
        .to_owned();
    let message = match ui.run(&[AS_ADMIN, &exe, "xbox-light-rule", action]) {
        Ok(_) if action == "install" => {
            format!(
                "Light rule installed.\n{}",
                crate::gamepad::ButtonLight::status()
            )
        }
        Ok(_) => "Light rule removed.".to_owned(),
        Err(error) if error.to_string().contains("dismissed") => {
            "Not changed: polkit: the password prompt was cancelled; nothing changed".to_owned()
        }
        Err(error) => format!("Not changed: {error}"),
    };
    choose(ui, &message, &strings(&["Back"]))?;
    Ok(())
}
/// v7.9 ticket 244: set up (or remove) the password-free driver switch, after a question
/// naming what it installs, as root through pkexec (`vibeconsole xbox-driver-helper`), which
/// asks for the password this once. Ticket 278: when its copy of VibeConsole differs from this
/// one (or can't be compared), the question offers to refresh it first.
fn driver_helper_menu(ui: &mut impl Ui) -> Result<()> {
    use crate::gamepad::{HELPER_DIR, HELPER_POLICY};
    const BACK: (&str, &str) = ("Back (discard: nothing changes)", "");
    // v7.9 ticket 290: each action copies or names this program, so only the installed one.
    if let Err(e) = ui.installed_program() {
        let why = format!("Password-free switch: unavailable: {e}. Nothing was changed.");
        choose(ui, &why, &strings(&["Back"]))?;
        return Ok(());
    }
    let stale = ui.driver_helper().then(|| ui.driver_helper_stale());
    // Review of ticket 278: unread, neither a refresh nor a remove of this program could run.
    if let Some(Err(e)) = &stale {
        let why = format!(
            "Password-free switch: file I/O: its copy couldn't be compared with this VibeConsole: \
             {e}. Nothing was changed."
        );
        choose(ui, &why, &strings(&["Back"]))?;
        return Ok(());
    }
    let (what, options) = match &stale {
        None => (
            format!(
                "Switch the Xbox driver without a password from now on? It installs, as root: a \
                 copy of this VibeConsole and a helper that runs only its driver switch (xpad or \
                 xone) in {HELPER_DIR}, and {HELPER_POLICY}, which lets your active session run \
                 that helper without a password. You're asked for your password once. After an \
                 update, this page offers to refresh the copy."
            ),
            vec![("Yes, set up", "install"), BACK],
        ),
        Some(Ok(false)) => (
            format!(
                "Ask for your password on every Xbox driver switch again? It removes {HELPER_DIR} \
                 and {HELPER_POLICY}. You're asked for your password."
            ),
            vec![("Yes, remove", "remove"), BACK],
        ),
        Some(_) => (
            format!(
                "Refresh the password-free switch? Its copy of VibeConsole in {HELPER_DIR} \
                 differs from this one, so a switch runs that older build. Refreshing copies \
                 this VibeConsole there again, as root; if that fails, the switch set up before \
                 still works. You're asked for your password once."
            ),
            vec![
                ("Yes, refresh", "install"),
                ("Remove it (switches ask for your password again)", "remove"),
                BACK,
            ],
        ),
    };
    let labels = options.iter().map(|(label, _)| *label).collect::<Vec<_>>();
    let Some(action) = question(ui, &what, &strings(&labels))?
        .map(|row| options[row].1)
        .filter(|action| !action.is_empty())
    else {
        return Ok(());
    };
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or("this program's path isn't text")?
        .to_owned();
    let message = match ui.run(&[AS_ADMIN, &exe, "xbox-driver-helper", action]) {
        Ok(_) if action == "install" && stale.is_some() => {
            "Refreshed: password-free Xbox driver switches now run this VibeConsole.".to_owned()
        }
        Ok(_) if action == "install" => {
            "Set up: Xbox driver switches now ask only here, with no password.".to_owned()
        }
        Ok(_) => "Removed: Xbox driver switches ask for your password again.".to_owned(),
        Err(error) if error.to_string().contains("dismissed") => {
            "Not changed: polkit: the password prompt was cancelled; nothing changed".to_owned()
        }
        Err(error) => format!("Not changed: {error}"),
    };
    choose(ui, &message, &strings(&["Back"]))?;
    Ok(())
}
/// v7 ticket 129: Test speaker / Test mic on the controller headset, xone only. The card id
/// comes from ALSA's card list; the recording lives in VibeConsole's runtime folder and is
/// deleted after it plays.
fn audio_test(ui: &mut impl Ui, mic: bool) -> Result<()> {
    let (driver, cards) = ui.xbox_audio();
    let card = crate::gamepad::headset_card_id(&cards);
    let message = match (driver, card) {
        (Some("xone"), Some(card)) => {
            let device = format!("plughw:{card}");
            let result = if mic {
                let dir = (ui.runtime_dir())
                    .ok_or("XDG_RUNTIME_DIR is not set")?
                    .join("vibeconsole");
                std::fs::create_dir_all(&dir).map_err(stage(Stage::FileIo))?;
                let file = dir.join("mic-test.wav");
                let file = file.to_str().ok_or("runtime folder isn't text")?.to_owned();
                ui.draw("Test mic: recording 5 seconds, speak now…")?;
                let result = ui
                    .run(&vibeconsole_core::system::desktop::record_mic(
                        &device, &file,
                    ))
                    .and_then(|_| {
                        ui.draw("Test mic: playing it back…")?;
                        ui.run(&vibeconsole_core::system::desktop::play_file(&file))
                    });
                let _ = std::fs::remove_file(&file);
                result
            } else {
                ui.draw("Test speaker: playing a test sound in the headset…")?;
                ui.run(&vibeconsole_core::system::desktop::test_speaker(&device))
            };
            match result {
                Ok(_) if mic => "Test mic: done. Did you hear your voice?".to_owned(),
                Ok(_) => "Test speaker: done. Did you hear it in the headset?".to_owned(),
                Err(error) if error.to_string().contains("No such file") => format!(
                    "Test {}: unavailable: alsa-utils isn't installed (speaker-test, arecord, aplay)",
                    if mic { "mic" } else { "speaker" }
                ),
                Err(error) => format!(
                    "Test {}: failed: {error}",
                    if mic { "mic" } else { "speaker" }
                ),
            }
        }
        (Some("xone"), None) => {
            "unavailable: no headset in the controller (no controller audio card)".into()
        }
        _ => "unavailable: needs xone and a headset in the controller".into(),
    };
    choose(ui, &message, &strings(&["Back"]))?;
    Ok(())
}

/// The keyboard lights chosen for agent status (v7 ticket 128), for a menu row.
fn keyboard_leds_text(chosen: [bool; 4]) -> String {
    const NAMES: [&str; 4] = ["Scroll Lock", "Caps Lock", "Num Lock", "M light"];
    let names = NAMES
        .iter()
        .zip(chosen)
        .filter(|(_, on)| *on)
        .map(|(n, _)| *n)
        .collect::<Vec<_>>();
    if names.is_empty() {
        "Scroll Lock (Caps Lock if there's none)".into()
    } else {
        names.join(", ")
    }
}
/// v7 ticket 128: turn each keyboard light on or off for agent status. The G light and RGB
/// are listed as unavailable with the reason, never offered.
fn keyboard_leds_menu(ui: &mut impl Ui, chosen: &mut [bool; 4]) -> Result<()> {
    const NAMES: [&str; 4] = [
        "Scroll Lock LED",
        "Caps Lock LED (the LED only; Caps Lock keeps typing as before)",
        "Num Lock LED",
        "M light (Razer, Fn+F9; needs OpenRazer's driver)",
    ];
    let mut at = 0;
    loop {
        let on = |b: bool| if b { "On" } else { "Off" };
        let mut rows = NAMES
            .iter()
            .zip(*chosen)
            .map(|(n, c)| format!("{n}: {}", on(c)))
            .collect::<Vec<_>>();
        rows.push("Back".into());
        let title = "Keyboard lights that show agent status (none on: Scroll Lock, else Caps Lock)\n\
                     G light (Fn+F10): unavailable: lighting it turns on Razer game mode, which turns off the Super key\n\
                     RGB: its own rows below (Keyboard RGB), with a resting effect you pick";
        match choose_at(ui, title, &rows, at)? {
            Some(i) if i < 4 => {
                chosen[i] = !chosen[i];
                at = i;
            }
            _ => return Ok(()),
        }
    }
}

/// Settings -> Xbox tuning (v7 ticket 08): the stick dead zone (drift inside it never
/// fires) and how far a trigger is pulled before it fires.
fn tuning_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let config = mappings::load_config(path)?;
    let mut items = tuning_items(ui, &config);
    items.push("Back".to_string());
    let title = format!(
        "Xbox tuning\n{}\n{}",
        crate::gamepad::headset(),
        crate::gamepad::ButtonLight::status()
    );
    match choose(ui, &title, &items)? {
        Some(choice) => tuning_choice(ui, path, choice),
        None => Ok(()),
    }
}
/// What Test rumble did: whether a controller's main motors and (v9 ticket 68) the trigger
/// motors took it. The triggers are named only when Xbox tuning has them on.
fn rumble_said(tuning: &mappings::Tuning, motors: bool, triggers: bool) -> String {
    let (word, ms) = (tuning.rumble_strength.word(), tuning.rumble_ms);
    let not_triggers = if tuning.rumble_triggers {
        "; not the triggers: VibeConsole's own Xbox driver isn't running"
    } else {
        ""
    };
    match (motors, triggers) {
        (true, true) => format!("Rumble sent, triggers too: {word}, {ms} ms"),
        (false, true) => format!("Rumble sent to the triggers only: {word}, {ms} ms"),
        (true, false) => format!("Rumble sent: {word}, {ms} ms{not_triggers}"),
        (false, false) => format!(
            "Nothing played: no connected controller takes rumble; vibeconsole doctor says why{not_triggers}"
        ),
    }
}
/// [`tuning_rows`] with the driver and the light rule read from the system now.
fn tuning_items(ui: &impl Ui, config: &mappings::Config) -> Vec<String> {
    tuning_rows(config, ui.xbox_link(), ui.light_rule())
}

/// v7.9 ticket 19: an assignment of the Xbox button (any program, layer or app profile).
/// v7.9 ticket 19: what the Xbox button does with no assignment.
const GUIDE_BUILTIN: &str =
    "the D-pad cycles profiles while it's held, and held alone for 1 s it toggles the lock";
/// v7.9 ticket 61: the Edit and Remove row that clears one Xbox-button assignment.
const GUIDE_RESTORE: &str = "Restore Xbox button default (D-pad cycles profiles, hold locks)";
/// v7.9 ticket 61: the row for clearing the Xbox button's assignment at `context`: its
/// built-in behaviour comes back ([`GUIDE_RESTORE`]), outside a profile and in a profile
/// where the Default mappings have no Xbox-button assignment there. v7.9 ticket 115: where
/// they have one, it shows through instead and the row names it, as saved. `None`: not the
/// Xbox button (or the Default mappings can't be read).
fn guide_restore(
    path: &Path,
    profile: Option<&str>,
    context: mappings::Context,
    control: Control,
) -> Option<String> {
    if !(context.xbox_program().is_some() && crate::gamepad::is_guide_press(control)) {
        return None;
    }
    if profile.is_none() {
        return Some(GUIDE_RESTORE.into());
    }
    let config = mappings::load_config(path).ok()?;
    Some(
        match (config.mappings.iter()).find(|m| m.context == context && m.control == control) {
            // v7.9 ticket 189: with the saved list's marks, ahead of the action so a
            // narrow pane cuts the action, never the mark.
            Some(m) => format!(
                "Use the Default's Xbox button{} ({})",
                action_marks(m, Some(&config.agents)),
                m.action_label()
            ),
            None => GUIDE_RESTORE.into(),
        },
    )
}

/// v7.9 ticket 59: Layer buttons › Remove a layer: which layer (2–8) and where its
/// assignments go (`Some` layer, numbered as now, or `None` to clear them). A control already
/// assigned on that layer is named, and moved onto only if the user picks to replace it.
/// `None` when cancelled: nothing changes.
fn remove_layer_target(
    ui: &mut impl Ui,
    config: &mappings::Config,
) -> Result<Option<(u8, Option<u8>)>> {
    let layers = &config.tuning.layers;
    let names = (2..)
        .zip(layers)
        .map(|(n, b)| format!("Layer {n} ({})", layer_label(*b)))
        .collect::<Vec<_>>();
    let Some(at) = choose(
        ui,
        "Remove which layer? The layers above it move down one, keeping their buttons and assignments.",
        &names,
    )?
    else {
        return Ok(None);
    };
    let gone = u8::try_from(at + 2)?;
    let uses = mappings::layer_uses(config, gone, None);
    if uses.is_empty() {
        return Ok(Some((gone, None)));
    }
    let targets = (1..=u8::try_from(layers.len() + 1)?)
        .filter(|l| *l != gone)
        .collect::<Vec<_>>();
    let mut options = (targets.iter())
        .map(|&l| match l {
            1 => "Move them to layer 1 (no layer button held)".to_string(),
            l => {
                let button = layer_label(layers[usize::from(l) - 2]);
                match l > gone {
                    true => format!("Move them to layer {l} ({button}; layer {} after)", l - 1),
                    false => format!("Move them to layer {l} ({button})"),
                }
            }
        })
        .collect::<Vec<_>>();
    options.extend(strings(&["Clear them", "Cancel"]));
    let Some(pick) = question_listing(
        ui,
        &format!(
            "Layer {gone} has {} assignment(s): {}. Move them to which layer, or clear them?",
            uses.len(),
            uses.join(", ")
        ),
        "See every assignment",
        &uses,
        uses.len(),
        &options,
    )?
    else {
        return Ok(None);
    };
    let Some(&to) = targets.get(pick) else {
        return Ok((pick == targets.len()).then_some((gone, None))); // Clear them, or Cancel
    };
    let clashes = mappings::layer_uses(config, to, Some(gone));
    if !clashes.is_empty()
        && question_listing(
            ui,
            &format!(
                "Not moved: layer {to} already has {}. Replace them with layer {gone}'s?",
                clashes.join(", ")
            ),
            "See every clash",
            &clashes,
            clashes.len(),
            &strings(&["Cancel", "Replace them"]),
        )? != Some(1)
    {
        return Ok(None);
    }
    Ok(Some((gone, Some(to))))
}
/// Xbox tuning row `choice` ([`tuning_items`] order); a change is saved atomically.
fn tuning_choice(ui: &mut impl Ui, path: &Path, choice: usize) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let tuning = config.tuning.clone();
    match Some(choice) {
        Some(0) => {
            let Some(value) = number(
                ui,
                "Stick dead zone in percent (0–90): drift inside it never fires",
                i32::from(tuning.dead_zone),
                0,
                90,
            )?
            else {
                return Ok(());
            };
            config.tuning.dead_zone = u8::try_from(value)?;
        }
        Some(1) => {
            let Some(value) = number(
                ui,
                "Trigger fire point in percent of travel (1–100)",
                i32::from(tuning.trigger),
                1,
                100,
            )?
            else {
                return Ok(());
            };
            config.tuning.trigger = u8::try_from(value)?;
            if tuning.hard_point.is_none() {
                config.tuning.hard_point =
                    mappings::Tuning::default_hard_point(config.tuning.trigger);
            }
        }
        Some(2) => config.tuning.rumble = !tuning.rumble,
        // v7 ticket 108: applied by the running session within a status refresh.
        Some(7) => config.tuning.headset = !tuning.headset,
        Some(8) => return driver_menu(ui),
        Some(choice @ (9 | 10)) => return audio_test(ui, choice == 10),
        Some(11) => return light_rule_menu(ui),
        // Change, add or remove a layer button. A button can keep a normal-layer tap.
        // The save names any conflicting assignments or duplicate layer buttons.
        Some(12) => {
            let layers = &tuning.layers;
            let mut rows = (2..)
                .zip(layers)
                .map(|(n, b)| format!("Layer {n}: {} (change)", layer_label(*b)))
                .collect::<Vec<_>>();
            let next = layers.len() + 2;
            let add = (layers.len() < usize::from(mappings::XBOX_LAYERS) - 1).then(|| {
                rows.push(format!("Add a button for layer {next}"));
                rows.len() - 1
            });
            // v7.9 ticket 59: any layer, its assignments moved or cleared.
            // v7.9 ticket 112: layer 2 too, when it's the only one.
            let remove = (!layers.is_empty()).then(|| {
                rows.push("Remove a layer…".into());
                rows.len() - 1
            });
            let Some(row) = choose(
                ui,
                "Layer buttons: held, the other buttons do that layer's assignments; one layer at a time (the first held wins).",
                &rows,
            )?
            else {
                return Ok(());
            };
            if Some(row) == remove {
                let Some(to) = remove_layer_target(ui, &config)? else {
                    return Ok(());
                };
                mappings::remove_layer(&mut config, to.0, to.1)
                    .map_err(stage(Stage::Validation))?;
            } else {
                let layer = if Some(row) == add { next } else { row + 2 };
                // The Xbox button, View and Menu have their own jobs: never offered.
                let offered = (0..crate::gamepad::BUTTONS.len() as u8)
                    .filter(|b| !matches!(layer_label(*b), "Xbox" | "View" | "Menu"))
                    .collect::<Vec<_>>();
                let names = offered.iter().map(|b| layer_label(*b).to_owned()).collect();
                let saved = layers
                    .get(layer - 2)
                    .and_then(|b| offered.iter().position(|o| o == b));
                let Some(i) = choose_saved(
                    ui,
                    &format!(
                        "Layer {layer} button: held, the other buttons do their layer {layer} assignments. (The Xbox button, View and Menu have their own jobs.)"
                    ),
                    names,
                    saved,
                )?
                else {
                    return Ok(());
                };
                let button = offered[i];
                match config.tuning.layers.get_mut(layer - 2) {
                    Some(slot) => *slot = button,
                    None => config.tuning.layers.push(button),
                }
            }
        }
        // v7.8 ticket 24: strength, length (refused outside 100–2000 ms), and a test.
        Some(13) => {
            let Some(i) = choose_saved(
                ui,
                "Rumble strength (for agents and the Test)",
                mappings::RUMBLE_STRENGTHS
                    .iter()
                    .map(|(w, _)| w.to_string())
                    .collect(),
                mappings::RUMBLE_STRENGTHS
                    .iter()
                    .position(|(_, s)| *s == tuning.rumble_strength),
            )?
            else {
                return Ok(());
            };
            config.tuning.rumble_strength = mappings::RUMBLE_STRENGTHS[i].1;
        }
        Some(14) => {
            let Some(value) = number(
                ui,
                "Rumble length in milliseconds (100–2000); a long pattern is three times it",
                i32::from(tuning.rumble_ms),
                i32::from(*mappings::RUMBLE_MS.start()),
                i32::from(*mappings::RUMBLE_MS.end()),
            )?
            else {
                return Ok(());
            };
            config.tuning.rumble_ms = u16::try_from(value)?;
        }
        Some(15) => {
            let said = ui
                .test_rumble(&tuning)
                .map_err(stage(Stage::ControllerIo))?;
            choose(ui, &said, &strings(&["Back"]))?;
            return Ok(());
        }
        Some(16) => {
            let Some(value) = number(
                ui,
                "Hard point in percent of travel (50–100, above the trigger fire point)",
                i32::from(tuning.hard_point.unwrap_or(100)),
                50,
                100,
            )?
            else {
                return Ok(());
            };
            config.tuning.hard_point = Some(u8::try_from(value)?);
        }
        // v7.9 ticket 27: the hold and double-tap times, refused outside their ranges.
        Some(choice @ (18 | 19)) => {
            let (title, now, range) = if choice == 18 {
                (
                    "Hold time in milliseconds (200–900): a button or pad with a hold, held this long, does its hold",
                    tuning.hold_ms,
                    mappings::HOLD_MS,
                )
            } else {
                (
                    "Double-tap time in milliseconds (150–500): a second press within it is the double-tap; a single press waits this long",
                    tuning.double_ms,
                    mappings::DOUBLE_MS,
                )
            };
            let Some(value) = number(
                ui,
                title,
                i32::from(now),
                i32::from(*range.start()),
                i32::from(*range.end()),
            )?
            else {
                return Ok(());
            };
            let value = u16::try_from(value)?;
            if choice == 18 {
                config.tuning.hold_ms = value;
            } else {
                config.tuning.double_ms = value;
            }
        }
        Some(20) => {
            let Some(value) = number(
                ui,
                "Combo time in milliseconds (20–100)",
                i32::from(tuning.combo_ms),
                i32::from(*mappings::COMBO_MS.start()),
                i32::from(*mappings::COMBO_MS.end()),
            )?
            else {
                return Ok(());
            };
            config.tuning.combo_ms = u16::try_from(value)?;
        }
        Some(21) => config.tuning.rumble_triggers = !tuning.rumble_triggers,
        // v7.9 ticket 19: clear every Xbox-button assignment, after a confirm, in one save.
        Some(17) => {
            let n = xbox_button_assignments(&config);
            let builtin = GUIDE_BUILTIN;
            if n == 0 {
                choose(
                    ui,
                    &format!("The Xbox button has no assignment: {builtin}."),
                    &strings(&["Back"]),
                )?;
                return Ok(());
            }
            let asked = question(
                ui,
                &format!(
                    "Restore Xbox button defaults? Its {n} assignment(s) in every program, layer and profile are cleared; then {builtin}."
                ),
                &strings(&["Yes, restore", "Cancel"]),
            )?;
            if asked != Some(0) {
                return Ok(());
            }
            config.mappings.retain(|m| !is_xbox_button(m));
            for profile in &mut config.profiles {
                profile.mappings.retain(|m| !is_xbox_button(m));
            }
        }
        Some(3) => {
            // v7.9 ticket 10: each Xbox program has its own mouse stick.
            let programs = (1..=mappings::XBOX_PROGRAMS)
                .zip(config.xbox_mouse)
                .map(|(p, m)| {
                    format!(
                        "{}: {}",
                        mappings::xbox_program_name(&config, p),
                        mouse_text(m)
                    )
                })
                .collect::<Vec<_>>();
            let Some(at) = choose(ui, "Mouse: which Xbox program?", &programs)? else {
                return Ok(());
            };
            let name = mappings::xbox_program_name(&config, u8::try_from(at + 1)?);
            let Some(stick) = choose(
                ui,
                &format!(
                    "Which stick moves the pointer in {name}? Its directions stop firing while it does."
                ),
                &strings(&["Off", "Left stick", "Right stick"]),
            )?
            else {
                return Ok(());
            };
            let stick = [
                mappings::MouseStick::Off,
                mappings::MouseStick::Left,
                mappings::MouseStick::Right,
            ][stick];
            // v7.9 ticket 58: or every program, in the one save below (each still validated).
            // v7.9 ticket 110: the row names the programs it would change.
            let changes = (1..=mappings::XBOX_PROGRAMS)
                .zip(config.xbox_mouse)
                .filter(|&(_, m)| m != stick)
                .map(|(p, m)| {
                    format!(
                        "{} (now {})",
                        mappings::xbox_program_name(&config, p),
                        m.text()
                    )
                })
                .collect::<Vec<_>>();
            let every = if changes.is_empty() {
                format!(
                    "Every Xbox program (all already {}: nothing changes)",
                    stick.text()
                )
            } else {
                format!("Every Xbox program: changes {}", changes.join(", "))
            };
            // v7.9 ticket 187: a row cut at the pane's edge; the title wraps, so it names them.
            let mut title = format!("Mouse {}: for which programs?", stick.text());
            let width = ui.width().saturating_sub(7);
            if crate::screen::fit(&every, width).trim_end() != every {
                title.push_str(&format!(
                    " Every Xbox program changes {}.",
                    changes.join(", ")
                ));
            }
            let Some(scope) = choose(ui, &title, &[format!("This program ({name})"), every])?
            else {
                return Ok(());
            };
            match scope {
                0 => config.xbox_mouse[at] = stick,
                _ => config.xbox_mouse = [stick; mappings::XBOX_PROGRAMS as usize],
            }
        }
        Some(4) => {
            let Some(value) = number(
                ui,
                "Mouse speed (1–50): at full push, speed × 40 pixels a second",
                i32::from(tuning.mouse_speed),
                1,
                50,
            )?
            else {
                return Ok(());
            };
            config.tuning.mouse_speed = u8::try_from(value)?;
        }
        Some(side @ (5 | 6)) => {
            let side = side - 5;
            let Some(mode) = choose(
                ui,
                "Stick mode: Linear fires up, down, left and right; Angle fires the range the stick points into (0° = up, clockwise)",
                &strings(&["Linear", "Angle: 8 sectors of 45°", "Angle: my own ranges"]),
            )?
            else {
                return Ok(());
            };
            config.tuning.sticks[side] = match mode {
                0 => mappings::StickMode::Linear,
                1 => mappings::StickMode::sectors(),
                _ => {
                    let now = match &tuning.sticks[side] {
                        mode @ mappings::StickMode::Angle(_) => {
                            mode.text()["angle:".len()..].to_owned()
                        }
                        mappings::StickMode::Linear => String::new(),
                    };
                    let Some(text) = text_entry(
                        ui,
                        "Ranges in degrees, start-end, comma separated (e.g. 50-80,280-310); 0° = up, clockwise",
                        &now,
                    )?
                    else {
                        return Ok(());
                    };
                    mappings::StickMode::parse(&format!("angle:{}", text.replace(' ', "")))?
                }
            };
        }
        _ => return Ok(()),
    }
    mappings::save_config(path, &config)
}

/// Settings -> MIDI device (v7 ticket 06): the Akai, or another MIDI device, connected now
/// or used before. A new device is added to the list and gets its own mappings.
fn midi_device_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let connected = ui.midi_devices()?;
    let mut names = config.midi_devices.clone();
    for name in &connected {
        if !names.contains(name) && mappings::valid_device_name(name) {
            names.push(name.clone());
        }
    }
    let mark = |active: bool| if active { "  (in use)" } else { "" };
    let mut items = vec![format!(
        "Akai MPK mini 3 (lights, octave, programs){}",
        mark(config.midi_active.is_none())
    )];
    items.extend(names.iter().map(|name| {
        format!(
            "{name}{}{}",
            if connected.contains(name) {
                ""
            } else {
                "  (not connected)"
            },
            mark(config.midi_active.as_ref() == Some(name))
        )
    }));
    let Some(choice) = choose(ui, "MIDI device", &items)? else {
        return Ok(());
    };
    config.midi_active = match choice {
        0 => None,
        n => {
            let name = names[n - 1].clone();
            if !config.midi_devices.contains(&name) {
                config.midi_devices.push(name.clone());
            }
            Some(name)
        }
    };
    mappings::save_config(path, &config)
}

fn on_off(state: Result<bool>) -> &'static str {
    match state {
        Ok(true) => "On",
        Ok(false) => "Off",
        Err(_) => "unknown",
    }
}
/// The real state, read from systemctl each time, never a saved copy (ticket 21).
#[cfg(test)]
fn login_row(ui: &mut impl Ui) -> String {
    use crate::runtime::Login;
    format!(
        "Login service: start at login {} (also back after you quit)",
        on_off(ui.login(Login::Enabled))
    )
}
/// Settings -> Login service: start at login (startup-enable/disable), and start the service
/// when this session closes (the session holds the controller until then).
/// v7.7 ticket 153: one switch. Start at login On also brings VibeConsole back after Quit
/// (see [`quit_login`]); the old "start when this session closes" switch is gone.
fn login_menu(ui: &mut impl Ui) -> Result<()> {
    use crate::runtime::Login;
    let enabled = ui.login(Login::Enabled)?;
    let items = vec![
        format!(
            "Start at login: {} ({}) · also back after you quit; Quit until next login skips that",
            on_off(Ok(enabled)),
            if enabled { "Turn Off" } else { "Turn On" }
        ),
        "Back".to_string(),
    ];
    match choose(ui, "Login service", &items)? {
        Some(0) => ui
            .login(if enabled {
                Login::Disable
            } else {
                Login::Enable
            })
            .map(drop),
        _ => Ok(()),
    }
}
/// v7.7 ticket 153: what the login service does once this session has quit (held keys are
/// already released and owned feedback restored by then). Quit starts it again when Start
/// at login is On, or when this session paused it on opening (ticket 20); Quit until next
/// login never does. A login service that can't be asked counts as Off: nothing is started
/// on a guess.
/// v7.7 ticket 256: Live's Quit, or Quit until next login once confirmed (the question opens
/// on Cancel; Esc is Cancel). True when the session should end.
fn quit_command(ui: &mut impl Ui, until_next_login: bool) -> Result<bool> {
    if until_next_login {
        let sure = question(
            ui,
            "Quit and leave the login service stopped until you log in again?",
            &["Cancel".into(), "Quit until next login".into()],
        )?;
        if sure != Some(1) {
            return Ok(false);
        }
    }
    quit_login(ui, until_next_login).map(|()| true)
}
/// v7.7 ticket 255: the decision is also written down with its reason (`quit_note`); the
/// start itself is reported by `runtime::Session` when it runs systemctl.
fn quit_login(ui: &mut impl Ui, until_next_login: bool) -> Result<()> {
    use crate::runtime::Login;
    let enabled = ui.login(Login::Enabled);
    let handed_over = ui.login(Login::RunOnQuit).unwrap_or(false);
    let (start, why) = match (&enabled, handed_over) {
        _ if until_next_login => (false, "left stopped: Quit until next login".to_owned()),
        (Ok(true), _) => (true, "starting it again (Start at login is On)".into()),
        (_, true) => (true, "starting it again (this run paused it)".into()),
        (Ok(false), _) => (false, "left stopped: Start at login is Off".into()),
        (Err(error), _) => (
            false,
            format!("left stopped: Start at login can't be read ({error})"),
        ),
    };
    let set = ui.login(Login::SetRunOnQuit(start));
    let why = match &set {
        Err(error) if start => format!("not started: {error}"),
        _ => why,
    };
    ui.quit_note(&format!("Login service: {why}"));
    set.map(drop).map_err(stage(Stage::FileIo))
}

/// v7.7 ticket 224: the run state, saved atomically (a reader never sees half a line).
/// v9 ticket 93: the file's age is how long the state has lasted (`run_state_line`), so it is
/// set before the file is in place. Counted back from now: a clock set meanwhile doesn't count.
fn write_run_state(file: &Path, state: &str, lasted: Duration) -> Result<()> {
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    let staged = file.with_extension("new");
    let write = || {
        std::fs::write(&staged, format!("{state}\n"))?;
        let since = std::time::SystemTime::now() - lasted;
        (std::fs::File::options().write(true).open(&staged)?).set_modified(since)?;
        std::fs::rename(&staged, file)
    };
    write().map_err(|e: io::Error| {
        let _ = std::fs::remove_file(&staged);
        e.into()
    })
}
/// v7.7 ticket 224: the service's run state, in `status::state_dir()`, for `startup-status`.
pub const RUN_STATE: &str = "run-state";
/// v7.7 ticket 214: the note `doctor` reads from the service, in `status::state_dir()`.
pub const FLOW_MARKER: &str = "flow-deaf";
const FLOW_DEAF: &str = "Flow can't hear VibeConsole's keyboard";
/// Ticket 16/17: a source's octave light, which says which agent or folder it is.
fn edit_octave(ui: &mut impl Ui, title: &str, octave: i8) -> Result<Option<i8>> {
    let Some(octave) = number(
        ui,
        &format!(
            "{title}: octave light (−4..−1 or +1..+4; tempo is set per state in Status light patterns)"
        ),
        octave.into(),
        -4,
        4,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(crate::status::valid_octave(octave.try_into()?)?))
}

/// Ticket 17: Settings -> Status light patterns. Per busy state, the tempo light (off, slow,
/// fast) and the octave light (off, steady, blink, alternate ±); plus the two tempos.
/// v7.7 ticket 199: a row of Status light patterns' RGB part.
#[derive(Clone, Copy)]
enum RgbRow {
    /// A state's shared effect, or (None) the shared resting effect.
    Shared(Option<usize>),
    /// An RGB device's switch (`status::RGB_DEVICES` order).
    Switch(usize),
    /// The keyboard's brightness while it shows a state (`BUSY` order, ticket 209).
    Brightness(usize),
    /// A device's Per device row: its own effects on or off.
    Own(usize),
    /// A device's own effect for a state, or (None) its own resting effect.
    OwnEffect(usize, Option<usize>),
    /// v7.7 ticket 212: Keep effects in step.
    InStep,
    /// v7.7 ticket 237: its period for effects that set none.
    StepPeriod,
    FollowShared,
}
fn rgb_rows(d: &crate::status::DevicePatterns, names: &[&str; 4]) -> Vec<(String, RgbRow)> {
    use crate::status::{RGB_DEVICES, rgb_name};
    let short = |name: &str| name.split(" (").next().unwrap_or(name).to_owned();
    let on = |b: bool| if b { "On" } else { "Off" };
    let mut rows = Vec::new();
    for (i, effect) in d.rgb_shared.states.iter().enumerate() {
        rows.push((
            format!(
                "RGB, all lights · {}: {}",
                short(names[i]),
                rgb_name(*effect)
            ),
            RgbRow::Shared(Some(i)),
        ));
    }
    rows.push((
        format!(
            "RGB, all lights · resting effect: {}",
            rgb_name(d.rgb_shared.rest)
        ),
        RgbRow::Shared(None),
    ));
    for (j, (_, label, _)) in RGB_DEVICES.iter().enumerate() {
        let device = d.rgb_devices[j];
        rows.push((format!("{label}: {}", on(device.on)), RgbRow::Switch(j)));
        if j == 0 {
            // v7.7 ticket 209: one brightness per state; at rest the keyboard keeps its own.
            for (i, name) in names.iter().enumerate() {
                rows.push((
                    format!(
                        "Keyboard RGB brightness · {}: {} of 255 (while it shows; rest keeps yours)",
                        short(name),
                        d.rgb_brightness[i]
                    ),
                    RgbRow::Brightness(i),
                ));
            }
        }
        let name = short(label);
        let follows = match device.own {
            Some(_) => "its own effects (below)",
            None => "follows all lights",
        };
        rows.push((format!("{name} · Per device: {follows}"), RgbRow::Own(j)));
        if let Some(own) = device.own {
            for (i, effect) in own.states.iter().enumerate() {
                rows.push((
                    format!("{name} own · {}: {}", short(names[i]), rgb_name(*effect)),
                    RgbRow::OwnEffect(j, Some(i)),
                ));
            }
            if j != 3 {
                rows.push((
                    format!("{name} own · resting effect: {}", rgb_name(own.rest)),
                    RgbRow::OwnEffect(j, None),
                ));
            }
        }
    }
    let own = d
        .rgb_devices
        .iter()
        .filter(|device| device.own.is_some())
        .count();
    rows.push((
        format!("All lights follow the shared effects ({own} have their own)"),
        RgbRow::FollowShared,
    ));
    rows.push((
        format!(
            "Keep effects in step (breath and spectrum pulse together on every RGB light): {}",
            on(d.rgb_in_step)
        ),
        RgbRow::InStep,
    ));
    rows.push((
        format!(
            "In-step period for breath and spectrum that set none: {} s",
            f64::from(d.rgb_step_period) / 1000.0
        ),
        RgbRow::StepPeriod,
    ));
    rows
}
/// v7.7 ticket 199: act on an RGB row: a switch flips, Per device turns a device's own
/// effects on (starting from the shared ones) or off, an effect row picks effect, settings,
/// colour from what the device (or every switched-on device, for the shared set) shows.
fn rgb_row(
    ui: &mut impl Ui,
    d: &mut crate::status::DevicePatterns,
    row: RgbRow,
    names: &[&str; 4],
) -> Result<()> {
    use crate::status::RGB_DEVICES;
    let short = |name: &str| name.split(" (").next().unwrap_or(name).to_owned();
    match row {
        RgbRow::FollowShared => {
            let names = RGB_DEVICES
                .iter()
                .zip(&d.rgb_devices)
                .filter(|(_, device)| device.own.is_some())
                .map(|((_, label, _), _)| short(label))
                .collect::<Vec<_>>();
            if !names.is_empty()
                && question(
                    ui,
                    &format!(
                        "Use shared effects for {}? Their light switches stay as they are.",
                        names.join(", ")
                    ),
                    &strings(&["No", "Yes, use shared effects"]),
                )? == Some(1)
            {
                for device in &mut d.rgb_devices {
                    device.own = None;
                }
            }
        }
        RgbRow::Switch(j) => d.rgb_devices[j].on = !d.rgb_devices[j].on,
        RgbRow::InStep => d.rgb_in_step = !d.rgb_in_step,
        RgbRow::StepPeriod => {
            let secs = i32::from(d.rgb_step_period / 1000);
            let title = "In-step period, seconds (1–20), for breath and spectrum that set none";
            if let Some(secs) = number(ui, title, secs, 1, 20)? {
                d.rgb_step_period = u16::try_from(secs * 1000)?;
            }
        }
        RgbRow::Own(j) => {
            d.rgb_devices[j].own = match d.rgb_devices[j].own {
                Some(_) => None,
                None => Some(d.rgb_shared),
            }
        }
        RgbRow::Brightness(i) => {
            if let Some(level) = number(
                ui,
                &format!(
                    "Keyboard RGB brightness while it shows {} (0–255; at rest the keyboard keeps its own)",
                    names[i].split(" (").next().unwrap_or(names[i])
                ),
                d.rgb_brightness[i].into(),
                0,
                255,
            )? {
                d.rgb_brightness[i] = u8::try_from(level)?;
            }
        }
        RgbRow::Shared(state) => {
            let kinds = crate::status::shared_kinds(&d.rgb_devices);
            let what = state.map_or("resting effect".to_owned(), |i| short(names[i]));
            let current = state.map_or(d.rgb_shared.rest, |i| d.rgb_shared.states[i]);
            let title =
                format!("RGB, all lights · {what} (only effects every light that is on shows)");
            if let Some(effect) = pick_rgb(ui, &title, &kinds, current, d.rgb_devices[3].on)? {
                match state {
                    Some(i) => d.rgb_shared.states[i] = effect,
                    None => d.rgb_shared.rest = effect,
                }
            }
        }
        RgbRow::OwnEffect(j, state) => {
            let (_, label, kinds) = RGB_DEVICES[j];
            let Some(own) = d.rgb_devices[j].own.as_mut() else {
                return Ok(());
            };
            let what = state.map_or("resting effect".to_owned(), |i| short(names[i]));
            let current = state.map_or(own.rest, |i| own.states[i]);
            let title = format!("{} own · {what}", short(label));
            if let Some(effect) = pick_rgb(ui, &title, kinds, current, j == 3)? {
                match state {
                    Some(i) => own.states[i] = effect,
                    None => own.rest = effect,
                }
            }
        }
    }
    Ok(())
}
/// v7.7 ticket 199: pick an effect from `kinds`, then its settings, then its colour(s).
/// `logo`: the G502 logo shows it, so breath and spectrum offer its timing too.
fn pick_rgb(
    ui: &mut impl Ui,
    title: &str,
    kinds: &[crate::status::RgbKind],
    current: crate::status::Rgb,
    logo: bool,
) -> Result<Option<crate::status::Rgb>> {
    use crate::status::{RGB_KINDS, Rgb, RgbKind, Timing, rgb_kind};
    let labels = kinds
        .iter()
        .map(|k| {
            RGB_KINDS
                .iter()
                .find(|(_, _, x)| x == k)
                .map_or(String::new(), |(_, label, _)| (*label).to_owned())
        })
        .collect::<Vec<_>>();
    let start = kinds
        .iter()
        .position(|k| *k == rgb_kind(current))
        .unwrap_or(0);
    let Some(k) = choose_at(ui, &format!("{title}: effect"), &labels, start)? else {
        return Ok(None);
    };
    let (colour, second, timing, speed, direction) = match current {
        Rgb::Static(c) => (Some(c), None, Timing::default(), None, None),
        Rgb::Breath(c, t) => (Some(c), None, t, None, None),
        Rgb::BreathTwo(a, b) => (Some(a), Some(b), Timing::default(), None, None),
        Rgb::Reactive(c, s) => (Some(c), None, Timing::default(), s, None),
        Rgb::Wave(d) => (None, None, Timing::default(), None, d),
        Rgb::Spectrum(t) => (None, None, t, None, None),
        Rgb::Off | Rgb::BreathRandom => (None, None, Timing::default(), None, None),
    };
    let white = crate::status::rgb_bytes("white");
    let colour = colour.unwrap_or(white);
    let effect = match kinds[k] {
        RgbKind::Off => Rgb::Off,
        RgbKind::BreathRandom => Rgb::BreathRandom,
        RgbKind::Static => match pick_colour(ui, title, colour)? {
            Some(c) => Rgb::Static(c),
            None => return Ok(None),
        },
        RgbKind::Breath => {
            let Some(t) = pick_timing(ui, title, timing, logo, true)? else {
                return Ok(None);
            };
            match pick_colour(ui, title, colour)? {
                Some(c) => Rgb::Breath(c, t),
                None => return Ok(None),
            }
        }
        RgbKind::BreathTwo => {
            let Some(a) = pick_colour(ui, &format!("{title} · first"), colour)? else {
                return Ok(None);
            };
            let Some(b) = pick_colour(ui, &format!("{title} · second"), second.unwrap_or(white))?
            else {
                return Ok(None);
            };
            Rgb::BreathTwo(a, b)
        }
        RgbKind::Reactive => {
            let Some(s) = pick_number(
                ui,
                &format!("{title}: how long a key stays lit"),
                &["as before (2)", "1, short", "2", "3", "4, long"],
                speed,
            )?
            else {
                return Ok(None);
            };
            match pick_colour(ui, title, colour)? {
                Some(c) => Rgb::Reactive(c, s),
                None => return Ok(None),
            }
        }
        RgbKind::Wave => match pick_number(
            ui,
            &format!("{title}: direction"),
            &["as before (1)", "1", "2"],
            direction,
        )? {
            Some(d) => Rgb::Wave(d),
            None => return Ok(None),
        },
        RgbKind::Spectrum => match pick_timing(ui, title, timing, logo, false)? {
            Some(t) => Rgb::Spectrum(t),
            None => return Ok(None),
        },
    };
    Ok(Some(effect))
}
/// A setting from 1 up, or "as before" (None); Esc is None outside.
fn pick_number(
    ui: &mut impl Ui,
    title: &str,
    rows: &[&str],
    current: Option<u8>,
) -> Result<Option<Option<u8>>> {
    let start = current.map_or(0, usize::from).min(rows.len() - 1);
    Ok(choose_at(ui, title, &strings(rows), start)?
        .map(|i| (i > 0).then(|| u8::try_from(i).unwrap_or(1))))
}
/// v7.7 ticket 199: the G502 logo's breathe or cycle timing; each "as the mouse has it"
/// (None) or a value logirgb takes. Without the logo there is nothing to ask.
fn pick_timing(
    ui: &mut impl Ui,
    title: &str,
    current: crate::status::Timing,
    logo: bool,
    form: bool,
) -> Result<Option<crate::status::Timing>> {
    use crate::status::FORMS;
    if !logo {
        return Ok(Some(current));
    }
    const KEEP: &str = "as the mouse has it";
    let periods = [1000u16, 2000, 3000, 5000, 8000, 12000, 20000];
    let mut rows = vec![KEEP.to_owned()];
    rows.extend(periods.iter().map(|p| format!("{p} ms")));
    let start = current
        .period
        .and_then(|p| periods.iter().position(|x| *x == p))
        .map_or(0, |i| i + 1);
    let Some(p) = choose_at(ui, &format!("{title}: mouse logo period"), &rows, start)? else {
        return Ok(None);
    };
    let mut timing = crate::status::Timing {
        period: (p > 0).then(|| periods[p - 1]),
        ..current
    };
    if form {
        let mut rows = vec![KEEP.to_owned()];
        rows.extend(FORMS.iter().map(|f| f.to_string()));
        let start = current.form.map_or(0, |f| usize::from(f) + 1);
        let Some(f) = choose_at(ui, &format!("{title}: mouse logo waveform"), &rows, start)? else {
            return Ok(None);
        };
        timing.form = (f > 0).then(|| (f - 1) as u8);
    }
    let levels = [25u8, 50, 75, 100];
    let mut rows = vec![KEEP.to_owned()];
    rows.extend(levels.iter().map(|l| format!("{l} %")));
    let start = current
        .intensity
        .and_then(|i| levels.iter().position(|x| *x == i))
        .map_or(0, |i| i + 1);
    let Some(i) = choose_at(ui, &format!("{title}: mouse logo intensity"), &rows, start)? else {
        return Ok(None);
    };
    timing.intensity = (i > 0).then(|| levels[i - 1]);
    Ok(Some(timing))
}
/// v7.7 ticket 199: a named colour, or your own. Ticket 207: your own is asked as Red, Green
/// and Blue one after another (each 0–255, the current value filled in), or as a hex code;
/// a wrong one is refused with the reason and that field asked again. Esc saves nothing.
fn pick_colour(
    ui: &mut impl Ui,
    title: &str,
    current: crate::status::Colour,
) -> Result<Option<crate::status::Colour>> {
    use crate::status::{
        COLOURS, colour_name, colour_word, parse_channel, parse_colour, rgb_bytes,
    };
    // v7.7 ticket 232: the names as the rows show them (`White`, not `white`).
    let mut rows = COLOURS.map(|c| colour_name(rgb_bytes(c))).to_vec();
    rows.push("Your own colour: Red, Green, Blue…".into());
    rows.push("Hex code (#rrggbb)…".into());
    let start = COLOURS
        .iter()
        .position(|c| rgb_bytes(c) == current)
        .unwrap_or(COLOURS.len());
    let Some(i) = choose_at(ui, &format!("{title}: colour"), &rows, start)? else {
        return Ok(None);
    };
    if i < COLOURS.len() {
        return Ok(Some(rgb_bytes(COLOURS[i])));
    }
    if i == COLOURS.len() {
        let mut colour = current;
        for (slot, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
            let ask = format!("{title}: your own colour · {name}, 0–255");
            let mut prompt = ask.clone();
            let mut text = colour[slot].to_string();
            loop {
                let Some(entry) = text_entry(ui, &prompt, &text)? else {
                    return Ok(None);
                };
                match parse_channel(name, &entry) {
                    Ok(value) => {
                        colour[slot] = value;
                        break;
                    }
                    Err(error) => {
                        prompt = format!("{error}\n{ask}");
                        text = entry;
                    }
                }
            }
        }
        return Ok(Some(colour));
    }
    let mut prompt = format!("{title}: hex code, #rrggbb");
    let mut text = colour_word(current);
    loop {
        let Some(entry) = text_entry(ui, &prompt, &text)? else {
            return Ok(None);
        };
        match parse_colour(&entry) {
            Ok(colour) => return Ok(Some(colour)),
            Err(error) => {
                prompt = format!("{error}. Type #rrggbb");
                text = entry;
            }
        }
    }
}
/// v7.7 ticket 211: Test the lights: each state, then idle, for 10 seconds on every light,
/// with your saved settings; Esc, the end, or a transition gives the lights back to the
/// agents. The line names the state, the seconds left, the shared effect in words, and
/// each light that can't show it.
fn test_lights(ui: &mut impl Ui, d: &crate::status::DevicePatterns) -> Result<()> {
    const STEPS: [(AgentState, &str); 5] = [
        (AgentState::NeedsDecision, "Needs a decision"),
        (AgentState::NeedsInput, "Needs input"),
        (AgentState::Thinking, "Thinking"),
        (AgentState::Finished, "Finished"),
        (AgentState::Idle, "Idle (no agents running)"),
    ];
    // v7.7 ticket 236: paused, the lights show nothing: offer Run first (its own gates).
    if ui.paused() {
        let ask = "Paused: lights show only while running. Run now?";
        if question(ui, ask, &strings(&["Cancel", "Run"]))? != Some(1) {
            return Ok(());
        }
        if let Err(error) = ui.run_now() {
            choose(ui, &format!("Run: {error}"), &strings(&["Back"]))?;
            return Ok(());
        }
    }
    let start = ui.clock();
    let result = (|| -> Result<()> {
        loop {
            let secs = ui.clock().saturating_sub(start).as_secs();
            let Some(&(state, name)) = STEPS.get(usize::try_from(secs / 10).unwrap_or(usize::MAX))
            else {
                return Ok(());
            };
            let effect = (state.urgency()).map_or(d.rgb_shared.rest, |i| d.rgb_shared.states[i]);
            let Some(notes) = ui.light_test(Some(state))? else {
                return Ok(()); // a transition stopped it
            };
            let mut text = format!(
                "Test the lights · Esc stops\n\nTesting: {name} · {} s left · {}",
                10 - secs % 10,
                crate::status::rgb_name(effect)
            );
            // v7.7 ticket 235: a switched-on device with its own effects shows its own.
            let step = crate::status::BUSY.iter().position(|s| *s == state);
            for (device, (_, label, _)) in d.rgb_devices.iter().zip(crate::status::RGB_DEVICES) {
                if let Some(own) = device.own.filter(|_| device.on) {
                    let own = step.map_or(own.rest, |i| own.states[i]);
                    let label = label.split(" (").next().unwrap_or(label);
                    text += &format!(" · {label}: {}", crate::status::rgb_name(own));
                }
            }
            for note in notes {
                text += &format!("\n{note}");
            }
            ui.draw(&text)?;
            if ui.key()? == Some(Key::Escape) {
                return Ok(());
            }
        }
    })();
    ui.light_test(None)?;
    result
}
/// v7.8 ticket 28: each light device follows every agent (the most urgent state wins) or one
/// agent from the Agents list, whatever hosts it; saved atomically.
fn follows_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let mut config = mappings::load_config(path)?;
        let rows = (crate::status::FOLLOWERS
            .iter()
            .zip(&config.device_lights.follows))
        .map(|((_, device), name)| {
            format!("{device}: {}", name.as_deref().unwrap_or("Every agent"))
        })
        .collect::<Vec<_>>();
        let Some(device) = choose(
            ui,
            "Each device follows (one agent: only its state, and while it has no session the device rests)",
            &rows,
        )?
        else {
            return Ok(());
        };
        let mut options = vec!["Every agent (the most urgent state)".to_string()];
        options.extend(config.agents.iter().map(|a| a.name.clone()));
        let saved = match &config.device_lights.follows[device] {
            None => Some(0),
            Some(name) => config
                .agents
                .iter()
                .position(|a| &a.name == name)
                .map(|i| i + 1),
        };
        let Some(pick) = choose_saved(
            ui,
            &format!("{} follows", crate::status::FOLLOWERS[device].1),
            options,
            saved,
        )?
        else {
            continue;
        };
        config.device_lights.follows[device] =
            pick.checked_sub(1).map(|i| config.agents[i].name.clone());
        mappings::save_config(path, &config)?;
    }
}
/// v9 ticket 13: how old an unconfirmed agent's last report may be.
fn stale_after_entry(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path)?;
    let (min, max) = (
        *mappings::STALE_MINUTES.start(),
        *mappings::STALE_MINUTES.end(),
    );
    let title = format!("Minutes without a report ({min} to {max})");
    let now = config.stale_after_minutes;
    let Some(minutes) = number(ui, &title, now.into(), min.into(), max.into())? else {
        return Ok(());
    };
    config.stale_after_minutes = minutes.try_into()?;
    mappings::save_config(path, &config)
}
fn light_patterns_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    const NAMES: [&str; 4] = [
        "Needs a decision (Claude asks a multiple-choice question)",
        "Needs input (permission or form)",
        "Thinking",
        "Finished (answered, waiting for you)",
    ];
    loop {
        let mut config = mappings::load_config(path)?;
        let patterns = config.light_patterns;
        let mut rows = NAMES
            .iter()
            .zip(patterns.states)
            .map(|(name, (tempo, octave))| {
                format!(
                    "{name}: tempo {}, octave {}",
                    crate::status::tempo_word(tempo),
                    crate::status::octave_word(octave)
                )
            })
            .collect::<Vec<_>>();
        rows.push(format!("Slow tempo: {} BPM", patterns.slow));
        rows.push(format!("Fast tempo: {} BPM", patterns.fast));
        // v7 ticket 86: each device's switch, then the Xbox light and rumble per state.
        let devices = config.device_lights.clone();
        let on = |b: bool| if b { "On" } else { "Off" };
        rows.push(format!("MPK lights: {}", on(devices.on[0])));
        rows.push(format!("Xbox lights and rumble: {}", on(devices.on[1])));
        for ((name, (light, rumble)), level) in
            NAMES.iter().zip(devices.xbox).zip(devices.xbox_brightness)
        {
            rows.push(format!(
                "Xbox · {}: light {}, rumble {}, brightness {level}",
                name.split(" (").next().unwrap_or(name),
                crate::status::word(&crate::status::LIGHTS, light),
                crate::status::word(&crate::status::RUMBLES, rumble)
            ));
        }
        // v7 ticket 113: the computer keyboard's lock-key LED, then its pattern per state.
        rows.push(format!(
            "Keyboard light (LEDs only; typing is unaffected): {}",
            on(devices.keyboard_on)
        ));
        for (name, light) in NAMES.iter().zip(devices.keyboard) {
            rows.push(format!(
                "Keyboard · {}: {}",
                name.split(" (").next().unwrap_or(name),
                crate::status::word(&crate::status::LIGHTS, light)
            ));
        }
        // v7 ticket 128: which keyboard lights show it.
        rows.push(format!(
            "Keyboard lights that show it: {}",
            keyboard_leds_text(devices.keyboard_leds)
        ));
        // v7.7 ticket 199: the RGB lights from row 18: the shared set first, then each
        // device's switch and its Per device row (and its own effects while it has them).
        let rgb_rows = rgb_rows(&devices, &NAMES);
        rows.extend(rgb_rows.iter().map(|(text, _)| text.clone()));
        // v7.7 ticket 234: Test the lights first, where it's found; every other row keeps
        // its number below (index - 1).
        rows.insert(
            0,
            "Test the lights: each state for 10 seconds on every light".into(),
        );
        // v7.8 ticket 28: last, so every other row keeps its number.
        let following = (devices.follows.iter()).filter(|f| f.is_some()).count();
        let stale_row = rows.len();
        rows.push(format!(
            "Agent status unknown after: {} min without a report, unless its app confirms it",
            config.stale_after_minutes
        ));
        let follows_row = rows.len();
        rows.push(format!(
            "Each device follows: {}",
            match following {
                0 => "every agent".to_owned(),
                n => format!("{n} follow one agent"),
            }
        ));
        let blind = NAMES
            .iter()
            .zip(patterns.states)
            .filter(|(_, (_, octave))| *octave == crate::status::Octave::Off)
            .map(|(name, _)| name.split(" (").next().unwrap_or(name))
            .collect::<Vec<_>>();
        let title = if blind.is_empty() {
            "Status light patterns (tempo = state, octave = which agent or folder; the most urgent state at the top sets the tempo)".to_owned()
        } else {
            format!(
                "Status light patterns. Octave off, so the lights can't say which agent: {}",
                blind.join(", ")
            )
        };
        // v7 ticket 86: the Xbox rows do nothing without xone's light; say so, never guess.
        // v7.7 ticket 233: the resting effect's note, out of its row.
        let title = format!(
            "{title}\n{}\nResting effect: shown while idle, paused and after quit; the mouse rests on its own lighting.",
            crate::gamepad::ButtonLight::status()
        );
        let Some(index) = choose(ui, &title, &rows)? else {
            return Ok(());
        };
        if index == 0 {
            test_lights(ui, &devices)?; // changes nothing saved
            continue;
        }
        if index == follows_row {
            if let Err(error) = follows_menu(ui, path) {
                not_saved(ui, &error)?;
            }
            continue;
        }
        if index == stale_row {
            if let Err(error) = stale_after_entry(ui, path) {
                not_saved(ui, &error)?;
            }
            continue;
        }
        let index = index - 1;
        let result = (|| -> Result<()> {
            if index < 4 {
                let (tempo, octave) = patterns.states[index];
                let tempos = crate::status::TEMPOS.map(|(w, _)| w);
                let Some(t) = choose_at(
                    ui,
                    &format!("{}: tempo light", NAMES[index]),
                    &strings(&tempos),
                    crate::status::TEMPOS
                        .iter()
                        .position(|(_, v)| *v == tempo)
                        .unwrap_or(0),
                )?
                else {
                    return Ok(());
                };
                let octaves = crate::status::OCTAVES.map(|(w, _)| w);
                let Some(o) = choose_at(
                    ui,
                    &format!(
                        "{}: octave light (alternate = its octave and the opposite, twice a second)",
                        NAMES[index]
                    ),
                    &strings(&octaves),
                    crate::status::OCTAVES
                        .iter()
                        .position(|(_, v)| *v == octave)
                        .unwrap_or(0),
                )?
                else {
                    return Ok(());
                };
                config.light_patterns.states[index] =
                    (crate::status::TEMPOS[t].1, crate::status::OCTAVES[o].1);
            } else if index == 6 || index == 7 {
                config.device_lights.on[index - 6] = !devices.on[index - 6];
            } else if index == 12 {
                config.device_lights.keyboard_on = !devices.keyboard_on;
            } else if index >= 18 {
                rgb_row(
                    ui,
                    &mut config.device_lights,
                    rgb_rows[index - 18].1,
                    &NAMES,
                )?;
                if config.device_lights == devices {
                    return Ok(());
                }
            } else if index == 17 {
                keyboard_leds_menu(ui, &mut config.device_lights.keyboard_leds)?;
            } else if index > 12 {
                let state = index - 13;
                // v7 ticket 133: only what an on/off lock LED can show.
                let keyboard = crate::status::KEYBOARD_LIGHTS;
                let lights = keyboard.iter().map(|(w, _)| *w).collect::<Vec<_>>();
                let Some(l) = choose_at(
                    ui,
                    &format!("Keyboard · {}: LED", NAMES[state]),
                    &strings(&lights),
                    keyboard
                        .iter()
                        .position(|(_, v)| *v == devices.keyboard[state])
                        .unwrap_or(0),
                )?
                else {
                    return Ok(());
                };
                config.device_lights.keyboard[state] = keyboard[l].1;
            } else if index >= 8 {
                let state = index - 8;
                let (light, rumble) = devices.xbox[state];
                let lights = crate::status::LIGHTS.map(|(w, _)| w);
                let Some(l) = choose_at(
                    ui,
                    &format!("Xbox · {}: button light", NAMES[state]),
                    &strings(&lights),
                    crate::status::LIGHTS
                        .iter()
                        .position(|(_, v)| *v == light)
                        .unwrap_or(0),
                )?
                else {
                    return Ok(());
                };
                let rumbles = crate::status::RUMBLES.map(|(w, _)| w);
                // v7 ticket 133: the controller's slow blink is also how paused looks.
                let same_as_paused = if crate::status::LIGHTS[l].1
                    == crate::status::Light::SlowBlink
                {
                    "\nNote: slow-blink is also the paused light, so this state looks like paused"
                } else {
                    ""
                };
                let Some(r) = choose_at(
                    ui,
                    &format!(
                        "Xbox · {}: rumble as it begins{same_as_paused}",
                        NAMES[state]
                    ),
                    &strings(&rumbles),
                    crate::status::RUMBLES
                        .iter()
                        .position(|(_, v)| *v == rumble)
                        .unwrap_or(0),
                )?
                else {
                    return Ok(());
                };
                // v7 ticket 132: the light's brightness for this state, in xone's 0–50.
                let Some(level) = number(
                    ui,
                    &format!(
                        "Xbox · {}: button light brightness (0–50; xone starts at 20)",
                        NAMES[state]
                    ),
                    devices.xbox_brightness[state].into(),
                    0,
                    crate::status::XBOX_MAX_BRIGHTNESS.into(),
                )?
                else {
                    return Ok(());
                };
                config.device_lights.xbox[state] =
                    (crate::status::LIGHTS[l].1, crate::status::RUMBLES[r].1);
                config.device_lights.xbox_brightness[state] = u8::try_from(level)?;
            } else {
                let fast = index == 5;
                let current = if fast { patterns.fast } else { patterns.slow };
                let Some(bpm) = number(
                    ui,
                    &format!("{} tempo BPM (1..300)", if fast { "Fast" } else { "Slow" }),
                    current.into(),
                    1,
                    300,
                )?
                else {
                    return Ok(());
                };
                if fast {
                    config.light_patterns.fast = bpm.try_into()?;
                } else {
                    config.light_patterns.slow = bpm.try_into()?;
                }
            }
            mappings::save_config(path, &config)
        })();
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}

/// Ticket 16: Settings -> Status light sources. Sessions VibeConsole did not start light the
/// controller through the most specific folder that contains their working directory, or
/// through Every other session when it is On.
fn light_sources_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let mut config = mappings::load_config(path)?;
        // Octaves already taken, to warn about sources that would look the same.
        let taken = config
            .agents
            .iter()
            .map(|a| (a.name.clone(), a.octave))
            .chain(config.light_folders.iter().cloned())
            .chain(
                config
                    .light_other_on
                    .then(|| ("every other session".to_owned(), config.light_other)),
            )
            .collect::<Vec<_>>();
        let look = |octave: &i8| format!("octave {octave:+}");
        let mut rows = vec![format!(
            "Every other session: {} ({})",
            if config.light_other_on { "On" } else { "Off" },
            look(&config.light_other)
        )];
        rows.extend(
            config
                .light_folders
                .iter()
                .map(|(f, l)| format!("{f} | {}", look(l))),
        );
        rows.push("Add folder".into());
        let shared = taken
            .iter()
            .filter(|(_, o)| taken.iter().filter(|(_, p)| p == o).count() > 1)
            .map(|(n, o)| format!("{n} {o:+}"))
            .collect::<Vec<_>>();
        let title = if shared.is_empty() {
            "Status light sources (octave = which source, tempo = state)".to_owned()
        } else {
            format!(
                "Status light sources. Same octave, looks the same: {}",
                shared.join(", ")
            )
        };
        let Some(index) = choose(ui, &title, &rows)? else {
            return Ok(());
        };
        let result = (|| -> Result<()> {
            if index == 0 {
                match choose(
                    ui,
                    "Every other session (no folder matches it, including this editor's agents)",
                    &strings(&[
                        if config.light_other_on {
                            "Turn Off"
                        } else {
                            "Turn On"
                        },
                        "Edit octave",
                        "Back",
                    ]),
                )? {
                    Some(0) => config.light_other_on = !config.light_other_on,
                    Some(1) => match edit_octave(ui, "Every other session", config.light_other)? {
                        Some(octave) => config.light_other = octave,
                        None => return Ok(()),
                    },
                    _ => return Ok(()),
                }
            } else if index == rows.len() - 1 {
                let Some(folder) =
                    text_entry(ui, "Folder (absolute; sessions in it or below)", "")?
                else {
                    return Ok(());
                };
                let folder = folder.trim().trim_end_matches('/').to_owned();
                if !Path::new(&folder).is_dir() {
                    return Err(format!(
                        "validation: folder {folder:?} is missing or not absolute"
                    )
                    .into());
                }
                // First unused octave, so a new folder is told apart by default.
                let free = [1, -1, 2, -2, 3, -3, 4, -4]
                    .into_iter()
                    .find(|o| !taken.iter().any(|(_, t)| t == o))
                    .unwrap_or(1);
                let Some(octave) = edit_octave(ui, &folder, free)? else {
                    return Ok(());
                };
                config.light_folders.push((folder, octave));
            } else {
                let (folder, octave) = config.light_folders[index - 1].clone();
                match choose(ui, &folder, &strings(&["Edit octave", "Remove", "Back"]))? {
                    Some(0) => match edit_octave(ui, &folder, octave)? {
                        Some(octave) => config.light_folders[index - 1].1 = octave,
                        None => return Ok(()),
                    },
                    Some(1) => {
                        config.light_folders.remove(index - 1);
                    }
                    _ => return Ok(()),
                }
            }
            mappings::save_config(path, &config)
        })();
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}

/// Add, edit or remove startup (`user` false) or user variables. Saving validates names,
/// values and every `${NAME}` the configuration uses.
fn variables_menu(ui: &mut impl Ui, path: &Path, user: bool) -> Result<()> {
    loop {
        let previous = mappings::load_config(path)?;
        let mut config = previous.clone();
        let list = if user { &config.vars } else { &config.env };
        let mut rows = list
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>();
        let count = rows.len();
        rows.push("Add variable".into());
        let title = if user {
            "User variables (${NAME} in command lines, command and agent directories)"
        } else {
            "Startup variables (exported into every tmux session and command VibeConsole starts)"
        };
        let Some(index) = choose(ui, title, &rows)? else {
            return Ok(());
        };
        let current = (index < count).then(|| list[index].clone());
        if current.is_some() {
            match choose(ui, &rows[index], &strings(&["Edit", "Remove", "Back"]))? {
                Some(0) => {}
                Some(1) => {
                    let list = if user {
                        &mut config.vars
                    } else {
                        &mut config.env
                    };
                    list.remove(index);
                    if let Err(error) = save_changed_agent_folders(ui, path, &previous, config) {
                        not_saved(ui, &error)?;
                    }
                    continue;
                }
                _ => continue,
            }
        }
        let (name, value) = current.unwrap_or_default();
        let Some(name) = text_entry(ui, "Variable name (letters, digits, _)", &name)? else {
            continue;
        };
        let Some(value) = text_entry(ui, &format!("Value of {name} (one line)"), &value)? else {
            continue;
        };
        let list = if user {
            &mut config.vars
        } else {
            &mut config.env
        };
        if index < count {
            list[index] = (name, value);
        } else {
            list.push((name, value));
        }
        if let Err(error) = save_changed_agent_folders(ui, path, &previous, config) {
            not_saved(ui, &error)?;
        }
    }
}

/// v7.9 ticket 08 (ticket 54 reuses it): what a delete confirm says about `users`.
fn uses_warning(users: &[String]) -> String {
    if users.is_empty() {
        "No mapping uses it.".to_string()
    } else {
        format!(
            "Used by: {}. Deleting clears those assignments; the controls stay, unassigned.",
            users.join(", ")
        )
    }
}

/// v7.9 tickets 08, 54, 56, 105, 216: Delete `what` `name`? with its `users` and the saved
/// presets that name it (only read, never changed) in the title; Cancel first. Ticket 235:
/// when the title is cut, "See every use (n)" lists the uses, then the presets lines; n stays
/// the number of uses. Ticket 242: with no uses, it is "See every preset (n)", n the presets
/// listed (unreadable ones included). Whether Delete was chosen.
fn confirm_delete(
    ui: &mut impl Ui,
    path: &Path,
    config: &mappings::Config,
    names: &dyn Fn(&crate::actions::Action) -> bool,
    what: &str,
    name: &str,
    users: &[String],
) -> Result<bool> {
    let mut title = format!("Delete {what} {name}?\n{}", uses_warning(users));
    let mut every = users.to_vec();
    let presets = preset_uses(path, config, ui.program().as_ref(), names);
    let (see, count) = match users.len() {
        0 if !presets.is_empty() => ("See every preset", presets.len()),
        uses => ("See every use", uses),
    };
    if !presets.is_empty() {
        let line =
            format!("Presets aren't changed: their controls report a missing {what} once loaded.");
        title.push_str(&format!("\n{line} {}.", presets.join("; ")));
        every.push(line);
        every.extend(presets);
    }
    let options = strings(&["Cancel", "Delete"]);
    Ok(question_listing(ui, &title, see, &every, count, &options)? == Some(1))
}

fn prompt_action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
    stars: bool,
) -> Result<Option<crate::actions::Action>> {
    let dir = crate::actions::prompts_dir_for(path)?;
    let saved_file = match saved {
        Some(crate::actions::Action::Prompt { file, .. }) => Some(file),
        _ => None,
    };
    'files: loop {
        let mut files = prompt_files(&dir)?;
        files.push("New prompt".into());
        let Some(index) = family_rows(
            ui,
            stars.then_some(path),
            3,
            "Prompt file",
            files
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    (
                        label.clone(),
                        if i + 1 == files.len() {
                            String::new()
                        } else {
                            label.clone()
                        },
                    )
                })
                .collect(),
            saved_file.and_then(|f| files.iter().position(|s| s == f)),
        )?
        else {
            return Ok(None);
        };
        let file = if index == files.len() - 1 {
            let mut name = String::new();
            loop {
                let Some(entered) = text_entry(
                    ui,
                    "New prompt file name (simple name, no extension required)",
                    &name,
                )?
                else {
                    continue 'files;
                };
                name = entered;
                if !prompt_name(&name) {
                    not_saved(ui, &"validation: invalid prompt file name")?;
                } else if files[..index].contains(&name) {
                    not_saved(ui, &"validation: a prompt with that name already exists")?;
                } else {
                    match write_new_prompt(ui, path, &dir, &name) {
                        Ok(true) => break name,
                        Ok(false) => continue 'files,
                        Err(error) => not_saved(ui, &error)?,
                    }
                }
            }
        } else {
            let name = &files[index];
            match question(
                ui,
                "Edit prompt in external editor?",
                &strings(&["Use existing", "Edit", "Back"]),
            )? {
                Some(0) => {}
                Some(1) => {
                    if let Err(error) = edit_prompt_from(ui, &dir, name, None, Some(path)) {
                        not_saved(ui, &error)?;
                        continue;
                    }
                }
                _ => continue,
            }
            name.clone()
        };
        let saved_target = match saved {
            Some(crate::actions::Action::Prompt { target, .. }) => Some(target),
            _ => None,
        };
        if let Some((target, enter)) = prompt_target(ui, path, saved_target)? {
            return Ok(Some(crate::actions::Action::Prompt {
                file,
                target,
                enter,
            }));
        }
    }
}

/// Where a prompt goes and whether Enter follows (a prompt pad, or a sequence step).
fn prompt_target(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Target>,
) -> Result<Option<(crate::actions::Target, bool)>> {
    use crate::actions::Target;
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let mut targets = config
        .agents
        .iter()
        .map(|a| Target::Agent(a.name.clone()))
        .collect::<Vec<_>>();
    targets.push(Target::Focused { shift: false });
    targets.push(Target::Focused { shift: true });
    let saved_target = saved.and_then(|saved| targets.iter().position(|t| t == saved));
    loop {
        let Some(target_index) = choose_saved(
            ui,
            "Target: tmux agent, or the focused window (Ctrl+V browser/Claude app, Ctrl+Shift+V terminals; lands wherever focus is)",
            targets.iter().map(Target::description).collect(),
            saved_target,
        )?
        else {
            return Ok(None);
        };
        match choose(
            ui,
            "Submit prompt?",
            &strings(&["Paste only", "Paste and Enter", "Back"]),
        )? {
            Some(0)
                if config
                    .agents
                    .get(target_index)
                    .is_some_and(|agent| agent.host.backend().threads) =>
            {
                not_saved(
                    ui,
                    &format!(
                        "validation: {} uses Codex app-server and requires Paste and Enter",
                        config.agents[target_index].name
                    ),
                )?;
            }
            Some(row @ 0..=1) => return Ok(Some((targets.swap_remove(target_index), row == 1))),
            _ => continue,
        }
    }
}

fn reset_file(path: &Path) -> Result<PathBuf> {
    reset_file_at(path, &stamp()?)
}
/// Local time as `YYYYmmdd-HHMMSS` for reset backups.
fn stamp() -> Result<String> {
    let now = std::time::UNIX_EPOCH.elapsed()?.as_secs();
    let at = local(now).ok_or("config save: Cannot create reset backup timestamp")?;
    Ok(format!(
        "{}{:02}{:02}-{:02}{:02}{:02}",
        at.year, at.month, at.day, at.hour, at.minute, at.second
    ))
}
/// Back up every config file there is as `<name>.bak-<stamp>` (never overwriting one; all
/// or none: v7.7 ticket 194 split the config into files) and reset the config. Returns the
/// backups as a pattern, for the notice.
fn reset_file_at(path: &Path, stamp: &str) -> Result<PathBuf> {
    let backup = |file: &str| path.with_file_name(format!("{file}.bak-{stamp}"));
    let mut made = Vec::new();
    let files = std::iter::once("mappings.tsv").chain(vibeconsole_core::config::FILES);
    for file in files.filter(|f| path.with_file_name(f).exists()) {
        let copy = || -> Result<()> {
            let mut source = std::fs::File::open(path.with_file_name(file))?;
            let mut target =
                vibeconsole_core::system::files::owner_only(&mut std::fs::OpenOptions::new())
                    .write(true)
                    .create_new(true)
                    .open(backup(file))?;
            io::copy(&mut source, &mut target)?;
            target.sync_all()?;
            Ok(())
        };
        if let Err(error) = copy().map_err(stage(Stage::ConfigSave)) {
            let _ = std::fs::remove_file(backup(file));
            for made in made {
                let _ = std::fs::remove_file(made);
            }
            return Err(error);
        }
        made.push(backup(file));
    }
    mappings::save_config(path, &mappings::Config::default())?;
    Ok(backup("*"))
}

fn pad_labels(control: Control, current: &[Mapping], context: mappings::Context) -> Vec<String> {
    let candidates = std::iter::once(control.label()).chain(
        ['A', 'B']
            .into_iter()
            .flat_map(|bank| (1..=8).map(move |number| format!("Bank {bank} Pad {number}"))),
    );
    let mut labels = Vec::new();
    for label in candidates {
        if !labels.contains(&label)
            && !current.iter().any(|mapping| {
                mapping.context == context && mapping.control != control && mapping.label == label
            })
        {
            labels.push(label);
        }
    }
    labels
}

fn choose_at(
    ui: &mut impl Screen,
    title: &str,
    options: &[String],
    initial: usize,
) -> Result<Option<usize>> {
    pick(ui, title, options, initial, true)
}
/// v7.7 ticket 229: `question`: a confirmation (Cancel / Delete, Yes / Back, Keep / Replace …): it never
/// opens on a remembered row: on its first row, or, when that is a risky "Yes …", on its
/// safe answer (Cancel, Back, No, Keep). Its caller says it is one.
fn question(ui: &mut impl Screen, title: &str, options: &[String]) -> Result<Option<usize>> {
    // A risky "Yes …" first opens on the safe row instead; otherwise the first row.
    let safe = match options.first() {
        Some(first) if first.starts_with("Yes") => options
            .iter()
            .position(|o| {
                ["Cancel", "Back", "No", "Keep"]
                    .iter()
                    .any(|w| o.starts_with(w))
            })
            .unwrap_or(0),
        _ => 0,
    };
    pick(ui, title, options, safe, false)
}
fn pick(
    ui: &mut impl Screen,
    title: &str,
    options: &[String],
    initial: usize,
    remembers: bool,
) -> Result<Option<usize>> {
    Ok(pick_inner(ui, title, options, initial, remembers, &[], None)?.map(|(row, _)| row))
}
const DETAILS_CHROME_ROWS: usize = 8;

/// Cut the title to leave room for up to five options. A one-row pane shows the option alone.
fn fitted_title(ui: &impl Screen, title: &str, options: usize) -> String {
    let pane_rows = ui.height().saturating_sub(DETAILS_CHROME_ROWS);
    if pane_rows <= 1 {
        return String::new();
    }
    let width = ui.width().saturating_sub(5);
    let lines = crate::screen::wrap(title, width);
    let room = pane_rows.saturating_sub(2 + options.min(5)).max(1);
    if lines.len() > room {
        let mut kept = lines[..room.saturating_sub(1).max(1)].join("\n");
        kept.push_str(" …");
        if room == 1 {
            return crate::screen::fit(&kept, width).trim_end().to_owned();
        }
        kept
    } else {
        title.to_owned()
    }
}
/// A row is cut at the pane's edge, so a long line goes on over indented rows. Wrapped short
/// enough for that indent too (v9 ticket 05: a continuation was cut by its last word).
fn wrapped_rows(ui: &impl Screen, lines: &[String]) -> Vec<String> {
    (lines.iter())
        .flat_map(|line| {
            let width = ui.width().saturating_sub(9);
            let mut parts = crate::screen::wrap(line, width);
            // The rest of the line itself, so a word split at the edge isn't spaced apart.
            let rest = (parts.first()).and_then(|first| line.strip_prefix(first.as_str()));
            if let Some(rest) = rest.filter(|_| parts.len() > 1) {
                parts.truncate(1);
                let rest = crate::screen::wrap(rest.trim_start(), width.saturating_sub(4));
                parts.extend(rest.into_iter().map(|part| format!("    {part}")));
            }
            parts
        })
        .collect()
}
/// v7.9 ticket 187: [`question`]; when [`fitted_title`] would cut `title`, a last row
/// "`see` (`count`)" lists `every` one per line (as Install's "See every change"), then asks again.
/// The answer is a row of `options`; nothing is picked from the list.
fn question_listing(
    ui: &mut impl Screen,
    title: &str,
    see: &str,
    every: &[String],
    count: usize,
    options: &[String],
) -> Result<Option<usize>> {
    let mut rows = options.to_vec();
    if fitted_title(ui, title, rows.len() + 1) != title {
        rows.push(format!("{see} ({count})"));
    }
    // v7.9 ticket 215: first on its safe row; after the list, back on the See row.
    // v7.9 ticket 234: a Cancel row is the safe row wherever it is (Remove a layer's last).
    let cancel = options.iter().position(|o| o == "Cancel");
    let mut seen = false;
    loop {
        let answer = match (seen, cancel) {
            (true, _) => pick(ui, title, &rows, options.len(), false)?,
            (false, Some(at)) => pick(ui, title, &rows, at, false)?,
            (false, None) => question(ui, title, &rows)?,
        };
        match answer {
            Some(at) if at == options.len() => {
                let list = wrapped_rows(ui, every);
                choose(ui, &format!("{see}:"), &[list, strings(&["Back"])].concat())?;
                seen = true;
            }
            answer => return Ok(answer),
        }
    }
}
fn back_label(label: &str) -> bool {
    label == "Back" || label.starts_with("Back (")
}

/// Star or unstar a row (v7.8 ticket 18).
const STAR: &[Key] = &[Key::Character(b'f'), Key::Character(b'F')];
/// [`pick`]: the row picked, with Enter (None) or with one of `keys`.
/// v7.8 ticket 52: `refresh` gives the rows' labels again each turn; used only when it gives
/// as many rows, so the cursor stays on the same row.
fn pick_inner<U: Screen>(
    ui: &mut U,
    title: &str,
    options: &[String],
    initial: usize,
    remembers: bool,
    keys: &[Key],
    refresh: Option<&dyn Fn(&U) -> Vec<String>>,
) -> Result<Option<(usize, Option<Key>)>> {
    if options.is_empty() {
        return Ok(None);
    }
    let mut options = options.to_vec();
    // v7.7 ticket 206: a menu opens on the row last opened in it, so coming back from a
    // submenu lands where you were: the same row by its text, else the same place (a row
    // removed or renamed). Ticket 229: every menu but a question (`ask`), whatever its
    // length; no guessing from row counts or words.
    let name = list_name(title);
    let left = (initial == 0 && remembers)
        .then(|| ui.rows_left().and_then(|rows| rows.get(&name).cloned()))
        .flatten();
    let initial = match left {
        Some((at, text)) => {
            if options.get(at) == Some(&text) {
                at
            } else {
                options
                    .iter()
                    .position(|o| *o == text)
                    .unwrap_or(at.min(options.len() - 1))
            }
        }
        None => initial,
    };
    let mut cursor = initial.min(options.len() - 1);
    let want = options.len().min(5);
    loop {
        if let Some(fresh) = refresh.map(|r| r(ui)).filter(|f| f.len() == options.len()) {
            options = fresh;
        }
        let title = fitted_title(ui, title, options.len());
        let width = ui.width().saturating_sub(5);
        let title_lines = crate::screen::wrap(&title, width).len();
        let pane_rows = ui.height().saturating_sub(DETAILS_CHROME_ROWS);
        let gap = match (title.is_empty(), pane_rows) {
            (true, _) => "",
            (false, 2) => "\n",
            (false, _) => "\n\n",
        };
        let option_start = title_lines + gap.len().saturating_sub(1);
        let page = pane_rows.saturating_sub(title_lines + 2).max(want);
        let fits = pane_rows.saturating_sub(option_start);
        let visible = page.min(fits);
        // Ticket 313: a list that scrolls keeps a line for its "↓ N more".
        let visible = match options.len() > visible && visible == fits {
            true => visible.saturating_sub(1).max(1),
            false => visible,
        };
        let first = cursor.saturating_sub(visible.saturating_sub(1));
        let rows = options
            .iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(i, text)| {
                format!(
                    "{} {}",
                    if i == cursor { ">" } else { " " },
                    crate::screen::fit(text, width.saturating_sub(2)).trim_end()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        // Ticket 313: rows cut off above sit in the blank gap line, rows below under the list.
        let gap = match first {
            0 => gap.to_string(),
            _ if gap != "\n\n" => gap.to_string(),
            above => format!("\n  ↑ {above} more\n"),
        };
        let below = options.len().saturating_sub(first + visible);
        let more = match below {
            0 => String::new(),
            n => format!("\n  ↓ {n} more"),
        };
        ui.draw(&format!("{title}{gap}{rows}{more}"))?;
        let key = match ui.key()? {
            Some(Key::Click(column, row)) => {
                let Some(option) = ui
                    .details_row_at(column, row)
                    .and_then(|row| row.checked_sub(option_start))
                    .filter(|row| *row < visible)
                    .map(|row| first + row)
                    .filter(|&row| options.get(row).is_some_and(|label| back_label(label)))
                else {
                    continue;
                };
                cursor = option;
                Some(Key::Enter)
            }
            key => key,
        };
        match key {
            Some(Key::Up) => cursor = (cursor + options.len() - 1) % options.len(),
            Some(Key::Down) => cursor = (cursor + 1) % options.len(),
            Some(Key::PageUp) => cursor = cursor.saturating_sub(page),
            Some(Key::PageDown) => cursor = (cursor + page).min(options.len() - 1),
            Some(Key::Enter) => {
                if let Some(rows) = ui
                    .rows_left()
                    .filter(|_| remembers && !back_label(&options[cursor]))
                {
                    rows.insert(name, (cursor, options[cursor].clone()));
                }
                return Ok(Some((cursor, None)));
            }
            Some(key) if keys.contains(&key) => return Ok(Some((cursor, Some(key)))),
            Some(Key::Escape) => return Ok(None),
            _ => {}
        }
    }
}

thread_local! {
    /// The action key picked in ★ Favourites, consumed by the family's first action list.
    static JUMP: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}
/// v7.8 ticket 18: set a favourite in the config (saved atomically).
fn set_star(path: &Path, key: &str, starred: bool) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    if let Some(stars) = migrated_stars(&config) {
        config.favourites = stars;
    }
    match (config.favourites.iter().position(|k| k == key), starred) {
        (Some(at), false) => {
            config.favourites.remove(at);
        }
        (None, true) => config.favourites.push(key.to_owned()),
        _ => return Ok(()),
    }
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
/// v7.8 ticket 18: a list whose rows can be starred with F: (label, star key; "" can't be
/// starred). Starred rows come first with ★; the answer is the row's own index. The cursor
/// opens on `at`; only `saved` is marked "(saved)" (v7 ticket 55; v7.8 ticket 92: a row only
/// visited isn't).
fn choose_starred(
    ui: &mut impl Ui,
    path: &Path,
    title: &str,
    rows: &[(String, String)],
    mut at: Option<usize>,
    saved: Option<usize>,
) -> Result<Option<usize>> {
    loop {
        let stars = mappings::load_config(path)
            .map(|c| c.favourites)
            .unwrap_or_default();
        let starred = |key: &String| !key.is_empty() && stars.contains(key);
        let mut order = (0..rows.len()).collect::<Vec<_>>();
        // A row that is itself a list of stars ("★ Favourites") stays on top.
        order.sort_by_key(|&i| (!rows[i].0.starts_with('★'), !starred(&rows[i].1)));
        let labels = order
            .iter()
            .map(|&i| match starred(&rows[i].1) {
                true => format!("★ {}", rows[i].0),
                false => rows[i].0.clone(),
            })
            .collect::<Vec<_>>();
        let initial = at
            .and_then(|a| order.iter().position(|&i| i == a))
            .unwrap_or(0);
        let saved_row = saved.and_then(|a| order.iter().position(|&i| i == a));
        let labels = mark_saved(labels, saved_row);
        let title = format!("{title}\nF: star or unstar a row; starred rows come first");
        match pick_inner(ui, &title, &labels, initial, false, STAR, None)? {
            None => return Ok(None),
            Some((row, None)) => return Ok(Some(order[row])),
            Some((row, Some(_))) => {
                let key = &rows[order[row]].1;
                if !key.is_empty() {
                    set_star(path, key, !starred(key))?;
                }
                at = Some(order[row]);
            }
        }
    }
}
/// v7.8 ticket 18: a family's action list: starrable (F) when the config is known (Configure),
/// else a plain list (sequence steps).
fn family_list(
    ui: &mut impl Ui,
    stars: Option<&Path>,
    family: usize,
    title: &str,
    rows: Vec<String>,
    at: Option<usize>,
) -> Result<Option<usize>> {
    if let Some(path) = stars {
        family_rows(
            ui,
            Some(path),
            family,
            title,
            rows.into_iter().map(|row| (row.clone(), row)).collect(),
            at,
        )
    } else {
        choose_saved(ui, title, rows, at)
    }
}

/// Rows may show changing details beside their name. An empty name is a setup or status row.
fn family_rows(
    ui: &mut impl Ui,
    path: Option<&Path>,
    family: usize,
    title: &str,
    rows: Vec<(String, String)>,
    at: Option<usize>,
) -> Result<Option<usize>> {
    let Some(path) = path else {
        return choose_saved(
            ui,
            title,
            rows.into_iter().map(|(label, _)| label).collect(),
            at,
        );
    };
    let rows = rows
        .into_iter()
        .map(|(label, name)| {
            let key = if name.is_empty() {
                String::new()
            } else {
                action_star(family, &name)
            };
            (label, key)
        })
        .collect::<Vec<_>>();
    if let Some(key) = JUMP.with(|j| j.borrow_mut().take()) {
        if let Some(row) = rows.iter().position(|(_, name)| name == &key) {
            return Ok(Some(row));
        }
        choose(ui, "That favourite is unavailable", &strings(&["Back"]))?;
        return Ok(None);
    }
    choose_starred(ui, path, title, &rows, at, at)
}

/// v7.8 ticket 18: the word a family's star is saved under (`family:<word>`).
fn favourites_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut cursor = 0;
    loop {
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let actions = favourite_rows(&config);
        let mut rows = actions
            .iter()
            .map(|(label, _)| label.clone())
            .collect::<Vec<_>>();
        rows.push("Back".into());
        let title = if actions.is_empty() {
            "No favourites yet. Use F in Configure to star an action family or an action."
        } else {
            "Favourites: starred action families, then starred actions under their family\nF: unstar the selected row"
        };
        match pick_inner(ui, title, &rows, cursor, false, STAR, None)? {
            Some((row, Some(_))) if row < actions.len() => {
                set_star(path, &actions[row].1, false)?;
                cursor = row;
            }
            Some((row, None)) if row < actions.len() => cursor = row,
            Some((_, Some(_))) => cursor = actions.len(),
            _ => return Ok(()),
        }
    }
}

fn available_favourite_rows(
    ui: &mut impl Ui,
    path: &Path,
    config: &mappings::Config,
    family: usize,
) -> Vec<String> {
    match family {
        1 => application_rows(ui)
            .map(|(apps, _)| {
                apps.into_iter()
                    .map(|(label, _)| label)
                    .chain([FLOW_ROW.into(), OPEN_ROW.into()])
                    .collect()
            })
            .unwrap_or_default(),
        2 => music_rows(),
        3 => crate::actions::prompts_dir_for(path)
            .ok()
            .filter(|dir| dir.is_dir())
            .and_then(|dir| prompt_files(&dir).ok())
            .unwrap_or_default(),
        8 => orca_rows(),
        9 if ui.t3_key_file().is_ok() => t3_commands().into_iter().map(|(name, _)| name).collect(),
        10 => ui.herdr_agents().unwrap_or_default(),
        11 => config
            .sequences
            .iter()
            .map(|(name, _)| format!("Saved: {name}"))
            .collect(),
        14 => custom_family_files(path)
            .into_iter()
            .map(|file| custom_family_name(&file))
            .collect(),
        15 => tmux_rows(config),
        16 => mappings::MOUSE_KEYS
            .map(|(_, label)| label.to_owned())
            .to_vec(),
        17 => fedora_rows().1,
        18 => browser_rows(),
        _ => Vec::new(),
    }
}

fn choose_favourite(
    ui: &mut impl Ui,
    path: &Path,
    actions: &[(usize, String)],
) -> Result<Option<usize>> {
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let mut catalogue = BTreeMap::new();
    let available = actions
        .iter()
        .map(|(family, label)| {
            catalogue
                .entry(*family)
                .or_insert_with(|| available_favourite_rows(ui, path, &config, *family))
                .contains(label)
        })
        .collect::<Vec<_>>();
    let labels = actions
        .iter()
        .zip(&available)
        .map(|((family, label), available)| {
            let status = if *available { "" } else { "(unavailable) " };
            format!("{status}{label} · {}", FAMILY_WORDS[*family])
        })
        .collect::<Vec<_>>();
    while let Some(i) = choose(ui, "★ Favourites: opens the action's own setup", &labels)? {
        if available[i] {
            let (family, label) = &actions[i];
            JUMP.with(|j| *j.borrow_mut() = Some(action_star(*family, label)));
            return Ok(Some(*family));
        }
    }
    Ok(None)
}
/// v7.8 ticket 18: v7's stars were on control slots; each one on an assignment becomes a star
/// on its family (and, for Music & Sound, Mouse Actions and Fedora System, on its action);
/// a slot with no assignment is dropped; profile stars stay. Saved once, atomically.
fn migrate_stars(path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let Some(stars) = migrated_stars(&config) else {
        return Ok(());
    };
    config.favourites = stars;
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}

/// v7.7 ticket 206: a list's name for [`Screen::rows_left`]: its title's first line up to the
/// first `(`, `:` or `.`, so a count or value in the title doesn't make it a new list.
fn list_name(title: &str) -> String {
    let line = title.lines().next().unwrap_or_default();
    line.split(['(', ':', '.'])
        .next()
        .unwrap_or(line)
        .trim()
        .to_owned()
}
/// Appends `[x] (saved)` to the saved option; the mark stays put while the cursor moves.
fn mark_saved(mut options: Vec<String>, saved: Option<usize>) -> Vec<String> {
    if let Some(option) = saved.and_then(|i| options.get_mut(i)) {
        option.push_str("  [x] (saved)");
    }
    options
}

/// Opens on the saved option and marks it. With nothing saved (a new mapping) this is `choose`.
fn choose_saved(
    ui: &mut impl Ui,
    title: &str,
    options: Vec<String>,
    saved: Option<usize>,
) -> Result<Option<usize>> {
    choose_at(ui, title, &mark_saved(options, saved), saved.unwrap_or(0))
}

fn number(ui: &mut impl Ui, title: &str, initial: i32, min: i32, max: i32) -> Result<Option<i32>> {
    let mut value = initial;
    // v7.8 ticket 24: Left/Right take bigger steps (a rumble length runs 100–2000 ms).
    let big = if max - min > 200 { 100 } else { 10 };
    loop {
        ui.draw(&format!(
            "{title}\nValue: {value}\nUp/Down: adjust | Left/Right: ±{big} | Enter: confirm | Esc: cancel"
        ))?;
        match ui.key()? {
            Some(Key::Up) => value = (value + 1).min(max),
            Some(Key::Down) => value = (value - 1).max(min),
            Some(Key::Right) => value = (value + big).min(max),
            Some(Key::Left) => value = (value - big).max(min),
            Some(Key::Enter) => return Ok(Some(value)),
            Some(Key::Escape) => return Ok(None),
            _ => {}
        }
    }
}

fn select_keys(ui: &mut impl Ui, saved: &[String]) -> Result<Option<Vec<String>>> {
    // Each group's rows are (shown, keys sent); a group may say what it leaves out.
    let mut groups = mappings::key_groups()
        .into_iter()
        .map(|(name, keys)| {
            let rows = keys.into_iter().map(|k| (k.clone(), k)).collect::<Vec<_>>();
            (name.to_owned(), rows, None)
        })
        .collect::<Vec<(String, Vec<(String, String)>, Option<String>)>>();
    // v7.9 ticket 12: Letters show what they type (a–z), then the uppercase ones (Shift+
    // letter); Numbers add the Shift+number symbols the layout GNOME reports really types
    // (read through the runner, never guessed). The group list itself stays as it was.
    let letters = &mut groups[1];
    letters.0 = "Letters (a–z, then A–Z)".into();
    for row in &mut letters.1 {
        row.0 = row.0.to_lowercase();
    }
    letters
        .1
        .extend(('A'..='Z').map(|c| (format!("{c} (Shift+{c})"), format!("Shift+{c}"))));
    let layout = ui
        .run(&passwords::LAYOUT)
        .ok()
        .and_then(|out| mappings::xkb_layout(&out));
    let (symbols, left_out) = mappings::symbol_keys(layout.as_deref());
    let numbers = &mut groups[2];
    numbers.0 = format!(
        "Numbers, then Shift+number symbols ({} layout)",
        layout.as_deref().unwrap_or("unknown")
    );
    numbers.1.extend(symbols);
    numbers.2 = left_out;
    let mut selected = saved.to_vec();
    loop {
        let mut menu: Vec<_> = groups.iter().map(|(name, _, _)| name.clone()).collect();
        menu.push("Done selecting".into());
        let Some(group) = choose(ui, &format!("Shortcut: {}", selected.join("+")), &menu)? else {
            return Ok(None);
        };
        if group == groups.len() {
            if selected.is_empty() {
                continue;
            }
            // An uppercase letter or symbol is Shift plus a key: Shift counts once.
            let mut keys = Vec::new();
            for key in selected.iter().flat_map(|k| k.split('+')) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            return Ok(Some(mappings::parse_shortcut(&keys.join("+"))?));
        }
        let (name, keys, note) = &groups[group];
        let note = note.as_ref().map_or(String::new(), |n| format!("\n{n}"));
        let mut cursor: usize = 0;
        loop {
            let visible = ui.height().saturating_sub(12).max(3);
            let first = cursor.saturating_sub(visible - 1);
            let rows = keys
                .iter()
                .enumerate()
                .skip(first)
                .take(visible)
                .map(|(i, (shown, k))| {
                    format!(
                        "{} [{}] {shown}{}",
                        if i == cursor { ">" } else { " " },
                        if selected.contains(k) { "x" } else { " " },
                        if saved.contains(k) { " (saved)" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            ui.draw(&format!(
                "{name} | Shortcut: {}\nSpace: toggle | Enter: return to groups{note}\n{rows}",
                selected.join("+")
            ))?;
            match ui.key()? {
                Some(Key::Up) => cursor = (cursor + keys.len() - 1) % keys.len(),
                Some(Key::Down) => cursor = (cursor + 1) % keys.len(),
                Some(Key::Space) => {
                    let key = &keys[cursor].1;
                    if selected.contains(key) {
                        selected.retain(|k| k != key);
                    } else {
                        selected.push(key.clone());
                    }
                }
                Some(Key::Enter | Key::Escape) => break,
                _ => {}
            }
        }
    }
}

enum ShortcutInput {
    Selected(Vec<String>),
    Recorded(Vec<crate::actions::Step>),
}

fn shortcut_chords(steps: &[crate::actions::Step]) -> String {
    steps
        .iter()
        .filter_map(|step| match step {
            crate::actions::Step::Keys(keys) => Some(keys.join("+")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn draw_recording(ui: &mut impl Screen, steps: &[crate::actions::Step]) -> Result<()> {
    const INSTRUCTIONS: &str = "Release all keys, then type. Stop after 2 seconds of quiet or press Enter twice.\nPhysical shortcuts also reach the desktop. Escape is recordable. Ctrl+C quits (use Select keys for it).\nCapture closes before Use / Record again / Back.";
    let width = ui.width().saturating_sub(5);
    let preview = if steps.is_empty() {
        "Waiting for keys…".into()
    } else {
        shortcut_chords(steps)
    };
    let rows = crate::screen::wrap(&preview, width);
    let available = ui
        .height()
        .saturating_sub(DETAILS_CHROME_ROWS + 2 + crate::screen::wrap(INSTRUCTIONS, width).len())
        .max(1);
    let first = rows.len().saturating_sub(available);
    let earlier = if first == 0 { "" } else { "…\n" };
    ui.draw(&format!(
        "Recording\n{earlier}{}\n{INSTRUCTIONS}",
        rows[first..].join("\n")
    ))
}

fn shortcut(ui: &mut impl Ui, saved: &[String]) -> Result<Option<ShortcutInput>> {
    let saved_line = if saved.is_empty() {
        String::new()
    } else {
        format!("\nSaved: {}  [x] (saved)", saved.join("+"))
    };
    loop {
        match choose(
            ui,
            &format!("Shortcut input{saved_line}"),
            &strings(&["Select keys", "Record shortcut", "Back"]),
        )? {
            Some(0) => {
                if let Some(keys) = select_keys(ui, saved)? {
                    return Ok(Some(ShortcutInput::Selected(keys)));
                }
            }
            Some(1) => loop {
                let steps = match ui.record() {
                    Ok(steps) => steps,
                    Err(error) => {
                        choose(
                            ui,
                            &format!(
                                "Capture failed: {error}\nMapping unchanged; Select keys remains available."
                            ),
                            &strings(&["Back"]),
                        )?;
                        break;
                    }
                };
                let captured = shortcut_chords(&steps);
                match question(
                    ui,
                    &format!("Captured: {captured}{saved_line}"),
                    &strings(&["Use", "Record again", "Back"]),
                )? {
                    Some(0) => return Ok(Some(ShortcutInput::Recorded(steps))),
                    Some(1) => continue,
                    _ => break,
                }
            },
            _ => return Ok(None),
        }
    }
}

fn shortcut_mapping(
    ui: &mut impl Ui,
    pad: Control,
    input: mappings::Input,
    saved: Option<&Mapping>,
) -> Result<Option<Mapping>> {
    use crate::actions::{Action, Step};
    let saved_behavior = saved.and_then(|m| match m.behavior {
        mappings::Behavior::Hold => Some(0),
        mappings::Behavior::Toggle => Some(1),
        mappings::Behavior::Tap => Some(2),
        _ => None,
    });
    loop {
        let keys = match shortcut(ui, saved.map_or(&[], |m| &m.keys))? {
            Some(ShortcutInput::Selected(keys)) => keys,
            Some(ShortcutInput::Recorded(steps)) if input.press() => {
                return Mapping::new_action(pad, input, Action::Sequence(steps))
                    .map(Some)
                    .map_err(stage(Stage::Validation));
            }
            Some(ShortcutInput::Recorded(steps)) => match steps.as_slice() {
                [Step::Keys(keys)] => keys.clone(),
                _ => {
                    choose(
                        ui,
                        "Knobs and joysticks can use one chord. Assign a recording with multiple chords to a pad, button or piano key.",
                        &strings(&["Back"]),
                    )?;
                    continue;
                }
            },
            None => return Ok(None),
        };
        let behavior = match input {
            _ if crate::gamepad::is_layer_key(pad, &ui.layer_buttons()) => "tap",
            mappings::Input::Knob { .. } | mappings::Input::RelativeKnob { .. } => "pulse",
            mappings::Input::Joystick { .. } => "hold",
            _ => match choose_saved(
                ui,
                "Activation behavior",
                strings(&[
                    "hold",
                    "toggle",
                    "one tap (once per press, never repeats)",
                    "Back",
                ]),
                saved_behavior,
            )? {
                Some(row @ 0..=2) => ["hold", "toggle", "tap"][row],
                _ => continue,
            },
        };
        return Mapping::new(pad, &keys.join("+"), behavior)
            .map(Some)
            .map_err(stage(Stage::Validation));
    }
}

fn feedback_menu(
    ui: &mut impl Ui,
    initial: crate::feedback::Feedback,
    saved: bool,
    idle: bool,
) -> Result<Option<crate::feedback::Feedback>> {
    use crate::feedback::{Feedback, Octave};
    let mut feedback = initial;
    // Marks always show the saved value; the cursor follows the working value.
    let mark = |index: usize| saved.then_some(index);
    let mut cursor = if feedback.octave.is_some() {
        1
    } else if feedback.tempo.is_some() {
        2
    } else if feedback.arp.is_some() {
        3
    } else {
        0
    };
    loop {
        let title = format!(
            "{}: {feedback}",
            if idle {
                "Idle feedback (tempo stored if arpeggiator Off)"
            } else {
                "Optional hardware feedback"
            }
        );
        let items = strings(&[
            "No hardware feedback",
            "Octave",
            "Tempo",
            "Arpeggiator",
            "Done",
            "Cancel",
        ]);
        let items = mark_saved(items, mark(0).filter(|_| !initial.enabled()));
        let Some(choice) = choose_at(ui, &title, &items, cursor)? else {
            return Ok(None);
        };
        cursor = choice;
        match choice {
            0 => return Ok(Some(Feedback::default())),
            1 => {
                let modes = if idle {
                    strings(&["Unchanged", "Absolute octave"])
                } else {
                    strings(&[
                        "Unchanged",
                        "Absolute octave",
                        "Offset from session baseline (not accumulated)",
                    ])
                };
                let index = |octave| match octave {
                    None => 0,
                    Some(Octave::Absolute(_)) => 1,
                    Some(Octave::Offset(_)) => 2,
                };
                let modes = mark_saved(modes, mark(index(initial.octave)));
                match choose_at(ui, "Octave mode", &modes, index(feedback.octave))? {
                    Some(0) => feedback.octave = None,
                    Some(mode) => {
                        let current = match feedback.octave {
                            Some(Octave::Absolute(n) | Octave::Offset(n)) => n,
                            None => 0,
                        };
                        if let Some(n) = number(ui, "Octave -4..+4", current as i32, -4, 4)? {
                            feedback.octave = Some(if mode == 1 {
                                Octave::Absolute(n as i8)
                            } else {
                                Octave::Offset(n as i8)
                            });
                        }
                    }
                    None => {}
                }
            }
            2 => match choose_at(
                ui,
                "Tempo",
                &mark_saved(
                    strings(&["Unchanged", "Set BPM (enables arpeggiator)"]),
                    mark(usize::from(initial.tempo.is_some())),
                ),
                usize::from(feedback.tempo.is_some()),
            )? {
                Some(0) => feedback.tempo = None,
                Some(1) => {
                    if let Some(bpm) = number(
                        ui,
                        "Tempo BPM 1..300",
                        feedback.tempo.unwrap_or(120) as i32,
                        1,
                        300,
                    )? {
                        feedback.tempo = Some(bpm as u16);
                        feedback.arp = Some(true);
                    }
                }
                _ => {}
            },
            3 => {
                let index = |arp: Option<bool>| arp.map(|on| usize::from(on) + 1).unwrap_or(0);
                while let Some(choice) = choose_at(
                    ui,
                    "Arpeggiator",
                    &mark_saved(
                        strings(&["Unchanged", "Off", "On"]),
                        mark(index(initial.arp)),
                    ),
                    index(feedback.arp),
                )? {
                    if !idle && choice == 1 && feedback.tempo.is_some() {
                        choose(
                            ui,
                            "Tempo blinking requires arpeggiator On. Remove tempo first to select Off.",
                            &strings(&["Back"]),
                        )?;
                        continue;
                    }
                    feedback.arp = match choice {
                        0 => None,
                        1 => Some(false),
                        _ => Some(true),
                    };
                    break;
                }
            }
            4 => return Ok(Some(feedback)),
            _ => return Ok(None),
        }
    }
}

fn relative_source(samples: &[[u8; 3]]) -> Result<(u8, u8)> {
    let mut source = None;
    for [status, cc, _] in samples {
        if status & 0xf0 != 0xb0 {
            continue;
        }
        let current = ((status & 15) + 1, *cc);
        if source.is_some_and(|old| old != current) {
            return Err("multiple CC sources captured; retry moving only one knob".into());
        }
        source = Some(current);
    }
    source.ok_or_else(|| "no knob CC captured".into())
}

fn confirm_relative_ticks(samples: &[[u8; 3]], channel: u8, cc: u8) -> Result<()> {
    if relative_source(samples)? != (channel, cc)
        || samples.iter().any(|[status, id, raw]| {
            status & 0xf0 == 0xb0 && (*id != cc || *raw == 0 || *raw == 64)
        })
        || !samples
            .iter()
            .any(|[status, id, raw]| status & 0xf0 == 0xb0 && *id == cc && (1..=63).contains(raw))
        || !samples
            .iter()
            .any(|[status, id, raw]| status & 0xf0 == 0xb0 && *id == cc && (65..=127).contains(raw))
    {
        return Err("relative ticks not confirmed in both directions".into());
    }
    Ok(())
}

fn calibrate_motion(
    ui: &mut impl Ui,
    samples: Vec<[u8; 3]>,
    knob: bool,
) -> Result<Option<(Control, mappings::Input, String)>> {
    let mut sources: Vec<((crate::Message, u8, u8), Vec<u16>)> = Vec::new();
    for [status, id, raw] in samples {
        let (message, id, value) = match status & 0xf0 {
            0xb0 => (crate::Message::Cc, id, u16::from(raw)),
            0xe0 if !knob => (
                crate::Message::Bend,
                0,
                u16::from(id) | (u16::from(raw) << 7),
            ),
            _ => continue,
        };
        let identity = (message, (status & 15) + 1, id);
        match sources.iter_mut().find(|(source, _)| *source == identity) {
            Some((_, values)) => values.push(value),
            None => sources.push((identity, vec![value])),
        }
    }
    // Travel as a share of the message's full range, so CC and bend compare.
    let travel = |((message, _, _), values): &(_, Vec<u16>)| {
        let limit = if *message == crate::Message::Bend {
            16383.0
        } else {
            127.0
        };
        f64::from(values.iter().max().unwrap() - values.iter().min().unwrap()) / limit
    };
    sources.sort_by(|a, b| travel(b).total_cmp(&travel(a)));
    // ponytail: a stick sweep wobbles the other axis; keep the dominant one when the rest moved
    // under a quarter as far. The user confirms the observed source and range next.
    if sources.len() > 1
        && travel(&sources[1]) > 0.0
        && travel(&sources[1]) * 4.0 >= travel(&sources[0])
    {
        return Err(
            "multiple sources observed; retry moving only one knob or joystick axis".into(),
        );
    }
    let ((message, channel, id), values) = sources
        .into_iter()
        .next()
        .ok_or("no supported motion messages captured")?;
    let min = *values.iter().min().unwrap();
    let max = *values.iter().max().unwrap();
    let center = *values.last().unwrap();
    if max - min < 3 {
        return Err("not enough movement observed; retry through full travel".into());
    }
    let control = Control {
        message,
        channel,
        id,
        direction: 1,
    };
    // v7.9 ticket 33: a control that only ever sent its lowest and highest values is offered
    // as a pedal (a sustain pedal): a button, pressed at 64 or above.
    if knob && message == crate::Message::Cc && values.iter().all(|v| *v == 0 || *v == 127) {
        match question(
            ui,
            &format!(
                "Observed CC{id} channel {channel}: only 0 and 127, its lowest and highest values, like a sustain pedal.\nA pedal is a button: pressed at 64 or above, released below. It takes any action a pad takes."
            ),
            &strings(&["Cancel", "Use it as a pedal", "It's a knob"]),
        )? {
            Some(1) => {
                let label = format!("Pedal (CC{id} channel {channel})");
                return Ok(Some((control, mappings::Input::Pedal, label)));
            }
            Some(2) => {}
            _ => return Ok(None),
        }
    }
    if knob {
        if !values.windows(2).any(|v| v[1] > v[0]) || !values.windows(2).any(|v| v[1] < v[0]) {
            return Err("observe both knob directions before saving".into());
        }
        if question(
            ui,
            &format!(
                "Observed CC{id} channel {channel}, values {min}..{max}.\nOnly non-wrapping ABSOLUTE knobs are supported.\nConfirm values track position and stop rather than wrap; relative encodings are unsupported."
            ),
            &strings(&[
                "Cancel / unsupported encoding",
                "Confirm absolute position, no wrap",
            ]),
        )? != Some(1)
        {
            return Ok(None);
        }
        let Some(direction) = choose(
            ui,
            "Observed value direction",
            &strings(&["Increasing values", "Decreasing values"]),
        )?
        else {
            return Ok(None);
        };
        let control = Control {
            direction: if direction == 0 { 1 } else { -1 },
            ..control
        };
        let Some(number) = number(ui, "Confirm physical knob number", 1, 1, 8)? else {
            return Ok(None);
        };
        return Ok(Some((
            control,
            mappings::Input::Knob { step: 4 },
            format!(
                "Knob {number} {}",
                if direction == 0 {
                    "increase"
                } else {
                    "decrease"
                }
            ),
        )));
    }
    if question(
        ui,
        &format!(
            "Observed {} channel {channel} id {id}: {min}..{max}, final {center}.\nConfirm BOTH endpoints were reached and the FINAL value is released neutral.\nAxes act independently: diagonals hold both mapped axes.\nA one-sided CC axis cannot distinguish physical Up from Down.",
            message.text()
        ),
        &strings(&[
            "Cancel / recalibrate",
            "Confirm endpoints, neutral, independent axes",
        ]),
    )? != Some(1)
    {
        return Ok(None);
    }
    let mut directions = Vec::new();
    if max - center >= 3 {
        directions.push(1);
    }
    if center - min >= 3 {
        directions.push(-1);
    }
    let choices = directions
        .iter()
        .map(|d| {
            if *d > 0 {
                "Increasing side".to_owned()
            } else {
                "Decreasing side".to_owned()
            }
        })
        .collect::<Vec<_>>();
    let Some(index) = choose(ui, "Select observed axis side", &choices)? else {
        return Ok(None);
    };
    let direction = directions[index];
    let reach = if direction > 0 {
        max - center
    } else {
        center - min
    };
    let Some(deadzone) = number(
        ui,
        "Neutral region (native MIDI units)",
        i32::from((reach / 8).max(2)),
        2,
        i32::from(reach - 1),
    )?
    else {
        return Ok(None);
    };
    let Some(hysteresis) = number(
        ui,
        "Hysteresis (release closer to neutral than activation)",
        0,
        0,
        (deadzone - 1).min(i32::from(reach) - deadzone - 1),
    )?
    else {
        return Ok(None);
    };
    let labels = if center == min || center == max {
        strings(&["Joystick excursion (one-sided axis; directions share values)"])
    } else {
        strings(&[
            "Joystick Left",
            "Joystick Right",
            "Joystick Up",
            "Joystick Down",
        ])
    };
    let Some(label) = choose(
        ui,
        "Confirm physical direction for the selected value side",
        &labels,
    )?
    else {
        return Ok(None);
    };
    Ok(Some((
        Control {
            direction,
            ..control
        },
        mappings::Input::Joystick {
            center,
            min,
            max,
            deadzone: deadzone as u16,
            hysteresis: hysteresis as u16,
        },
        labels[label].clone(),
    )))
}

const FLOW_ROW: &str = "Start or repair Wispr Flow";
/// v7.9 ticket 25: Launch application's Open VibeConsole row.
const OPEN_ROW: &str = "Open VibeConsole (the terminal session, from the login service)";

fn application_rows(ui: &impl Ui) -> Result<(Vec<(String, String)>, Vec<&'static str>)> {
    use crate::actions::{AGENT_APPS, agent_app, desktop_id};
    let installed = ui.applications()?;
    let mut apps = Vec::new();
    let mut missing = Vec::new();
    for agent in AGENT_APPS {
        match installed.iter().find(|(_, p)| agent_app(p) == Some(agent)) {
            Some(app) => apps.push(app.clone()),
            None => missing.push(agent),
        }
    }
    let agents = apps.len();
    apps.extend(
        installed
            .into_iter()
            .filter(|(_, p)| agent_app(p).is_none()),
    );
    for (i, (name, path)) in apps.iter_mut().enumerate() {
        let id = desktop_id(path).unwrap_or_else(|| {
            Path::new(path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let agent = if i < agents { "Agent app: " } else { "" };
        *name = format!("{agent}{name} | {id}");
    }
    Ok((apps, missing))
}

fn music_rows() -> Vec<String> {
    let mut rows = strings(&[
        "Output volume up",
        "Output volume down",
        "Output mute",
        "Microphone mute",
    ]);
    rows.extend(
        crate::actions::Media::ALL
            .iter()
            .map(|m| m.label().to_string()),
    );
    rows.push("Use sound combo".into()); // v7.8 ticket 25: row COMBO_ROW
    rows
}
/// v7.8 ticket 25: Music & Sound's "Use sound combo" row: after volume, mutes and media keys.
const COMBO_ROW: usize = 4 + crate::actions::Media::ALL.len();

/// A launcher pad's second press, in menu order (v7.9 ticket 77: `mind_map()` reads it too).
const SECOND_PRESS: [&str; 3] = [
    "Minimize; hold 1 second to quit (when a window is open, not minimized)",
    "Minimize",
    "Close",
];

/// `second_press`: a launcher pad also chooses minimize or close.
fn action_menu(
    ui: &mut impl Ui,
    family: usize,
    input: mappings::Input,
    saved: Option<&crate::actions::Action>,
    second_press: bool,
    stars: Option<&Path>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::Action;
    if matches!(input, mappings::Input::Joystick { .. })
        || (family == 1
            && matches!(
                input,
                mappings::Input::Knob { .. } | mappings::Input::RelativeKnob { .. }
            ))
    {
        return Err("launch actions require a pad/piano press; joystick actions remain keyboard holds; knobs support audio steps".into());
    }
    if family == 1 {
        // v7 ticket 48: Orca, T3 Code and herdr first, each shown once (the entry that
        // launches); one that isn't installed says so.
        let (apps, missing) = application_rows(ui)?;
        let rows: Vec<_> = apps
            .iter()
            .map(|(label, _)| (label.clone(), label.clone()))
            .chain(
                missing
                    .iter()
                    .map(|a| (format!("Agent app: {a} (not installed)"), String::new())),
            )
            .chain([
                (FLOW_ROW.into(), FLOW_ROW.into()),
                (OPEN_ROW.into(), OPEN_ROW.into()),
            ])
            .collect();
        let saved_action = saved;
        let saved = match saved {
            Some(Action::Application(path) | Action::AppToggle { path, .. }) => {
                apps.iter().position(|(_, p)| p == path)
            }
            Some(Action::Flow) => Some(apps.len() + missing.len()),
            Some(Action::OpenVibeConsole) => Some(apps.len() + missing.len() + 1),
            _ => None,
        };
        loop {
            let Some(i) = family_rows(
                ui,
                stars,
                1,
                "Installed visible applications (one native launch request per press)",
                rows.clone(),
                saved,
            )?
            else {
                return Ok(None);
            };
            if let Some(agent) = i.checked_sub(apps.len()).and_then(|m| missing.get(m)) {
                not_saved(ui, &format!("validation: {agent} not installed"))?;
                continue;
            }
            if i == apps.len() + missing.len() {
                return Ok(Some(Action::Flow));
            }
            if i == apps.len() + missing.len() + 1 {
                return Ok(Some(Action::OpenVibeConsole));
            }
            let path = apps[i].1.clone();
            if !second_press {
                return Ok(Some(Action::Application(path)));
            }
            // v7.8 ticket 21: hold-to-quit first (where a new assignment starts), then Minimize,
            // then Close; a saved assignment opens on its own choice.
            let saved_choice = match saved_action {
                Some(Action::AppToggleQuit(_)) => Some(0),
                Some(Action::AppToggle { close, .. }) => Some(1 + usize::from(*close)),
                _ => None,
            };
            let Some(choice @ 0..=2) = choose_saved(
                ui,
                "Second press while the app is focused (needs the VibeConsole window extension; see README)",
                strings(&[&SECOND_PRESS[..], &["Back"]].concat()),
                saved_choice,
            )?
            else {
                continue;
            };
            if choice == 0 {
                return Ok(Some(Action::AppToggleQuit(path)));
            }
            return Ok(Some(Action::AppToggle {
                path,
                close: choice == 2,
            }));
        }
    }
    use crate::actions::Media;
    let saved_combo = match saved {
        Some(Action::SoundCombo(name)) => Some(name.clone()),
        _ => None,
    };
    let (saved, saved_step) = match saved {
        Some(Action::Volume { up, step }) => (Some(usize::from(!up)), Some(*step)),
        Some(Action::OutputMute) => (Some(2), None),
        Some(Action::MicrophoneMute) => (Some(3), None),
        Some(Action::Media(m)) => (Media::ALL.iter().position(|x| x == m).map(|i| i + 4), None),
        Some(Action::SoundCombo(_)) => (Some(COMBO_ROW), None),
        _ => (None, None),
    };
    // v7.8 ticket 10: Music & Sound: wpctl's volume and mute, then the media keys.
    loop {
        let Some(i) = family_list(
            ui,
            stars,
            2,
            "Music & Sound. Volume and mute act on the default device (wpctl, in your desktop session).
    Media keys go to the player that is playing; with none, nothing happens.",
            music_rows(),
            saved,
        )?
        else {
            return Ok(None);
        };
        if let Some(media) = i.checked_sub(4).and_then(|m| Media::ALL.get(m)) {
            return Ok(Some(Action::Media(*media)));
        }
        if i == COMBO_ROW {
            // v7.8 ticket 25: one of the combos saved in 8 System › Sound combos.
            let config =
                mappings::load_config(stars.ok_or("Music & Sound: sound combos need the config")?)?;
            let names = (config.sound_combos.iter())
                .map(|c| c.name.clone())
                .collect::<Vec<_>>();
            if names.is_empty() {
                not_saved(
                    ui,
                    &"no sound combos yet: make one in 8 System › Sound combos",
                )?;
                continue;
            }
            let at = (saved_combo.as_ref()).and_then(|saved| names.iter().position(|n| n == saved));
            let Some(pick) = choose_saved(ui, "Which sound combo?", names.clone(), at)? else {
                continue;
            };
            return Ok(Some(Action::SoundCombo(names[pick].clone())));
        }
        if i < 2 {
            let Some(step) = number(
                ui,
                "Volume step (%) per activation; ordinary volume capped at 100%",
                saved_step.unwrap_or(5).into(),
                1,
                100,
            )?
            else {
                continue;
            };
            return Ok(Some(Action::Volume {
                up: i == 0,
                step: step as u8,
            }));
        } else {
            return Ok(Some(if i == 2 {
                Action::OutputMute
            } else {
                Action::MicrophoneMute
            }));
        }
    }
}

/// v7.8 ticket 14: the Browser family: which browser, then what (tab keys are sent only while
/// that browser is focused), or a URL to open in it.
fn browser_rows() -> Vec<String> {
    let mut names = crate::actions::Browser::ALL
        .map(|b| b.name().to_string())
        .to_vec();
    names.push("Playwright (codegen for a URL, saved scripts)".into());
    names
}

fn browser_action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::{Action, Browser, BrowserDo};
    let (saved_browser, saved_what) = match saved {
        Some(Action::Browser { browser, what }) => (Some(*browser), Some(what.clone())),
        _ => (None, None),
    };
    let at = match saved {
        Some(Action::Playwright(_)) => Some(Browser::ALL.len()),
        _ => saved_browser.and_then(|b| Browser::ALL.iter().position(|x| *x == b)),
    };
    let Some(b) = family_list(ui, Some(path), 18, "Which browser?", browser_rows(), at)? else {
        return Ok(None);
    };
    let Some(&browser) = Browser::ALL.get(b) else {
        return playwright_action(ui, path, saved);
    };
    let mut whats = vec![
        BrowserDo::NewTab,
        BrowserDo::ReopenTab,
        BrowserDo::NextTab,
        BrowserDo::PreviousTab,
    ];
    if browser.keys(&BrowserDo::SearchTabs).is_some() {
        whats.push(BrowserDo::SearchTabs);
    }
    let mut rows = whats.iter().map(BrowserDo::label).collect::<Vec<_>>();
    rows.push("Open a URL…".into());
    let at = match &saved_what {
        Some(BrowserDo::OpenUrl(_)) => Some(rows.len() - 1),
        Some(w) => whats.iter().position(|x| x == w),
        None => None,
    };
    let title = format!(
        "{}: tab keys go to it only while it is focused",
        browser.name()
    );
    let Some(row) = choose_saved(ui, &title, rows, at)? else {
        return Ok(None);
    };
    if let Some(what) = whats.get(row) {
        return Ok(Some(Action::Browser {
            browser,
            what: what.clone(),
        }));
    }
    let old = match &saved_what {
        Some(BrowserDo::OpenUrl(url)) => url.clone(),
        _ => "https://".into(),
    };
    let Some(url) = text_entry(ui, "URL to open (http or https)", &old)? else {
        return Ok(None);
    };
    if !crate::actions::web_url(url.trim()) {
        return Err("validation: a URL must start with http:// or https:// and be one line".into());
    }
    Ok(Some(Action::Browser {
        browser,
        what: BrowserDo::OpenUrl(url.trim().into()),
    }))
}

/// v7.8 ticket 15: Playwright codegen for a URL, or one of the saved scripts in the
/// Playwright folder beside the config (`<name>.spec.ts`).
fn playwright_action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::{Action, Playwright};
    let saved = match saved {
        Some(Action::Playwright(p)) => Some(p.clone()),
        _ => None,
    };
    let rows = strings(&[
        "Codegen: record a new script for a URL…",
        "Run a saved script…",
    ]);
    let at = saved
        .as_ref()
        .map(|p| usize::from(matches!(p, Playwright::Script(_))));
    let Some(row) = choose_saved(
        ui,
        "Playwright (runs in the visible vibe terminal)",
        rows,
        at,
    )?
    else {
        return Ok(None);
    };
    if row == 0 {
        let old = match &saved {
            Some(Playwright::Codegen(url)) => url.clone(),
            _ => "https://".into(),
        };
        let Some(url) = text_entry(ui, "URL to record (http or https)", &old)? else {
            return Ok(None);
        };
        if !crate::actions::web_url(url.trim()) {
            return Err(
                "validation: a URL must start with http:// or https:// and be one line".into(),
            );
        }
        return Ok(Some(Action::Playwright(Playwright::Codegen(
            url.trim().into(),
        ))));
    }
    let folder = crate::actions::prompts_dir_for(path)?
        .parent()
        .ok_or("file I/O: configuration directory missing")?
        .join("playwright");
    let names = crate::actions::playwright_scripts(&folder);
    if names.is_empty() {
        return Err(format!(
            "validation: no saved Playwright scripts in {} (each is <name>.spec.ts)",
            folder.display()
        )
        .into());
    }
    let at = match &saved {
        Some(Playwright::Script(n)) => names.iter().position(|x| x == n),
        _ => None,
    };
    Ok(
        choose_saved(ui, "Run which saved script?", names.clone(), at)?
            .map(|i| Action::Playwright(Playwright::Script(names[i].clone()))),
    )
}

use crate::actions::UPDATES;
/// v7.8 ticket 13: `bluetoothctl devices Paired` lines (`Device <address> <name>`) as
/// (address, name); anything else is skipped, and only well-formed addresses are kept.
fn paired_devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.trim().splitn(3, ' ');
            (parts.next() == Some("Device")).then_some(())?;
            let address = parts.next()?.to_uppercase();
            let name = parts.next().unwrap_or("").trim();
            crate::actions::bluetooth_address(&address)
                .then(|| (address, name.chars().filter(|c| !c.is_control()).collect()))
        })
        .collect()
}
fn fedora_rows() -> (Vec<crate::actions::System>, Vec<String>) {
    use crate::actions::System;
    let fixed = System::FIXED
        .into_iter()
        .chain([System::EmptyTrash])
        .collect::<Vec<_>>();
    let mut rows = UPDATES
        .iter()
        .map(|(_, label)| label.to_string())
        .collect::<Vec<_>>();
    rows.extend(fixed.iter().map(System::label));
    rows.push("Open a GNOME Settings panel…".into());
    // v7.8 ticket 13: paired Bluetooth devices (VibeConsole never pairs), and the controller.
    rows.extend(strings(&[
        "Connect a paired Bluetooth device…",
        "Disconnect a paired Bluetooth device…",
        "Turn off Xbox controller (Bluetooth disconnect, hold 1 second)",
    ]));
    (fixed, rows)
}

/// v7.8 ticket 12: the Fedora System family starts with the updates and fixed actions.
fn fedora_system(
    ui: &mut impl Ui,
    saved: Option<&crate::actions::Action>,
    stars: Option<&Path>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::{Action, SETTINGS_PANELS, System};
    let (fixed, rows) = fedora_rows();
    let panel_row = UPDATES.len() + fixed.len();
    let at = match saved {
        Some(Action::Command { line, .. }) => UPDATES.iter().position(|(l, _)| l == line),
        Some(Action::System(System::Settings(_))) => Some(panel_row),
        Some(Action::System(System::BluetoothDevice { connect, .. })) => {
            Some(panel_row + if *connect { 1 } else { 2 })
        }
        Some(Action::System(System::ControllerOff)) => Some(panel_row + 3),
        Some(Action::System(s)) => fixed.iter().position(|f| f == s).map(|i| i + UPDATES.len()),
        _ => None,
    };
    let Some(row) = family_list(
        ui,
        stars,
        17,
        "Fedora System. Each runs one fixed command; updates, suspend, shut down, restart and log out fire after a one-second hold, and the last three then ask GNOME to confirm.",
        rows,
        at,
    )?
    else {
        return Ok(None);
    };
    if let Some((line, _)) = UPDATES.get(row) {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        return Ok(Some(Action::Command {
            window: "command".into(),
            dir: home,
            line: (*line).into(),
        }));
    }
    if let Some(system) = fixed.get(row - UPDATES.len()) {
        return Ok(Some(Action::System(system.clone())));
    }
    if row == panel_row + 3 {
        return Ok(Some(Action::System(System::ControllerOff)));
    }
    if row > panel_row {
        let connect = row == panel_row + 1;
        let paired = ui.paired_bluetooth()?;
        if paired.is_empty() {
            return Err(
                "validation: no paired Bluetooth devices; pair one in GNOME Settings first".into(),
            );
        }
        let names = paired
            .iter()
            .map(|(a, n)| format!("{n} ({a})"))
            .collect::<Vec<_>>();
        let verb = if connect { "Connect" } else { "Disconnect" };
        return Ok(
            choose(ui, &format!("{verb} which paired device?"), &names)?.map(|i| {
                let address = paired[i].0.clone();
                Action::System(System::BluetoothDevice { address, connect })
            }),
        );
    }
    let panels = SETTINGS_PANELS.map(String::from).to_vec();
    let at = match saved {
        Some(Action::System(System::Settings(p))) => SETTINGS_PANELS.iter().position(|x| x == p),
        _ => None,
    };
    Ok(choose_saved(ui, "GNOME Settings panel", panels, at)?
        .map(|i| Action::System(System::Settings(SETTINGS_PANELS[i].into()))))
}

/// v7.9 ticket 189: the INVALID and RISKY marks the saved list shows after an action.
fn action_marks(mapping: &Mapping, agents: Option<&[mappings::Agent]>) -> String {
    let invalid = match &mapping.action {
        crate::actions::Action::Prompt {
            target: crate::actions::Target::Agent(agent),
            ..
        } => agents.is_some_and(|all| !all.iter().any(|a| &a.name == agent)),
        _ => false,
    };
    format!(
        "{}{}",
        if invalid {
            " [INVALID: agent removed]"
        } else {
            ""
        },
        if mapping.risky {
            " | RISKY: hold 1 s"
        } else {
            ""
        },
    )
}

/// v7.7 ticket 243: `agents` are the saved agents the caller already has (None: unknown,
/// so nothing is marked); a label never reads a file itself.
fn mapping_label(
    mapping: &Mapping,
    program: Option<&(crate::mappings::Context, crate::feedback::Payload)>,
    agents: Option<&[mappings::Agent]>,
) -> String {
    // v7.9 ticket 193: the marks lead, so a narrow pane cuts the label, never the mark.
    let marks = action_marks(mapping, agents);
    let marks = marks.trim_start_matches(' ').trim_start_matches("| ");
    format!(
        "{}{}{} | {} | {} | {}{} | {} | Feedback: {}",
        marks,
        if marks.is_empty() { "" } else { " | " },
        mappings::program_label(mapping.context),
        mapping.name(program),
        mapping.input_description(),
        mapping.action_label(),
        if mapping.status {
            " | Status feedback"
        } else {
            ""
        },
        mapping.behavior,
        mapping.feedback
    )
}

// Save first, then replace the session copy: a failed write changes neither one.
fn commit(
    path: &Path,
    current: &mut Vec<Mapping>,
    pad: Control,
    context: mappings::Context,
    replacement: Option<Mapping>,
    profile: Option<&str>,
) -> Result<()> {
    commit_all(path, current, vec![(pad, context, replacement)], profile)
}

/// `commit` for several controls in one atomic save (v7.8 ticket 20: a move).
fn commit_all(
    path: &Path,
    current: &mut Vec<Mapping>,
    changes: Vec<(Control, mappings::Context, Option<Mapping>)>,
    profile: Option<&str>,
) -> Result<()> {
    // v7.9 ticket 81: from the saved file, not `current`, so a save made meanwhile (pads held
    // because a saved sequence they run gained a held step) is kept.
    let mut next = match profile {
        Some(name) => {
            (mappings::load_config(path)?.profiles.into_iter())
                .find(|p| p.name == name)
                .ok_or("validation: this profile no longer exists")?
                .mappings
        }
        None => mappings::load(path)?,
    };
    let latest = next.iter().filter_map(|mapping| mapping.saved_at_ms).max();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|age| u64::try_from(age.as_millis()).ok())
        .unwrap_or_default();
    let saved_at = latest.map_or(now, |last| now.max(last.saturating_add(1)));
    for (pad, context, replacement) in changes {
        next.retain(|mapping| mapping.context != context || mapping.control != pad);
        if let Some(mapping) = &replacement
            && matches!(
                mapping.input,
                mappings::Input::Knob { .. }
                    | mappings::Input::RelativeKnob { .. }
                    | mappings::Input::Joystick { .. }
            )
        {
            for other in &mut next {
                if other.context == context
                    && other.control.message == pad.message
                    && other.control.channel == pad.channel
                    && other.control.id == pad.id
                {
                    other.input = mapping.input;
                }
            }
        }
        next.extend(replacement.map(|mut mapping| {
            mapping.saved_at_ms = Some(saved_at);
            mapping
        }));
    }
    next.sort_by_key(|mapping| (mapping.context, mapping.control));
    match profile {
        // v7 ticket 12: a profile's overrides are saved into that profile.
        Some(name) => {
            let mut config = mappings::load_config(path)?;
            config
                .profiles
                .iter_mut()
                .find(|p| p.name == name)
                .ok_or("validation: this profile no longer exists")?
                .mappings = next.clone();
            mappings::save_config(path, &config)?;
        }
        None => mappings::save(path, &next)?,
    }
    *current = next;
    Ok(())
}

fn configure_choice(ui: &mut impl Ui) -> Result<Option<usize>> {
    let labels = [
        "Learn a pad",
        "Learn a piano key",
        "Learn a knob",
        "Learn joystick",
        "Learn an Xbox button",
        "Edit saved assignment",
        "Remove saved assignment",
        "Finish",
        "Learn a key on your keyboard",
        "Add a numpad or button device",
        "Learn a numpad or button key",
    ];
    let added = ui.button_devices_added();
    let count = if added {
        labels.len()
    } else {
        labels.len() - 1
    };
    let mut cursor: usize = 0;
    loop {
        let width = ui.width().saturating_sub(5);
        let item = |index| {
            format!(
                "{} {}",
                if index == cursor { ">" } else { " " },
                labels[index]
            )
        };
        let mut rows = vec!["Configure controls".to_string()];
        if ui.height() < 21 {
            let visible = ui.height().saturating_sub(10).max(1);
            if cursor == 0 && visible < count {
                rows[0].push_str(" · ↑ keyboard, numpad");
            }
            let first = cursor.saturating_sub(visible - 1);
            rows.extend((first..count).take(visible).map(item));
        } else if width >= 66 {
            let left = (width - 3) / 2;
            let right = width - left - 3;
            let border = |size| "─".repeat(size - 2);
            if ui.height() >= 22 {
                rows.push(String::new());
            }
            rows.push(format!("╭{}╮   ╭{}╮", border(left), border(right)));
            // v7 ticket 109: the MIDI keyboard and the Xbox controller each have their own pane.
            for (a, b) in [
                ("MIDI keyboard".into(), "Saved assignments".into()),
                (item(0), item(5)),
                (item(1), item(6)),
                (item(2), "── Your keyboard ──".into()),
                (item(3), item(8)),
                ("── Xbox controller ──".into(), String::new()),
                (item(4), String::new()),
                if added {
                    (item(10), item(9))
                } else {
                    (item(9), String::new())
                },
            ] {
                rows.push(format!(
                    "│{}│   │{}│",
                    crate::screen::fit(&format!(" {a}"), left - 2),
                    crate::screen::fit(&format!(" {b}"), right - 2)
                ));
            }
            rows.push(format!("╰{}╯   ╰{}╯", border(left), border(right)));
        } else {
            if ui.height() >= 23 + usize::from(added) {
                rows.push("MIDI keyboard".into());
            }
            rows.extend((0..4).map(item));
            if ui.height() >= 21 + usize::from(added) {
                rows.push("─ Xbox controller ─".into());
            }
            rows.push(item(4));
            rows.extend((8..count).map(item));
            if ui.height() >= 22 + usize::from(added) {
                rows.push("─ Saved assignments ─".into());
            }
            rows.extend((5..7).map(item));
        }
        if ui.height() >= 21 {
            rows.resize(ui.height().saturating_sub(10), String::new());
            let finish = item(7);
            rows.push(format!(
                "{}{}",
                " ".repeat(width.saturating_sub(finish.len()) / 2),
                finish
            ));
        }
        rows.push("Tab / Left / Right: switch pane".into());
        ui.draw(&rows.join("\n"))?;
        match ui.key()? {
            Some(Key::Up) => cursor = (cursor + count - 1) % count,
            Some(Key::Down) => cursor = (cursor + 1) % count,
            Some(Key::Tab) => {
                cursor = if cursor < 5 || cursor == count - 1 {
                    5
                } else if cursor < 7 {
                    7
                } else {
                    0
                }
            }
            Some(Key::Left) => cursor = if cursor == 6 { 1 } else { 0 },
            Some(Key::Right) => cursor = if cursor == 1 { 6 } else { 5 },
            Some(Key::Enter) => return Ok(Some(cursor)),
            Some(Key::Escape) => return Ok(None),
            _ => {}
        }
    }
}

/// Prefixes an error with the stage it came from; one that names a stage keeps it (tickets
/// 173, 175; v7.9 ticket 206: any stage, the one rule core uses too).
use vibeconsole_core::{Stage, staged as stage};

/// v7.9 ticket 21: a Mermaid mind map of the tabs, devices and action families, built from
/// the lists above so it stays true (`docs/mind-map.md`; its test checks the file).
#[cfg(test)]
fn mind_map() -> String {
    use crate::actions::{Browser, System};
    let mut lines = vec![
        "# VibeConsole mind map".to_owned(),
        String::new(),
        "Generated from the terminal's own lists (tabs, devices, action families); a test \
         fails when they disagree. Rebuild: `VIBECONSOLE_WRITE_MAP=1 cargo test mind_map`; \
         the page: `python3 scripts/build-mind-map-page.py`."
            .to_owned(),
        String::new(),
        "```mermaid".to_owned(),
        "mindmap".to_owned(),
    ];
    let mut id = 0;
    let mut node = |depth: usize, text: &str| {
        id += 1;
        let text = text.replace(['"', '`'], "'");
        lines.push(format!("{}n{id}[\"`{text}`\"]", "  ".repeat(depth + 1)));
    };
    let short = |f: usize| FAMILIES[f].split(" (").next().unwrap_or(FAMILIES[f]);
    node(0, "VibeConsole");
    node(1, "Tabs");
    for (tab, rows) in TABS {
        node(2, tab);
        let mut rows: Vec<&str> = rows
            .iter()
            .filter(|(_, r)| r.is_some())
            .map(|(row, _)| *row)
            .collect();
        if tab == "0 AI" {
            rows.extend(ASK_SKILL_ROWS.iter().map(|(ask, _)| *ask));
        }
        if rows.is_empty() {
            rows.push(match tab {
                "4 Prompts" => "your saved prompts and prompt sequences",
                "6 Apps & profiles" => "your app profiles",
                "9 Insights" => "what you used most, from your usage counts",
                _ => "rows built when the tab opens",
            });
        }
        for row in rows {
            node(3, row);
        }
    }
    node(1, "Devices");
    let offered = |input| {
        families(input)
            .into_iter()
            .map(short)
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let knob = mappings::Input::Knob { step: 1 };
    let relative = mappings::Input::RelativeKnob { step: 1 };
    let joystick = mappings::Input::Joystick {
        center: 0,
        min: 0,
        max: 0,
        deadzone: 0,
        hysteresis: 0,
    };
    node(2, "Akai MPK mini");
    for (name, input) in [
        ("Pads", mappings::Input::Pad),
        ("Piano keys", mappings::Input::Piano),
        ("Knobs", knob),
        ("Relative knobs", relative),
        ("Joystick", joystick),
        ("Pedal (sustain)", mappings::Input::Pedal), // v7.9 ticket 33
    ] {
        node(3, name);
        node(4, &offered(input));
    }
    node(2, "Xbox controller");
    let mut buttons: Vec<_> = crate::gamepad::BUTTONS.iter().map(|(_, n)| *n).collect();
    buttons.push("Share"); // v7.9 ticket 18
    node(
        3,
        &format!("Buttons: {}; stick directions", buttons.join(", ")),
    );
    node(4, &offered(mappings::Input::Pad));
    node(1, "Action families");
    // v7.9 ticket 83: family 4 is merged into 12 and kept only so indexes stay.
    for (f, family) in FAMILIES.iter().enumerate().filter(|(f, _)| *f != 4) {
        node(2, family);
        if f == 1 {
            node(3, "An installed application; a pad's second press:");
            for choice in SECOND_PRESS {
                node(4, choice);
            }
        }
        let options: Vec<String> = match f {
            1 => strings(&[FLOW_ROW, OPEN_ROW]),
            2 => music_rows(),
            5 => strings(&STEP_KINDS),
            8 => orca_rows(),
            16 => mappings::MOUSE_KEYS
                .iter()
                .map(|(_, l)| (*l).to_owned())
                .collect(),
            17 => UPDATES
                .iter()
                .map(|(_, l)| l.split(':').next().unwrap_or(l).to_owned())
                .chain(System::FIXED.iter().map(System::label))
                .chain([format!(
                    "Settings panel ({} panels)",
                    crate::actions::SETTINGS_PANELS.len()
                )])
                .collect(),
            18 => Browser::ALL.iter().map(|b| b.name().to_owned()).collect(),
            _ => Vec::new(),
        };
        for option in options {
            node(3, &option);
        }
    }
    // v7.9: gaps, each found by calling the code (as the Whiteboard board of 29 Nov listed
    // them by reading it); a fixed gap fails the map test until the map is rebuilt.
    node(1, "Gaps");
    use crate::actions::{Action, Step};
    let command = |line: &str| Action::Command {
        window: "w".into(),
        dir: "/tmp".into(),
        line: line.into(),
    };
    let pad = crate::Control::from_note(10, 36).expect("a pad");
    let nested = {
        let mut config = mappings::Config {
            step_sequences: vec![(
                "off".into(),
                vec![Step::Do(Action::System(System::Suspend))],
            )],
            ..mappings::Config::default()
        };
        let run = Action::Sequence(vec![Step::Run("off".into())]);
        let mapping = mappings::Mapping::new_action(pad, mappings::Input::Pad, run);
        let held = mapping.as_ref().is_ok_and(|m| m.risky);
        config.mappings = mapping.into_iter().collect();
        !held && config.validate().is_ok()
    };
    let gaps = [
        (
            nested,
            "Sequence of steps: a step that runs a saved sequence holding Suspend fires on a plain press",
            "Mapping::new_action(Sequence[Run(off)]).risky is false and the config saves, with off = [Suspend]",
        ),
        (
            !Action::Sequence(vec![Step::Do(command("rm -r ~/old"))]).must_hold(),
            "Sequence of steps: a terminal command step doesn't make the sequence held",
            "must_hold(Sequence[Command]) is false",
        ),
        (
            !command("rm -r ~/old").must_hold(),
            "Run command in tmux: any command fires on a plain press; the 1 s hold is opt-in",
            "must_hold(Command) is false for anything but the two updates",
        ),
        (
            !System::EmptyTrash.risky(),
            "Fedora System: Empty trash fires on a plain press",
            "System::EmptyTrash.risky() is false",
        ),
        (
            !Action::AppToggle {
                path: "app.desktop".into(),
                close: true,
            }
            .must_hold(),
            "Launch application: the second press closes the app with no hold",
            "must_hold(AppToggle close) is false",
        ),
        (
            // v7.9 ticket 80: checked in Configure and before every write.
            crate::actions::value_path_allowed("/etc/vibeconsole-value", Path::new("/tmp")).is_ok(),
            "Value knob: may write a number into any absolute file",
            "value_path_allowed(/etc/…, home /tmp) is ok",
        ),
        (
            ![
                mappings::Input::Pad,
                mappings::Input::Piano,
                knob,
                relative,
                joystick,
            ]
            .into_iter()
            .any(|input| families(input).contains(&13)),
            "Favourites: listed as a family but never offered (the star row covers it)",
            "families(input) never holds 13",
        ),
    ];
    for (found, gap, check) in gaps {
        if found {
            node(2, gap);
            node(3, &format!("checked by: {check}"));
        }
    }
    lines.push("```".to_owned());
    lines.join("\n") + "\n"
}

fn configure(ui: &mut impl Ui, path: &Path, current: &mut Vec<Mapping>) -> Result<()> {
    configure_for(ui, path, current, None)
}

/// v7 ticket 116: a pad's prompt sequence: one of the saved ones (each pad keeps its own
/// position), or one built for this pad only.
fn sequence_for_pad(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    if config.sequences.is_empty() && JUMP.with(|jump| jump.borrow().is_none()) {
        return prompt_sequence_action(ui, path, saved);
    }
    let mut items = vec![("A sequence for this pad only".to_string(), String::new())];
    items.extend(config.sequences.iter().map(|(name, steps)| {
        (
            format!("Saved: {name} ({} steps)", steps.len()),
            format!("Saved: {name}"),
        )
    }));
    let current = match saved {
        Some(crate::actions::Action::SavedSequence(name)) => config
            .sequences
            .iter()
            .position(|(n, _)| n == name)
            .map(|i| i + 1),
        Some(crate::actions::Action::PromptSequence(_)) => Some(0),
        _ => None,
    };
    let Some(choice) = family_rows(ui, Some(path), 11, "Prompt sequence", items, current)? else {
        return Ok(None);
    };
    if choice == 0 {
        let own = saved.filter(|a| matches!(a, crate::actions::Action::PromptSequence(_)));
        return prompt_sequence_action(ui, path, own);
    }
    Ok(Some(crate::actions::Action::SavedSequence(
        config.sequences[choice - 1].0.clone(),
    )))
}

/// v7 ticket 116: Agents → Prompts → Prompt sequences: the saved sequences, by name. New and
/// Edit use the sequence editor; a rename follows every pad using it; a sequence a pad uses
/// can't be deleted (the pads are named).
fn saved_sequences_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let mut rows = config
            .sequences
            .iter()
            .map(|(name, steps)| format!("{name} ({} steps)", steps.len()))
            .collect::<Vec<_>>();
        rows.push("New sequence".into());
        let Some(index) = choose(ui, "Saved prompt sequences", &rows)? else {
            return Ok(());
        };
        sequence_choice(ui, path, index)?;
    }
}
/// One row of Saved prompt sequences (v7.7 ticket 152: also a row of 4 Prompts): sequence
/// `index`, then New sequence.
fn sequence_choice(ui: &mut impl Ui, path: &Path, index: usize) -> Result<()> {
    use crate::actions::{Action, Step};
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;

    let result: Result<()> = (|| {
        if index == config.sequences.len() {
            let Some(name) = text_entry(ui, "New sequence name (letters, digits, - and _)", "")?
            else {
                return Ok(());
            };
            if !mappings::simple_name(&name) || mappings::saved_sequence(&config, &name).is_some() {
                return Err(format!(
                    "validation: {name:?} is taken or not letters, digits, - and _"
                )
                .into());
            }
            let Some(Action::PromptSequence(steps)) = prompt_sequence_action(ui, path, None)?
            else {
                return Ok(());
            };
            config.sequences.push((name, steps));
            return mappings::save_config(path, &config);
        }
        let Some((name, _)) = config.sequences.get(index).cloned() else {
            return Err("file I/O: that sequence is gone; reopen Saved prompt sequences".into());
        };
        match choose(
            ui,
            &format!("Saved sequence {name}"),
            &strings(&["Edit", "Rename", "Delete", "Back"]),
        )? {
            Some(0) => {
                let steps = Action::PromptSequence(config.sequences[index].1.clone());
                if let Some(Action::PromptSequence(steps)) =
                    prompt_sequence_action(ui, path, Some(&steps))?
                {
                    config.sequences[index].1 = steps;
                    mappings::save_config(path, &config)?;
                }
                Ok(())
            }
            Some(1) => {
                let Some(new) = text_entry(ui, "New name", &name)? else {
                    return Ok(());
                };
                if new == name {
                    return Ok(()); // unchanged
                }
                if !mappings::simple_name(&new) || mappings::saved_sequence(&config, &new).is_some()
                {
                    return Err(format!(
                        "validation: {new:?} is taken or not letters, digits, - and _"
                    )
                    .into());
                }
                let presets =
                    preset_uses(
                        path,
                        &config,
                        ui.program().as_ref(),
                        &|action| {
                            match action {
                    Action::SavedSequence(saved) => saved == &name,
                    Action::Sequence(steps) | Action::PressSequence(steps) => steps
                        .iter()
                        .any(|step| matches!(step, Step::NextPrompt(saved) if saved == &name)),
                    _ => false,
                }
                        },
                    );
                if !presets.is_empty()
                    && question_listing(
                        ui,
                        &format!(
                            "Rename sequence {name} to {new}?\nPresets keep their saved assignments. Loading a preset that refers to {name} will be refused after the rename.\n{}",
                            presets.join("\n")
                        ),
                        "See affected presets",
                        &presets,
                        presets.len(),
                        &strings(&["Cancel", "Rename"]),
                    )? != Some(1)
                {
                    return Ok(());
                }
                config.sequences[index].0 = new.clone();
                let rename = |m: &mut Mapping| {
                    if m.action == Action::SavedSequence(name.clone()) {
                        m.action = Action::SavedSequence(new.clone());
                    }
                };
                config.mappings.iter_mut().for_each(rename);
                config
                    .profiles
                    .iter_mut()
                    .flat_map(|p| p.mappings.iter_mut())
                    .for_each(rename);
                // v7.9 ticket 128: and the next-prompt: steps that name it.
                mappings::rename_next_prompt_steps(&mut config, &name, &new);
                mappings::save_config(path, &config)
            }
            Some(2) => {
                // v7.9 ticket 54: list every use, ask, then clear them and remove the
                // sequence in one atomic save.
                let gone = Action::SavedSequence(name.clone());
                let names = |a: &Action| *a == gone;
                let (next, users) =
                    preview_prompt_sequence_delete(&config, ui.program().as_ref(), &name)?;
                if !confirm_delete(ui, path, &config, &names, "sequence", &name, &users)? {
                    return Ok(());
                }
                mappings::save_config(path, &next).map_err(stage(Stage::ConfigSave))?;
                if !users.is_empty() {
                    ui.applied().map_err(stage(Stage::ControllerIo))?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    })();
    if let Err(error) = result {
        not_saved(ui, &error)?;
    }
    Ok(())
}

/// The prompt-sequence editor (v7 ticket 20): add step n+1 (a saved prompt or a new one),
/// move a step up, remove one. No fixed size.
fn prompt_sequence_action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    let mut steps = match saved {
        Some(crate::actions::Action::PromptSequence(steps)) => steps.clone(),
        _ => Vec::new(),
    };
    loop {
        let mut items = steps
            .iter()
            .enumerate()
            .map(|(i, step)| format!("{}. {}", i + 1, step.description()))
            .collect::<Vec<_>>();
        items.push(format!("Add step {}", steps.len() + 1));
        items.push("Done".into());
        items.push("New prompt (this sequence only)".into());
        let Some(choice) = choose(
            ui,
            "Prompt sequence: tap 1 sends step 1, tap 2 step 2, …; after the last it stops until the pad is held 1 s",
            &items,
        )?
        else {
            return Ok(None);
        };
        if choice == steps.len() {
            if let Some(step) = prompt_action(ui, path, None, false)? {
                steps.push(step);
            }
        } else if choice == steps.len() + 2 {
            match new_step(ui, path, &steps) {
                Ok(Some(step)) => steps.push(step),
                Ok(None) => {}
                Err(error) => not_saved(ui, &error)?,
            }
        } else if choice > steps.len() {
            if !steps.is_empty() {
                return Ok(Some(crate::actions::Action::PromptSequence(steps)));
            }
        } else {
            let own_text = match &steps[choice] {
                crate::actions::Action::PromptOwn { text, .. } => Some(text.clone()),
                _ => None,
            };
            let file = steps[choice]
                .prompt_files()
                .first()
                .map(|f| f.to_string())
                .unwrap_or_default();
            let dir = crate::actions::prompts_dir_for(path).map_err(stage(Stage::FileIo))?;
            // A prompt of the step's name exists: an edit can go back to it, or into it. A step
            // written only in the sequence (or whose name was taken since) can only be saved
            // as a new prompt, under a name you choose.
            let saved = dir.join(&file).exists();
            let mut items = vec!["Move up", "Remove", "Edit for this sequence only"];
            if own_text.is_some() {
                items.push("Save as new prompt");
                if saved {
                    items.extend(["Discard sequence edit", "Update prompt to match"]);
                }
            }
            items.push("Back");
            let picked = choose(
                ui,
                &format!("Step {}: {}", choice + 1, steps[choice].description()),
                &strings(&items),
            )?
            .map(|i| items[i]);
            match picked {
                Some("Move up") if choice > 0 => steps.swap(choice, choice - 1),
                Some("Remove") => {
                    steps.remove(choice);
                }
                Some("Edit for this sequence only") => {
                    steps[choice] = edit_step(ui, path, &steps[choice])?
                }
                Some("Save as new prompt") => {
                    let initial = if saved { "" } else { file.as_str() };
                    if let Some(name) = text_entry(
                        ui,
                        "New prompt name (an existing prompt is never overwritten)",
                        initial,
                    )? {
                        match save_new_prompt(&dir, &steps[choice], &name) {
                            Ok(step) => steps[choice] = step,
                            Err(error) => not_saved(ui, &error)?,
                        }
                    }
                }
                Some("Discard sequence edit") => {
                    let confirm = question(
                        ui,
                        &format!(
                            "Drop this step's own text? The step then sends the saved prompt {file}."
                        ),
                        &strings(&["Cancel", "Discard"]),
                    )?;
                    if confirm == Some(1) {
                        steps[choice] = saved_step(&steps[choice]);
                    }
                }
                Some("Update prompt to match") if let Some(text) = &own_text => {
                    let confirm = question(
                        ui,
                        &format!(
                            "Write this step's text to the saved prompt {file}? Every pad using {file} then sends it."
                        ),
                        &strings(&["Cancel", &format!("Update {file}")]),
                    )?;
                    if confirm == Some(1) {
                        // Atomic: a failed write keeps the old prompt and the edited step.
                        (|| -> Result<()> {
                            std::fs::create_dir_all(&dir)?;
                            crate::actions::write_atomic(&dir.join(&file), text)
                        })()
                        .map_err(stage(Stage::FileIo))?;
                        steps[choice] = saved_step(&steps[choice]);
                    }
                }
                _ => {}
            }
        }
    }
}

/// A step written only in this sequence (v7 ticket 81): a new prompt name (never one that
/// exists, nor one another unsaved step holds: ticket 92), its target, then its text in the
/// editor. Nothing is written to the prompts.
fn new_step(
    ui: &mut impl Ui,
    path: &Path,
    steps: &[crate::actions::Action],
) -> Result<Option<crate::actions::Action>> {
    let Some(name) = text_entry(
        ui,
        "Name for this step's prompt (saved only if you later choose Save as new prompt)",
        "",
    )?
    else {
        return Ok(None);
    };
    if !prompt_name(&name) {
        return Err(format!("validation: {PROMPT_NAME_RULE}").into());
    }
    let dir = crate::actions::prompts_dir_for(path).map_err(stage(Stage::FileIo))?;
    if dir.join(&name).exists() {
        return Err(format!(
            "validation: a prompt named {name} already exists; add it with Add step"
        )
        .into());
    }
    if let Some(owner) = unsaved_step_owner(path, &dir, steps, &name) {
        return Err(format!(
            "validation: {owner} already uses the name {name} for a prompt not saved yet; pick another name"
        )
        .into());
    }
    let Some((target, enter)) = prompt_target(ui, path, None)? else {
        return Ok(None);
    };
    // v7.8 ticket 48: the step's text written here, or drafted with AI and reviewed; either
    // way it stays in the sequence (Save as new prompt makes it a saved prompt).
    let Some((ai, _)) = authoring(ui, path, false)? else {
        return Ok(None);
    };
    if ai {
        let Some(text) = draft_with_ai(ui, path, &dir, &name)? else {
            return Ok(None);
        };
        let step = crate::actions::Action::PromptOwn {
            file: name,
            target,
            enter,
            text,
        };
        step.validate().map_err(stage(Stage::Validation))?;
        return Ok(Some(step));
    }
    let step = crate::actions::Action::Prompt {
        file: name,
        target,
        enter,
    };
    match edit_step(ui, path, &step)? {
        own @ crate::actions::Action::PromptOwn { .. } => Ok(Some(own)),
        _ => Err("validation: the step's text was left empty; no step added".into()),
    }
}

/// v7 ticket 92: which step already holds `name` for a prompt not saved yet: one in the
/// sequence being edited, else one in any saved mapping (every program, device, layer and
/// profile). A step whose prompt file exists doesn't reserve its name.
fn unsaved_step_owner(
    path: &Path,
    dir: &Path,
    steps: &[crate::actions::Action],
    name: &str,
) -> Option<String> {
    use crate::actions::Action;
    let unsaved = |step: &Action| matches!(step, Action::PromptOwn { file, .. } if file == name && !dir.join(file).exists());
    if let Some(i) = steps.iter().position(unsaved) {
        return Some(format!("step {} of this sequence", i + 1));
    }
    let config = mappings::load_config(path).ok()?;
    let profiles = config.profiles.iter().flat_map(|p| {
        p.mappings
            .iter()
            .map(move |m| (m, format!(" in profile {}", p.name)))
    });
    config
        .mappings
        .iter()
        .map(|m| (m, String::new()))
        .chain(profiles)
        .find_map(|(m, place)| match &m.action {
            Action::PromptSequence(seq) => seq
                .iter()
                .position(unsaved)
                .map(|i| format!("step {} of {}{place}", i + 1, m.control.label())),
            _ => None,
        })
}

/// "Save as new prompt" (v7 ticket 81): the step's text becomes prompt `name`, written
/// whole and never over an existing prompt; the step then points at it.
fn save_new_prompt(
    dir: &Path,
    step: &crate::actions::Action,
    name: &str,
) -> Result<crate::actions::Action> {
    let crate::actions::Action::PromptOwn {
        target,
        enter,
        text,
        ..
    } = step
    else {
        return Err("validation: this step has no text of its own".into());
    };
    if !prompt_name(name) {
        return Err(format!("validation: {PROMPT_NAME_RULE}").into());
    }
    let scratch = dir.join(format!(".{name}.new"));
    // A hard link fails if the name exists, so the prompt appears whole or not at all.
    // ponytail: needs a filesystem with hard links (not vfat); elsewhere the save is refused.
    let written = (|| -> Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&scratch, text)?;
        match std::fs::hard_link(&scratch, dir.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(format!("validation: prompt {name} already exists; nothing overwritten").into())
            }
            other => Ok(other?),
        }
    })();
    let _ = std::fs::remove_file(&scratch);
    written.map_err(stage(Stage::FileIo))?;
    Ok(crate::actions::Action::Prompt {
        file: name.into(),
        target: target.clone(),
        enter: *enter,
    })
}

/// A sequence step back on its saved prompt (v7 ticket 81).
fn saved_step(step: &crate::actions::Action) -> crate::actions::Action {
    match step {
        crate::actions::Action::PromptOwn {
            file,
            target,
            enter,
            ..
        } => crate::actions::Action::Prompt {
            file: file.clone(),
            target: target.clone(),
            enter: *enter,
        },
        step => step.clone(),
    }
}

/// Edit a step's text for this sequence only (v7 ticket 81): the editor gets the step's own
/// text, or the saved prompt's, on a hidden scratch copy. The saved prompt never changes; a
/// failed or empty edit keeps the step as it was.
fn edit_step(
    ui: &mut impl Ui,
    path: &Path,
    step: &crate::actions::Action,
) -> Result<crate::actions::Action> {
    use crate::actions::Action;
    let (file, target, enter) = match step {
        Action::Prompt {
            file,
            target,
            enter,
        }
        | Action::PromptOwn {
            file,
            target,
            enter,
            ..
        } => (file, target, *enter),
        _ => return Err("validation: only a prompt step can be edited".into()),
    };
    let dir = crate::actions::prompts_dir_for(path)?;
    let scratch = dir.join(format!(".{file}.sequence-edit"));
    let edited = (|| -> Result<String> {
        // A missing prompt starts empty; one that can't be read is never edited blind.
        let start = match step {
            Action::PromptOwn { text, .. } => text.clone(),
            _ => match std::fs::read_to_string(dir.join(file)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                other => other?,
            },
        };
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&scratch, &start)?;
        if !prompt_box(
            ui,
            &format!("Step {file}: this sequence's text"),
            &scratch,
            None,
        )? {
            return Ok(String::new()); // Esc: the step stays as it was
        }
        let text = std::fs::read_to_string(&scratch)?;
        Ok(if text == start { String::new() } else { text })
    })();
    let _ = std::fs::remove_file(&scratch);
    let text = edited.map_err(stage(Stage::FileIo))?;
    if text.is_empty() {
        return Ok(step.clone()); // nothing changed: the step stays as it was
    }
    let edited = Action::PromptOwn {
        file: file.clone(),
        target: target.clone(),
        enter,
        text,
    };
    edited.validate().map_err(stage(Stage::Validation))?;
    Ok(edited)
}

/// The T3 Code family (v7 ticket 17): each command shows the key T3's own file binds it
/// to now; the action reads the file again at every press.
fn t3_commands() -> Vec<(String, String)> {
    let mut commands = vec![
        ("New chat".to_owned(), "chat.new".to_owned()),
        ("Previous thread".into(), "thread.previous".into()),
        ("Next thread".into(), "thread.next".into()),
    ];
    commands.extend((1..=9).map(|n| (format!("Thread {n}"), format!("thread.jump.{n}"))));
    commands.extend(
        [
            ("Dictation", "composer.dictation"),
            ("Model picker", "modelPicker.toggle"),
            ("Effort", "composer.effort"),
            ("Mode", "composer.mode"),
            ("Terminal", "terminal.toggle"),
            ("Command palette", "commandPalette.toggle"),
        ]
        .map(|(name, command)| (name.to_owned(), command.to_owned())),
    );
    commands
}

fn t3_action(ui: &mut impl Ui, stars: Option<&Path>) -> Result<Option<crate::actions::Action>> {
    let commands = t3_commands();
    let file = ui.t3_key_file()?;
    let items = commands
        .iter()
        .map(|(name, command)| {
            let keys = crate::actions::t3_keys(&file, command)
                .map(|k| k.join("+"))
                .unwrap_or_else(|_| "not bound".into());
            (format!("{name} ({keys})"), name.clone())
        })
        .collect::<Vec<_>>();
    let Some(index) = family_rows(
        ui,
        stars,
        9,
        "T3 Code (keys from your T3 key file)",
        items,
        None,
    )?
    else {
        return Ok(None);
    };
    let (name, command) = &commands[index];
    if crate::actions::t3_keys(&file, command).is_err() {
        // v7 ticket 19: the free-key helper. Nothing is written until confirmed.
        let key = crate::actions::free_t3_key(&file)?;
        let shown = crate::actions::t3_keys(&format!(r#"[{{"key":"{key}","command":"c"}}]"#), "c")?
            .join("+");
        if question(
            ui,
            &format!(
                "T3 has no key for {name}. Add the free {shown} to T3's key file? A backup is made first; your own keys stay."
            ),
            &strings(&["Cancel", &format!("Add {shown} for {name}")]),
        )? != Some(1)
        {
            return Ok(None);
        }
        let backup =
            ui.write_t3_key_file(&crate::actions::add_t3_binding(&file, command, &key)?)?;
        choose(
            ui,
            &format!("Added {shown} for {name}. Backup: {backup}"),
            &strings(&["Continue"]),
        )?;
    }
    Ok(Some(crate::actions::Action::T3(command.clone())))
}

/// Orca's "needs me": the jump palette, then its first row (the agent waiting on you). Built
/// here only, so a saved one is recognised when it's edited (v7 ticket 55).
fn orca_needs_me() -> Result<crate::actions::Action> {
    // v7 ticket 98: Orca keys, sent only while Orca is focused.
    Ok(crate::actions::Action::OrcaKeys(
        mappings::orca_needs_me_steps(),
    ))
}

const ORCA_SHORTCUTS: [(&str, &str); 5] = [
    ("Jump palette", "Ctrl+J"),
    ("Next tab", "Ctrl+Shift+RightBracket"),
    ("Previous tab", "Ctrl+Shift+LeftBracket"),
    ("Last tab", "Ctrl+Tab"),
    ("New terminal tab", "Ctrl+T"),
];

fn orca_rows() -> Vec<String> {
    let mut items = vec![
        "Needs me: the agent waiting on you (Ctrl+J, then Ctrl+1)".to_owned(),
        "Jump to an agent…".to_owned(),
    ];
    items.extend(
        ORCA_SHORTCUTS
            .iter()
            .map(|(name, keys)| format!("{name} ({keys})")),
    );
    items
}

/// The Orca family (v7 ticket 15): Orca's Linux default keys, "needs me" and agent jump.
fn orca_mapping(
    ui: &mut impl Ui,
    path: &Path,
    pad: Control,
    input: mappings::Input,
    stars: Option<&Path>,
) -> Result<Option<Mapping>> {
    let Some(choice) = family_list(
        ui,
        stars,
        8,
        "Orca (its Linux default keys)",
        orca_rows(),
        None,
    )?
    else {
        return Ok(None);
    };
    let action = match choice {
        0 => orca_needs_me()?,
        1 => {
            let mut agents = ui.orca_agents()?;
            let open = agents.len();
            // v9 ticket 102: an agent that names its session is a jump of its own, by name.
            let config = mappings::load_config(path)?;
            for agent in config.agents.iter().filter(|a| a.session.is_some()) {
                // Found by name: a folder is only shown.
                let folder = config.agent_directory(agent)?.unwrap_or_else(|| "/".into());
                agents.push((format!("@{}", agent.name), folder));
            }
            if agents.is_empty() {
                return Err("validation: Orca has no agent terminals open; start one first".into());
            }
            let names = agents
                .iter()
                .enumerate()
                .map(|(n, (agent, folder))| match n < open {
                    true => format!("{agent} in {folder}"),
                    false => format!("{} (its chosen session)", &agent[1..]),
                })
                .collect::<Vec<_>>();
            let Some(index) = choose(ui, "Jump to which agent?", &names)? else {
                return Ok(None);
            };
            let (agent, folder) = agents[index].clone();
            crate::actions::Action::OrcaJump {
                agent,
                folder,
                pane: None,
            }
        }
        // v7 ticket 98: Orca's shortcuts are Orca keys too, sent only while Orca is focused.
        n => crate::actions::Action::OrcaKeys(vec![crate::actions::Step::Keys(
            mappings::parse_shortcut(ORCA_SHORTCUTS[n - 2].1)?,
        )]),
    };
    Ok(Some(
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?,
    ))
}
/// /configure for Default (`None`) or one app profile's overrides (v7 ticket 12).
fn configure_for(
    ui: &mut impl Ui,
    path: &Path,
    current: &mut Vec<Mapping>,
    profile: Option<&str>,
) -> Result<()> {
    migrate_stars(path).map_err(stage(Stage::Validation))?; // v7.8 ticket 18
    loop {
        let Err(error) = configure_steps(ui, path, current, profile) else {
            return Ok(());
        };
        let text = error.to_string();
        // v7 ticket 42: a refused assignment (explicitly a validation error) left the config
        // file untouched, so it's a note and /configure goes on. Anything else (controller,
        // file, process, a stop) is staged and pauses, as before.
        if !text.starts_with("validation: ") {
            return Err(stage(Stage::Validation)(error));
        }
        not_saved(ui, &text).map_err(stage(Stage::Validation))?;
    }
}

fn link_text(parts: &[String]) -> String {
    parts.iter().map(|part| format!(" · {part}")).collect()
}

fn lock_on(profile: Option<&str>) -> mappings::Lock {
    profile.map_or(mappings::Lock::Default, |name| {
        mappings::Lock::Profile(name.to_owned())
    })
}

/// /configure's saved list: the open program's mappings and the Xbox ones (active beside
/// every program).
/// v7.7 ticket 267: the Akai's program in use, and the Xbox program in use (both layers).
fn listed(mapping: &Mapping, context: mappings::Context, xbox_program: u8) -> bool {
    mapping.context == context
        || mapping.context == mappings::Context::Buttons // v7.9 ticket 41: beside every program
        || mapping.context.xbox_program().is_some_and(|(p, _)| p == xbox_program)
}
/// Saved assignments newest first, with favourites marked and legacy rows in a stable order.
fn saved_list<'a>(
    current: &'a [Mapping],
    context: mappings::Context,
    xbox_program: u8,
    favourites: &[String],
) -> Vec<(&'a Mapping, bool)> {
    let mut list = current
        .iter()
        .filter(|m| listed(m, context, xbox_program))
        .map(|m| (m, favourites.contains(&mappings::favourite_key(m))))
        .collect::<Vec<_>>();
    list.sort_by_key(|(mapping, star)| (std::cmp::Reverse(mapping.saved_at_ms), !star));
    list
}

/// v7 ticket 115: name an Xbox program (saved in the config, atomically; blank clears it).
fn rename_xbox_program(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let names = (1..=mappings::XBOX_PROGRAMS)
        .map(|p| mappings::xbox_program_name(&config, p))
        .collect::<Vec<_>>();
    let Some(at) = choose(ui, "Rename which Xbox program?", &names)? else {
        return Ok(());
    };
    let Some(name) = text_entry(
        ui,
        "Xbox program name (up to 32 characters; empty for \"Program N\")",
        &config.xbox_names[at],
    )?
    else {
        return Ok(());
    };
    config.xbox_names[at] = name.trim().to_owned();
    mappings::save_config(path, &config)?;
    Ok(())
}
/// One Learn page's observation (v7 ticket 45).
fn learn_on(ui: &mut impl Ui, page: usize) -> Result<Option<Learned>> {
    let press = |control: Option<Control>| control.map(Learned::Press);
    match page {
        0 => ui.learn().map(press),
        1 => ui.learn_piano().map(press),
        2 => ui.learn_knob(),
        3 => ui.learn_joystick(),
        _ => ui.learn_button().map(press),
    }
    .map_err(stage(Stage::ControllerIo))
}

/// The page a learned control belongs on (v7 ticket 45): an Xbox button is an Xbox button; a
/// note is a pad or a piano key by the verified program's pad table; a knob or the joystick
/// moved on a press page is calibrated on its own page. Without a program, a note keeps the
/// pad or piano page it was pressed on; anything the program can't place is refused by name.
/// What a Learn page settled on: its kind (the page), the control, its context, and a
/// knob's or the joystick's calibration.
struct Target {
    page: usize,
    control: Control,
    context: mappings::Context,
    motion: Option<(Control, mappings::Input, String)>,
}

/// v7 ticket 45: learn on `page`, settle to the kind pressed or moved; an Xbox button's layer
/// is asked next (ticket 97), showing what each layer does now. None: cancelled.
fn learn_target(
    ui: &mut impl Ui,
    page: usize,
    current: &[Mapping],
    profile: Option<&str>,
) -> Result<Option<Target>> {
    let Some(learned) = learn_on(ui, page)? else {
        return Ok(None);
    };
    let Some((page, learned)) = settle(ui, page, learned)? else {
        return Ok(None);
    };
    let (mut control, motion) = match learned {
        Learned::Press(control) => match range_or_gesture(ui, control)? {
            Some(control) => (control, None),
            None => return Ok(None),
        },
        Learned::Motion(control, input, label) => (control, Some((control, input, label))),
    };
    if crate::gamepad::trigger_side(control).is_some() || control.message == crate::Message::Note {
        control.direction = 0; // v7.9 ticket 32: a pad's hard press is chosen below
    }
    let context = if control.message == crate::Message::Button {
        let layer_buttons = ui.layer_buttons();
        let now = |control: Control, context| {
            current
                .iter()
                .find(|m| m.context == context && m.control == control)
                .map(Mapping::action_label)
                .or_else(|| {
                    builtin_default(profile, context, control, &layer_buttons)
                        .map(|d| format!("{} (default)", d.action_label()))
                })
                .unwrap_or_else(|| "free".into())
        };
        let program = ui.xbox_program();
        let combo_layer = |ui: &mut _, combo: Control| {
            let rows = (1..=layer_buttons.len() + 1)
                .map(|n| {
                    let context = mappings::Context::xbox(program, n as u8);
                    format!("Layer {n}: {}", now(combo, context))
                })
                .collect::<Vec<_>>();
            choose(ui, &format!("Which layer is {} on?", combo.label()), &rows)
                .map(|layer| layer.map(|n| mappings::Context::xbox(program, (n + 1) as u8)))
        };
        if crate::gamepad::combo_buttons(control).is_some() {
            return Ok(combo_layer(ui, control)?.map(|context| Target {
                page,
                control,
                context,
                motion,
            }));
        }
        if let Some(layer) = crate::gamepad::layer_of(control, &layer_buttons) {
            let context = mappings::Context::xbox(program, 1);
            let row = format!("Tap on release: {}", now(control, context));
            let title = format!(
                "{} holds Layer {layer}. Its tap fires on release if no other control was pressed.",
                control.label()
            );
            return Ok(choose(ui, &title, &[row])?.map(|_| Target {
                page,
                control,
                context,
                motion,
            }));
        }
        // v7.9 ticket 11: layer 1 and each layer that has a layer button.
        let mut layers = vec![format!(
            "Layer 1 (normal): {}",
            now(control, mappings::Context::xbox(program, 1))
        )];
        layers.extend((2..).zip(layer_buttons.iter().copied()).map(|(n, button)| {
            format!(
                "Layer {n} (while {} is held): {}",
                layer_label(button),
                now(control, mappings::Context::xbox(program, n))
            )
        }));
        // v7.9 ticket 27: then each layer's hold and double-tap, for a button that takes them.
        use crate::gamepad::{Press, with_press};
        let count = layers.len();
        let mut presses = Vec::new();
        if crate::gamepad::takes_presses(control) && !layer_buttons.contains(&control.id) {
            for n in 1..=count {
                for (press, name) in [(Press::Hold, "hold"), (Press::Double, "double-tap")] {
                    let context = mappings::Context::xbox(program, u8::try_from(n)?);
                    layers.push(format!(
                        "Layer {n} {name}: {}",
                        now(with_press(control, press), context)
                    ));
                    presses.push((n, press));
                }
            }
        }
        // v7.9 ticket 36: the answer layer, while Answer the waiting agent runs.
        let answer_row = layers.len();
        let answer = (current.iter())
            .find(|m| m.context == mappings::Context::Answer && m.control == control)
            .map(Mapping::action_label)
            .or_else(|| {
                (crate::gamepad::answer_defaults().into_iter())
                    .find(|d| d.control == control)
                    .map(|d| format!("{} (default)", d.action_label()))
            })
            .unwrap_or_else(|| "free".into());
        layers.push(format!("Answer layer (while answering an agent): {answer}"));
        let pairs = (0..crate::gamepad::STICK_BASE)
            .chain([crate::gamepad::SHARE])
            .filter(|id| !layer_buttons.contains(id) && !layer_buttons.contains(&control.id))
            .filter_map(|id| crate::gamepad::button_combo(control, Control::button(id)))
            .collect::<Vec<_>>();
        let combo_row = layers.len();
        if !pairs.is_empty() {
            layers.push("Two-button combo".into());
        }
        let title = if presses.is_empty() {
            format!("Which layer is {} on?", control.label())
        } else {
            format!(
                "Which layer is {} on? Or its hold or double-tap: then a press waits to tell them apart (Xbox tuning sets the times), and with a double-tap a single press fires a moment after you let go.",
                control.label()
            )
        };
        match choose(ui, &title, &layers)? {
            Some(i) if i == combo_row => {
                let names = pairs.iter().map(|pair| pair.label()).collect::<Vec<_>>();
                let Some(pair) = choose(ui, "Which two-button combo?", &names)? else {
                    return Ok(None);
                };
                control = pairs[pair];
                let Some(context) = combo_layer(ui, control)? else {
                    return Ok(None);
                };
                context
            }
            Some(i) if i == answer_row => mappings::Context::Answer,
            Some(i) if i < count => mappings::Context::xbox(program, u8::try_from(i + 1)?),
            Some(i) => {
                let (n, press) = presses[i - count];
                control = with_press(control, press);
                mappings::Context::xbox(program, u8::try_from(n)?)
            }
            None => return Ok(None),
        }
    } else {
        ui.context()
    };
    // v7.9 ticket 32: a pad or key learned with a hard hit may take its hard press.
    let hard_hit = (control.message == crate::Message::Note && motion.is_none())
        .then(|| ui.hard_hit(control))
        .flatten();
    if crate::gamepad::trigger_side(control).is_some() || hard_hit.is_some() {
        let hard = Control {
            direction: 1,
            ..control
        };
        let rows = [(control, "Normal / soft press"), (hard, "Hard press")].map(|(c, name)| {
            let action = current
                .iter()
                .find(|m| m.context == context && m.control == c)
                .map_or_else(|| "unassigned".into(), Mapping::action_label);
            format!("{name}: {action}")
        });
        let title = match hard_hit {
            Some((velocity, level)) => format!(
                "{}: which press? You hit it at {velocity}, at or above the hard-press level {level} (5 Devices › Hard-press level).",
                control.label()
            ),
            None => format!("{}: which pull?", control.label()),
        };
        let Some(pull) = choose(ui, &title, &rows)? else {
            return Ok(None);
        };
        if pull == 1 {
            control = hard;
        }
    }
    Ok(Some(Target {
        page,
        control,
        context,
        motion,
    }))
}

/// v7 ticket 111: an Xbox button's built-in default (Default mappings, layer 1 only).
fn builtin_default(
    profile: Option<&str>,
    context: mappings::Context,
    control: Control,
    layers: &[u8],
) -> Option<Mapping> {
    (profile.is_none()
        && context.xbox_program().is_some_and(|(_, layer)| layer == 1)
        && !crate::gamepad::is_layer_key(control, layers))
    .then(|| {
        crate::gamepad::default_layout()
            .into_iter()
            .find(|d| d.control == control)
    })
    .flatten()
}

/// Why piano keys can't be mapped in `context` (its octave/tempo/arpeggiator feedback comes
/// from something), naming what to change; None when they can.
fn piano_refusal(
    path: &Path,
    current: &[Mapping],
    context: mappings::Context,
) -> Result<Option<String>> {
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let mut fed = current
        .iter()
        .filter(|m| m.context == context && m.feedback.enabled())
        .map(|m| m.label.clone())
        .collect::<Vec<_>>();
    if config.idle_for(context).enabled() {
        fed.insert(0, "the idle settings".into());
    }
    Ok((!fed.is_empty()).then(|| format!(
        "validation: piano keys cannot be mapped in {}: octave/tempo/arpeggiator feedback comes from {}. Remove that feedback or use another program.",
        mappings::program_label(context),
        fed.join(", ")
    )))
}

/// A terminal command's tmux window is named after its control (also inside a sequence).
fn name_windows(
    mapping: &mut Mapping,
    program: Option<&(crate::mappings::Context, crate::feedback::Payload)>,
) {
    let name = window_name(&mapping.name(program));
    match &mut mapping.action {
        crate::actions::Action::Command { window, .. } => *window = name,
        crate::actions::Action::Sequence(steps) | crate::actions::Action::PressSequence(steps) => {
            for step in steps {
                if let crate::actions::Step::Do(crate::actions::Action::Command {
                    window, ..
                }) = step
                {
                    *window = name.clone();
                }
            }
        }
        _ => {}
    }
}

fn settle(
    ui: &mut impl Ui,
    mut page: usize,
    mut learned: Learned,
) -> Result<Option<(usize, Learned)>> {
    use crate::Message;
    loop {
        let Learned::Press(control) = learned else {
            return Ok(Some((page, learned)));
        };
        let program = ui.program();
        let name = mappings::control_name(control, None, ui.context(), program.as_ref());
        let next = match control.message {
            Message::Button => 4,
            Message::Key(_) => {
                return Err(format!(
                    "validation: {name}: use Learn a key on your keyboard, or Learn a numpad or button key for a button device"
                )
                .into());
            }
            Message::Note => match &program {
                Some((_, payload)) if mappings::pad_controls(payload).contains(&Some(control)) => 0,
                Some(_) => 1,
                None if page <= 1 => page,
                None => {
                    return Err(format!(
                        "validation: {name}: without a verified program a note can't be told apart as a pad or a piano key; use Learn a pad or Learn a piano key"
                    )
                    .into());
                }
            },
            Message::Cc | Message::Bend => {
                let knob = control.message == Message::Cc
                    && program
                        .as_ref()
                        .is_some_and(|(_, p)| (0..8).any(|k| p[0x55 + 20 * k] == control.id));
                let next = if knob {
                    2
                } else if control.message == Message::Bend || control.id == 1 {
                    3
                } else {
                    return Err(format!(
                        "validation: {name} is neither a knob of this program nor the joystick; a pedal is learned on Learn a knob"
                    )
                    .into());
                };
                let Some(again) = learn_on(ui, next)? else {
                    return Ok(None);
                };
                page = next;
                learned = again;
                continue;
            }
        };
        return Ok(Some((next, learned)));
    }
}

/// v7.9 ticket 41: a button-device key and its gesture: its press, hold, double-tap, or a
/// combo with another key on the same device. None: cancelled.
fn learn_key_target<U: Ui>(
    ui: &mut U,
    current: &[Mapping],
    own_keyboard: bool,
) -> Result<Option<Control>> {
    use crate::gamepad::{Press, with_press};
    let learn = |ui: &mut U| match own_keyboard {
        true => ui.learn_keyboard_key(),
        false => ui.learn_key(),
    };
    let Some(key) = learn(ui)? else {
        return Ok(None);
    };
    let now = |control| {
        (current.iter())
            .find(|m| m.context == mappings::Context::Buttons && m.control == control)
            .map_or_else(|| "free".to_string(), Mapping::action_label)
    };
    let rows = [
        format!("Press: {}", now(key)),
        format!("Hold: {}", now(with_press(key, Press::Hold))),
        format!("Double-tap: {}", now(with_press(key, Press::Double))),
        "Two-key combo (another key on the same device)".into(),
    ];
    let title = format!(
        "{}: which gesture? With a hold or double-tap a press waits to tell them apart (Xbox tuning sets the times).",
        key.label()
    );
    Ok(match choose(ui, &title, &rows)? {
        Some(0) => Some(key),
        Some(1) => Some(with_press(key, Press::Hold)),
        Some(2) => Some(with_press(key, Press::Double)),
        Some(_) => {
            let Some(other) = learn(ui)? else {
                return Ok(None);
            };
            let combo = crate::gamepad::button_combo(key, other);
            if combo.is_none() {
                let why = format!(
                    "{} and {} can't be a combo: press two different keys on the same device.",
                    key.label(),
                    other.label()
                );
                choose(ui, &why, &strings(&["Back"]))?;
            }
            combo
        }
        None => None,
    })
}

/// v7 ticket 76: a stick in angle mode pushed on a Learn page is that range, or one of the
/// stick's gestures: a flick into it, a hold in it, or a turn from any start.
fn range_or_gesture(ui: &mut impl Ui, control: Control) -> Result<Option<Control>> {
    use crate::gamepad::{ANGLE_BASE, GESTURE_BASE, Gesture, HOLD_MS, TURNS};
    let at = control.id.wrapping_sub(ANGLE_BASE);
    if control.message != crate::Message::Button
        || control.id < ANGLE_BASE
        || control.id >= GESTURE_BASE
    {
        return Ok(Some(control));
    }
    let (side, range) = (
        usize::from(at) / mappings::MAX_RANGES,
        usize::from(at) % mappings::MAX_RANGES,
    );
    let n = range + 1;
    let mut choices = vec![
        (
            control,
            format!("Pointing into range {n} (held while pointed)"),
        ),
        (
            Gesture::Flick(range).control(side),
            format!("A flick into range {n} (quick push and back)"),
        ),
        (
            Gesture::Hold(range).control(side),
            format!("Resting in range {n} for {:.1} s", HOLD_MS as f32 / 1000.0),
        ),
    ];
    choices.extend((0..TURNS.len()).map(|t| {
        (
            Gesture::Turn(t).control(side),
            format!("A {} (from any start)", TURNS[t].2),
        )
    }));
    let labels = choices
        .iter()
        .map(|(_, text)| text.clone())
        .collect::<Vec<_>>();
    let title = format!(
        "{} was pushed. What should fire the action? A gesture fires once when it completes, and the ranges it passes don't fire.",
        control.label()
    );
    Ok(choose(ui, &title, &labels)?.map(|i| choices[i].0))
}

fn tmux_rows(config: &mappings::Config) -> Vec<String> {
    config
        .agents
        .iter()
        .filter(|agent| agent.host.backend().windows)
        .map(|agent| agent.window.clone())
        .collect()
}

fn assignment_action(
    ui: &mut impl Ui,
    path: &Path,
    pad: Control,
    input: mappings::Input,
    family: usize,
    saved: Option<&Mapping>,
) -> Result<Option<Mapping>> {
    let copied = family == 14;
    let mapping = if copied {
        let Some(copy) = family_mapping(ui, path, pad, input)? else {
            return Ok(None);
        };
        copy
    } else if family == 0 {
        let Some(mapping) = shortcut_mapping(ui, pad, input, saved)? else {
            return Ok(None);
        };
        mapping
    } else if family == 16 {
        // v7.8 ticket 11: a click follows the control (held: the button stays down, so it
        // drags); a scroll is one wheel step per press, or per knob step.
        let layer_button = crate::gamepad::is_layer_key(pad, &ui.layer_buttons());
        let title = if layer_button {
            "Mouse Actions\nA layer button clicks or scrolls once when tapped."
        } else {
            "Mouse Actions\nA click follows the control: hold it to hold the button (drag). Scroll: one step per press."
        };
        let rows = mappings::MOUSE_KEYS
            .map(|(_, label)| label.to_string())
            .to_vec();
        let saved_row =
            saved.and_then(|m| (mappings::MOUSE_KEYS.iter()).position(|(key, _)| m.keys == [*key]));
        let Some(row) = family_list(ui, Some(path), 16, title, rows, saved_row)? else {
            return Ok(None);
        };
        let behavior = match input {
            mappings::Input::Knob { .. } | mappings::Input::RelativeKnob { .. } => "pulse",
            _ if layer_button => "tap",
            _ => "hold",
        };
        Mapping::new(pad, mappings::MOUSE_KEYS[row].0, behavior)
            .map_err(stage(Stage::Validation))?
    } else if family == 20 {
        use crate::actions::Action;
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let saved = saved.map(|m| &m.action);
        let mut rows = strings(&["Hold to talk", "Tell an agent (Wispr Flow)"]);
        if config.dictation == mappings::Dictation::OpenWhispr
            || saved == Some(&Action::OpenWhisprAssistant)
        {
            rows.push("Tell an agent (OpenWhispr Voice Assistant)".into());
        }
        let selected = match saved {
            Some(Action::TellAgent { .. }) => 1,
            Some(Action::OpenWhisprAssistant) => 2,
            _ => 0,
        };
        let Some(choice) = choose_at(ui, "Voice", &rows, selected)? else {
            return Ok(None);
        };
        let action = match choice {
            1 => {
                let (agent, selection, review) = match saved {
                    Some(Action::TellAgent {
                        agent,
                        selection,
                        review,
                    }) => (Some(agent), *selection, *review),
                    _ => (None, false, true),
                };
                let agents: Vec<_> = config
                    .agents
                    .into_iter()
                    .filter(|a| a.host.backend().takes_text)
                    .map(|a| a.name)
                    .collect();
                if agents.is_empty() {
                    return Err("validation: add a supported agent in 3 Agents first".into());
                }
                let Some(i) = choose_at(
                    ui,
                    "Tell an agent: who receives the words?",
                    &agents,
                    agent
                        .and_then(|a| agents.iter().position(|n| n == a))
                        .unwrap_or(0),
                )?
                else {
                    return Ok(None);
                };
                let Some(mode) = choose_at(
                    ui,
                    "After release",
                    &strings(&["Review with A / B", "Send after 800 ms of quiet"]),
                    usize::from(!review),
                )?
                else {
                    return Ok(None);
                };
                let Some(include) = choose_at(
                    ui,
                    "Include the current selection?",
                    &strings(&["Dictation only", "Add the selection"]),
                    usize::from(selection),
                )?
                else {
                    return Ok(None);
                };
                Action::TellAgent {
                    agent: agents[i].clone(),
                    selection: include == 1,
                    review: mode == 0,
                }
            }
            2 => Action::OpenWhisprAssistant,
            _ => Action::HoldToTalk,
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 21 {
        // v7.9 ticket 36: Answer the waiting agent, the one agents action so far.
        Mapping::new_action(pad, input, crate::actions::Action::Answer)
            .map_err(stage(Stage::Validation))?
    } else if family == 22 {
        let Some(action) = password_action(ui, path, saved.map(|m| &m.action))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 18 {
        let Some(action) = browser_action(ui, path, saved.map(|m| &m.action))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 17 {
        let saved_action = saved.map(|m| &m.action);
        let Some(action) = fedora_system(ui, saved_action, Some(path))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 11 {
        if !input.press() {
            return Err("validation: prompt sequences require a pad or piano press".into());
        }
        // v7 ticket 116: a saved sequence, or one built for this pad.
        let Some(action) = sequence_for_pad(ui, path, saved.map(|m| &m.action))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 15 {
        // v7.7 ticket 182: one of 3 Agents' tmux agents, by its window.
        let windows = tmux_rows(&mappings::load_config(path).map_err(stage(Stage::FileIo))?);
        if windows.is_empty() && JUMP.with(|jump| jump.borrow().is_none()) {
            return Err("validation: no tmux agents in 3 Agents; add one first".into());
        }
        let Some(index) = family_list(
            ui,
            Some(path),
            15,
            "Go to which tmux agent?",
            windows.clone(),
            None,
        )?
        else {
            return Ok(None);
        };
        Mapping::new_action(
            pad,
            input,
            crate::actions::Action::TmuxJump(windows[index].clone()),
        )
        .map_err(stage(Stage::Validation))?
    } else if family == 10 {
        let agents = ui.herdr_agents()?;
        if agents.is_empty() && JUMP.with(|jump| jump.borrow().is_none()) {
            return Err("validation: herdr has no agents running; start one first".into());
        }
        let Some(index) = family_list(
            ui,
            Some(path),
            10,
            "Focus which herdr agent?",
            agents.clone(),
            None,
        )?
        else {
            return Ok(None);
        };
        Mapping::new_action(
            pad,
            input,
            crate::actions::Action::HerdrFocus(agents[index].clone()),
        )
        .map_err(stage(Stage::Validation))?
    } else if family == 9 {
        let Some(action) = t3_action(ui, Some(path))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 8 {
        let Some(mapping) = orca_mapping(ui, path, pad, input, Some(path))? else {
            return Ok(None);
        };
        mapping
    } else if family == 3 {
        if !input.press() {
            return Err("validation: prompts require a pad or piano press".into());
        }
        let Some(action) = prompt_action(ui, path, saved.map(|m| &m.action), true)? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 4 || family == 12 {
        if !input.press() {
            return Err("validation: commands require a pad or piano press".into());
        }
        let Some(action) = command_action(ui, saved.map(|m| &m.action))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 5 {
        if !input.press() {
            return Err("validation: sequences require a pad or piano press".into());
        }
        use crate::actions::Action::{PressSequence, Sequence};
        let (steps, per_press) = match saved.map(|m| &m.action) {
            Some(Sequence(steps)) => (steps.clone(), Some(0)),
            Some(PressSequence(steps)) => (steps.clone(), Some(1)),
            _ => (Vec::new(), None),
        };
        let Some(steps) = sequence_menu(ui, path, steps)? else {
            return Ok(None);
        };
        // v7.8 ticket 17: two modes, as prompt sequences have.
        let Some(mode) = choose_saved(
            ui,
            "Sequence mode",
            strings(&[
                "All at once (one press runs every step)",
                "One per press (press 1 runs step 1, press 2 step 2, …; hold 1 s at the end to start over)",
            ]),
            per_press,
        )?
        else {
            return Ok(None);
        };
        let action = if mode == 1 {
            PressSequence(steps)
        } else {
            Sequence(steps)
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family == 19 {
        if !matches!(input, mappings::Input::Knob { .. }) {
            return Err("validation: an agent knob needs an absolute knob".into());
        }
        let Some(action) = agent_knob_menu(ui, path, saved.map(|m| &m.action))? else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else if family >= 6 {
        if !matches!(input, mappings::Input::Knob { .. }) {
            return Err("validation: choice and value actions need an absolute knob".into());
        }
        let saved_action = saved.map(|m| &m.action);
        let Some(action) = (if family == 6 {
            choice_menu(ui, path, saved_action)?
        } else {
            value_menu(ui, saved_action)?
        }) else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    } else {
        let Some(action) = action_menu(
            ui,
            family,
            input,
            saved.map(|m| &m.action),
            true,
            Some(path),
        )?
        else {
            return Ok(None);
        };
        Mapping::new_action(pad, input, action).map_err(stage(Stage::Validation))?
    };
    Ok(Some(mapping))
}

fn review_assignment(
    ui: &mut impl Ui,
    path: &Path,
    current: &[Mapping],
    mut mapping: Mapping,
    saved: Option<&Mapping>,
    motion_label: Option<&str>,
    family: usize,
    profile: Option<&str>,
) -> Result<Option<(Mapping, bool)>> {
    enum Step {
        Movement,
        Label,
        Feedback,
        FireWhen,
        Status,
        Review,
    }
    let mut steps = Vec::new();
    if matches!(mapping.input, mappings::Input::RelativeKnob { .. })
        || (matches!(mapping.input, mappings::Input::Knob { .. }) && !mapping.action.dial())
    {
        steps.push(Step::Movement);
    }
    if let Some(label) = motion_label {
        // v7.9 ticket 272: a pedal's hold and double-tap are labelled apart from its tap.
        let press = match crate::gamepad::press_of(mapping.control) {
            Some(crate::gamepad::Press::Hold) => " hold",
            Some(crate::gamepad::Press::Double) => " double-tap",
            _ => "",
        };
        mapping.label = format!("{label}{press}");
    } else if let Some(saved) = saved {
        mapping.label = saved.label.clone();
    } else if mapping.input == mappings::Input::Piano {
        let pad = mapping.control;
        mapping.label = format!("Piano channel {} note {}", pad.channel, pad.id);
    } else {
        steps.push(Step::Label);
    }
    let copied = family == 14;
    if mapping.action != crate::actions::Action::Shortcut
        || mapping.input != mappings::Input::Pad
        || mapping.context.slot().is_none()
        || profile.is_some()
    {
        mapping.feedback = Default::default();
    } else if !copied {
        mapping.feedback = saved.map(|m| m.feedback).unwrap_or_default();
        steps.push(Step::Feedback);
    }
    let press = mapping.input.press();
    let layer_buttons = ui.layer_buttons();
    let layer_button = crate::gamepad::is_layer_key(mapping.control, &layer_buttons);
    // Terminal commands and other risky actions still require a one-second hold; v7.9
    // ticket 78: so does a sequence that runs a saved sequence holding one.
    let library = mappings::load_config(path)
        .map(|c| c.step_sequences)
        .unwrap_or_default();
    let held_step = mappings::held_run(&library, &mapping.action).is_some();
    // v7.9 ticket 79: any family (a command in tmux, an app that closes, Empty trash).
    if family == 12 || mapping.action.must_hold() || held_step {
        mapping.risky = true;
    } else if copied {
        mapping.risky &= press;
    } else if press && !layer_button {
        mapping.risky = saved.is_some_and(|m| m.risky);
        steps.push(Step::FireWhen);
    }
    if let Err(error) = mappings::check_layer_tap(&mapping, &layer_buttons) {
        not_saved(ui, &stage(Stage::Validation)(error))?;
        return Ok(None);
    }
    if copied {
        mapping.status &= mapping.action.observable();
    } else if mapping.action.observable() {
        mapping.status = saved.is_some_and(|m| m.status);
        steps.push(Step::Status);
    }
    steps.push(Step::Review);

    let mut at = 0;
    loop {
        let forward = match steps[at] {
            Step::Movement => {
                use mappings::Input::{Knob, RelativeKnob};
                let adjusted = match mapping.input {
                    Knob { step } => number(
                        ui,
                        "Absolute knob movement step (one pulse maximum per MIDI sample)",
                        i32::from(step),
                        1,
                        127,
                    )?
                    .map(|step| Knob { step: step as u8 }),
                    RelativeKnob { step } => {
                        number(ui, "Relative knob pulses per tick", i32::from(step), 1, 8)?
                            .map(|step| RelativeKnob { step: step as u8 })
                    }
                    _ => unreachable!("movement is only for knobs"),
                };
                adjusted.map(|input| mapping.input = input).is_some()
            }
            Step::Label => ui
                .label(mapping.control, current)?
                .map(|label| mapping.label = label)
                .is_some(),
            Step::Feedback => feedback_menu(
                ui,
                mapping.feedback,
                saved.is_some_and(|m| m.feedback == mapping.feedback),
                false,
            )?
            .map(|feedback| mapping.feedback = feedback)
            .is_some(),
            Step::FireWhen => choose_at(
                ui,
                "Fire when",
                &mark_saved(
                    strings(&[
                        "Pressed",
                        "Held for 1 second (risky; early release sends nothing)",
                        "Back",
                    ]),
                    saved.map(|m| usize::from(m.risky)),
                ),
                usize::from(mapping.risky),
            )?
            .filter(|row| *row < 2)
            .map(|row| mapping.risky = row == 1)
            .is_some(),
            Step::Status => choose_at(
                ui,
                "Status feedback in the live pane (sent, running, stopped, failed)",
                &mark_saved(
                    strings(&["Off", "On", "Back"]),
                    saved.map(|m| usize::from(m.status)),
                ),
                usize::from(mapping.status),
            )?
            .filter(|row| *row < 2)
            .map(|row| mapping.status = row == 1)
            .is_some(),
            Step::Review => {
                name_windows(&mut mapping, ui.program().as_ref());
                let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
                let valid = mapping.validate().and_then(|()| {
                    for (_, dir) in mapping.action.commands() {
                        mappings::absolute_directory(dir, &config)?;
                    }
                    Ok(())
                });
                if let Err(error) = valid {
                    not_saved(ui, &stage(Stage::Validation)(error))?;
                    if at == 0 {
                        return Ok(None);
                    }
                    at -= 1;
                    continue;
                }
                let replaces = match guide_restore(path, profile, mapping.context, mapping.control)
                    .as_deref()
                {
                    Some(GUIDE_RESTORE) => "\nReplaces the 1 s lock hold; Xbox + D-pad still cycles profiles. Remove it to bring it back (7 Xbox › Restore Xbox button defaults clears them all).".into(),
                    Some(row) => format!("\nXbox + D-pad still cycles profiles. Remove it and choose “{row}”."),
                    None => String::new(),
                };
                match question(
                    ui,
                    &format!(
                        "Review: {}{replaces}",
                        mapping_label(&mapping, ui.program().as_ref(), Some(&config.agents))
                    ),
                    &strings(&["Save and configure another", "Save and finish", "Back"]),
                )? {
                    Some(choice @ (0 | 1)) => return Ok(Some((mapping, choice == 1))),
                    _ => false,
                }
            }
        };
        if forward {
            at += 1;
        } else if at == 0 {
            return Ok(None);
        } else {
            at -= 1;
        }
    }
}

fn configure_steps(
    ui: &mut impl Ui,
    path: &Path,
    current: &mut Vec<Mapping>,
    profile: Option<&str>,
) -> Result<()> {
    'control: loop {
        // v7.7 ticket 243: this config's agents, for the labels (read-only peek).
        let agents = mappings::read_config(path).ok().map(|c| c.agents);
        let Some(action) = configure_choice(ui)? else {
            return Ok(());
        };
        if action == 7 {
            return Ok(());
        }
        // v7 ticket 45: a Learn page (0 pad, 1 piano key, 2 knob, 3 joystick, 4 Xbox button)
        // takes whatever is pressed or moved and goes on as that kind.
        let mut page = action;
        let mut motion = None;
        let learned = if page < 5 {
            let Some(target) = learn_target(ui, page, current, profile)? else {
                continue;
            };
            page = target.page;
            motion = target.motion;
            Some((target.control, target.context))
        } else if matches!(page, 8..=10) {
            if profile.is_some() {
                choose(
                    ui,
                    "Keyboard and button-device keys are set in Default only.",
                    &strings(&["Back"]),
                )?;
                continue;
            }
            if page == 9 && !ui.enroll_button_device(path)? {
                continue;
            }
            let Some(control) = learn_key_target(ui, current, page == 8)? else {
                continue;
            };
            Some((control, mappings::Context::Buttons))
        } else {
            None
        };
        let layer_buttons = ui.layer_buttons();
        let mut chose_default = false;
        let (mut pad, pad_context) = if let Some(learned) = learned {
            learned
        } else {
            let favourites = mappings::load_config(path)
                .map(|c| c.favourites)
                .unwrap_or_default();
            // v7 ticket 111: the built-in Xbox defaults not changed yet are listed too, marked
            // default (they apply to Default only, on layer 1).
            // v7.8 ticket 22: in the Xbox program in use: they apply in every program until a
            // button is saved there (v7 ticket 115, `gamepad::layout_in`).
            // v7.8 ticket 39: with or without a controller, so they can be set up before
            // plugging it in.
            let is_xbox = |m: &Mapping| m.control.message == crate::Message::Button;
            let defaults = if profile.is_none() {
                let context = mappings::Context::xbox(ui.xbox_program(), 1);
                crate::gamepad::default_layout()
                    .into_iter()
                    .filter(|d| {
                        !crate::gamepad::is_layer_key(d.control, &layer_buttons)
                            && !current
                                .iter()
                                .any(|m| m.context == context && m.control == d.control)
                    })
                    .map(|mut d| {
                        d.context = context;
                        d
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            // v7 ticket 109: Xbox and MIDI assignments are listed apart; with both saved,
            // the device comes first.
            let all = saved_list(current, ui.context(), ui.xbox_program(), &favourites)
                .into_iter()
                .map(|(m, star)| (m, star, false))
                .chain(defaults.iter().map(|m| (m, false, true)))
                .collect::<Vec<_>>();
            let (midi_n, xbox_n) = (
                all.iter().filter(|(m, _, _)| !is_xbox(m)).count(),
                all.iter().filter(|(m, _, _)| is_xbox(m)).count(),
            );
            // v7.8 ticket 39: no controller and no Xbox assignment saved (an Akai-only user):
            // no device question; the defaults are listed after the MIDI assignments.
            let ask_device = ui.xbox_connected() || current.iter().any(is_xbox);
            let want_xbox = if midi_n > 0 && xbox_n > 0 && ask_device {
                let devices = vec![
                    format!("MIDI keyboard ({midi_n})"),
                    format!("Xbox controller ({xbox_n})"),
                ];
                let Some(device) = choose(ui, "Saved assignments: which device?", &devices)? else {
                    continue;
                };
                Some(device == 1)
            } else {
                None
            };
            let list = all
                .into_iter()
                .filter(|(m, _, _)| want_xbox.is_none_or(|x| is_xbox(m) == x))
                .collect::<Vec<_>>();
            let xbox_name = mappings::load_config(path)
                .map(|c| mappings::xbox_program_name(&c, ui.xbox_program()))
                .unwrap_or_else(|_| format!("Program {}", ui.xbox_program()));
            let title = match want_xbox {
                Some(true) => format!("Saved assignments · Xbox controller · {xbox_name}"),
                Some(false) => "Saved assignments · MIDI keyboard".into(),
                None => "Saved assignments".into(),
            };
            let mut rows = list
                .iter()
                .map(|(m, star, default)| {
                    format!(
                        "{}{}{}",
                        if *star { "★ " } else { "" },
                        match (
                            default,
                            builtin_default(profile, m.context, m.control, &layer_buttons)
                        ) {
                            (true, _) => "(default) ",
                            (false, Some(_)) => "(changed default) ", // v7.8 ticket 22
                            (false, None) => "",
                        },
                        mapping_label(m, ui.program().as_ref(), agents.as_deref())
                    )
                })
                .collect::<Vec<_>>();
            // v9 ticket 11: only what is saved can be removed; a built-in default is silenced alone.
            let saved = (list.iter().zip(&rows))
                .filter(|((_, _, default), _)| !default)
                .map(|((m, _, _), row)| ((*m).clone(), row.clone()))
                .collect::<Vec<_>>();
            let several = usize::from(action == 6 && saved.len() > 1);
            if several == 1 {
                rows.insert(0, remove_many::ROW.into());
            }
            let Some(index) = choose(ui, &title, &rows)? else {
                continue;
            };
            let Some(index) = index.checked_sub(several) else {
                remove_many::remove_many(ui, path, current, profile, saved)?;
                continue;
            };
            let (chosen, _, default) = list[index];
            chose_default = default;
            (chosen.control, chosen.context)
        };
        let existing = current
            .iter()
            .find(|m| m.context == pad_context && m.control == pad)
            .map(|m| mapping_label(m, ui.program().as_ref(), agents.as_deref()))
            .or_else(|| {
                // v7.8 ticket 22: an unchanged built-in default reads as what it does.
                (chose_default.then(|| builtin_default(profile, pad_context, pad, &layer_buttons)))
                    .flatten()
                    .map(|mut d| {
                        d.context = pad_context;
                        mapping_label(&d, ui.program().as_ref(), agents.as_deref())
                    })
            })
            .unwrap_or_else(|| {
                let name = mappings::control_name(pad, None, ui.context(), ui.program().as_ref());
                format!("{name}: unassigned")
            });
        // v7.8 ticket 20: Edit asks what changes: the action (as before) or the control.
        if action == 5 {
            // v7.8 ticket 22: a changed built-in default can go back to it from here too.
            // v7.9 ticket 61: the Xbox button's built-in behaviour, likewise.
            let guide = guide_restore(path, profile, pad_context, pad);
            let builtin = guide.as_deref() == Some(GUIDE_RESTORE);
            let changed_default = builtin_default(profile, pad_context, pad, &layer_buttons)
                .filter(|_| !chose_default)
                .map(|d| format!("Reset to default ({})", d.action_label()))
                .or(guide.clone());
            let mut rows = strings(&["Change action", "Change mapped input"]);
            rows.extend(changed_default.clone());
            match choose(ui, &format!("Edit {existing}"), &rows)? {
                Some(0) => {}
                Some(1) => {
                    if change_input(ui, path, current, profile, pad, pad_context)? {
                        return Ok(());
                    }
                    continue;
                }
                Some(_) => {
                    let asked = match &guide {
                        _ if builtin => format!(
                            "Restore Xbox button default? {existing} is cleared; then {GUIDE_BUILTIN}."
                        ),
                        // v7.9 ticket 115: the Default's own assignment shows through.
                        Some(row) => format!("{row}? {existing} is cleared from this profile."),
                        None => format!(
                            "{}? {existing} is replaced.",
                            changed_default.unwrap_or_default()
                        ),
                    };
                    let confirm = match &guide {
                        _ if builtin => "Restore",
                        Some(_) => "Use it",
                        None => "Reset",
                    };
                    if question(ui, &asked, &strings(&["Cancel", confirm]))? == Some(1) {
                        commit(path, current, pad, pad_context, None, profile)
                            .map_err(stage(Stage::FileIo))?;
                        ui.applied().map_err(stage(Stage::ControllerIo))?;
                    }
                    continue;
                }
                None => continue,
            }
        }
        if action == 6 {
            // v7 ticket 111: removing a built-in default silences it (saved as no action);
            // removing a changed button that has a default brings the default back.
            let default = builtin_default(profile, pad_context, pad, &layer_buttons);
            if chose_default {
                let keys = default
                    .as_ref()
                    .map(Mapping::action_label)
                    .unwrap_or_default();
                if choose(
                    ui,
                    &format!(
                        "Silence {} (built-in default: {keys})? It then does nothing until you change it or reset it to default.",
                        pad.label()
                    ),
                    &strings(&["Cancel", "Silence it"]),
                )? == Some(1)
                {
                    let mut silent = Mapping::new_action(
                        pad,
                        mappings::Input::Pad,
                        crate::actions::Action::Nothing,
                    )
                    .map_err(stage(Stage::Validation))?;
                    silent.context = pad_context; // v7.8 ticket 22: the program it was listed in
                    commit(path, current, pad, pad_context, Some(silent), profile)
                        .map_err(stage(Stage::FileIo))?;
                    ui.applied().map_err(stage(Stage::ControllerIo))?;
                }
                continue;
            }
            let remove = match &default {
                Some(d) => format!("Reset to default ({})", d.action_label()),
                // v7.9 ticket 61: removing it brings the Xbox button's built-in behaviour back.
                // v7.9 ticket 115: in a profile, the Default's own one, named.
                None => guide_restore(path, profile, pad_context, pad)
                    .unwrap_or_else(|| "Remove assignment".into()),
            };
            if question(
                ui,
                &format!("Remove {existing}?"),
                &strings(&["Cancel", remove.as_str()]),
            )? == Some(1)
            {
                commit(path, current, pad, pad_context, None, profile)
                    .map_err(stage(Stage::FileIo))?;
                ui.applied().map_err(stage(Stage::ControllerIo))?;
            }
            continue;
        }
        let mut saved = current
            .iter()
            .find(|m| m.context == pad_context && m.control == pad)
            .cloned();
        let input = motion
            .as_ref()
            .map(|(_, input, _)| *input)
            .or_else(|| {
                current
                    .iter()
                    .find(|m| m.context == pad_context && m.control == pad)
                    .map(|m| m.input)
            })
            .unwrap_or(if page == 1 {
                mappings::Input::Piano
            } else {
                mappings::Input::Pad
            });
        if (page == 1 && input != mappings::Input::Piano)
            || (page == 0 && input != mappings::Input::Pad)
        {
            return Err("validation: pad/piano source collision; this emitted note is already assigned as another control family".into());
        }
        if input == mappings::Input::Piano
            && let Some(refused) = piano_refusal(path, current, ui.context())?
        {
            // Refused before any change: a note, not an operation failure that pauses.
            choose(ui, &format!("Not saved: {refused}"), &strings(&["Back"]))?;
            continue;
        }
        // v7.9 ticket 28: Learn may give a pad or key a hold or a double-tap. Ticket 272: a
        // pedal too, only when the saved control is a pedal (not a knob there).
        let presses = {
            use crate::gamepad::{Press, with_press};
            let pedal = input == mappings::Input::Pedal
                && saved
                    .as_ref()
                    .is_none_or(|m| m.input == mappings::Input::Pedal);
            let note = pad.message == crate::Message::Note || pedal;
            match action != 5 && note && crate::gamepad::takes_presses(pad) {
                true => [
                    (Press::Hold, "Give it a hold"),
                    (Press::Double, "Give it a double-tap"),
                ]
                .map(|(press, name)| {
                    let control = with_press(pad, press);
                    let now = (current.iter())
                        .find(|m| m.context == pad_context && m.control == control)
                        .map_or_else(|| "unassigned".into(), Mapping::action_label);
                    (control, format!("{name} ({now})"))
                })
                .to_vec(),
                false => Vec::new(),
            }
        };
        // Learning an assigned control replaces it only after an explicit choice (ticket 05).
        if action != 5 && saved.is_some() {
            let mut options = strings(&["Cancel", "Replace"]);
            options.extend(presses.iter().map(|(_, row)| row.clone()));
            let title = match presses.is_empty() {
                true => format!(
                    "Already assigned: {existing}\nReplace it? Nothing changes until you save."
                ),
                false => format!(
                    "Already assigned: {existing}\nReplace it, or give it a hold or double-tap? With either, a press waits to tell them apart (Hold time and Double-tap time in Xbox tuning set how long, for pads and pedals too). Nothing changes until you save."
                ),
            };
            match question(ui, &title, &options)? {
                Some(1) => {}
                Some(i) if i >= 2 => {
                    pad = presses[i - 2].0;
                    saved = (current.iter())
                        .find(|m| m.context == pad_context && m.control == pad)
                        .cloned();
                }
                _ => continue,
            }
        }
        // v7.9 ticket 273: a free pad's hold and double-tap, last in the family list (until
        // one is picked); nothing changes until the user saves.
        let mut free_presses = match saved {
            None => presses,
            Some(_) => Vec::new(),
        };
        let mut picked = None; // the tap and its rows, while a free press is picked
        // Ticket 293: a pedal by its learned label (a CC alone reads "cc channel …").
        let program = ui.program();
        let named = |control: Control| match (&motion, input) {
            (Some((_, _, label)), mappings::Input::Pedal) => {
                let press = match crate::gamepad::press_of(control) {
                    Some(crate::gamepad::Press::Hold) => " hold",
                    Some(crate::gamepad::Press::Double) => " double-tap",
                    _ => "",
                };
                format!("{label}{press}")
            }
            (_, mappings::Input::Pad) => {
                let saved = current.iter().filter(|m| {
                    m.input == input
                        && m.context == pad_context
                        && m.control.message == control.message
                        && m.control.channel == control.channel
                        && m.control.id == control.id
                });
                mappings::pad_display_name(control, pad_context, None, program.as_ref())
                    .or_else(|| {
                        saved
                            .clone()
                            .filter(|m| m.control == control)
                            .chain(saved.filter(|m| m.control != control))
                            .find_map(|m| {
                                mappings::pad_display_name(
                                    control,
                                    pad_context,
                                    Some(&m.label),
                                    None,
                                )
                            })
                    })
                    .unwrap_or_else(|| control.label())
            }
            _ => control.label(),
        };
        let mut selected_family = saved.as_ref().map(action_family);
        let mut browsing_favourites = false;
        loop {
            JUMP.with(|j| j.borrow_mut().take()); // a jump never outlives its choice
            // v7.8 ticket 18: families star with F (★ first); "★ Favourites" lists every starred
            // action this control can take, and opens its family on that row.
            let offered = families(input);
            let stars = mappings::load_config(path)
                .map(|c| c.favourites)
                .unwrap_or_default();
            let starred_actions = stars
                .iter()
                .filter_map(|k| starred_action(k))
                .filter(|(f, _)| offered.contains(f))
                .map(|(f, l)| (f, l.to_owned()))
                .collect::<Vec<_>>();
            let top = usize::from(!starred_actions.is_empty());
            let mut rows = offered
                .iter()
                .map(|f| (FAMILIES[*f].to_string(), family_star(*f)))
                .collect::<Vec<_>>();
            if top == 1 {
                let label = format!("★ Favourites ({} starred actions)", starred_actions.len());
                rows.insert(0, (label, String::new()));
            }
            rows.extend(
                free_presses
                    .iter()
                    .map(|(_, row)| (row.clone(), String::new())),
            );
            let row_of = |family: Option<usize>| {
                (family.and_then(|f| offered.iter().position(|o| *o == f))).map(|i| i + top)
            };
            let at = row_of(selected_family);
            let saved_row = row_of(saved.as_ref().map(action_family));
            let family = if browsing_favourites {
                match choose_favourite(ui, path, &starred_actions)? {
                    Some(family) => family,
                    None => {
                        browsing_favourites = false;
                        continue;
                    }
                }
            } else {
                // Ticket 273: a hold or double-tap picked here says so.
                // Ticket 287: a tap names its assigned hold and double-tap (a press waits).
                let name = named(pad);
                let title = match crate::gamepad::press_of(pad) {
                    Some(_) => format!("Action family for {name}"),
                    None => {
                        use crate::gamepad::{Press, with_press};
                        let presses = [(Press::Hold, "hold"), (Press::Double, "double-tap")]
                            .into_iter()
                            .filter(|_| crate::gamepad::takes_presses(pad))
                            .filter_map(|(press, what)| {
                                let control = with_press(pad, press);
                                (current.iter())
                                    .find(|m| m.context == pad_context && m.control == control)
                                    .map(|m| format!(" · {what}: {}", m.action_label()))
                            })
                            .collect::<String>();
                        match presses.is_empty() {
                            true => "Action family".into(),
                            false => format!("Action family for {name}{presses}"),
                        }
                    }
                };
                let Some(row) = choose_starred(ui, path, &title, &rows, at, saved_row)? else {
                    // Back from a free pad's hold or double-tap: its tap and rows again.
                    if let Some((tap, rows)) = picked.take() {
                        (pad, saved, selected_family, free_presses) = (tap, None, None, rows);
                        continue;
                    }
                    continue 'control;
                };
                if top == 1 && row == 0 {
                    browsing_favourites = true;
                    continue;
                }
                let free = (row - top).checked_sub(offered.len());
                if let Some(&(control, _)) = free.and_then(|i| free_presses.get(i)) {
                    let existing = (current.iter())
                        .find(|m| m.context == pad_context && m.control == control)
                        .cloned();
                    // Ticket 05: an assigned one is replaced only after an explicit choice.
                    if let Some(m) = &existing {
                        let title = format!(
                            "Already assigned: {}: {}\nReplace it? Nothing changes until you save.",
                            named(control),
                            m.action_label()
                        );
                        if question(ui, &title, &strings(&["Cancel", "Replace"]))? != Some(1) {
                            continue;
                        }
                    }
                    picked = Some((pad, std::mem::take(&mut free_presses)));
                    pad = control;
                    saved = existing;
                    selected_family = saved.as_ref().map(action_family);
                    continue;
                }
                offered[row - top]
            };
            selected_family = Some(family);
            let mut mapping = match assignment_action(ui, path, pad, input, family, saved.as_ref())
            {
                Ok(Some(mapping)) => mapping,
                Ok(None) => continue,
                Err(error) if error.to_string().starts_with("validation: ") => {
                    not_saved(ui, &error)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            mapping.context = pad_context;
            mapping.input = input;
            let Some((mapping, finish)) = review_assignment(
                ui,
                path,
                current,
                mapping,
                saved.as_ref(),
                motion.as_ref().map(|(_, _, label)| label.as_str()),
                family,
                profile,
            )?
            else {
                continue;
            };
            commit(path, current, pad, mapping.context, Some(mapping), profile)
                .map_err(stage(Stage::FileIo))?;
            ui.applied().map_err(stage(Stage::ControllerIo))?;
            if finish {
                return Ok(());
            }
            break;
        }
    }
}

pub fn daemon(path: &Path, current: Vec<Mapping>) -> Result<()> {
    let mut ui = Terminal::open_mode(path, true)?;
    crash::guarded(&mut ui, |ui| daemon_in(ui, path, current))
}
fn daemon_in(ui: &mut Terminal, path: &Path, current: Vec<Mapping>) -> Result<()> {
    let config = mappings::load_config(path)?;
    ui.xbox_program = config.xbox_startup_program;
    ui.idle = config.idle;
    ui.dictation.set_start_enabled(config.start_flow);
    ui.run_mappings = current
        .iter()
        .filter(|m| m.context == mappings::Context::FIRST)
        .cloned()
        .collect();
    ui.modes.context_verified = false;
    ui.follow_programs = true;
    ui.use_device(&config, &current)?;
    ui.open_gamepad();
    ui.follow_apps = true;
    // v7.7 ticket 224: the run state for `startup-status`, written on each change.
    ui.run_state_file = crate::status::state_dir().ok().map(|d| d.join(RUN_STATE));
    let flow_ready = ui.retry_flow_startup(
        Duration::from_secs(5),
        Duration::from_secs(60),
        Terminal::startup_flow,
    )?;
    if ui.dictation.missing() {
        eprintln!("Wispr Flow not installed; automatic startup skipped.");
    }
    if flow_ready {
        ui.wants_run(ModeCause::Started);
        ui.start_device()?;
    }
    ui.at_menu = true;
    let mut previous = String::new();
    // v7.8 ticket 27: a watcher that couldn't start goes to the journal once.
    let mut watcher_noted = false;
    while !ui.stop.load(Ordering::Relaxed) {
        if let Err(error) = ui.tick() {
            if ui.stop.load(Ordering::Relaxed) {
                break;
            }
            return Err(error);
        }
        let status = format!(
            "{} {} | {} | {} | {}",
            mappings::program_label(ui.context),
            if ui.modes.context_verified {
                "verified"
            } else {
                "unverified"
            },
            ui.output
                .as_ref()
                .map(|o| o.keyboard.status(|control| ui.name(control)))
                .unwrap_or_default(),
            ui.notice,
            ui.error,
        ) + &ui
            .status_lines()
            .iter()
            .map(|line| format!(" | {line}"))
            .collect::<String>(); // no screen in the service: status feedback goes to the journal
        if status != previous {
            eprintln!("{status}");
            previous = status;
        }
        ui.write_state(ui.run_state());
        // v7.8 ticket 27: a MIDI or Xbox event ends the wait at once; else the next turn in 20 ms.
        crate::wake::wait(Duration::from_millis(20));
        if let (false, Some(why)) = (watcher_noted, crate::wake::watcher_error()) {
            eprintln!("{}", crate::wake::line(Err(why.to_owned())));
            watcher_noted = true;
        }
    }
    if let Some(file) = &ui.run_state_file {
        let _ = std::fs::remove_file(file); // stopped: nothing to report
    }
    ui.pause(PauseCause::ServiceStopped)
}

// Command pane groups (SPEC-UI). Numbers are the command ids `start` dispatches on.
/// Opens tab row `id` (`SETTING..`): one Settings row, or one row of the Agents, Prompts,
/// Saved prompt sequences, App profiles or Xbox tuning lists, as those lists do.
fn tab_row(ui: &mut impl Ui, path: &Path, id: usize) -> Result<()> {
    let (block, row) = (id / ROWS * ROWS, id % ROWS);
    if let Some(kind) = ask_kind(block) {
        return match ask_for(ui, path, kind) {
            Err(error) => not_saved(ui, &error),
            ok => ok,
        };
    }
    match block {
        0 => setting(ui, path, id - SETTING),
        AGENT => agent_choice(ui, path, row),
        PROMPT => prompt_choice(ui, path, row),
        SEQUENCE => sequence_choice(ui, path, row),
        PROFILE => profile_choice(ui, path, row),
        DELETED_SKILLS => match deleted_skills(ui, path) {
            Err(error) => not_saved(ui, &error),
            ok => ok,
        },
        INSTALL_AGENT => match install_agent(ui, path, row) {
            Err(error) => not_saved(ui, &error),
            ok => ok,
        },
        DEFAULT_AGENT_SWITCH => match next_agent(ui, path) {
            Err(error) => not_saved(ui, &error),
            ok => ok,
        },
        SHARE_SWITCH => match switch_share(path) {
            Err(error) => not_saved(ui, &error),
            ok => ok,
        },
        _ => match tuning_choice(ui, path, row) {
            Err(error) => not_saved(ui, &error),
            ok => ok,
        },
    }
}
/// v7.7 ticket 155: "What moved in 7.7": one line per old name (`old → tab`), a list that
/// scrolls; Enter on a line returns its tab, Esc closes.
fn what_moved(ui: &mut impl Ui) -> Result<Option<usize>> {
    let lines = MOVED
        .iter()
        .map(|(old, tab, _)| format!("{old} → {}", TABS[*tab].0))
        .collect::<Vec<_>>();
    let title = "What moved in 7.7: every command and setting is still here, on a tab. Enter goes there · Esc closes · Find (/) knows the old names · again from 8 System › About";
    Ok(choose(ui, title, &lines)?.map(|index| MOVED[index].1))
}
/// v7.7 ticket 155: "What moved in 7.7" once: shown while the config hasn't seen it (a v32
/// or older file, or `seen-7.7 off`); closing it saves `seen-7.7 on` (an atomic save; a
/// failed save shows it again next time). Returns the tab picked in it, if any.
fn what_moved_once(ui: &mut impl Ui, path: &Path) -> Result<Option<usize>> {
    let mut config = mappings::load_config(path)?;
    if config.look.seen_moved {
        return Ok(None);
    }
    let picked = what_moved(ui)?;
    config.look.seen_moved = true;
    mappings::save_config(path, &config)?;
    Ok(picked)
}
/// v7.9 ticket 315: the first start after the update marks it seen (an atomic save; a failed
/// save tries again next time) and, when the Xbox button's tap is mapped without its hold,
/// says a hold now locks. A config that loaded a value as its default (`look.notice`) isn't
/// saved over: it tries again next time.
fn xbox_lock_notice_once(path: &Path) -> Result<Option<&'static str>> {
    let mut config = mappings::load_config(path)?;
    if config.look.seen_xbox_lock {
        return Ok(None);
    }
    config.look.seen_xbox_lock = true;
    if config.look.notice.is_none() {
        mappings::save_config(path, &config)?;
    }
    Ok(mappings::xbox_tap_keeps_lock(&config).then_some(
        "Xbox button: holding it 1 s now locks the profile even with its tap mapped; map its hold to turn the lock off",
    ))
}
/// The tabbed command screen (v7.7 ticket 150). Tab / → next tab, Shift+Tab / ← previous,
/// 1–9 and 0 jump; ↑↓ move through the tab's rows and wrap. Switching tabs is not a
/// transition: nothing is released or drained, and controls keep firing. Esc quits as before.
/// On Live (ticket 151) Enter on an agent goes to it and the view switch saves at once.
fn command_menu(ui: &mut Terminal) -> Result<Option<usize>> {
    loop {
        // Keep the displayed Problems rows stable until the key for this frame is handled.
        if ui.tab == 7 {
            if ui.problems_at.is_none_or(|at| at.elapsed() >= STATUS_EVERY) {
                ui.read_problems();
            }
            ui.take_shortcut_clashes();
        }
        // Refresh Prompts before capturing the displayed row's name and category.
        if ui.tab == 3 {
            ui.tick()?;
        }
        let running = ui.modes.wanted_run;
        let targets = (ui.tab_panes(ui.tab, 80, usize::MAX).into_iter())
            .flat_map(|(_, entries)| entries.into_iter().map(|(_, open)| open))
            .collect::<Vec<_>>();
        let agents = if ui.tab == 0 {
            ui.agent_rows()
        } else {
            Vec::new()
        };
        let opens = targets.iter().map(Option::is_some).collect::<Vec<_>>();
        // v7.7 ticket 205: until a key reaches Live, a stray Enter goes to the most urgent
        // agent (rows are sorted most urgent first) or releases held keys; it never pauses.
        if ui.tab == 0 && ui.live_start {
            let first =
                |want: fn(&Open) -> bool| targets.iter().position(|t| t.as_ref().is_some_and(want));
            if let Some(row) = first(|t| matches!(t, Open::Agent(_)))
                .or_else(|| first(|t| matches!(t, Open::Command(5))))
            {
                ui.menu = row;
            }
        }
        ui.menu = ui.menu.min(targets.len() - 1);
        if !opens[ui.menu] {
            ui.menu = next_row(&opens, ui.menu, 1).unwrap_or(ui.menu);
        }
        let prompt_move = if ui.tab == 3 {
            let picked = ui.prompt_category_move(targets[ui.menu]);
            ui.prompt_move_hint = picked.is_some();
            ui.draw_frame("")?;
            picked
        } else {
            ui.prompt_move_hint = false;
            ui.draw("")?;
            None
        };
        // v7.7 ticket 159: a click on a tab switches to it; on a row it does what Enter does.
        // v7.7 ticket 204: how the row is opened, for a pause's cause. Find leaves "Find"
        // until the cursor moves; a click is a click.
        let key = match ui.key()? {
            Some(Key::Click(column, row)) => match ui.clicked(column, row) {
                Some(Clicked::Tab(tab)) => Some(Key::Character(b"1234567890"[tab])),
                Some(Clicked::Entry(entry)) => {
                    ui.menu = entry;
                    ui.opened_by = Opener::Click;
                    Some(Key::Enter)
                }
                None => None,
            },
            Some(Key::Enter) if ui.opened_by != Opener::Find => {
                ui.opened_by = Opener::Enter;
                Some(Key::Enter)
            }
            Some(Key::Enter) => Some(Key::Enter),
            key => {
                if key.is_some() {
                    ui.opened_by = Opener::Enter;
                }
                key
            }
        };
        if ui.tab == 0 && key.is_some() {
            ui.live_start = false;
        }
        let tab = match key {
            Some(Key::Tab | Key::Right | Key::PageDown) => (ui.tab + 1) % TABS.len(),
            Some(Key::BackTab | Key::Left | Key::PageUp) => (ui.tab + TABS.len() - 1) % TABS.len(),
            Some(Key::Character(digit @ b'0'..=b'9')) => (usize::from(digit - b'0') + 9) % 10,
            Some(Key::Up) => {
                ui.menu = next_row(&opens, ui.menu, opens.len() - 1).unwrap_or(ui.menu);
                continue;
            }
            Some(Key::Down) => {
                ui.menu = next_row(&opens, ui.menu, 1).unwrap_or(ui.menu);
                continue;
            }
            Some(Key::Enter) if ui.modes.wanted_run == running => {
                match targets[ui.menu] {
                    Some(Open::Command(command)) => return Ok(Some(command)),
                    Some(Open::Agent(number)) => {
                        if let Some(row) = agents.get(number)
                            && let Err(error) = ui.go_to_agent(row)
                        {
                            ui.notice = format!("go to agent {}: {error}", row.name);
                        }
                    }
                    Some(Open::AgentsView) => {
                        if let Err(error) = ui.switch_agents_view() {
                            ui.notice = format!("config: {error}; nothing saved");
                        }
                    }
                    Some(Open::Theme(index)) => {
                        if let Err(error) = ui.pick_theme(index) {
                            ui.notice = format!("config: {error}; nothing saved");
                        }
                    }
                    Some(Open::MapBank) => ui.pages.map_bank_b = !ui.pages.map_bank_b,
                    // v7.9 ticket 11: Layer 1, 2, … up to the last layer with a button.
                    Some(Open::MapLayer) => {
                        let last = ui
                            .pages
                            .view
                            .as_ref()
                            .map_or(2, |c| c.tuning.layers.len() + 1);
                        ui.pages.map_layer = if usize::from(ui.pages.map_layer) >= last {
                            1
                        } else {
                            ui.pages.map_layer + 1
                        };
                    }
                    Some(Open::InstallSkills) => {
                        ui.notice = match home_dir() {
                            Some(home) => crate::runtime::install_skills(&home)
                                .unwrap_or_else(|e| format!("{e}; nothing deleted")),
                            None => "install skills: HOME is not set; nothing written".into(),
                        };
                        ui.read_view(None);
                    }
                    Some(Open::Problem(index)) => {
                        ui.at_menu = false;
                        let fixed = ui.fix_problem(index);
                        ui.at_menu = true;
                        if let Err(error) = fixed {
                            ui.notice = error.to_string();
                        }
                    }
                    Some(Open::WhatMoved) => {
                        ui.at_menu = false;
                        let picked = what_moved(ui);
                        ui.at_menu = true;
                        if let Some(tab) = picked? {
                            ui.tab = tab;
                            ui.menu = 0;
                            ui.read_view(None);
                        }
                    }
                    None => {}
                }
                continue;
            }
            Some(Key::Escape) if ui.pages.focus => {
                ui.pages.focus = false;
                ui.menu = 0;
                continue;
            }
            Some(Key::Character(b'z')) => {
                ui.pages.focus = !ui.pages.focus;
                ui.menu = 0;
                continue;
            }
            // v7.9 ticket 26: Ⓑ goes back; the tab menu has nothing to go back to, so it
            // never quits from the controller.
            Some(Key::Escape) if ui.pad_key => {
                ui.notice = "Ⓑ doesn't quit: pick Quit, or press Esc on the keyboard".into();
                continue;
            }
            Some(Key::Escape) => return Ok(None),
            Some(Key::Character(b'f' | b'F')) if ui.tab == 5 => {
                if let Some(Open::Command(command)) = targets[ui.menu] {
                    ui.star_profile(command);
                }
                continue;
            }
            Some(Key::Character(b'm' | b'M')) if let Some(picked) = &prompt_move => {
                ui.notice = match ui.move_prompt_to_next_category(picked) {
                    Ok(notice) => notice,
                    Err(error) => {
                        ui.read_view(None);
                        format!("{error}; nothing saved")
                    }
                };
                continue;
            }
            Some(Key::Character(b'/')) => {
                ui.find()?;
                continue;
            }
            _ => continue,
        };
        // v7.7 ticket 177: back on a tab, its row again (the loop moves it on when that row no
        // longer opens anything).
        ui.tab_rows[ui.tab] = ui.menu;
        ui.tab = tab;
        ui.menu = ui.tab_rows[tab];
        ui.read_view(None); // 7 Xbox reads its rows when opened
    }
}

/// Ctrl+C (or SIGTERM/SIGHUP) ends the session through this error once keys are released.
const STOPPED: &str = "session stopped; terminal restored";
/// A signal-requested stop is a normal quit, not a failure (exit 0, no error line).
fn quiet_stop(result: Result<()>) -> Result<()> {
    match result {
        Err(error) if error.to_string() == STOPPED => Ok(()),
        result => result,
    }
}
pub fn start(path: &Path, current: Vec<Mapping>, initial: &str) -> Result<()> {
    quiet_stop(session(path, current, initial))
}
fn session(path: &Path, current: Vec<Mapping>, initial: &str) -> Result<()> {
    let mut ui = Terminal::open(path)?;
    crash::guarded(&mut ui, |ui| session_in(ui, path, current, initial))
}
fn session_in(
    ui: &mut Terminal,
    path: &Path,
    mut current: Vec<Mapping>,
    initial: &str,
) -> Result<()> {
    let config = mappings::load_config(path)?;
    ui.xbox_program = config.xbox_startup_program;
    // v7.7 ticket 149: a saved value this build doesn't know loaded as its default.
    let look_notice = config.look.notice.clone();
    if let Some(notice) = &look_notice {
        ui.notice = notice.clone();
    }
    ui.idle = config.idle;
    ui.dictation.set_start_enabled(config.start_flow);
    ui.run_mappings = ui.context_mappings(&current);
    if initial == "detect" {
        ui.open_gamepad(); // v7 ticket 44: before, detect never saw the Xbox controller
        return ui.detect();
    }
    ui.use_device(&config, &current)?;
    if initial == "configure" {
        return configure(ui, path, &mut current);
    }
    ui.modes.context_verified = false;
    ui.follow_programs = true;
    ui.use_device(&config, &current)?;
    ui.open_gamepad();
    // v7.9 ticket 315: kept in front of later status notices, as the controller's own is.
    let lock = match xbox_lock_notice_once(path) {
        Ok(lock) => lock.map(str::to_owned),
        Err(error) => Some(format!(
            "config: {error}; the Xbox lock notice shows next time"
        )),
    };
    // v9 ticket 11: and so are the config's warnings.
    let warned = crate::config_command::start_notice(&config, path);
    if let Some(lock) = (lock.into_iter().chain(warned)).reduce(|a, b| format!("{a} · {b}")) {
        ui.notice = match ui.notice.as_str() {
            "" => lock,
            ready => format!("{ready} · {lock}"),
        };
        ui.xbox_notice = ui.notice.clone();
    }
    ui.follow_apps = true;
    let xbox = std::mem::take(&mut ui.notice);
    let flow_ready = match ui.startup_flow() {
        Ok(()) => true,
        Err(error) => {
            ui.pause(PauseCause::FlowStartupFailed)?;
            ui.error = format!("Automatic Flow startup failed: {error}");
            false
        }
    };
    // v7.8 ticket 72: Flow's startup notice comes after the Xbox controller's, not over it.
    let flow = std::mem::replace(&mut ui.notice, xbox);
    if !flow.is_empty() {
        ui.status_notice(flow);
    }
    if (initial == "run" || initial == "session") && flow_ready {
        ui.wants_run(ModeCause::Started);
        // v7.8 ticket 72: after open_gamepad's notice (gilrs sends no Connected for a
        // controller already there, so it is the only one that says so).
        if ui.device.is_some() {
            ui.start_device()?;
        } else {
            ui.status_notice(
                "Detecting the controller’s current program before enabling actions.".into(),
            );
        }
    }
    if let Some(notice) = look_notice.filter(|n| !ui.notice.starts_with(n.as_str())) {
        ui.notice = if ui.notice.is_empty() {
            notice
        } else {
            format!("{notice}. {}", ui.notice)
        };
    }
    // v7.7 ticket 155: after updating, where everything went, once.
    match what_moved_once(ui, path) {
        Ok(Some(tab)) => ui.tab = tab,
        Ok(None) => {}
        // v7.9 ticket 315: after, not over, the start's notices (the Xbox lock one shows once).
        Err(error) => {
            ui.notice = format!(
                "config: {error}; What moved shows again next time · {}",
                ui.notice
            )
        }
    }
    session_loop(ui, path, current)
}

fn session_loop(ui: &mut Terminal, path: &Path, mut current: Vec<Mapping>) -> Result<()> {
    loop {
        ui.run_mappings = ui.context_mappings(&current);
        ui.read_view(None); // what a command changed shows at once (v7.7 ticket 152)
        ui.at_menu = true;
        let Some(command) = command_menu(ui)? else {
            return quit_login(ui, false); // Esc quits like Quit
        };
        if dispatch_menu(ui, path, &mut current, command)? {
            return Ok(());
        }
    }
}

fn dispatch_menu(
    ui: &mut Terminal,
    path: &Path,
    current: &mut Vec<Mapping>,
    command: usize,
) -> Result<bool> {
    // v7.7 ticket 204: how this command was opened, used once.
    let opened_by = std::mem::take(&mut ui.opened_by);
    ui.at_menu = false;
    if matches!(command, 11 | 21) {
        return quit_command(ui, command == 21);
    }
    let was_running = ui.modes.wanted_run;
    // v7.7 ticket 243: this config's agents, for the labels (read-only peek).
    let agents = mappings::read_config(path).ok().map(|c| c.agents);
    let result = match command {
        0 => ui.configure(path, current),
        // v7.7 ticket 204: the key, the click, or Find's /pause that did it.
        1 if ui.modes.wanted_run => ui.pause_by(opened_by),
        1 if !ui.modes.context_verified => {
            let others = !(ui.approved_buttons.is_empty() && ui.picked_keys.is_empty());
            match resume_refused(&ui.modes, others) {
                Some(why) => choose(ui, why, &strings(&["Back"])).map(|_| ()),
                None => {
                    ui.wants_run(ModeCause::Resumed);
                    Ok(())
                }
            }
        }
        1 => ui.run(&ui.context_mappings(current)),
        2 => {
            let labels = current
                .iter()
                .map(|mapping| {
                    let label = mapping_label(mapping, ui.program().as_ref(), agents.as_deref());
                    if mapping.behavior == mappings::Behavior::Toggle {
                        let active = mapping.context == ui.context
                            && ui
                                .output
                                .as_ref()
                                .is_some_and(|output| output.keyboard.active(mapping.control));
                        format!("{} {label}", crate::screen::bulb(active))
                    } else {
                        label
                    }
                })
                .collect::<Vec<_>>();
            choose(ui, "Saved assignments", &labels).map(|_| ())
        }
        3 => ui.pause(PauseCause::PauseCommand),
        5 => ui.release_all(ModeCause::ReleaseAll),
        6 => (|| {
            while let Some(pad) = ui.learn()? {
                let text = current
                    .iter()
                    .find(|m| m.context == ui.context() && m.control == pad)
                    .map(|m| mapping_label(m, ui.program().as_ref(), agents.as_deref()))
                    .unwrap_or_else(|| "Unassigned".into());
                choose(ui, &text, &strings(&["Back"]))?;
            }
            Ok(())
        })(),
        7 => ui.detect(),
        PRACTICE => ui.practice(None),
        8 => ui.feedback_trial(),
        9 => (|| {
            ui.suspend(ModeCause::Opened(Page::FeedbackIdle))?;
            let initial = crate::feedback::Feedback {
                octave: ui.idle.octave.map(crate::feedback::Octave::Absolute),
                tempo: ui.idle.tempo,
                arp: ui.idle.arp,
            };
            // v7 ticket 144: the Xbox fires while the values are chosen; the save and
            // the controller write after it run with output suspended.
            let Some(feedback) = ui.menu_fires(Page::FeedbackIdle, true, |ui| {
                feedback_menu(ui, initial, true, true)
            })?
            else {
                return Ok(());
            };
            let idle = crate::feedback::Settings {
                octave: feedback.octave.map(|o| match o {
                    crate::feedback::Octave::Absolute(n) | crate::feedback::Octave::Offset(n) => n,
                }),
                tempo: feedback.tempo,
                arp: feedback.arp,
            }
            .validate()?;
            if ui.menu_fires(Page::FeedbackIdle, true, |ui| {
                question(
                    ui,
                    &format!("Save idle feedback: {feedback}?"),
                    &strings(&["Cancel", "Save"]),
                )
            })? == Some(1)
            {
                ui.retry = None;
                ui.connecting = false;
                let mut config = mappings::load_config(path)?;
                if config.mappings != *current {
                    return Err(
                        "file I/O: mappings changed externally; reload before saving idle feedback (Mappings › Reload from disk)"
                            .into(),
                    );
                }
                config.set_idle(ui.context, idle)?;
                mappings::save_config(path, &config)?;
                ui.idle = idle;
                if let Some(mut controller) = ui.controller.take() {
                    ui.resolver = None;
                    ui.error = controller.finish()?;
                    ui.input = None;
                    ui.reconnected = ui.output.is_some();
                }
            }
            Ok(())
        })(),
        10 => ui.select_program(ui.xbox_connected(), current),
        12 => ui.request_flow(),
        14 => ui.rename_program(),
        // v7.7 ticket 152: Devices' Xbox rows. Picking a program is a transition (held
        // keys released); nothing is written to the controller.
        19 => ui.pick_xbox_program(),
        // v7.7 ticket 163: a restore is a mapping change: reapplied at once below, held
        // keys released by that transition.
        23 | 24 => {
            let note = ui.menu_fires(Page::History, false, |ui| match command {
                23 => undo_last(ui, path),
                _ => history_menu(ui, path),
            });
            match note {
                Ok(Some(note)) => ui.notice = note,
                // An old message, or a control's pressed there, isn't this command's.
                Ok(None) if was_running && ui.modes.context_verified => ui.notice.clear(),
                Ok(None) => {}
                Err(error) => ui.notice = stage(Stage::Validation)(error).to_string(),
            }
            Ok(())
        }
        20 => ui.menu_fires(Page::XboxProgramName, false, |ui| {
            rename_xbox_program(ui, path)
        }),
        25 => ui.reload_config(path, current),
        15 => (|| {
            if !reset_confirmation(ui)? {
                return Ok(());
            }
            ui.reset_confirmed(current)?;
            let notice = ui.notice.clone();
            choose(ui, &notice, &strings(&["Continue"]))?;
            Ok(())
        })(),
        16 => (|| {
            let mut config = mappings::load_config(path)?;
            config.start_flow = !config.start_flow;
            mappings::save_config(path, &config)?;
            ui.dictation.set_start_enabled(config.start_flow);
            ui.notice = format!(
                "Start Wispr Flow with VibeConsole: {} ({}).",
                if config.start_flow { "On" } else { "Off" },
                match config.dictation.repairable() {
                    true => "takes effect next launch".into(),
                    false => format!("not used with {}", config.dictation.name()),
                }
            );
            Ok(())
        })(),
        17 => ui.menu_fires(Page::Agents, false, |ui| agents_menu(ui, path)),
        ADD_BUTTON_DEVICE => ui.add_button_device(path),
        REMOVE_BUTTON_DEVICE => ui.remove_button_device(path),
        id @ DONE_PROMPT.. => ui.menu_fires(Page::DonePrompt, false, |ui| {
            let dir = crate::actions::prompts_dir_for(path)?;
            let name = ui
                .pages
                .done_names
                .get(id - DONE_PROMPT)
                .ok_or("validation: Done prompt unavailable")?
                .clone();
            done_action(ui, &dir, &name)
        }),
        // By the name shown: the folder may have changed since.
        id @ MY_SKILL..DELETED_SKILLS => ui.menu_fires(Page::Skill, false, |ui| {
            let name = ui
                .pages
                .my_skills
                .get(id - MY_SKILL)
                .ok_or("validation: skill unavailable")?;
            let name = name.0.clone();
            my_skill(ui, path, &name)
        }),
        SETTING.. => {
            // v7 ticket 144: mapped controls fire in Settings, as in /configure; v7.7
            // ticket 150: each Settings row is a tab row of its own.
            // A preset (or anything else in Settings) may replace the mappings: picked up
            // below, only when this process saved them (v7.9 ticket 173).
            ui.menu_fires(Page::Settings, false, |ui| tab_row(ui, path, command))
        }
        _ => return Ok(true),
    };
    let resumes = matches!(
        command,
        0 | 6 | 7 | 8 | 9 | 14 | 17 | 19 | 20 | 23 | 24 | 25 | PRACTICE | SETTING..
    );
    // v7.9 ticket 173 (174): what these commands saved is the session's list now, so
    // resuming is a transition, never a stale set; a change by another process isn't
    // taken in (resuming refuses it: "changed outside this session").
    let followed = match resumes {
        true => ui.follow_own_saves(path, current),
        false => Ok(()),
    };
    let result = result.and(followed).and_then(|()| {
        // Paused in the command's screens (View + Menu): it stays paused.
        if ui.modes.context_verified && was_running && ui.modes.wanted_run && resumes {
            // Undo, History and Reload say what they did once their screens are closed, so it
            // stays through the resume. A message from another command's screens ends here.
            let said = ui.notice.clone();
            ui.run_mode(&ui.context_mappings(current), false)?;
            if matches!(command, 23..=25) && ui.notice.is_empty() {
                ui.notice = said;
            }
        } else if command == SETTING + 18 && was_running {
            ui.reload_keyboard()?;
        } else if refresh_idle_after_menu(command, was_running, ui.modes.context_verified) {
            // Menus may restore the original hardware baseline; paused mode still owns its idle setup.
            ui.selected_idle()?;
        }
        Ok(())
    });
    if let Err(error) = result {
        ui.command_failed(command, error)?;
    }
    Ok(false)
}

impl Terminal {
    /// A menu command failed: pause (held keys released), show the error, wait for Back.
    /// Err only when the session is stopping.
    fn command_failed(&mut self, command: usize, error: Box<dyn std::error::Error>) -> Result<()> {
        if matches!(command, 8 | 9 | 10 | 14) {
            self.modes.context_verified = false;
            self.feedback_allowed = false;
            self.program_snapshot = None;
        }
        // v7.9 ticket 99: the cause is the stage the error names; MIDI input's is a loss
        // (ticket 175: found by the stage, not the text).
        let (stage, detail) = vibeconsole_core::split_stage(&error, Stage::Validation);
        let cause = if stage == Stage::MidiInput {
            PauseCause::MidiInputLost
        } else {
            PauseCause::StageFailed(stage)
        };
        let cleanup = self.pause(cause);
        if self.stop.load(Ordering::Relaxed) {
            return Err(error);
        }
        self.error = format!(
            "{stage}: {detail}{}",
            cleanup
                .err()
                .map(|e| format!("; cleanup failed: {e}"))
                .unwrap_or_default()
        );
        let text = format!(
            "Operation failed: {}\nSaved configuration preserved; held keys released; paused. Fix the cause, then select Run.",
            self.error
        );
        choose(self, &text, &strings(&["Back"]))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
