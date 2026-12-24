//! The terminal on standard input, and waiting for a key or another input.
use std::io;
use std::os::fd::{AsRawFd, RawFd};

unsafe extern "C" {
    fn wcwidth(character: libc::wchar_t) -> libc::c_int;
}

/// How the terminal was set, to put back.
#[derive(Clone, Copy)]
pub struct Settings(libc::termios);
impl Settings {
    /// An error: standard input is no terminal.
    pub fn now() -> io::Result<Self> {
        // SAFETY: tcgetattr fills the zeroed struct on success; the descriptor is borrowed.
        let mut settings: libc::termios = unsafe { std::mem::zeroed() };
        match unsafe { libc::tcgetattr(0, &mut settings) } {
            0 => Ok(Self(settings)),
            _ => Err(io::Error::last_os_error()),
        }
    }
    pub fn apply(&self) -> io::Result<()> {
        // SAFETY: the settings came from tcgetattr.
        match unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.0) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
    /// Each piece typed arrives at once and isn't shown by the terminal itself.
    pub fn unechoed(mut self) -> Self {
        self.0.c_lflag &= !(libc::ICANON | libc::ECHO);
        self
    }
    /// As [`Self::unechoed`], and Ctrl+S, Ctrl+Q, Enter and what is printed come through as
    /// they are. Ctrl+C still ends the program. A read never waits: with nothing typed it
    /// returns 0 bytes, so only [`Ready::closed`] says the terminal is gone.
    pub fn session(self) -> Self {
        let mut raw = self.unechoed();
        raw.0.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.0.c_oflag &= !libc::OPOST;
        raw.0.c_cc[libc::VMIN] = 0;
        raw.0.c_cc[libc::VTIME] = 0;
        raw
    }
    /// Every key comes through, Ctrl+C too.
    pub fn raw(mut self) -> Self {
        // SAFETY: changes only the struct it is given.
        unsafe { libc::cfmakeraw(&mut self.0) };
        self
    }
}
/// Columns and rows; 0 where the terminal doesn't say.
pub fn size() -> (usize, usize) {
    // SAFETY: ioctl writes the borrowed winsize structure.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut size) };
    (size.ws_col.into(), size.ws_row.into())
}
/// Drops what was typed and not yet read.
pub fn drop_typed() {
    // SAFETY: borrowed terminal descriptor, flush input only.
    unsafe { libc::tcflush(0, libc::TCIFLUSH) };
}
/// Standard input, for [`readable`].
pub const STDIN: RawFd = 0;
/// Waits up to `ms` (-1: without end) until one of `inputs` has something, or closed: which do,
/// and which have bytes to read. A negative input never does.
pub fn readable<const N: usize>(inputs: [RawFd; N], ms: i32) -> io::Result<[Ready; N]> {
    let mut fds = inputs.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // SAFETY: N valid pollfds; no ownership transfer.
    if unsafe { libc::poll(fds.as_mut_ptr(), N as libc::nfds_t, ms) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fds.map(|fd| Ready {
        any: fd.revents != 0,
        bytes: fd.revents & libc::POLLIN != 0,
        closed: fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0,
    }))
}
/// What [`readable`] saw on one input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ready {
    /// Something: bytes, or it closed.
    pub any: bool,
    pub bytes: bool,
    pub closed: bool,
}
/// What to give [`readable`] for an open socket or device.
pub fn input(open: &impl AsRawFd) -> RawFd {
    open.as_raw_fd()
}
/// Reads standard input past Rust's own buffer, which would hide bytes from [`readable`].
pub fn read(into: &mut [u8]) -> io::Result<usize> {
    // SAFETY: reads into valid storage of the length given.
    let count = unsafe { libc::read(0, into.as_mut_ptr().cast(), into.len()) };
    usize::try_from(count).map_err(|_| io::Error::last_os_error())
}
/// Each character with the cells it takes on screen.
pub fn cells(text: &str) -> Vec<(char, usize)> {
    use std::sync::OnceLock;
    // ponytail: native widths count code points; use grapheme-aware rendering if labels need joined emoji.
    static LOCALE: OnceLock<usize> = OnceLock::new();
    // Use a thread-local locale while measuring, without changing other workers' locale.
    let locale = *LOCALE.get_or_init(|| unsafe {
        libc::newlocale(
            libc::LC_CTYPE_MASK,
            c"C.UTF-8".as_ptr(),
            std::ptr::null_mut(),
        ) as usize
    }) as libc::locale_t;
    // SAFETY: the locale remains allocated for the process; restore this thread's previous locale.
    let previous = unsafe { libc::uselocale(locale) };
    let cells = text
        .chars()
        .map(|c| {
            let c = if c.is_control() { ' ' } else { c };
            let width = unsafe { wcwidth(c as libc::wchar_t) };
            (c, if width < 0 { 1 } else { width as usize })
        })
        .collect();
    unsafe { libc::uselocale(previous) };
    cells
}
