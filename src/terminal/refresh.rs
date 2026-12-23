//! v9 ticket 128: what the session asks every [`STATUS_EVERY`] and must not wait for: the
//! focused window's title and app (one `gdbus` each) and the controller's link, driver,
//! battery and profile (`/sys` and its event device). Each is asked on a thread, one question
//! of a kind at a time; the tick after the answer applies it, so a focus change stays a
//! transition of the loop. The agents' states stay in the loop (0.5 ms, emulated: ticket 119).

use super::*;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// When a question counts as unanswered: then "can't tell". `windows_call` gives up at the
/// same age.
const NO_ANSWER: Duration = Duration::from_secs(2);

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

type Gdbus = Arc<dyn Fn(&[String]) -> Answer<String> + Send + Sync>;

#[derive(Default)]
pub(super) struct Refresh {
    title: Ask<String>,
    pub(super) app: Ask<Option<String>>,
    pub(super) link: Ask<Vec<String>>,
    /// Tests: the desktop asked instead of `gdbus`.
    #[cfg(test)]
    pub(super) desktop: Option<Gdbus>,
}
impl Refresh {
    /// Tests: no question is under way.
    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.title.under_way.is_none()
            && self.app.under_way.is_none()
            && self.link.under_way.is_none()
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
    /// Asks for the controller's details and the focused app; `tick` calls it every
    /// [`STATUS_EVERY`].
    pub(super) fn ask_refresh(&mut self) {
        // v7.8 ticket 09: the battery and profile change while it runs; read while shown.
        if self.last_xbox {
            self.ask_link();
        }
        if self.follow_apps && self.voice.is_none() {
            let gdbus = self.refresh.gdbus();
            self.refresh.app.ask(self.clock.now(), move || {
                crate::actions::focused_app(|argv| Ok(gdbus(argv)?)).map_err(|e| e.to_string())
            });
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
    /// The login service has no terminal, so there is no title to ask for; a script answers at once.
    fn ask_own_focus(&mut self) {
        #[cfg(test)]
        if self.script.is_some() {
            let title = self.focused_title();
            return self.own_title_heard(title);
        }
        let terminal = self.original.is_some();
        #[cfg(test)]
        let terminal = terminal || self.refresh.desktop.is_some();
        if !terminal {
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
        // While you dictate, focus moves on purpose: nothing follows it, then or afterwards.
        if self.voice.is_some() {
            self.refresh.title.forget();
            self.refresh.app.forget();
            // What is known stays good meanwhile: Answer mode turning over would end the dictation.
            self.refresh.app.known_at = self.refresh.app.known_at.map(|_| now);
            return Ok(());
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
