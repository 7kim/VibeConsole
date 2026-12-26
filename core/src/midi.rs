use std::io::{self, Read};

#[derive(Debug, PartialEq)]
pub enum Packet {
    Channel([u8; 3]),
    SysEx(std::result::Result<Vec<u8>, String>),
}

pub fn packets(reader: impl Read) -> impl Iterator<Item = io::Result<Packet>> {
    let mut bytes = io::BufReader::new(reader).bytes();
    let mut status = 0;
    let mut data = [0; 2];
    let mut received = 0;
    let mut sysex: Option<Vec<u8>> = None;
    let mut discarded = false;
    std::iter::from_fn(move || {
        loop {
            let byte = match bytes.next() {
                Some(Ok(byte)) => byte,
                Some(Err(error)) if error.kind() == io::ErrorKind::Interrupted => continue,
                Some(Err(error)) => return Some(Err(error)),
                None => {
                    return sysex
                        .take()
                        .map(|_| Ok(Packet::SysEx(Err("controller I/O: truncated SysEx".into()))));
                }
            };
            if byte >= 0xF8 {
                continue;
            }
            if let Some(frame) = &mut sysex {
                if byte == 0xF7 {
                    frame.push(byte);
                    return Some(Ok(Packet::SysEx(Ok(sysex.take().unwrap()))));
                }
                if byte < 0x80 {
                    if frame.len() < 255 {
                        frame.push(byte);
                        continue;
                    }
                    sysex = None;
                    discarded = true;
                    return Some(Ok(Packet::SysEx(Err(
                        "oversized SysEx (maximum 256 bytes)".into(),
                    ))));
                }
                sysex = None;
                status = if byte < 0xF0 { byte } else { 0 };
                received = 0;
                if byte == 0xF0 {
                    sysex = Some(vec![byte]);
                }
                return Some(Ok(Packet::SysEx(Err(
                    "controller I/O: interrupted/malformed SysEx".into(),
                ))));
            }
            if byte == 0xF0 {
                status = 0;
                received = 0;
                discarded = false;
                sysex = Some(vec![byte]);
                continue;
            }
            if byte >= 0x80 {
                discarded = false;
                status = if byte < 0xF0 { byte } else { 0 };
                received = 0;
                continue;
            }
            if discarded {
                continue;
            }
            let length = match status & 0xF0 {
                0x80..=0xB0 | 0xE0 => 2,
                0xC0 | 0xD0 => 1,
                _ => continue,
            };
            data[received] = byte;
            received += 1;
            if received == length {
                received = 0;
                return Some(Ok(Packet::Channel([
                    status,
                    data[0],
                    if length == 1 { 0 } else { data[1] },
                ])));
            }
        }
    })
}

/// One complete message from midir (one callback) as packets: realtime bytes dropped,
/// SysEx bounded and checked by the same parser as a byte stream.
pub fn message_packets(message: &[u8]) -> Vec<Packet> {
    packets(message).filter_map(Result::ok).collect()
}

pub fn messages(reader: impl Read) -> impl Iterator<Item = io::Result<[u8; 3]>> {
    packets(reader).filter_map(|packet| match packet {
        Ok(Packet::Channel(note)) => Some(Ok(note)),
        Err(error) => Some(Err(error)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsusb_failures_name_the_command_and_the_akai() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::{ExitStatus, Output};

        let bad_text = Output {
            status: ExitStatus::from_raw(0),
            stdout: vec![0xff],
            stderr: vec![],
        };
        for (output, cause) in [
            (
                Err(io::Error::from_raw_os_error(13)),
                "lsusb could not run (Permission denied",
            ),
            (Ok(bad_text), "lsusb output is not UTF-8"),
        ] {
            let error = crate::check_akai_usb(output).unwrap_err();
            assert!(!error.is::<Absent>());
            let staged = crate::staged(crate::Stage::MidiInput)(error).to_string();
            assert!(
                staged
                    .starts_with("MIDI input: AKAI MPK mini 3 (USB 09e8:1049) can't be checked: "),
                "{staged}"
            );
            assert!(staged.contains(cause), "{staged}");
        }
    }

    /// v7.7 ticket 258: in a test build the Akai's USB check, its input, another device's
    /// input and the device list never reach real MIDI.
    #[test]
    fn tests_never_open_real_midi() {
        // v7.9 ticket 210: refused as an absent device, so a run waits for it.
        let refused = |r: crate::Result<()>| {
            let e = r.unwrap_err();
            assert!(e.is::<Absent>(), "{e}");
            assert!(
                e.to_string().contains("real MIDI is not opened in tests"),
                "{e}"
            );
        };
        refused(crate::akai_connected());
        refused(Input::open_device(None).map(drop));
        refused(Input::open_device(Some("Other")).map(drop));
        refused(other_devices().map(drop));
        let e = crate::input_port().unwrap_err().to_string();
        assert!(e.contains("real MIDI is not opened in tests"), "{e}");
    }

    /// v7.9 ticket 212: with no Akai port, an emulated run names its closed emulator (and
    /// waits for it); a real run keeps its connected-but-no-port text. Emulators are never
    /// the real Akai, and a real Akai never serves an emulated run.
    #[test]
    fn a_missing_akai_port_names_the_closed_emulator_only_in_an_emulated_run() {
        struct Ports(Vec<&'static str>);
        impl midir::MidiIO for Ports {
            type Port = String;
            fn ports(&self) -> Vec<String> {
                self.0.iter().map(|&p| p.to_owned()).collect()
            }
            fn port_count(&self) -> usize {
                self.0.len()
            }
            fn port_name(
                &self,
                port: &String,
            ) -> std::result::Result<String, midir::PortInfoError> {
                Ok(port.clone())
            }
        }
        let emulator = "VibeConsole emulator MPK mini 3:0 128:0";
        let akai = "MPK mini 3:MPK mini 3 MIDI 1 20:0";
        let missing = |ports, emulated| match_akai(&Ports(ports), emulated).unwrap_err();

        for ports in [vec![], vec![akai]] {
            let e = missing(ports, true);
            assert!(e.is::<Absent>(), "{e}");
            assert_eq!(
                e.to_string(),
                "MIDI input: the Akai emulator is not running"
            );
        }
        for ports in [vec![], vec![emulator]] {
            let e = missing(ports, false);
            assert!(!e.is::<Absent>(), "{e}");
            assert!(e.is::<NoPort>(), "{e}"); // ticket 232: waited for briefly
            assert_eq!(
                e.to_string(),
                "MIDI input: MPK mini 3 is connected, but no matching MIDI port is available"
            );
        }
        assert_eq!(
            match_akai(&Ports(vec![emulator, akai]), true).unwrap().1,
            emulator
        );
        assert_eq!(
            match_akai(&Ports(vec![emulator, akai]), false).unwrap().1,
            akai
        );
    }

    /// v7 ticket 06: a device is named without its sequencer id (which changes on replug);
    /// only the Akai counts as the Akai, and system ports are never offered.
    #[test]
    fn devices_are_named_without_their_port_id_and_only_the_akai_is_writable() {
        assert_eq!(
            device_name("Launchkey Mini MK3:Launchkey Mini MK3 MIDI 1 24:0"),
            "Launchkey Mini MK3:Launchkey Mini MK3 MIDI 1"
        );
        assert_eq!(device_name("plain name"), "plain name");
        assert!(is_akai("MPK mini 3:MPK mini 3 MIDI 1 16:0"));
        // v7.8 ticket 01: the emulator's port is never the Akai, nor another MIDI device.
        let emulator = "VibeConsole emulator · MPK mini 3:VibeConsole emulator · MPK mini 3 131:0";
        assert!(!is_akai(emulator) && !offered(emulator));
        assert!(!crate::ours(emulator) && crate::ours("MPK mini 3:MPK mini 3 MIDI 1 32:0"));
        assert!(!is_akai(
            "Launchkey Mini MK3:Launchkey Mini MK3 MIDI 1 24:0"
        ));
        assert!(offered("Launchkey Mini MK3:Launchkey Mini MK3 MIDI 1 24:0"));
        for system in [
            "Midi Through:Midi Through Port-0 14:0",
            "MPK mini 3:MPK mini 3 MIDI 1 16:0",
            "VibeConsole:VibeConsole input 128:0",
        ] {
            assert!(!offered(system), "{system}");
        }
        assert!(akai_only(true).is_ok());
        assert!(
            akai_only(false)
                .unwrap_err()
                .to_string()
                .contains("only to the Akai")
        );
    }

    /// Review fix: unread SysEx (a non-Akai device, or no feedback running) never stops pad
    /// input; a full note queue still does.
    #[test]
    fn unread_sysex_never_stops_pad_input() {
        let (notes, note_queue) = std::sync::mpsc::sync_channel(1);
        let (frames, _frame_queue) = std::sync::mpsc::sync_channel(1);
        let mut senders: Senders = Some((notes, frames));
        for _ in 0..20 {
            deliver(&mut senders, 100, &[0xF0, 0x7E, 0x7F, 0x06, 0x02, 0xF7]);
        }
        assert!(senders.is_some());
        deliver(&mut senders, 8_001, &[0x99, 36, 100]);
        let (note, timing) = note_queue.try_recv().unwrap().unwrap();
        assert_eq!(note, [0x99, 36, 100]);
        assert_eq!(timing.stamp_us, 8_001);
        deliver(&mut senders, 9_000, &[0x99, 37, 100]);
        deliver(&mut senders, 10_000, &[0x99, 38, 100]);
        assert!(senders.is_none(), "a lost note ends the input");
    }

    /// v7 ticket 05: midir hands over one complete message per callback.
    #[test]
    fn one_midir_message_becomes_its_packet() {
        assert_eq!(
            message_packets(&[0x99, 36, 100]),
            [Packet::Channel([0x99, 36, 100])]
        );
        // Two-byte messages (program change) keep the parser's padding.
        assert_eq!(message_packets(&[0xC9, 3]), [Packet::Channel([0xC9, 3, 0])]);
        assert_eq!(
            message_packets(&[0xF0, 0x47, 0, 0x49, 0xF7]),
            [Packet::SysEx(Ok(vec![0xF0, 0x47, 0, 0x49, 0xF7]))]
        );
        let mut large = vec![0xF0];
        large.extend([0; 256]);
        large.push(0xF7);
        assert!(matches!(
            &message_packets(&large)[..],
            [Packet::SysEx(Err(_))]
        ));
        // A SysEx without its end byte is reported, never passed on as complete.
        assert!(matches!(
            &message_packets(&[0xF0, 0x47])[..],
            [Packet::SysEx(Err(_))]
        ));
        // Clock and active sensing are dropped.
        assert!(message_packets(&[0xF8]).is_empty());
        assert!(message_packets(&[0xFE]).is_empty());
    }

    #[test]
    fn sysex_is_bounded_and_never_swallows_an_interleaved_release() {
        let input: &[u8] = &[0xF0, 0x47, 0, 0x49, 0xF8, 0xF7, 0x89, 36, 0];
        let output = packets(input).collect::<io::Result<Vec<_>>>().unwrap();
        assert_eq!(
            output[0],
            Packet::SysEx(Ok(vec![0xF0, 0x47, 0, 0x49, 0xF7]))
        );
        assert_eq!(output[1], Packet::Channel([0x89, 36, 0]));
        let mut large = vec![0xF0];
        large.extend([0; 256]);
        large.extend([0xF7, 0x89, 36, 0]);
        let output = packets(large.as_slice())
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        assert!(matches!(&output[0], Packet::SysEx(Err(_))));
        assert_eq!(output[1], Packet::Channel([0x89, 36, 0]));
        let interrupted: &[u8] = &[0xF0, 0x47, 0x89, 36, 0];
        let output = packets(interrupted)
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        assert!(matches!(&output[0], Packet::SysEx(Err(_))));
        assert_eq!(output[1], Packet::Channel([0x89, 36, 0]));
        assert!(matches!(
            packets(&[0xF0, 0x47][..]).next().unwrap().unwrap(),
            Packet::SysEx(Err(_))
        ));
    }

    #[test]
    fn running_status_realtime_system_messages_and_fragmented_reads() {
        let bytes: &[u8] = &[
            36, 20, // Orphan data must not create a message.
            0x99, 36, 0xF8, 20, 37, 0xFE, 0, // Running status and velocity-zero release.
            0xC9, 8, 9, 0xD9, 20, 0xB9, 1, 36, 0xE9, 36, 0, // Non-pad channel messages.
            0xF0, 36, 20, 0xF8, 0xF7, 36, 20, // SysEx and orphan data.
            0xF1, 36, 20, 0xF2, 36, 20, 0xF3, 36, 0xF6, 36, 20, 0x89, 36, 0, 0xA9, 36, 40, 0x99,
            36, 0x89, 36, 0, // New status discards partial packet.
            0x99, 36, // Truncated EOF must not fabricate a message.
        ];
        let expected = [
            [0x99, 36, 20],
            [0x99, 37, 0],
            [0xC9, 8, 0],
            [0xC9, 9, 0],
            [0xD9, 20, 0],
            [0xB9, 1, 36],
            [0xE9, 36, 0],
            [0x89, 36, 0],
            [0xA9, 36, 40],
            [0x89, 36, 0],
        ];
        assert_eq!(
            messages(bytes).collect::<io::Result<Vec<_>>>().unwrap(),
            expected
        );
        struct OneByte<'a>(&'a [u8]);
        impl Read for OneByte<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.0.read(&mut buffer[..1])
            }
        }
        assert_eq!(
            messages(OneByte(bytes))
                .collect::<io::Result<Vec<_>>>()
                .unwrap(),
            expected
        );
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("MIDI read failed"))
            }
        }
        assert!(messages(Broken).next().unwrap().is_err());
    }
}

/// The Akai's port on the ALSA sequencer, found by name through midir. Exactly one must
/// match, so a second Akai (or a renamed port) is never guessed.
pub fn akai_port<T: midir::MidiIO>(midi: &T) -> crate::Result<(T::Port, String)> {
    match_akai(midi, crate::emulated().is_some())
}

fn match_akai<T: midir::MidiIO>(midi: &T, emulated: bool) -> crate::Result<(T::Port, String)> {
    let mut matches = midi
        .ports()
        .into_iter()
        .filter_map(|port| {
            let name = midi.port_name(&port).ok()?;
            let akai = match emulated {
                true => crate::is_emulator(&name) && name.to_lowercase().contains("mpk mini 3"),
                false => is_akai(&name),
            };
            akai.then_some((port, name))
        })
        .collect::<Vec<_>>();
    match matches.len() {
        1 => Ok(matches.remove(0)),
        // v7.9 ticket 211: an emulated run has no USB check; its closed emulator is the
        // unplugged Akai that lsusb reports, so a run waits for it as for the real one.
        // v7.9 ticket 212: and says so, never "is connected".
        0 if emulated => Err(Absent::new("the Akai emulator is not running")),
        // v7.9 ticket 232: USB lists a replugged Akai before ALSA makes its port; a run
        // waits a few seconds for it.
        0 => Err(NoPort::new(
            "MPK mini 3 is connected, but no matching MIDI port is available",
        )),
        _ => Err("multiple MPK mini 3 MIDI ports found; refusing ambiguous selection".into()),
    }
}

/// v7.8 ticket 01: the emulator's port names the MPK mini 3 too, but is never the Akai.
pub fn is_akai(port: &str) -> bool {
    port.to_lowercase().contains("mpk mini 3") && !crate::is_emulator(port)
}
/// A port's device name: its ALSA name without the trailing `client:port` id, which
/// changes on every replug.
pub fn device_name(port: &str) -> String {
    match port.rsplit_once(' ') {
        Some((name, id))
            if id.split_once(':').is_some_and(|(c, p)| {
                [c, p]
                    .iter()
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            }) =>
        {
            name.to_owned()
        }
        _ => port.to_owned(),
    }
}
/// Ports offered as "other MIDI devices": not the Akai, ALSA's Midi Through or ours.
pub fn offered(port: &str) -> bool {
    let lower = port.to_lowercase();
    !is_akai(port) && !lower.contains("midi through") && !lower.starts_with("vibeconsole")
}
/// The one gate for device-specific messages (SysEx feedback): only the Akai gets them.
pub fn akai_only(akai: bool) -> crate::Result<()> {
    if akai {
        Ok(())
    } else {
        Err("validation: device-specific messages go only to the Akai MPK mini 3; this device gets none".into())
    }
}
/// v7.7 ticket 258: every real MIDI open and the Akai's USB check pass through here. A test
/// build (core's own tests, or the cli's, which turn on `fakes`) never reaches the hardware:
/// it reads as an Akai that isn't connected, so a run waits for MIDI as it would without one.
/// `scripts/build-debug.sh` knows a test build by this text.
pub fn real_midi() -> crate::Result<()> {
    if cfg!(any(test, feature = "fakes")) {
        return Err(Absent::new(
            "real MIDI is not opened in tests (the Akai is not connected here)",
        ));
    }
    Ok(())
}
/// v7.9 ticket 210: the MIDI device isn't there (unplugged, lsusb can't tell, or a test
/// build). A run waiting for MIDI retries on this error alone, found by its type, never its
/// words; every other open failure pauses. Its text names the "MIDI input" stage.
#[derive(Debug)]
pub struct Absent(String);
impl Absent {
    pub fn new(cause: impl Into<String>) -> Box<dyn std::error::Error> {
        Box::new(Self(cause.into()))
    }
}
impl std::fmt::Display for Absent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "MIDI input: {}", self.0)
    }
}
impl std::error::Error for Absent {}
/// v7.9 ticket 232: USB lists the Akai, but ALSA has no port for it (yet, after a replug).
/// A run waiting for MIDI waits through a short grace on this error, found by its type.
#[derive(Debug)]
pub struct NoPort(String);
impl NoPort {
    pub fn new(cause: impl Into<String>) -> Box<dyn std::error::Error> {
        Box::new(Self(cause.into()))
    }
}
impl std::fmt::Display for NoPort {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "MIDI input: {}", self.0)
    }
}
impl std::error::Error for NoPort {}
/// Connected other MIDI devices, by device name.
pub fn other_devices() -> crate::Result<Vec<String>> {
    real_midi()?;
    if crate::emulated().is_some() {
        return Ok(Vec::new()); // v7.8 ticket 01: only emulators in an emulated run
    }
    let midi = midir::MidiInput::new("VibeConsole probe")
        .map_err(|e| format!("MIDI input: unavailable: {e}"))?;
    let mut names = midi
        .ports()
        .iter()
        .filter_map(|port| midi.port_name(port).ok())
        .filter(|name| offered(name))
        .map(|name| device_name(&name))
        .collect::<Vec<_>>();
    names.dedup();
    Ok(names)
}

/// One midir message into the queues. A full note queue ends the input (a lost release
/// must never pass silently); a full or unread SysEx queue only drops that frame, since
/// SysEx is never pad input (a chatty device or a session without feedback can't stop it).
fn deliver(senders: &mut Senders, stamp_us: u64, message: &[u8]) {
    let timing = Timing {
        received: std::time::Instant::now(),
        stamp_us,
    };
    let Some((notes, frames)) = senders else {
        return;
    };
    for packet in message_packets(message) {
        match packet {
            Packet::Channel(note) => {
                if notes.try_send(Ok((note, timing))).is_err() {
                    *senders = None;
                    return;
                }
            }
            Packet::SysEx(frame) => {
                let _ = frames.try_send(frame);
            }
        }
    }
    crate::wake::wake(); // v7.7 ticket 225, v7.8 ticket 27: handled now, not at the next turn
}

/// The callback instant measures handling delay. Only differences between midir stamps
/// on the same connection measure report gaps.
#[derive(Clone, Copy)]
pub struct Timing {
    pub received: std::time::Instant,
    pub stamp_us: u64,
}
type TimedMessage = io::Result<([u8; 3], Timing)>;

/// Bounded queues fed by the midir callback. A full queue drops both senders, so `next`
/// reports the overflow instead of silently losing a release.
type Senders = Option<(
    std::sync::mpsc::SyncSender<TimedMessage>,
    std::sync::mpsc::SyncSender<std::result::Result<Vec<u8>, String>>,
)>;

pub struct Input {
    // Field order: the connection closes before the queues it feeds.
    /// The ALSA side; None only for the test stand-in (ticket 288).
    real: Option<Real>,
    receiver: std::sync::mpsc::Receiver<TimedMessage>,
    timing: std::cell::Cell<Option<Timing>>,
    checked: std::cell::Cell<std::time::Instant>,
    pub port: String,
    /// Only the Akai receives device-specific messages (`output`).
    pub akai: bool,
    pub sysex: Option<std::sync::mpsc::Receiver<std::result::Result<Vec<u8>, String>>>,
}

struct Real {
    _connection: midir::MidiInputConnection<Senders>,
    /// Lists ports for the disconnect check; never connected.
    probe: midir::MidiInput,
    /// The sequencer `client:port` id; a replugged device gets a new one.
    id: String,
}

/// v7.9 ticket 288: queues messages on a stand-in `Input`, read by the session's real loop.
#[cfg(any(test, feature = "fakes"))]
#[derive(Clone)]
pub struct FakeMidi(std::sync::mpsc::SyncSender<TimedMessage>);
#[cfg(any(test, feature = "fakes"))]
impl FakeMidi {
    pub fn send(&self, message: [u8; 3]) {
        let timing = Timing {
            received: std::time::Instant::now(),
            stamp_us: 0,
        };
        self.0.send(Ok((message, timing))).unwrap();
    }
}

impl Input {
    /// v7.9 ticket 288: an Akai input that never opens ALSA; messages come from `FakeMidi`.
    #[cfg(any(test, feature = "fakes"))]
    pub fn fake() -> (Self, FakeMidi) {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1024);
        let input = Self {
            real: None,
            receiver,
            timing: std::cell::Cell::new(None),
            checked: std::cell::Cell::new(std::time::Instant::now()),
            port: "MPK mini (stand-in)".into(),
            akai: true,
            sysex: None,
        };
        (input, FakeMidi(sender))
    }
    pub fn open() -> crate::Result<Self> {
        Self::open_device(None)
    }
    /// The Akai (`None`) or another MIDI device by its device name.
    pub fn open_device(device: Option<&str>) -> crate::Result<Self> {
        real_midi()?;
        // v7.9 ticket 175: every failure opening input names the "MIDI input" stage.
        // v7.9 ticket 210: an absent device stays `Absent`, so a run waits for it.
        let input = |e: Box<dyn std::error::Error>| -> Box<dyn std::error::Error> {
            match e.is::<Absent>() || e.is::<NoPort>() {
                true => e,
                false => format!("MIDI input: {e}").into(),
            }
        };
        if device.is_none() {
            crate::akai_connected().map_err(input)?;
        }
        let mut midi = midir::MidiInput::new("VibeConsole")
            .map_err(|e| format!("MIDI input: unavailable: {e}"))?;
        // SysEx carries the controller's replies; nothing is filtered by midir.
        midi.ignore(midir::Ignore::None);
        let (port, name) = match device {
            None => akai_port(&midi).map_err(input)?,
            Some(device) => {
                let mut matches = midi
                    .ports()
                    .into_iter()
                    .filter_map(|port| {
                        let name = midi.port_name(&port).ok()?;
                        (offered(&name) && device_name(&name) == device).then_some((port, name))
                    })
                    .collect::<Vec<_>>();
                match matches.len() {
                    1 => matches.remove(0),
                    0 => return Err(Absent::new(format!("device {device} is not connected"))),
                    _ => {
                        return Err(format!(
                            "MIDI input: several ports named {device}; refusing ambiguous selection"
                        )
                        .into());
                    }
                }
            }
        };
        let id = port.id();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1024);
        let (sysex_sender, sysex) = std::sync::mpsc::sync_channel(16);
        let connection = midi
            .connect(
                &port,
                "VibeConsole input",
                |stamp_us, message, senders: &mut Senders| deliver(senders, stamp_us, message),
                Some((sender, sysex_sender)),
            )
            .map_err(|e| format!("MIDI input: cannot open {name}: {e}"))?;
        Ok(Self {
            real: Some(Real {
                _connection: connection,
                probe: midir::MidiInput::new("VibeConsole probe")
                    .map_err(|e| format!("MIDI input: unavailable: {e}"))?,
                id,
            }),
            receiver,
            checked: std::cell::Cell::new(std::time::Instant::now()),
            timing: std::cell::Cell::new(None),
            akai: device.is_none(),
            port: name,
            sysex: Some(sysex),
        })
    }

    /// Output to the same sequencer port as the input, so a replaced device can't receive
    /// a stale restoration.
    pub fn output(&self) -> crate::Result<Output> {
        akai_only(self.akai)?;
        let real = (self.real.as_ref()).ok_or("controller I/O: no MIDI output on a stand-in")?;
        let midi = midir::MidiOutput::new("VibeConsole")
            .map_err(|e| format!("controller I/O: MIDI output unavailable: {e}"))?;
        let port = midi
            .find_port_by_id(&real.id)
            .ok_or("controller I/O: MIDI device changed while opening output")?;
        Ok(Output(midi.connect(&port, "VibeConsole output").map_err(
            |e| format!("controller I/O: cannot open MIDI output {}: {e}", self.port),
        )?))
    }

    /// Timing of the last message returned by `next`.
    pub fn timing(&self) -> Option<Timing> {
        self.timing.get()
    }
    pub fn next(&self) -> crate::Result<Option<[u8; 3]>> {
        // ponytail: re-enumerating ports every 250 ms; an ALSA announce subscription would
        // report unplugging at once if that delay ever matters.
        if let Some(real) = &self.real
            && self.checked.get().elapsed() >= std::time::Duration::from_millis(250)
        {
            self.checked.set(std::time::Instant::now());
            if real.probe.find_port_by_id(&real.id).is_none() {
                return Err("MIDI input: device disconnected".into());
            }
        }
        match self.receiver.try_recv() {
            Ok(message) => {
                let (message, timing) = message?;
                self.timing.set(Some(timing));
                Ok(Some(message))
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("MIDI input: ended or queue overflowed; check device/port".into())
            }
        }
    }
}

/// An open MIDI output (midir sends each message whole, SysEx included).
pub struct Output(midir::MidiOutputConnection);
impl Output {
    pub fn send(&mut self, message: &[u8]) -> crate::Result<()> {
        self.0
            .send(message)
            .map_err(|e| format!("controller I/O: MIDI transmission failed: {e}").into())
    }
}
