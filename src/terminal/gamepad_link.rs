//! Plug and unplug of an Xbox controller. The last one leaving is a full transition; one
//! of several leaves the remaining pad's held keys and layer as they are.

use super::Terminal;
use crate::Result;

impl Terminal {
    /// A controller left. The last one is [`Terminal::gamepad_transition`]: held keys
    /// released, queued input drained, layer 1. While another stays, [`Pad::poll`] has
    /// already released only the controls that pad alone held.
    pub(super) fn xbox_disconnected(&mut self, name: String) -> Result<()> {
        self.refresh.link.forget();
        let remaining = self
            .gamepad
            .as_ref()
            .is_some_and(|pad| !pad.connected().is_empty());
        if remaining {
            let notice = format!("Xbox controller disconnected: {name}; held keys released");
            self.xbox_notice = notice.clone();
            self.notice = notice;
        } else {
            self.gamepad_transition(format!(
                "Xbox controller disconnected: {name}; held keys released"
            ))?;
        }
        self.open_button_light();
        Ok(())
    }
}
