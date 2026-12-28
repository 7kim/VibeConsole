//! 8 System › Hold to talk: the Dictation app, its push-to-talk shortcut, its health, and the check
//! that speech becomes text; and when a Hold to talk press is refused.

use super::*;
use vibeconsole_core::session::problems::flow_shortcut_advice;

impl Terminal {
    /// wispr-flow ticket 11: whether the keyboard holds keys for Hold to talk on `pad` when
    /// the config saved now wants none, or others. An unreadable one is `talk_refused`'s.
    pub(super) fn talk_keys_stale(&self, pad: Control) -> bool {
        let Some(keyboard) = self.output.as_ref().map(|o| &o.keyboard) else {
            return false;
        };
        keyboard.controls().any(|c| c == pad)
            && mappings::load_config(&self.path).is_ok_and(|c| {
                let keys = (c.talk_shortcut().iter())
                    .map(|key| crate::keyboard::key_code(key))
                    .collect::<Result<Vec<_>>>();
                keys.is_ok_and(|keys| keyboard.keys(pad) != keys)
            })
    }
    /// v7.9 ticket 33: why Hold to talk can't start now, if it can't.
    pub(super) fn talk_refused(&mut self) -> Option<String> {
        use mappings::Dictation::{Flow, Handy, OpenWhispr, Vocalinux};
        let config = match mappings::load_config(&self.path) {
            Ok(config) => config,
            Err(error) => return Some(stage(Stage::FileIo)(error).to_string()),
        };
        let (app, keys) = (config.dictation, config.talk_shortcut());
        // The app must run, or its shortcut would go to whatever is in front.
        match app {
            Flow if keys.is_empty() => {
                return Some("no Wispr Flow push-to-talk shortcut recorded; record it in 8 System › Hold to talk › Push-to-talk shortcut".into());
            }
            // v7.9 ticket 106.
            Handy => match (self.handy_running)() {
                Ok(true) => {}
                Ok(false) => {
                    return Some(
                        "process: unavailable: Handy isn't running; start Handy, then hold again"
                            .into(),
                    );
                }
                Err(error) => {
                    return Some(format!(
                        "process: whether Handy is running is unknown: {}",
                        vibeconsole_core::unstaged(&error)
                    ));
                }
            },
            // v7.9 tickets 108, 109: a D-Bus app's owner is checked at the press.
            OpenWhispr | Vocalinux if keys.is_empty() => return None,
            // Its bus name is what says that it runs, also when its shortcut is held.
            OpenWhispr | Vocalinux => {
                let bus = app.bus()?;
                match crate::actions::bus_owner(bus.bus, |argv| Host::run(self, argv)) {
                    Ok(Some(_)) => {}
                    Ok(None) => return Some(format!("process: {}", bus.off)),
                    Err(error) => {
                        return Some(format!(
                            "process: whether {} is running is unknown: {}",
                            app.name(),
                            vibeconsole_core::unstaged(&error)
                        ));
                    }
                }
            }
            Flow => {}
        }
        // `with_gamepad`'s v7 ticket 112 rule: modifiers alone never reach this terminal.
        if self.own_focus.unwrap_or(self.modes.configuring()) && crate::flow::only_modifiers(keys) {
            let name = match app {
                Flow => "Flow",
                app => app.name(),
            };
            return Some(format!(
                "not while VibeConsole's own window is in front: {name}'s shortcut is only modifiers, which never reach it"
            ));
        }
        if app != Flow {
            return None;
        }
        match self.dictation.running() {
            Ok(true) => None,
            Ok(false) => Some(
                "Wispr Flow isn't running; start it (8 System › Start or repair Wispr Flow)".into(),
            ),
            Err(error) => Some(format!(
                "process: whether Wispr Flow is running is unknown: {error}"
            )),
        }
    }
}

/// v7.9 ticket 33: 8 System › Hold to talk › Push-to-talk shortcut. VibeConsole can't read
/// the app's own setting, so the user records the same shortcut here with the shortcut recorder;
/// Hold to talk holds it. v9 ticket 06: it is the selected Dictation app's, and each keeps its
/// own. Clear removes it (Flow is then refused, saying why; another app is asked itself again).
pub(super) fn shortcut_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let app = config.dictation;
    let saved = config.talk_shortcut().to_vec();
    let now = match saved.is_empty() {
        true => "none recorded".to_owned(),
        false => saved.join("+"),
    };
    // wispr-flow ticket 03: checked only while Flow is the Dictation app (ticket 11).
    let desktop = match app.repairable() {
        true => ui.flow_shortcuts(),
        false => crate::flow::Shortcuts::Any,
    };
    let limit = match (desktop.verdict(&saved), &desktop) {
        (crate::flow::Verdict::Bad(why, approved), _) => {
            format!("\n{why}. {}", flow_shortcut_advice(approved.as_deref()))
        }
        (crate::flow::Verdict::Unverified(why), _) => format!("\nNot verified: {why}."),
        (_, crate::flow::Shortcuts::Portal(Ok(approved))) => format!(
            "\nThe desktop approved {} for Flow's push-to-talk.",
            approved.shown()
        ),
        _ => String::new(),
    };
    let title = match app {
        mappings::Dictation::Flow => format!(
            "Push-to-talk shortcut: {now}{limit}\nVibeConsole can't read Wispr Flow's own setting: record the shortcut Flow uses for push-to-talk (Flow › Settings › Shortcuts). Hold to talk holds it while its control is held."
        ),
        app => format!(
            "Push-to-talk shortcut: {now}\nThis is {0}'s own; each Dictation app keeps its own. With none recorded, Hold to talk asks {0} itself to start and stop. With one, it holds that shortcut while its control is held: record the one {0} uses, and only if {0} listens for as long as it is held. VibeConsole can't read {0}'s setting. Tell an agent uses Wispr Flow's: make it the Dictation app to record that one.",
            app.name()
        ),
    };
    let rows = strings(&["Record or select the shortcut", "Clear", "Back"]);
    let keys = match choose(ui, &title, &rows)? {
        Some(0) => match shortcut(ui, &saved)? {
            Some(ShortcutInput::Selected(keys)) => keys,
            Some(ShortcutInput::Recorded(steps)) => match steps.as_slice() {
                [crate::actions::Step::Keys(keys)] => keys.clone(),
                _ => {
                    return Err(format!(
                        "validation: {}'s push-to-talk shortcut is one chord; record it again",
                        app.name()
                    )
                    .into());
                }
            },
            None => return Ok(()),
        },
        Some(1) => Vec::new(),
        _ => return Ok(()),
    };
    if app == mappings::Dictation::Flow {
        mappings::flow_rules(&keys).map_err(stage(Stage::Validation))?;
    }
    config.set_talk_shortcut(keys);
    if let Err(why) = desktop.check(config.talk_shortcut()) {
        let mut rows = vec![format!("Keep {now} (nothing is saved)")];
        rows.extend((crate::flow::COMPATIBLE.iter()).map(|keys| format!("Use {}", keys.join("+"))));
        let refusal = [
            format!("Not saved: {}", stage(Stage::Validation)(why)),
            "Use saves it in VibeConsole only: set the same shortcut in Flow (Flow › Settings › Shortcuts).".into(),
        ];
        let picked = question_listing(ui, &refusal.join("\n"), "See why", &refusal, 2, &rows)?;
        let Some(keys) = picked.and_then(|i| crate::flow::COMPATIBLE.get(i.checked_sub(1)?)) else {
            return Ok(());
        };
        config.set_talk_shortcut(crate::actions::strings(keys));
    }
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
/// v9 ticket 05: 8 System › Hold to talk › Dictation health: doctor's dictation lines, read
/// when it opens, on Refresh and after another Dictation app is picked. Read only: it starts,
/// repairs and saves nothing itself.
pub(super) fn dictation_health(ui: &mut impl Ui, path: &Path) -> Result<()> {
    loop {
        let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
        let Some(lines) = ui.dictation_health(&config)? else {
            return Ok(());
        };
        let problems = lines.iter().filter(|l| l.starts_with("Problem · ")).count();
        let head = match problems {
            0 => "Nothing found that stops it. Only a test in an editor shows it types.".to_owned(),
            1 => "Not ready: 1 problem below, with what to do.".to_owned(),
            n => format!("Not ready: {n} problems below, each with what to do."),
        };
        let lines = (lines.iter())
            .map(|l| {
                l.strip_prefix("Problem · ")
                    .map_or(l.clone(), |p| format!("! {p}"))
            })
            .collect::<Vec<_>>();
        // Rows, so a narrow terminal scrolls them instead of cutting them short.
        let rows = wrapped_rows(ui, &lines);
        let actions = strings(&["Refresh", "Dictation app…", "Back"]);
        let title = format!("Dictation health\n{head}");
        match choose_at(ui, &title, &[&rows[..], &actions].concat(), rows.len())? {
            Some(at) if at == rows.len() + 1 => dictation_menu(ui, path)?,
            Some(at) if at == rows.len() + 2 => return Ok(()),
            Some(_) => {} // Refresh, or a line: read again
            None => return Ok(()),
        }
    }
}
/// v7.9 ticket 106: 8 System › Hold to talk › Dictation app: what Hold to talk drives. Wispr
/// Flow holds its recorded shortcut; Handy is toggled (`handy --toggle-transcription`) on the
/// press and the release.
pub(super) fn dictation_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let title = format!(
        "Dictation app: {}\nEach app keeps its own push-to-talk shortcut. Wispr Flow uses its recorded push-to-talk shortcut. Handy and OpenWhispr toggle recording on press and release. On GNOME, set OpenWhispr's Activation Mode to toggle for controller Hold to talk. Leave OpenWhispr idle before pressing the control. Vocalinux starts on the press and stops on the release; turn on External Activation in Vocalinux (Settings → Shortcuts), and on GNOME set its Clipboard Paste Shortcut to Ctrl+Shift+V.",
        config.dictation.name()
    );
    let mut rows: Vec<String> = mappings::Dictation::ALL
        .iter()
        .map(|d| d.name().to_owned())
        .collect();
    rows.push("Back".into());
    let Some(&picked) = choose(ui, &title, &rows)?.and_then(|i| mappings::Dictation::ALL.get(i))
    else {
        return Ok(());
    };
    config.dictation = picked;
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}

/// v9 ticket 06: three plain words from these, one a list. A set shares no word with the last
/// one, so an old dictation pasted again never holds the words asked for now.
const WORDS: [[&str; 12]; 3] = [
    [
        "blue", "green", "yellow", "purple", "silver", "orange", "golden", "quiet", "sunny",
        "little", "happy", "early",
    ],
    [
        "river", "garden", "window", "mountain", "kitchen", "island", "forest", "bridge", "castle",
        "market", "village", "harbour",
    ],
    [
        "candle", "basket", "piano", "blanket", "rocket", "pencil", "camera", "ladder", "pillow",
        "bottle", "hammer", "guitar",
    ],
];
fn phrase() -> [&'static str; 3] {
    use std::hash::{BuildHasher, RandomState};
    static LAST: std::sync::Mutex<[usize; 3]> = std::sync::Mutex::new([0; 3]);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    for (list, at) in last.iter_mut().enumerate() {
        let step = RandomState::new().hash_one(list) as usize % (WORDS[list].len() - 1);
        *at = (*at + 1 + step) % WORDS[list].len();
    }
    std::array::from_fn(|list| WORDS[list][last[list]])
}
/// How long the check waits for the first text; and, after some came, for no more.
const FIRST_TEXT: Duration = Duration::from_secs(45);
const QUIET: Duration = Duration::from_secs(2);
/// The longest it reads one dictation.
const LONGEST: Duration = Duration::from_secs(90);
/// The longest it waits for late text.
const REST: Duration = Duration::from_secs(10);

/// How a check ended. The text itself never leaves [`listen`] but for the one question.
#[derive(Debug, PartialEq)]
enum Heard {
    /// The words asked for arrived: VibeConsole's own finding.
    Words,
    /// Other text arrived: only the user can tell whether they said it.
    Other(String),
    Nothing,
    FocusLost,
    Stopped,
}
/// Where the voice goes and what stays, from each app's own pages (read 28 Dec 2026):
/// docs.wisprflow.ai "Security and privacy overview", handy.computer/privacy,
/// openwhispr.com/security, github.com/VocaHQ/vocalinux.
fn provider(app: mappings::Dictation) -> &'static str {
    match app {
        mappings::Dictation::Flow => {
            "Wispr Flow turns speech into text on its servers. Its Data and Privacy settings say what it keeps there and here."
        }
        mappings::Dictation::Handy => {
            "Handy turns speech into text on this computer and keeps its latest recordings and texts here. A cloud service sees the text only if you set one up in Handy."
        }
        mappings::Dictation::OpenWhispr => {
            "OpenWhispr turns speech into text on this computer or in the cloud, as set in OpenWhispr, and keeps the texts here, or also there with its cloud sync on."
        }
        mappings::Dictation::Vocalinux => "Vocalinux turns speech into text on this computer.",
    }
}
/// v9 ticket 06: 8 System › Hold to talk › Check that speech becomes text. Only on the user's
/// yes, into a box of its own that is empty and that nothing else reads. The text is neither
/// saved, logged, counted nor put on the clipboard.
pub(super) fn check(ui: &mut impl Ui, path: &Path) -> Result<()> {
    check_with(ui, path, phrase)
}
pub(super) fn check_with(
    ui: &mut impl Ui,
    path: &Path,
    phrase: impl Fn() -> [&'static str; 3],
) -> Result<()> {
    let config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let app = config.dictation;
    let modifiers = match crate::flow::only_modifiers(config.talk_shortcut()) {
        true => format!(
            "\nHold {} on your keyboard for this: a control can't hold only modifiers while VibeConsole's own window is in front.",
            config.talk_shortcut().join("+")
        ),
        false => String::new(),
    };
    let talks = |m: &&Mapping| m.action == crate::actions::Action::HoldToTalk;
    let menus = match (config.mappings.iter().filter(talks))
        .find_map(|m| menu_pad_key(m.control).map(|_| m.control.label()))
    {
        Some(button) => format!(
            "\n{button} moves through menus while VibeConsole is in front, so use {}'s own shortcut for this.",
            app.name()
        ),
        None => String::new(),
    };
    let title = format!(
        "Check that speech becomes text\nYou say three words, and VibeConsole looks whether they arrive as text in an empty box here. {}\nVibeConsole keeps none of it: no sound, no text, nothing from the clipboard. {} may leave the text on the clipboard.{modifiers}{menus}",
        provider(app),
        app.name(),
    );
    // Neither menu opens on the row last used: "Check again" there is "Back" here.
    let start = strings(&["Start the check", "Back"]);
    let mut again = pick(ui, &title, &start, 0, false)? == Some(0);
    while again {
        let said = match listen(ui, app, phrase())? {
            Heard::Stopped => return Ok(()),
            Heard::Words => "Passed: the words you were asked to say arrived as text.".to_owned(),
            Heard::Other(text) => {
                let title = format!(
                    "Text arrived, but not the words asked for:\n{text}\nDid you say this just now?"
                );
                match question(ui, &title, &strings(&["No", "Yes, I just said this"]))? {
                    Some(1) => "You confirmed it: what you said arrived as text. VibeConsole didn't recognise the words, so this rests on your answer.".into(),
                    _ => "Not passed: text arrived, but not what you said. It may be an older dictation.".to_owned(),
                }
            }
            Heard::Nothing => format!(
                "Not passed: no text arrived in {} seconds. Dictation health says what may be wrong.",
                FIRST_TEXT.as_secs()
            ),
            Heard::FocusLost => "Not checked: another window came in front, so the text would go there. Keep VibeConsole in front.".into(),
        };
        let title = format!("Check that speech becomes text\n{said}\nThe box is empty again.");
        let rows = strings(&["Back", "Check again", "Dictation health"]);
        again = match pick(ui, &title, &rows, 0, false)? {
            Some(1) => true,
            Some(2) => return dictation_health(ui, path),
            _ => false,
        };
    }
    Ok(())
}
/// Reads what is dictated into an empty box, never showing it. What was typed before is dropped.
fn listen(ui: &mut impl Ui, app: mappings::Dictation, words: [&str; 3]) -> Result<Heard> {
    let heard = read_dictation(ui, app, words)?;
    if matches!(heard, Heard::Stopped | Heard::Nothing | Heard::FocusLost) {
        drop_the_rest(ui)?;
    }
    ui.forget_typed();
    Ok(heard)
}
/// An app may type a second or more after the speech, also when the check is over: that must reach
/// no menu. Esc doesn't wait for it.
fn drop_the_rest(ui: &mut impl Ui) -> Result<()> {
    let start = ui.clock();
    let mut last = start;
    while ui.clock() - last < QUIET && ui.clock() - start < REST {
        ui.draw("Check that speech becomes text\nWaiting a moment, so no late text gets into a menu…\nEsc: go on")?;
        match ui.key()? {
            Some(Key::Escape) if !ui.alt_held() => break,
            Some(
                Key::Character(_) | Key::Unicode(_) | Key::Space | Key::Enter | Key::Backspace,
            ) => last = ui.clock(),
            _ => {}
        }
    }
    Ok(())
}
fn read_dictation(ui: &mut impl Ui, app: mappings::Dictation, words: [&str; 3]) -> Result<Heard> {
    ui.forget_typed();
    let (start, mut text) = (ui.clock(), String::new());
    let (mut last, mut away) = (None, None);
    loop {
        let now = ui.clock();
        let state = match last {
            Some(_) => "Text is arriving…".to_owned(),
            None => format!(
                "Nothing has arrived yet · {} s left",
                (start + FIRST_TEXT).saturating_sub(now).as_secs()
            ),
        };
        ui.draw(&format!(
            "Check that speech becomes text\nHold your Hold to talk control, or {}'s own shortcut, and say:\n\n    {}\n\nThen let go. {state}\nEsc: stop",
            app.name(),
            words.join(" ")
        ))?;
        let typed = match ui.key()? {
            // Alt with a key, as in a push-to-talk shortcut, isn't Esc.
            Some(Key::Escape) if !ui.alt_held() => return Ok(Heard::Stopped),
            Some(Key::Character(b)) => Some(char::from(b)),
            Some(Key::Unicode(c)) => Some(c),
            Some(Key::Space | Key::Enter) => Some(' '),
            Some(Key::Backspace) => {
                text.pop();
                None
            }
            _ => None,
        };
        let now = ui.clock();
        if let Some(c) = typed {
            if text.len() < 4096 {
                text.push(c);
            }
            if !text.trim().is_empty() {
                last = Some(now);
            }
        }
        // An app's own small window may take the focus for a moment.
        away = match ui.focused() {
            Some(false) => away.or(Some(now)),
            _ => None,
        };
        if away.is_some_and(|since| now - since >= QUIET) {
            return Ok(Heard::FocusLost);
        }
        match last {
            // Half a dictation isn't judged while its other half may go elsewhere.
            Some(last) if away.is_none() && now - last >= QUIET || now - start >= LONGEST => {
                return Ok(judge(&text, words));
            }
            None if now - start >= FIRST_TEXT => return Ok(Heard::Nothing),
            _ => {}
        }
    }
}
/// One of the three may be misheard.
fn judge(text: &str, words: [&str; 3]) -> Heard {
    let lower = text.to_lowercase();
    let said: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    if words.iter().filter(|word| said.contains(word)).count() >= 2 {
        return Heard::Words;
    }
    match text.trim() {
        "" => Heard::Nothing,
        text => Heard::Other(text.chars().take(200).collect()),
    }
}
