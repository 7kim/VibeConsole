//! Where a mapping applies (v9 ticket 10): an Akai program, an Xbox program's layer, another
//! MIDI device. In memory it says which; the files keep the number it always had
//! ([`Context::number`]), so no saved number changes meaning.
use crate::Result;

/// A number that is only ever in its range.
macro_rules! numbers {
    ($($(#[$about:meta])* $name:ident $low:literal..=$high:literal;)*) => {$(
        $(#[$about])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(u8);
        impl $name {
            pub const ALL: std::ops::RangeInclusive<u8> = $low..=$high;
            #[allow(unused_comparisons)] // a range from 0
            /// The nearest number in the range.
            pub const fn clamped(n: u8) -> Self {
                Self(if n < $low { $low } else if n > $high { $high } else { n })
            }
            pub const fn get(self) -> u8 {
                self.0
            }
        }
        impl TryFrom<u8> for $name {
            type Error = Box<dyn std::error::Error>;
            fn try_from(n: u8) -> Result<Self> {
                match Self::ALL.contains(&n) {
                    true => Ok(Self(n)),
                    false => Err(format!("{n} is not {}–{}", $low, $high).into()),
                }
            }
        }
    )*};
}
numbers! {
    /// One of a controller's 8 programs, from 0 (Program 1 is slot 0).
    Slot 0..=7;
    /// A context from before programs were verified, kept as it was saved.
    LegacyNo 8..=16;
    /// An Xbox program's layer.
    LayerNo 1..=8;
    /// Another MIDI device's place in the saved list, from 0.
    DeviceNo 0..=15;
}

/// What a mapping belongs to. Ordered by its saved number, so saved lists keep their order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Context {
    /// An Akai program.
    Akai(Slot),
    Legacy(LegacyNo),
    /// v7.9 ticket 41 (mappings.json v20): every button device's keys, one set beside whichever
    /// MIDI context; the control's channel says which saved device.
    Buttons,
    /// v7.9 ticket 36 (mappings.json v13): the answer layer, the Xbox buttons while Answer the
    /// waiting agent runs: one set for every program.
    Answer,
    /// v7 tickets 07, 09 and 115, v7.9 ticket 11: an Xbox program's layer, active beside
    /// whichever MIDI context.
    Xbox(Slot, LayerNo),
    /// Another MIDI device (v7), so its mappings never mix with the Akai's.
    Midi(DeviceNo),
}
/// The saved numbers: 0–7 Akai programs, 8–16 legacy, then from 174 up buttons, answer, Xbox
/// layers 3–8 (six a program, downwards from 223), Xbox layers 1 and 2 (two a program,
/// downwards from 239) and the MIDI devices.
const BUTTONS: u8 = 174;
const ANSWER: u8 = 175;
const XBOX_HIGH_LAYERS: u8 = 223;
const XBOX: u8 = 239;
const MIDI: u8 = 240;
/// The layers above 2 of one Xbox program.
const HIGH_LAYERS: u8 = 6;

impl Context {
    /// Akai Program 1, where a session starts.
    pub const FIRST: Self = Self::akai(0);
    /// Akai program `slot` (0–7).
    pub const fn akai(slot: u8) -> Self {
        Self::Akai(Slot::clamped(slot))
    }
    /// Xbox `program` (1–8), `layer` (1–8).
    pub const fn xbox(program: u8, layer: u8) -> Self {
        Self::Xbox(
            Slot::clamped(program.saturating_sub(1)),
            LayerNo::clamped(layer),
        )
    }
    /// The saved MIDI device at `index`.
    pub fn midi(index: usize) -> Self {
        Self::Midi(DeviceNo::clamped(u8::try_from(index).unwrap_or(u8::MAX)))
    }
    /// The number the files store.
    pub fn number(self) -> u8 {
        match self {
            Self::Akai(slot) => slot.get(),
            Self::Legacy(n) => n.get(),
            Self::Buttons => BUTTONS,
            Self::Answer => ANSWER,
            Self::Xbox(slot, layer) => match layer.get() {
                layer @ 1..=2 => XBOX - 2 * slot.get() - (layer - 1),
                layer => XBOX_HIGH_LAYERS - HIGH_LAYERS * slot.get() - (layer - 3),
            },
            Self::Midi(device) => MIDI + device.get(),
        }
    }
    /// The Akai program (0–7) this is, if it is one.
    pub fn slot(self) -> Option<u8> {
        match self {
            Self::Akai(slot) => Some(slot.get()),
            _ => None,
        }
    }
    /// The Xbox program (1–8) and layer (1–8) this is, if it is one.
    pub fn xbox_program(self) -> Option<(u8, u8)> {
        match self {
            Self::Xbox(slot, layer) => Some((slot.get() + 1, layer.get())),
            _ => None,
        }
    }
    /// The MIDI device's place in the saved list, if this is one.
    pub fn device(self) -> Option<usize> {
        match self {
            Self::Midi(device) => Some(device.get().into()),
            _ => None,
        }
    }
}
impl Default for Context {
    fn default() -> Self {
        Self::FIRST
    }
}
impl TryFrom<u8> for Context {
    type Error = Box<dyn std::error::Error>;
    fn try_from(n: u8) -> Result<Self> {
        Ok(match n {
            0..=7 => Self::akai(n),
            8..=16 => Self::Legacy(LegacyNo::clamped(n)),
            BUTTONS => Self::Buttons,
            ANSWER => Self::Answer,
            176..=XBOX_HIGH_LAYERS => {
                let below = XBOX_HIGH_LAYERS - n;
                Self::xbox(below / HIGH_LAYERS + 1, below % HIGH_LAYERS + 3)
            }
            224..=XBOX => Self::xbox((XBOX - n) / 2 + 1, (XBOX - n) % 2 + 1),
            MIDI..=u8::MAX => Self::Midi(DeviceNo::clamped(n - MIDI)),
            _ => return Err(format!("{n} is not a mapping context").into()),
        })
    }
}
impl Ord for Context {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.number().cmp(&other.number())
    }
}
impl PartialOrd for Context {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl serde::Serialize for Context {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_u8(self.number())
    }
}
impl<'de> serde::Deserialize<'de> for Context {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::try_from(u8::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every number a file may hold means what it did before the type: these are the numbers
    /// in saved files, written out.
    #[test]
    fn every_saved_number_keeps_its_meaning() {
        let mut named = vec![
            (0, Context::akai(0)),
            (7, Context::akai(7)),
            (174, Context::Buttons),
            (175, Context::Answer),
            (239, Context::xbox(1, 1)),
            (238, Context::xbox(1, 2)),
            (237, Context::xbox(2, 1)),
            (224, Context::xbox(8, 2)),
            (223, Context::xbox(1, 3)),
            (218, Context::xbox(1, 8)),
            (217, Context::xbox(2, 3)),
            (176, Context::xbox(8, 8)),
            (240, Context::midi(0)),
            (255, Context::midi(15)),
        ];
        named.sort_by_key(|(number, _)| *number);
        assert!(named.is_sorted_by_key(|(_, context)| *context));
        for (number, context) in named {
            assert_eq!(context.number(), number);
            assert_eq!(Context::try_from(number).unwrap(), context);
        }
        let known = (0..=u8::MAX).filter(|n| match Context::try_from(*n) {
            Ok(context) => {
                assert_eq!(context.number(), *n);
                true
            }
            Err(_) => false,
        });
        assert!(known.eq((0..=16).chain(174..=u8::MAX)));
    }
}
