//! This process, its user, and other processes.
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// This program, also after its file was replaced.
pub const THIS_PROGRAM: &str = "/proc/self/exe";

/// Where the kernel shows every process.
pub const PROCESSES: &str = "/proc";

/// The user this process acts as.
pub fn user() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}
/// Whether a program answers at this socket, without saying anything to it.
pub fn listens(socket: &std::path::Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}
pub fn exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}
/// A process's program name (its first 15 bytes) and the fields after it in its stat file.
fn stat(pid: u32) -> Option<(String, Vec<String>)> {
    stat_in(Path::new(PROCESSES), pid)
}
fn stat_in(processes: &Path, pid: u32) -> Option<(String, Vec<String>)> {
    let stat = std::fs::read_to_string(processes.join(format!("{pid}/stat"))).ok()?;
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let after = stat[close + 1..].split_whitespace().map(str::to_owned);
    Some((stat[open + 1..close].to_owned(), after.collect()))
}
/// A process's program name and its parent.
pub fn named(pid: u32) -> Option<(String, Option<u32>)> {
    let (name, after) = stat(pid)?;
    Some((name, after.get(1).and_then(|p| p.parse().ok())))
}
/// v9 ticket 163: whether program `name` runs a process itself: it is one of its parents, and the
/// process isn't in a terminal it opened. None: one of them can't be read. `processes`:
/// [`PROCESSES`]; tests: a made-up one.
pub fn runs(name: &str, processes: &Path, pid: u32) -> Option<bool> {
    let (_, mut at) = stat_in(processes, pid)?;
    let terminal = at.get(4)?.clone();
    for _ in 0..64 {
        let parent = at.get(1)?.parse().ok()?;
        if parent <= 1 {
            return Some(false);
        }
        let (found, after) = stat_in(processes, parent)?;
        if found == name {
            return Some(terminal == "0" || terminal == *after.get(4)?);
        }
        at = after;
    }
    None
}
/// The process that started this one.
pub fn parent() -> u32 {
    std::os::unix::process::parent_id()
}
/// The first process of the terminal a process runs in; None: it runs in none (a daemon).
pub fn terminal_leader(pid: u32) -> Option<u32> {
    let (_, after) = stat(pid)?;
    after.get(4).filter(|tty| *tty != "0")?;
    after.get(3)?.parse().ok()
}
/// When a process started, in the kernel's ticks: tells a reused id from the old process.
pub fn started(pid: u32) -> Option<u64> {
    stat(pid)?.1.get(19)?.parse().ok()
}
/// Whether `pid` still has start time `started`. None: no start was recorded (older session
/// files), so this does not ask whether the id is in use.
pub fn same_start(pid: u32, started: Option<u64>) -> bool {
    started.is_none_or(|at| self::started(pid) == Some(at))
}
/// What a process was started with, as `NAME=value` bytes; empty when it can't be read.
pub fn environment(pid: u32) -> Vec<Vec<u8>> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    environ.split(|b| *b == 0).map(<[u8]>::to_vec).collect()
}
/// The folder a process works in; None: it can't be read, or is gone.
pub fn folder(pid: u32) -> Option<String> {
    let folder = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    let folder = folder.is_dir().then_some(folder)?;
    folder.into_os_string().into_string().ok()
}
/// When the machine started.
pub fn booted() -> Option<SystemTime> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let secs = (stat.lines().find_map(|l| l.strip_prefix("btime "))?.trim())
        .parse()
        .ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}
/// Asks a child to end; it may finish what it is doing.
pub fn ask_to_end(child: &Child) {
    // SAFETY: the pid is our own child's, not yet waited for, so not reused.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
}
/// Ctrl+C in this terminal doesn't reach what `command` starts.
pub fn on_its_own(command: &mut Command) -> &mut Command {
    command.process_group(0)
}
/// Kills a child started [`on_its_own`], with everything it started.
pub fn kill_group(child: &Child) {
    // SAFETY: the group is our own child's, not yet waited for, so not reused.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
}
/// What `command` starts ends with this process, however that ends.
pub fn ends_with_us(command: &mut Command) {
    // SAFETY: prctl is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}
/// A closed output pipe ends this process quietly instead of failing its next line.
pub fn end_with_the_pipe() {
    // SAFETY: restores the default disposition before any output; no handler is installed.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    /// v9 ticket 163, on a made-up /proc. T3 Code 0.1.17's server names itself `t3`, seen both as
    /// `t3 serve` and as its app starts it; it starts agents through a helper, `t3` or `t3code`.
    #[test]
    fn a_program_runs_what_it_started_but_not_what_is_in_its_terminals() {
        let dir = std::env::temp_dir().join(format!("vc-parents-{}", std::process::id()));
        for (pid, name, parent, terminal) in [
            (10, "t3", 2, "0"),
            (11, "t3code", 10, "0"),
            (12, "claude", 11, "0"),
            (13, "bash", 10, "34817"),
            (14, "claude", 13, "34817"),
            // `t3 serve` in a terminal, and Claude beside it in the same one.
            (20, "t3", 21, "34818"),
            (21, "bash", 2, "34818"),
            (22, "codex", 20, "34818"),
            (23, "claude", 21, "34818"),
            (30, "claude", 31, "0"),
            (40, "claude", 40, "0"),
            (41, "claude", 42, "0"),
            (42, "my) t3 (x", 2, "0"),
            (2, "systemd", 1, "0"),
        ] {
            let at = dir.join(pid.to_string());
            std::fs::create_dir_all(&at).unwrap();
            let stat = format!("{pid} ({name}) S {parent} {pid} {pid} {terminal} -1 0");
            std::fs::write(at.join("stat"), stat).unwrap();
        }
        let runs = |pid| super::runs("t3", &dir, pid);
        assert_eq!((runs(12), runs(22)), (Some(true), Some(true)));
        assert_eq!([14, 23, 41].map(runs), [Some(false); 3]);
        // Itself gone, a parent gone, a loop.
        assert_eq!([99, 30, 40].map(runs), [None; 3]);
        std::fs::write(dir.join("12/stat"), "12 (claude) S").unwrap();
        assert_eq!(runs(12), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Stop ends what the child started too: the pipe they share closes at once.
    #[test]
    fn a_killed_group_takes_its_grandchildren() {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 30 & echo up; wait"]);
        command.stdout(std::process::Stdio::piped());
        let mut child = super::on_its_own(&mut command).spawn().unwrap();
        let mut out = child.stdout.take().unwrap();
        out.read_exact(&mut [0; 3]).unwrap();
        let start = std::time::Instant::now();
        super::kill_group(&child);
        child.wait().unwrap();
        out.read_to_end(&mut Vec::new()).unwrap();
        assert!(start.elapsed().as_secs() < 5);
    }
}
