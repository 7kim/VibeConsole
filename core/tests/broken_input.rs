//! v9 ticket 12 (v7.10 enhancements 13 and 23): whatever a MIDI device, an AI reply or a
//! profile file holds is taken whole and valid or refused whole, and nothing crashes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use vibeconsole_core::exchange::{export_profile, import_profile, profile_text_from_reply};
use vibeconsole_core::mappings::{self, Config, Context, Mapping, Profile};
use vibeconsole_core::{Control, Detector, Event};

/// Every 3-byte message: a press is only ever the first note-on, a release only follows it.
#[test]
fn every_midi_message_is_read_or_ignored() {
    std::thread::scope(|scope| {
        for part in 0..8_u8 {
            scope.spawn(move || {
                let mut pads = Detector::default();
                let on = Control::note(10, 40).unwrap();
                let mapped = Mapping::new(on, "F5", "hold").unwrap();
                let mut knobs = vibeconsole_core::motion::Motion::new(&[mapped]).unwrap();
                for status in (part * 32)..=(part * 32 + 31) {
                    for id in 0..=255 {
                        for value in 0..=255 {
                            let message = [status, id, value];
                            let down = Control::note((status & 15) + 1, id)
                                .is_some_and(|pad| pads.down.contains(&pad));
                            let note_on = status & 0xf0 == 0x90 && value > 0;
                            match pads.observe(message) {
                                Some(Event::Press(_)) => assert!(note_on && !down, "{message:?}"),
                                Some(Event::Release(..)) => assert!(down, "{message:?}"),
                                Some(Event::UnmatchedRelease(_)) => assert!(!down, "{message:?}"),
                                Some(Event::DuplicatePress(_)) => {
                                    assert!(note_on && down, "{message:?}")
                                }
                                Some(Event::Pressure(_)) => assert!(down, "{message:?}"),
                                Some(event) => panic!("{message:?}: {event:?}"),
                                None => assert!(!note_on || id > 127, "{message:?}"),
                            }
                            assert!(knobs.observe(message).unwrap().is_empty(), "{message:?}");
                        }
                    }
                }
            });
        }
    });
}

/// xorshift64*: enough to break text, and the same for one seed everywhere.
struct Random(u64);
impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % below
    }
    /// `text` with one to eight fields, lines or bytes changed.
    fn break_up(&mut self, text: &str) -> String {
        const ODD: [&str; 24] = [
            "",
            "-",
            "0",
            "-1",
            "255",
            "256",
            "99999999999999999999",
            "NaN",
            "\t",
            "\n",
            "\r\n",
            "\0",
            "\u{202e}",
            "🎹",
            "é",
            "../..",
            "risky",
            "command:x:/tmp:rm -rf ~",
            "app-quit:/usr/share/applications/firefox.desktop",
            "system:suspend",
            "Ctrl+Nope",
            "vibeconsole-profile-v3",
            "```",
            "run:",
        ];
        let mut text = text.to_owned();
        for _ in 0..=self.next(8) {
            let sep = ["\t", "\n", ""][self.next(3)];
            if sep.is_empty() {
                let mut bytes = text.into_bytes();
                if !bytes.is_empty() {
                    let at = self.next(bytes.len());
                    match self.next(3) {
                        0 => bytes[at] = self.next(256) as u8,
                        1 => bytes.truncate(at),
                        _ => drop(bytes.remove(at)),
                    }
                }
                text = String::from_utf8_lossy(&bytes).into_owned();
                continue;
            }
            let mut parts = text.split(sep).map(str::to_owned).collect::<Vec<_>>();
            let at = self.next(parts.len());
            match self.next(5) {
                0 => parts[at] = ODD[self.next(ODD.len())].into(),
                1 => drop(parts.remove(at)),
                2 => parts.insert(at, parts[at].clone()),
                // Long, but bounded: a few times over it stays under a megabyte.
                3 if text.len() < 5_000 => {
                    parts[at] = parts[at].repeat(1 + self.next(20_000 / (1 + parts[at].len())));
                }
                _ => {
                    let other = self.next(parts.len());
                    parts.swap(at, other);
                }
            }
            text = parts.join(sep);
        }
        text
    }
}

#[test]
fn a_broken_ai_reply_or_profile_file_is_refused_whole() {
    let pad = |note| Control::from_note(10, note).unwrap();
    let shortcut = |control, keys| Mapping::new(control, keys, "hold").unwrap();
    let config = Config {
        mappings: vec![shortcut(pad(36), "Ctrl+A")],
        ..Config::default()
    };
    config.validate().unwrap();
    let devices = mappings::profile_devices(&config, Context::akai(0), None);
    let profile = |name: &str, apps: &[&str]| {
        export_profile(&Profile {
            name: name.into(),
            apps: apps.iter().map(ToString::to_string).collect(),
            mappings: vec![
                shortcut(pad(36), "Ctrl+T"),
                shortcut(pad(38), "Shift+F5"),
                shortcut(Control::button(6), "Ctrl+N"),
            ],
        })
        .unwrap()
    };
    let firefox = profile("Firefox", &["firefox.desktop"]);
    let default = profile("AI", &[]);
    let clis = ["claude".to_owned(), "codex".into()];
    let folders = ["/home/u/one".to_owned(), "/home/u/two".into()];
    let saved = ["plan".to_owned(), "review".into()];
    let seeds = [
        firefox.clone(),
        format!("Here you go:\n```\n{firefox}```\nEnjoy!"),
        format!("```\n{default}```\noctave\tclaude\t2\n"),
        "agent\tone\tclaude\t/home/u/one\nagent\ttwo\tcodex\t/home/u/two\ndefault-dir\t/home/u/one\n"
            .to_owned(),
        "sequence\tShip it\nstep\tplan\nstep\treview\nnew\tfix\tFix it.\n".to_owned(),
        format!("recommendation\tMap Pad 3\tYou press it often\n{default}"),
        "Q: Which pad?\nQ: Which app?\n".to_owned(),
    ];
    const RUNS: u64 = 20_000;
    let one = |run: u64| {
        let seed = 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(run + 1);
        let mut random = Random(seed);
        let pick = random.next(seeds.len());
        let text = random.break_up(&seeds[pick]);
        let held = |mapping: &Mapping| {
            mapping.validate().unwrap();
            assert!(mapping.risky || !mapping.action.must_hold(), "{mapping}");
        };
        let checked = catch_unwind(AssertUnwindSafe(|| {
            let mut taken = 0_usize;
            // Import a file, or Ask for a profile or a family.
            for text in [Some(text.clone()), profile_text_from_reply(&text)] {
                if let Some(Ok(profile)) = text.map(|text| import_profile(&text, &config)) {
                    profile.mappings.iter().for_each(held);
                    let mut with = config.clone();
                    with.profiles.push(profile);
                    with.validate().unwrap();
                    taken += 1;
                }
            }
            // Ask for mappings, a setup or a preset, and to map agents.
            if let Ok(new) = mappings::mappings_from_reply(&text, &config, &devices) {
                new.iter().for_each(held);
                mappings::refuse_risky(&new).unwrap();
                let _ = mappings::check_agent_mappings(&text, &new, &config);
                taken += 1;
            }
            if let Ok((new, _)) = mappings::agent_setup_from_reply(&text, &clis, &folders, &config)
            {
                new.validate().unwrap();
                taken += 1;
            }
            if let Ok((name, steps, _)) = mappings::sequence_from_reply(&text, &saved) {
                assert!(!name.is_empty() && !steps.is_empty());
                taken += 1;
            }
            for found in mappings::recommendations_from_reply(&text) {
                assert!(!found.what.chars().any(char::is_control));
                let _ = mappings::mappings_from_reply(&found.text, &config, &devices);
            }
            assert!(
                (mappings::questions_from_reply(&text).iter())
                    .all(|q| !q.chars().any(char::is_control))
            );
            taken
        }));
        match checked {
            Ok(n) => n,
            Err(_) => panic!("seed {seed:#x} (run {run}), reply:\n{text:.2000}"),
        }
    };
    let one = &one;
    let taken = std::thread::scope(|scope| {
        let parts = (0..8)
            .map(|part| scope.spawn(move || (part..RUNS).step_by(8).map(one).sum::<usize>()))
            .collect::<Vec<_>>();
        (parts.into_iter())
            .map(|part| {
                part.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .sum::<usize>()
    });
    assert!(
        taken > 50,
        "only {taken} loaded: the replies are too broken to test a load"
    );
}

/// An action's panic is its own error, told apart from a crash of the thread it runs on.
#[test]
fn a_caught_panic_is_no_crash() {
    assert!(!vibeconsole_core::caught());
    let result = vibeconsole_core::catching(|| {
        assert!(vibeconsole_core::caught());
        panic!("an action's bug");
    });
    assert!(result.is_err() && !vibeconsole_core::caught());
}
