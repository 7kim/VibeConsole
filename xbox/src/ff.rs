//! Game rumble on the virtual controller: Linux force feedback play count and `replay.delay`,
//! as the kernel's ff-memless does for xpad. The 8 ms serve loop advances this scheduler.
use crate::triggers::Motors;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// One uploaded `FF_RUMBLE` effect.
#[derive(Clone, Copy, Debug)]
struct Effect {
    strong: u16,
    weak: u16,
    length: Duration,
    delay: Duration,
}

/// A play in progress: remaining count and when this repetition starts and ends.
#[derive(Clone, Copy, Debug)]
struct Play {
    left: i32,
    play_at: Instant,
    stop_at: Instant,
    on: bool,
}

/// Uploaded game effects and the ones a play event started.
#[derive(Debug, Default)]
pub struct Games {
    uploaded: HashMap<i16, Effect>,
    playing: HashMap<i16, Play>,
    /// Last magnitudes written to [`Motors`], so a stop after erase still reaches it.
    sent: HashMap<i16, (u16, u16)>,
}

impl Games {
    /// Stores (or replaces) an uploaded rumble. Kernel ff-memless restarts a started effect
    /// from `replay.delay` with the new parameters.
    pub fn upload(
        &mut self,
        id: i16,
        strong: u16,
        weak: u16,
        length: Duration,
        delay: Duration,
        now: Instant,
    ) {
        self.uploaded.insert(
            id,
            Effect {
                strong,
                weak,
                length,
                delay,
            },
        );
        if let Some(play) = self.playing.get_mut(&id) {
            play.on = false;
            play.play_at = now + delay;
            play.stop_at = play.play_at + length;
        }
    }

    /// Removes the effect. A play or a delayed start is cancelled, as `EVIOCRMFF` does.
    pub fn erase(&mut self, id: i16) {
        self.uploaded.remove(&id);
        self.playing.remove(&id);
    }

    /// `EV_FF` playback: `value` is the play count, 0 stops. Unknown ids are ignored.
    pub fn playback(&mut self, id: i16, value: i32, now: Instant) {
        let Some(effect) = self.uploaded.get(&id).copied() else {
            return;
        };
        if value > 0 {
            let play_at = now + effect.delay;
            self.playing.insert(
                id,
                Play {
                    left: value,
                    play_at,
                    stop_at: play_at + effect.length,
                    on: false,
                },
            );
        } else {
            self.playing.remove(&id);
        }
    }

    /// Advances every started effect to `now` and writes what should play into `motors`.
    /// Whether the combined rumble changed.
    pub fn apply(&mut self, motors: &mut Motors, now: Instant) -> bool {
        let before = motors.rumble();
        let ids: Vec<i16> = self.uploaded.keys().copied().collect();
        for id in ids {
            self.advance(id, now);
            let (strong, weak) = self.output(id);
            motors.game(id, strong, weak, None);
            if (strong, weak) == (0, 0) {
                self.sent.remove(&id);
            } else {
                self.sent.insert(id, (strong, weak));
            }
        }
        let stale: Vec<i16> = self
            .sent
            .keys()
            .copied()
            .filter(|id| !self.uploaded.contains_key(id))
            .collect();
        for id in stale {
            motors.game(id, 0, 0, None);
            self.sent.remove(&id);
        }
        motors.rumble() != before
    }

    fn advance(&mut self, id: i16, now: Instant) {
        let Some(effect) = self.uploaded.get(&id).copied() else {
            return;
        };
        loop {
            let Some(play) = self.playing.get_mut(&id) else {
                return;
            };
            if now < play.play_at {
                play.on = false;
                return;
            }
            // Length 0 never expires: it plays until stop or erase.
            if !effect.length.is_zero() && now >= play.stop_at {
                play.on = false;
                play.left -= 1;
                if play.left <= 0 {
                    self.playing.remove(&id);
                    return;
                }
                // ff-memless waits replay.delay before every repetition, not only the first.
                play.play_at = play.stop_at + effect.delay;
                play.stop_at = play.play_at + effect.length;
                continue;
            }
            play.on = true;
            return;
        }
    }

    fn output(&self, id: i16) -> (u16, u16) {
        let Some(effect) = self.uploaded.get(&id) else {
            return (0, 0);
        };
        match self.playing.get(&id) {
            Some(play) if play.on => (effect.strong, effect.weak),
            _ => (0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gip;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn sent(motors: &Motors) -> [u8; 7] {
        let bytes = gip::motors(9, motors.rumble());
        assert_eq!(bytes[..6], [0x09, 0x00, 9, 0x09, 0x00, 0x0F]);
        bytes[6..].try_into().unwrap()
    }

    fn rumbling(motors: &Motors) -> bool {
        sent(motors) != [0; 7]
    }

    /// Kernel ff-memless: delay 500 ms, length 200 ms, count 3 rumbles at 500–700, 1200–1400
    /// and 1900–2100 ms.
    #[test]
    fn delay_is_waited_before_every_repetition() {
        let start = Instant::now();
        let at = |n| start + ms(n);
        let mut games = Games::default();
        let mut motors = Motors::default();
        games.upload(1, u16::MAX, 0, ms(200), ms(500), start);
        games.playback(1, 3, start);
        games.apply(&mut motors, start);
        assert!(!rumbling(&motors), "silent during the first delay");
        games.apply(&mut motors, at(499));
        assert!(!rumbling(&motors));
        games.apply(&mut motors, at(500));
        assert!(rumbling(&motors), "first rumble starts after 500 ms");
        games.apply(&mut motors, at(699));
        assert!(rumbling(&motors));
        games.apply(&mut motors, at(700));
        assert!(!rumbling(&motors), "gap after the first 200 ms");
        games.apply(&mut motors, at(1199));
        assert!(!rumbling(&motors));
        games.apply(&mut motors, at(1200));
        assert!(rumbling(&motors), "second rumble after another 500 ms");
        games.apply(&mut motors, at(1400));
        assert!(!rumbling(&motors));
        games.apply(&mut motors, at(1900));
        assert!(rumbling(&motors), "third rumble");
        games.apply(&mut motors, at(2099));
        assert!(rumbling(&motors));
        games.apply(&mut motors, at(2100));
        assert!(!rumbling(&motors), "stops after the third play");
        games.apply(&mut motors, at(3000));
        assert!(!rumbling(&motors));
    }

    #[test]
    fn play_count_repeats_when_delay_is_zero() {
        let start = Instant::now();
        let at = |n| start + ms(n);
        let mut games = Games::default();
        let mut motors = Motors::default();
        games.upload(1, u16::MAX, 0, ms(200), Duration::ZERO, start);
        games.playback(1, 3, start);
        games.apply(&mut motors, start);
        assert!(rumbling(&motors));
        games.apply(&mut motors, at(599));
        assert!(rumbling(&motors), "three 200 ms plays back to back");
        games.apply(&mut motors, at(600));
        assert!(!rumbling(&motors));
    }

    #[test]
    fn stop_cancels_a_delayed_or_repeating_play() {
        let start = Instant::now();
        let at = |n| start + ms(n);
        let mut games = Games::default();
        let mut motors = Motors::default();
        games.upload(1, u16::MAX, 0, ms(200), ms(500), start);
        games.playback(1, 3, start);
        games.apply(&mut motors, at(100));
        games.playback(1, 0, at(100));
        games.apply(&mut motors, at(100));
        games.apply(&mut motors, at(500));
        assert!(!rumbling(&motors), "stop during the delay never starts");
        games.playback(1, 3, at(500));
        games.apply(&mut motors, at(1000));
        assert!(rumbling(&motors));
        games.playback(1, 0, at(1050));
        games.apply(&mut motors, at(1050));
        assert!(!rumbling(&motors), "stop during a rumble");
        games.apply(&mut motors, at(1700));
        assert!(!rumbling(&motors), "remaining repeats stay cancelled");
    }

    #[test]
    fn erase_cancels_a_delayed_or_repeating_play() {
        let start = Instant::now();
        let at = |n| start + ms(n);
        let mut games = Games::default();
        let mut motors = Motors::default();
        games.upload(1, u16::MAX, 0, ms(200), ms(500), start);
        games.playback(1, 3, start);
        games.erase(1);
        games.apply(&mut motors, at(500));
        assert!(!rumbling(&motors), "erase during the delay never starts");
        games.upload(1, u16::MAX, 0, ms(200), ms(500), at(500));
        games.playback(1, 3, at(500));
        games.apply(&mut motors, at(1000));
        assert!(rumbling(&motors));
        games.erase(1);
        games.apply(&mut motors, at(1000));
        assert!(!rumbling(&motors), "erase during a rumble");
        games.apply(&mut motors, at(1700));
        assert!(!rumbling(&motors));
    }

    #[test]
    fn a_zero_length_effect_plays_until_stopped() {
        let start = Instant::now();
        let at = |n| start + ms(n);
        let mut games = Games::default();
        let mut motors = Motors::default();
        games.upload(1, 0x8000, 0x8000, Duration::ZERO, ms(500), start);
        games.playback(1, 3, start);
        games.apply(&mut motors, at(499));
        assert!(!rumbling(&motors), "delay still applies");
        games.apply(&mut motors, at(500));
        assert!(rumbling(&motors));
        games.apply(&mut motors, at(10_000));
        assert!(rumbling(&motors), "length 0 plays until stopped");
        games.playback(1, 0, at(10_000));
        games.apply(&mut motors, at(10_000));
        assert!(!rumbling(&motors));
    }

    #[test]
    fn a_zero_length_effect_without_delay_starts_at_once() {
        let start = Instant::now();
        let mut games = Games::default();
        let mut motors = Motors::default();
        games.upload(1, u16::MAX, 0, Duration::ZERO, Duration::ZERO, start);
        games.playback(1, 1, start);
        games.apply(&mut motors, start);
        assert!(rumbling(&motors));
        games.erase(1);
        games.apply(&mut motors, start);
        assert!(!rumbling(&motors));
    }
}
