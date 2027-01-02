//! Who owns a file, who may read it, and which file it is.
use std::fs::{DirBuilder, Metadata, OpenOptions, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A new file `options` makes is this user's alone.
pub fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    options.mode(0o600)
}
/// A new file `options` makes is a program anyone may run.
pub fn program(options: &mut OpenOptions) -> &mut OpenOptions {
    options.mode(0o755)
}
/// A new folder `builder` makes is this user's alone.
pub fn owner_only_dir(builder: &mut DirBuilder) -> &mut DirBuilder {
    builder.mode(0o700)
}
/// Gives an existing file to this user alone.
pub fn make_owner_only(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o600))
}
/// Permission bits `fs::write` gives a new file under this process's umask.
pub fn umask_mode() -> u32 {
    let mask = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("Umask:")
                    .and_then(|text| u32::from_str_radix(text.trim(), 8).ok())
            })
        })
        .unwrap_or(0o022);
    0o666 & !mask
}
/// Sets `path` to `mode`.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(mode))
}
/// Gives an existing folder to this user alone.
pub fn make_dir_owner_only(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o700))
}
/// Anyone may run (or, a folder, enter) `path`; only its owner may change it.
pub fn make_program(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(0o755))
}
/// A file (never a folder) that may be run.
pub fn is_program(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
/// This user's own.
pub fn is_mine(file: &Metadata) -> bool {
    file.uid() == super::process::user()
}
/// This user's own, and nobody else may even read it.
pub fn is_private(file: &Metadata) -> bool {
    is_mine(file) && file.mode() & 0o077 == 0
}
/// This user's own, and nobody else may change it.
pub fn only_i_write(file: &Metadata) -> bool {
    is_mine(file) && file.mode() & 0o022 == 0
}
pub fn is_socket(file: &Metadata) -> bool {
    file.file_type().is_socket()
}
/// Which file this is, whatever its name.
pub fn identity(file: &Metadata) -> (u64, u64) {
    (file.dev(), file.ino())
}
/// When the file or what is known of it last changed; a copied-back old date doesn't hide it.
pub fn changed(file: &Metadata) -> SystemTime {
    UNIX_EPOCH + Duration::new(file.ctime().max(0) as u64, file.ctime_nsec() as u32)
}
pub fn link(to: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}
/// Opening never waits for what is behind the file.
pub fn never_waits(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NONBLOCK)
}
/// Reading `open` gives what is there and never waits for more.
pub fn reads_never_wait(open: &impl AsRawFd) -> io::Result<()> {
    let fd = open.as_raw_fd();
    // SAFETY: a borrowed, open descriptor; only its nonblocking flag is added.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
/// Files this process makes from now on may be read by everyone.
pub fn new_files_are_readable() {
    // SAFETY: sets this process's file mode mask only.
    unsafe { libc::umask(0o022) };
}
