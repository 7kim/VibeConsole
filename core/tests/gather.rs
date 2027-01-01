//! v9 ticket 149: the core fills the pages itself, asked as the app will: a config in its own
//! folder, a runner that starts nothing, no terminal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use vibeconsole_core::actions::Action;
use vibeconsole_core::flow::{Approved, Shortcuts};
use vibeconsole_core::gamepad::Link;
use vibeconsole_core::keyboard::Keyboard;
use vibeconsole_core::mappings::{self, Config, Context, Mapping};
use vibeconsole_core::session::agents::Agents;
use vibeconsole_core::session::controls::{Controls, Phase};
use vibeconsole_core::session::dictation::Dictation;
use vibeconsole_core::session::gather::{Outside, Places};
use vibeconsole_core::session::lights::Lights;
use vibeconsole_core::session::pages::*;
use vibeconsole_core::status::Tool;
use vibeconsole_core::system::desktop::EXTENSION_PROBE;
use vibeconsole_core::{Control, Event, Result};

/// Everything outside the core: the programs asked for are kept, none starts.
struct Fake {
    lights: Lights,
    dictation: Dictation,
    asked: Vec<String>,
}
impl Outside for Fake {
    fn run(&mut self, args: &[&str]) -> Result<String> {
        self.asked.push(args.join(" "));
        match args == EXTENSION_PROBE {
            true => Ok("(false,)".into()),
            false => Err("not here".into()),
        }
    }
    fn orca_program() -> Result<String> {
        Err("no Orca here".into())
    }
    fn login_on(&mut self) -> Option<bool> {
        Some(true)
    }
    fn xbox_link(&self) -> (Option<Link>, Option<String>) {
        (None, None)
    }
    fn mixed_drivers(&self) -> Vec<String> {
        Vec::new()
    }
    fn light_rule(&self) -> bool {
        false
    }
    fn hooks_file(&self, _: Tool) -> Result<PathBuf> {
        Err("no hooks here".into())
    }
    fn dictation(&mut self) -> &mut Dictation {
        &mut self.dictation
    }
    fn lights(&self) -> &Lights {
        &self.lights
    }
}

fn pad(note: u8, behavior: &str, status: bool) -> Mapping {
    let control = Control::note(10, note).unwrap();
    let mut pad = Mapping::new(control, "a", behavior).unwrap();
    pad.label = format!("Bank A Pad {}", note - 35);
    if status {
        pad.action = Action::Flow;
        pad.keys.clear();
        pad.behavior = mappings::Behavior::Trigger;
        pad.status = true;
    }
    pad
}

/// A folder with a config saved twice (the second save maps a pad), prompt `plan`,
/// and `claude` on its own PATH.
fn folder(name: &str) -> (Places, Fake) {
    let dir =
        std::env::temp_dir().join(format!("vibeconsole-gather-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for made in ["prompts", "bin", "home"] {
        std::fs::create_dir_all(dir.join(made)).unwrap();
    }
    std::fs::write(dir.join("prompts/plan"), "text").unwrap();
    let claude = dir.join("bin/claude");
    std::fs::write(&claude, "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = dir.join("mappings.tsv");
    let mut saved = Config::default();
    mappings::save_config(&config, &saved).unwrap();
    saved.mappings.push(pad(36, "tap", false));
    mappings::save_config(&config, &saved).unwrap();
    let fake = Fake {
        lights: Lights::new(|| Box::new(|_: &[&str]| Err("no logirgb here".into()))),
        dictation: Dictation::default(),
        asked: Vec::new(),
    };
    let places = Places {
        path_var: dir.join("bin").to_str().unwrap().into(),
        home: Some(dir.join("home")),
        reports: None,
        usage: None,
        other_desktop: false,
        config,
    };
    (places, fake)
}
fn root(places: &Places) -> &Path {
    places.config.parent().unwrap()
}
/// What page `tab` says: its titles, lines and cells, each cell after its mark.
fn lines(pages: &Pages, tab: usize, lights: &Lights, live: Live) -> Vec<String> {
    let agents = Agents::default();
    let run = Run {
        running: true,
        start_flow: false,
        skills: 3,
        agents: &agents,
        lights,
        now: Instant::now(),
        live,
    };
    (pages.rows(tab, &run).into_iter())
        .flat_map(|(title, rows)| {
            let rows = rows.into_iter().flat_map(|row| {
                let cells = row.cells.into_iter().flat_map(|(_, cells)| cells);
                let cells = cells.map(|c| c.mark.map(String::from).unwrap_or_default() + &c.text);
                row.lines.into_iter().chain(cells)
            });
            std::iter::once(title).chain(rows)
        })
        .collect()
}
fn has(lines: &[String], text: &str) {
    assert!(
        lines.iter().any(|line| line.contains(text)),
        "no {text:?} in {lines:#?}"
    );
}

#[test]
fn the_pages_are_filled_from_a_config_folder_without_a_terminal() {
    let (places, mut outside) = folder("pages");
    let mut pages = Pages::default();
    pages.read_problems(&places, &mut outside);
    for tab in 0..TABS.len() {
        let config = mappings::load_config(&places.config).unwrap();
        assert_eq!(pages.gather(tab, config, &places, &mut outside), None);
    }
    // Drawing reads nothing: the folder is gone by now.
    let asked = std::mem::take(&mut outside.asked);
    assert_eq!(asked[0], EXTENSION_PROBE.join(" "));
    std::fs::remove_dir_all(root(&places)).unwrap();
    let page = |tab| lines(&pages, tab, &outside.lights, Live::default());

    has(&page(7), "Window extension off");
    let undo = page(1);
    let undo = undo
        .iter()
        .find(|l| l.contains("Undo last change"))
        .unwrap();
    assert!(undo.contains(" → A"), "{undo}");
    has(&page(2), "installed (claude on PATH)");
    has(&page(3), "plan");
    assert_eq!(pages.login_on, Some(true));
    assert!(outside.asked.is_empty(), "drawing ran {:?}", outside.asked);
}

#[test]
fn live_shows_the_status_pads_the_toggles_and_the_controller_map() {
    let status = pad(36, "tap", true);
    let toggle = pad(37, "toggle", false);
    let mapped = [status.clone(), toggle.clone()];
    let mut keyboard = Keyboard::new(&mapped).unwrap();
    keyboard
        .observe(Event::Press(toggle.control), &mut |_, _| Ok(()))
        .unwrap();
    let config = Config {
        mappings: mapped.to_vec(),
        ..Config::default()
    };
    let now = Instant::now();
    let controls = Controls {
        akai: &mapped,
        xbox_status: &[],
        phases: &BTreeMap::from([(status.control, Phase::Failed)]),
        probed: &BTreeMap::new(),
        pressed: Some((status.control, now)),
        keyboard: Some(&keyboard),
        program: None,
        context: Context::FIRST,
        profile: None,
        xbox_program: 1,
        layer: 1,
        held_layer: None,
        last_xbox: false,
        now,
    };
    let pages = Pages {
        view: Some(config),
        ..Pages::default()
    };
    let live = controls.live(&pages, false);
    assert!(live.pads[0].1, "pressed just now");
    let lights = Lights::new(|| Box::new(|_: &[&str]| Err("no logirgb here".into())));
    let shown = lines(&pages, 0, &lights, live);
    has(&shown, " · failed");
    has(&shown, "Toggles · 1 of 1 on");
    // The map marks the pressed pad and the toggle that is on.
    has(&shown, "◆Pad 1");
    has(&shown, "●Pad 2");
}

#[test]
fn an_empty_folder_says_there_is_nothing_to_undo() {
    let (mut places, mut outside) = folder("empty");
    let empty: PathBuf = root(&places).join("home");
    places.config = empty.join("mappings.tsv");
    let mut pages = Pages::default();
    pages.gather(1, Config::default(), &places, &mut outside);
    assert_eq!(pages.undo_row, "nothing to undo yet");
    std::fs::remove_dir_all(empty.parent().unwrap()).unwrap();
}

/// v9 ticket 179: what the core's own dictation state knows is in 8 System's rows.
#[test]
fn system_lists_flows_note_a_refused_shortcut_and_a_clash() {
    let (places, mut outside) = folder("dictation");
    let config = Config {
        flow_shortcut: vec!["Ctrl".into(), "Space".into()],
        ..Config::default()
    };
    mappings::save_config(&places.config, &config).unwrap();
    let flow = &mut outside.dictation;
    flow.set_marker(root(&places).join("flow-note"));
    flow.mark(Some("Flow can't hear the keyboard here"));
    flow.fake_shortcuts(|_| {
        Shortcuts::Portal(Ok(Approved {
            bindings: vec![vec!["Alt".into(), "F9".into()]],
            unread: Vec::new(),
            us_layout: true,
            remapped: false,
        }))
    });
    flow.desktop_shortcuts();
    flow.wait_shortcuts();
    flow.clashes = |keys| {
        vec![format!(
            "Problem · Shortcut clash: {} is Files; change one",
            keys.join("+")
        )]
    };
    let mut pages = Pages::default();
    pages.read_problems(&places, &mut outside);
    let started = Instant::now();
    while pages.clash_probe.is_some() {
        assert!(started.elapsed().as_secs() < 10, "the scan never answered");
        std::thread::sleep(std::time::Duration::from_millis(5));
        pages.take_shortcut_clashes(&places.config);
    }
    pages.gather(7, config, &places, &mut outside);
    let shown = lines(&pages, 7, &outside.lights, Live::default());
    has(&shown, "Flow can't hear the keyboard here");
    has(&shown, "Shortcut clash: Ctrl+Space is Files");
    has(&shown, "Alt+F9"); // the one the desktop approved, not the saved one
    std::fs::remove_dir_all(root(&places)).unwrap();
}
