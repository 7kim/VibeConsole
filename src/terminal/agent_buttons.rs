//! v9 ticket 24: what Enter on an agent offers on 1 Live: go to it, send it a saved prompt, close
//! it when it has finished, or close it now after a one-second hold.

use super::*;
use crate::actions::{Action, Target};
use mappings::Ability;
use vibeconsole_core::closing::NOT_FINISHED;

const ASKS: &str = "it is asking you something; answer that first";
const HOLD: Duration = Duration::from_secs(1);
/// After a "when finished" close was refused or dropped, how long until it is tried again.
const AGAIN: Duration = Duration::from_secs(5);

/// A held Enter (its key repeats) or Ⓐ.
#[derive(Default)]
pub(super) struct EnterHold {
    /// Since when, and its last repeat; the controller's button has none.
    down: Option<(Instant, Option<Instant>)>,
    /// A transition (pause, clear, a controller gone) came since the page opened.
    cancelled: bool,
}
impl EnterHold {
    pub(super) fn pad(&mut self, now: Option<Instant>) {
        self.down = now.map(|now| (now, None));
    }
    pub(super) fn cancel(&mut self) {
        *self = Self {
            down: None,
            cancelled: true,
        };
    }
    fn repeat(&mut self, now: Instant) {
        let since = match self.down {
            Some((since, Some(last))) if now.saturating_duration_since(last) < HELD_REPEAT => since,
            _ => now,
        };
        self.down = Some((since, Some(now)));
    }
    fn done(&self, now: Instant) -> bool {
        self.down.is_some_and(|(since, last)| {
            last.unwrap_or(now).saturating_duration_since(since) >= HOLD
        })
    }
}

impl Terminal {
    pub(super) fn agent_buttons(&mut self, row: &AgentRow) -> Result<()> {
        // A dialog over the command list shows only with the list closed (as Problem rows).
        let at_menu = std::mem::replace(&mut self.at_menu, false);
        let done = self.agent_menu(row);
        self.at_menu = at_menu;
        done
    }
    fn agent_menu(&mut self, row: &AgentRow) -> Result<()> {
        let name = &row.name;
        let Some(host) = row.host else {
            return self.go_to_agent(row); // says why it can't
        };
        let marked = self.agents.closing.contains_key(name);
        let send = match host.cannot(Ability::Send) {
            None if row.state.asks() => Some(ASKS),
            why => why,
        };
        let close = host.cannot(Ability::Close);
        let when = match row.state {
            _ if close.is_some() => close,
            AgentState::Finished => Some("it has finished; Close now ends it"),
            state if state.is_busy() || state.asks() => None,
            _ => Some("it isn't working"),
        };
        let line = |label: &str, why: Option<&str>| match why {
            Some(why) => format!("{label} (unavailable: {why})"),
            None => label.to_owned(),
        };
        let rows = [
            "Go to it".to_owned(),
            line("Send a prompt", send),
            match marked {
                true => "Keep it open (it closes when finished)".into(),
                false => line("Close when finished", when),
            },
            line("Close now", close),
        ];
        let title = format!("{name} · {}", self.agents.state_text(name, row.state));
        let unavailable = |what: &str, why: &str| format!("{name}: {what} is unavailable: {why}");
        match question(self, &title, &rows)? {
            Some(0) => {
                return self
                    .go_to_agent(row)
                    .map_err(|e| format!("go to agent {name}: {e}").into());
            }
            Some(1) => match send {
                Some(why) => self.notice = unavailable("Send a prompt", why),
                None => return self.send_saved_prompt(name),
            },
            Some(2) if marked => {
                self.notice = match self.agents.closing.remove(name) {
                    Some(Closing::Sent) => format!("{name} is being closed already."),
                    Some(_) => format!("{name} stays open."),
                    None => format!("{name} was closed or stopped meanwhile."),
                };
            }
            Some(2) => {
                self.notice = match when {
                    Some(why) => unavailable("Close when finished", why),
                    None => {
                        self.agents.closing.insert(name.clone(), Closing::Waiting);
                        format!(
                            "{name} closes when it says it has finished, while VibeConsole is open. Enter on it undoes this."
                        )
                    }
                };
            }
            Some(_) => match close {
                Some(why) => self.notice = unavailable("Close now", why),
                None if self.held_to_close(name)? => {
                    self.actions.submit(
                        Action::CloseAgent {
                            agent: name.clone(),
                            finished: false,
                        },
                        None,
                    )?;
                    self.agents.closing_now.insert(name.clone());
                    self.notice = format!("Closing {name}.");
                }
                None => self.notice = format!("{name} not closed."),
            },
            None => {}
        }
        Ok(())
    }
    fn send_saved_prompt(&mut self, name: &str) -> Result<()> {
        let files = prompt_files(&crate::actions::prompts_dir_for(&self.path)?)?;
        if files.is_empty() {
            self.notice = "No saved prompt yet: 4 Prompts › New prompt".into();
            return Ok(());
        }
        let Some(at) = choose(self, &format!("Send {name} · Enter sends it now"), &files)? else {
            return Ok(());
        };
        self.refresh_agent_states(); // it may have asked something while the list was open
        if (self.agents.states.iter()).any(|(agent, _, state)| agent == name && state.asks()) {
            self.notice = format!("{} not sent to {name}: {ASKS}", files[at]);
            return Ok(());
        }
        let prompt = Action::Prompt {
            file: files[at].clone(),
            target: Target::Agent(name.into()),
            enter: true,
        };
        (self.actions.submit(prompt, None)).map_err(|e| format!("send prompt to {name}: {e}"))?;
        self.clear_finished(&[name.to_owned()]);
        self.notice = format!("Sending {} to {name}.", files[at]);
        Ok(())
    }
    /// Whether Enter or Ⓐ was held one second. Esc leaves; a transition cancels.
    fn held_to_close(&mut self, name: &str) -> Result<bool> {
        self.enter_hold.cancelled = false;
        loop {
            self.draw(&format!(
                "Close {name}? What it is doing ends.\n\nHold Enter (or Ⓐ) for one second to close it. Let go, and nothing is closed.\nEsc: back"
            ))?;
            let key = self.key()?;
            let now = self.now();
            if self.enter_hold.cancelled {
                return Ok(false);
            }
            match key {
                Some(Key::Escape) => return Ok(false),
                Some(Key::Enter) if !self.pad_key => self.enter_hold.repeat(now),
                Some(Key::Enter) | None => {}
                Some(_) => self.enter_hold.down = None,
            }
            if self.enter_hold.done(now) {
                self.enter_hold.down = None;
                self.held_enter = Some(Instant::now()); // its further repeats press nothing
                return Ok(true);
            }
        }
    }

    /// Closes the marked agents that say they have finished; part of `refresh_agent_states`.
    pub(super) fn close_finished(&mut self) {
        let now = Instant::now();
        for (name, closing) in self.agents.closing.clone() {
            let place = (self.agents.states.iter().zip(&self.agents.places))
                .find(|((agent, ..), _)| *agent == name)
                .map(|((.., state), (host, _))| (*state, *host));
            let state = match place {
                // The screen hides that a tmux agent finished until tmux says you aren't
                // looking at it (`follow_tmux_agents`): its own report counts here.
                Some((_, host)) if host.backend().windows => crate::status::read(&name),
                Some((state, _)) => state,
                None => {
                    self.agents.closing.remove(&name);
                    continue;
                }
            };
            match closing {
                Closing::Sent => continue,
                Closing::Again(at) if now < at => continue,
                _ => {}
            }
            // Its last report outlives a crash or a window closed by hand.
            let windows = place.is_some_and(|(_, host)| host.backend().windows);
            if windows && self.refresh.tmux_there(&name) == Some(false) {
                self.agents.closing.remove(&name);
                self.notice = format!("{name} has ended.");
                continue;
            }
            if state == AgentState::Finished {
                let close = Action::CloseAgent {
                    agent: name.clone(),
                    finished: true,
                };
                let next = match self.actions.submit(close, None) {
                    Ok(()) => Closing::Sent,
                    Err(_) => Closing::Again(now + AGAIN),
                };
                self.agents.closing.insert(name, next);
            } else if !state.is_busy() && !state.asks() && state != AgentState::StatusUnknown {
                self.agents.closing.remove(&name);
                self.notice = match state {
                    AgentState::Idle => {
                        format!("{name} stopped without saying it finished; left open.")
                    }
                    _ => format!("{name} has ended."),
                };
            }
        }
    }
    /// What the worker said of a close; true: the agent isn't finished after all, and waits on.
    pub(super) fn closed(&mut self, agent: &str, finished: bool, ok: bool, notice: &str) -> bool {
        if !finished {
            self.agents.closing_now.remove(agent);
        }
        if finished && !ok && notice.contains(NOT_FINISHED) {
            if let Some(closing) = self.agents.closing.get_mut(agent) {
                *closing = Closing::Again(Instant::now() + AGAIN);
            }
            return true;
        }
        if finished || ok {
            self.agents.closing.remove(agent);
        }
        false
    }
    /// Queued closes were dropped: the "when finished" ones are tried again, the others said.
    pub(super) fn closes_dropped(&mut self) {
        let now = std::mem::take(&mut self.agents.closing_now);
        if !now.is_empty() {
            let names = now.into_iter().collect::<Vec<_>>().join(", ");
            self.error = format!("Closing {names} was interrupted; it may still run.");
        }
        for closing in self.agents.closing.values_mut() {
            if *closing == Closing::Sent {
                *closing = Closing::Again(Instant::now() + AGAIN);
            }
        }
    }
}

/// 3 Agents › tmux agents pop up.
pub(super) fn tmux_popup_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let title = format!(
        "tmux agents pop up: {}\nOn: a tmux agent that VibeConsole starts, or that you go to, shows in a terminal on session vibe. Off: it stays in the background; tmux attach -t vibe shows it.",
        popup_text(&config)
    );
    config.tmux_popup = match choose(ui, &title, &strings(&["On", "Off", "Back"]))? {
        Some(0) => true,
        Some(1) => false,
        _ => return Ok(()),
    };
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
/// v7.9 ticket 36: 3 Agents › My tmux agents are shown in: the app whose window shows tmux
/// session `vibe`. Answer mode's A accepts with a tap only while it's focused; VibeConsole
/// can't tell otherwise, so without one A needs the one-second hold.
pub(super) fn tmux_app_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let now = config.tmux_app.as_deref().unwrap_or("not set").to_owned();
    let title = format!(
        "My tmux agents are shown in: {now}\nThe app (a terminal) whose window shows tmux session vibe. While answering an agent, A accepts with a tap only while this app is focused; otherwise A needs a one-second hold."
    );
    let rows = strings(&["Choose the app", "Clear", "Back"]);
    config.tmux_app = match choose(ui, &title, &rows)? {
        Some(0) => match pick_app(ui)? {
            Some(id) => Some(id),
            None => return Ok(()),
        },
        Some(1) => None,
        _ => return Ok(()),
    };
    mappings::save_config(path, &config).map_err(stage(Stage::FileIo))
}
