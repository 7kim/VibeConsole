use super::*;
use Key::*;

/// A temp config with these profiles; `keys` then drive a profile's row of 6 Apps & profiles.
fn profiles(test: &str, names: &[&str], lock: Option<mappings::Lock>) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("vibeconsole-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mappings.tsv");
    let config = mappings::Config {
        profiles: (names.iter().enumerate())
            .map(|(i, name)| mappings::Profile {
                name: (*name).into(),
                apps: vec![format!("app{i}.desktop")],
                mappings: Vec::new(),
            })
            .collect(),
        lock,
        ..Default::default()
    };
    mappings::save_config(&path, &config).unwrap();
    (dir, path)
}
fn press(path: &Path, row: usize, keys: &[Key]) -> String {
    let mut ui = Script {
        keys: keys.to_vec().into(),
        ..Default::default()
    };
    tab_row(&mut ui, path, PROFILE + row).unwrap();
    assert!(ui.keys.is_empty(), "{}", ui.screens.join("\n"));
    ui.screens.join("\n")
}

/// 30 Dec bug hunt, F1: deleting the locked profile unlocks it; a lock on anything else stays.
#[test]
fn deleting_the_locked_profile_removes_its_lock() {
    let delete = [Down, Down, Enter, Down, Enter];
    let mail = Some(mappings::Lock::Profile("Mail".into()));
    for (lock, after) in [
        (Some(mappings::Lock::Profile("Edit".into())), None),
        (mail.clone(), mail),
        (Some(mappings::Lock::Default), Some(mappings::Lock::Default)),
    ] {
        let (dir, path) = profiles("delete-locked", &["Edit", "Mail"], lock);
        // A refused save shows "Not saved: …" and would wait for a key this script lacks.
        press(&path, 0, &delete);
        let config = mappings::load_config(&path).unwrap();
        assert!(config.profile("Edit").is_none());
        assert!(config.profile("Mail").is_some());
        assert_eq!(config.lock, after);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// 30 Dec bug hunt, F2: two names that make one file name: the second export asks first, and
/// only Replace writes over the first.
#[test]
fn exporting_onto_another_profiles_file_asks_first() {
    let export = [Down, Down, Down, Enter];
    for (names, file) in [
        (["C++", "C#"], "C.profile"),
        (["日本", "中文"], "profile.profile"), // no ASCII letter or digit
    ] {
        let (dir, path) = profiles("export-clash", &names, None);
        let file = dir.join("profiles").join(file);
        let holds = || std::fs::read_to_string(&file).unwrap();
        let first = press(&path, 0, &[&export[..], &[Enter]].concat());
        assert!(!first.contains("Replace"), "{first}");
        let saved = holds();
        assert!(saved.contains(names[0]), "{saved}");
        // Cancel is the first row; Esc declines too.
        for decline in [Enter, Escape] {
            let screens = press(&path, 1, &[&export[..], &[decline]].concat());
            assert!(screens.contains("Replace the file?"), "{screens}");
            assert!(!screens.contains("Exported to"), "{screens}");
            assert_eq!(holds(), saved);
        }
        let screens = press(&path, 1, &[&export[..], &[Down, Enter, Enter]].concat());
        assert!(screens.contains("Exported to"), "{screens}");
        assert!(holds().contains(names[1]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
