//! v9 ticket 24: closing an agent, at once or when its turn is finished, on every host that can.
use crate::Result;
use crate::actions::{Tmux, orca_reply, strings};
use crate::mappings::{Ability, Agent, Config};
use crate::rex::Seen;
use crate::session::agents::{OrcaPlace, hook_session, orca_place, orca_report};
use crate::status::{AgentState, OrcaSession};
use std::time::Duration;

/// In the refusal of a "when finished" close whose agent is at work, or asks something, after all.
pub const NOT_FINISHED: &str = "left open: it isn't finished";

/// Ends agent `name`; `finished`: only if, asked now, it has finished its turn.
pub(crate) fn close(name: &str, finished: bool, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let config = crate::mappings::read_config(&crate::mappings::config_path()?)?;
    let agent = (config.agents.iter().find(|a| a.name == name))
        .ok_or_else(|| format!("close {name}: it was renamed or removed"))?;
    let failed = |e: Box<dyn std::error::Error>| format!("close {name}: {e}");
    let mut orca = |args: &[String]| crate::actions::orca_command(args, &cancelled);
    if let Some(why) = agent.host.cannot(Ability::Close) {
        return Err(failed(why.into()).into());
    }
    if finished {
        let state = state_now(&config, agent, &mut orca, cancelled).map_err(failed)?;
        may_close(state).map_err(failed)?;
    }
    if cancelled() {
        return Err(failed("cancelled".into()).into());
    }
    let host = agent.host.backend();
    let mut note = String::new();
    let closed = if host.windows {
        let closed = close_tmux(&agent.window, &mut crate::actions::tmux_status);
        closed.map(|()| crate::rex::forget_report(name))
    } else if host.workspaces {
        close_orca(&config, agent, &mut orca)
    } else if host.threads {
        crate::app_server::close(name).map(|said| note = said)
    } else if host.named {
        crate::herdr::close(agent)
    } else if crate::rex::is(agent.host) {
        crate::rex::close(agent)
    } else {
        Err(format!("unavailable on {}", host.text).into())
    };
    closed.map_err(failed)?;
    Ok(format!("Closed {name}{note}"))
}
fn may_close(state: AgentState) -> Result<()> {
    match state {
        AgentState::Finished => Ok(()),
        state => Err(format!("{NOT_FINISHED} ({})", state.label()).into()),
    }
}
/// Its state asked of its host now, not the one last shown.
fn state_now(
    config: &Config,
    agent: &Agent,
    orca: Orca,
    cancelled: &dyn Fn() -> bool,
) -> Result<AgentState> {
    let host = agent.host.backend();
    if host.workspaces {
        let live = orca_live(config, agent, orca)?;
        return Ok(
            orca_report(&live, hook_session(&live)).map_or(live.state, |report| report.state)
        );
    }
    let seen = if host.named {
        crate::herdr::seen_now(&agent.window, cancelled)?
    } else if crate::rex::is(agent.host) {
        crate::rex::seen_now(&agent.window, cancelled)?
    } else {
        return Ok(crate::status::read(&agent.name));
    };
    let stale_after = Duration::from_secs(u64::from(config.stale_after_minutes) * 60);
    Ok(match seen {
        Seen::Running(signal) => {
            crate::session::agents::with_own_hook(&agent.name, signal, stale_after)
                .map_or(AgentState::StatusUnknown, |report| report.state)
        }
        Seen::NotInstalled | Seen::NotRunning => AgentState::NotRunning,
        Seen::Unknown => AgentState::StatusUnknown,
    })
}

/// Its window in session `vibe`, by id. One the user split holds more than the agent, and
/// which part is the agent can't be told.
fn close_tmux(window: &str, tmux: Tmux) -> Result<()> {
    let id = crate::actions::vibe_window(window, tmux)?
        .ok_or("it isn't running in tmux, or two windows have its name")?;
    let (listed, panes) = tmux(&["list-panes", "-t", &id, "-F", "#{pane_id}"])?;
    if !listed {
        return Err(format!("tmux list-panes: {panes}").into());
    }
    if panes.lines().count() != 1 {
        return Err("its tmux window is split; close it there".into());
    }
    match tmux(&["kill-window", "-t", &id])? {
        (true, _) => Ok(()),
        (false, error) => Err(format!("tmux kill-window: {error}").into()),
    }
}

type Orca<'a> = &'a mut dyn FnMut(&[String]) -> Result<String>;
/// Its one live session, found as 1 Live finds it; never a guess between several.
fn orca_live(config: &Config, agent: &Agent, orca: Orca) -> Result<OrcaSession> {
    let reply = orca_reply(orca(&strings(&["worktree", "ps", "--json"])))
        .map_err(|e| format!("Orca worktree ps (is Orca running?): {e}"))?;
    let live = crate::status::orca_live_sessions(&reply)
        .ok_or("Orca worktree ps: its reply doesn't say which sessions are live")?;
    Err(match orca_place(config, agent, Some(&live), &[]) {
        OrcaPlace::Live(session, _) => return Ok(session),
        OrcaPlace::NotRunning => "it isn't running in Orca",
        OrcaPlace::OtherFolder(_) => "it isn't running in its folder in Orca",
        OrcaPlace::Several(_) => {
            "Orca has more than one session of its kind there; choose its session in 3 Agents"
        }
        OrcaPlace::Ended => "its Orca session has ended",
        OrcaPlace::Unknown => "which Orca session is its own can't be told",
    }
    .into())
}
/// Its own pane; the rest of its tab and workspace stays.
fn close_orca(config: &Config, agent: &Agent, orca: Orca) -> Result<()> {
    let live = orca_live(config, agent, orca)?;
    let list = orca_reply(orca(&strings(&["terminal", "list", "--json"])))
        .map_err(|e| format!("Orca terminal list: {e}"))?;
    let handle = crate::actions::orca_terminal_handle(
        &serde_json::from_str(&list)?,
        &live.kind,
        &live.workspace,
        Some(&live.pane),
    )?;
    let close = ["terminal", "close", "--terminal", &handle, "--json"];
    orca_reply(orca(&strings(&close)))
        .map(drop)
        .map_err(|e| format!("Orca terminal close: {e}").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tmux_agent_is_closed_by_its_windows_id_and_a_split_window_is_left() {
        let run = |windows: &str, panes: &str| {
            let mut calls = Vec::new();
            let said = close_tmux("2", &mut |args| {
                calls.push(args.join(" "));
                Ok(match args[0] {
                    "list-windows" => (true, windows.into()),
                    "list-panes" => (true, panes.into()),
                    _ => (true, String::new()),
                })
            });
            (said.map_err(|e| e.to_string()), calls)
        };
        let (said, calls) = run("@1\tclaude\n@7\t2", "%9");
        assert_eq!(said, Ok(()));
        assert_eq!(calls.last().unwrap(), "kill-window -t @7");
        for (windows, panes, why) in [
            ("@1\tclaude", "%9", "isn't running"),
            ("@1\t2\n@2\t2", "%9", "two windows"),
            ("@7\t2", "%9\n%10", "split"),
        ] {
            let (said, calls) = run(windows, panes);
            assert!(said.unwrap_err().contains(why));
            assert!(!calls.iter().any(|c| c.starts_with("kill")), "{calls:?}");
        }
    }

    /// Two Claude sessions in one folder: the chosen one's own pane is closed.
    #[test]
    fn an_orca_agent_is_closed_by_its_own_pane_and_never_a_guessed_one() {
        let pane = |n: u8, state: &str| {
            format!(
                r#"{{"agentType":"claude","paneKey":"tab-{n}:leaf-{n}","state":"{state}","hasLivePty":true,"orcaSessionId":"id-{n}"}}"#
            )
        };
        let terminal = |n: u8| {
            format!(
                r#"{{"agentIdentity":"claude","worktreePath":"/work/app","handle":"term_{n}","executionHostId":"local","tabId":"tab-{n}","leafId":"leaf-{n}"}}"#
            )
        };
        let ps = format!(
            r#"{{"ok":true,"result":{{"hostScope":{{"hostIds":["local"]}},"worktrees":[{{"hostId":"local","path":"/work/app","repo":"app","agents":[{},{}]}}]}}}}"#,
            pane(1, "waiting"),
            pane(2, "done")
        );
        let list = format!(
            r#"{{"ok":true,"result":{{"terminals":[{},{}]}}}}"#,
            terminal(1),
            terminal(2)
        );
        let config = Config {
            agent_dir: Some("/work/app".into()),
            ..Config::default()
        };
        let mut agent = Agent::new("orca-claude", "claude", "orca-claude").unwrap();
        agent.host = crate::mappings::Host::Orca;
        let calls = std::cell::RefCell::new(Vec::new());
        let mut orca = |args: &[String]| {
            calls.borrow_mut().push(args.join(" "));
            Ok(match args[1].as_str() {
                "ps" => ps.clone(),
                "list" => list.clone(),
                _ => r#"{"ok":true}"#.into(),
            })
        };
        let error = close_orca(&config, &agent, &mut orca).unwrap_err();
        assert!(error.to_string().contains("choose its session"), "{error}");
        assert!(!calls.borrow().iter().any(|c| c.contains("close")));
        agent.session = Some("id-2".into());
        close_orca(&config, &agent, &mut orca).unwrap();
        assert_eq!(
            calls.borrow().last().unwrap(),
            "terminal close --terminal term_2 --json"
        );
        // As 1 Live finds it: any folder without a project, and a worktree inside the project's.
        agent.session = None;
        let one = ps.replace(&pane(1, "waiting"), "").replace("[,", "[");
        let mut alone = |_: &[String]| Ok(one.clone());
        assert!(orca_live(&config, &agent, &mut alone).is_ok());
        for (folder, found) in [("/work", true), ("/elsewhere", false)] {
            let mut config = config.clone();
            config.projects = vec![crate::projects::Project::new("it", folder)];
            agent.project = Some("it".into());
            assert_eq!(orca_live(&config, &agent, &mut alone).is_ok(), found);
        }
        agent.project = None;
        // "When finished" reads the state now.
        let mut state = |session: &str| {
            agent.session = Some(session.into());
            may_close(state_now(&config, &agent, &mut orca, &|| false).unwrap())
        };
        assert!(state("id-2").is_ok());
        let asks = state("id-1").unwrap_err().to_string();
        assert!(asks.contains(NOT_FINISHED), "{asks}");
    }

    #[test]
    fn only_a_finished_agent_is_closed_when_finished() {
        use AgentState::*;
        for state in [
            NeedsInput,
            NeedsDecision,
            Thinking,
            Idle,
            NotRunning,
            StatusUnknown,
        ] {
            assert!(may_close(state).is_err(), "{state:?}");
        }
        assert!(may_close(Finished).is_ok());
    }
}
