//! GIP messages: split a USB transfer into messages, decode the ones the driver uses, and
//! build the ones it sends. Section numbers are [MS-GIPUSB]'s.
use std::fmt;

/// Why a transfer or message was refused. The driver drops it and reads on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub &'static str);
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "GIP decode: {}", self.0)
    }
}
impl std::error::Error for Refused {}
type Result<T> = std::result::Result<T, Refused>;

/// §2.2.10: a message's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Message type: data class in bits 7:5, message number in 4:0 (§2.2.10.1).
    pub kind: u8,
    pub flags: u8,
    pub seq: u8,
    /// Payload length in bytes, header not included.
    pub len: usize,
    /// A fragment's total length (first fragment) or offset (the others), §3.1.5.2.
    pub total_or_offset: Option<u32>,
}
impl Header {
    pub fn fragment(&self) -> bool {
        self.flags & 0x80 != 0
    }
    pub fn first_fragment(&self) -> bool {
        self.flags & 0xC0 == 0xC0
    }
    pub fn system(&self) -> bool {
        self.flags & 0x20 != 0
    }
    pub fn needs_ack(&self) -> bool {
        self.flags & 0x10 != 0
    }
}

/// §2.2.10.4: a length of up to four bytes, seven bits each, low first.
fn varint(bytes: &[u8], at: &mut usize) -> Result<u32> {
    let mut value = 0u32;
    for i in 0..4 {
        let byte = *bytes.get(*at).ok_or(Refused("header cut short"))?;
        *at += 1;
        value |= u32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Refused("length field longer than four bytes"))
}

/// §2.2.10.4: the most payload a data class carries over USB.
fn mtu(kind: u8) -> usize {
    match kind >> 5 {
        0b011 => 2048, // audio
        _ => 64,
    }
}

/// One USB transfer's messages (§3.1.5.3: several small ones may share a packet). Anything
/// broken, short or oversized refuses the whole transfer.
pub fn split(transfer: &[u8]) -> Result<Vec<(Header, &[u8])>> {
    if transfer.is_empty() {
        return Err(Refused("empty transfer"));
    }
    let mut messages = Vec::new();
    let mut at = 0;
    while at < transfer.len() {
        let start = transfer
            .get(at..at + 3)
            .ok_or(Refused("header cut short"))?;
        let (kind, flags, seq) = (start[0], start[1], start[2]);
        if flags & 0x08 != 0 {
            return Err(Refused("reserved flag bit set"));
        }
        at += 3;
        let len = varint(transfer, &mut at)? as usize;
        let total_or_offset = match flags & 0x80 != 0 {
            true => Some(varint(transfer, &mut at)?),
            false => None,
        };
        if len > mtu(kind) {
            return Err(Refused("payload over the data class's MTU"));
        }
        let payload = transfer
            .get(at..at + len)
            .ok_or(Refused("payload cut short"))?;
        at += len;
        messages.push((
            Header {
                kind,
                flags,
                seq,
                len,
                total_or_offset,
            },
            payload,
        ));
    }
    Ok(messages)
}

/// The messages the driver reads. Anything else is `Other` with its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello(Hello),
    Status(Status),
    Guide { pressed: bool },
    Input(Input),
    Other(u8),
}

/// §3.1.5.5.1, without the device ID: it is a serial number and is never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub vendor: u16,
    pub product: u16,
    /// Major, minor, build, revision.
    pub firmware: [u16; 4],
}

/// §3.1.5.5.2.2.1's status byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub power: Power,
    pub charging: Charging,
    pub battery: BatteryType,
    pub level: Level,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Off,
    Full,
    Reserved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charging {
    No,
    Charging,
    Error,
    Reserved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryType {
    Absent,
    Standard,
    Rechargeable,
    Reserved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    CriticallyLow,
    Low,
    Medium,
    Full,
}

/// §3.1.5.6.1.1: the 16 digital buttons as one little-endian word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Menu = 0x0004,
    View = 0x0008,
    A = 0x0010,
    B = 0x0020,
    X = 0x0040,
    Y = 0x0080,
    DpadUp = 0x0100,
    DpadDown = 0x0200,
    DpadLeft = 0x0400,
    DpadRight = 0x0800,
    LeftBumper = 0x1000,
    RightBumper = 0x2000,
    LeftStick = 0x4000,
    RightStick = 0x8000,
}

/// §3.1.5.6.1.1's report. Triggers 0–1023; sticks −32768..32767, Y up positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Input {
    pub buttons: u16,
    pub left_trigger: u16,
    pub right_trigger: u16,
    pub left_stick: (i16, i16),
    pub right_stick: (i16, i16),
    /// §3.1.5.6.1.3.2: only in a report whose layout is known to carry it.
    pub share: Option<bool>,
}
impl Input {
    pub fn pressed(&self, button: Button) -> bool {
        self.buttons & button as u16 != 0
    }
}

fn need(payload: &[u8], len: usize, what: &'static str) -> Result<()> {
    match payload.len() < len {
        true => Err(Refused(what)),
        false => Ok(()),
    }
}

/// What one message says. A message too short for its type is refused.
pub fn decode(header: &Header, payload: &[u8]) -> Result<Message> {
    if header.fragment() {
        return Ok(Message::Other(header.kind)); // the driver asks for nothing fragmented
    }
    let word = |at: usize| u16::from_le_bytes([payload[at], payload[at + 1]]);
    Ok(match header.kind {
        0x02 if header.system() => {
            need(payload, 28, "hello cut short")?;
            Message::Hello(Hello {
                vendor: word(8),
                product: word(10),
                firmware: [word(12), word(14), word(16), word(18)],
            })
        }
        0x03 if header.system() => {
            need(payload, 1, "status cut short")?;
            let s = payload[0];
            Message::Status(Status {
                power: [Power::Off, Power::Reserved, Power::Full, Power::Reserved]
                    [usize::from(s >> 6)],
                charging: [
                    Charging::No,
                    Charging::Charging,
                    Charging::Error,
                    Charging::Reserved,
                ][usize::from(s >> 4 & 3)],
                battery: [
                    BatteryType::Absent,
                    BatteryType::Standard,
                    BatteryType::Rechargeable,
                    BatteryType::Reserved,
                ][usize::from(s >> 2 & 3)],
                level: [Level::CriticallyLow, Level::Low, Level::Medium, Level::Full]
                    [usize::from(s & 3)],
            })
        }
        0x07 if header.system() => {
            need(payload, 1, "guide status cut short")?;
            Message::Guide {
                pressed: payload[0] & 1 != 0,
            }
        }
        0x20 if !header.system() => {
            need(payload, 14, "input report cut short")?;
            let stick = |at: usize| (word(at) as i16, word(at + 2) as i16);
            Message::Input(Input {
                buttons: word(0),
                left_trigger: word(2).min(1023),
                right_trigger: word(4).min(1023),
                left_stick: stick(6),
                right_stick: stick(10),
                // §3.1.5.6.1.3.2 puts it at 14 of a 32-byte report; the Series X|S (firmware
                // 5.9) sends 44 bytes with it at 18 (testdata/xbox). Other lengths: unknown.
                share: match payload.len() {
                    32 => Some(payload[14] & 1 != 0),
                    44 => Some(payload[18] & 1 != 0),
                    _ => None,
                },
            })
        }
        kind => Message::Other(kind),
    })
}

/// §3.1.5.5.5's device states the driver sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Start = 0x00,
    Stop = 0x01,
    Off = 0x04,
    /// Back to just plugged in: it says Hello again (seen 22 Dec 2026, see main.rs's watcher).
    Reset = 0x07,
}
pub fn set_state(seq: u8, state: State) -> [u8; 5] {
    [0x05, 0x20, seq, 0x01, state as u8]
}

/// §3.1.5.5.7's Guide button patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedPattern {
    Off = 0x00,
    On = 0x01,
    FastBlink = 0x02,
    SlowBlink = 0x03,
    ChargingBlink = 0x04,
    RampToLevel = 0x0D,
}
/// What the Guide button shows. `pattern` is GIP's byte: [`LedPattern`]'s, or 8 and 9, the slow
/// and fast fades the user's Series X|S showed on xone (v7 tickets 86 and 133).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Led {
    pub pattern: u8,
    pub intensity: u8,
}
/// Intensity is 0–47 (the spec's range).
pub fn guide_led(seq: u8, Led { pattern, intensity }: Led) -> [u8; 7] {
    [0x0A, 0x20, seq, 0x03, 0x00, pattern, intensity.min(47)]
}

/// §3.1.5.6.1: the four motors, each 0–100 %, for `duration` × 10 ms (0 stops them all).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rumble {
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left: u8,
    pub right: u8,
    pub duration: u8,
    /// How many more times it plays after the first.
    pub repeat: u8,
}
pub fn motors(seq: u8, r: Rumble) -> [u8; 13] {
    let level = |n: u8| n.min(100);
    [
        0x09,
        0x00,
        seq,
        0x09,
        0x00,
        0x0F,
        level(r.left_trigger),
        level(r.right_trigger),
        level(r.left),
        level(r.right),
        r.duration,
        0,
        r.repeat,
    ]
}

/// §3.1.5.5.0: the host's answer to a message whose flags ask for one (ACME), echoing its
/// sequence and type. Layout from our recording of xone (testdata/xbox): the bytes received, then
/// zero for what is left; the driver asks for nothing fragmented.
pub fn ack(asked: &Header) -> [u8; 13] {
    let [lo, hi, ..] = (asked.len as u32).to_le_bytes();
    [
        0x01,
        0x20,
        asked.seq,
        0x09,
        0x00,
        asked.kind,
        asked.flags & 0x20,
        lo,
        hi,
        0,
        0,
        0,
        0,
    ]
}

/// §2.2.10.3: a wrapping sequence counter; 0x00 is reserved.
#[derive(Debug, Default)]
pub struct Sequence(u8);
impl Sequence {
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u8 {
        self.0 = self.0.checked_add(1).unwrap_or(1);
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §3.1.5.6.1.1: A and D-pad up held, left trigger full, left stick hard left and up,
    /// right stick at rest.
    fn input_report(seq: u8) -> Vec<u8> {
        let mut p = vec![0x20, 0x00, seq, 0x0E, 0x10, 0x01];
        p.extend(1023u16.to_le_bytes());
        p.extend(0u16.to_le_bytes());
        p.extend((-32768i16).to_le_bytes());
        p.extend(32767i16.to_le_bytes());
        p.extend([0, 0, 0, 0]);
        p
    }

    #[test]
    fn an_input_report_gives_its_buttons_triggers_and_sticks() {
        let transfer = input_report(7);
        let messages = split(&transfer).unwrap();
        assert_eq!(messages.len(), 1);
        let (header, payload) = &messages[0];
        assert_eq!((header.kind, header.seq, payload.len()), (0x20, 7, 14));
        let Message::Input(input) = decode(header, payload).unwrap() else {
            panic!("not an input report");
        };
        assert!(input.pressed(Button::A) && input.pressed(Button::DpadUp));
        assert!(!input.pressed(Button::B) && !input.pressed(Button::Menu));
        assert_eq!((input.left_trigger, input.right_trigger), (1023, 0));
        assert_eq!(
            (input.left_stick, input.right_stick),
            ((-32768, 32767), (0, 0))
        );
        assert_eq!(input.share, None, "a 14-byte report has no Share byte");
    }

    #[test]
    fn every_digital_button_has_its_own_bit() {
        // §3.1.5.6.1.1's two button bytes, every bit but Keep Alive and Reserved.
        let all = [
            (Button::Y, 0x0080),
            (Button::X, 0x0040),
            (Button::B, 0x0020),
            (Button::A, 0x0010),
            (Button::View, 0x0008),
            (Button::Menu, 0x0004),
            (Button::RightStick, 0x8000),
            (Button::LeftStick, 0x4000),
            (Button::RightBumper, 0x2000),
            (Button::LeftBumper, 0x1000),
            (Button::DpadRight, 0x0800),
            (Button::DpadLeft, 0x0400),
            (Button::DpadDown, 0x0200),
            (Button::DpadUp, 0x0100),
        ];
        for (button, bits) in all {
            let mut transfer = input_report(1);
            transfer[4..6].copy_from_slice(&u16::to_le_bytes(bits));
            let (header, payload) = &split(&transfer).unwrap()[0];
            let Message::Input(input) = decode(header, payload).unwrap() else {
                panic!()
            };
            for (other, _) in all {
                assert_eq!(
                    input.pressed(other),
                    other == button,
                    "{button:?} sets only itself"
                );
            }
        }
    }

    #[test]
    fn the_share_button_rides_in_a_32_byte_report() {
        // §3.1.5.6.1.3.2: the standard 14 bytes, then the Console Function Map.
        let mut transfer = input_report(2);
        transfer[3] = 0x20;
        transfer.extend([0x01]);
        transfer.extend([0u8; 17]);
        let (header, payload) = &split(&transfer).unwrap()[0];
        let Message::Input(input) = decode(header, payload).unwrap() else {
            panic!()
        };
        assert_eq!(input.share, Some(true));
    }

    #[test]
    fn status_gives_the_battery_and_charging() {
        // §3.1.5.5.2.2: Full Power, Charging, Rechargeable, Medium.
        let status = 0b10_01_10_10;
        let transfer = [0x03, 0x20, 3, 0x04, status, 0, 0, 0];
        let (header, payload) = &split(&transfer).unwrap()[0];
        assert_eq!(
            decode(header, payload).unwrap(),
            Message::Status(Status {
                power: Power::Full,
                charging: Charging::Charging,
                battery: BatteryType::Rechargeable,
                level: Level::Medium,
            })
        );
        // The deprecated one-byte form (§3.1.5.5.2.1) says the same.
        let legacy = [0x03, 0x20, 4, 0x01, status];
        let (header, payload) = &split(&legacy).unwrap()[0];
        assert!(matches!(
            decode(header, payload).unwrap(),
            Message::Status(_)
        ));
    }

    #[test]
    fn hello_gives_vendor_product_and_firmware_and_keeps_no_device_id() {
        // §3.1.5.5.1: device ID (8), vendor, product, firmware major/minor/build/revision,
        // hardware, RF, security and GIP versions.
        let mut transfer = vec![0x02, 0x20, 1, 0x1C];
        transfer.extend([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0, 0]);
        transfer.extend(0x045Eu16.to_le_bytes());
        transfer.extend(0x0B12u16.to_le_bytes());
        for part in [5u16, 17, 3272, 0] {
            transfer.extend(part.to_le_bytes());
        }
        transfer.extend([1, 0, 1, 0, 1, 0, 1, 0]);
        let (header, payload) = &split(&transfer).unwrap()[0];
        let hello = decode(header, payload).unwrap();
        assert_eq!(
            hello,
            Message::Hello(Hello {
                vendor: 0x045E,
                product: 0x0B12,
                firmware: [5, 17, 3272, 0],
            })
        );
    }

    #[test]
    fn guide_button_status_gives_pressed_and_released() {
        for (byte, pressed) in [(1, true), (0, false)] {
            let transfer = [0x07, 0x20, 5, 0x02, byte, 0x5B];
            let (header, payload) = &split(&transfer).unwrap()[0];
            assert_eq!(decode(header, payload).unwrap(), Message::Guide { pressed });
        }
    }

    #[test]
    fn one_transfer_can_carry_several_messages() {
        // §3.1.5.3: small messages may be packed into one packet.
        let mut transfer = input_report(8);
        transfer.extend([0x07, 0x20, 9, 0x02, 1, 0x5B]);
        let kinds = split(&transfer)
            .unwrap()
            .iter()
            .map(|(h, _)| h.kind)
            .collect::<Vec<_>>();
        assert_eq!(kinds, [0x20, 0x07]);
    }

    #[test]
    fn an_extended_length_and_a_fragment_field_are_read() {
        // §2.2.10.4: bit 7 extends the length into the next byte (low 7 bits first). Table 21:
        // a first fragment carries the total length after it.
        let mut transfer = vec![0x04, 0xF0, 6, 0x83, 0x00, 0x2A];
        transfer.extend([0u8; 3]);
        let (header, payload) = &split(&transfer).unwrap()[0];
        assert_eq!(
            (header.len, header.total_or_offset, payload.len()),
            (3, Some(42), 3)
        );
        assert!(header.fragment() && header.first_fragment() && header.needs_ack());
    }

    #[test]
    fn broken_short_and_oversized_messages_are_refused() {
        let cases: [(&str, &[u8]); 8] = [
            ("empty", &[]),
            ("a header cut short", &[0x20, 0x00, 1]),
            ("a payload cut short", &[0x20, 0x00, 1, 0x0E, 0x10]),
            (
                "a length that never ends",
                &[0x20, 0x00, 1, 0x80, 0x80, 0x80, 0x80, 0x01],
            ),
            ("over the command MTU", &[0x03, 0x20, 1, 0xC1, 0x00]),
            (
                "trailing bytes that aren't a message",
                &[0x07, 0x20, 1, 0x02, 1, 0x5B, 0x20],
            ),
            ("a fragment without its field", &[0x04, 0xC0, 1, 0x00]),
            ("a reserved flag bit", &[0x07, 0x28, 1, 0x02, 1, 0x5B]),
        ];
        for (what, transfer) in cases {
            assert!(split(transfer).is_err(), "{what} is refused");
        }
        // Whole messages too short for what they say they are.
        let short: [(&str, &[u8]); 4] = [
            ("an input report", &[0x20, 0x00, 1, 0x02, 0, 0]),
            ("a status", &[0x03, 0x20, 1, 0x00]),
            ("a hello", &[0x02, 0x20, 1, 0x02, 0, 0]),
            ("a guide status", &[0x07, 0x20, 1, 0x00]),
        ];
        for (what, transfer) in short {
            let (header, payload) = &split(transfer).unwrap()[0];
            assert!(
                decode(header, payload).is_err(),
                "a short {what} is refused"
            );
        }
    }

    #[test]
    fn nothing_crashes_the_decoder() {
        // Every cut and every one-byte change of each message above, then a stream of
        // pseudo-random transfers: each is decoded or refused, never a panic.
        let mut samples = vec![input_report(1), vec![0x07, 0x20, 9, 0x02, 1, 0x5B]];
        samples.push(vec![0x03, 0x20, 3, 0x04, 0x9A, 0, 0, 0]);
        samples.push(vec![0x04, 0xF0, 6, 0x83, 0x00, 0x2A, 0, 0, 0]);
        let try_all = |transfer: &[u8]| {
            if let Ok(messages) = split(transfer) {
                for (header, payload) in &messages {
                    let _ = decode(header, payload);
                }
            }
        };
        for sample in &samples {
            for cut in 0..=sample.len() {
                try_all(&sample[..cut]);
            }
            for at in 0..sample.len() {
                for byte in 0..=255u8 {
                    let mut changed = sample.clone();
                    changed[at] = byte;
                    try_all(&changed);
                }
            }
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..20_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let len = (seed % 200) as usize;
            let transfer = (0..len)
                .map(|i| (seed >> (i % 56)) as u8)
                .collect::<Vec<_>>();
            try_all(&transfer);
        }
    }

    /// testdata/xbox: the user's two Series X|S controllers (045e:0b12, firmware 5.9) on the
    /// cable under xone, 21 and 22 Dec 2026, scrubbed by scripts/xbox-pcap-to-fixture.py.
    /// Replugged, then each control pressed once in the order below, both triggers pulled, both
    /// sticks circled.
    const RECORDINGS: [&str; 2] = [
        include_str!("../../testdata/xbox/series-xs-cable.txt"),
        include_str!("../../testdata/xbox/series-xs-cable-2.txt"),
    ];

    fn recording(text: &str) -> Vec<(bool, Vec<u8>)> {
        text.lines()
            .map(|line| {
                let parts = line.split(' ').collect::<Vec<_>>();
                let hex = parts[2].as_bytes().chunks(2);
                let bytes =
                    hex.map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap());
                (parts[1] == "in", bytes.collect())
            })
            .collect()
    }

    #[test]
    fn both_recorded_controllers_decode_as_they_were_pressed() {
        for text in RECORDINGS {
            decodes_as_pressed(text);
        }
    }

    fn decodes_as_pressed(text: &str) {
        let mut order = Vec::new();
        let (mut held, mut triggers, mut statuses, mut guide) =
            (0u16, (0, 0), Vec::new(), Vec::new());
        let mut hello = None;
        for (_, transfer) in recording(text).into_iter().filter(|(inbound, _)| *inbound) {
            let messages = split(&transfer).unwrap_or_else(|e| panic!("{e}: {transfer:02x?}"));
            for (header, payload) in &messages {
                match decode(header, payload).unwrap() {
                    Message::Hello(h) => hello = Some(h),
                    Message::Status(s) => statuses.push(s),
                    Message::Guide { pressed } => {
                        assert!(header.needs_ack(), "Guide asks to be acknowledged");
                        guide.push(pressed);
                        if pressed {
                            order.push("Guide");
                        }
                    }
                    Message::Input(input) => {
                        let newly = input.buttons & !held;
                        for (name, bit) in [
                            ("A", Button::A),
                            ("B", Button::B),
                            ("X", Button::X),
                            ("Y", Button::Y),
                            ("LB", Button::LeftBumper),
                            ("RB", Button::RightBumper),
                            ("View", Button::View),
                            ("Menu", Button::Menu),
                            ("Up", Button::DpadUp),
                            ("Down", Button::DpadDown),
                            ("Left", Button::DpadLeft),
                            ("Right", Button::DpadRight),
                            ("LS", Button::LeftStick),
                            ("RS", Button::RightStick),
                        ] {
                            if newly & bit as u16 != 0 {
                                order.push(name);
                            }
                        }
                        if input.share == Some(true) && order.last() != Some(&"Share") {
                            order.push("Share");
                        }
                        held = input.buttons;
                        triggers.0 = triggers.0.max(input.left_trigger);
                        triggers.1 = triggers.1.max(input.right_trigger);
                    }
                    Message::Other(_) => {}
                }
            }
        }
        assert_eq!(
            order,
            [
                "A", "B", "X", "Y", "LB", "RB", "View", "Menu", "Guide", "Share", "Up", "Down",
                "Left", "Right", "LS", "RS"
            ]
        );
        assert_eq!(guide, [true, false]);
        assert_eq!(triggers, (1023, 1023));
        let hello = hello.expect("a Hello after the replug");
        assert_eq!(
            (hello.vendor, hello.product, hello.firmware),
            (0x045E, 0x0B12, [5, 9, 2709, 0])
        );
        assert!(
            statuses.len() >= 10,
            "a status about every second at first: {}",
            statuses.len()
        );
        assert!(statuses.iter().all(|s| *s
            == Status {
                power: Power::Full,
                charging: Charging::No,
                battery: BatteryType::Absent,
                level: Level::Full,
            }));
    }

    #[test]
    fn an_acknowledgement_is_what_xone_sent_the_controller() {
        let sent = recording(RECORDINGS[0])
            .into_iter()
            .filter(|(inbound, _)| !inbound)
            .map(|(_, t)| t)
            .collect::<Vec<_>>();
        for (asked, answer) in [
            (
                [0x07, 0x30, 0x11, 0x02, 0x01, 0x5B].as_slice(),
                "01201109000720020000000000",
            ),
            (
                &[
                    0x1E, 0x30, 0x06, 0x10, 0x04, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
                "01200609001e20100000000000",
            ),
        ] {
            let (header, _) = &split(asked).unwrap()[0];
            let built = ack(header);
            let hex = built.iter().map(|b| format!("{b:02x}")).collect::<String>();
            assert_eq!(hex, answer);
            assert!(sent.contains(&built.to_vec()), "xone sent it too");
        }
    }

    #[test]
    fn commands_are_built_as_the_spec_lays_them_out() {
        // §3.1.5.5.5, §3.1.5.5.7, §3.1.5.6.1.
        assert_eq!(set_state(4, State::Start), [0x05, 0x20, 4, 0x01, 0x00]);
        assert_eq!(set_state(5, State::Off), [0x05, 0x20, 5, 0x01, 0x04]);
        assert_eq!(set_state(6, State::Reset), [0x05, 0x20, 6, 0x01, 0x07]);
        let on = |intensity| Led {
            pattern: LedPattern::On as u8,
            intensity,
        };
        assert_eq!(guide_led(6, on(20)), [0x0A, 0x20, 6, 0x03, 0x00, 0x01, 20]);
        assert_eq!(guide_led(6, on(99))[6], 47, "intensity tops out at 47");
        let rumble = Rumble {
            left_trigger: 10,
            right_trigger: 20,
            left: 30,
            right: 140,
            duration: 50,
            repeat: 3,
        };
        assert_eq!(
            motors(7, rumble),
            [0x09, 0x00, 7, 0x09, 0x00, 0x0F, 10, 20, 30, 100, 50, 0, 3]
        );
        assert_eq!(
            motors(8, Rumble::default())[10],
            0,
            "duration 0 cancels every motor"
        );
        // §2.2.10.3: a wrapping counter; 0x00 is reserved.
        let mut seq = Sequence::default();
        let first = (0..300).map(|_| seq.next()).collect::<Vec<_>>();
        assert_eq!(&first[..2], &[1, 2]);
        assert!(!first.contains(&0) && first[254..256] == [255, 1]);
    }
}
