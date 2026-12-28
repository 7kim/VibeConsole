//! v9 ticket 15: keys, clicks and focus reports, read by crossterm. The wait itself stays
//! VibeConsole's own (`Terminal::next_typed`), since a pad press ends it too, and the login service
//! never gets here.
//!
//! Four things of crossterm 0.29 this stands on, read in its source:
//! - It keeps half a key until the rest comes, so the key after Alt+[ or Alt+O is lost with it.
//! - It keeps reading until a whole key arrived. A read that finds nothing must therefore return
//!   (`tty::Settings::session`), or half a key, as Alt+[ sends, would stop the session with its
//!   keys held.
//! - One read can hold several keys. They wait inside crossterm, where the terminal no longer
//!   shows them, so `more` asks again.
//! - A wait of no time at all never looks at those, so each has a small limit.
use super::Key;
use crossterm::event::{
    self, Event, KeyCode, KeyEventKind, KeyModifiers as With, MouseButton, MouseEventKind,
};
use std::io;
use std::time::Duration;

/// How long to look for a key that should be there; only spent when it isn't.
const LOOK: Duration = Duration::from_millis(5);

#[derive(Default)]
pub(super) struct Typed {
    /// The last look found a key, so crossterm may hold another.
    pub(super) more: bool,
    /// The last key came with Alt, so its `Key::Escape` isn't the Esc key.
    pub(super) alt: bool,
}
impl Typed {
    /// The next one, if the terminal has bytes or `more` is set.
    pub(super) fn next(&mut self) -> io::Result<Option<Event>> {
        self.more = event::poll(LOOK)?;
        let event = self.more.then(event::read).transpose()?;
        self.alt = matches!(&event, Some(Event::Key(key))
            if key.modifiers.contains(With::ALT) && key.code != KeyCode::Esc);
        Ok(event)
    }
    /// Drops the keys crossterm already read. A failure shows at the next read.
    pub(super) fn clear(&mut self) {
        while self.more && matches!(self.next(), Ok(Some(_))) {}
    }
}

/// What VibeConsole takes an event for; None: nothing was pressed.
pub(super) fn key(event: Event) -> Option<Key> {
    let key = match event {
        Event::FocusGained => return Some(Key::Focus(true)),
        Event::FocusLost => return Some(Key::Focus(false)),
        Event::Mouse(mouse) => {
            return Some(match mouse.kind {
                _ if !mouse.modifiers.is_empty() => Key::Other,
                // Counted from 1 here, from 0 there.
                MouseEventKind::Down(MouseButton::Left) => {
                    Key::Click(mouse.column.saturating_add(1), mouse.row.saturating_add(1))
                }
                MouseEventKind::ScrollUp => Key::Up,
                MouseEventKind::ScrollDown => Key::Down,
                _ => Key::Other,
            });
        }
        Event::Key(key) => key,
        _ => return None, // a new size: the next frame reads it itself
    };
    // v7.7 ticket 213: a repeat or a release, where the terminal reports them, is no press.
    if key.kind != KeyEventKind::Press
        || (key.modifiers).intersects(With::SUPER | With::HYPER | With::META)
    {
        return Some(Key::Other);
    }
    Some(match key.code {
        KeyCode::Enter => Key::Enter,
        KeyCode::Char(' ') if key.modifiers.contains(With::CONTROL) => Key::InvalidInput,
        KeyCode::Char(' ') => Key::Space,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Esc => Key::Escape,
        KeyCode::BackTab => Key::BackTab,
        // Alt with any other key arrives as Esc and that key.
        KeyCode::Char(_) | KeyCode::Tab | KeyCode::Backspace
            if key.modifiers.contains(With::ALT) =>
        {
            Key::Escape
        }
        KeyCode::Char(c) if key.modifiers.contains(With::CONTROL) => match c {
            's' => Key::CtrlS,
            'e' => Key::CtrlE,
            't' => Key::CtrlT,
            'h' => Key::Backspace,
            _ => Key::InvalidInput,
        },
        KeyCode::Char(c) => match u8::try_from(c) {
            Ok(byte @ 33..=126) => Key::Character(byte),
            _ if c.is_control() => Key::InvalidInput,
            _ => Key::Unicode(c),
        },
        KeyCode::Tab if key.modifiers.is_empty() => Key::Tab,
        KeyCode::Backspace if key.modifiers.is_empty() => Key::Backspace,
        KeyCode::PageUp if key.modifiers.is_empty() => Key::PageUp,
        KeyCode::PageDown if key.modifiers.is_empty() => Key::PageDown,
        _ => Key::Other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, MouseEvent};

    fn pressed(code: KeyCode, with: With) -> Option<Key> {
        key(Event::Key(KeyEvent::new(code, with)))
    }

    #[test]
    fn keys_are_what_the_menus_know() {
        let none = With::NONE;
        for (code, with, wanted) in [
            (KeyCode::Up, With::SHIFT, Key::Up),
            (KeyCode::Down, With::CONTROL, Key::Down),
            (KeyCode::Right, With::ALT, Key::Right),
            (KeyCode::Enter, With::CONTROL, Key::Enter),
            (KeyCode::Char(' '), none, Key::Space),
            (KeyCode::Char(' '), With::ALT, Key::Space),
            (KeyCode::Char(' '), With::CONTROL, Key::InvalidInput),
            (KeyCode::Esc, With::SHIFT, Key::Escape),
            (KeyCode::Tab, none, Key::Tab),
            (KeyCode::BackTab, With::SHIFT, Key::BackTab),
            (KeyCode::PageUp, none, Key::PageUp),
            (KeyCode::PageDown, none, Key::PageDown),
            (KeyCode::Backspace, none, Key::Backspace),
            (KeyCode::Char('h'), With::CONTROL, Key::Backspace),
            (KeyCode::Char('s'), With::CONTROL, Key::CtrlS),
            (KeyCode::Char('e'), With::CONTROL, Key::CtrlE),
            (KeyCode::Char('t'), With::CONTROL, Key::CtrlT),
            (KeyCode::Char('k'), With::CONTROL, Key::InvalidInput),
            (KeyCode::Char('x'), none, Key::Character(b'x')),
            (KeyCode::Char('X'), With::SHIFT, Key::Character(b'X')),
            (KeyCode::Char('é'), none, Key::Unicode('é')),
            (KeyCode::Char('x'), With::ALT, Key::Escape),
            (KeyCode::F(12), none, Key::Other),
            (KeyCode::Home, none, Key::Other),
            (KeyCode::Up, With::SUPER, Key::Other),
        ] {
            assert_eq!(pressed(code, with), Some(wanted), "{code:?} {with:?}");
        }
    }

    /// v7.7 ticket 213: a held or released Enter, where a terminal reports it, is no press.
    #[test]
    fn repeats_and_releases_are_no_press() {
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let event = KeyEvent::new_with_kind(KeyCode::Enter, With::NONE, kind);
            assert_eq!(key(Event::Key(event)), Some(Key::Other));
        }
        assert_eq!(key(Event::Resize(80, 24)), None);
        assert_eq!(key(Event::FocusLost), Some(Key::Focus(false)));
    }

    /// v7.7 ticket 159: a left click where it was, counted from 1; the wheel moves.
    #[test]
    fn a_left_click_and_the_wheel_count() {
        let mouse = |kind, modifiers| {
            let (column, row) = (11, 0);
            key(Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers,
            }))
        };
        let left = MouseEventKind::Down(MouseButton::Left);
        assert_eq!(mouse(left, With::NONE), Some(Key::Click(12, 1)));
        assert_eq!(mouse(left, With::SHIFT), Some(Key::Other));
        for other in [
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Right),
        ] {
            assert_eq!(mouse(other, With::NONE), Some(Key::Other));
        }
        assert_eq!(mouse(MouseEventKind::ScrollUp, With::NONE), Some(Key::Up));
        assert_eq!(
            mouse(MouseEventKind::ScrollDown, With::NONE),
            Some(Key::Down)
        );
    }
}
