//! v9 ticket 68: the trigger motors, which Linux's force feedback can't ask for. VibeConsole
//! asks for a pulse on a local socket; it plays beside a game's own rumble and never changes it.
use crate::{gip, pad};
use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where the driver listens while it holds a controller. /run is root's, so no other user can
/// put a socket here first.
pub const SOCKET: &str = "/run/vibeconsole-xbox.sock";

/// Where this driver listens, and who may ask: by hand, root's [`SOCKET`] and the group of the
/// user who ran sudo. v9 ticket 70, as the service: `sock` in its own runtime folder, and every
/// local user, as it starts before anyone logs in. All they can ask for is a [`Pulse`].
pub fn place(runtime: Option<PathBuf>, sudo_group: Option<u32>) -> (PathBuf, Option<u32>, u32) {
    match runtime {
        Some(dir) => (dir.join("sock"), None, 0o666),
        None if sudo_group.is_some() => (SOCKET.into(), sudo_group, 0o660),
        None => (SOCKET.into(), None, 0o600),
    }
}

/// The longest pulse: VibeConsole's longest rumble (2000 ms) as a long pattern (three times it).
const LONGEST_MS: u16 = 6000;

/// Both triggers at `percent` for `length`; 0 of either stops them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pulse {
    pub percent: u8,
    pub length: Duration,
}

/// One datagram, `triggers <percent 0-100> <ms 0-6000>`; None for anything else.
pub fn parse(datagram: &[u8]) -> Option<Pulse> {
    let mut words = std::str::from_utf8(datagram).ok()?.split(' ');
    let (Some("triggers"), Some(percent), Some(ms), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return None;
    };
    let (percent, ms): (u8, u16) = (percent.parse().ok()?, ms.parse().ok()?);
    (percent <= 100 && ms <= LONGEST_MS).then(|| Pulse {
        percent,
        length: Duration::from_millis(u64::from(ms)),
    })
}

/// The socket, removed when dropped.
pub struct Requests {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Requests {
    /// Listens at `path` with this `mode`, its group changed to `group` if given ([`place`]).
    pub fn listen(path: &Path, group: Option<u32>, mode: u32) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {} // gone, or left by a driver that was killed
        }
        let requests = Self {
            socket: UnixDatagram::bind(path)?,
            path: path.into(),
        };
        requests.socket.set_nonblocking(true)?;
        if group.is_some() {
            std::os::unix::fs::chown(path, None, group)?;
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        Ok(requests)
    }

    /// The newest valid request waiting, if any. Reads a few at a time, so a flood can't hold up
    /// the controller.
    pub fn newest(&self) -> Option<Pulse> {
        let mut newest = None;
        for _ in 0..16 {
            // Longer than any request: a cut-off datagram never parses.
            let mut buffer = [0; 64];
            let Ok(n) = self.socket.recv(&mut buffer) else {
                break;
            };
            newest = parse(&buffer[..n]).or(newest);
        }
        newest
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the four motors should be doing: a game's rumble and a trigger pulse, each with its own
/// end. GIP's Direct Motor sets all four at once, so each change sends both.
#[derive(Debug, Default)]
pub struct Motors {
    /// Each playing effect's (strong, weak) and end, by its id: a game's and VibeConsole's own.
    games: std::collections::BTreeMap<i16, (u16, u16, Option<Instant>)>,
    triggers: u8,
    triggers_end: Option<Instant>,
}

impl Motors {
    /// A game's rumble `effect` (strong, weak; both 0 stop it), until `ends`; None plays until
    /// the game stops it. Whether that changes what plays.
    pub fn game(&mut self, effect: i16, strong: u16, weak: u16, ends: Option<Instant>) -> bool {
        if (strong, weak) == (0, 0) {
            return self.games.remove(&effect).is_some();
        }
        self.games.insert(effect, (strong, weak, ends));
        true
    }
    pub fn pulse(&mut self, pulse: Pulse, now: Instant) {
        (self.triggers, self.triggers_end) = (pulse.percent, Some(now + pulse.length));
    }
    /// Ends what is over by `now`; whether anything ended, so the motors need a new message.
    pub fn expire(&mut self, now: Instant) -> bool {
        let over = |ends: Option<Instant>| ends.is_some_and(|end| now >= end);
        let playing = self.games.len();
        self.games.retain(|_, (_, _, ends)| !over(*ends));
        let (game, triggers) = (self.games.len() < playing, over(self.triggers_end));
        if triggers {
            (self.triggers, self.triggers_end) = (0, None);
        }
        game || triggers
    }
    pub fn rumble(&self) -> gip::Rumble {
        // Added up, at most full, as the kernel's ff-memless does for other drivers.
        let (strong, weak) = self.games.values().fold((0u16, 0u16), |sum, game| {
            (sum.0.saturating_add(game.0), sum.1.saturating_add(game.1))
        });
        let game = pad::rumble(strong, weak);
        if self.triggers == 0 {
            return game;
        }
        gip::Rumble {
            left_trigger: self.triggers,
            right_trigger: self.triggers,
            ..pad::rumble_until_stopped(game)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Direct Motor bytes for what `motors` holds, after the 6-byte head: both triggers, left,
    /// right, duration, delay, repeat.
    fn sent(motors: &Motors) -> [u8; 7] {
        let bytes = gip::motors(9, motors.rumble());
        assert_eq!(bytes[..6], [0x09, 0x00, 9, 0x09, 0x00, 0x0F]);
        bytes[6..].try_into().unwrap()
    }

    #[test]
    fn a_trigger_pulse_plays_both_triggers_then_stops() {
        let start = Instant::now();
        let mut motors = Motors::default();
        motors.pulse(parse(b"triggers 61 300").unwrap(), start);
        assert_eq!(sent(&motors), [61, 61, 0, 0, 0xFF, 0, 0xFF]);
        assert!(!motors.expire(start + Duration::from_millis(299)));
        assert!(motors.expire(start + Duration::from_millis(300)));
        assert_eq!(sent(&motors), [0; 7], "the stop");
        assert!(!motors.expire(start + Duration::from_secs(9)), "sent once");
        // VibeConsole's own stop (pause, quit) ends a pulse early.
        motors.pulse(parse(b"triggers 100 6000").unwrap(), start);
        motors.pulse(parse(b"triggers 0 0").unwrap(), start);
        assert!(motors.expire(start));
        assert_eq!(sent(&motors), [0; 7]);
    }

    #[test]
    fn a_games_rumble_is_the_same_before_during_and_after_a_pulse() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut motors = Motors::default();
        motors.game(1, u16::MAX, 0x8000, Some(at(1000)));
        assert_eq!(sent(&motors), [0, 0, 100, 50, 0xFF, 0, 0xFF]);
        motors.pulse(parse(b"triggers 30 300").unwrap(), start);
        assert_eq!(sent(&motors), [30, 30, 100, 50, 0xFF, 0, 0xFF]);
        assert!(motors.expire(at(300)));
        assert_eq!(sent(&motors), [0, 0, 100, 50, 0xFF, 0, 0xFF]);
        assert!(motors.expire(at(1000)));
        assert_eq!(sent(&motors), [0; 7]);
        // The game stops first: the pulse plays on.
        motors.game(1, u16::MAX, 0, None);
        motors.pulse(parse(b"triggers 30 300").unwrap(), start);
        motors.game(1, 0, 0, None);
        assert_eq!(sent(&motors), [30, 30, 0, 0, 0xFF, 0, 0xFF]);
    }

    /// v9 ticket 85: VibeConsole's rumble is an effect beside the game's; neither one's end, stop
    /// or start silences the other.
    #[test]
    fn two_rumbles_play_together_and_end_apart() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut motors = Motors::default();
        motors.game(1, 0x8000, 0x8000, None);
        motors.game(2, 0x4000, 0, Some(at(300)));
        assert_eq!(sent(&motors), [0, 0, 75, 50, 0xFF, 0, 0xFF]);
        assert!(motors.expire(at(300)));
        assert_eq!(sent(&motors), [0, 0, 50, 50, 0xFF, 0, 0xFF], "its end");
        motors.game(2, u16::MAX, 0, Some(at(900)));
        assert_eq!(
            sent(&motors),
            [0, 0, 100, 50, 0xFF, 0, 0xFF],
            "at most full"
        );
        motors.game(2, 0, 0, None);
        assert_eq!(sent(&motors), [0, 0, 50, 50, 0xFF, 0, 0xFF], "its stop");
        assert!(motors.game(1, 0, 0, None), "erased with its stop lost");
        assert_eq!(sent(&motors), [0; 7]);
        assert!(!motors.game(1, 0, 0, None), "nothing more to send");
    }

    #[test]
    fn only_a_whole_request_in_range_is_taken() {
        for bad in [
            "",
            "triggers",
            "triggers 50",
            "triggers 101 300",
            "triggers 50 6001",
            "triggers -1 300",
            "triggers 50 300 1",
            "triggers 50 300\n",
            "motors 50 300",
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(parse(&[0xFF; 20]), None);
    }

    #[test]
    fn by_hand_only_the_sudo_user_may_ask_and_the_service_takes_any_user() {
        let run = |dir: &str| Some(PathBuf::from(dir));
        assert_eq!(place(None, None), (SOCKET.into(), None, 0o600));
        assert_eq!(place(None, Some(7)), (SOCKET.into(), Some(7), 0o660));
        let service = place(run("/run/vibeconsole-xbox/003-051"), None);
        assert_eq!(
            service.0.to_str(),
            Some("/run/vibeconsole-xbox/003-051/sock")
        );
        assert_eq!((service.1, service.2), (None, 0o666));
    }

    #[test]
    fn the_socket_gives_the_newest_request_and_goes_when_dropped() {
        use std::os::unix::fs::PermissionsExt;
        let name = format!("vibeconsole-triggers-{}.sock", std::process::id());
        let path = std::env::temp_dir().join(name);
        // Left behind by a driver that was killed: replaced.
        drop(UnixDatagram::bind(&path).unwrap());
        let requests = Requests::listen(&path, None, 0o600).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "no group: only its owner");
        assert_eq!(requests.newest(), None);
        let client = UnixDatagram::unbound().unwrap();
        let too_long = format!("triggers 50 300{}", " ".repeat(200));
        for text in ["triggers 30 300", "triggers 61 900", "junk", &too_long] {
            client.send_to(text.as_bytes(), &path).unwrap();
        }
        assert_eq!(requests.newest(), parse(b"triggers 61 900"));
        assert_eq!(requests.newest(), None);
        drop(requests);
        assert!(!path.exists());
    }
}
