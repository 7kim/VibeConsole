//! v9 ticket 200: 3 Agents asks Orca about its agents' folders beside the session, never waiting.

use super::*;
use Key::*;

const CHECKING: &str = "checking Orca folders…";
const MARK: &str = "folder isn't an Orca workspace";
const SILENT: &str = "Orca folders weren't checked: Orca didn't answer (is it running?)";

/// Waits for Orca's answer, as the session's turns do.
pub(super) fn answered(ui: &mut Terminal) {
    let limit = Instant::now() + Duration::from_secs(10);
    while ui.pages.orca_check.as_ref().is_some_and(|c| c.asking) {
        assert!(Instant::now() < limit, "no answer about the folders");
        std::thread::sleep(Duration::from_millis(5));
        ui.follow_orca_folders();
    }
}
/// A session with Orca agent `orc` in the folder returned, which is no Orca workspace.
fn session(
    name: &str,
) -> (
    PathBuf,
    Terminal,
    std::sync::mpsc::Receiver<crate::actions::Action>,
    [Control; 4],
    String,
) {
    let (dir, mut ui, ran, pads) = configure_session(name);
    let folder = dir.join("one").display().to_string();
    let mut config = mappings::load_config(&ui.path).unwrap();
    let mut agent = mappings::Agent::new("orc", "claude", "orc").unwrap();
    agent.host = mappings::Host::Orca;
    agent.project = Some(config.adopt_folder(&folder));
    config.agents.push(agent);
    mappings::save_config(&ui.path, &config).unwrap();
    (ui.tab, ui.at_menu) = (1, true);
    (dir, ui, ran, pads, folder)
}
/// Plays `steps`; Orca refuses `refuses` (None: gives no answer), `after` ms for each folder.
fn play(ui: &mut Terminal, refuses: Option<&str>, after: &[(&str, u64)], steps: Vec<Step>) -> Play {
    ui.script = Some(Play {
        steps: steps.into(),
        size: Some((160, 60)),
        orca_refuses: refuses.map(|folder| vec![folder.to_owned()]),
        orca_delays: (after.iter())
            .map(|(folder, ms)| (format!("path:{folder}"), Duration::from_millis(*ms)))
            .collect(),
        ..Play::default()
    });
    assert_eq!(command_menu(ui).unwrap(), None);
    let mut play = ui.script.take().unwrap();
    for screen in &mut play.screens {
        *screen = plain_rows(screen).join("\n");
    }
    assert!(play.steps.is_empty(), "{} steps left", play.steps.len());
    play
}
fn key(key: u8) -> Step {
    Step::Key(Character(key))
}
fn passes(ms: u64) -> Step {
    Step::Sleep(Duration::from_millis(ms))
}
/// How often Orca was asked about a folder.
fn asked(play: &Play) -> usize {
    (play.ran.iter())
        .filter(|args| args.contains("worktree show"))
        .count()
}
/// The row with the cursor.
fn on(screen: &str) -> &str {
    let row = screen.lines().find_map(|line| line.split("> ").nth(1));
    let row = row.unwrap_or_else(|| panic!("no cursor:\n{screen}"));
    row.split(['·', '│']).next().unwrap().trim()
}

#[test]
fn the_page_keys_and_pads_go_on_while_orca_never_answers() {
    let (dir, mut ui, ran, pads, folder) = session("of-never");
    let start = Instant::now();
    let play = play(
        &mut ui,
        None,
        &[(&folder, 60_000)],
        vec![
            key(b'3'),
            Step::Events(vec![Event::Press(pads[0])]),
            Step::Key(Down),
            key(b'3'), // the page it is on: the same visit
            Step::Key(Escape),
        ],
    );
    assert!(start.elapsed() < Duration::from_secs(1));
    let page = play.screens.last().unwrap();
    assert!(page.contains(CHECKING) && page.contains("orc · "), "{page}");
    assert!(!page.contains(MARK) && !page.contains(SILENT), "{page}");
    assert_ne!(on(&play.screens[1]), on(page), "↓ moved the cursor");
    assert_eq!(
        ran.recv_timeout(Duration::from_secs(1)).unwrap(),
        crate::actions::Action::OutputMute
    );
    assert_eq!(asked(&play), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_answer_comes_later_and_the_cursor_stays_on_its_row() {
    // Add agent is under the row the notice takes; the agent is above it.
    for (row, downs) in [("orc", 2), ("Add agent", 3)] {
        for silent in [false, true] {
            let (dir, mut ui, _ran, _, folder) = session("of-later");
            let mut steps = vec![key(b'3')];
            steps.extend((0..downs).map(|_| Step::Key(Down)));
            steps.extend([passes(700), key(b'x'), key(b'2'), key(b'3')]);
            steps.push(Step::Key(Escape));
            let refuses = (!silent).then_some(folder.as_str());
            let play = play(&mut ui, refuses, &[(&folder, 300)], steps);
            let screens = &play.screens;
            let first = (screens.iter())
                .position(|s| on(s) == row && s.contains(CHECKING))
                .unwrap_or_else(|| panic!("{}", screens.join("\n---\n")));
            let told = (screens[first..].iter())
                .find(|s| !s.contains(CHECKING))
                .unwrap();
            assert_eq!(told.contains(MARK), !silent, "{told}");
            assert_eq!(told.contains(SILENT), silent, "{told}");
            assert_eq!(on(told), row, "{told}");
            // Left and opened again: a new visit, on the same row.
            let again = screens.last().unwrap();
            assert!(again.contains(CHECKING), "{again}");
            assert_eq!(on(again), row, "{again}");
            assert_eq!(asked(&play), 2);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn an_answer_for_a_page_that_was_left_changes_nothing() {
    let (dir, mut ui, _ran, _, folder) = session("of-left");
    let play = play(
        &mut ui,
        Some(&folder),
        &[(&folder, 400)],
        vec![
            key(b'3'),
            key(b'2'),
            key(b'3'),
            Step::With(Box::new(|ui| {
                let play = ui.script.as_mut().unwrap();
                assert_eq!(asked(play), 1, "never two at once");
                play.orca_refuses = Some(Vec::new()); // it is a workspace by now
                Ok(())
            })),
            passes(700),
            key(b'x'),
            passes(700),
            key(b'x'),
            Step::Key(Escape),
        ],
    );
    assert!(!play.screens.iter().any(|s| s.contains(MARK)));
    assert!(!play.screens.last().unwrap().contains(CHECKING));
    assert_eq!(asked(&play), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_answer_for_folders_changed_since_changes_nothing() {
    let (dir, mut ui, _ran, _, folder) = session("of-changed");
    let other = dir.join("two").display().to_string();
    let moved = other.clone();
    let play = play(
        &mut ui,
        Some(&folder),
        &[(&folder, 300), (&other, 300)],
        vec![
            key(b'3'),
            Step::With(Box::new(move |ui| {
                let mut config = mappings::load_config(&ui.path).unwrap();
                let project = config.adopt_folder(&moved);
                let agent = config.agents.iter_mut().find(|a| a.name == "orc");
                agent.unwrap().project = Some(project);
                mappings::save_config(&ui.path, &config).unwrap();
                ui.read_view(None);
                Ok(())
            })),
            passes(500),
            key(b'x'),
            passes(500),
            key(b'x'),
            Step::Key(Escape),
        ],
    );
    assert!(!play.screens.iter().any(|s| s.contains(MARK)));
    assert!(!play.screens.last().unwrap().contains(CHECKING));
    let last = play.ran.iter().rfind(|args| args.contains("worktree show"));
    assert!(last.unwrap().contains(&other), "{:?}", play.ran);
    assert_eq!(asked(&play), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The notice goes while Orca is asked again; the cursor stays on its row all the same.
#[test]
fn the_cursor_stays_while_the_notice_goes_and_comes_back() {
    for by_needs in [true, false] {
        let (dir, mut ui, _ran, _, folder) = session("of-back");
        let other = dir.join("two").display().to_string();
        let moved = other.clone();
        // To "What needs me?", under the notice, once that shows.
        let mut steps = vec![key(b'3'), passes(300), key(b'x')];
        steps.extend((0..5).map(|_| Step::Key(Down)));
        if by_needs {
            steps.extend([Step::Key(Enter), key(b'2'), key(b'3')]);
        } else {
            steps.push(Step::With(Box::new(move |ui| {
                let mut config = mappings::load_config(&ui.path).unwrap();
                let project = config.adopt_folder(&moved);
                let agent = config.agents.iter_mut().find(|a| a.name == "orc");
                agent.unwrap().project = Some(project);
                mappings::save_config(&ui.path, &config).unwrap();
                ui.read_view(None);
                Ok(())
            })));
        }
        steps.extend([key(b'x'), passes(300), key(b'x'), Step::Key(Escape)]);
        let play = play(&mut ui, None, &[(&folder, 100), (&other, 100)], steps);
        let last = play.screens.last().unwrap();
        assert!(last.contains(SILENT), "{last}");
        assert_eq!(on(last), "What needs me?", "{last}");
        let asking = (play.screens.iter().rev()).find(|s| s.contains(CHECKING));
        assert_eq!(on(asking.unwrap()), "What needs me?");
        assert_eq!(asked(&play), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
