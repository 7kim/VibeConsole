//! v9 ticket 164: answering an agent whose host is reached by its own command (Rex, herdr-core).
//! A thread of its own finds the agent's terminal, then takes the keys in the order they were
//! pressed: a call that hangs holds no press. Just before each key the host is asked whether that
//! terminal still holds the agent; when it doesn't, or that can't be told, nothing more is sent.
use crate::Result;
use crate::gamepad::Clock;
use crate::mappings::Host;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// A key not sent this long after its press is never sent: the question may be another one.
const LIMIT: Duration = Duration::from_secs(2);

/// One call of the host's command, each argument one argument, ended once the second one is true.
pub type Call = Arc<dyn Fn(&[String], &dyn Fn() -> bool) -> Result<String> + Send + Sync>;
/// How a host is asked.
#[derive(Clone)]
pub struct Commands {
    pub call: Call,
    /// Whether the program with this id is the agent of this window; None: it can't be read.
    pub ours: fn(u32, &str) -> Option<bool>,
}
impl Commands {
    pub fn of(host: Host) -> Self {
        Self {
            call: match crate::rex::is(host) {
                true => Arc::new(|args, stop| crate::rex::run(args, stop)),
                false => Arc::new(|args, stop| crate::herdr::run(args, stop)),
            },
            ours: crate::rex::ours,
        }
    }
}

/// `keys` as both hosts name it (each one recorded in `testdata/`); None: it can't be sent.
pub fn key(keys: &[String]) -> Option<String> {
    const NAMED: [&str; 14] = [
        "Up",
        "Down",
        "Left",
        "Right",
        "Enter",
        "Escape",
        "Tab",
        "Space",
        "Backspace",
        "Delete",
        "Home",
        "End",
        "PageUp",
        "PageDown",
    ];
    match keys {
        [key]
            if NAMED.contains(&key.as_str())
                || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric()) =>
        {
            Some(key.to_ascii_lowercase())
        }
        [shift, tab] if ["Shift", "RightShift"].contains(&shift.as_str()) && tab == "Tab" => {
            Some("shift+tab".into())
        }
        _ => None,
    }
}

struct Press {
    key: String,
    at: Instant,
    /// `Answer::dropped` when it was pressed.
    dropped: u64,
}
/// The agent being answered; dropped, nothing more is sent.
pub struct Answer {
    presses: mpsc::Sender<Press>,
    dropped: Arc<AtomicU64>,
    ended: mpsc::Receiver<String>,
    clock: Clock,
}
impl Answer {
    pub fn to(host: Host, window: String, commands: Commands, clock: Clock) -> Self {
        let (presses, pressed) = mpsc::channel();
        let (end, ended) = mpsc::channel();
        let dropped = Arc::new(AtomicU64::new(0));
        let (count, time) = (dropped.clone(), clock.clone());
        // A thread that can't start drops `end`: heard as ended.
        let _ = std::thread::Builder::new().spawn(move || {
            if let Err(why) = follow(host, &window, &commands, &time, &count, &pressed) {
                let _ = end.send(why.to_string());
                crate::system::wake::wake();
            }
        });
        Self {
            presses,
            dropped,
            ended,
            clock,
        }
    }
    /// Never waits. The key is one of [`key`]'s.
    pub fn press(&self, key: String) {
        let _ = self.presses.send(Press {
            key,
            at: self.clock.now(),
            dropped: self.dropped.load(Ordering::Acquire),
        });
    }
    /// A transition: what waits is never sent.
    pub fn drop_waiting(&self) {
        self.dropped.fetch_add(1, Ordering::AcqRel);
    }
    /// Why nothing more can be sent, once.
    pub fn ended(&self) -> Option<String> {
        match self.ended.try_recv() {
            Ok(why) => Some(why),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some("it can't be asked".into()),
        }
    }
}
/// Until the [`Answer`] is dropped; an error: why nothing more is sent.
fn follow(
    host: Host,
    window: &str,
    commands: &Commands,
    clock: &Clock,
    dropped: &Arc<AtomicU64>,
    pressed: &mpsc::Receiver<Press>,
) -> Result<()> {
    let Commands { call, ours } = commands;
    let left = || Arc::strong_count(dropped) == 1;
    let find = &mut |args: &[String]| call(args, &left);
    let at = match crate::rex::is(host) {
        true => crate::rex::answers_at(window, find, ours)?,
        false => crate::herdr::find(window, find)?,
    };
    for press in pressed {
        let over = || left() || dropped.load(Ordering::Acquire) != press.dropped;
        let late = || clock.now().saturating_duration_since(press.at) >= LIMIT;
        let stop = || over() || late();
        // Asked before each call, so also between the check and the key.
        let run = &mut |args: &[String]| match stop() {
            true => Err("cancelled".into()),
            false => call(args, &stop),
        };
        let sent = match crate::rex::is(host) {
            true => crate::rex::press(&at, window, &press.key, run, ours),
            false => crate::herdr::press(&at, window, &press.key, run),
        };
        match sent {
            Err(_) if over() => {}
            Err(_) if late() => {
                let (host, limit) = (host.text(), LIMIT.as_secs());
                return Err(format!("{host} didn't answer within {limit} s").into());
            }
            sent => sent?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Each key an answer button can hold is one both hosts really took, and what they'd change
    /// (Shift+Space comes out as a plain space) is refused.
    #[test]
    fn every_answer_key_was_recorded_on_both_hosts() {
        let key = |keys: &[&str]| super::key(&crate::actions::strings(keys));
        let recorded = |text: &str| {
            let said: serde_json::Value = serde_json::from_str(text).unwrap();
            said["keys"].as_object().unwrap().clone()
        };
        let rex = recorded(include_str!("../../testdata/rex-agent.json"));
        let herdr = recorded(include_str!("../../testdata/herdr-agent.json"));
        let named = [
            ("Up", "\x1b[A"),
            ("Down", "\x1b[B"),
            ("Right", "\x1b[C"),
            ("Left", "\x1b[D"),
            ("Enter", "\r"),
            ("Escape", "\x1b"),
            ("Tab", "\t"),
            ("Space", " "),
            ("Backspace", "\x7f"),
            ("Delete", "\x1b[3~"),
            ("Home", "\x1b[H"),
            ("End", "\x1b[F"),
            ("PageUp", "\x1b[5~"),
            ("PageDown", "\x1b[6~"),
        ];
        let mut all = named
            .map(|(k, typed)| (vec![k.to_owned()], typed.to_owned()))
            .to_vec();
        for c in ('A'..='Z').chain('0'..='9') {
            all.push((vec![c.into()], c.to_ascii_lowercase().into()));
        }
        all.push((vec!["Shift".into(), "Tab".into()], "\x1b[Z".into()));
        for (keys, typed) in &all {
            let name = super::key(keys).unwrap_or_else(|| panic!("{keys:?}"));
            assert_eq!(rex[&name], *typed, "{name}");
            assert_eq!(herdr[&name], *typed, "{name}");
        }
        assert_eq!((rex.len(), herdr.len()), (all.len(), all.len()));
        for keys in [
            &["Shift", "Space"][..],
            &["Shift", "A"],
            &["Ctrl", "C"],
            &["F1"],
            &["Slash"],
            &["Shift"],
            &["é"],
            &[],
        ] {
            assert_eq!(key(keys), None, "{keys:?}");
        }
    }
}
