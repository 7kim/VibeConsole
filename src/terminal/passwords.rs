//! v9 ticket 01: a press types a saved password. The order: an allowed window is in front, the
//! PIN (unless one was entered less than [`OPEN_FOR`] ago), the store, held keys let go, the
//! screen lock and the window checked again, the keys. Any other outcome types nothing and
//! says why. The store and the PIN's hash can take seconds (a desktop prompt), so they run
//! beside the session and `tick` picks up the answer.
//!
//! PIN presses are taken before anything else sees them: they reach no mapping, recording,
//! usage count, light, history line or notice.

use super::*;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use vibeconsole_core::passwords::{
    self as saved, Layout, PIN_PRESSES, SavedPassword, Secret, Store,
};
pub(super) use vibeconsole_core::varlock::Varlock;

/// How long one press is enough after a PIN.
const OPEN_FOR: Duration = Duration::from_secs(15 * 60);
/// An unfinished PIN is dropped this long after its last press.
const PIN_WAIT: Duration = Duration::from_secs(20);

/// What the work beside the session answers.
enum Answer {
    /// A PIN may be entered now, or why not.
    Ready(std::result::Result<(), String>),
    /// Whether the PIN was right (None: none was asked), and the password or what failed.
    Typed(bool, std::result::Result<Secret, String>),
}
/// The controls taken as PIN presses; its text never leaves this module but to the hash.
#[derive(Default)]
struct Pin {
    text: String,
    presses: usize,
}
pub(super) struct Passwords {
    pub store: Arc<dyn Store>,
    pub varlock: Varlock,
    /// Where the keyboards' Caps Lock lights are read.
    pub leds: std::path::PathBuf,
    /// The password being typed: its name and whether Enter follows.
    want: Option<(String, bool)>,
    pin: Option<Pin>,
    pressed_at: Instant,
    /// Controls whose press was taken: their release is too.
    taken: Vec<Control>,
    answer: Option<Receiver<Answer>>,
    /// View and Menu were pressed together during a PIN: they pause, as anywhere else.
    pub pause_asked: bool,
    /// When the PIN is asked again: the session's clock, and the wall clock (unix seconds),
    /// since the first one stands still while the computer sleeps.
    open_until: Option<(Instant, u64)>,
    lock_seen_at: Option<Instant>,
}
impl Passwords {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self {
            store,
            varlock: Varlock::system(),
            leds: vibeconsole_core::system::lights::leds_dir(),
            want: None,
            pin: None,
            pressed_at: Instant::now(),
            taken: Vec::new(),
            answer: None,
            pause_asked: false,
            open_until: None,
            lock_seen_at: None,
        }
    }
    fn ask(&mut self, now: Instant) {
        self.pin = Some(Pin::default());
        self.pressed_at = now;
        self.mute();
    }
    /// Nothing is being asked or typed any more; an entered PIN stays good.
    fn end(&mut self) {
        self.want = None;
        self.pin = None;
        self.answer = None;
        self.mute();
    }
    /// A pause, lock or quit: the next press asks for the PIN again.
    pub fn close(&mut self) {
        self.open_until = None;
    }
    /// A press waits for its PIN or its password.
    pub fn asking(&self) -> bool {
        self.want.is_some()
    }
    fn mute(&self) {
        let private = self.pin.is_some() || !self.taken.is_empty();
        crate::replay::MUTED.store(private, Ordering::Relaxed);
    }
    /// Whether a PIN is being entered and took `event` (or took its press).
    pub fn takes(&mut self, event: &Event, now: Instant) -> bool {
        let taken = match event {
            Event::Press(control) | Event::DuplicatePress(control) => {
                let known = self.taken.iter().position(|c| c == control);
                let Some(pin) = &mut self.pin else {
                    // Its release was never seen (a lost controller): this press is a new one.
                    known.map(|at| self.taken.swap_remove(at));
                    self.mute();
                    return false;
                };
                if known.is_none() {
                    self.taken.push(*control);
                }
                let held = |id| self.taken.contains(&Control::button(id));
                if held(8) && held(9) {
                    self.pause_asked = true;
                    return true;
                }
                if matches!(event, Event::Press(_))
                    && pin_control(*control)
                    && pin.presses < PIN_PRESSES
                {
                    pin.presses += 1;
                    let (c, kind) = (control, control.message.text());
                    let key = match c.message {
                        crate::Message::Key(code) => code,
                        _ => 0,
                    };
                    (pin.text).push_str(&format!("{kind}.{key}.{}.{} ", c.channel, c.id));
                    self.pressed_at = now;
                }
                true
            }
            Event::Release(control, _) | Event::UnmatchedRelease(control) => {
                let known = self.taken.iter().position(|c| c == control);
                known.map(|at| self.taken.swap_remove(at)).is_some()
            }
            Event::Pressure(control) => self.pin.is_some() || self.taken.contains(control),
            Event::Pulse(_) => false,
        };
        self.mute();
        taken
    }
    /// The same for one MIDI message: a note, its release or its pressure.
    pub fn takes_midi(&mut self, [status, id, value]: [u8; 3], now: Instant) -> bool {
        let Some(control) = Control::note((status & 15) + 1, id) else {
            return false;
        };
        match status & 0xf0 {
            0x90 if value > 0 => self.takes(&Event::Press(control), now),
            0x80 | 0x90 => self.takes(&Event::UnmatchedRelease(control), now),
            0xa0 => self.pin.is_some() || self.taken.contains(&control),
            0xd0 => self.pin.is_some() || !self.taken.is_empty(),
            _ => false,
        }
    }
    /// The whole PIN, once its last press came.
    fn entered(&self) -> Option<String> {
        (self.pin.as_ref())
            .filter(|pin| pin.presses == PIN_PRESSES)
            .map(|pin| pin.text.clone())
    }
}
/// Buttons, pads and keys count in a PIN. Triggers and sticks don't: how far one is pulled or
/// tilted decides what it is.
fn pin_control(control: Control) -> bool {
    match control.message {
        crate::Message::Button => {
            control.id < crate::gamepad::STICK_BASE && !matches!(control.id, 6 | 7)
        }
        crate::Message::Note | crate::Message::Key(_) => true,
        crate::Message::Cc | crate::Message::Bend => false,
    }
}
/// Runs `work` beside the session; its answer comes through the receiver.
fn beside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (send, answer) = channel();
    std::thread::spawn(move || {
        let _ = send.send(work()); // a cancelled wait dropped the receiver
        crate::wake::wake();
    });
    answer
}
pub(super) use vibeconsole_core::system::desktop::{LAYOUT, XKB_OPTIONS};
pub(super) use vibeconsole_core::system::lock::SCREEN_LOCK;
pub(super) fn screen_lock_answer(reply: Result<String>) -> Result<bool> {
    match reply?.trim() {
        "(false,)" => Ok(false),
        "(true,)" => Ok(true),
        _ => Err("unknown answer".into()),
    }
}
fn layout(ui: &mut impl Host) -> Result<Layout> {
    Layout::reported(ui.run(&LAYOUT).ok().as_deref())
}

impl Terminal {
    /// Said on the screen and, since the session often has none in front, as a notification
    /// that isn't kept. Never holds a password, a PIN or a control pressed for one.
    fn password_says(&mut self, text: &str) {
        self.notice = text.to_owned();
        let notify = vibeconsole_core::system::desktop::notification(text);
        let notify = notify.iter().map(String::as_str).collect::<Vec<_>>();
        let _ = Host::run(self, &notify); // the screen has it already
    }
    fn password_refused(&mut self, name: &str, why: &dyn std::fmt::Display) {
        self.passwords.end();
        self.password_says(&format!("Saved password {name}: nothing typed: {why}"));
    }
    /// The desktop's own answer; a desktop that doesn't say is an error.
    pub(super) fn screen_locked(&mut self) -> Result<bool> {
        screen_lock_answer(Host::run(self, &SCREEN_LOCK))
    }
    /// v9 ticket 58: on a press, logind saying locked refuses too, but GNOME's unlocked answer
    /// is still needed (a desktop that never sets LockedHint looks unlocked to logind). Review:
    /// only the press asks logind; the tick keeps GNOME's one call, so input never waits on it.
    fn screen_locked_on_press(&mut self) -> Result<bool> {
        let gnome = self.screen_locked();
        if matches!(gnome, Ok(true)) {
            return gnome;
        }
        match vibeconsole_core::system::lock::logind_locked(
            &mut |args| Host::run(self, args),
            &mut None,
        ) {
            Ok(true) => Ok(true),
            _ => gnome,
        }
    }
    /// The screen isn't locked and one of `name`'s windows is in front now.
    fn password_window(&mut self, name: &str) -> Result<()> {
        match self.screen_locked_on_press() {
            Ok(false) => {}
            Ok(true) => {
                self.passwords.close();
                return Err("validation: the screen is locked".into());
            }
            Err(error) => {
                self.passwords.close();
                let why = "process: the desktop doesn't say whether the screen is locked";
                return Err(format!("{why}: {error}").into());
            }
        }
        let config = mappings::load_config(&self.path).map_err(stage(Stage::FileIo))?;
        let entry = (config.passwords.iter().find(|p| p.name == name)).ok_or(
            "validation: it isn't saved in this setup; add it in 8 System › Saved passwords",
        )?;
        let focused = crate::actions::focused_app(on_bus(|args| Host::run(self, args)))
            .map_err(stage(Stage::Process))?;
        match focused {
            Some(app) if entry.apps.contains(&app) => Ok(()),
            Some(app) => Err(format!("validation: {app} isn't one of its allowed windows").into()),
            None => Err("validation: no app's window is in front".into()),
        }
    }
    /// Reads `name` where it is kept, beside the session: the password store, or varlock (v9
    /// ticket 27).
    fn password_read(
        &self,
        name: &str,
    ) -> impl FnOnce() -> std::result::Result<Secret, String> + Send + 'static {
        let config = mappings::load_config(&self.path).map_err(|e| format!("file I/O: {e}"));
        let (store, varlock) = (self.passwords.store.clone(), self.passwords.varlock.clone());
        let name = name.to_owned();
        move || {
            let config = config?;
            let item = (config.passwords.iter().find(|p| p.name == name))
                .and_then(|p| p.varlock.as_deref());
            match item {
                Some(item) => saved::item_chosen(&*store, &name, item)
                    .and_then(|()| varlock.password(config.varlock_dir.as_deref(), item)),
                None => saved::read(&*store, &name),
            }
            .map_err(|e| e.to_string())
        }
    }
    /// The mapped press.
    pub(super) fn password_press(&mut self, name: String, enter: bool) {
        if self.passwords.want.is_some() {
            return; // the one before is still being typed
        }
        if let Err(error) = self.password_window(&name) {
            return self.password_refused(&name, &error);
        }
        let now = self.clock.now();
        let store = self.passwords.store.clone();
        self.passwords.want = Some((name.clone(), enter));
        if (self.passwords.open_until)
            .is_some_and(|(until, unix)| now < until && saved::unix_now() < unix)
        {
            self.passwords.pressed_at = now;
            let read = self.password_read(&name);
            self.passwords.answer = Some(beside(move || Answer::Typed(false, read())));
            return;
        }
        self.passwords.close();
        self.passwords.ask(now); // from here: a quick first press must not fire its mapping
        self.passwords.answer = Some(beside(move || {
            Answer::Ready(saved::pin_ready(&*store, saved::unix_now()).map_err(|e| e.to_string()))
        }));
        self.password_says(&format!(
            "Saved password {}: enter your PIN: {PIN_PRESSES} presses on the controller",
            self.passwords.want.as_ref().map_or("", |(n, _)| n)
        ));
    }
    /// Each tick: the screen lock, the answer that came, and a PIN that is complete or late.
    pub(super) fn password_tick(&mut self) {
        let now = self.clock.now();
        if self.passwords.open_until.is_some()
            && (self.passwords.lock_seen_at).is_none_or(|at| now >= at + STATUS_EVERY)
        {
            self.passwords.lock_seen_at = Some(now);
            if !matches!(self.screen_locked(), Ok(false)) {
                self.passwords.close();
            }
        }
        let Some((name, enter)) = self.passwords.want.clone() else {
            return;
        };
        // v9 ticket 117: GNOME ignores a press of a key that is already down on another
        // keyboard, so the password waits until the picked keys are up.
        if self.passwords.answer.is_some() && self.picked.borrow().any_down() {
            if now >= self.passwords.pressed_at + PIN_WAIT {
                self.password_refused(&name, &"validation: a mapped keyboard key stayed down");
            }
            return;
        }
        if let Some(answer) = &self.passwords.answer {
            match answer.try_recv() {
                Ok(Answer::Ready(Ok(()))) => self.passwords.answer = None,
                Ok(Answer::Ready(Err(why))) => return self.password_refused(&name, &why),
                Ok(Answer::Typed(right, secret)) => {
                    if right {
                        self.passwords.open_until =
                            Some((now + OPEN_FOR, saved::unix_now() + OPEN_FOR.as_secs()));
                    }
                    return match secret {
                        Ok(secret) => self.password_type(&name, &secret, enter),
                        Err(error) => self.password_refused(&name, &error),
                    };
                }
                // A late answer would type long after the press, and until then every press is
                // taken as the PIN's.
                Err(std::sync::mpsc::TryRecvError::Empty)
                    if now >= self.passwords.pressed_at + PIN_WAIT =>
                {
                    let why = "password store: no answer in time; unlock it, then press again";
                    return self.password_refused(&name, &why);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return self.password_refused(&name, &"password store: its check stopped");
                }
            }
        }
        if let Some(pin) = self.passwords.entered() {
            let (store, read) = (self.passwords.store.clone(), self.password_read(&name));
            self.passwords.answer = Some(beside(move || {
                match saved::check_pin(&*store, &pin, saved::unix_now()) {
                    Ok(()) => Answer::Typed(true, read()),
                    Err(error) => Answer::Typed(false, Err(error.to_string())),
                }
            }));
        } else if now >= self.passwords.pressed_at + PIN_WAIT {
            self.password_refused(&name, &"validation: no PIN was entered in time");
        }
    }
    /// Whether Caps Lock is on; None: no keyboard has a light that shows it. An error: they
    /// have one and it doesn't tell, so a password could arrive in the wrong case.
    fn caps_lock(&self, options: Option<&str>) -> Result<Option<bool>> {
        // ponytail: for all keyboards, also when one VibeConsole didn't light still shows it.
        if self.lights.caps_lit {
            return Err("keyboard output: Caps Lock's light was a status light in this run, so it may not show whether Caps Lock is on; choose another keyboard light in 3 Agents › Status lights, then restart VibeConsole".into());
        }
        vibeconsole_core::system::lights::caps_lock(&self.passwords.leds, options)
    }
    /// The layout that types `secret` and the keyboard's options (None: unread): checked before
    /// anything is let go or typed.
    fn password_layout(&mut self, secret: &Secret) -> Result<(Layout, Option<String>)> {
        let layout = layout(self)?;
        layout.strokes(secret, false)?;
        let options = Host::run(self, &XKB_OPTIONS).ok();
        self.caps_lock(options.as_deref())?;
        if self.modes.suspended() || !self.modes.wanted_run() || self.output.is_none() {
            return Err("keyboard output: paused".into());
        }
        Ok((layout, options))
    }
    /// The keyboard failed: output pauses, as after any other output failure.
    fn password_output_failed(&mut self, says: &str, error: &dyn std::fmt::Display) {
        self.passwords.end();
        self.output = None; // closing the device lets go of every key
        let paused = self.pause(PauseCause::KeyboardOutputFailed);
        self.error = match paused {
            Ok(()) => error.to_string(),
            Err(e) => format!("{error}; {e}"),
        };
        self.password_says(&format!("{says}: {error}"));
    }
    fn password_type(&mut self, name: &str, secret: &Secret, enter: bool) {
        let (layout, options) = match self.password_layout(secret) {
            Ok(keyboard) => keyboard,
            Err(error) => return self.password_refused(name, &error),
        };
        // Held keys would change what is typed. A layer change keeps `release(false)` so a
        // button pressed right after LB still fires; typing a password is not that chord, so
        // an unread Xbox press is dropped here.
        if let Err(error) = self.release(false) {
            let says = format!("Saved password {name}: nothing typed");
            return self.password_output_failed(&says, &error);
        }
        if let Some(pad) = &mut self.gamepad {
            pad.drop_queued();
        }
        // v9 ticket 117: a key picked on the user's own keyboard would be missing from it.
        if let Some(Err(error)) = self.output.as_mut().map(|o| o.clear_way()) {
            return self.password_refused(name, &error);
        }
        // Again, just before the first key.
        if let Err(error) = self.password_window(name) {
            return self.password_refused(name, &error);
        }
        let caps = self.caps_lock(options.as_deref());
        let strokes = caps.and_then(|caps| Ok((caps, layout.strokes(secret, caps == Some(true))?)));
        let (caps, mut strokes) = match strokes {
            Ok(strokes) => strokes,
            Err(error) => return self.password_refused(name, &error),
        };
        if enter {
            strokes.push((false, vibeconsole_core::key::Key::KEY_ENTER));
        }
        let typed = match &mut self.output {
            Some(output) => output.type_secret(&strokes),
            None => return self.password_refused(name, &"keyboard output: unavailable"),
        };
        self.passwords.end();
        match typed {
            Ok(()) => {
                let unknown = match caps {
                    None => {
                        "; no keyboard shows whether Caps Lock is on: if it was, the letters are in the wrong case"
                    }
                    Some(_) => "",
                };
                self.notice = format!("Saved password {name}: typed{unknown}");
            }
            Err(error) => self.password_output_failed(
                &format!("Saved password {name}: stopped, and part of it may be in the window"),
                &error,
            ),
        }
    }
    /// A transition drops the PIN being entered and the password being typed.
    pub(super) fn password_cancelled(&mut self) {
        if self.passwords.want.is_some() {
            self.notice = "Saved password: cancelled; nothing typed".into();
        }
        self.passwords.end();
    }
    /// 8 System's PIN pages: presses on the controller; Esc on the keyboard leaves.
    pub(super) fn pin_page(&mut self, title: &str) -> Result<Option<String>> {
        if self.input.is_none() && !self.scripted() {
            match self.open_input() {
                Ok(input) => self.input = Some(input),
                Err(_) if self.gamepad.is_some() => {}
                Err(error) => return Err(error),
            }
        }
        let pin = self.detecting(Page::Pin, |ui| {
            ui.tick()?; // presses queued before this page are read and dropped
            ui.passwords.ask(ui.clock.now());
            loop {
                let Some(pin) = &ui.passwords.pin else {
                    return Ok(None); // a pause ended it
                };
                let done = pin.presses;
                if let Some(pin) = ui.passwords.entered() {
                    return Ok(Some(pin));
                }
                ui.draw(&format!(
                    "{title}\n{}{}\n{PIN_PRESSES} presses: controller buttons, pads or keys, not the triggers or sticks. Esc: cancel.",
                    "● ".repeat(done),
                    "○ ".repeat(PIN_PRESSES - done)
                ))?;
                if ui.key()? == Some(Key::Escape) {
                    return Ok(None);
                }
            }
        });
        self.passwords.end();
        pin
    }
}

/// Runs a store call beside the menu, which keeps drawing: the desktop may ask for the
/// keyring's own password first. Esc stops waiting, unless `keep`: something is being written,
/// and how that ended must be known (refusing the desktop's prompt ends it).
fn wait_for<T: Send + 'static>(
    ui: &mut impl Ui,
    keep: bool,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    wait_on(ui, Stage::PasswordStore, keep, work)
}
pub(super) fn wait_on<T: Send + 'static>(
    ui: &mut impl Ui,
    stage: Stage,
    keep: bool,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let answer = beside(move || work().map_err(|e| e.to_string()));
    // Most answers come at once; only a slow one draws.
    let mut first = Some(Duration::from_millis(300));
    loop {
        match answer.recv_timeout(first.take().unwrap_or_default()) {
            Ok(result) => return result.map_err(Into::into),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(format!("{stage}: its work stopped").into());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let whom = match stage {
            Stage::Varlock => "varlock",
            _ => "the password store. Your desktop may be asking to unlock it",
        };
        let esc = if keep { "" } else { "\nEsc: stop waiting." };
        ui.draw(&format!("Waiting for {whom}.{esc}"))?;
        if ui.key()? == Some(Key::Escape) && !keep {
            return Err(format!("{stage}: no answer yet; stopped waiting").into());
        }
    }
}
/// A password typed twice. Neither it nor its length is drawn.
fn secret_entry(ui: &mut impl Ui, layout: &Layout) -> Result<Option<Secret>> {
    let mut note = "";
    loop {
        let mut typed = Vec::new();
        for title in ["The password", "The same password again"] {
            let mut value = String::new();
            loop {
                let shown = if value.is_empty() { "" } else { "(hidden)" };
                ui.draw(&format!(
                    "{note}{title}\n> {shown}\nEnter: accept | Backspace: start over | Esc: cancel"
                ))?;
                match ui.key()? {
                    Some(Key::Escape) => return Ok(None),
                    Some(Key::Enter) if !value.is_empty() => break,
                    Some(Key::Backspace) => value.clear(),
                    Some(Key::Character(b)) => value.push(char::from(b)),
                    Some(Key::Unicode(c)) => value.push(c),
                    Some(Key::Space) => value.push(' '),
                    _ => {}
                }
                if value.len() > 256 {
                    return Err("validation: it is longer than 256 characters".into());
                }
            }
            typed.push(Secret::new(value));
        }
        let (again, secret) = (typed.pop(), typed.pop());
        if again != secret {
            note = "They differ; type both again.\n";
            continue;
        }
        if let Some(secret) = &secret {
            layout.strokes(secret, false)?;
        }
        return Ok(secret);
    }
}
/// Asks for the PIN and checks it; false: left with Esc.
fn pin_asked(ui: &mut impl Ui, title: &str) -> Result<bool> {
    let store = ui.password_store();
    wait_for(ui, false, move || {
        saved::pin_ready(&*store, saved::unix_now())
    })?;
    let Some(pin) = ui.enter_pin(title)? else {
        return Ok(false);
    };
    let store = ui.password_store();
    wait_for(ui, false, move || {
        saved::check_pin(&*store, &pin, saved::unix_now())
    })?;
    Ok(true)
}
/// Sets the PIN, entered twice; false: left with Esc.
fn new_pin(ui: &mut impl Ui) -> Result<bool> {
    let mut title = "Choose your PIN";
    loop {
        let Some(pin) = ui.enter_pin(title)? else {
            return Ok(false);
        };
        let Some(again) = ui.enter_pin("The same PIN again")? else {
            return Ok(false);
        };
        if pin == again {
            let store = ui.password_store();
            wait_for(ui, true, move || saved::set_pin(&*store, &pin))?;
            return Ok(true);
        }
        title = "They differ. Choose your PIN";
    }
}
fn has_pin(ui: &mut impl Ui) -> Result<bool> {
    let store = ui.password_store();
    wait_for(ui, false, move || saved::has_pin(&*store))
}
/// A new saved password's name and first window; None: left with Esc.
fn new_entry(ui: &mut impl Ui, config: &mappings::Config) -> Result<Option<SavedPassword>> {
    let mut prompt =
        "Its name, such as login (letters, digits, ., - and _; never the password)".to_owned();
    let name = loop {
        let Some(name) = text_entry(ui, &prompt, "")? else {
            return Ok(None);
        };
        if !mappings::simple_name(&name) {
            prompt = "Use letters, digits, ., - and _. Its name".into();
        } else if config.passwords.iter().any(|p| p.name == name) {
            prompt = format!("{name} is taken. Its name");
        } else {
            break name;
        }
    };
    let next = "Next: the app whose windows it may be typed into. More can be added later.";
    if choose(ui, next, &strings(&["Choose the app"]))?.is_none() {
        return Ok(None);
    }
    Ok(pick_app(ui)?.map(|app| SavedPassword {
        name,
        apps: vec![app],
        varlock: None,
    }))
}

/// 8 System › Saved passwords.
pub(super) fn passwords_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let config = mappings::load_config(path)?;
        let mut rows = (config.passwords.iter())
            .map(|p| {
                let from = (p.varlock.as_ref())
                    .map_or(String::new(), |item| format!(" · from varlock: {item}"));
                format!("{} · into {}{from}", p.name, p.apps.join(", "))
            })
            .collect::<Vec<_>>();
        rows.extend(strings(&[
            "New saved password",
            "Move a password typed by keys",
            "Set or change the PIN",
            "Forgot the PIN (deletes every saved password)",
            "New password from varlock (asked for at each press)",
        ]));
        rows.push(format!(
            "varlock's folder · {}",
            config.varlock_dir.as_deref().unwrap_or("not set")
        ));
        rows.push("Back".into());
        let title = "Saved passwords: a control types one into its allowed windows, after your PIN.
    The config holds names only; the passwords are in the desktop's password store or varlock.
    Any program you run can read that store while it is unlocked, and can read typed keys.";
        let Some(pick) = choose(ui, title, &rows)? else {
            return Ok(());
        };
        let count = config.passwords.len();
        let result = match pick.checked_sub(count) {
            None => password_menu(ui, path, &config.passwords[pick].name),
            Some(0) => add_password(ui, path, config),
            Some(1) => move_password(ui, path, config),
            Some(2) => change_pin(ui),
            Some(3) => forget_all(ui, path, config),
            Some(4) => add_from_varlock(ui, path, config),
            Some(5) => varlock_folder(ui, path).map(drop),
            _ => return Ok(()),
        };
        if let Err(error) = result {
            not_saved(ui, &error)?;
        }
    }
}
fn change_pin(ui: &mut impl Ui) -> Result<()> {
    if has_pin(ui)? && !pin_asked(ui, "Your PIN now")? {
        return Ok(());
    }
    if new_pin(ui)? {
        choose(ui, "The PIN is set.", &strings(&["Back"]))?;
    }
    Ok(())
}
fn add_password(ui: &mut impl Ui, path: &Path, mut config: mappings::Config) -> Result<()> {
    let layout = layout(ui)?;
    if !has_pin(ui)? && !new_pin(ui)? {
        return Ok(());
    }
    let Some(entry) = new_entry(ui, &config)? else {
        return Ok(());
    };
    let Some(secret) = secret_entry(ui, &layout)? else {
        return Ok(());
    };
    let (store, name) = (ui.password_store(), entry.name.clone());
    wait_for(ui, true, move || saved::write(&*store, &name, &secret))?;
    let name = entry.name.clone();
    config.passwords.push(entry);
    if let Err(error) = mappings::save_config(path, &config) {
        let store = ui.password_store();
        return Err(
            match wait_for(ui, true, move || saved::forget(&*store, &name)) {
                Ok(()) => error,
                Err(e) => format!("{error}; it also stayed in the password store: {e}").into(),
            },
        );
    }
    choose(
        ui,
        &format!("{name} is saved. Give it a control in /configure › Saved password."),
        &strings(&["Back"]),
    )?;
    Ok(())
}
/// The folder whose `.env` files varlock reads; None: left with Esc. Another folder can give
/// other passwords, so changing it needs the PIN.
fn varlock_folder(ui: &mut impl Ui, path: &Path) -> Result<Option<String>> {
    let mut config = mappings::load_config(path)?;
    let prompt = "The folder with the .env.schema varlock reads";
    let before = config.varlock_dir.clone().unwrap_or_default();
    let Some(folder) = text_entry(ui, prompt, &before)? else {
        return Ok(None);
    };
    let folder = existing_directory(folder.trim(), &config)?;
    if folder == before {
        return Ok(Some(folder));
    }
    if !before.is_empty() && has_pin(ui)? && !pin_asked(ui, "Your PIN, to change varlock's folder")?
    {
        return Ok(None);
    }
    config.varlock_dir = Some(folder.clone());
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    Ok(Some(folder))
}
/// Which item of varlock's a password is. It is read once now and dropped, so a wrong name, a
/// locked source or a character that can't be typed shows here and not at a press. Once a PIN
/// was forgotten, the password itself must be typed too: forgetting it is no way to varlock's.
fn varlock_item(
    ui: &mut impl Ui,
    folder: String,
    layout: Layout,
    before: &str,
) -> Result<Option<String>> {
    let prompt = "The item's name in varlock, such as LOGIN_PASSWORD (never the password)";
    let Some(item) = text_entry(ui, prompt, before)? else {
        return Ok(None);
    };
    let store = ui.password_store();
    let proof = match wait_for(ui, false, move || saved::items_need_proof(&*store))? {
        true => match secret_entry(ui, &layout)? {
            Some(typed) => Some(typed),
            None => return Ok(None),
        },
        false => None,
    };
    let (varlock, asked) = (ui.varlock(), item.clone());
    wait_on(ui, Stage::Varlock, false, move || {
        let secret = varlock.password(Some(&folder), &asked)?;
        if proof.is_some_and(|typed| typed != secret) {
            return Err("validation: that isn't the password varlock has there".into());
        }
        layout.strokes(&secret, false).map(drop)
    })?;
    Ok(Some(item))
}
/// v9 ticket 27. The PIN is asked for, as for another window: it is a password someone at the
/// desk could otherwise send into a window of their own.
fn add_from_varlock(ui: &mut impl Ui, path: &Path, config: mappings::Config) -> Result<()> {
    let layout = layout(ui)?;
    let ready = match has_pin(ui)? {
        true => pin_asked(ui, "Your PIN, to add a password")?,
        false => new_pin(ui)?,
    };
    if !ready {
        return Ok(());
    }
    let folder = match config.varlock_dir {
        Some(folder) => folder,
        None => match varlock_folder(ui, path)? {
            Some(folder) => folder,
            None => return Ok(()),
        },
    };
    let mut config = mappings::load_config(path)?;
    let Some(mut entry) = new_entry(ui, &config)? else {
        return Ok(());
    };
    let Some(item) = varlock_item(ui, folder, layout, "")? else {
        return Ok(());
    };
    let (store, name) = (ui.password_store(), entry.name.clone());
    let (key, chosen) = (name.clone(), item.clone());
    entry.varlock = Some(item);
    config.passwords.push(entry);
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    // After the config: until then a press of it is refused.
    wait_for(ui, true, move || saved::choose_item(&*store, &key, &chosen))?;
    let title = format!("{name} is saved. Give it a control in /configure › Saved password.");
    choose(ui, &title, &strings(&["Back"])).map(drop)
}
fn change_item(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let layout = layout(ui)?;
    let mut config = mappings::load_config(path)?;
    let folder = (config.varlock_dir.clone())
        .ok_or("validation: varlock's folder isn't set; set it in 8 System › Saved passwords")?;
    let Some(entry) = config.passwords.iter_mut().find(|p| p.name == name) else {
        return Err(format!("file I/O: saved password {name} is gone").into());
    };
    if !pin_asked(ui, "Your PIN, to change the item")? {
        return Ok(());
    }
    let before = entry.varlock.clone().unwrap_or_default();
    let Some(item) = varlock_item(ui, folder, layout, &before)? else {
        return Ok(());
    };
    entry.varlock = Some(item.clone());
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    let (store, key) = (ui.password_store(), name.to_owned());
    wait_for(ui, true, move || saved::choose_item(&*store, &key, &item))
}
fn password_menu(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    let config = mappings::load_config(path)?;
    let in_varlock = (config.passwords.iter()).any(|p| p.name == name && p.varlock.is_some());
    let replace = match in_varlock {
        true => "Change the varlock item (asks for your PIN)",
        false => "Replace the password",
    };
    let what = strings(&["Allowed windows", replace, "Delete", "Back"]);
    match choose(ui, &format!("Saved password {name}"), &what)? {
        Some(0) => windows_menu(ui, path, name),
        Some(1) if in_varlock => change_item(ui, path, name),
        Some(1) => {
            let layout = layout(ui)?;
            let Some(secret) = secret_entry(ui, &layout)? else {
                return Ok(());
            };
            let (store, key) = (ui.password_store(), name.to_owned());
            wait_for(ui, true, move || saved::write(&*store, &key, &secret))?;
            choose(ui, &format!("{name} is replaced."), &strings(&["Back"]))?;
            Ok(())
        }
        Some(2) => delete_password(ui, path, name),
        _ => Ok(()),
    }
}
/// The apps a password may be typed into. A new one needs the PIN: it is another place the
/// password can go.
fn windows_menu(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    loop {
        let mut config = mappings::load_config(path)?;
        let Some(entry) = config.passwords.iter_mut().find(|p| p.name == name) else {
            return Err(format!("file I/O: saved password {name} is gone").into());
        };
        let mut rows = (entry.apps.iter())
            .map(|app| format!("{app} · remove"))
            .collect::<Vec<_>>();
        rows.extend(strings(&["Add an app (asks for your PIN)", "Back"]));
        let Some(pick) = choose(ui, &format!("{name} may be typed into"), &rows)? else {
            return Ok(());
        };
        if pick < entry.apps.len() {
            if entry.apps.len() == 1 {
                not_saved(
                    ui,
                    &"it needs one allowed window; delete the password instead",
                )?;
                continue;
            }
            entry.apps.remove(pick);
        } else if pick == entry.apps.len() {
            let Some(app) = pick_app(ui)? else { continue };
            if entry.apps.contains(&app) {
                continue;
            }
            entry.apps.push(app);
            if !pin_asked(ui, "Your PIN, to allow another window")? {
                continue;
            }
        } else {
            return Ok(());
        }
        mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    }
}
fn delete_password(ui: &mut impl Ui, path: &Path, name: &str) -> Result<()> {
    use crate::actions::Action;
    let mut config = mappings::load_config(path)?;
    let names = |a: &Action| matches!(a, Action::Password { name: n, .. } if n == name);
    let users = mappings::uses_of(&config, ui.program().as_ref(), &names);
    if !confirm_delete(ui, path, &config, &names, "saved password", name, &users)? {
        return Ok(());
    }
    // The store first: a refusal there leaves the password listed, to delete again.
    let (store, key) = (ui.password_store(), name.to_owned());
    wait_for(ui, true, move || saved::forget(&*store, &key))?;
    mappings::clear_uses(&mut config, &names).map_err(stage(Stage::Validation))?;
    config.passwords.retain(|p| p.name != name);
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))?;
    if !users.is_empty() {
        ui.applied().map_err(stage(Stage::ControllerIo))?;
    }
    Ok(())
}
/// A forgotten PIN can't just be replaced: that would open every password to anyone at the
/// desk. They go with it.
fn forget_all(ui: &mut impl Ui, path: &Path, mut config: mappings::Config) -> Result<()> {
    let title = format!(
        "Delete the PIN and all {} saved passwords?\nTheir controls stay and type nothing until a password of that name is saved again.\nWhat varlock holds stays there; to add it here again you type that password once.",
        config.passwords.len()
    );
    if question(ui, &title, &strings(&["Cancel", "Delete them"]))? != Some(1) {
        return Ok(());
    }
    let store = ui.password_store();
    wait_for(ui, true, move || saved::forget_all(&*store))?;
    config.passwords.clear();
    mappings::save_config(path, &config).map_err(stage(Stage::ConfigSave))
}
/// Finds a password saved as key steps and moves it into the store: see
/// [`saved::move_spelled`]. The text is never shown, only where it is used.
fn move_password(ui: &mut impl Ui, path: &Path, config: mappings::Config) -> Result<()> {
    let layout = layout(ui)?;
    let mut found = saved::find(&config, &layout);
    if found.is_empty() {
        choose(
            ui,
            "No control only types text key by key (6 characters or more), so there is nothing to move.\nA password among other steps, such as Tab or Ctrl+A, isn't found: save it here as a new one and change that control yourself.",
            &strings(&["Back"]),
        )?;
        return Ok(());
    }
    let mut rows = (found.iter())
        .map(|f| f.uses.join("; "))
        .collect::<Vec<_>>();
    rows.push("Back".into());
    let title = "These type text key by key. Which one is a password?";
    let Some(pick) = choose(ui, title, &rows)?.filter(|i| *i < found.len()) else {
        return Ok(());
    };
    let text = found.swap_remove(pick).text;
    if !has_pin(ui)? && !new_pin(ui)? {
        return Ok(());
    }
    let Some(entry) = new_entry(ui, &config)? else {
        return Ok(());
    };
    let title = format!(
        "Move it into the password store as {}?\nEvery copy in VibeConsole's folder is cleaned too: mappings, history, presets and backup files.",
        entry.name
    );
    if question(ui, &title, &strings(&["Cancel", "Move it"]))? != Some(1) {
        return Ok(());
    }
    let (store, name, file) = (ui.password_store(), entry.name.clone(), path.to_path_buf());
    let cleaned = wait_for(ui, true, move || {
        saved::move_spelled(&file, &*store, &text, entry, &layout)
    })?;
    ui.applied().map_err(stage(Stage::ControllerIo))?;
    choose(
        ui,
        &format!(
            "{name} is moved; {} other files were cleaned.\nNow change that password where you use it: disk snapshots and backups elsewhere may still hold the old one. Then save the new one here with Replace the password.",
            cleaned.len()
        ),
        &strings(&["Back"]),
    )?;
    Ok(())
}
/// The password family in Configure: which one, and whether Enter follows.
pub(super) fn password_action(
    ui: &mut impl Ui,
    path: &Path,
    saved: Option<&crate::actions::Action>,
) -> Result<Option<crate::actions::Action>> {
    use crate::actions::Action;
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let names = (config.passwords.iter())
        .map(|p| p.name.clone())
        .collect::<Vec<_>>();
    if names.is_empty() {
        not_saved(
            ui,
            &"no saved passwords yet: add one in 8 System › Saved passwords",
        )?;
        return Ok(None);
    }
    let (at, entered) = match saved {
        Some(Action::Password { name, enter }) => (names.iter().position(|n| n == name), *enter),
        _ => (None, false),
    };
    let Some(pick) = choose_saved(ui, "Which saved password?", names.clone(), at)? else {
        return Ok(None);
    };
    let ends = strings(&["Type it only", "Type it, then Enter"]);
    let end = choose_at(ui, "After the password", &ends, usize::from(entered))?;
    Ok(end.map(|end| Action::Password {
        name: names[pick].clone(),
        enter: end == 1,
    }))
}
