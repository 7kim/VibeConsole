//! v9 ticket 24: what Enter on an agent offers on 1 Live and in 3 Agents (ticket 173): go to it,
//! send it a saved prompt, close it when it has finished, or close it now after a one-second hold.

use super::*;
use crate::actions::{Action, Target};
use mappings::Ability;
use vibeconsole_core::closing::NOT_FINISHED;

const ASKS: &str = "it is asking you something; answer that first";
const HOLD: Duration = Duration::from_secs(1);
/// After a "when finished" close was refused or dropped, how long until it is tried again.
const AGAIN: Duration = Duration::from_secs(5);

/// What a row of an agent's menu does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AgentDo {
    GoTo,
    Send,
    WhenFinished,
    CloseNow,
    /// v9 ticket 183: T3 Code's own: settle its thread.
    Settle,
    // 3 Agents' own.
    Edit,
    Remove,
    Session,
    LastReply,
    NewThread,
    Screen,
    Back,
}
type Rows = Vec<(AgentDo, String)>;
/// 3 Agents' own rows for `agent`.
fn own_rows(agent: &mappings::Agent) -> Rows {
    let mut rows = vec![(AgentDo::Edit, "Edit"), (AgentDo::Remove, "Remove")];
    if agent.host.backend().workspaces {
        rows.push((AgentDo::Session, "Choose session"));
    }
    if agent.host == mappings::Host::T3 {
        rows.push((AgentDo::LastReply, "Read last reply"));
        rows.push((AgentDo::NewThread, "New thread at the next prompt"));
    }
    if rex::is(agent) {
        rows.push((AgentDo::Screen, "Read its screen"));
    }
    rows.push((AgentDo::Back, "Back"));
    (rows.into_iter())
        .map(|(what, label)| (what, label.to_owned()))
        .collect()
}
/// Which of 3 Agents' own rows is wanted for `agent` (None: a new one, only its form): picked on
/// the session's menu already ([`Terminal::agent_page`]), or asked here without a session.
pub(super) fn own_row(ui: &mut impl Ui, agent: Option<&mappings::Agent>) -> Result<AgentDo> {
    if let Some((name, picked)) = ui.agent_picked() {
        if agent.is_some_and(|agent| agent.name == name) {
            return Ok(picked);
        }
        let gone = format!("{name} was renamed or removed meanwhile; nothing changed.");
        choose(ui, &gone, &strings(&["Back"]))?;
        return Ok(AgentDo::Back);
    }
    let Some(agent) = agent else {
        return Ok(AgentDo::Edit);
    };
    // v9 ticket 19: what works with it, and what doesn't, with why.
    let title = format!("Agent {}\n{}", agent.name, agent.host.abilities());
    let (does, labels): (Vec<_>, Vec<_>) = own_rows(agent).into_iter().unzip();
    Ok(choose(ui, &title, &labels)?.map_or(AgentDo::Back, |row| does[row]))
}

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
    /// The four choices, then a page's `own` rows; which of those was picked, if one.
    pub(super) fn agent_buttons(&mut self, row: &AgentRow, own: Rows) -> Result<Option<AgentDo>> {
        // A dialog over the command list shows only with the list closed (as Problem rows).
        let at_menu = std::mem::replace(&mut self.at_menu, false);
        let done = self.agent_menu(row, own);
        self.at_menu = at_menu;
        done
    }
    /// Enter on `command`'s row of 3 Agents. True: the command itself runs, for a row that is no
    /// agent, or for one of the page's own rows (kept for [`own_row`]). The four choices are done
    /// here, not in the command: closing its screens would cancel what they just sent.
    pub(super) fn agent_page(&mut self, command: usize) -> bool {
        self.agent_picked = None; // one whose command failed before it ran
        let agent = (command.checked_sub(AGENT))
            .and_then(|index| self.pages.view.as_ref()?.agents.get(index))
            .cloned();
        let Some(agent) = agent else {
            return true;
        };
        // Just added or edited: the states known are still another agent's.
        let row = (self.agent_rows().into_iter())
            .find(|row| {
                (&row.name, &row.window, row.host) == (&agent.name, &agent.window, Some(agent.host))
            })
            .unwrap_or_else(|| AgentRow::unknown(&agent));
        match self.agent_buttons(&row, own_rows(&agent)) {
            Ok(picked) => self.agent_picked = picked.map(|what| (agent.name, what)),
            Err(error) => self.notice = error.to_string(),
        }
        self.agent_picked.is_some()
    }
    fn agent_menu(&mut self, row: &AgentRow, own: Rows) -> Result<Option<AgentDo>> {
        let name = &row.name;
        let Some(host) = row.host else {
            self.other_agent(row)?;
            return Ok(None);
        };
        let marked = self.agents.closing.contains_key(name);
        let send = match host.cannot(Ability::Send) {
            None if row.state.asks() => Some(ASKS),
            why => why,
        };
        let close = host.cannot(Ability::Close);
        let go_to = host.cannot(Ability::GoTo);
        let not_when = |state: AgentState| match state {
            _ if close.is_some() => close,
            AgentState::Finished => Some("it has finished; Close now ends it"),
            state if state.is_busy() || state.asks() => None,
            AgentState::StatusUnknown => None, // it may be working; the mark waits for its word
            _ => Some("it isn't working"),
        };
        let line = |label: &str, why: Option<&str>| match why {
            Some(why) => format!("{label} (unavailable: {why})"),
            None => label.to_owned(),
        };
        let when_row = match marked {
            true => "Keep it open (it closes when finished)".into(),
            false => line("Close when finished", not_when(row.state)),
        };
        let mut title = format!("{name} · {}", self.agents.state_text(name, row.state));
        if let Some(wrong) = self.what_is_wrong(name) {
            title = format!("{title}\n{wrong}");
        }
        if !own.is_empty() {
            title = format!("{title}\n{}", host.abilities());
        }
        let four = [
            (AgentDo::GoTo, line("Go to it", go_to)),
            (AgentDo::Send, line("Send a prompt", send)),
            (AgentDo::WhenFinished, when_row),
            (AgentDo::CloseNow, line("Close now", close)),
        ];
        // v9 ticket 183: a T3 Code agent's thread can be settled once its turn is over.
        // Finished means its turn is over, so Settle stays available.
        let settle = match row.state {
            state if state.asks() => Some("it is waiting for your answer in T3 Code"),
            AgentState::Thinking => Some("it is working; settle it once its turn is over"),
            _ if vibeconsole_core::t3::saved_thread(name).is_none() => {
                Some(vibeconsole_core::t3::NO_THREAD)
            }
            _ => None,
        };
        let settles =
            (host.backend().settles).then(|| (AgentDo::Settle, line("Settle its thread", settle)));
        let (does, rows): (Vec<_>, Vec<_>) = four.into_iter().chain(settles).chain(own).unzip();
        let unavailable = |what: &str, why: &str| format!("{name}: {what} is unavailable: {why}");
        let Some(picked) = question(self, &title, &rows)?.map(|row| does[row]) else {
            return Ok(None);
        };
        match picked {
            AgentDo::GoTo => match go_to {
                Some(why) => self.notice = unavailable("Go to it", why),
                None => (self.go_to_agent(row)).map_err(|e| format!("go to agent {name}: {e}"))?,
            },
            AgentDo::Send => match send {
                Some(why) => self.notice = unavailable("Send a prompt", why),
                None => self.send_saved_prompt(name)?,
            },
            AgentDo::WhenFinished if marked => {
                self.notice = match self.agents.closing.remove(name) {
                    Some(Closing::Sent) => format!("{name} is being closed already."),
                    Some(_) => format!("{name} stays open."),
                    None => format!("{name} was closed or stopped meanwhile."),
                };
            }
            AgentDo::WhenFinished => {
                self.refresh_agent_states(); // it may have finished while the menu was open
                let state = (self.agents.states.iter())
                    .find(|(agent, ..)| agent == name)
                    .map_or(row.state, |(.., state)| *state);
                self.notice = match not_when(state) {
                    Some(why) => unavailable("Close when finished", why),
                    None => {
                        self.agents.closing.insert(name.clone(), Closing::Waiting);
                        format!(
                            "{name} closes when it says it has finished, while VibeConsole is open. Enter on it undoes this."
                        )
                    }
                };
            }
            AgentDo::CloseNow => match close {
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
            AgentDo::Settle => match settle {
                Some(why) => self.notice = unavailable("Settle its thread", why),
                None => {
                    self.actions
                        .submit(
                            Action::SettleAgent {
                                agent: name.clone(),
                            },
                            None,
                        )
                        .map_err(|e| format!("settle {name}'s thread: {e}"))?;
                    self.agents.settling.insert(name.clone());
                    self.notice = format!("Settling {name}'s thread.");
                }
            },
            AgentDo::Back => {}
            own => return Ok(Some(own)),
        }
        Ok(None)
    }
    /// v9 ticket 192: the cause and fix `doctor --all` has for the agent. None: nothing to fix.
    fn what_is_wrong(&mut self, agent: &str) -> Option<String> {
        let config = mappings::read_config(&self.path).ok()?;
        let told = self.refresh.orca_told();
        // On a thread: a tmux that hangs must not hold up the pads.
        let tmux = Arc::new(self.refresh.tmux_status());
        let mut tmux = move |args: &[&str]| {
            let (sent, answer) = std::sync::mpsc::channel();
            let (tmux, args) = (tmux.clone(), strings(args));
            std::thread::spawn(move || {
                let args = args.iter().map(String::as_str).collect::<Vec<_>>();
                sent.send(tmux(&args).map_err(|e| e.to_string()))
            });
            let answer = answer.recv_timeout(Duration::from_secs(1));
            Ok(answer.map_err(|_| "tmux: no answer")??)
        };
        let (agents, lights) = (&mut self.agents, &self.lights);
        vibeconsole_core::why::now(agents, lights, &config, told, agent, &mut tmux)
    }
    /// One VibeConsole didn't start: only gone to, and only where that is sure to show it.
    fn other_agent(&mut self, row: &AgentRow) -> Result<()> {
        const NOT_OURS: &str = "VibeConsole didn't start this one";
        let Some(go) = &row.go else {
            self.notice = format!(
                "{NOT_OURS}: open it where it runs. To start and prompt agents from here: 3 Agents › Add agent"
            );
            return Ok(());
        };
        let title = format!("{} · {}\n{NOT_OURS}", row.name, row.state.label());
        if question(self, &title, &strings(&["Go to it", "Back"]))? == Some(0) {
            self.actions.submit(go.clone(), None)?;
            self.notice = format!("Opening {}.", row.name);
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
                Some(Key::Escape) => {
                    self.enter_hold.down = None; // the next hold starts from nothing
                    return Ok(false);
                }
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
    /// A pause cancelled the settles not answered yet. A focus change doesn't (`addressed`).
    pub(super) fn settles_dropped(&mut self) {
        let settling = std::mem::take(&mut self.agents.settling);
        if !settling.is_empty() {
            let names = settling.into_iter().collect::<Vec<_>>().join(", ");
            self.error =
                format!("Settling {names}'s thread was interrupted; it may still have run.");
        }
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

/// 3 Agents › tmux and Rex agents pop up.
pub(super) fn tmux_popup_menu(ui: &mut impl Ui, path: &Path) -> Result<()> {
    let mut config = mappings::load_config(path).map_err(stage(Stage::FileIo))?;
    let title = format!(
        "tmux and Rex agents pop up: {}\nOn: an agent that VibeConsole starts shows in a terminal, a tmux one on session vibe; so does a tmux agent you go to. Off: it stays in the background; tmux attach -t vibe, or Go to for Rex, shows it.",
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
