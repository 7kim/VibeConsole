//! v9 ticket 128: what the session asks every [`STATUS_EVERY`] and must not wait for: the
//! focused window's title and app (one `gdbus` each) and the controller's link, driver,
//! battery and profile (`/sys` and its event device); while answering a tmux agent, whether a
//! terminal shows session `vibe` (`tmux`, v9 ticket 135); of the busy and finished tmux agents, and those with an old report (v9 ticket 13),
//! whose window is gone and whose you look at (`agents`, v9 ticket 136); every [`LAYOUT_EVERY`], the keyboard
//! layout (`gsettings`). Each is asked on a thread, one question of a kind at a time; the tick
//! after the answer applies it (the next refresh, for `agents`), so a focus change stays a transition of the loop. Reading the agents' state files stays in the loop (0.5 ms, emulated: ticket 119).

use super::*;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use vibeconsole_core::passwords::Layout;

/// When a question counts as unanswered: then "can't tell". `windows_call` gives up at the
/// same age.
const NO_ANSWER: Duration = Duration::from_secs(2);
/// How often the layout is asked for: it seldom changes.
const LAYOUT_EVERY: Duration = Duration::from_secs(5);
/// How long tmux may stay silent before it confirms nobody.
const SILENT_FOR: Duration = Duration::from_secs(10);
/// How often tmux is asked about agents that aren't busy but whose report is old.
const QUIET_EVERY: Duration = Duration::from_secs(10);
/// Lists the terminals showing session `vibe`.
const TMUX_CLIENTS: [&str; 6] = [
    "tmux",
    "list-clients",
    "-t",
    "=vibe",
    "-F",
    "#{client_name}",
];

/// What a thread sends back: an error in words, since `Box<dyn Error>` can't cross threads.
pub(super) type Answer<A> = std::result::Result<A, String>;

/// One kind of question. The one under way keeps its place until its thread ends, so a
/// desktop that never answers holds one thread and one process.
pub(super) struct Ask<A> {
    under_way: Option<Question<A>>,
    /// When the last answer that counted was asked for.
    known_at: Option<Instant>,
}
struct Question<A> {
    answer: Receiver<Answer<A>>,
    asked: Instant,
    /// False: its answer changes nothing any more.
    wanted: bool,
    /// "No answer" was said.
    given_up: bool,
}
impl<A> Default for Ask<A> {
    fn default() -> Self {
        Self {
            under_way: None,
            known_at: None,
        }
    }
}
impl<A: Send + 'static> Ask<A> {
    /// Asks on a thread, unless the last question is still under way.
    fn ask(&mut self, now: Instant, question: impl FnOnce() -> Answer<A> + Send + 'static) {
        if self.under_way.is_some() {
            return;
        }
        let (sender, answer) = channel();
        // A thread that can't start drops the sender: heard as no answer.
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = sender.send(question());
            crate::wake::wake();
        });
        self.under_way = Some(Question {
            answer,
            asked: now,
            wanted: true,
            given_up: false,
        });
    }
    /// Whatever the question under way brings changes nothing.
    pub(super) fn forget(&mut self) {
        if let Some(question) = &mut self.under_way {
            question.wanted = false;
        }
    }
    /// Tests: whether an answer ever counted.
    #[cfg(test)]
    pub(super) fn known(&self) -> bool {
        self.known_at.is_some()
    }
    /// As [`Self::forget`]; its time to answer also begins again, so what is known now holds
    /// until then.
    pub(super) fn restart(&mut self, now: Instant) {
        if let Some(question) = &mut self.under_way {
            (question.wanted, question.given_up) = (false, false);
            question.asked = now;
        }
    }
    /// Whether the last answer is from more than two refreshes ago: the loop stood still, or
    /// the desktop is slow.
    pub(super) fn old(&self, now: Instant) -> bool {
        (self.known_at).is_some_and(|at| now.saturating_duration_since(at) > STATUS_EVERY * 2)
    }
    /// The answer, once. An error (`silent`: its words when nothing came) when it can't be told, also (once) when none came in
    /// [`NO_ANSWER`], a forgotten question's too; what still comes after that is dropped.
    fn heard(&mut self, now: Instant, silent: &str) -> Option<Answer<A>> {
        let question = self.under_way.as_mut()?;
        let late = now.saturating_duration_since(question.asked) >= NO_ANSWER;
        let answer = match question.answer.try_recv() {
            Err(TryRecvError::Empty) if late && !question.given_up => {
                (question.wanted, question.given_up) = (false, true);
                return Some(Err(silent.into()));
            }
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(silent.into()),
            Ok(answer) => answer,
        };
        let (wanted, asked) = (question.wanted, question.asked);
        self.under_way = None;
        // Late and still wanted: the loop itself stood still. What it says may be over; the
        // next question is due now.
        if !wanted || late && answer.is_ok() {
            return None;
        }
        self.known_at = Some(asked);
        Some(answer)
    }
}

/// Whether a terminal shows session `vibe`; an error, or no answer: no.
fn shown(clients: &Answer<String>) -> bool {
    (clients.as_ref()).is_ok_and(|clients| !clients.trim().is_empty())
}

type Gdbus = Arc<dyn Fn(&[String]) -> Answer<String> + Send + Sync>;

/// A tmux agent (name, window, state) and the report that state came from: an answer about it
/// counts only while both are what they were.
#[derive(Clone, PartialEq)]
struct TmuxAgent {
    agent: (String, String, AgentState),
    report: Option<(u64, std::time::SystemTime)>,
}
/// tmux's answer about the agents asked about, and those of them that go to idle.
struct Looked {
    asked: Vec<TmuxAgent>,
    clear: Vec<TmuxAgent>,
    /// v9 ticket 13: the agents whose window is there.
    there: Vec<String>,
}
/// What `tmux` says of `agents` (busy, finished, or with an old report): those whose window is gone, whose hooks
/// can never report again, and the finished one you look at. None of them when it can't say.
fn to_clear(
    agents: Vec<TmuxAgent>,
    mut tmux: impl FnMut(&[&str]) -> vibeconsole_core::Result<(bool, String)>,
) -> Looked {
    let states = agents.iter().map(|a| a.agent.clone()).collect::<Vec<_>>();
    let alive = (states.iter())
        .map(|(_, w, _)| (w.as_str(), crate::actions::window_alive_by(w, &mut tmux)))
        .collect::<BTreeMap<_, _>>();
    let mut clear = crate::status::vanished(&states, |w| alive[w]);
    if (states.iter()).any(|(_, _, state)| *state == AgentState::Finished) {
        let active = crate::status::tmux_active(&mut tmux);
        clear.extend(crate::status::attended(&states, active));
    }
    Looked {
        there: (states.iter())
            .filter(|(_, w, _)| alive[w.as_str()] == Some(true))
            .map(|(name, ..)| name.clone())
            .collect(),
        clear: (agents.iter())
            .filter(|a| clear.contains(&a.agent.0.as_str()))
            .cloned()
            .collect(),
        asked: agents,
    }
}

#[derive(Default)]
pub(super) struct Refresh {
    title: Ask<String>,
    pub(super) app: Ask<Option<String>>,
    pub(super) link: Ask<Vec<String>>,
    pub(super) tmux: Ask<String>,
    agents: Ask<Looked>,
    /// The agents tmux last answered about and left as they were; None when it gave no answer.
    looked: Option<Vec<TmuxAgent>>,
    /// v9 ticket 13: whether tmux confirmed each agent it was last asked about.
    pub(super) there: BTreeMap<String, bool>,
    /// Since when tmux hasn't answered: one slow answer changes nothing.
    silent_since: Option<Instant>,
    /// When agents that only have an old report were last asked about.
    quiet_asked: Option<Instant>,
    /// v9 ticket 129: the keyboard layout, None when it can't be told: what a sent key types
    /// back into this terminal (`keyboard_used`), so it is asked only while a key could.
    asked_layout: Ask<Layout>,
    layout_at: Option<Instant>,
    pub(super) layout: Option<Layout>,
    /// Tests: the desktop asked instead of `gdbus`, `gsettings` and `tmux`.
    #[cfg(test)]
    pub(super) desktop: Option<Gdbus>,
    /// Tests: what answers instead of `rex` and `herdr-core` (v9 ticket 164).
    #[cfg(test)]
    pub(super) commands: Option<vibeconsole_core::answer::Commands>,
}
impl Refresh {
    /// Whether tmux said `agent`'s window is there; None: it wasn't heard about it yet.
    pub(super) fn tmux_there(&self, agent: &str) -> Option<bool> {
        self.there.get(agent).copied()
    }
    /// Tests: no question is under way.
    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.title.under_way.is_none()
            && self.app.under_way.is_none()
            && self.link.under_way.is_none()
            && self.tmux.under_way.is_none()
            && self.agents.under_way.is_none()
            && self.asked_layout.under_way.is_none()
    }
    /// Tests: the answer about the tmux agents lies ready.
    #[cfg(test)]
    pub(super) fn agents_answered(&mut self) -> bool {
        let question = self.agents.under_way.as_mut().unwrap();
        let Ok(answer) = question.answer.try_recv() else {
            return false;
        };
        let (again, ready) = channel();
        again.send(answer).unwrap();
        question.answer = ready;
        true
    }
    /// What the program `argv` prints.
    fn output(&self, argv: &'static [&str]) -> impl FnOnce() -> Answer<String> + Send + 'static {
        #[cfg(test)]
        let desktop = self.desktop.clone();
        move || {
            #[cfg(test)]
            if let Some(desktop) = desktop {
                return desktop(&strings(argv));
            }
            crate::gamepad::run_program()(argv).map_err(|e| e.to_string())
        }
    }
    fn gdbus(&self) -> Gdbus {
        #[cfg(test)]
        if let Some(desktop) = &self.desktop {
            return desktop.clone();
        }
        Arc::new(|argv| crate::actions::gdbus_output(argv).map_err(|e| e.to_string()))
    }
}

impl Terminal {
    /// Asks for the controller's details, the answered tmux agent's terminal and the focused
    /// app; `tick` calls it every
    /// [`STATUS_EVERY`].
    pub(super) fn ask_refresh(&mut self) {
        // v7.8 ticket 09: the battery and profile change while it runs; read while shown.
        if self.last_xbox {
            self.ask_link();
        }
        self.ask_tmux();
        if self.follow_apps && self.voice.is_none() {
            let gdbus = self.refresh.gdbus();
            self.refresh.app.ask(self.clock.now(), move || {
                crate::actions::focused_app(|argv| Ok(gdbus(argv)?)).map_err(|e| e.to_string())
            });
        }
    }
    /// While answering a tmux agent: whether a terminal still (or now) shows it; a script
    /// answers at once.
    fn ask_tmux(&mut self) {
        let target = self.answer.as_ref().map(|a| &a.target);
        if self.voice.is_some() || !matches!(target, Some(AnswerTarget::Tmux { .. })) {
            return;
        }
        #[cfg(test)]
        if self.script.is_some() && self.refresh.desktop.is_none() {
            let clients = Host::run(self, &TMUX_CLIENTS).map_err(|e| e.to_string());
            return self.tmux_heard(clients);
        }
        let clients = self.refresh.output(&TMUX_CLIENTS);
        self.refresh.tmux.ask(self.clock.now(), clients);
    }
    /// v7.9 ticket 36: whether a tmux client shows session `vibe`, waited for: only as a target
    /// is chosen (and by scripts).
    pub(super) fn tmux_attached(&mut self) -> bool {
        let clients = Host::run(self, &TMUX_CLIENTS);
        shown(&clients.map_err(|e| e.to_string()))
    }
    /// Clears the tmux agents the last answer named, if they are still as they were asked
    /// about, then asks again while one is busy or finished, or (every [`QUIET_EVERY`]) has
    /// an old report only its window can confirm. Part of `refresh_agent_states`,
    /// whose states were read just now.
    pub(super) fn follow_tmux_agents(&mut self) {
        let now = self.clock.now();
        let old = |agent: &str| {
            crate::status::report_age(agent).is_some_and(|age| age >= self.agents.stale_after)
        };
        let mut agents = (self.agents.states.iter().zip(&self.agents.places))
            .filter(|((name, _, state), (host, _))| {
                host.backend().windows && (state.is_busy() || old(name))
            })
            .map(|(agent, _)| TmuxAgent {
                report: crate::status::report_mark(&agent.0),
                agent: agent.clone(),
            })
            .collect::<Vec<_>>();
        self.refresh
            .there
            .retain(|name, _| agents.iter().any(|a| a.agent.0 == *name));
        if let Some(answer) = self.refresh.agents.heard(now, "tmux: no answer") {
            let clear = (answer.as_ref()).map_or(&[][..], |looked| &looked.clear);
            self.to_idle(|a| clear.iter().any(|c| c.agent == *a && agents.contains(c)));
            match &answer {
                Ok(looked) => {
                    self.refresh.silent_since = None;
                    for asked in &looked.asked {
                        let name = &asked.agent.0;
                        let there = looked.there.contains(name);
                        self.refresh.there.insert(name.clone(), there);
                    }
                }
                Err(_) => _ = self.refresh.silent_since.get_or_insert(now),
            }
            self.refresh.looked = answer.ok().map(|mut looked| {
                (looked.asked).retain(|a| !(looked.clear.contains(a) && agents.contains(a)));
                looked.asked
            });
        }
        if (self.refresh.silent_since)
            .is_some_and(|at| now.saturating_duration_since(at) >= SILENT_FOR)
        {
            // It can't be asked: nothing confirms any of them.
            let names = agents.iter().map(|a| (a.agent.0.clone(), false));
            self.refresh.there = names.collect();
        }
        agents.retain(|a| self.agents.states.contains(&a.agent)); // not those just cleared
        // Each question starts tmux: an agent that does nothing is asked about less often.
        let quiet = |at: Instant| now.saturating_duration_since(at) >= QUIET_EVERY;
        if self.refresh.quiet_asked.is_none_or(quiet) {
            if self.refresh.agents.under_way.is_none() {
                self.refresh.quiet_asked = Some(now);
            }
        } else {
            agents.retain(|a| a.agent.2.is_busy());
        }
        if agents.is_empty() {
            return;
        }
        #[cfg(test)]
        let Some(desktop) = self.refresh.desktop.clone() else {
            return;
        };
        // One that finished since tmux last answered shows as thinking until the next answer:
        // you may be looking at it, and then nothing says it finished.
        if let Some(looked) = &self.refresh.looked {
            for shown in (self.agents.states.iter_mut())
                .filter(|a| a.2 == AgentState::Finished)
                .filter(|a| agents.iter().any(|b| b.agent == **a))
                .filter(|a| {
                    !looked
                        .iter()
                        .any(|b| (&b.agent.0, b.agent.2) == (&a.0, a.2))
                })
            {
                shown.2 = AgentState::Thinking;
            }
        }
        self.refresh.agents.ask(now, move || {
            #[cfg(test)]
            let tmux =
                |args: &[&str]| Ok((true, desktop(&strings(&[&["tmux"][..], args].concat()))?));
            #[cfg(not(test))]
            let tmux = crate::actions::tmux_status;
            Ok(to_clear(agents, tmux))
        });
    }
    /// `follow_answer` then makes the change a transition.
    fn tmux_heard(&mut self, clients: Answer<String>) {
        if let Some(AnswerTarget::Tmux { attached, .. }) =
            self.answer.as_mut().map(|a| &mut a.target)
        {
            *attached = shown(&clients);
        }
    }
    pub(super) fn ask_link(&mut self) {
        match self.gamepad.as_ref().and_then(|pad| pad.ask_details()) {
            Some(read) => self.refresh.link.ask(self.clock.now(), || Ok(read())),
            None => {
                self.refresh.link.forget();
                self.xbox_link.clear();
            }
        }
    }
    /// The layout, while this run's own terminal may be in front.
    fn follow_layout(&mut self, now: Instant) {
        let due = |at: Instant| now.saturating_duration_since(at) >= LAYOUT_EVERY;
        if self.asks_desktop()
            && self.terminal_focus.or(self.own_focus) != Some(false)
            && self.refresh.layout_at.is_none_or(due)
        {
            self.refresh.layout_at = Some(now);
            let sources = self.refresh.output(&passwords::LAYOUT);
            self.refresh.asked_layout.ask(now, move || {
                Layout::reported(sources().ok().as_deref()).map_err(|e| e.to_string())
            });
        }
        if let Some(layout) =
            (self.refresh.asked_layout).heard(now, "keyboard layout unavailable: no answer")
        {
            self.refresh.layout = layout.ok();
        }
    }
    /// Whether this run has a terminal whose place on the desktop matters.
    fn asks_desktop(&self) -> bool {
        #[cfg(test)]
        if self.refresh.desktop.is_some() {
            return true;
        }
        self.original.is_some()
    }
    /// The login service has no terminal, so there is no title to ask for; a script answers at once.
    fn ask_own_focus(&mut self) {
        #[cfg(test)]
        if self.script.is_some() {
            let title = self.focused_title();
            return self.own_title_heard(title);
        }
        if !self.asks_desktop() {
            return self.own_title_heard(None);
        }
        let gdbus = self.refresh.gdbus();
        self.refresh.title.ask(self.clock.now(), move || {
            crate::actions::focused_title(|argv| Ok(gdbus(argv)?)).map_err(|e| e.to_string())
        });
    }
    fn own_title_heard(&mut self, title: Option<String>) {
        if let Err(error) = self.follow_own_focus(title) {
            self.error = format!("own terminal focus: {error}");
        }
    }
    /// Each tick: asks for the focused title when due, then applies the answers that came.
    pub(super) fn hear_refresh(&mut self) -> Result<()> {
        let now = self.clock.now();
        if let Some(parts) = self
            .refresh
            .link
            .heard(now, "controller details unavailable: no answer")
        {
            self.xbox_link = link_text(&parts.unwrap_or_default());
        }
        self.follow_layout(now);
        // While you dictate, focus moves on purpose: nothing follows it, then or afterwards.
        if self.voice.is_some() {
            self.refresh.title.forget();
            self.refresh.app.forget();
            self.refresh.tmux.forget();
            // What is known stays good meanwhile; what was old already stays old.
            if !self.refresh.app.old(now) {
                self.refresh.app.known_at = self.refresh.app.known_at.map(|_| now);
            }
            return Ok(());
        }
        if let Some(clients) = self.refresh.tmux.heard(now, "tmux: no answer") {
            self.tmux_heard(clients);
        }
        // v7.7 ticket 208: every status interval (scripted sessions: on their test clock,
        // ticket 180).
        let ticked = self.now();
        if ticked.saturating_duration_since(self.own_focus_at) >= STATUS_EVERY {
            self.own_focus_at = ticked;
            self.ask_own_focus();
        }
        if let Some(title) = self
            .refresh
            .title
            .heard(now, "own terminal focus unavailable: no answer")
        {
            self.own_title_heard(title.ok());
        }
        if !self.follow_apps {
            self.refresh.app.forget();
        } else if let Some(app) = self
            .refresh
            .app
            .heard(now, "focused app unavailable: no answer")
            && let Ok(config) = self.config()
            && let Err(error) = self.follow_focus(&config, app)
        {
            self.pause(PauseCause::ProfileChangeFailed)?;
            self.error = format!("Profile change failed: {error}; paused");
        }
        Ok(())
    }
}
