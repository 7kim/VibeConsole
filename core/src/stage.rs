//! v9 ticket 12 (ADR 0007): the stage an error names, as a type. The message still reads
//! `<stage>: …`; [`Stage::split`] reads it back where an error crosses as text.

use std::fmt::{self, Display};

type Error = Box<dyn std::error::Error>;

macro_rules! stages {
    ($($name:ident $text:literal),+ $(,)?) => {
        /// Which part of the work failed; a paused session says it.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Stage { $($name),+ }
        impl Stage {
            const ALL: &[Self] = &[$(Self::$name),+];
            pub fn text(self) -> &'static str {
                match self { $(Self::$name => $text),+ }
            }
        }
    };
}
stages! {
    Validation "validation",
    ControllerIo "controller I/O",
    FileIo "file I/O",
    ConfigSave "config save",
    // v9 ticket 11: putting back the files a stopped save was replacing.
    ConfigRecovery "config recovery",
    MidiInput "MIDI input",
    // v7.9 ticket 206: the virtual keyboard, not the controller.
    KeyboardOutput "keyboard output",
    Process "process",
    PasswordStore "password store",
    Varlock "varlock",
    Crash "crash",
    // The keyboard Learn reads.
    Input "input",
    InstallWindowExtension "install: writing the window extension",
    InstallXboxDriver "install: updating the Xbox driver helper",
    Pkexec "pkexec",
    CheckFlow "check Wispr Flow",
    DictationProbe "Dictation health probe",
    ReadFocus "read window focus",
    OpenListening "open listening window",
    ListeningSocket "listening socket",
    ListeningResult "listening result",
    VerifyListening "verify listening window focus",
    ActivateListening "activate listening window",
    StartListening "start listening",
}

impl Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}
impl Stage {
    /// The stage `error` names, and the rest of its text.
    pub fn split(error: &impl Display) -> (Option<Self>, String) {
        let text = error.to_string();
        let found = Self::ALL.iter().find_map(|stage| {
            let rest = text.strip_prefix(stage.text())?.strip_prefix(": ")?;
            Some((*stage, rest.to_owned()))
        });
        match found {
            Some((stage, rest)) => (Some(stage), rest),
            None => (None, text),
        }
    }
}

/// v7.9 ticket 206: an error's text without the stage it names, for a message that says
/// the stage elsewhere (no "keyboard output: … keyboard output: …").
pub fn unstaged(error: &impl Display) -> String {
    Stage::split(error).1
}
/// v7.9 ticket 206: an error's stage (`default` if it names none) and the rest of its text,
/// so a message wrapping it keeps the inner, more exact stage.
pub fn split_stage(error: &impl Display, default: Stage) -> (Stage, String) {
    let (stage, rest) = Stage::split(error);
    (stage.unwrap_or(default), rest)
}
/// v7.9 ticket 206: `stage: error`, unless the error already names a stage (an inner, more
/// exact one is kept). For a module's public functions, so every error they return is staged.
pub fn staged<E: Display>(stage: Stage) -> impl Fn(E) -> Error {
    move |error| {
        let (stage, rest) = split_stage(&error, stage);
        format!("{stage}: {rest}").into()
    }
}
/// [`staged`], naming `what` it was at.
pub fn staged_at<E: Display>(stage: Stage, what: &'static str) -> impl Fn(E) -> Error {
    move |error| match Stage::split(&error) {
        (Some(_), _) => error.to_string().into(),
        (None, text) => format!("{stage}: {what}: {text}").into(),
    }
}
