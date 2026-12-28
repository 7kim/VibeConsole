//! v9 ticket 103: Orca's bots as agents. A bot is a chat in Orca, with no terminal; an agent names
//! one by Orca's own ID. `orca bot list` says which bots there are, their names and whether each
//! is paused; `orca worktree ps` says what a bot's chats do, by the bot's name.
//! v9 ticket 104: a prompt goes into the bot's Home Chat as its owner's own message (`orca agent
//! send`). Orca's agent mail (`orchestration send`) is no way there: it takes mail only from a
//! terminal of Orca's own, and none for a paused bot.

use crate::Result;
use crate::actions::{orca_command, orca_reply, orca_value, strings};
use crate::status::{AgentState, Report, Source, host_time, orca_state, valid_id};
use serde_json::Value;

/// One bot, as Orca last told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Bot {
    pub id: String,
    /// What Orca calls it now.
    pub name: String,
    /// The program it runs (`claude`).
    pub kind: String,
    pub report: Report,
    /// Whether a chat of it waits on your answer; None: Orca doesn't tell.
    pub asks: Option<bool>,
    /// Its own folder on this computer. None: a paired computer's bot, or not told.
    pub home: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bots {
    pub all: Vec<Bot>,
    /// An entry had no usable ID, so a bot that isn't here may still exist.
    unsure: bool,
}
impl Bots {
    pub fn get(&self, id: &str) -> Option<&Bot> {
        self.all.iter().find(|bot| bot.id == id)
    }
    /// What bot `id` does; None: Orca has no such bot any more.
    pub fn report(&self, id: &str) -> Option<Report> {
        match self.get(id) {
            Some(bot) => Some(bot.report.clone()),
            None => self.unsure.then(|| said(AgentState::StatusUnknown)),
        }
    }
}
fn said(state: AgentState) -> Report {
    Report {
        state,
        reason: None,
        at: std::time::SystemTime::now(),
        timed: false,
        from: Source::Orca,
    }
}

/// The bots in `list` (`orca bot list --json`) with their states from `ps` (`orca worktree ps
/// --json`, None: no answer). None: `list` is no whole answer. One entry that can't be used never
/// hides the others.
pub fn read(list: &str, ps: Option<&str>) -> Option<Bots> {
    let list = serde_json::from_str::<Value>(list).ok()?;
    if list["ok"] != true {
        return None;
    }
    let entries = list["result"]["bots"].as_array()?;
    let ps = ps.and_then(|ps| serde_json::from_str::<Value>(ps).ok());
    let homes = ps.as_ref().and_then(homes);
    let mut bots = Bots::default();
    for entry in entries {
        let Some(id) = entry["id"].as_str().filter(|id| valid_id(id)) else {
            bots.unsure = true;
            continue;
        };
        let named = entry["name"].as_str().unwrap_or_default();
        // `ps` gives a bot's name only: two with one name can't be told apart.
        let alone = entries.iter().filter(|e| e["name"] == *named).count() == 1;
        let chats = homes.as_ref().filter(|_| alone && !named.is_empty());
        let home = chats.and_then(|homes| {
            let mut own = homes.iter().filter(|home| home["bot"] == *named);
            own.next().filter(|_| own.next().is_none())
        });
        let report = home.and_then(|home| chats_say(home["agents"].as_array()?));
        let report = report.unwrap_or_else(|| said(AgentState::StatusUnknown));
        let asks = (report.state != AgentState::StatusUnknown).then(|| report.state.asks());
        let busy = report.state == AgentState::Thinking || report.state.asks();
        let report = match entry["paused"].as_bool() {
            // You can still talk to a paused bot; what it does then counts more.
            Some(true) if !busy => said(AgentState::Paused),
            Some(_) => report,
            None if busy => report,
            None => said(AgentState::StatusUnknown),
        };
        let clean = |text: &str| text.chars().filter(|c| !c.is_control()).collect::<String>();
        let name = Some(clean(named)).filter(|name| !name.trim().is_empty());
        let kind = entry["agent"].as_str().unwrap_or_default();
        bots.all.push(Bot {
            id: id.into(),
            name: name.unwrap_or_else(|| "(no name)".into()),
            kind: match crate::mappings::simple_name(kind) {
                true => kind.into(),
                false => "bot".into(),
            },
            report,
            asks,
            home: home.and_then(|home| Some(home["path"].as_str()?.to_owned())),
        });
    }
    Some(bots)
}
/// Each bot's own workspace on this computer; None when `ps` doesn't tell of them all.
fn homes(ps: &Value) -> Option<Vec<&Value>> {
    let result = &ps["result"];
    let hosts = result["hostScope"]["hostIds"].as_array()?;
    let all = result["worktrees"].as_array()?;
    if ps["ok"] != true || result["truncated"] == true || !hosts.iter().any(|h| h == "local") {
        return None;
    }
    let own = |w: &&Value| w["hostId"] == "local" && w["botHome"] == true;
    Some(all.iter().filter(own).collect())
}
/// What a bot does by its open chats: the most urgent one's state, the newest of those; idle when
/// none is open. None: one says nothing known, and none is busier.
fn chats_say(agents: &[Value]) -> Option<Report> {
    // A terminal opened in the bot's folder, open or closed, is an agent of its own; a chat has no
    // such field, or null.
    let chats = agents.iter().filter(|a| a["hasLivePty"].is_null());
    let told = |chat: &Value| {
        let state = orca_state(chat["state"].as_str()?)?;
        let at = chat["updatedAt"].as_u64().and_then(host_time);
        let mut report = said(state);
        report.timed = at.is_some();
        report.at = at.unwrap_or(report.at);
        Some(report)
    };
    let reports = chats.map(told).collect::<Vec<_>>();
    let rank = |r: &Report| (r.state.urgency().unwrap_or(usize::MAX), r.at);
    let first = (reports.iter().flatten())
        .min_by_key(|r| (rank(r).0, std::cmp::Reverse(rank(r).1)))
        .cloned();
    let unknown = reports.iter().any(Option::is_none);
    match first {
        Some(first) if !unknown || first.state == AgentState::Thinking || first.state.asks() => {
            Some(first)
        }
        None if !unknown => Some(said(AgentState::Idle)),
        _ => None,
    }
}

type Orca<'a> = &'a mut dyn FnMut(&[String]) -> Result<String>;
/// The Home Chat of bot `id`, which agent `name` is.
pub(crate) fn home_chat(name: &str, id: &str, orca: Orca) -> Result<String> {
    let bot = format!("--bot={id}");
    let said =
        orca_reply(orca(&strings(&["bot", "chats", &bot, "--json"]))).map_err(|e| {
            match e.to_string().contains("No bot named") {
                true => format!("{name} is gone: Orca has no such bot; choose another in 3 Agents"),
                false => format!("{name}: Orca bot chats (is Orca running?): {e}"),
            }
        })?;
    let said = serde_json::from_str::<Value>(&said)
        .map_err(|_| format!("{name}: Orca bot chats (is Orca running?): no usable answer"))?;
    let chats = (said["result"]["chats"].as_array())
        .ok_or_else(|| format!("{name}: Orca bot chats: its reply lists no chats"))?;
    let home = |c: &&Value| c["home"] == true && c["homeOf"] == "owner" && c["closed"] != true;
    let home = (chats.iter().find(home)).and_then(|chat| chat["id"].as_str());
    let home = home.ok_or_else(|| format!("{name} has no chat yet; open the bot in Orca once"))?;
    match valid_id(home) {
        true => Ok(home.into()),
        false => Err(format!("{name}: Orca bot chats: invalid chat ID").into()),
    }
}
/// `text` as one message in `chat`, once. Returns what Orca said became of it; whatever isn't a
/// clear yes or no is said to be neither.
pub(crate) fn send(name: &str, chat: &str, text: &str, orca: Orca) -> Result<String> {
    // `--text=`: Orca takes a separate text that starts with `--` for a flag. It takes no file.
    let reply = orca(&strings(&[
        "agent",
        "send",
        &format!("--id=orca_session_id:{chat}"),
        &format!("--text={text}"),
        "--json",
    ]));
    let said = orca_value(&reply);
    const LOOK: &str = "look in its chat before you send it again";
    if said["ok"] == false {
        let why = match &said["error"] {
            error if error["code"] == "agent_unknown" => "that chat isn't open any more",
            error => error["message"].as_str().unwrap_or("request refused"),
        };
        let after = match said["error"]["data"]["effectsApplied"] == false {
            true => "nothing was sent",
            false => LOOK,
        };
        return Err(format!("send to {name}: Orca: {why}; {after}").into());
    }
    if said["result"]["status"] != "accepted" {
        let unsure = "Orca didn't say whether it took the prompt";
        return Err(format!("send to {name}: {unsure}; {LOOK}").into());
    }
    let queued = said["result"]["receipt"]["delivery"] == "admitted_queued";
    let waits = if queued {
        " · waits behind its current turn"
    } else {
        ""
    };
    Ok(format!("accepted by {name} in Orca{waits}"))
}
/// The Orca ID of the bot that agent `name` is.
fn id_of(name: &str) -> Option<String> {
    let config = crate::mappings::read_config(&crate::mappings::config_path().ok()?).ok()?;
    let mut bots = config.agents.into_iter().filter(|a| a.host.backend().bots);
    bots.find(|a| a.name == name)?.session
}
pub(crate) fn is(name: &str) -> bool {
    id_of(name).is_some()
}
/// Asked now: whether a chat of the bot `name` waits on a question or a permission. None: Orca
/// can't tell.
pub(crate) fn asks(name: &str, cancelled: &dyn Fn() -> bool) -> Option<bool> {
    let said = |args: &[&str]| orca_command(&strings(args), &cancelled).ok();
    let list = said(&["bot", "list", "--json"])?;
    let ps = said(&["worktree", "ps", "--json"])?;
    read(&list, Some(&ps))?.get(&id_of(name)?)?.asks
}
/// Shows the Home Chat of bot `id` in Orca's window.
pub(crate) fn go_to(name: &str, id: &str, orca: Orca) -> Result<String> {
    let chat = home_chat(name, id, orca)?;
    let bot = format!("--bot={id}");
    let open = ["bot", "chats", "open", &chat, &bot, "--focus", "--json"];
    let said = orca(&strings(&open));
    let ok = orca_value(&said)["ok"] == true;
    orca_reply(said).map_err(|e| format!("open {name}'s chat: {e}"))?;
    match ok {
        true => Ok(format!("Orca: opened {name}'s chat")),
        false => Err(format!("open {name}'s chat: Orca gave no usable answer").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentState::{Finished, Idle, NeedsInput, Paused, StatusUnknown, Thinking};

    fn recorded() -> (Value, Value) {
        let text = include_str!("../../testdata/orca-bots.json");
        let mut all: Value = serde_json::from_str(text).unwrap();
        (all["list"].take(), all["ps"].take())
    }
    fn state(list: &Value, ps: Option<&Value>, id: &str) -> Option<AgentState> {
        let ps = ps.map(Value::to_string);
        let bots = read(&list.to_string(), ps.as_deref()).unwrap();
        bots.report(id).map(|report| report.state)
    }

    #[test]
    fn each_bot_says_what_its_chat_does_and_a_deleted_one_is_gone() {
        let (list, ps) = recorded();
        for (id, says) in [
            ("b-idle", Some(Idle)),
            ("b-working", Some(Thinking)),
            ("b-finished", Some(Finished)),
            ("b-paused", Some(Paused)),
            ("b-deleted", None),
        ] {
            assert_eq!(state(&list, Some(&ps), id), says, "{id}");
        }
        // The terminal agent of the same reply stays what it was, alone.
        let live = crate::status::orca_live_sessions(&ps.to_string()).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!((&*live[0].pane, live[0].state), ("tab:leaf", Thinking));
    }
    #[test]
    fn a_renamed_bot_is_still_the_same_one() {
        let (mut list, mut ps) = recorded();
        list["result"]["bots"][1]["name"] = "Bug hunter".into();
        ps["result"]["worktrees"][2]["bot"] = "Bug hunter".into();
        let bots = read(&list.to_string(), Some(&ps.to_string())).unwrap();
        let bot = bots.get("b-working").unwrap();
        assert_eq!((&*bot.name, bot.report.state), ("Bug hunter", Thinking));
    }
    #[test]
    fn what_orca_leaves_out_is_unknown_and_one_bad_bot_hides_no_other() {
        let (list, ps) = recorded();
        // No answer about the chats: only "paused" is known.
        assert_eq!(state(&list, None, "b-working"), Some(StatusUnknown));
        assert_eq!(state(&list, None, "b-paused"), Some(Paused));
        let mut cut = ps.clone();
        cut["result"]["truncated"] = true.into();
        assert_eq!(state(&list, Some(&cut), "b-idle"), Some(StatusUnknown));
        let mut odd = ps.clone();
        odd["result"]["worktrees"][2]["agents"][0]["state"] = "dreaming".into();
        assert_eq!(state(&list, Some(&odd), "b-working"), Some(StatusUnknown));
        // Two bots with one name can't be told apart in Orca's list of chats.
        let mut twins = list.clone();
        twins["result"]["bots"][2]["name"] = "Bug investigation".into();
        assert_eq!(state(&twins, Some(&ps), "b-working"), Some(StatusUnknown));
        // An entry without a usable ID may be the one looked for.
        let mut bad = list.clone();
        bad["result"]["bots"][0]["id"] = "--all".into();
        assert_eq!(state(&bad, Some(&ps), "b-working"), Some(Thinking));
        assert_eq!(state(&bad, Some(&ps), "b-idle"), Some(StatusUnknown));
        for broken in ["", "{}", r#"{"ok":false}"#, r#"{"ok":true,"result":{}}"#] {
            assert_eq!(read(broken, None), None, "{broken}");
        }
    }
    #[test]
    fn a_paused_bot_that_asks_you_something_still_says_so() {
        let (list, mut ps) = recorded();
        let chat = &mut ps["result"]["worktrees"][4]["agents"][0];
        chat["state"] = "waiting".into();
        assert_eq!(state(&list, Some(&ps), "b-paused"), Some(NeedsInput));
        // A terminal in the bot's folder says nothing of the bot.
        for open in [true, false] {
            ps["result"]["worktrees"][4]["agents"][0]["hasLivePty"] = open.into();
            assert_eq!(state(&list, Some(&ps), "b-paused"), Some(Paused), "{open}");
        }
    }
}
