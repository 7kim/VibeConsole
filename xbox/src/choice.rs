//! v9 ticket 69: which controller on the cable to take, from the arguments and the list found.
use std::{fmt, fs, io, path::Path};

/// Held while a driver runs.
pub const LOCK: &str = "/run/vibeconsole-xbox.lock";

const USAGE: &str = "use --list, or --serial <serial> or --port <port> to choose a controller (--check only checks them, --trace prints every transfer); or install or uninstall alone, for the service";

/// Which controller to take.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Which {
    /// The first one found.
    #[default]
    First,
    Serial(String),
    /// The USB port as sysfs names it, e.g. `3-4.1`.
    Port(String),
    /// The USB bus and device number, as the service's instance is named, e.g. `003-051`.
    Device(u8, u8),
}

#[derive(Debug, Default)]
pub struct Options {
    /// Print what was found and take nothing.
    pub list: bool,
    /// Only say whether the driver could start: the arguments, the controller, no other driver.
    pub check: bool,
    /// v9 ticket 70, after the service: give the controller to the kernel driver if it has none.
    pub hand_back: bool,
    pub which: Which,
}

/// The driver's arguments, without the program's name. An unknown one is an error: a mistyped
/// `--serial` must not take the first controller.
pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let which: fn(String) -> Result<Which, String> = match arg.as_str() {
            "--list" => {
                options.list = true;
                continue;
            }
            "--check" => {
                options.check = true;
                continue;
            }
            "--hand-back" => {
                options.hand_back = true;
                continue;
            }
            "--trace" => continue, // read where transfers are made
            "--device" => device,
            "--serial" => |v| Ok(Which::Serial(v)),
            "--port" => |v| Ok(Which::Port(v)),
            _ => return Err(format!("arguments: {arg:?} is unknown; {USAGE}")),
        };
        let value = (args.next())
            .filter(|v| !v.is_empty() && !v.starts_with("--"))
            .ok_or_else(|| format!("arguments: {arg} needs a value; {USAGE}"))?;
        if options.which != Which::First {
            return Err(format!("arguments: choose one controller once; {USAGE}"));
        }
        options.which = which(value)?;
    }
    if options.list && options.which != Which::First {
        return Err(format!("arguments: --list takes no controller; {USAGE}"));
    }
    if options.hand_back && !matches!(options.which, Which::Device(..)) {
        return Err(format!("arguments: --hand-back needs --device; {USAGE}"));
    }
    Ok(options)
}

/// `--device`'s value, e.g. `003-051`.
fn device(value: String) -> Result<Which, String> {
    (value.split_once('-'))
        .and_then(|(bus, device)| Some(Which::Device(bus.parse().ok()?, device.parse().ok()?)))
        .ok_or_else(|| format!("arguments: --device {value:?} is not like 003-051; {USAGE}"))
}

/// An Xbox controller on USB.
#[derive(Clone, Debug)]
pub struct Found {
    /// Vendor and product.
    pub id: (u16, u16),
    pub bus: u8,
    pub device: u8,
    pub port: String,
    pub serial: Option<String>,
}
impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (vendor, product) = self.id;
        write!(
            f,
            "{vendor:04x}:{product:04x} bus {} device {} port {} serial {}",
            self.bus,
            self.device,
            self.port,
            // The device's own text, on root's terminal: no control characters.
            (self.serial.as_deref().unwrap_or("unknown")).escape_debug()
        )
    }
}

/// The place in `found` of the controller to take; an error when it isn't there, or when two
/// share the serial.
pub fn choose(found: &[Found], which: &Which) -> Result<usize, String> {
    if found.is_empty() {
        return Err("find: no Xbox controller on the cable (no GIP interface on USB)".into());
    }
    let matching = (found.iter().enumerate())
        .filter(|(_, f)| match which {
            Which::First => true,
            Which::Serial(serial) => f.serial.as_ref() == Some(serial),
            Which::Port(port) => f.port == *port,
            Which::Device(bus, device) => (f.bus, f.device) == (*bus, *device),
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let why = match (which, &matching[..]) {
        (Which::First, [first, ..]) | (_, [first]) => return Ok(*first),
        (Which::Serial(serial), []) => format!("no Xbox controller with serial {serial}"),
        (Which::Port(port), []) => format!("no Xbox controller on port {port}"),
        (Which::Device(bus, device), []) => {
            format!("no Xbox controller on USB bus {bus} device {device}")
        }
        _ => "more than one Xbox controller has that serial; use --port".into(),
    };
    let list = (found.iter())
        .map(|f| format!("\n  {f}"))
        .collect::<String>();
    Err(format!("find: {why}; nothing was taken. Found:{list}"))
}

/// One driver at a time: they would share the trigger motors' socket. The lock lasts as long as
/// the file returned. The lock file is owner-only. `check` asks whether it is held, making no
/// file, and needs the same rights as a driver run.
pub fn lock(path: &Path, check: bool) -> Result<Option<fs::File>, String> {
    let file = match check {
        true => fs::File::open(path),
        false => {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(path)
        }
    };
    let file = match file {
        Err(e) if check && e.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file.map_err(|e| format!("lock: {}: {e} (run it with sudo)", path.display()))?,
    };
    // Tighten through the open fd so a leftover 0644 file cannot stay readable, and a path
    // swap after open cannot chmod a different file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("lock: {}: {e}", path.display()))?;
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => {
            Err("lock: another vibeconsole-xbox is running; stop it first".into())
        }
        Err(fs::TryLockError::Error(e)) => Err(format!("lock: {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(port: &str, serial: Option<&str>) -> Found {
        Found {
            id: (0x045e, 0x0b12),
            bus: 3,
            device: 12,
            port: port.into(),
            serial: serial.map(Into::into),
        }
    }
    fn args(line: &str) -> Result<Options, String> {
        parse(line.split_whitespace().map(Into::into))
    }

    #[test]
    fn a_controller_is_chosen_by_serial_or_port_or_is_the_first() {
        let mut two = [found("3-4.1", Some("AAA1")), found("3-4.2", Some("BBB2"))];
        two[1].device = 13;
        for (line, chosen) in [
            ("", 0),
            ("--trace", 0),
            ("--serial BBB2", 1),
            ("--trace --serial AAA1", 0),
            ("--port 3-4.2", 1),
            ("--device 003-013", 1),
        ] {
            let which = args(line).unwrap().which;
            assert_eq!(choose(&two, &which), Ok(chosen), "{line}");
        }
    }

    #[test]
    fn one_that_is_not_there_is_refused_and_the_found_are_listed() {
        let two = [found("3-4.1", Some("AAA1")), found("3-4.2", None)];
        for (line, said) in [
            ("--serial AAA", "find: no Xbox controller with serial AAA"),
            ("--port 3-4", "find: no Xbox controller on port 3-4"),
        ] {
            let error = choose(&two, &args(line).unwrap().which).unwrap_err();
            assert_eq!(
                error,
                format!(
                    "{said}; nothing was taken. Found:\n  \
                     045e:0b12 bus 3 device 12 port 3-4.1 serial AAA1\n  \
                     045e:0b12 bus 3 device 12 port 3-4.2 serial unknown"
                )
            );
        }
        for line in ["", "--serial AAA1", "--port 3-4.1"] {
            let error = choose(&[], &args(line).unwrap().which).unwrap_err();
            assert!(
                error.starts_with("find: no Xbox controller on the cable"),
                "{error}"
            );
        }
    }

    #[test]
    fn two_with_the_same_serial_need_a_port() {
        let twins = [found("3-1", Some("0000")), found("3-2", Some("0000"))];
        let error = choose(&twins, &args("--serial 0000").unwrap().which).unwrap_err();
        assert!(
            error.contains("--port") && error.contains("port 3-2"),
            "{error}"
        );
        assert_eq!(choose(&twins, &Which::Port("3-2".into())), Ok(1));
    }

    /// A mistyped flag must not take whichever controller comes first.
    #[test]
    fn arguments_it_does_not_know_are_refused() {
        for line in [
            "--seral AAA1",
            "AAA1",
            "--serial",
            "--serial --trace",
            "--port",
            "--serial AAA1 --port 3-1",
            "--serial AAA1 --serial BBB2",
            "--list --serial AAA1",
            "--device 3",
            "--device 003-999",
            "--hand-back",
            "--hand-back --port 3-1",
        ] {
            let error = args(line).err().unwrap_or_else(|| panic!("{line}: taken"));
            assert!(error.starts_with("arguments: "), "{line}: {error}");
        }
        assert!(args("--list").unwrap().list);
        assert!(!args("").unwrap().list);
    }

    fn lock_file(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "vibeconsole-xbox-lock-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        path
    }

    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_second_driver_is_refused_while_one_runs() {
        let path = lock_file("held");
        assert!(lock(&path, true).unwrap().is_none() && !path.exists());
        let running = lock(&path, false).unwrap();
        for check in [true, false] {
            let error = lock(&path, check).unwrap_err();
            assert!(error.starts_with("lock: another"), "{error}");
        }
        drop(running);
        assert!(lock(&path, true).is_ok() && lock(&path, false).is_ok());
        fs::remove_file(path).unwrap();
    }

    /// A new lock file must not be readable by other local users: `flock(LOCK_EX)` works on a
    /// read-only fd, so a 0644 file lets anyone hold the driver lock.
    #[test]
    fn a_new_lock_file_is_owner_only() {
        let path = lock_file("new");
        let held = lock(&path, false).unwrap();
        assert_eq!(mode(&path), 0o600, "new lock file");
        drop(held);
        fs::remove_file(path).unwrap();
    }

    /// An older driver left the lock 0644. The next open tightens it through the open fd.
    #[test]
    fn an_existing_lock_file_is_tightened_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let path = lock_file("tighten");
        fs::write(&path, []).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(mode(&path), 0o644);
        let held = lock(&path, false).unwrap();
        assert_eq!(mode(&path), 0o600, "existing lock file");
        drop(held);
        fs::remove_file(path).unwrap();
    }

    /// `--check` asks whether another driver holds the lock, making no file, and still refuses
    /// a second holder. After a 0644 file is left behind, check tightens it too.
    #[test]
    fn check_makes_no_file_and_still_sees_a_held_lock() {
        use std::os::unix::fs::PermissionsExt;
        let path = lock_file("check");
        assert!(lock(&path, true).unwrap().is_none() && !path.exists());
        fs::write(&path, []).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let checked = lock(&path, true).unwrap();
        assert!(checked.is_some());
        assert_eq!(mode(&path), 0o600, "check tightens an existing lock file");
        drop(checked);
        let running = lock(&path, false).unwrap();
        let error = lock(&path, true).unwrap_err();
        assert!(error.starts_with("lock: another"), "{error}");
        drop(running);
        assert!(lock(&path, true).unwrap().is_some());
        fs::remove_file(path).unwrap();
    }

    /// The serial is the device's own text and goes to root's terminal.
    #[test]
    fn a_serial_cannot_send_control_characters_to_the_terminal() {
        let line = found("3-1", Some("A\x1b[2J")).to_string();
        assert!(!line.contains('\x1b'), "{line:?}");
    }
}
