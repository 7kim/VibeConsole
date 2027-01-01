//! v9 ticket 13: each light shows the keys held now beside the agents' states, and goes back
//! to what it showed when they are let go, on pause and on quit.

use super::*;
use crate::status::{DevicePatterns, Rgb};
use std::sync::{Arc, Mutex};

const WHITE: [u8; 3] = [255; 3];
const BLUE: [u8; 3] = [0, 0, 255];
const ORANGE: [u8; 3] = [255, 128, 0];

/// A session with fake OpenRazer, xone and lock-light files, output running, F on one pad.
struct Desk {
    dir: PathBuf,
    ui: Terminal,
    clock: crate::gamepad::Clock,
    pad: Control,
    leds: Arc<Mutex<Vec<bool>>>,
}
impl Desk {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for board in ["kbd", "accessory"] {
            let board = dir.join(board).join("0003:1532:0001.0001");
            std::fs::create_dir_all(&board).unwrap();
            std::fs::write(board.join("device_type"), "Razer Firefly\n").unwrap();
            std::fs::write(board.join("matrix_brightness"), "200\n").unwrap();
            for f in [
                "none", "spectrum", "wave", "static", "breath", "reactive", "custom",
            ] {
                std::fs::write(board.join(format!("matrix_effect_{f}")), "").unwrap();
            }
            std::fs::write(board.join("matrix_custom_frame"), "").unwrap();
        }
        let gip = dir.join("leds/gip0.0");
        std::fs::create_dir_all(&gip).unwrap();
        std::fs::write(gip.join("mode"), "1\n").unwrap();
        std::fs::write(gip.join("brightness"), "20\n").unwrap();
        let path = dir.join("mappings.tsv");
        mappings::save(&path, &[]).unwrap();
        let mut ui = Terminal::open_mode(&path, true).unwrap();
        let clock = crate::gamepad::Clock::stopped();
        ui.clock = clock.clone();
        let rest = Rgb::SPECTRUM;
        use crate::keyboard::RgbKeyboards;
        ui.lights.rgb = Some(RgbKeyboards::open(&dir.join("kbd"), rest).unwrap());
        ui.lights.accessories[1] = Some(
            RgbKeyboards::open_accessory(&dir.join("accessory"), rest, "Mousepad", "Firefly")
                .unwrap(),
        );
        ui.lights.button_light =
            Some(crate::gamepad::ButtonLight::open(&dir.join("leds"), &dir).unwrap());
        let leds = Arc::new(Mutex::new(Vec::new()));
        let seen = leds.clone();
        let led = crate::keyboard::Led::new(
            "test keyboard",
            false,
            Box::new(move |on| {
                seen.lock().unwrap().push(on);
                Ok(())
            }),
        );
        ui.lights.lock_lights = Some(crate::keyboard::LockLights::with(vec![led]));
        let mut patterns = DevicePatterns {
            keyboard_on: true,
            rgb_in_step: false,
            rgb_brightness: [120; 4],
            ..DevicePatterns::default()
        };
        patterns.on[1] = true;
        patterns.rgb_devices[0].on = true;
        patterns.rgb_devices[2].on = true;
        ui.lights.devices = Some(patterns);
        ui.agents.states = vec![("claude".into(), "claude".into(), AgentState::Idle)];
        let pad = Control::from_note(10, 36).unwrap();
        let mapping = mappings::Mapping::new(pad, "F", "hold").unwrap();
        let mut output = crate::keyboard::Output::recording(&[mapping]).unwrap();
        output.keyboard.resume();
        ui.output = Some(output);
        ui.modes.fire();
        let mut desk = Self {
            dir,
            ui,
            clock,
            pad,
            leds,
        };
        desk.ui.show_lights();
        desk.clear();
        desk
    }
    fn hold(&mut self, ms: u64) {
        let output = self.ui.output.as_mut().unwrap();
        output.observe(crate::Event::Press(self.pad)).unwrap();
        self.ui.show_lights();
        self.clock.advance(Duration::from_millis(ms));
        self.ui.show_lights();
    }
    fn let_go(&mut self) {
        let output = self.ui.output.as_mut().unwrap();
        let release = crate::Event::Release(self.pad, crate::ReleaseType::NoteOff);
        output.observe(release).unwrap();
        self.ui.show_lights();
    }
    fn agent(&mut self, state: AgentState) {
        self.ui.agents.states[0].2 = state;
        self.ui.show_lights();
    }
    fn file(&self, board: &str, file: &str) -> Vec<u8> {
        let board = self.dir.join(board).join("0003:1532:0001.0001");
        std::fs::read(board.join(file)).unwrap()
    }
    /// Empties what was written so far.
    fn clear(&self) {
        for board in ["kbd", "accessory"] {
            let board = self.dir.join(board).join("0003:1532:0001.0001");
            for file in ["spectrum", "static", "custom"] {
                std::fs::write(board.join(format!("matrix_effect_{file}")), "").unwrap();
            }
            std::fs::write(board.join("matrix_custom_frame"), "").unwrap();
        }
        self.leds.lock().unwrap().clear();
    }
    /// The colours the keyboard's last frame gives F (row 3, column 5) and every other key.
    fn frame(&self) -> Option<([u8; 3], [u8; 3])> {
        let bytes = self.file("kbd", "matrix_custom_frame");
        if bytes.is_empty() {
            return None;
        }
        assert_eq!(bytes.len(), 6 * (3 + 22 * 3), "six whole rows");
        let mut others = std::collections::BTreeSet::new();
        let mut f = [0; 3];
        for (row, bytes) in bytes.chunks(3 + 22 * 3).enumerate() {
            assert_eq!(bytes[..3], [u8::try_from(row).unwrap(), 0, 21]);
            for (column, colour) in bytes[3..].chunks(3).enumerate() {
                let colour = <[u8; 3]>::try_from(colour).unwrap();
                if (row, column) == (3, 5) {
                    f = colour;
                } else {
                    others.insert(colour);
                }
            }
        }
        assert_eq!(others.len(), 1, "one colour behind the held key");
        assert_eq!(self.file("kbd", "matrix_effect_custom"), b"1", "shown");
        Some((f, others.pop_first().unwrap()))
    }
    fn xbox(&self) -> [String; 2] {
        ["mode", "brightness"].map(|file| {
            let file = self.dir.join("leds/gip0.0").join(file);
            std::fs::read_to_string(file).unwrap().trim().to_owned()
        })
    }
}

#[test]
fn a_held_key_shows_on_every_light_until_it_is_let_go() {
    let mut desk = Desk::new("held-idle");
    desk.hold(100);
    assert_eq!(desk.frame(), None, "a tap never reaches a light");
    assert_eq!(desk.xbox(), ["1", "20"]);
    desk.clock.advance(Duration::from_millis(300));
    desk.ui.show_lights();
    assert_eq!(desk.frame(), Some((WHITE, [0; 3])));
    assert_eq!(desk.file("accessory", "matrix_effect_static"), WHITE);
    assert_eq!(desk.xbox(), ["1", "50"]);
    assert_eq!(*desk.leds.lock().unwrap(), [true]);
    desk.clear();
    desk.ui.show_lights();
    assert_eq!(desk.frame(), None, "written once");
    desk.let_go();
    for board in ["kbd", "accessory"] {
        assert_eq!(desk.file(board, "matrix_effect_spectrum"), b"1", "{board}");
    }
    assert_eq!(desk.xbox(), ["1", "20"]);
    assert_eq!(*desk.leds.lock().unwrap(), [false]);
    std::fs::remove_dir_all(&desk.dir).unwrap();
}

#[test]
fn a_held_key_never_hides_an_agent_that_waits() {
    let mut desk = Desk::new("held-asking");
    let shown = &mut desk.ui.lights.devices.as_mut().unwrap();
    shown.keyboard[1] = crate::status::Light::Off; // needs input: the lock LED stays off
    desk.agent(AgentState::NeedsInput);
    let pattern = desk.xbox()[0].clone();
    desk.clear();
    desk.hold(400);
    // The keyboard has room for both: the state's colour, the held key on it.
    assert_eq!(desk.frame(), Some((BLUE, ORANGE)));
    assert_eq!(desk.file("kbd", "matrix_brightness"), b"120");
    // One-colour lights keep the agent's.
    assert_eq!(desk.file("accessory", "matrix_effect_static"), b"");
    assert_eq!(desk.xbox()[0], pattern);
    assert_eq!(*desk.leds.lock().unwrap(), [] as [bool; 0]);
    // Its state changes while the key is down: at once.
    desk.agent(AgentState::Idle);
    assert_eq!(desk.frame(), Some((WHITE, [0; 3])));
    assert_eq!(desk.file("kbd", "matrix_brightness"), b"200", "its own");
    desk.agent(AgentState::NeedsInput);
    desk.clear();
    desk.let_go();
    assert_eq!(desk.file("kbd", "matrix_effect_static"), ORANGE);
    assert_eq!(desk.file("kbd", "matrix_brightness"), b"120");
    std::fs::remove_dir_all(&desk.dir).unwrap();
}

#[test]
fn pause_and_quit_take_the_held_key_off_every_light() {
    for quit in [false, true] {
        let mut desk = Desk::new(if quit { "held-quit" } else { "held-pause" });
        desk.hold(400);
        assert!(desk.frame().is_some());
        desk.clear();
        let (dir, leds) = (desk.dir.clone(), desk.leds.clone());
        let read = |board: &str| {
            let board = dir.join(board).join("0003:1532:0001.0001");
            std::fs::read(board.join("matrix_effect_spectrum")).unwrap()
        };
        if quit {
            drop(desk);
            let brightness = std::fs::read_to_string(dir.join("leds/gip0.0/brightness"));
            assert_eq!(brightness.unwrap().trim(), "20");
        } else {
            desk.ui.suspend(ModeCause::Reloaded).unwrap();
            desk.ui.show_lights();
            assert_eq!(desk.xbox(), ["4", "20"], "paused");
        }
        assert_eq!([read("kbd"), read("accessory")], [b"1", b"1"]);
        assert_eq!(*leds.lock().unwrap(), [false]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_switched_off_light_shows_no_held_key() {
    let mut desk = Desk::new("held-off");
    let lights = desk.ui.lights.devices.as_mut().unwrap();
    lights.on[1] = false;
    lights.keyboard_on = false;
    lights.rgb_devices[0].on = false;
    lights.rgb_devices[2].on = false;
    desk.hold(400);
    assert_eq!(desk.frame(), None);
    assert_eq!(desk.file("accessory", "matrix_effect_static"), b"");
    assert_eq!(desk.xbox(), ["1", "20"]);
    assert_eq!(*desk.leds.lock().unwrap(), [] as [bool; 0]);
    std::fs::remove_dir_all(&desk.dir).unwrap();
}

/// v9 ticket 206: Show held keys on the lights, switched off in Status light patterns: the
/// lights go back at once, no later hold changes them, and agent states still show.
#[test]
fn held_keys_can_be_switched_off_for_every_light() {
    let mut desk = Desk::new("held-setting");
    desk.hold(400);
    assert!(desk.frame().is_some(), "on as shipped");
    desk.clear();
    desk.ui.lights.devices.as_mut().unwrap().held_keys = false;
    desk.ui.show_lights();
    for board in ["kbd", "accessory"] {
        assert_eq!(desk.file(board, "matrix_effect_spectrum"), b"1", "{board}");
    }
    assert_eq!(desk.xbox(), ["1", "20"]);
    assert_eq!(*desk.leds.lock().unwrap(), [false]);
    desk.let_go();
    desk.clear();
    desk.hold(400);
    assert_eq!(desk.frame(), None);
    assert_eq!(desk.file("accessory", "matrix_effect_static"), b"");
    assert_eq!(desk.xbox(), ["1", "20"]);
    assert_eq!(*desk.leds.lock().unwrap(), [] as [bool; 0]);
    desk.agent(AgentState::NeedsInput);
    assert_eq!(desk.file("kbd", "matrix_effect_static"), ORANGE);
    assert_eq!(desk.file("accessory", "matrix_effect_static"), ORANGE);
    std::fs::remove_dir_all(&desk.dir).unwrap();
}

/// v9 ticket 206: its row in Status light patterns saves it, and nothing else.
#[test]
fn the_held_keys_row_saves_only_its_switch() {
    let dir = std::env::temp_dir().join(format!("vibeconsole-held-row-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    mappings::save(&path, &[]).unwrap();
    let mut wanted = mappings::load_config(&path).unwrap();
    for (shown, on) in [("On", false), ("Off", true)] {
        let row = 19
            + rgb_rows(&wanted.device_lights, &["A", "B", "C", "D"])
                .iter()
                .position(|(label, _)| *label == format!("Show held keys on the lights: {shown}"))
                .unwrap();
        let mut keys = vec![Key::Down; row];
        keys.extend([Key::Enter, Key::Escape]);
        let mut ui = Script {
            keys: keys.into(),
            ..Default::default()
        };
        light_patterns_menu(&mut ui, &path).unwrap();
        assert!(ui.keys.is_empty());
        wanted.device_lights.held_keys = on;
        assert_eq!(mappings::load_config(&path).unwrap(), wanted);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
