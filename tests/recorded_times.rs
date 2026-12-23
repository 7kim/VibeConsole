//! v9 ticket 127: `--record` times a button as the session does. Its own file, so its own
//! process: a recording takes every controller event the process reads.

use std::time::Duration;
use vibeconsole_core::{Control, gamepad, replay};

/// The first press after a quiet spell can come with a wrong, old stamp (v9 ticket 126). The
/// session then takes the time it was read, so the recording must too: with the last empty
/// read's time, a slow draw between the two splits the combo in the replay.
#[test]
fn a_button_with_a_wrong_stamp_is_recorded_when_it_was_read() {
    let file = std::env::temp_dir().join(format!("vibeconsole-recorded-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    replay::start(&file).unwrap();
    std::thread::sleep(Duration::from_millis(500)); // room for a time before "now"
    let mut pad = gamepad::Pad::stand_in();
    let clock = gamepad::Clock::stopped();
    pad.time = clock.clone();
    let [x, y] = [2, 3].map(Control::button);
    assert!(pad.poll(false).is_none());
    clock.advance(Duration::from_millis(400)); // a slow draw
    pad.stand_in_button(x, true);
    pad.stand_in_older(Duration::from_millis(800));
    pad.stand_in_button(y, true);
    while pad.poll(false).is_some() {}
    // A button read late with a true stamp keeps its own time.
    pad.stand_in_button(x, false);
    clock.advance(Duration::from_millis(400));
    while pad.poll(false).is_some() {}
    let times = (std::fs::read_to_string(&file).unwrap().lines())
        .map(|line| replay::parse(line).unwrap().ms)
        .collect::<Vec<_>>();
    std::fs::remove_file(&file).unwrap();
    let [x_down, y_down, x_up] = times[..] else {
        panic!("three lines: {times:?}");
    };
    assert!(y_down.abs_diff(x_down) < 200, "pressed together: {times:?}");
    assert!(
        x_down.saturating_sub(x_up) > 200,
        "reported 400 ms before it was read: {times:?}"
    );
}
