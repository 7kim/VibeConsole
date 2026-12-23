//! v7.7 ticket 204: why the run is paused. Every pause names its cause, and the cause is
//! shown on the screen (`PAUSED (…)`), written to the journal (ticket 203) and given in the
//! run state (ticket 224). Each cause is a variant, so its text lives in one place and a
//! pause can't be made with a misspelt or empty cause.

use std::fmt;

/// How the last Live row was opened: Enter on it, a click, or Find (it put the cursor there,
/// and Enter there pauses as `/pause`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Opener {
    #[default]
    Enter,
    Click,
    Find,
}

/// Why the run the user wanted is paused. `Display` gives the text the user reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PauseCause {
    /// Live's ❚❚ Pause, named by how it was opened.
    LivePause(Opener),
    /// The `pause` control-socket command.
    PauseCommand,
    /// v7.9 ticket 25: the VibeConsole combo tapped.
    Combo,
    /// v7.9 ticket 25: the VibeConsole combo held two seconds.
    PanicHold,
    /// A tick-time resume (Flow's or the combo's) whose service connection failed.
    FlowResumeFailed,
    ComboResumeFailed,
    ResetSettings,
    FlowRepair,
    FlowStartupFailed,
    FlowStartupStopped,
    BeforeListening,
    ButtonDeviceFailed,
    ControlSocketFailed,
    ActionRejected,
    KeyboardOutputFailed,
    ListeningOutputFailed,
    MidiStartFailed,
    MidiConnectFailed,
    MidiReconnectFailed,
    MidiInputLost,
    KnobRejected,
    ProfileChangeFailed,
    LightsFailed,
    XboxOnlyFailed,
    PianoNeedsRun,
    ServiceStopped,
    /// v9 ticket 39: the screen locked; the unlock resumes, and a resume it tried failed.
    ScreenLocked,
    UnlockResumeFailed,
    /// v7.7 ticket 226: a stop signal, named as the user knows it ("SIGINT (Ctrl+C)").
    Stopped(&'static str),
    /// v7.9 ticket 99: the stage an error names failed.
    StageFailed(vibeconsole_core::Stage),
}

impl fmt::Display for PauseCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::LivePause(Opener::Enter) => "Enter on Live ❚❚ Pause",
            Self::LivePause(Opener::Click) => "click on Live ❚❚ Pause",
            Self::LivePause(Opener::Find) => "/pause",
            Self::PauseCommand => "pause command",
            Self::Combo => "View + Menu",
            Self::PanicHold => "panic hold (View + Menu, 2 s)",
            Self::FlowResumeFailed => "resume after Flow failed",
            Self::ComboResumeFailed => "View + Menu resume failed",
            Self::ResetSettings => "Reset settings",
            Self::FlowRepair => "Start or repair Wispr Flow",
            Self::FlowStartupFailed => "automatic Flow startup failed",
            Self::FlowStartupStopped => "automatic Flow startup stopped",
            Self::BeforeListening => "release held keys before listening",
            Self::ButtonDeviceFailed => "button device input failed",
            Self::ControlSocketFailed => "control socket action failed",
            Self::ActionRejected => "action or feedback rejected",
            Self::KeyboardOutputFailed => "keyboard output failed",
            Self::ListeningOutputFailed => "listening keyboard output failed",
            Self::MidiStartFailed => "the MIDI device's start failed",
            Self::MidiConnectFailed => "MIDI connection failed",
            Self::MidiReconnectFailed => "MIDI reconnection failed",
            Self::MidiInputLost => "MIDI input lost",
            Self::KnobRejected => "knob or joystick event rejected",
            Self::ProfileChangeFailed => "app profile change failed",
            Self::LightsFailed => "status lights failed",
            Self::XboxOnlyFailed => "Xbox-only run failed",
            Self::PianoNeedsRun => "piano keys need Run confirmation",
            Self::ServiceStopped => "the login service stopped",
            Self::ScreenLocked => "the screen is locked",
            Self::UnlockResumeFailed => "resume after the unlock failed",
            Self::Stopped(signal) => return write!(f, "stopped by {signal}"),
            Self::StageFailed(stage) => return write!(f, "{stage} failed"),
        };
        f.write_str(text)
    }
}
