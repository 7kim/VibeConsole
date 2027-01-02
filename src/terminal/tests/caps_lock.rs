//! A saved password typed while Caps Lock is on: the same text arrives, or nothing is typed.
//! Every test reads made-up lights in its own folder, never this computer's.
use super::*;

/// Forces LED fallback and sets each keyboard's fake Caps Lock light.
pub(super) fn lights(ui: &mut Terminal, dir: &Path, on: &[bool]) {
    ui.script.as_mut().unwrap().caps_lock_reply = None;
    ui.passwords.leds = dir.join("leds");
    for (i, on) in on.iter().enumerate() {
        let light = ui.passwords.leds.join(format!("input{i}::capslock"));
        std::fs::create_dir_all(&light).unwrap();
        std::fs::write(light.join("brightness"), if *on { "1\n" } else { "0\n" }).unwrap();
    }
}
/// What a desktop makes of `keys` with Caps Lock on.
pub(super) fn with_caps(keys: &str) -> String {
    let swap = |c: char| match c.is_ascii_uppercase() {
        true => c.to_ascii_lowercase(),
        false => c.to_ascii_uppercase(),
    };
    keys.chars().map(swap).collect()
}
fn enter_pin(ui: &mut Terminal) {
    press_login(ui);
    xbox_taps(ui, &[0, 1, 2, 3, 0, 1]);
}
fn never_presses_caps_lock(ui: &Terminal) {
    let keys = &ui.output.as_ref().unwrap().recorded;
    let caps = vibeconsole_core::key::Key::KEY_CAPSLOCK;
    assert!(keys.iter().all(|(key, _)| *key != caps));
}

#[test]
fn a_stored_password_arrives_as_saved_with_caps_lock_on() {
    let (dir, mut ui, _clock) = password_session("caps-stored");
    lights(&mut ui, &dir, &[true, true]);
    let before = recorded(&ui);
    enter_pin(&mut ui);
    until_notice(&mut ui, "Saved password login: typed");
    let typed = with_caps(&typed_text(&ui, before));
    assert!(
        typed == format!("{TEST_PASSWORD}\n"),
        "the wrong text arrived"
    );
    never_presses_caps_lock(&ui);
    // Off again, and without Enter: read at each press.
    lights(&mut ui, &dir, &[false, false]);
    let before = recorded(&ui);
    ui.password_press("login".into(), false);
    until_typed(&mut ui);
    assert!(
        typed_text(&ui, before) == TEST_PASSWORD,
        "the wrong text arrived"
    );
    lights(&mut ui, &dir, &[true, true]);
    let before = recorded(&ui);
    ui.password_press("login".into(), false);
    until_typed(&mut ui);
    let typed = with_caps(&typed_text(&ui, before));
    assert!(typed == TEST_PASSWORD, "the wrong text arrived");
    std::fs::remove_dir_all(dir).unwrap();
}
fn until_typed(ui: &mut Terminal) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while ui.passwords.asking() {
        assert!(Instant::now() < deadline, "never typed: {}", ui.notice);
        std::thread::sleep(Duration::from_millis(5));
        ui.tick().unwrap();
    }
}

/// Caps Lock pressed while held keys were being released still counts.
#[test]
fn caps_lock_is_read_after_held_keys_are_released() {
    let (dir, mut ui, _clock) = password_session("caps-late");
    lights(&mut ui, &dir, &[false]);
    let light = ui.passwords.leds.join("input0::capslock/brightness");
    // The last thing done before the window is checked again.
    ui.output.as_mut().unwrap().give_back = Some(Box::new(move |_| {
        std::fs::write(&light, "1\n").unwrap();
        Ok(())
    }));
    let before = recorded(&ui);
    enter_pin(&mut ui);
    until_notice(&mut ui, "Saved password login: typed");
    let typed = with_caps(&typed_text(&ui, before));
    assert!(
        typed == format!("{TEST_PASSWORD}\n"),
        "the wrong text arrived"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Keyboards that disagree, or a light VibeConsole itself blinks, say nothing about the lock.
#[test]
fn an_unknown_caps_lock_types_nothing_and_says_why() {
    let (dir, mut ui, _clock) = password_session("caps-unknown");
    lights(&mut ui, &dir, &[true, false]);
    let before = recorded(&ui);
    enter_pin(&mut ui);
    until_notice(&mut ui, "nothing typed: keyboard output: Caps Lock");
    assert_eq!(recorded(&ui), before);
    assert!(
        ui.modes.wanted_run() && !ui.modes.suspended(),
        "the session runs on"
    );

    // Lit as a status light, and also once that ended: what was put back may be old.
    lights(&mut ui, &dir, &[true, true]);
    let led = crate::keyboard::Led::new("a keyboard: Caps Lock", false, Box::new(|_| Ok(())));
    ui.lights.lock_lights = Some(crate::keyboard::LockLights::with(vec![led]));
    ui.lights.devices = Some(crate::status::DevicePatterns {
        keyboard_on: true,
        keyboard: [crate::status::Light::Steady; 4],
        ..Default::default()
    });
    ui.agents.states = vec![("claude".into(), "claude".into(), AgentState::NeedsInput)];
    ui.show_lock_light();
    ui.lights.devices.as_mut().unwrap().keyboard_on = false;
    ui.show_lock_light();
    press_login(&mut ui);
    until_notice(
        &mut ui,
        "nothing typed: keyboard output: Caps Lock's light was a status light",
    );
    assert_eq!(recorded(&ui), before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// With these options Shift does something else while Caps Lock is on, so swapping it would
/// send the wrong case. Caps Lock off: typed, as ever.
#[test]
fn an_option_that_changes_shift_types_nothing_until_caps_lock_is_off() {
    let (dir, mut ui, _clock) = password_session("caps-option");
    ui.script.as_mut().unwrap().options = Some("['shift:breaks_caps']");
    lights(&mut ui, &dir, &[true]);
    let before = recorded(&ui);
    enter_pin(&mut ui);
    until_notice(&mut ui, "turn Caps Lock off and press again");
    assert_eq!(recorded(&ui), before);
    // Options GNOME didn't give.
    ui.script.as_mut().unwrap().options = None;
    press_login(&mut ui);
    until_notice(&mut ui, "options couldn't be read");
    assert_eq!(recorded(&ui), before);
    ui.script.as_mut().unwrap().options = Some("['shift:breaks_caps']");
    lights(&mut ui, &dir, &[false]);
    press_login(&mut ui);
    until_typed(&mut ui);
    assert!(
        typed_text(&ui, before) == format!("{TEST_PASSWORD}\n"),
        "the wrong text arrived"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// If both state sources fail, a password must not be sent with guessed casing.
#[test]
fn without_caps_lock_state_no_password_is_typed() {
    let (dir, mut ui, _clock) = password_session("caps-no-light");
    lights(&mut ui, &dir, &[]);
    let before = recorded(&ui);
    enter_pin(&mut ui);
    until_typed(&mut ui);
    assert_eq!(recorded(&ui), before, "nothing should be typed");
    until_notice(
        &mut ui,
        "nothing typed: keyboard output: Caps Lock state is unavailable",
    );
    std::fs::remove_dir_all(dir).unwrap();
}
