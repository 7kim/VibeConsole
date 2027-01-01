//! The status lights: which agents and outside-folder sessions they show, what each busy state
//! looks like (ticket 17), the clock their patterns run on, Test the lights (v7.7 ticket 211),
//! and the lights beside the Akai's: the Xbox button, the keyboard's lock LED, the Razer
//! devices and the mouse. Each of those shows the agents' states and (v9 ticket 13) the keys
//! held now, and goes back to what it showed before when neither is due, on pause and on quit.
//!
//! The session decides when lights may show at all (running, a verified program), and says so
//! in a [`Scene`].

use crate::Result;
use crate::key::Key;
use crate::mappings;
use crate::status::{AgentState, Patterns, Rgb, XBOX_MAX_BRIGHTNESS, held_colour};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// One agent as the refresh last read it: its name, its tmux window and its state.
pub type Known = (String, String, AgentState);
/// What the session tells the lights of the moment they show.
pub struct Scene<'a> {
    /// Output runs: not paused, no screen holds it.
    pub running: bool,
    pub agents: &'a [Known],
    pub now: Instant,
}

/// A key shows once held this long: a tap never reaches a light (each write takes time, the
/// mouse's half a second).
const HELD_FOR: Duration = Duration::from_millis(300);

/// An agent waits on the user: its signal comes before a held key.
fn asking(states: &[AgentState]) -> bool {
    states.iter().any(|state| state.asks())
}
/// What a light of one colour shows for a held key instead of `effect`; None: `effect`.
fn held_instead(states: &[AgentState], effect: Option<Rgb>, held: bool) -> Option<Rgb> {
    let behind = effect.and_then(Rgb::colour).unwrap_or_default();
    (held && !asking(states)).then(|| Rgb::Static(held_colour(behind)))
}
/// The keys a keyboard lights on its effect, and in what colour. None on an effect of many
/// colours while an agent waits: it leaves no room for them.
fn held_beside<'a>(
    states: &[AgentState],
    set: Option<crate::status::RgbSet>,
    held: &'a [Key],
) -> (&'a [Key], [u8; 3]) {
    let effect = set.map(|set| crate::status::rgb_for(states, &set).unwrap_or(set.rest));
    let behind = effect.and_then(Rgb::colour);
    let keys = match asking(states) && behind.is_none() {
        true => &[],
        false => held,
    };
    (keys, held_colour(behind.unwrap_or_default()))
}

pub struct Lights {
    /// v7.7 ticket 211: Test the lights: the state every light shows instead of the agents'.
    test: Option<AgentState>,
    /// A transition stopped the test; its screen ends at its next step.
    test_stopped: bool,
    /// Agents' status-light settings, in `Agents::states` order; None while Status lights is Off.
    pub agents: Option<Vec<mappings::Agent>>,
    /// Ticket 16: busy folder sources from sessions VibeConsole did not start
    /// (folder, state, light); empty while Status lights is Off.
    pub sessions: Vec<(String, AgentState, i8)>,
    /// v7.9 ticket 47: each session entry's reporting programs ("codex"), when known.
    pub kinds: HashMap<String, String>,
    /// Ticket 17: what each busy state shows, from Settings.
    pub patterns: Patterns,
    /// Start of the patterns' clock (the once-a-second octave alternation and its kin).
    since: Instant,
    /// v7 ticket 86: each device's switch and patterns; None while Status lights is off.
    pub devices: Option<crate::status::DevicePatterns>,
    /// v7.8 ticket 28: devices following an agent that isn't in the Agents list (named once).
    pub unknown_follows: Vec<String>,
    /// The controller's Xbox button light (v7 ticket 64): steady while running, slow blink
    /// otherwise; dropping it (unplug, quit) puts back what it showed before.
    pub button_light: Option<crate::gamepad::ButtonLight>,
    /// v7.7 ticket 228: the Xbox button light failed a write this run (until it reopens on a
    /// connection or is switched off), and the M light was chosen but couldn't be opened.
    pub button_light_failed: bool,
    pub macro_missing: bool,
    /// v7 ticket 113: the keyboard's lock-key LEDs, opened when first needed; a failure to
    /// open is said once, not retried every tick.
    pub lock_lights: Option<crate::keyboard::LockLights>,
    pub lock_failed: bool,
    /// A Caps Lock light showed a status in this run. It stays unknown whether it shows the
    /// lock again: what `restore` puts back is old when Caps Lock was pressed meanwhile. The
    /// desktop writes it anew when the next run adds its keyboard.
    pub caps_lit: bool,
    /// The keyboard lights `lock_lights` was opened with (v7 ticket 128).
    lock_choice: [bool; 4],
    /// v7 ticket 128: Razer keyboards' RGB backlight, opened when an effect is first due.
    pub rgb: Option<crate::keyboard::RgbKeyboards>,
    pub rgb_failed: bool,
    /// v9 ticket 207: OpenRazer's folder for keyboards (tests give their own), and whether the
    /// keyboards there have settled.
    pub razer: std::path::PathBuf,
    settle: super::settle::Settle,
    /// A keyboard came or went: its lights open again once settled.
    reopen: bool,
    /// Each Razer keyboard's own brightness and M light, as first read in this run: one that
    /// dropped may come back still showing VibeConsole's.
    own_levels: BTreeMap<String, u8>,
    own_macros: BTreeMap<String, bool>,
    /// v7.7 ticket 189: the Razer speakers and mousepad, in `status::ACCESSORIES` order.
    pub accessories: [Option<crate::keyboard::RgbKeyboards>; 2],
    pub accessories_failed: [bool; 2],
    pub speakers_unavailable: Option<String>,
    /// v7.7 ticket 190: the Logitech G502's logo light through logirgb, started when a state
    /// is first due; ticket 191: on its own thread.
    pub mouse: Option<crate::keyboard::MouseWorker>,
    /// Makes logirgb's runner; tests give a stand-in, so none starts the real one.
    logirgb: fn() -> crate::gamepad::Runner,
    /// v7.7 ticket 212: the busy state the RGB lights show and when it began: in-step frames
    /// count their cycle from then.
    rgb_step: (Option<usize>, Instant),
    /// v9 ticket 13: the keys held now, each since when.
    held_since: BTreeMap<crate::key::Key, Instant>,
    /// v9 ticket 17: each agent's project colour, for those that have one.
    pub colours: BTreeMap<String, crate::status::Colour>,
}

impl Lights {
    pub fn new(logirgb: fn() -> crate::gamepad::Runner) -> Self {
        Self {
            test: None,
            test_stopped: false,
            agents: None,
            sessions: Vec::new(),
            kinds: HashMap::new(),
            patterns: Patterns::default(),
            since: Instant::now(),
            devices: None,
            unknown_follows: Vec::new(),
            button_light: None,
            button_light_failed: false,
            macro_missing: false,
            lock_lights: None,
            lock_failed: false,
            caps_lit: false,
            lock_choice: [false; 4],
            rgb: None,
            rgb_failed: false,
            razer: crate::keyboard::RAZER.into(),
            settle: Default::default(),
            reopen: false,
            own_levels: BTreeMap::new(),
            own_macros: BTreeMap::new(),
            accessories: [None, None],
            accessories_failed: [false; 2],
            speakers_unavailable: None,
            mouse: None,
            logirgb,
            rgb_step: (None, Instant::now()),
            held_since: BTreeMap::new(),
            colours: BTreeMap::new(),
        }
    }
    /// The state Test the lights shows, while it runs.
    pub fn test(&self) -> Option<AgentState> {
        self.test
    }
    pub fn testing(&self) -> bool {
        self.test.is_some()
    }
    /// Whether the test may show `state`: not once a transition stopped it, until its screen
    /// has ended (a `None` step). Clears that stop.
    pub fn may_test(&mut self, state: Option<AgentState>) -> bool {
        if state.is_some() && self.test_stopped {
            return false;
        }
        self.test_stopped = false;
        true
    }
    pub fn set_test(&mut self, state: Option<AgentState>) {
        self.test = state;
    }
    /// A transition ends a running test; its screen ends at its next step.
    pub fn stop_test(&mut self) {
        if self.test.take().is_some() {
            self.test_stopped = true;
        }
    }

    /// Milliseconds on the patterns' clock.
    pub fn millis(&self) -> u128 {
        self.since.elapsed().as_millis()
    }
    /// What the octave lights show for (state, octave) sources, on this clock.
    pub fn octaves(&self, sources: &[(AgentState, i8)]) -> Option<crate::feedback::Settings> {
        crate::status::lights(sources, &self.patterns, self.millis())
    }

    /// The keys down now, each with when it was first seen (`held_keys`).
    pub fn note_held(&mut self, down: Vec<Key>, now: Instant) {
        self.held_since.retain(|key, _| down.contains(key));
        for key in down {
            self.held_since.entry(key).or_insert(now);
        }
    }
    /// Paused: every light beside the Akai's goes back to what it showed before.
    pub fn rest(&mut self) {
        if let Some(lights) = &mut self.lock_lights {
            lights.restore(); // v7 ticket 113: paused, the keyboard LED shows its own state
        }
        // v7 ticket 128, v7.7 ticket 189: paused, the resting effects.
        for rgb in std::iter::once(&mut self.rgb)
            .chain(&mut self.accessories)
            .flatten()
        {
            rgb.restore();
        }
        if let Some(mouse) = &mut self.mouse {
            // v7.7 ticket 190: paused, the mouse's own stored lighting.
            mouse.want(crate::keyboard::MouseWant::Rest);
        }
    }
    /// v7.7 ticket 231: what the lights show and who sets it, from the same [`Self::sources`]
    /// the lights use: `Lights: finished · session /home/me/other`, or that they rest.
    pub fn holder(&self, agents: &[Known]) -> String {
        let sources = self.sources(agents);
        let states = sources.iter().map(|(_, s)| *s).collect::<Vec<_>>();
        let Some(i) = crate::status::busy_index(&states) else {
            return "Lights: resting (every agent and session idle)".into();
        };
        let state = crate::status::BUSY[i];
        let who = (sources.iter())
            .find(|(_, s)| *s == state)
            .map_or("", |(who, _)| who.as_str());
        if self.testing() {
            format!("Lights: {state} · Test the lights")
        } else if agents.iter().any(|(name, _, _)| name == who) {
            format!("Lights: {state} · agent {who}")
        } else {
            format!("Lights: {state} · session {who}")
        }
    }
    /// Every agent and outside-folder source with its state, for rumble alerts.
    pub fn sources(&self, agents: &[Known]) -> Vec<(String, AgentState)> {
        if let Some(state) = self.test() {
            return vec![("light test".into(), state)]; // v7.7 ticket 211
        }
        agents
            .iter()
            .map(|(name, _, state)| (name.clone(), *state))
            .chain(
                self.sessions
                    .iter()
                    .map(|(folder, state, _)| (folder.clone(), *state)),
            )
            .collect()
    }
    /// v7.8 ticket 28: the agent light device `device` (`status::FOLLOWERS` order) follows,
    /// when it's in the Agents list; else None: every agent, as before.
    pub fn follows(&self, device: usize) -> Option<&str> {
        let name = self.devices.as_ref()?.follows[device].as_deref()?;
        (self.agents.as_ref()?.iter())
            .any(|a| a.name == name)
            .then_some(name)
    }
    /// v7.8 ticket 28: of `all` (source, state), what device `device` shows: its agent's
    /// alone (none while that agent has no session: the device rests), or every source's.
    /// Test the lights reaches every device.
    pub fn states_for(
        &self,
        device: usize,
        all: &[(String, AgentState)],
    ) -> Vec<(String, AgentState)> {
        match self.follows(device).filter(|_| !self.testing()) {
            Some(name) => all.iter().filter(|(s, _)| s == name).cloned().collect(),
            None => all.to_vec(),
        }
    }
    pub fn device_states(&self, device: usize, agents: &[Known]) -> Vec<AgentState> {
        (self.states_for(device, &self.sources(agents)).into_iter())
            .map(|(_, state)| state)
            .collect()
    }
    /// v9 ticket 17: the colour of the project whose agent device `device` shows waiting.
    fn colour_for(&self, device: usize, agents: &[Known]) -> Option<crate::status::Colour> {
        let shown = self.states_for(device, &self.sources(agents));
        let states = shown.iter().map(|(_, s)| *s).collect::<Vec<_>>();
        let state = crate::status::BUSY[crate::status::busy_index(&states)?];
        (shown.iter())
            .filter(|(_, s)| *s == state && s.asks())
            .find_map(|(who, _)| self.colours.get(who).copied())
    }
    pub fn speakers_on(&self) -> bool {
        self.devices
            .as_ref()
            .is_some_and(|lights| lights.rgb_devices[1].on)
    }
    /// The keys every light shows as held; none while Test the lights shows its state, or
    /// with Show held keys on the lights off (v9 ticket 206).
    fn held_keys(&self, now: Instant) -> Vec<Key> {
        (self.held_since.iter())
            .filter(|_| !self.testing())
            .filter(|_| self.devices.as_ref().is_some_and(|d| d.held_keys))
            .filter(|(_, since)| now.saturating_duration_since(**since) >= HELD_FOR)
            .map(|(key, _)| *key)
            .collect()
    }
    /// The Xbox button light (v7 tickets 64 and 86): paused shows paused; running shows the
    /// most urgent busy agent state's Xbox pattern, or the plain running light when nothing is
    /// busy or its switches are off. A failed write gives the light up (restoring what it
    /// can) and says why.
    /// `ms` drives the tempo patterns (v7 ticket 134), which VibeConsole switches itself.
    pub fn show_button_at(&mut self, ms: u64, scene: &Scene, notice: &mut String) {
        use crate::gamepad::Light;
        let states = self.device_states(1, scene.agents); // v7.8 ticket 28
        let pattern = self
            .devices
            .as_ref()
            .filter(|p| p.on[1])
            .and_then(|p| crate::status::xbox_light(&states, p));
        let xbox_on = self.devices.as_ref().is_some_and(|p| p.on[1]);
        let light = match pattern {
            _ if !scene.running => Light::Paused,
            // v9 ticket 13: a held key is as bright as the light goes (half, where the state's
            // pattern already is), steady unless an agent waits.
            Some((pattern, level)) if xbox_on && !self.held_keys(scene.now).is_empty() => {
                Light::Agent(
                    match asking(&states) {
                        true => crate::status::at_tempo(pattern, ms, &self.patterns),
                        false => crate::status::Light::Steady,
                    },
                    match level {
                        XBOX_MAX_BRIGHTNESS => XBOX_MAX_BRIGHTNESS / 2,
                        _ => XBOX_MAX_BRIGHTNESS,
                    },
                )
            }
            None if xbox_on && !self.held_keys(scene.now).is_empty() => {
                Light::Agent(crate::status::Light::Steady, XBOX_MAX_BRIGHTNESS)
            }
            Some((pattern, brightness)) => Light::Agent(
                crate::status::at_tempo(pattern, ms, &self.patterns),
                brightness,
            ),
            None => Light::Running,
        };
        if !xbox_on {
            self.button_light_failed = false; // ticket 228: switched off is never a problem
        }
        let result = self.button_light.as_mut().map(|l| l.show(light));
        if let Some(Err(error)) = result {
            self.button_light = None;
            self.button_light_failed = true; // ticket 228: for System
            *notice = error.to_string();
        }
    }
    /// v9 ticket 207: whether the keyboards' lights may be used: not until a Razer keyboard has
    /// settled after it connected or dropped. Nothing is written until then, not even to put
    /// its lights back; then they open again.
    fn keyboard_settled(&mut self, now: Instant, notice: &mut String) -> bool {
        if self.settle.look(&self.razer, now) {
            self.reopen = true;
            let on = (self.devices.as_ref()).is_some_and(|d| d.keyboard_on || d.rgb_devices[0].on);
            if let Some(said) = self.settle.notice().filter(|_| on) {
                *notice = said;
            }
        }
        let ready = self.settle.ready(now);
        if ready && std::mem::take(&mut self.reopen) {
            (self.rgb, self.lock_lights) = (None, None);
            (self.rgb_failed, self.lock_failed) = (false, false);
        }
        ready
    }
    /// v7 ticket 113: the keyboard LED shows the most urgent busy agent state's pattern while
    /// output runs and the keyboard switch is on; otherwise (paused, nothing busy, switched
    /// off) it shows what it showed before. A failure gives the LED up and says why.
    pub fn show_lock(&mut self, scene: &Scene, notice: &mut String) {
        if !self.keyboard_settled(scene.now, notice) && scene.running {
            return;
        }
        let states = self.device_states(2, scene.agents); // v7.8 ticket 28
        let pattern = self
            .devices
            .as_ref()
            .filter(|p| p.keyboard_on)
            .and_then(|p| {
                // v9 ticket 13: lit for a held key while no agent's pattern shows.
                let held = !self.held_keys(scene.now).is_empty();
                crate::status::keyboard_light(&states, p)
                    .or(held.then_some(crate::status::Light::Steady))
            });
        let running = scene.running;
        let Some(light) = pattern.filter(|_| running) else {
            if let Some(lights) = &mut self.lock_lights {
                lights.restore();
            }
            return;
        };
        // v7 ticket 128: a new choice of lights puts the old ones back and opens the new.
        let chosen = self
            .devices
            .as_ref()
            .map_or([false; 4], |p| p.keyboard_leds);
        if chosen != self.lock_choice {
            self.lock_lights = None;
            self.lock_failed = false;
            self.macro_missing = false;
            self.lock_choice = chosen;
        }
        if self.lock_lights.is_none() && !self.lock_failed {
            match crate::keyboard::LockLights::open_with(chosen, &self.razer) {
                Ok(mut lights) => {
                    lights.keep_own(&mut self.own_macros);
                    if !lights.missing.is_empty() {
                        *notice = lights.missing.join("; ");
                    }
                    self.macro_missing = macro_missing(chosen, &lights.missing);
                    self.lock_lights = Some(lights);
                }
                Err(error) => {
                    self.lock_failed = true;
                    self.macro_missing = macro_missing(chosen, &[error.to_string()]);
                    *notice = error.to_string();
                }
            }
        }
        self.caps_lit |= self.lock_lights.as_ref().is_some_and(|l| l.caps_lock());
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let shown = self
            .lock_lights
            .as_mut()
            .map(|l| l.show(crate::status::light_on(light, ms)));
        if let Some(Err(error)) = shown {
            self.lock_lights = None; // dropping it restores what it can
            *notice = format!("Keyboard light: {error}; given up");
        }
    }
    /// v7 ticket 128: while running, a Razer keyboard's RGB shows the most urgent agent
    /// state's effect; idle, paused or switched off, its resting effect goes back. A missing
    /// driver is named once, and asked again only after RGB is switched off and on.
    /// v7.7 ticket 189: the Razer speakers and mousepad the same, each with its own effects.
    /// v7.7 ticket 212: `now` drives the in-step frames (tests pass a clock). With Keep
    /// effects in step on, breath and spectrum are written as static frames from one clock to
    /// every Razer device, counted from when the state began; a device whose frame takes
    /// longer than a frame's time is named, never assumed in step.
    /// v9 ticket 207: not the keyboard: it runs its own effect, sent once. About 20 frames a
    /// second made a BlackWidow answer wrongly and drop off USB.
    pub fn show_rgb_at(&mut self, now: Instant, scene: &Scene, notice: &mut String) -> bool {
        use crate::keyboard::RgbKeyboards;
        let states = self.sources(scene.agents);
        let states = states.iter().map(|(_, s)| *s).collect::<Vec<_>>();
        let running = scene.running;
        let lights = self.devices.clone();
        let busy = crate::status::busy_index(&states).filter(|_| running);
        if busy != self.rgb_step.0 {
            self.rgb_step = (busy, now);
        }
        let in_step = lights.as_ref().is_some_and(|p| p.rgb_in_step);
        // v7.7 ticket 239: with the G502 in step, the cycle starts when logirgb finished its
        // set (the mouse's own start); until then the first frame holds, for at most 1 s.
        let mouse_waits = in_step
            && busy.is_some()
            && lights.as_ref().is_some_and(|p| p.rgb_devices[3].on)
            && !self.mouse.as_ref().is_some_and(|m| m.unavailable());
        let began = self.rgb_step.1;
        let origin = match (self.mouse.as_ref()).and_then(|m| m.shown_since()) {
            Some(at) if mouse_waits && at >= began => Some(at),
            _ if mouse_waits && now.saturating_duration_since(began) < Duration::from_secs(1) => {
                None
            }
            _ => Some(began),
        };
        let ms = origin.map_or(0, |o| now.saturating_duration_since(o).as_millis());
        let period = lights
            .as_ref()
            .map_or(crate::status::STEP_PERIOD_MS, |p| p.rgb_step_period);
        let step = |effect: Option<crate::status::Rgb>| {
            effect.map(|e| {
                (in_step)
                    .then(|| crate::status::rgb_frame(e, ms, period))
                    .flatten()
                    .unwrap_or(e)
            })
        };
        let framed = |effect: Option<crate::status::Rgb>| {
            in_step && effect.is_some_and(|e| crate::status::rgb_frame(e, 0, period).is_some())
        };
        let held = self.held_keys(scene.now);
        let settled = self.keyboard_settled(scene.now, notice);
        // v7.7 ticket 199: each device shows its own set, else the shared one.
        let keyboard = lights.as_ref().filter(|p| p.rgb_devices[0].on);
        // v7.8 ticket 28: each RGB device its own agent's states (FOLLOWERS 3–6).
        let followed = (3..7)
            .map(|d| self.device_states(d, scene.agents))
            .collect::<Vec<_>>();
        let colours = (3..7)
            .map(|d| self.colour_for(d, scene.agents))
            .collect::<Vec<_>>();
        let states = &followed[0];
        let (razer, own) = (self.razer.as_path(), &mut self.own_levels);
        if settled || !running {
            drive_rgb(
                (&mut self.rgb, &mut self.rgb_failed, notice),
                keyboard.is_some(),
                // v7.7 ticket 188: idle while running is wanted too, for the resting effect.
                keyboard.filter(|_| running).map(|p| {
                    let set = p.rgb_set(0);
                    // v7.7 ticket 209: the most urgent state's own brightness.
                    let level =
                        crate::status::busy_index(states).map_or(0, |i| p.rgb_brightness[i]);
                    let effect = in_colour(crate::status::rgb_for(states, &set), colours[0]);
                    (effect, level, set.rest)
                }),
                keyboard.map(|p| p.rgb_set(0).rest),
                held_beside(states, keyboard.map(|p| p.rgb_set(0)), &held),
                |rest| {
                    let mut rgb = RgbKeyboards::open(razer, rest)?;
                    rgb.keep_own(own);
                    Ok(rgb)
                },
                "RGB keyboard",
            );
        }
        let speaker_failed = self.accessories_failed[0];
        for (i, (_, label, model)) in crate::status::ACCESSORIES.iter().enumerate() {
            let accessory = lights
                .as_ref()
                .filter(|p| p.rgb_devices[1 + i].on)
                .map(|p| p.rgb_set(1 + i));
            let states = &followed[1 + i];
            let frame = accessory.is_some_and(|set| framed(crate::status::rgb_for(states, &set)));
            let (open, began) = (self.accessories[i].is_some(), Instant::now());
            drive_rgb(
                (
                    &mut self.accessories[i],
                    &mut self.accessories_failed[i],
                    notice,
                ),
                accessory.is_some(),
                // Brightness is left alone on accessories (RgbKeyboards::open_accessory).
                accessory
                    .filter(|_| running && (i != 0 || open))
                    .map(|set| {
                        let effect = crate::status::rgb_for(states, &set);
                        let effect = in_colour(effect, colours[1 + i]);
                        let held = held_instead(states, effect, !held.is_empty());
                        (held.or(step(effect)), 255, set.rest)
                    }),
                accessory.map(|set| set.rest),
                (&[], [0; 3]),
                |rest| {
                    let driver = std::path::Path::new(crate::keyboard::RAZER_ACCESSORY);
                    RgbKeyboards::open_accessory(driver, rest, label, model)
                },
                label,
            );
            slow_frame(notice, open && frame && running, began, label);
        }
        let cleared = !self.speakers_on() && self.speakers_unavailable.take().is_some();
        let speakers_changed = speaker_failed != self.accessories_failed[0] || cleared;
        let mouse = (followed[3].as_slice(), colours[3]);
        self.show_mouse(mouse, running, !held.is_empty(), notice);
        speakers_changed
    }
    /// v7.7 ticket 190: while running, the G502 logo shows the most urgent state's effect as
    /// a logirgb preview; idle, paused or switched off, the mouse's own stored lighting goes
    /// back. A missing logirgb is named once, and asked again after the switch goes off and on.
    /// Ticket 191: logirgb runs on the worker's thread; this only hands over the latest want.
    fn show_mouse(
        &mut self,
        (states, colour): (&[AgentState], Option<crate::status::Colour>),
        running: bool,
        held: bool,
        notice: &mut String,
    ) {
        use crate::keyboard::MouseWant;
        let switched = self.devices.as_ref().filter(|p| p.rgb_devices[3].on);
        let effect = switched.and_then(|p| crate::status::rgb_for(states, &p.rgb_set(3)));
        let effect = in_colour(effect, colour);
        let want = match switched {
            None => MouseWant::Off,
            Some(p) => (held_instead(states, effect, held))
                // v7.7 ticket 212: in step, the period the Razer frames use.
                .or(effect.map(|e| match p.rgb_in_step {
                    true => crate::status::in_step_mouse(e, p.rgb_step_period),
                    false => e,
                }))
                .filter(|_| running)
                .map_or(MouseWant::Rest, MouseWant::Show),
        };
        if self.mouse.is_none() && matches!(want, MouseWant::Show(_)) {
            self.mouse = Some(crate::keyboard::MouseWorker::start(self.logirgb));
        }
        if let Some(mouse) = &mut self.mouse {
            mouse.want(want);
            if let Some(said) = mouse.notices().pop() {
                *notice = said;
            }
        }
    }
}
/// v9 ticket 17: a state's effect in its project's colour, if it has one.
fn in_colour(
    effect: Option<crate::status::Rgb>,
    colour: Option<crate::status::Colour>,
) -> Option<crate::status::Rgb> {
    effect.map(|e| colour.map_or(e, |colour| e.in_colour(colour)))
}
/// v7.7 ticket 228: the M light was chosen and what opening the keyboard lights said names it
/// as unavailable (`LockLights`' own words).
pub fn macro_missing(chosen: [bool; 4], said: &[String]) -> bool {
    chosen[3] && said.iter().any(|s| s.contains("M light: unavailable"))
}
/// v7.7 ticket 212: a frame write that took longer than the main loop's 50 ms can't keep
/// the device in step with the others: say so.
fn slow_frame(notice: &mut String, framed: bool, began: Instant, label: &str) {
    let took = began.elapsed();
    if framed && took > Duration::from_millis(50) {
        *notice = format!(
            "{label}: can't stay in step: a frame took {} ms",
            took.as_millis()
        );
    }
}
/// v7 ticket 128, v7.7 ticket 189: one Razer RGB device set: opened when first due (a
/// failure named once, retried after its switch goes off and on), the wanted state's effect
/// or (idle) its resting effect shown, the resting effect back when not wanted; an effect a
/// device lacks is named, a failed write gives up and restores what it can.
pub fn drive_rgb(
    (slot, failed, notice): (
        &mut Option<crate::keyboard::RgbKeyboards>,
        &mut bool,
        &mut String,
    ),
    switched: bool,
    wanted: Option<(Option<crate::status::Rgb>, u8, crate::status::Rgb)>,
    resting: Option<crate::status::Rgb>,
    (keys, lit): (&[Key], [u8; 3]),
    open: impl FnOnce(crate::status::Rgb) -> Result<crate::keyboard::RgbKeyboards>,
    label: &str,
) {
    if !switched {
        *failed = false;
    }
    let Some((effect, brightness, rest)) = wanted else {
        if let Some(rgb) = slot {
            // v7.7 ticket 271: a resting effect changed meanwhile goes on at once (once).
            if let Some(rest) = resting {
                rgb.rest = rest;
            }
            rgb.restore();
        }
        return;
    };
    if slot.is_none() && !*failed {
        match open(rest) {
            Ok(rgb) => *slot = Some(rgb),
            Err(error) => {
                *failed = true;
                *notice = error.to_string();
            }
        }
    }
    if let Some(rgb) = slot {
        rgb.rest = rest;
        let held = match keys {
            [] => Ok(false),
            keys => rgb.show_held(effect.map(|e| (e, brightness)), keys, lit),
        };
        let sent = match (held, effect) {
            (Ok(true), _) => Ok(()),
            (Ok(false), Some(effect)) => rgb.show(effect, brightness),
            (Ok(false), None) => rgb.show_rest(),
            (Err(error), _) => Err(error),
        };
        if let Some(missing) = rgb.unavailable.take() {
            *notice = format!("{label}: {missing}");
        }
        if let Err(error) = sent {
            *slot = None; // dropping it restores what it can
            *failed = true; // v8 ticket 204: not reopened every tick (a stuck write waits 2 s)
            *notice = format!("{label}: {error}; given up");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v9 ticket 17: colour lights show the project of the agent that waits; one that only works
    /// keeps the state's own colour.
    #[test]
    fn a_waiting_agents_project_colours_the_lights() {
        use crate::status::Rgb;
        let mut lights = Lights::new(|| Box::new(|_: &[&str]| Err("not run in tests".into())));
        lights.colours = [("a", [1, 2, 3]), ("b", [4, 5, 6])]
            .map(|(name, colour)| (name.to_owned(), colour))
            .into();
        let of = |b| {
            let agents = [
                ("a", AgentState::Thinking),
                ("b", b),
                ("c", AgentState::Idle),
            ];
            let agents = agents.map(|(name, state)| (name.into(), name.into(), state));
            lights.colour_for(3, &agents)
        };
        assert_eq!(of(AgentState::NeedsInput), Some([4, 5, 6]));
        assert_eq!(of(AgentState::Finished), None);
        let pulse = Rgb::BreathTwo([9; 3], [0; 3]);
        assert_eq!(
            in_colour(Some(pulse), Some([4, 5, 6])),
            Some(Rgb::BreathTwo([4, 5, 6], [0; 3]))
        );
        assert_eq!(in_colour(Some(Rgb::Off), Some([4, 5, 6])), Some(Rgb::Off));
    }

    /// v7.7 ticket 211: a transition stops the test; the stopped screen shows no further
    /// step until it ends, and then a new test may run.
    #[test]
    fn a_stopped_test_waits_for_its_screen_to_end() {
        let mut lights = Lights::new(|| Box::new(|_: &[&str]| Err("not run in tests".into())));
        assert!(lights.may_test(Some(AgentState::Thinking)));
        lights.set_test(Some(AgentState::Thinking));
        lights.stop_test();
        assert!(!lights.testing());
        assert!(!lights.may_test(Some(AgentState::Finished)), "stopped");
        assert!(lights.may_test(None), "its screen ends");
        assert!(lights.may_test(Some(AgentState::Finished)), "a new test");
    }
}
