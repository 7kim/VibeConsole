//! v9 ticket 207: when VibeConsole may touch a Razer keyboard's lights. One that has just
//! connected, or that keeps dropping off USB, is left alone for a while.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a keyboard is connected before its lights are touched. A drop after that doubles
/// it; one during the wait starts it again.
/// ponytail: fixed, from one BlackWidow that failed about 2 s after connecting; a setting if
/// another keyboard needs longer.
const FIRST: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(300);
/// This long without a drop, the next one waits as the first did.
const CALM: Duration = Duration::from_secs(600);

/// The keyboards OpenRazer's driver has now, and since when.
#[derive(Default)]
pub struct Settle {
    boards: BTreeSet<String>,
    /// When `boards` last changed; None: no keyboard seen yet, nothing to wait for.
    since: Option<Instant>,
    drops: u32,
}
impl Settle {
    /// Reads the driver's folder (never the keyboard). True: a keyboard came or went.
    pub fn look(&mut self, driver: &Path, now: Instant) -> bool {
        // A device is a link named bus:vendor:product.instance; a reconnect gets a new one.
        let boards = std::fs::read_dir(driver)
            .map(|entries| {
                (entries.flatten())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.contains(':'))
                    .collect()
            })
            .unwrap_or_default();
        if boards == self.boards {
            return false;
        }
        // The parts of one keyboard go one after another: one drop, counted once it had settled.
        if self.ready(now) && !self.boards.is_subset(&boards) {
            if self
                .since
                .is_some_and(|at| now.saturating_duration_since(at) > self.wait() + CALM)
            {
                self.drops = 0;
            }
            self.drops += 1;
        }
        self.boards = boards;
        self.since = Some(now);
        true
    }
    pub fn ready(&self, now: Instant) -> bool {
        (self.since).is_none_or(|at| now.saturating_duration_since(at) >= self.wait())
    }
    fn wait(&self) -> Duration {
        (FIRST * 2u32.pow(self.drops.min(6))).min(LONGEST)
    }
    /// What to say of a keyboard that is back after a drop.
    pub fn notice(&self) -> Option<String> {
        (self.drops > 0 && !self.boards.is_empty()).then(|| {
            format!(
                "The Razer keyboard dropped off USB and is back; its lights follow in {} s.",
                self.wait().as_secs()
            )
        })
    }
}
