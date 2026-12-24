//! The lights beside the Akai's: the Xbox button, the keyboard's lock LED, the Razer devices
//! and the mouse. Each shows the agents' states and (v9 ticket 13) the keys held now, and goes
//! back to what it showed before when neither is due, on pause and on quit.

use super::*;
use crate::status::{Rgb, XBOX_MAX_BRIGHTNESS, held_colour};
use vibeconsole_core::key::Key;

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

impl Terminal {
    /// Every light but the Akai's, as of now.
    pub(super) fn show_lights(&mut self) {
        let now = self.clock.now();
        let down = (self.output.as_ref())
            .map(|output| output.keyboard.held_keys().collect::<Vec<_>>())
            .unwrap_or_default();
        self.held_since.retain(|key, _| down.contains(key));
        for key in down {
            self.held_since.entry(key).or_insert(now);
        }
        self.show_button_light();
        self.show_lock_light();
        self.show_rgb();
    }
    /// The keys every light shows as held; none while Test the lights shows its state.
    fn held_keys(&self) -> Vec<Key> {
        let now = self.clock.now();
        (self.held_since.iter())
            .filter(|_| !self.lights.testing())
            .filter(|(_, since)| now.saturating_duration_since(**since) >= HELD_FOR)
            .map(|(key, _)| *key)
            .collect()
    }
    /// The Xbox button light (v7 tickets 64 and 86): paused shows paused; running shows the
    /// most urgent busy agent state's Xbox pattern, or the plain running light when nothing is
    /// busy or its switches are off. A failed write gives the light up (restoring what it
    /// can) and says why.
    pub(super) fn show_button_light(&mut self) {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.show_button_light_at(ms);
    }
    /// `ms` drives the tempo patterns (v7 ticket 134), which VibeConsole switches itself.
    pub(super) fn show_button_light_at(&mut self, ms: u64) {
        use crate::gamepad::Light;
        let states = self.device_states(1); // v7.8 ticket 28
        let pattern = self
            .device_lights
            .as_ref()
            .filter(|p| p.on[1])
            .and_then(|p| crate::status::xbox_light(&states, p));
        let xbox_on = self.device_lights.as_ref().is_some_and(|p| p.on[1]);
        let light = match pattern {
            _ if !(self.output.is_some() && !self.suspended) => Light::Paused,
            // v9 ticket 13: a held key is as bright as the light goes (half, where the state's
            // pattern already is), steady unless an agent waits.
            Some((pattern, level)) if xbox_on && !self.held_keys().is_empty() => Light::Agent(
                match asking(&states) {
                    true => crate::status::at_tempo(pattern, ms, self.lights.patterns()),
                    false => crate::status::Light::Steady,
                },
                match level {
                    XBOX_MAX_BRIGHTNESS => XBOX_MAX_BRIGHTNESS / 2,
                    _ => XBOX_MAX_BRIGHTNESS,
                },
            ),
            None if xbox_on && !self.held_keys().is_empty() => {
                Light::Agent(crate::status::Light::Steady, XBOX_MAX_BRIGHTNESS)
            }
            Some((pattern, brightness)) => Light::Agent(
                crate::status::at_tempo(pattern, ms, self.lights.patterns()),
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
            self.notice = error.to_string();
        }
    }
    /// v7 ticket 113: the keyboard LED shows the most urgent busy agent state's pattern while
    /// output runs and the keyboard switch is on; otherwise (paused, nothing busy, switched
    /// off) it shows what it showed before. A failure gives the LED up and says why.
    pub(super) fn show_lock_light(&mut self) {
        let states = self.device_states(2); // v7.8 ticket 28
        let pattern = self
            .device_lights
            .as_ref()
            .filter(|p| p.keyboard_on)
            .and_then(|p| {
                // v9 ticket 13: lit for a held key while no agent's pattern shows.
                let held = !self.held_keys().is_empty();
                crate::status::keyboard_light(&states, p)
                    .or(held.then_some(crate::status::Light::Steady))
            });
        let running = self.output.is_some() && !self.suspended;
        let Some(light) = pattern.filter(|_| running) else {
            if let Some(lights) = &mut self.lock_lights {
                lights.restore();
            }
            return;
        };
        // v7 ticket 128: a new choice of lights puts the old ones back and opens the new.
        let chosen = self
            .device_lights
            .as_ref()
            .map_or([false; 4], |p| p.keyboard_leds);
        if chosen != self.lock_choice {
            self.lock_lights = None;
            self.lock_failed = false;
            self.macro_missing = false;
            self.lock_choice = chosen;
        }
        if self.lock_lights.is_none() && !self.lock_failed {
            let razer = std::path::Path::new(crate::keyboard::RAZER);
            match crate::keyboard::LockLights::open_with(chosen, razer) {
                Ok(lights) => {
                    if !lights.missing.is_empty() {
                        self.notice = lights.missing.join("; ");
                    }
                    self.macro_missing = macro_missing(chosen, &lights.missing);
                    self.lock_lights = Some(lights);
                }
                Err(error) => {
                    self.lock_failed = true;
                    self.macro_missing = macro_missing(chosen, &[error.to_string()]);
                    self.notice = error.to_string();
                }
            }
        }
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let shown = self
            .lock_lights
            .as_mut()
            .map(|l| l.show(crate::status::light_on(light, ms)));
        if let Some(Err(error)) = shown {
            self.lock_lights = None; // dropping it restores what it can
            self.notice = format!("Keyboard light: {error}; given up");
        }
    }
    /// v7 ticket 128: while running, a Razer keyboard's RGB shows the most urgent agent
    /// state's effect; idle, paused or switched off, its resting effect goes back. A missing
    /// driver is named once, and asked again only after RGB is switched off and on.
    /// v7.7 ticket 189: the Razer speakers and mousepad the same, each with its own effects.
    pub(super) fn show_rgb(&mut self) {
        self.show_rgb_at(Instant::now());
    }
    /// v7.7 ticket 212: `now` drives the in-step frames (tests pass a clock). With Keep
    /// effects in step on, breath and spectrum are written as static frames from one clock to
    /// every Razer device, counted from when the state began; a device whose frame takes
    /// longer than a frame's time is named, never assumed in step.
    pub(super) fn show_rgb_at(&mut self, now: Instant) {
        use crate::keyboard::RgbKeyboards;
        let states = self.alert_states();
        let states = states.iter().map(|(_, s)| *s).collect::<Vec<_>>();
        let running = self.output.is_some() && !self.suspended;
        let lights = self.device_lights.clone();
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
        let held = self.held_keys();
        // v7.7 ticket 199: each device shows its own set, else the shared one.
        let keyboard = lights.as_ref().filter(|p| p.rgb_devices[0].on);
        // v7.8 ticket 28: each RGB device its own agent's states (FOLLOWERS 3–6).
        let followed = (3..7).map(|d| self.device_states(d)).collect::<Vec<_>>();
        let states = &followed[0];
        let frame = keyboard.is_some_and(|p| framed(crate::status::rgb_for(states, &p.rgb_set(0))));
        let (open, began) = (self.rgb.is_some(), Instant::now());
        drive_rgb(
            (&mut self.rgb, &mut self.rgb_failed, &mut self.notice),
            keyboard.is_some(),
            // v7.7 ticket 188: idle while running is wanted too, for the resting effect.
            keyboard.filter(|_| running).map(|p| {
                let set = p.rgb_set(0);
                // v7.7 ticket 209: the most urgent state's own brightness.
                let level = crate::status::busy_index(states).map_or(0, |i| p.rgb_brightness[i]);
                (step(crate::status::rgb_for(states, &set)), level, set.rest)
            }),
            keyboard.map(|p| p.rgb_set(0).rest),
            held_beside(states, keyboard.map(|p| p.rgb_set(0)), &held),
            |rest| RgbKeyboards::open(std::path::Path::new(crate::keyboard::RAZER), rest),
            "RGB keyboard",
        );
        slow_frame(
            &mut self.notice,
            open && frame && running,
            began,
            "RGB keyboard",
        );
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
                    &mut self.notice,
                ),
                accessory.is_some(),
                // Brightness is left alone on accessories (RgbKeyboards::open_accessory).
                accessory
                    .filter(|_| running && (i != 0 || open))
                    .map(|set| {
                        let effect = crate::status::rgb_for(states, &set);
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
            slow_frame(&mut self.notice, open && frame && running, began, label);
        }
        let cleared = !self.speakers_on() && self.speakers_unavailable.take().is_some();
        if speaker_failed != self.accessories_failed[0] || cleared {
            self.refresh_speaker_problem();
        }
        self.show_mouse(&followed[3], running, !held.is_empty());
    }
    /// v7.7 ticket 190: while running, the G502 logo shows the most urgent state's effect as
    /// a logirgb preview; idle, paused or switched off, the mouse's own stored lighting goes
    /// back. A missing logirgb is named once, and asked again after the switch goes off and on.
    /// Ticket 191: logirgb runs on the worker's thread; this only hands over the latest want.
    pub(super) fn show_mouse(&mut self, states: &[AgentState], running: bool, held: bool) {
        use crate::keyboard::MouseWant;
        let switched = self.device_lights.as_ref().filter(|p| p.rgb_devices[3].on);
        let effect = switched.and_then(|p| crate::status::rgb_for(states, &p.rgb_set(3)));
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
            #[cfg(not(test))]
            let runner = crate::keyboard::logirgb_runner;
            // Tests never start the real logirgb; they put a fake one in `mouse`.
            #[cfg(test)]
            let runner = || -> crate::gamepad::Runner {
                Box::new(|_: &[&str]| Err("logirgb: not run in tests".into()))
            };
            self.mouse = Some(crate::keyboard::MouseWorker::start(runner));
        }
        if let Some(mouse) = &mut self.mouse {
            mouse.want(want);
            if let Some(notice) = mouse.notices().pop() {
                self.notice = notice;
            }
        }
    }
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
pub(super) fn drive_rgb(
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
