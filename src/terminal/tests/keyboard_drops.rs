//! v9 ticket 207: a Razer keyboard gets its effect once instead of a stream of frames, and its
//! lights wait until it has settled after it connects or drops.

use super::*;
use crate::status::{DevicePatterns, Rgb};

const EFFECTS: [&str; 6] = ["none", "spectrum", "wave", "static", "breath", "reactive"];

/// A session with a fake OpenRazer folder for keyboards and one for the mousepad.
struct Desk {
    dir: PathBuf,
    ui: Terminal,
    clock: crate::gamepad::Clock,
}
impl Desk {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vibeconsole-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("kbd")).unwrap();
        device(&dir.join("accessory/0003:1532:0C04.0001"));
        let path = dir.join("mappings.tsv");
        mappings::save(&path, &[]).unwrap();
        let mut ui = Terminal::open_mode(&path, true).unwrap();
        let clock = crate::gamepad::Clock::stopped();
        ui.clock = clock.clone();
        ui.lights.razer = dir.join("kbd");
        ui.lights.accessories[1] = Some(
            crate::keyboard::RgbKeyboards::open_accessory(
                &dir.join("accessory"),
                Rgb::SPECTRUM,
                "Mousepad",
                "Firefly",
            )
            .unwrap(),
        );
        let mut patterns = DevicePatterns {
            keyboard_on: true,
            keyboard_leds: [false, false, false, true], // the M light: no real LED in a test
            ..DevicePatterns::default()
        };
        assert!(patterns.rgb_in_step, "on as shipped");
        patterns.keyboard[2] = crate::status::Light::SlowPulse;
        patterns.rgb_devices[0].on = true;
        patterns.rgb_devices[2].on = true;
        ui.lights.devices = Some(patterns);
        ui.agents.states = vec![("claude".into(), "claude".into(), AgentState::Thinking)];
        ui.output = Some(crate::keyboard::Output::recording(&[]).unwrap());
        ui.modes.fire();
        Self { dir, ui, clock }
    }
    fn board(&self, id: u32) -> PathBuf {
        self.dir.join(format!("kbd/0003:1532:021A.{id:04X}"))
    }
    fn plug(&mut self, id: u32) {
        device(&self.board(id));
        self.ui.show_lights();
    }
    fn unplug(&mut self, id: u32) {
        std::fs::remove_dir_all(self.board(id)).unwrap();
    }
    fn after(&mut self, secs: u64) {
        self.clock.advance(Duration::from_secs(secs));
        self.ui.show_lights();
    }
    /// The breath and the M light the keyboard was sent.
    fn sent(&self, id: u32) -> (Vec<u8>, String) {
        let board = self.board(id);
        (
            std::fs::read(board.join("matrix_effect_breath")).unwrap(),
            std::fs::read_to_string(board.join("macro_led_state")).unwrap(),
        )
    }
    /// Nothing reaches the keyboard until `secs` after it connected; then both lights do.
    fn lights_after(&mut self, id: u32, secs: u64) {
        self.after(secs - 1);
        assert_eq!(self.sent(id), (vec![], "0\n".into()), "{secs} s: too early");
        self.after(1);
        assert_eq!(self.sent(id), (vec![0, 0, 255], "1".into()), "{secs} s");
    }
}
impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn device(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("device_type"), "Razer Firefly\n").unwrap();
    std::fs::write(dir.join("matrix_brightness"), "200\n").unwrap();
    std::fs::write(dir.join("macro_led_state"), "0\n").unwrap();
    for effect in EFFECTS {
        std::fs::write(dir.join(format!("matrix_effect_{effect}")), "").unwrap();
    }
}

#[test]
fn in_step_the_keyboard_gets_its_own_breath_once() {
    let mut desk = Desk::new("drops-once");
    desk.plug(1);
    desk.lights_after(1, 5);
    let breath = desk.board(1).join("matrix_effect_breath");
    std::fs::write(&breath, "").unwrap();
    let small = desk.board(1).join("macro_led_state");
    std::fs::write(&small, "").unwrap();
    let pad = desk
        .dir
        .join("accessory/0003:1532:0C04.0001/matrix_effect_static");
    let mut frames = std::collections::BTreeSet::new();
    let start = Instant::now();
    for ms in (0..4000).step_by(250) {
        desk.ui.show_rgb_at(start + Duration::from_millis(ms));
        frames.insert(std::fs::read(&pad).unwrap());
    }
    assert!(frames.len() > 4, "the mousepad stays in step: {frames:?}");
    assert_eq!(std::fs::read(&breath).unwrap(), b"", "sent once");
    for _ in 0..12 {
        desk.ui.show_lights();
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read(&small).unwrap(), b"", "the M light too");
    let fixed = desk.board(1).join("matrix_effect_static");
    assert_eq!(std::fs::read(fixed).unwrap(), b"", "no frames");
}

#[test]
fn a_keyboard_that_drops_gets_its_lights_back_after_a_longer_wait() {
    let mut desk = Desk::new("drops-wait");
    desk.ui.show_lights(); // none connected yet
    desk.plug(1);
    desk.lights_after(1, 5);
    // It comes back under a new name at once, as the kernel gives it.
    for (id, wait) in (2..).zip([10, 20, 40, 80, 160, 300, 300]) {
        desk.unplug(id - 1);
        desk.plug(id);
        assert!(
            desk.ui.notice.contains(&format!("{wait} s")),
            "{}",
            desk.ui.notice
        );
        desk.lights_after(id, wait);
    }
    // Ten quiet minutes, then a drop seen while it is gone: one drop, from the start again.
    desk.after(601);
    desk.unplug(8);
    desk.ui.show_lights();
    desk.after(2);
    desk.plug(9);
    desk.lights_after(9, 10);
}

#[test]
fn a_keyboard_still_restarting_starts_the_wait_again() {
    let mut desk = Desk::new("drops-restart");
    desk.plug(1);
    desk.after(4);
    desk.unplug(1);
    desk.plug(2);
    desk.lights_after(2, 5);
}

#[test]
fn a_dropping_keyboard_is_not_written_to_and_keeps_its_own_values() {
    let mut desk = Desk::new("drops-own");
    device(&desk.board(1));
    let other_link = desk.dir.join("kbd/0003:1532:021A.0101");
    std::fs::create_dir(&other_link).unwrap();
    desk.ui.show_lights();
    desk.lights_after(1, 5);
    let read = |desk: &Desk, id: u32, file: &str| {
        std::fs::read_to_string(desk.board(id).join(file)).unwrap()
    };
    let level = read(&desk, 1, "matrix_brightness");
    assert_ne!(level, "200", "the state's own brightness");
    // One link goes first: nothing is put back on the part still there.
    std::fs::remove_dir(&other_link).unwrap();
    desk.ui.show_lights();
    assert_eq!(read(&desk, 1, "matrix_effect_spectrum"), "");
    assert_eq!(read(&desk, 1, "matrix_brightness"), level);
    assert_eq!(read(&desk, 1, "macro_led_state"), "1");
    // It comes back still showing VibeConsole's brightness and M light.
    desk.unplug(1);
    device(&desk.board(2));
    std::fs::write(desk.board(2).join("matrix_brightness"), &level).unwrap();
    std::fs::write(desk.board(2).join("macro_led_state"), "1").unwrap();
    desk.ui.show_lights();
    desk.after(10);
    assert_eq!(desk.sent(2), (vec![0, 0, 255], "1".into()));
    desk.ui.pause_by(Opener::Enter).unwrap();
    desk.ui.show_lights();
    assert_eq!(read(&desk, 2, "matrix_brightness"), "200");
    assert_eq!(read(&desk, 2, "macro_led_state"), "0");
}

/// Thinking pulses a light once a second: on a Razer keyboard that was a command each time.
#[test]
fn a_razer_keyboards_small_lights_stay_on_instead_of_blinking() {
    use crate::keyboard::{Led, LockLights};
    use crate::status::Light;
    let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let led = |name: &'static str| {
        let writes = writes.clone();
        let write = move |on| {
            writes.lock().unwrap().push((name, on));
            Ok(())
        };
        Led::new(&format!("{name}: Scroll Lock"), false, Box::new(write))
    };
    let mut lights = LockLights::with(vec![led("Razer BlackWidow"), led("Plain")]);
    for ms in [1000, 2000, 3000] {
        lights.show_light(Light::SlowPulse, ms).unwrap();
    }
    let sent = std::mem::take(&mut *writes.lock().unwrap());
    assert_eq!(
        sent,
        [
            ("Razer BlackWidow", true),
            ("Plain", false),
            ("Plain", true),
            ("Plain", false)
        ]
    );
    lights.show_light(Light::Off, 4000).unwrap();
    assert_eq!(*writes.lock().unwrap(), [("Razer BlackWidow", false)]);
}
