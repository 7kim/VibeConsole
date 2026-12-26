//! v9 ticket 147: the changes a page row or key makes at once, asked as the app will: a config
//! in its own folder, no terminal.

use std::path::{Path, PathBuf};
use vibeconsole_core::config::saves;
use vibeconsole_core::mappings::{self, Config, Profile, THEMES};
use vibeconsole_core::projects::Project;
use vibeconsole_core::session::changes::*;
use vibeconsole_core::session::pages::*;

/// A saved config (two categories, prompt `draft`, prompt `once` single use, one profile), and
/// what the pages show of it.
fn session(name: &str) -> (PathBuf, Pages) {
    let dir =
        std::env::temp_dir().join(format!("vibeconsole-change-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    for prompt in ["draft", "once"] {
        std::fs::write(dir.join("prompts").join(prompt), "text").unwrap();
    }
    let config = Config {
        profiles: vec![Profile {
            name: "Browser".into(),
            apps: vec!["firefox.desktop".into()],
            mappings: Vec::new(),
        }],
        prompt_categories: vec![
            ("Writing".into(), Vec::new()),
            ("Review".into(), Vec::new()),
        ],
        single_use: ["once".into()].into(),
        projects: vec![Project::new("site", "/srv/site")],
        ..Config::default()
    };
    let path = dir.join("mappings.tsv");
    mappings::save_config(&path, &config).unwrap();
    let pages = Pages {
        prompt_names: vec!["draft".into(), "once".into()],
        view: Some(mappings::load_config(&path).unwrap()),
        ..Pages::default()
    };
    (path, pages)
}
fn disk(path: &Path) -> Config {
    mappings::read_config(path).unwrap()
}
/// `change` saves once, and only what `expected` changes.
fn saves_only(path: &Path, change: impl FnOnce(), expected: impl FnOnce(&mut Config)) {
    let (mut config, before) = (disk(path), saves(path));
    change();
    expected(&mut config);
    assert_eq!(disk(path), config);
    assert_eq!(saves(path), before + 1, "one save");
}
fn remove(path: &Path) {
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn a_theme_a_view_and_a_profile_star_are_saved() {
    let (path, mut pages) = session("look");
    saves_only(
        &path,
        || assert_eq!(pick_theme(&path, 1).unwrap().look.theme, THEMES[1]),
        |c| c.look.theme = THEMES[1].into(),
    );
    let before = saves(&path);
    let error = pick_theme(&path, THEMES.len()).unwrap_err().to_string();
    assert!(error.starts_with("validation: "), "{error}");
    assert_eq!(saves(&path), before);

    for cards in [true, false] {
        saves_only(
            &path,
            || pages.switch_agents_view(&path).unwrap(),
            |c| c.look.agent_cards = cards,
        );
        assert_eq!(pages.agent_cards, cards, "the page shows what is saved");
    }

    let star = "profile:Browser".to_owned();
    saves_only(
        &path,
        || assert!(pages.star_profile(&path, PROFILE).unwrap()),
        |c| c.favourites.push(star),
    );
    pages.view = Some(disk(&path));
    saves_only(
        &path,
        || assert!(pages.star_profile(&path, PROFILE).unwrap()),
        |c| c.favourites.clear(),
    );
    let before = saves(&path);
    assert!(
        !pages.star_profile(&path, PROFILE + 1).unwrap(),
        "no profile there"
    );
    assert_eq!(saves(&path), before);
    remove(&path);
}

#[test]
fn each_switch_changes_its_own_setting_and_back() {
    let (path, _) = session("switches");
    type Setting = fn(&mut Config) -> &mut bool;
    let switches: [(Switch, Setting); 6] = [
        (Switch::ShareUsage, |c| &mut c.look.share_usage),
        (Switch::StartFlow, |c| &mut c.start_flow),
        (Switch::StatusLights, |c| &mut c.status_lights),
        (Switch::Rumble, |c| &mut c.tuning.rumble),
        (Switch::Headset, |c| &mut c.tuning.headset),
        (Switch::RumbleTriggers, |c| &mut c.tuning.rumble_triggers),
    ];
    let first = disk(&path);
    for (which, setting) in switches {
        for _ in 0..2 {
            saves_only(
                &path,
                || drop(switch(&path, which).unwrap()),
                |c| {
                    let on = setting(c);
                    *on = !*on;
                },
            );
        }
    }
    assert_eq!(disk(&path), first);
    remove(&path);
}

#[test]
fn a_prompt_moves_through_the_categories_and_back() {
    let (path, mut pages) = session("prompt");
    let draft = Some(Open::Command(PROMPT));
    for (index, place) in ["Writing", "Review", "Saved prompts"].iter().enumerate() {
        let picked = pages.prompt_move(draft).unwrap();
        saves_only(
            &path,
            || {
                let (said, config) = picked.save(&path).unwrap();
                assert_eq!(said, format!("Moved draft to {place}."));
                assert_eq!(config, Some(disk(&path)));
            },
            |c| {
                c.prompt_categories.iter_mut().for_each(|(_, p)| p.clear());
                if let Some((_, prompts)) = c.prompt_categories.get_mut(index) {
                    prompts.push("draft".into());
                }
            },
        );
        pages.view = Some(disk(&path));
    }
    assert!(pages.prompt_move(Some(Open::Command(SEQUENCE))).is_none());

    let before = saves(&path);
    let once = pages.prompt_move(Some(Open::Command(PROMPT + 1))).unwrap();
    let (said, config) = once.save(&path).unwrap();
    assert_eq!((said.as_str(), config), ("once stays in Single use.", None));

    // What the page showed is gone: refused, nothing saved.
    let picked = pages.prompt_move(draft).unwrap();
    let mut fewer = disk(&path);
    fewer.prompt_categories.remove(0);
    mappings::load_config(&path).unwrap();
    mappings::save_config(&path, &fewer).unwrap();
    let error = picked.save(&path).unwrap_err().to_string();
    assert!(
        error.starts_with("file I/O: ") && error.contains("category is gone"),
        "{error}"
    );
    std::fs::remove_file(path.with_file_name("prompts").join("draft")).unwrap();
    let error = picked.save(&path).unwrap_err().to_string();
    assert!(
        error.starts_with("file I/O: ") && error.contains("draft is gone"),
        "{error}"
    );
    assert_eq!(disk(&path), fewer);
    assert_eq!(saves(&path), before + 1, "only the test's own save");
    remove(&path);
}

/// v9 ticket 179: what a prompt's menu saves.
#[test]
fn a_prompts_menu_saves_its_single_use_category_and_project() {
    let (path, _) = session("menu");
    let set = |edit: PromptEdit| edit.save(&path, "draft").unwrap();
    let in_writing = |c: &mut Config| c.prompt_categories[0].1.push("draft".into());
    let of = |project: &str| {
        let project = project.to_owned();
        move |c: &mut Config| drop(c.prompt_projects.insert("draft".into(), project.clone()))
    };
    let twice = |edit: fn() -> PromptEdit<'static>, expected: &dyn Fn(&mut Config)| {
        saves_only(&path, || set(edit()), expected);
        let before = saves(&path);
        set(edit());
        assert_eq!(saves(&path), before, "nothing changed, nothing saved");
    };
    twice(|| PromptEdit::SingleUse(true), &|c| {
        c.single_use.push("draft".into())
    });
    twice(|| PromptEdit::SingleUse(false), &|c| {
        c.single_use.retain(|n| n != "draft")
    });
    twice(|| PromptEdit::Category(Some("Writing")), &in_writing);
    twice(|| PromptEdit::Category(None), &|c| {
        c.prompt_categories[0].1.clear()
    });
    twice(|| PromptEdit::Project(Some("site")), &of("site"));
    // A folder typed now: the project and the prompt's place in it, in one save.
    twice(|| PromptEdit::NewProject("/srv/api"), &|c| {
        c.projects.push(Project::new("api", "/srv/api"));
        of("api")(c);
    });
    twice(|| PromptEdit::Project(None), &|c| c.prompt_projects.clear());
    // Picked again, a category keeps its prompts' order.
    let mut two = disk(&path);
    two.prompt_categories[0].1 = vec!["draft".into(), "once".into()];
    mappings::save_config(&path, &two).unwrap();
    set(PromptEdit::Category(Some("Writing")));
    assert_eq!(disk(&path), two);
    remove(&path);
}

#[test]
fn a_prompt_category_or_project_that_is_gone_is_refused() {
    let (path, _) = session("menu-gone");
    let (config, before) = (disk(&path), saves(&path));
    for (edit, prompt, gone) in [
        (
            PromptEdit::Category(Some("Old")),
            "draft",
            "that category is gone",
        ),
        (
            PromptEdit::Project(Some("old")),
            "draft",
            "that project is gone",
        ),
        (PromptEdit::SingleUse(true), "old", "that prompt is gone"),
        (
            PromptEdit::Category(Some("Writing")),
            "old",
            "that prompt is gone",
        ),
        (
            PromptEdit::Project(Some("site")),
            "old",
            "that prompt is gone",
        ),
        (
            PromptEdit::NewProject("/srv/api"),
            "old",
            "that prompt is gone",
        ),
    ] {
        let error = edit.save(&path, prompt).unwrap_err().to_string();
        assert!(error.starts_with(&format!("file I/O: {gone}")), "{error}");
    }
    assert_eq!((disk(&path), saves(&path)), (config, before));
    // The prompt editor saves the flag before a new prompt's file is there.
    saves_only(
        &path,
        || (PromptEdit::SingleUse(true).save_unwritten(&path, "new")).unwrap(),
        |c| c.single_use.push("new".into()),
    );
    remove(&path);
}

/// Every change, against a folder where a save can't write and one it can't read.
#[test]
fn a_change_that_fails_keeps_the_file_and_names_its_stage() {
    let (path, mut pages) = session("fails");
    let dir = path.parent().unwrap().to_owned();
    let files = || {
        let mut files = (std::fs::read_dir(&dir).unwrap())
            .map(|f| f.unwrap().path())
            .filter(|f| f.is_file())
            .map(|f| (f.clone(), std::fs::read(f).unwrap()))
            .collect::<Vec<_>>();
        files.sort();
        files
    };
    let picked = pages.prompt_move(Some(Open::Command(PROMPT))).unwrap();
    let mut errors = || {
        let mut errors = vec![
            pick_theme(&path, 1).err(),
            pages.switch_agents_view(&path).err(),
            pages.star_profile(&path, PROFILE).err(),
            picked.save(&path).err(),
            PromptEdit::SingleUse(true).save(&path, "draft").err(),
            PromptEdit::Category(Some("Writing"))
                .save(&path, "draft")
                .err(),
            PromptEdit::Project(Some("site")).save(&path, "draft").err(),
            PromptEdit::NewProject("/srv/api")
                .save(&path, "draft")
                .err(),
        ];
        errors.extend(Switch::ALL.map(|which| switch(&path, which).err()));
        assert!(!pages.agent_cards, "the page keeps its view");
        (errors.into_iter())
            .map(|e| e.expect("it can't be saved").to_string())
            .collect::<Vec<_>>()
    };
    // Each file is written beside the old one first; a folder is in the way there.
    let old = files();
    let names = [
        "mappings.json",
        "settings.json",
        "prompts.json",
        "profiles.json",
    ];
    let blocked = (old.iter())
        .map(|(file, _)| PathBuf::from(format!("{}.tmp", file.display())))
        .chain(names.map(|n| dir.join(format!("{n}.tmp"))))
        .collect::<std::collections::BTreeSet<_>>();
    blocked.iter().for_each(|b| std::fs::create_dir(b).unwrap());
    for error in errors() {
        assert!(error.starts_with("file I/O: cannot save "), "{error}");
    }
    assert_eq!(files(), old, "the last valid files stay");
    blocked.iter().for_each(|b| std::fs::remove_dir(b).unwrap());

    std::fs::write(dir.join("settings.json"), "{ not json").unwrap();
    let broken = files();
    for error in errors() {
        assert!(error.starts_with("file I/O: "), "{error}");
    }
    assert_eq!(
        files(),
        broken,
        "a file that can't be read is not saved over"
    );
    remove(&path);
}
