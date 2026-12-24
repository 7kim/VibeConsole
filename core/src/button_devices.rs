//! Physical input used for enrollment and exclusive button-device ownership.
use crate::Result;
use crate::config::place::{at, clash};
pub use crate::system::button_devices::*;

pub const LIMIT: usize = 4;
/// The highest Linux key code (`KEY_MAX`).
pub const KEY_MAX: u16 = 0x2ff;
/// v7.9 ticket 333: the `Control::key` slot of keys picked on the user's own keyboard, after
/// the button devices'. That keyboard is never grabbed: the window extension catches only the
/// picked keys.
pub const KEYBOARD: u8 = LIMIT as u8;

/// v7.9 ticket 333: why key `code` can't be picked on the user's own keyboard, if it can't.
pub fn unpickable(code: u16) -> Option<&'static str> {
    Some(match code {
        29 | 42 | 54 | 56 | 97 | 100 | 125 | 126 => "Ctrl, Shift, Alt and Super stay as they are",
        58 | 69 | 70 => "the lock keys stay as they are",
        1 | 15 | 28 | 96 | 103 | 105 | 106 | 108 => {
            "VibeConsole's menus need Esc, Tab, Enter and the arrows"
        }
        0 | 248.. => "the desktop can't catch this key", // past XKB's 8-bit keycodes
        _ => return None,
    })
}

/// v7.9 ticket 333: a key ordinary typing needs (letters, digits, signs, Space, Backspace,
/// Delete), so picking it is confirmed first.
pub fn types_text(code: u16) -> bool {
    matches!(code, 2..=14 | 16..=27 | 30..=41 | 43..=53 | 57 | 86 | 111)
}

/// v7.9 ticket 41: a key's name as the user reads it: `KEY_KP7` is "Numpad 7".
pub fn key_name(code: u16) -> String {
    let raw = format!("{:?}", crate::key::Key(code));
    let Some(name) = raw
        .strip_prefix("KEY_")
        .or_else(|| raw.strip_prefix("BTN_"))
    else {
        return format!("Key {code}");
    };
    let (numpad, name) = match name.strip_prefix("KP") {
        Some(rest) if !rest.is_empty() => ("Numpad ", rest),
        _ => ("", name),
    };
    let mut chars = name.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    let rest = chars.as_str().to_ascii_lowercase();
    format!(
        "{numpad}{}{rest}",
        first.map(String::from).unwrap_or_default()
    )
}

#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: String,
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
    #[serde(deserialize_with = "crate::config::files::nullable")]
    pub serial: Option<String>,
}

impl Identity {
    pub fn label(&self) -> String {
        let link = match self.bus {
            3 => "USB",
            5 => "Bluetooth",
            _ => "input",
        };
        let serial = self
            .serial
            .as_deref()
            .map_or(String::new(), |s| format!(" · {s}"));
        format!(
            "{} · {link} {:04x}:{:04x}{serial}",
            self.name, self.vendor, self.product
        )
    }
}

pub fn validate(devices: &[Identity]) -> Result<()> {
    if devices.len() > LIMIT {
        return Err(format!("at most {LIMIT} button devices can be added").into());
    }
    let valid_text = |s: &str, limit| {
        !s.trim().is_empty() && s.len() <= limit && !s.chars().any(char::is_control)
    };
    for (i, id) in devices.iter().enumerate() {
        let serial = id.serial.as_ref();
        for (field, valid) in [
            ("bus", matches!(id.bus, 3 | 5)),
            ("name", valid_text(&id.name, 200)),
            ("serial", serial.is_none_or(|s| valid_text(s, 200))),
        ] {
            if !valid {
                return Err(at(format!("[{i}].{field}"))(
                    "invalid button device identity",
                ));
            }
        }
        if let Some(first) = devices[..i].iter().position(|other| {
            same_model(other, id)
                && (other.serial.is_none() || id.serial.is_none() || other.serial == id.serial)
        }) {
            let what = format!("can't tell a second {} from the one already added", id.name);
            return Err(clash(format!("[{first}]"), format!("[{i}]"), what));
        }
    }
    Ok(())
}

pub(crate) fn same_model(a: &Identity, b: &Identity) -> bool {
    (a.bus, a.vendor, a.product, &a.name) == (b.bus, b.vendor, b.product, &b.name)
}
