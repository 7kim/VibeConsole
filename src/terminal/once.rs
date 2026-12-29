//! What an update says once, at the first start after it.

use super::*;

/// v7.7 ticket 155: "What moved in 7.7": one line per old name (`old → tab`), a list that
/// scrolls; Enter on a line returns its tab, Esc closes.
pub(super) fn what_moved(ui: &mut impl Ui) -> Result<Option<usize>> {
    let lines = MOVED
        .iter()
        .map(|(old, tab, _)| format!("{old} → {}", TABS[*tab].0))
        .collect::<Vec<_>>();
    let title = "What moved in 7.7: every command and setting is still here, on a tab. Enter goes there · Esc closes · Find (/) knows the old names · again from 8 System › About";
    Ok(choose(ui, title, &lines)?.map(|index| MOVED[index].1))
}
/// v7.7 ticket 155: "What moved in 7.7" once: shown while the config hasn't seen it (a v32
/// or older file, or `seen-7.7 off`); closing it saves `seen-7.7 on` (an atomic save; a
/// failed save shows it again next time). Returns the tab picked in it, if any.
pub(super) fn what_moved_once(ui: &mut impl Ui, path: &Path) -> Result<Option<usize>> {
    let mut config = mappings::load_config(path)?;
    if config.look.seen_moved {
        return Ok(None);
    }
    let picked = what_moved(ui)?;
    config.look.seen_moved = true;
    mappings::save_config(path, &config)?;
    Ok(picked)
}
/// v7.9 ticket 315: the first start after the update marks it seen (an atomic save; a failed
/// save tries again next time) and, when the Xbox button's tap is mapped without its hold,
/// says a hold now locks. A config that loaded a value as its default (`look.notice`) isn't
/// saved over: it tries again next time.
pub(super) fn xbox_lock_notice_once(path: &Path) -> Result<Option<&'static str>> {
    let mut config = mappings::load_config(path)?;
    if config.look.seen_xbox_lock {
        return Ok(None);
    }
    config.look.seen_xbox_lock = true;
    if config.look.notice.is_none() {
        mappings::save_config(path, &config)?;
    }
    Ok(mappings::xbox_tap_keeps_lock(&config).then_some(
        "Xbox button: holding it 1 s now locks the profile even with its tap mapped; map its hold to turn the lock off",
    ))
}
