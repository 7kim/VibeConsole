//! v9 ticket 27: a saved password that varlock gives: typed with one press, kept nowhere, and
//! nothing typed when varlock can't give it.
use super::*;
use std::sync::Mutex;
use vibeconsole_core::passwords as saved;
use vibeconsole_core::varlock::Varlock;

const VALUE: &str = "Vault7pass!";
type Reply = std::result::Result<String, &'static str>;
/// varlock with these replies in turn (the last one stays), and what it was asked.
struct Fake {
    varlock: Varlock,
    asked: Arc<Mutex<Vec<String>>>,
    reply: Arc<Mutex<Reply>>,
}
fn fake(dir: &Path) -> Fake {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let reply = Arc::new(Mutex::new(Ok(gives(VALUE))));
    let (log, says) = (asked.clone(), reply.clone());
    let varlock = Varlock::new(Some(dir.join("varlock")), move |args, _| {
        log.lock().unwrap().push(args.join(" "));
        let reply = says.lock().unwrap().clone();
        reply.map(String::into_bytes).map_err(Into::into)
    });
    Fake {
        varlock,
        asked,
        reply,
    }
}
fn gives(value: &str) -> String {
    format!(r#"{{"config":{{"LOGIN_PW":{{"value":"{value}","isSensitive":true}}}}}}"#)
}
fn from_varlock(dir: &Path) -> saved::SavedPassword {
    std::fs::create_dir_all(dir.join("secrets")).unwrap();
    saved::SavedPassword {
        varlock: Some("LOGIN_PW".into()),
        ..login()
    }
}
/// The files under `dir`, as text.
fn files(dir: &Path) -> Vec<String> {
    let (mut texts, mut folders) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            match entry.path().is_dir() {
                true => folders.push(entry.path()),
                false => texts.push(std::fs::read_to_string(entry.path()).unwrap()),
            }
        }
    }
    texts
}

#[test]
fn varlocks_password_is_typed_by_a_press_kept_nowhere_and_asked_for_each_time() {
    let (dir, mut ui, _clock) = password_session("varlock-press");
    ui.usage_dir = Some(dir.join("usage"));
    let fake = fake(&dir);
    ui.passwords.varlock = fake.varlock.clone();
    saved::choose_item(&*ui.passwords.store, "login", "LOGIN_PW").unwrap();
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.passwords = vec![from_varlock(&dir)];
    config.varlock_dir = Some(dir.join("secrets").to_str().unwrap().into());
    mappings::save_config(&ui.path, &config).unwrap();

    let before = recorded(&ui);
    press_login(&mut ui);
    xbox_taps(&mut ui, &[0, 1, 2, 3, 0]);
    assert!(fake.asked.lock().unwrap().is_empty(), "not before the PIN");
    xbox_taps(&mut ui, &[1]);
    until_notice(&mut ui, "Saved password login: typed");
    assert_eq!(typed_text(&ui, before), format!("{VALUE}\n"));
    let mut ran = ui.script.as_ref().unwrap().ran.clone();
    // Changed at its source: the next press types the new one.
    *fake.reply.lock().unwrap() = Ok(gives("Other9pass"));
    let before = recorded(&ui);
    xbox(&mut ui, Control::button(4), true); // letting it go would replace the notice
    xbox_taps(&mut ui, &[5]);
    until_notice(&mut ui, "Saved password login: typed");
    xbox(&mut ui, Control::button(4), false);
    assert_eq!(typed_text(&ui, before), "Other9pass\n");
    assert_eq!(fake.asked.lock().unwrap().len(), 2);
    // Another window in front: varlock isn't even asked.
    ui.script.as_mut().unwrap().app = Some("firefox.desktop");
    press_login(&mut ui);
    until_notice(&mut ui, "isn't one of its allowed windows");
    assert_eq!(fake.asked.lock().unwrap().len(), 2);

    ui.journal_status();
    ui.flush_usage();
    let play = ui.script.take().unwrap();
    ran.extend(play.ran);
    let mut written = files(&dir);
    assert!(written.len() > 5);
    written.push(format!("{ran:?} {:?}", play.journal));
    written.push(format!("{:?}", fake.asked.lock().unwrap()));
    written.push(format!("{} {} {}", ui.notice, ui.error, ui.last_event));
    for text in written {
        for secret in [VALUE, "Vault7", "Other9"] {
            assert!(!text.contains(secret), "{secret} is in {text}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_locked_missing_or_slow_varlock_says_so_and_types_nothing() {
    let (dir, mut ui, _clock) = password_session("varlock-fails");
    let fake = fake(&dir);
    ui.passwords.varlock = fake.varlock.clone();
    saved::choose_item(&*ui.passwords.store, "login", "LOGIN_PW").unwrap();
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.passwords = vec![from_varlock(&dir)];
    mappings::save_config(&ui.path, &config).unwrap();
    let before = recorded(&ui);
    press_login(&mut ui);
    xbox_taps(&mut ui, &[0, 1, 2, 3, 0, 1]);
    until_notice(&mut ui, "varlock: no folder is set");
    config.varlock_dir = Some(dir.join("secrets").to_str().unwrap().into());
    mappings::save_config(&ui.path, &config).unwrap();
    let replies: [(Reply, &str); 5] = [
        (
            Err("varlock: exit status: 1: LOGIN_PW vault is locked Vault7pass!"),
            "is locked or needs a login",
        ),
        (Err("varlock dispatch timed out"), "no answer in 15 s"),
        (
            Err("varlock: exit status: 1: LOGIN_PW* Vault7pass! is no url"),
            "couldn't give LOGIN_PW",
        ),
        (Ok(r#"{"config":{}}"#.into()), "LOGIN_PW isn't in"),
        (Ok(gives("Vault7é")), "can't type on the us keyboard layout"),
    ];
    for (reply, why) in replies {
        *fake.reply.lock().unwrap() = reply;
        press_login(&mut ui);
        until_notice(&mut ui, why);
        let ran = &ui.script.as_ref().unwrap().ran;
        assert!(
            ran.iter()
                .any(|r| r.contains("nothing typed") && r.contains(why)),
            "{ran:?}"
        );
        assert!(
            !format!("{ran:?} {}", ui.notice).contains("Vault7"),
            "{ran:?}"
        );
    }
    // An item nobody confirmed with the PIN (an entry put back by Undo): not asked for.
    let store = ui.passwords.store.clone();
    saved::choose_item(&*store, "login", "OTHER").unwrap();
    press_login(&mut ui);
    until_notice(&mut ui, "isn't confirmed with your PIN");
    saved::choose_item(&*store, "login", "LOGIN_PW").unwrap();
    // An unprotected key: refused before varlock is asked.
    let asked = fake.asked.lock().unwrap().len();
    let keys = dir.join("varlock/local-encrypt/keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("varlock-default.json"), r#"{"privateKey":"x"}"#).unwrap();
    press_login(&mut ui);
    until_notice(&mut ui, "isn't protected");
    assert_eq!(fake.asked.lock().unwrap().len(), asked);
    // Not installed: what the real one says when the program isn't there.
    std::fs::remove_dir_all(&keys).unwrap();
    ui.passwords.varlock = Varlock::new(Some(dir.join("varlock")), |_, _| {
        Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())
    });
    press_login(&mut ui);
    until_notice(&mut ui, "varlock: it isn't installed");
    assert_eq!(recorded(&ui), before, "nothing was typed");
    std::fs::remove_dir_all(dir).unwrap();
}

/// GNOME knows the lock state even without a keyboard LED.
#[test]
fn varlock_password_keeps_its_case_without_a_keyboard_led() {
    let (dir, mut ui, _clock) = password_session("varlock-caps");
    ui.passwords.varlock = fake(&dir).varlock;
    saved::choose_item(&*ui.passwords.store, "login", "LOGIN_PW").unwrap();
    let mut config = mappings::load_config(&ui.path).unwrap();
    config.passwords = vec![from_varlock(&dir)];
    config.varlock_dir = Some(dir.join("secrets").to_str().unwrap().into());
    *config
        .mappings
        .iter_mut()
        .find_map(|mapping| match &mut mapping.action {
            crate::actions::Action::Password { enter, .. } => Some(enter),
            _ => None,
        })
        .unwrap() = false;
    mappings::save_config(&ui.path, &config).unwrap();
    caps_lock::lights(&mut ui, &dir, &[]);
    ui.script.as_mut().unwrap().caps_lock_reply = Some("(true,)");
    let before = recorded(&ui);
    press_login(&mut ui);
    xbox_taps(&mut ui, &[0, 1, 2, 3, 0, 1]);
    until_notice(&mut ui, "Saved password login: typed");
    let typed = caps_lock::with_caps(&typed_text(&ui, before));
    assert!(typed == VALUE, "the wrong text arrived with Caps Lock on");

    ui.script.as_mut().unwrap().caps_lock_reply = Some("(false,)");
    let before = recorded(&ui);
    xbox(&mut ui, Control::button(4), true);
    xbox_taps(&mut ui, &[5]);
    until_notice(&mut ui, "Saved password login: typed");
    xbox(&mut ui, Control::button(4), false);
    assert!(
        typed_text(&ui, before) == VALUE,
        "the wrong text arrived with Caps Lock off"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Its page: the first one sets the folder and the PIN, the value is read once to check it and
/// is never drawn or saved; changing the item needs the PIN; a wrong item saves nothing.
#[test]
fn a_password_from_varlock_is_added_checked_and_changed_on_the_system_page() {
    use Key::*;
    let (dir, ui, _clock) = password_session("varlock-page");
    let path = ui.path.clone();
    let mut config = mappings::load_config(&path).unwrap();
    config.passwords.clear();
    mappings::save_config(&path, &config).unwrap();
    let secrets = dir.join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    let store = saved::system_store();
    let fake = fake(&dir);
    let run = |keys: Vec<Key>, pins: &[&'static str]| {
        let mut menu = Script {
            keys: keys.into(),
            pins: pins.to_vec().into(),
            apps: vec![(
                "Terminal".into(),
                format!("/usr/share/applications/{ALLOWED}"),
            )],
            gsettings: Some(|_, _| Some("[('xkb', 'us')]".into())),
            store: Some(store.clone()),
            varlock: Some(fake.varlock.clone()),
            ..Default::default()
        };
        tab_row(&mut menu, &path, PASSWORDS).unwrap();
        let screens = menu.screens.join("\n----\n");
        assert!(
            menu.keys.is_empty() && menu.pins.is_empty(),
            "{:?} {screens}",
            menu.keys
        );
        assert!(!screens.contains("Vault7"), "{screens}");
        screens
    };
    // The fifth row: PIN twice, the folder, the name, the app, the item.
    let mut keys = vec![Down, Down, Down, Down, Enter];
    keys.extend(typed(secrets.to_str().unwrap()));
    keys.push(Enter);
    keys.extend(typed("login"));
    keys.extend([Enter, Enter, Enter]);
    keys.extend(typed("LOGIN_PW"));
    keys.extend([Enter, Enter, Escape]);
    let screens = run(keys, &["one", "one"]);
    assert!(screens.contains("login is saved"), "{screens}");
    assert!(screens.contains("from varlock: LOGIN_PW"), "{screens}");
    let saved_config = mappings::load_config(&path).unwrap();
    assert_eq!(saved_config.passwords, [from_varlock(&dir)]);
    assert_eq!(saved_config.varlock_dir.as_deref(), secrets.to_str());
    saved::item_chosen(&*store, "login", "LOGIN_PW").unwrap();
    let typed_out = saved::Secret::new(VALUE.into());
    assert!(
        saved::read(&*store, "login").unwrap() != typed_out,
        "not in the store"
    );
    // Another item, which varlock doesn't have: the old one stays.
    let mut keys = vec![Enter, Down, Enter];
    keys.extend(typed("X"));
    keys.extend([Enter, Enter, Escape]);
    let screens = run(keys, &["one"]);
    assert!(screens.contains("LOGIN_PWX isn't in"), "{screens}");
    assert_eq!(mappings::load_config(&path).unwrap(), saved_config);
    // "Forgot the PIN" is no way to varlock's passwords, also after deleting them first: the
    // old entry put back from History isn't confirmed any more, and adding it again takes the
    // password itself.
    run(vec![Enter, Down, Down, Enter, Down, Enter, Escape], &[]);
    run(vec![Down, Down, Down, Enter, Down, Enter, Escape], &[]);
    assert!(mappings::load_config(&path).unwrap().passwords.is_empty());
    saved::item_chosen(&*store, "login", "LOGIN_PW").unwrap_err();
    let again = |password: &str| {
        let mut keys = vec![Down, Down, Down, Down, Enter];
        keys.extend(typed("login"));
        keys.extend([Enter, Enter, Enter]);
        keys.extend(typed("LOGIN_PW"));
        keys.push(Enter);
        for _ in 0..2 {
            keys.extend(typed(password));
            keys.push(Enter);
        }
        keys.extend([Enter, Escape]);
        keys
    };
    let screens = run(again("Guess1"), &["two", "two"]);
    assert!(
        screens.contains("isn't the password varlock has"),
        "{screens}"
    );
    assert!(mappings::load_config(&path).unwrap().passwords.is_empty());
    run(again(VALUE), &["two"]);
    let config = mappings::load_config(&path).unwrap();
    assert_eq!(config.passwords, saved_config.passwords);
    for text in files(&dir) {
        assert!(!text.contains("Vault7"), "{text}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
