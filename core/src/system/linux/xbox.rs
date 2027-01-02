//! The Xbox controller on Linux: its driver and light rule, what sysfs says of it, rumble, the
//! Share key, the headset's sound and the mouse its stick moves.
use crate::gamepad::*;

/// Where udev reads the administrator's rules.
pub const RULES: &str = "/etc/udev/rules.d";
/// The sound cards as the kernel lists them, [`headset_card`]'s input.
pub fn sound_cards() -> String {
    std::fs::read_to_string("/proc/asound/cards").unwrap_or_default()
}
/// [`switch_driver`] on this computer.
pub fn switch_driver_here(driver: &str, log: &mut dyn FnMut(&str)) -> crate::Result<String> {
    let mut run = run_program();
    let installed = xone_installed(&mut run);
    let loaded = std::fs::read_to_string("/proc/modules").unwrap_or_default();
    switch_driver(
        driver,
        std::path::Path::new("/etc/modprobe.d"),
        std::path::Path::new("/sys/bus/usb/drivers"),
        &loaded,
        installed,
        &mut run,
        log,
    )
}

/// v9 ticket 68: where VibeConsole's own Xbox driver listens while it holds a controller
/// (`xbox/src/triggers.rs`, which reads what [`ask_triggers`] sends; the two programs share no
/// code).
/// In this folder: `vibeconsole-xbox.sock` when run by hand, and (v9 ticket 70) `sock` in
/// `vibeconsole-xbox/<controller>/` for each controller its service holds.
pub const DRIVER_RUN: &str = "/run";
/// Where each driver in `run` listens; one that was killed by hand may have left its socket.
pub(crate) fn driver_sockets(run: &std::path::Path) -> Vec<std::path::PathBuf> {
    let service = std::fs::read_dir(run.join("vibeconsole-xbox"));
    let service = (service.into_iter().flatten().flatten()).map(|e| e.path().join("sock"));
    std::iter::once(run.join("vibeconsole-xbox.sock"))
        .chain(service)
        .filter(|socket| socket.exists())
        .collect()
}
/// v9 ticket 208: a driver's socket, connected, to ask for its controller's button light.
/// Connecting sends nothing.
pub(crate) fn driver_at(
    socket: &std::path::Path,
) -> std::io::Result<std::os::unix::net::UnixDatagram> {
    let client = std::os::unix::net::UnixDatagram::unbound()?;
    client.set_nonblocking(true)?;
    client.connect(socket)?;
    Ok(client)
}
/// Asks every driver listening in `run` for both triggers at `percent` for `ms`; false: none is
/// running. An error only when none took it.
pub(crate) fn ask_triggers(run: &std::path::Path, percent: u8, ms: u64) -> std::io::Result<bool> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let client = std::os::unix::net::UnixDatagram::unbound()?;
    client.set_nonblocking(true)?;
    let (mut sent, mut failed) = (false, None);
    for socket in driver_sockets(run) {
        match client.send_to(format!("triggers {percent} {ms}").as_bytes(), &socket) {
            Ok(_) => sent = true,
            Err(e) if matches!(e.kind(), NotFound | ConnectionRefused) => {}
            Err(e) => {
                let named = format!("{}: {e}", socket.display());
                failed = Some(std::io::Error::new(e.kind(), named));
            }
        }
    }
    match failed {
        Some(e) if !sent => Err(e),
        _ => Ok(sent),
    }
}
/// v9 ticket 70: what the link and driver lines call VibeConsole's own Xbox driver.
pub const OWN_DRIVER: &str = "VibeConsole's own driver";
/// [`mixed_drivers`] as the lines the driver page and `xbox-driver-switch` add.
pub fn mixed_text(mixed: &[String]) -> String {
    (mixed.iter().zip(1..))
        .map(|(driver, n)| format!("\nController {n}: {driver}"))
        .collect()
}
/// Whether a program (usbfs) holds an Xbox controller's GIP interface (ff/47/d0) in `sys`.
fn own_driver_holds_one(sys: &std::path::Path) -> bool {
    let held = std::fs::read_dir(sys.join("bus/usb/drivers/usbfs"));
    held.into_iter().flatten().flatten().any(|interface| {
        let is = |file: &str, value: &str| input_text(&interface.path(), file) == value;
        is("bInterfaceClass", "ff")
            && is("bInterfaceSubClass", "47")
            && is("bInterfaceProtocol", "d0")
    })
}
/// USB drivers in `sys` that have a controller now. VibeConsole's own driver takes only a
/// controller's first interface (`:1.0`), and xone stays on its audio one: that isn't xone's.
pub fn bound_drivers(sys: &std::path::Path) -> Vec<&'static str> {
    let drivers = sys.join("bus/usb/drivers");
    ["xpad", "xone-wired", "xone-dongle", "xone-gip"]
        .into_iter()
        .filter(|driver| {
            std::fs::read_dir(drivers.join(driver)).is_ok_and(|entries| {
                entries.flatten().any(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.split_once(':').is_some_and(|(device, _)| {
                        !drivers.join(format!("usbfs/{device}:1.0")).exists()
                    })
                })
            })
        })
        .collect()
}
/// The real inputs for `headset_status`: drivers in /sys with a device bound,
/// /proc/asound/cards, and whether an Xbox controller is on Bluetooth.
pub fn headset() -> String {
    let cards = sound_cards();
    let bluetooth = bluetooth_xbox(std::path::Path::new("/sys/class/input"));
    let sys = std::path::Path::new(crate::system::SYS);
    let mut bound = bound_drivers(sys);
    if own_driver_holds_one(sys) {
        bound.push(OWN_DRIVER);
    }
    headset_status(&bound, &cards, bluetooth)
}
/// v7 ticket 107: an input device in `dir` (/sys/class/input) named Xbox on bus 0005
/// (Bluetooth, linux/input.h `BUS_BLUETOOTH`).
pub fn bluetooth_xbox(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).unwrap_or_default();
            read("id/bustype").trim() == "0005" && read("name").to_lowercase().contains("xbox")
        })
    })
}
/// The sysfs input folder (canonical) of the controller named `name` with these ids, and its
/// bus. v7.8 tickets 06, 09.
pub(crate) fn input_dir(
    sys: &std::path::Path,
    name: &str,
    vendor: u16,
    product: u16,
) -> Option<(std::path::PathBuf, u16)> {
    let read = |dir: &std::path::Path, file: &str| {
        std::fs::read_to_string(dir.join(file)).map(|s| s.trim().to_owned())
    };
    let hex = |dir: &std::path::Path, file: &str| {
        read(dir, file)
            .ok()
            .and_then(|v| u16::from_str_radix(&v, 16).ok())
    };
    let inputs = std::fs::read_dir(sys.join("class/input"))
        .map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default();
    for input in inputs {
        if read(&input, "name").ok().as_deref() != Some(name.trim())
            || hex(&input, "id/vendor") != Some(vendor)
            || hex(&input, "id/product") != Some(product)
        {
            continue;
        }
        let Ok(dir) = std::fs::canonicalize(&input) else {
            continue;
        };
        return Some((dir, hex(&input, "id/bustype").unwrap_or(0)));
    }
    None
}
/// [`link`] for the controller named `name` with these ids, read from `sys` (`/sys`).
pub fn link_at(
    sys: &std::path::Path,
    name: &str,
    vendor: u16,
    product: u16,
) -> (Option<Link>, Option<String>) {
    input_dir(sys, name, vendor, product).map_or((None, None), |(dir, bus)| link_of(sys, &dir, bus))
}
/// [`link`] for the input at `dir` (canonical) on `bus`.
fn link_of(
    sys: &std::path::Path,
    dir: &std::path::Path,
    bus: u16,
) -> (Option<Link>, Option<String>) {
    let drivers = dir
        .ancestors()
        .filter_map(|a| std::fs::read_link(a.join("driver")).ok())
        .filter_map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|d| !d.starts_with("xone-gip-")) // xone's per-device part, not the link
        .collect::<Vec<_>>();
    // v9 ticket 70: our driver's virtual controller has the USB bus and no driver in /sys.
    let (link, driver) = link(bus, &drivers);
    let own = link == Some(Link::Usb) && driver.is_none() && own_driver_holds_one(sys);
    (link, if own { Some(OWN_DRIVER.into()) } else { driver })
}
/// v7.9 ticket 16: [`link_at`] for the first Xbox controller in `sys` (`/sys`), for the
/// driver page: on Bluetooth the driver comes from the HID side (xpadneo, microsoft,
/// hid-generic), on USB from the USB side. Its input devices share one parent, so any will do.
///
/// v9 ticket 210: with several, the first on a driver the page can switch, else the first.
pub fn xbox_link(sys: &std::path::Path) -> (Option<Link>, Option<String>) {
    let links = xbox_links(sys);
    let switchable = |(link, driver): &&(Option<Link>, Option<String>)| {
        *link == Some(Link::Usb) && matches!(driver.as_deref(), Some("xpad" | "xone"))
    };
    let first = links.iter().find(switchable).or(links.first());
    first.cloned().unwrap_or((None, None))
}
/// v9 ticket 210: the link and driver of each Xbox controller in `sys`.
fn xbox_links(sys: &std::path::Path) -> Vec<(Option<Link>, Option<String>)> {
    let (mut seen, mut links) = (Vec::new(), Vec::new());
    for input in inputs(sys) {
        let name = input_text(&input, "name");
        let Ok(dir) = std::fs::canonicalize(&input) else {
            continue;
        };
        // xpad writes "X-Box"; so does Steam for the virtual controllers it makes.
        let program = dir.parent().is_some_and(|p| p.ends_with("virtual/input"));
        let xbox = name.contains("Xbox") || (name.contains("X-Box") && !program);
        if !(xbox && crate::ours(&name)) {
            continue;
        }
        // One controller's inputs share its `input` folder; the virtual controllers of programs
        // (our driver's) all share one, so each of those is its own.
        let controller = match dir.parent() {
            Some(parent) if !program => parent.to_owned(),
            _ => dir.clone(),
        };
        if !seen.contains(&controller) {
            seen.push(controller);
            links.push(link_of(sys, &dir, input_id(&input, "id/bustype")));
        }
    }
    links
}
/// v9 ticket 210: each controller's driver and link as text, when two of them differ; else
/// nothing, as [`xbox_link`] says it all.
pub fn mixed_drivers(sys: &std::path::Path) -> Vec<String> {
    let links = xbox_links(sys);
    if links.windows(2).all(|pair| pair[0] == pair[1]) {
        return Vec::new();
    }
    let text = |(link, driver): (Option<Link>, Option<String>)| {
        let driver = driver.as_deref().unwrap_or("an unknown driver").to_owned();
        link.map_or(driver.clone(), |link| format!("{driver} ({link})"))
    };
    links.into_iter().map(text).collect()
}
/// The inputs in `sys` (`/sys`), by number: input3 before input10.
pub(crate) fn inputs(sys: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut inputs = std::fs::read_dir(sys.join("class/input"))
        .map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>())
        .unwrap_or_default();
    let number = |p: &std::path::PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        name.strip_prefix("input")
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    };
    inputs.sort_by_key(number);
    inputs
}
pub(crate) fn input_text(input: &std::path::Path, file: &str) -> String {
    std::fs::read_to_string(input.join(file))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}
pub(crate) fn input_id(input: &std::path::Path, file: &str) -> u16 {
    u16::from_str_radix(&input_text(input, file), 16).unwrap_or(0)
}
/// v9 ticket 85: whether an input lists FF_RUMBLE, all VibeConsole's rumble needs. Its
/// force-feedback bits are a sysfs bitmap of hex words, one `long` each, the highest first:
/// xpadneo on Bluetooth has `10000 0` (22 Dec 2026).
// ponytail: assumes a 64-bit kernel; a 32-bit one would need 32-bit words.
pub(crate) fn takes_rumble(input: &std::path::Path) -> bool {
    let bit = usize::from(evdev::FFEffectCode::FF_RUMBLE.0);
    input_text(input, "capabilities/ff")
        .split_whitespace()
        .rev()
        .nth(bit / 64)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (bit % 64) & 1 == 1)
}
/// v9 ticket 85: the event devices of `pads` (name, vendor and product, as gilrs reads them)
/// that take rumble. Two of the same controller are both found.
pub(crate) fn rumble_nodes(
    sys: &std::path::Path,
    pads: &[(String, u16, u16)],
) -> Vec<std::path::PathBuf> {
    inputs(sys)
        .into_iter()
        .filter(|input| {
            let (name, vendor, product) = (
                input_text(input, "name"),
                input_id(input, "id/vendor"),
                input_id(input, "id/product"),
            );
            pads.iter()
                .any(|(n, v, p)| n.trim() == name && (*v, *p) == (vendor, product))
                && takes_rumble(input)
        })
        .filter_map(|input| {
            std::fs::read_dir(input)
                .ok()?
                .flatten()
                .map(|e| e.file_name())
                .find(|n| n.to_string_lossy().starts_with("event"))
                .map(|event| std::path::Path::new("/dev/input").join(event))
        })
        .collect()
}
/// v9 tickets 54 and 85: whether VibeConsole's rumble reaches an Xbox controller in `sys`
/// (`/sys`), from its force-feedback bits.
pub fn rumble_status(sys: &std::path::Path) -> String {
    // Each controller's own input ("Xbox" or xpad's "X-Box", any case; its Keyboard, Mouse
    // and Consumer Control parts have no rumble).
    let pads = inputs(sys)
        .into_iter()
        .map(|input| (input_text(&input, "name"), input))
        .filter(|(name, _)| {
            let lower = name.to_lowercase();
            (lower.contains("xbox") || lower.contains("x-box"))
                && crate::ours(name)
                && !["Keyboard", "Mouse", "Consumer Control"]
                    .iter()
                    .any(|p| name.ends_with(p))
        })
        .collect::<Vec<_>>();
    // VibeConsole's rumble plays on every controller that takes it: one is enough.
    if pads.iter().any(|(_, input)| takes_rumble(input)) {
        return "Xbox rumble: available".into();
    }
    let Some((name, input)) = pads.first() else {
        return "Xbox rumble: no Xbox controller connected".into();
    };
    let (vendor, product) = (input_id(input, "id/vendor"), input_id(input, "id/product"));
    let driver = link_at(sys, name, vendor, product)
        .1
        .unwrap_or_else(|| "its driver".into());
    format!("Xbox rumble: unavailable: the controller ({driver}) has no force feedback")
}
/// v9 ticket 85: a rumble effect in one controller; dropping it erases it there.
pub(crate) trait Motor {
    fn play(&mut self) -> std::io::Result<()>;
    fn stop(&mut self) -> std::io::Result<()>;
}
impl Motor for evdev::FFEffect {
    fn play(&mut self) -> std::io::Result<()> {
        evdev::FFEffect::play(self, 1)
    }
    fn stop(&mut self) -> std::io::Result<()> {
        evdev::FFEffect::stop(self)
    }
}
/// Puts an effect in the controller at an event device, not yet playing.
pub(crate) type Upload =
    fn(&std::path::Path, evdev::FFEffectData) -> std::io::Result<Box<dyn Motor>>;
pub(crate) fn upload(
    node: &std::path::Path,
    effect: evdev::FFEffectData,
) -> std::io::Result<Box<dyn Motor>> {
    let mut device = evdev::raw_stream::RawDevice::open(node)?;
    Ok(Box::new(device.upload_ff_effect(effect)?))
}
/// How long Test rumble waits for the controllers to answer, all together: a uinput driver
/// that hangs holds an upload for up to 30 s, in the kernel. Other rumbles never wait.
pub(crate) const RUMBLE_ANSWER: std::time::Duration = std::time::Duration::from_millis(500);
/// v9 ticket 85: one controller's rumble, on its own thread until its length is over or this is
/// dropped; then it is stopped and erased there. Dropping never waits: held keys come first.
pub(crate) struct Playing {
    pub(crate) node: std::path::PathBuf,
    _stop: std::sync::mpsc::Sender<()>,
    /// The thread's word that its rumble plays, or why not.
    pub(crate) told: std::sync::mpsc::Receiver<std::io::Result<()>>,
}
impl Playing {
    pub(crate) fn start(
        upload: Upload,
        node: std::path::PathBuf,
        magnitude: u16,
        ms: u64,
    ) -> std::io::Result<Self> {
        use std::sync::mpsc::{TryRecvError, channel};
        let effect = evdev::FFEffectData {
            direction: 0,
            trigger: evdev::FFTrigger::default(),
            replay: evdev::FFReplay {
                length: u16::try_from(ms).unwrap_or(u16::MAX),
                delay: 0,
            },
            kind: evdev::FFEffectKind::Rumble {
                strong_magnitude: magnitude,
                weak_magnitude: 0,
            },
        };
        let (stop, stopped) = channel::<()>();
        let (tell, told) = channel();
        let at = node.clone();
        std::thread::Builder::new()
            .name("rumble".into())
            .spawn(move || {
                let mut motor = match upload(&at, effect) {
                    Ok(motor) => motor,
                    Err(error) => return drop(tell.send(Err(error))),
                };
                // Ended while the upload hung: it never plays.
                if stopped.try_recv() == Err(TryRecvError::Disconnected) {
                    return;
                }
                let played = motor.play();
                let plays = played.is_ok();
                let _ = tell.send(played);
                if plays {
                    let _ = stopped.recv_timeout(std::time::Duration::from_millis(ms));
                    let _ = motor.stop(); // unplugged: nothing left to stop
                }
            })?;
        Ok(Self {
            node,
            _stop: stop,
            told,
        })
    }
}
/// v7.8 ticket 09: xpadneo's selected profile (`ABS_PROFILE`, its raw value) when the device
/// reports one; read only, from the controller's event device.
pub fn profile_at(sys: &std::path::Path, name: &str, vendor: u16, product: u16) -> Option<i32> {
    const ABS_PROFILE: u16 = 0x21;
    let (dir, _) = input_dir(sys, name, vendor, product)?;
    let event = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("event"))?;
    let device = evdev::Device::open(std::path::Path::new("/dev/input").join(event)).ok()?;
    let reports = device
        .supported_absolute_axes()
        .is_some_and(|a| a.contains(evdev::AbsoluteAxisCode(ABS_PROFILE)));
    let profile = reports
        .then(|| device.get_abs_state().ok())
        .flatten()
        .and_then(|axes| axes.get(usize::from(ABS_PROFILE)).map(|a| a.value));
    // v9 ticket 119: the kernel makes a close wait (`evdev_detach_client`'s `synchronize_rcu`;
    // 8 ms, up to 17, emulated), and the session asks twice a second: presses never wait for it.
    let _ = std::thread::Builder::new().spawn(move || drop(device));
    profile
}
/// v7.8 ticket 81: BlueZ's `org.bluez.Battery1` `Percentage` for one device object path,
/// read through `run` (a property read only). None: no level, or the read failed.
pub(crate) fn read_level(run: &mut Runner, path: &str) -> Option<u8> {
    // gdbus prints `(<byte 0x43>,)`; an absent Percentage (level unknown) is an error.
    let reply = run(&[
        "gdbus",
        "call",
        "--system",
        "--timeout",
        "1",
        "--dest",
        "org.bluez",
        "--object-path",
        path,
        "--method",
        "org.freedesktop.DBus.Properties.Get",
        "org.bluez.Battery1",
        "Percentage",
    ]);
    let hex = reply
        .ok()?
        .split_once("<byte 0x")?
        .1
        .split_once('>')?
        .0
        .to_owned();
    u8::from_str_radix(&hex, 16).ok().filter(|n| *n <= 100)
}
/// xone's modules, dependents first (its `dkms.conf`), so `modprobe -r -a` can unload them.
pub const XONE_MODULES: [&str; 9] = [
    "xone_gip_gamepad",
    "xone_gip_headset",
    "xone_gip_chatpad",
    "xone_gip_madcatz_strat",
    "xone_gip_madcatz_glam",
    "xone_gip_pdp_jaguar",
    "xone_wired",
    "xone_dongle",
    "xone_gip",
];
/// VibeConsole's own modprobe file: present only while xpad is chosen over an installed xone.
pub const DRIVER_FILE: &str = "vibeconsole-xbox-driver.conf";
/// xone's blacklist (its `install.sh`), set aside while xpad is chosen.
pub const XONE_FILE: &str = "xone-blacklist.conf";
pub(crate) const XONE_OFF: &str = "xone-blacklist.conf.vibeconsole-off";
/// v7 ticket 129, run as root (`pkexec vibeconsole xbox-driver <xpad|xone>`). First the
/// controller is unbound from the old driver (its sound card goes with it, so PipeWire lets
/// go), then the new driver is loaded and bound to it, and only then is the choice saved so
/// it survives a reboot: modprobe's `blacklist` stops only automatic loading, so xpad writes
/// `DRIVER_FILE` (blacklisting xone) and sets xone's own blacklist of xpad aside; xone undoes
/// both. Unloading the old modules is best effort: one still in use stays loaded, bound to
/// nothing. A failed load binds the controller back to the old driver. `etc` is
/// /etc/modprobe.d, `usb` /sys/bus/usb/drivers, `loaded` the text of /proc/modules. Never
/// installs, builds or signs a driver. Errors name their stage. v7.9 ticket 70: xpad is
/// refused while the xone dongle holds an interface (the dongle works only with xone).
/// v7.9 ticket 279: `log` gets one line per stage before it runs, then the result or error,
/// so after a freeze the journal shows the last stage reached. Lines name the stage and the
/// driver only; `log` can't fail the switch.
pub fn switch_driver(
    driver: &str,
    etc: &std::path::Path,
    usb: &std::path::Path,
    loaded: &str,
    xone_installed: bool,
    run: &mut dyn FnMut(&[&str]) -> crate::Result<String>,
    log: &mut dyn FnMut(&str),
) -> crate::Result<String> {
    if !matches!(driver, "xpad" | "xone") {
        return Err("xbox-driver: choose xpad or xone".into());
    }
    let mut stage = |line: &str| log(&format!("Xbox driver switch to {driver}: {line}"));
    let result = switch_stages(driver, etc, usb, loaded, xone_installed, run, &mut stage);
    match &result {
        Ok(done) => stage(&format!("read back: {done}")),
        Err(error) => stage(&format!("failed: {error}")),
    }
    result
}
pub(crate) fn switch_stages(
    driver: &str,
    etc: &std::path::Path,
    usb: &std::path::Path,
    loaded: &str,
    xone_installed: bool,
    run: &mut dyn FnMut(&[&str]) -> crate::Result<String>,
    stage: &mut dyn FnMut(&str),
) -> crate::Result<String> {
    if driver == "xone" && !xone_installed {
        return Err("xbox-driver: unavailable: xone isn't installed (github.com/dlundqvist/xone; install it yourself)".into());
    }
    let bound = |dir: &str| {
        let mut interfaces = std::fs::read_dir(usb.join(dir))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.contains(':'))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        interfaces.sort();
        interfaces
    };
    // v7.9 ticket 70: the xone dongle has no xpad driver; refuse before anything changes.
    if driver == "xpad" && !bound("xone-dongle").is_empty() {
        return Err("xbox-driver: link: unavailable while the USB dongle is in use: it works only with xone, and xpad would turn it off; nothing changed".into());
    }
    // v7.9 ticket 132: nor xone, when only the dongle is in use: it already runs on xone.
    if driver == "xone" && !bound("xone-dongle").is_empty() && bound("xpad").is_empty() {
        return Err("xbox-driver: link: the USB dongle already runs on xone and no controller is on xpad: nothing to switch; nothing changed".into());
    }
    let (old, from, to, module) = if driver == "xpad" {
        ("xone", "xone-wired", "xpad", "xpad")
    } else {
        ("xpad", "xpad", "xone-wired", "xone_wired")
    };
    let interfaces = bound(from);
    let attach = |dir: &str, file: &str| {
        for interface in &interfaces {
            std::fs::write(usb.join(dir).join(file), interface)?;
        }
        std::io::Result::Ok(())
    };
    let names = interfaces.join(", ");
    stage(&format!("unbind {names} from {from}"));
    attach(from, "unbind").map_err(|e| format!("xbox-driver: unbind: {e}"))?;
    stage(&format!("load {module}"));
    if let Err(e) = run(&["modprobe", module]) {
        stage(&format!("rebind {names} to {from}"));
        let back = match attach(from, "bind") {
            Ok(()) => format!("the controller is back on {old}"),
            Err(_) => "replug the controller".to_owned(),
        };
        return Err(format!("xbox-driver: load: {e}; {back}").into());
    }
    // Loading binds a free controller; an already loaded driver needs telling.
    stage(&format!("bind {names} to {to}"));
    for interface in &interfaces {
        if !usb.join(to).join(interface).exists() {
            let _ = std::fs::write(usb.join(to).join("bind"), interface);
        }
    }
    let loaded = loaded
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect::<Vec<_>>();
    let mut unload = vec!["modprobe", "-r", "-a"];
    if driver == "xpad" {
        unload.extend(XONE_MODULES.iter().filter(|m| loaded.contains(m)));
    } else if loaded.contains(&"xpad") {
        unload.push("xpad");
    }
    if unload.len() > 3 {
        stage(&format!("unload {}", unload[3..].join(" ")));
    }
    let note = if unload.len() > 3 && run(&unload).is_err() {
        format!("; some {old} modules stay loaded until a reboot (they hold nothing)")
    } else {
        String::new()
    };
    let save = |e: std::io::Error| format!("xbox-driver: save: {e}");
    stage(&format!("save in {}", etc.display()));
    if driver == "xpad" {
        if xone_installed {
            crate::actions::write_atomic(
                &etc.join(DRIVER_FILE),
                "# Written by VibeConsole (Settings -> Xbox tuning -> Xbox driver: xpad).\n\
                 blacklist xone_wired\nblacklist xone_dongle\nblacklist xone_gip\n",
            )
            .map_err(|e| format!("xbox-driver: save: {e}"))?;
        }
        if etc.join(XONE_FILE).exists() {
            std::fs::rename(etc.join(XONE_FILE), etc.join(XONE_OFF)).map_err(save)?;
        }
    } else {
        if etc.join(XONE_OFF).exists() {
            std::fs::rename(etc.join(XONE_OFF), etc.join(XONE_FILE)).map_err(save)?;
        }
        match std::fs::remove_file(etc.join(DRIVER_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(save(e).into()),
            _ => {}
        }
    }
    // v7.9 ticket 243: read back what the new driver holds; never "switched" when it didn't
    // take the controller (seen 10 Dec 2026: xone_wired loaded, no client until a replug).
    let held = bound(to);
    let missing = (interfaces.iter())
        .filter(|i| !held.contains(i))
        .map(String::as_str)
        .collect::<Vec<_>>();
    if held.is_empty() || !missing.is_empty() {
        let holds = if held.is_empty() {
            "nothing".to_owned()
        } else {
            held.join(", ")
        };
        let not = match missing.is_empty() {
            true => String::new(),
            false if held.is_empty() => format!(" (the controller is {})", missing.join(", ")),
            false => format!(", not {}", missing.join(", ")),
        };
        return Ok(format!(
            "Asked for {driver} (saved for the next replug and reboot), but {to} holds {holds}{not}, \
             read back from {}; replug the controller so {driver} picks it up{note}",
            usb.join(to).display()
        ));
    }
    // v7.9 ticket 245: xone bound the interfaces but the controller may not announce itself
    // (no GIP client, seen 10 Dec 2026). Re-enumerate its own USB device, as a replug would.
    if driver == "xone" && !gip_client(usb, to, &held, ANNOUNCE_TRIES) {
        let devices = usb.parent().unwrap_or(usb).join("devices");
        let mut ports = (held.iter())
            .filter_map(|i| i.split(':').next())
            .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit() || "-.".contains(c)))
            .collect::<Vec<_>>();
        ports.dedup();
        let missing = format!(
            "{to} holds {} but no controller announced itself; replug the controller{note}",
            held.join(", ")
        );
        for &port in &ports {
            stage(&format!("re-enumerate USB device {port}"));
            let authorized = devices.join(port).join("authorized");
            let off = std::fs::write(&authorized, "0");
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
            // Always authorized again, even when switching off failed.
            let on = std::fs::write(&authorized, "1");
            if let Err(e) = off.and(on) {
                return Err(format!("xbox-driver: re-enumerate: {e}; {missing}").into());
            }
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
        }
        if gip_client(usb, to, &held, ANNOUNCE_TRIES) {
            return Ok(format!(
                "Xbox driver switched to {driver} (the controller was re-enumerated so {driver} picked it up){note}"
            ));
        }
        // v7.9 ticket 296: re-enumerating wasn't enough (13 Dec 2026, CLI and page): switch the
        // controller's own hub port off and on, as a replug would (the kernel's port `disable`;
        // power too, on hubs that switch it). Always switched on again.
        // Every way out is Ok: xone is loaded, bound and saved by now, so a port that can't
        // be switched is named, never "not switched".
        let asked = format!("Asked for {driver} (saved)");
        let mut cycled = Vec::new();
        for &port in &ports {
            let Some(dir) = hub_port(&devices, port).filter(|d| d.join("disable").exists()) else {
                stage(&format!(
                    "USB port of {port}: no port control here; skipped"
                ));
                continue;
            };
            let name = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let disable = dir.join("disable");
            stage(&format!("switch USB port {name} off and on"));
            if let Err(e) = std::fs::write(&disable, "1") {
                return Ok(format!(
                    "{asked}, re-enumerated the controller, but {missing} (its USB port {name} \
                     couldn't be switched off: {e})"
                ));
            }
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
            // Off long enough for the controller to notice, as a replug would.
            std::thread::sleep(PORT_OFF);
            // Always switched on again: a port left off stays off across a replug.
            let mut on = std::fs::write(&disable, "0");
            for _ in 0..2 {
                if on.is_ok() {
                    break;
                }
                let _ = run(&["udevadm", "settle", "--timeout=5"]);
                on = std::fs::write(&disable, "0");
            }
            if let Err(e) = on {
                stage(&format!("USB port {name} stays off: {e}"));
                return Ok(format!(
                    "{asked}, but its USB port {name} is still switched off ({e}), so a replug \
                     won't bring the controller back: as root, write 0 to {}, or restart the \
                     computer",
                    disable.display()
                ));
            }
            let _ = run(&["udevadm", "settle", "--timeout=5"]);
            cycled.push((port, name));
        }
        if cycled.is_empty() {
            return Ok(format!(
                "{asked}, re-enumerated the controller, but {missing}"
            ));
        }
        stage("wait for the controller to announce itself");
        if !gip_client(usb, to, &held, PORT_TRIES) {
            // A hub that only disconnects (no power switching) may not see it come back.
            let gone = (cycled.iter())
                .filter(|(port, _)| !devices.join(port).exists())
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>();
            return Ok(match gone.is_empty() {
                true => format!("{asked}, switched its USB port off and on, but {missing}"),
                false => format!(
                    "{asked}, switched its USB port {} off and on, but the controller didn't \
                     come back on it; replug the controller{note}",
                    gone.join(", ")
                ),
            });
        }
        return Ok(format!(
            "Xbox driver switched to {driver} (its USB port was switched off and on so {driver} picked the controller up){note}"
        ));
    }
    Ok(format!("Xbox driver switched to {driver}{note}"))
}
/// v7.9 ticket 245: tries of 100 ms for the controller to announce itself (2 s); ticket 296:
/// after its port was switched off and on, 8 s (it enumerates again first). Short in tests.
pub(crate) const ANNOUNCE_TRIES: u32 = if cfg!(test) { 2 } else { 20 };
pub(crate) const PORT_TRIES: u32 = if cfg!(test) { 2 } else { 80 };
/// v7.9 ticket 296: how long the controller's port stays off before it is switched on again.
pub(crate) const PORT_OFF: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 0 } else { 1000 });
/// v7.9 ticket 296: the hub port a USB device (`3-4.1`, or `3-4` on a root hub) is plugged
/// into, under `devices` (/sys/bus/usb/devices): `3-4:1.0/3-4-port1`, `3-0:1.0/usb3-port4`.
pub fn hub_port(devices: &std::path::Path, device: &str) -> Option<std::path::PathBuf> {
    let (hub, port) = match device.rsplit_once('.') {
        Some((hub, port)) => (hub.to_owned(), port),
        None => {
            let (bus, port) = device.split_once('-')?;
            (format!("{bus}-0"), port)
        }
    };
    if !port.chars().all(|c| c.is_ascii_digit()) || port.is_empty() {
        return None;
    }
    let name = match hub.strip_suffix("-0") {
        Some(bus) => format!("usb{bus}-port{port}"),
        None => format!("{hub}-port{port}"),
    };
    Some(devices.join(format!("{hub}:1.0")).join(name))
}
/// v7.9 ticket 245: whether a GIP client (`gip0/gip0.0`) sits under any of these interfaces of
/// `driver` in `usb` (/sys/bus/usb/drivers), waiting up to `tries` × 100 ms to announce.
pub(crate) fn gip_client(
    usb: &std::path::Path,
    driver: &str,
    interfaces: &[String],
    tries: u32,
) -> bool {
    let gip = |dir: &std::path::Path| {
        (std::fs::read_dir(dir).into_iter().flatten().flatten())
            .filter(|e| e.file_name().to_string_lossy().starts_with("gip"))
            .map(|e| e.path())
            .collect::<Vec<_>>()
    };
    for _ in 0..tries {
        let found = interfaces.iter().any(|i| {
            gip(&usb.join(driver).join(i)).iter().any(|adapter| {
                (gip(adapter).iter()).any(|c| {
                    c.file_name()
                        .is_some_and(|n| n.to_string_lossy().contains('.'))
                })
            })
        });
        if found {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}
/// v7 ticket 130: VibeConsole's udev rule that lets the `input` group (the user is in it to
/// read controllers) write xone's controller light. udev runs `RUN+=` programs with the
/// device's sysfs path in `%p` (udev(7)); the same pattern as github.com/medusalix/xone's
/// "LED control" rule and ublue-os/bazzite#5315.
pub const LIGHT_RULE_FILE: &str = "70-vibeconsole-xbox-light.rules";
pub const LIGHT_RULE: &str = "# Written by VibeConsole (Settings -> Xbox tuning -> Install the light rule).\n\
ACTION==\"add\", SUBSYSTEM==\"leds\", KERNEL==\"gip*\", \
RUN+=\"/usr/bin/chgrp input /sys%p/mode /sys%p/brightness\", \
RUN+=\"/usr/bin/chmod g+w /sys%p/mode /sys%p/brightness\"\n";
/// v7 ticket 130, run as root (`pkexec vibeconsole xbox-light-rule <install|remove>`): writes
/// or removes only VibeConsole's own rule in `rules` (/etc/udev/rules.d), then reloads udev
/// and replays the `leds` add events so it applies without a replug. Errors name the stage.
pub fn light_rule(
    action: &str,
    rules: &std::path::Path,
    run: &mut dyn FnMut(&[&str]) -> crate::Result<String>,
) -> crate::Result<String> {
    let file = rules.join(LIGHT_RULE_FILE);
    match action {
        "install" => crate::actions::write_atomic(&file, LIGHT_RULE)
            .map_err(|e| format!("xbox-light-rule: save: {e}"))?,
        "remove" => match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("xbox-light-rule: save: {e}").into());
            }
            _ => {}
        },
        _ => return Err("xbox-light-rule: choose install or remove".into()),
    }
    run(&["udevadm", "control", "--reload"])
        .map_err(|e| format!("xbox-light-rule: reload: {e}"))?;
    run(&[
        "udevadm",
        "trigger",
        "--subsystem-match=leds",
        "--action=add",
    ])
    .map_err(|e| format!("xbox-light-rule: apply: {e}"))?;
    Ok(format!(
        "Xbox light rule {}",
        if action == "install" {
            "installed"
        } else {
            "removed"
        }
    ))
}
/// Whether VibeConsole's light rule is installed.
pub fn light_rule_installed() -> bool {
    std::path::Path::new(RULES).join(LIGHT_RULE_FILE).exists()
}
/// v7.9 ticket 244: where the password-free driver switch lives: a root-owned folder (the
/// user can't replace what runs as root) and polkit's actions folder.
pub const HELPER_DIR: &str = "/usr/local/libexec/vibeconsole";
pub const HELPER_POLICY: &str = "/usr/share/polkit-1/actions/org.vibeconsole.xbox-driver.policy";
/// The helper pkexec runs without a password: [`HELPER_DIR`]`/xbox-driver`.
pub fn driver_helper_path() -> std::path::PathBuf {
    std::path::Path::new(HELPER_DIR).join("xbox-driver")
}
/// Whether the password-free switch is set up: the policy and its helper are both there.
pub fn driver_helper_installed() -> bool {
    std::path::Path::new(HELPER_POLICY).exists() && driver_helper_path().exists()
}
/// v7.9 ticket 278: whether the helper's copy of VibeConsole in `dir` differs from the
/// `installed` one, read by comparing their contents (never a version string).
pub fn driver_helper_stale(
    installed: &std::path::Path,
    dir: &std::path::Path,
) -> std::io::Result<bool> {
    Ok(std::fs::read(installed)? != std::fs::read(dir.join("vibeconsole"))?)
}
/// v7.9 ticket 278: doctor's line for the password-free driver switch.
pub fn driver_helper_line(
    installed: bool,
    stale: impl FnOnce() -> std::io::Result<bool>,
) -> String {
    if !installed {
        return "Password-free Xbox driver switch: not set up (each switch asks for your password)"
            .into();
    }
    match stale() {
        Ok(false) => {
            "Password-free Xbox driver switch: on (its copy matches this VibeConsole)".into()
        }
        Ok(true) => {
            "Password-free Xbox driver switch: out of date: its copy of VibeConsole differs \
                     from the installed one; refresh it in 7 Xbox › Xbox driver"
                .into()
        }
        Err(e) => format!(
            "Password-free Xbox driver switch: file I/O: its copy couldn't be compared with this \
             VibeConsole: {e}"
        ),
    }
}
/// v7.9 ticket 244, run as root (`pkexec vibeconsole xbox-driver-helper <install|remove>`):
/// install copies `exe` into `dir` with a helper that runs only that copy's `xbox-driver xpad`
/// or `xbox-driver xone`, then writes `policy`: polkit lets an active local session run exactly
/// that helper without a password (pkexec checks no arguments, so the helper checks them).
/// The policy is written last; a failure removes whatever was written, except (ticket 278) on
/// a refresh of a switch already set up: every file is replaced whole, so the old one keeps
/// working. Remove deletes all three. Errors name the stage.
pub fn driver_helper(
    action: &str,
    exe: &std::path::Path,
    dir: &std::path::Path,
    policy: &std::path::Path,
) -> crate::Result<String> {
    let copy = dir.join("vibeconsole");
    let helper = dir.join("xbox-driver");
    // Every file is tried, the policy first; the first error is the one named.
    let remove = || {
        let mut first = Ok(());
        for file in [policy, &helper, &copy] {
            if let Err(e) = std::fs::remove_file(file)
                && e.kind() != std::io::ErrorKind::NotFound
                && first.is_ok()
            {
                first = Err(e);
            }
        }
        let _ = std::fs::remove_dir(dir);
        first
    };
    match action {
        "install" => {}
        "remove" => {
            remove().map_err(|e| format!("xbox-driver-helper: remove: {e}"))?;
            return Ok("Password-free Xbox driver switch removed".into());
        }
        _ => return Err("xbox-driver-helper: choose install or remove".into()),
    }
    let refresh = policy.exists() && helper.exists() && copy.exists();
    let mut staged = copy.as_os_str().to_owned();
    staged.push(".vibeconsole-tmp");
    let executable = |path: &std::path::Path| crate::system::files::make_program(path);
    let written = (|| -> std::result::Result<(), (&str, std::io::Error)> {
        std::fs::create_dir_all(dir).map_err(|e| ("folder", e))?;
        executable(dir).map_err(|e| ("folder", e))?;
        std::fs::copy(exe, &staged).map_err(|e| ("copy", e))?;
        executable(staged.as_ref()).map_err(|e| ("copy", e))?;
        std::fs::rename(&staged, &copy).map_err(|e| ("copy", e))?;
        let script = format!(
            "#!/bin/sh\n# Written by VibeConsole (7 Xbox › Xbox driver › Switch without a password).\n\
             # pkexec runs it as root without a password, so it takes nothing but xpad or xone.\n\
             case \"$#:$1\" in\n  1:xpad|1:xone) exec '{}' xbox-driver \"$1\" ;;\nesac\n\
             echo 'xbox-driver: choose xpad or xone' >&2\nexit 2\n",
            copy.display()
        );
        crate::actions::write_atomic(&helper, &script)
            .map_err(|e| ("helper", std::io::Error::other(e.to_string())))?;
        executable(&helper).map_err(|e| ("helper", e))?;
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE policyconfig PUBLIC\n \
             \"-//freedesktop//DTD PolicyKit Policy Configuration 1.0//EN\"\n \
             \"http://www.freedesktop.org/standards/PolicyKit/1/policyconfig.dtd\">\n\
             <!-- Written by VibeConsole (7 Xbox › Xbox driver › Switch without a password). -->\n\
             <policyconfig>\n  <vendor>VibeConsole</vendor>\n  <action id=\"org.vibeconsole.xbox-driver\">\n    \
             <description>Switch the Xbox controller's driver (xpad or xone)</description>\n    \
             <message>Switching the Xbox controller's driver</message>\n    <defaults>\n      \
             <allow_any>no</allow_any>\n      <allow_inactive>no</allow_inactive>\n      \
             <allow_active>yes</allow_active>\n    </defaults>\n    \
             <annotate key=\"org.freedesktop.policykit.exec.path\">{}</annotate>\n  </action>\n</policyconfig>\n",
            helper.display()
        );
        crate::actions::write_atomic(policy, &xml)
            .map_err(|e| ("policy", std::io::Error::other(e.to_string())))
    })();
    if let Err((stage, e)) = written {
        if refresh {
            let _ = std::fs::remove_file(&staged);
            return Err(format!(
                "xbox-driver-helper: {stage}: {e}; the switch set up before still works"
            )
            .into());
        }
        let _ = remove();
        return Err(format!("xbox-driver-helper: {stage}: {e}; nothing was set up").into());
    }
    Ok(match refresh {
        true => "Password-free Xbox driver switch refreshed",
        false => "Password-free Xbox driver switch installed",
    }
    .into())
}
/// Whether xone's modules are installed for the running kernel (`modinfo` finds them).
pub fn xone_installed(run: &mut dyn FnMut(&[&str]) -> crate::Result<String>) -> bool {
    run(&["modinfo", "-n", "xone_wired"]).is_ok_and(|path| !path.trim().is_empty())
}
/// Run the already-confirmed driver switch, waiting for its authentication agent.
pub fn run_driver_switch(args: &[String], cancelled: &impl Fn() -> bool) -> crate::Result<String> {
    let output = crate::actions::dispatch_bytes(
        crate::program("pkexec"),
        args,
        cancelled,
        65536,
        std::time::Duration::MAX,
    )?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}
/// v7 ticket 108: the controller headset's PipeWire nodes and the configured defaults,
/// read from `pw-dump`. Nodes are found by their ALSA card name (xone's card is "Microsoft
/// Xbox Headset"); ids are only used as `wpctl` arguments.
#[derive(Debug, Default, PartialEq)]
pub struct AudioGraph {
    /// (id, node.name) of the controller's sink, then its source.
    pub headset: [Option<(u32, String)>; 2],
    /// `default.configured.audio.sink` and `.source` node names; None when not configured.
    pub configured: [Option<String>; 2],
    /// Every audio sink and source's (id, node.name), to find a remembered default again.
    pub nodes: Vec<(u32, String)>,
}
pub fn audio_graph(pw_dump: &str) -> AudioGraph {
    let mut graph = AudioGraph::default();
    let Ok(serde_json::Value::Array(objects)) = serde_json::from_str(pw_dump) else {
        return graph;
    };
    for object in &objects {
        let props = &object["info"]["props"];
        let kind = object["type"].as_str().unwrap_or_default();
        if kind.ends_with(":Node") {
            let slot = match props["media.class"].as_str() {
                Some("Audio/Sink") => 0,
                Some("Audio/Source") => 1,
                _ => continue,
            };
            let (Some(id), Some(name)) = (object["id"].as_u64(), props["node.name"].as_str())
            else {
                continue;
            };
            let Ok(id) = u32::try_from(id) else { continue };
            graph.nodes.push((id, name.to_owned()));
            let card = props["alsa.card_name"].as_str().unwrap_or_default();
            if card.to_lowercase().contains("xbox") && graph.headset[slot].is_none() {
                graph.headset[slot] = Some((id, name.to_owned()));
            }
        } else if kind.ends_with(":Metadata") && object["props"]["metadata.name"] == "default" {
            for entry in object["metadata"].as_array().into_iter().flatten() {
                let slot = match entry["key"].as_str() {
                    Some("default.configured.audio.sink") => 0,
                    Some("default.configured.audio.source") => 1,
                    _ => continue,
                };
                graph.configured[slot] = entry["value"]["name"].as_str().map(str::to_owned);
            }
        }
    }
    graph
}
/// v7 ticket 108: "Use the controller headset". While the option is on and the headset's
/// nodes exist, they are the default speaker and mic; the defaults from before come back
/// when it's unplugged, the option goes off, or VibeConsole quits (drop).
pub struct HeadsetAudio {
    run: Runner,
    /// The configured defaults from before; Some while VibeConsole holds the headset.
    previous: Option<[Option<String>; 2]>,
    /// (option, card present) at the last `follow`, so a failure isn't retried each tick.
    seen: Option<(bool, bool)>,
}
impl HeadsetAudio {
    pub fn new(run: Runner) -> Self {
        Self {
            run,
            previous: None,
            seen: None,
        }
    }
    pub fn holding(&self) -> bool {
        self.previous.is_some()
    }
    fn graph(&mut self) -> crate::Result<AudioGraph> {
        let dump = (self.run)(&["pw-dump"]).map_err(|e| format!("headset audio: read: {e}"))?;
        Ok(audio_graph(&dump))
    }
    fn set_default(&mut self, id: u32) -> crate::Result<()> {
        (self.run)(&["wpctl", "set-default", &id.to_string()])
            .map(drop)
            .map_err(|e| format!("headset audio: set default: {e}").into())
    }
    /// Makes the controller's speaker and mic the defaults, remembering the ones before.
    pub fn use_headset(&mut self) -> crate::Result<()> {
        let graph = self.graph()?;
        let [Some(sink), Some(source)] = &graph.headset else {
            return Err(
                "Xbox headset audio: unavailable: no controller audio device in \
                        PipeWire (needs xone and a headset in the controller)"
                    .into(),
            );
        };
        let (sink, source) = (sink.0, source.0);
        if self.previous.is_none() {
            self.previous = Some(graph.configured);
        }
        self.set_default(sink)?;
        self.set_default(source)
    }
    /// Puts back the defaults from before; nothing when VibeConsole holds nothing. A default
    /// that was never configured is cleared; one whose device is gone is left to WirePlumber.
    pub fn restore(&mut self) -> crate::Result<()> {
        let Some(previous) = self.previous.take() else {
            return Ok(());
        };
        let graph = self.graph()?;
        for (slot, name) in previous.into_iter().enumerate() {
            match name {
                None => {
                    (self.run)(&["wpctl", "clear-default", &slot.to_string()])
                        .map_err(|e| format!("headset audio: clear default: {e}"))?;
                }
                Some(name) => {
                    if let Some((id, _)) = graph.nodes.iter().find(|(_, n)| *n == name) {
                        self.set_default(*id)?;
                    }
                }
            }
        }
        Ok(())
    }
    /// Each status refresh: `wanted` is the option, `present` whether the controller's audio
    /// card is listed. Acts only when one of them changes, so a failure isn't repeated.
    pub fn follow(&mut self, wanted: bool, present: bool) -> crate::Result<()> {
        let changed = self.seen != Some((wanted, present));
        self.seen = Some((wanted, present));
        if self.holding() && !(wanted && present) {
            return self.restore();
        }
        if wanted && present && !self.holding() && changed {
            return self.use_headset();
        }
        Ok(())
    }
}
impl Drop for HeadsetAudio {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
/// Whether ALSA lists the controller's audio card (xone's "Microsoft Xbox Headset").
pub fn headset_card(cards: &str) -> bool {
    cards.lines().any(|line| {
        let line = line.to_lowercase();
        line.contains("xbox") || line.contains("xone") || line.contains("gip")
    })
}
/// The virtual pointer the mouse stick moves (created only when Tuning turns it on).
/// v7.8 ticket 01: None in an emulated run, which records each move in `output.log`.
pub struct Pointer(Option<evdev::uinput::VirtualDevice>);
impl Pointer {
    pub fn new() -> crate::Result<Self> {
        use evdev::{AttributeSet, KeyCode, RelativeAxisCode};
        // v7.9 ticket 57: a test build never moves the real pointer (a stand-in controller's
        // mouse stick, for one).
        if crate::emulated().is_some() || cfg!(any(test, feature = "fakes")) {
            return Ok(Self(None));
        }
        let axes = AttributeSet::from_iter([RelativeAxisCode::REL_X, RelativeAxisCode::REL_Y]);
        // A button makes desktops treat it as a mouse.
        let buttons = AttributeSet::from_iter([KeyCode::BTN_LEFT]);
        let device = evdev::uinput::VirtualDevice::builder()
            .and_then(|b| {
                b.name("VibeConsole pointer")
                    .with_relative_axes(&axes)?
                    .with_keys(&buttons)?
                    .build()
            })
            .map_err(|e| format!("cannot create the pointer through /dev/uinput: {e}"))?;
        Ok(Self(Some(device)))
    }
    pub fn move_by(&mut self, (dx, dy): (i32, i32)) -> crate::Result<()> {
        use evdev::{EventType, InputEvent, RelativeAxisCode};
        if (dx, dy) == (0, 0) {
            return Ok(());
        }
        let Some(device) = &mut self.0 else {
            crate::emulated_log("output.log", &format!("pointer move {dx} {dy}"));
            return Ok(());
        };
        device.emit(&[
            InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_X.0, dx),
            InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_Y.0, dy),
        ])?;
        Ok(())
    }
}
/// v7.9 ticket 18, from ticket 17's probe (10 Dec 2026): Share is KEY_RECORD on the
/// controller's gamepad device on USB (xpad, xone) and KEY_F12 on its own "… Keyboard" device
/// over Bluetooth (xpadneo), with the key's name as Detect shows it. Linux only: gate with the port.
pub(crate) const SHARE_KEYS: [(evdev::KeyCode, &str); 2] = [
    (evdev::KeyCode::KEY_RECORD, "Record"),
    (evdev::KeyCode::KEY_F12, "F12"),
];
/// Whether an input device (its name and vendor, product ids) is one of `pads`' own (named
/// after it, same ids) and one this run may read: as `crate::ours`, an emulated run reads
/// only emulators and a normal run never reads one.
pub(crate) fn share_device(
    name: &str,
    ids: (u16, u16),
    pads: &[(String, u16, u16)],
    emulated: bool,
) -> bool {
    crate::is_emulator(name) == emulated
        && pads.iter().any(|(pad, vendor, product)| {
            (*vendor, *product) == ids && name.starts_with(pad.as_str())
        })
}
/// One Share input device: a real evdev node, or a stand-in in tests.
pub(crate) trait ShareInput {
    fn name(&self) -> String;
    fn fetch_events(&mut self) -> std::io::Result<Vec<evdev::InputEvent>>;
}
impl ShareInput for evdev::Device {
    fn name(&self) -> String {
        evdev::Device::name(self)
            .unwrap_or("Xbox controller")
            .to_owned()
    }
    fn fetch_events(&mut self) -> std::io::Result<Vec<evdev::InputEvent>> {
        Ok(evdev::Device::fetch_events(self)?.collect())
    }
}
/// One opened Share device, the key it reports, and whether that key is down.
pub(crate) struct ShareDevice {
    input: Box<dyn ShareInput>,
    key: evdev::KeyCode,
    down: bool,
}
/// v7.9 ticket 18: the input devices Share is read from, each with its Share key. Nothing is
/// grabbed, so the key reaches the desktop as well.
#[derive(Default)]
pub(crate) struct ShareKeys(pub(crate) Vec<ShareDevice>);
impl ShareKeys {
    /// The devices of `gilrs`'s controllers (ours only) that have a Share key. Scanned at open,
    /// on each connect or disconnect and, while none is found, as [`ShareLook`] says.
    pub(crate) fn open(gilrs: &gilrs::Gilrs) -> Self {
        let pads = (gilrs.gamepads())
            .filter(|(_, pad)| crate::ours(pad.os_name()))
            .filter_map(|(_, pad)| {
                Some((pad.os_name().into(), pad.vendor_id()?, pad.product_id()?))
            })
            .collect::<Vec<_>>();
        if pads.is_empty() {
            return Self::default();
        }
        let emulated = crate::emulated().is_some();
        Self(
            evdev::enumerate()
                .filter_map(|(_, device)| {
                    let id = device.input_id();
                    let ids = (id.vendor(), id.product());
                    if !share_device(device.name()?, ids, &pads, emulated) {
                        return None;
                    }
                    let keys = device.supported_keys()?;
                    let (key, _) = SHARE_KEYS.iter().find(|(key, _)| keys.contains(*key))?;
                    device.set_nonblocking(true).ok()?;
                    Some(ShareDevice {
                        input: Box::new(device),
                        key: *key,
                        down: false,
                    })
                })
                .collect(),
        )
    }
    /// Share's key, as Detect names it.
    pub(crate) fn key(&self) -> Option<&'static str> {
        let key = self.0.first()?.key;
        SHARE_KEYS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, name)| *name)
    }
    /// Share's presses and releases since the last read (key repeats skipped). WouldBlock and
    /// Interrupted keep the device; any other read error drops it. If that leaves Share held
    /// on no remaining device, one release is queued so the mapping lets go.
    pub(crate) fn read(&mut self, into: &mut std::collections::VecDeque<Input>) {
        let mut lost_held = None;
        self.0.retain_mut(|device| {
            let name = device.input.name();
            match device.input.fetch_events() {
                Ok(events) => {
                    into.extend(
                        events
                            .into_iter()
                            .filter(|e| e.event_type() == evdev::EventType::KEY)
                            .filter(|e| e.code() == device.key.0 && e.value() != 2)
                            .map(|e| {
                                let down = e.value() == 1;
                                device.down = down;
                                Input {
                                    raw: Raw::Kind(Kind::Share(down)),
                                    time: e.timestamp(),
                                    name: name.clone(),
                                    id: usize::MAX, // Share is its own evdev device, not a gilrs id
                                    dropped: false,
                                }
                            }),
                    );
                    true
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    true
                }
                Err(_) => {
                    if device.down {
                        lost_held = Some(name);
                    }
                    false
                }
            }
        });
        if let Some(name) = lost_held
            && !self.0.iter().any(|device| device.down)
        {
            into.push_back(share_release(name));
        }
    }
    /// Devices about to be replaced or dropped: a held Share is released once, then forgotten.
    pub(crate) fn let_go(&mut self, into: &mut std::collections::VecDeque<Input>) {
        let Some(held) = self.0.iter().find(|device| device.down) else {
            return;
        };
        let name = held.input.name();
        for device in &mut self.0 {
            device.down = false;
        }
        into.push_back(share_release(name));
    }
    /// Tests: Share devices that answer from a script, never a real node.
    #[cfg(test)]
    pub(crate) fn from_inputs(devices: Vec<(Box<dyn ShareInput>, evdev::KeyCode)>) -> Self {
        Self(
            devices
                .into_iter()
                .map(|(input, key)| ShareDevice {
                    input,
                    key,
                    down: false,
                })
                .collect(),
        )
    }
}
fn share_release(name: String) -> Input {
    Input {
        raw: Raw::Kind(Kind::Share(false)),
        time: std::time::SystemTime::now(),
        name,
        id: usize::MAX, // Share is its own evdev device, not a gilrs id
        dropped: false,
    }
}
/// Where the kernel lists LEDs; xone's controller lights are the `gip*` folders.
pub const LEDS: &str = "/sys/class/leds";
/// v7.8 ticket 81: when the driver reports no level and the controller is on Bluetooth,
/// BlueZ's level for its address (`uniq`), from `level` (given the device's object path on
/// each adapter). A malformed address or no level leaves `power` as it was.
pub fn bluez_power(
    power: PowerInfo,
    sys: &std::path::Path,
    name: &str,
    vendor: u16,
    product: u16,
    level: &mut dyn FnMut(&[String]) -> Option<u8>,
) -> PowerInfo {
    // With no `power_supply` (xpadneo 7), gilrs-core 0.6.8 says Wired, not Unknown
    // (src/platform/linux/gamepad.rs:979); on Bluetooth both mean "no level".
    if !matches!(power, PowerInfo::Unknown | PowerInfo::Wired) || crate::emulated().is_some() {
        return power;
    }
    let Some((dir, 0x05)) = input_dir(sys, name, vendor, product) else {
        return power;
    };
    let address = std::fs::read_to_string(dir.join("uniq"))
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    if !crate::actions::bluetooth_address(&address) {
        return power;
    }
    let mut adapters = std::fs::read_dir(sys.join("class/bluetooth"))
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    adapters.retain(|a| {
        a.strip_prefix("hci")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    });
    adapters.sort();
    let device = address.replace(':', "_");
    let paths = (adapters.iter())
        .map(|adapter| format!("/org/bluez/{adapter}/dev_{device}"))
        .collect::<Vec<_>>();
    level(&paths).map_or(power, PowerInfo::Discharging)
}
/// Where the kernel lists its lights, under `/sys`: xone's controller light is one.
pub const LIGHTS: &str = "class/leds";

#[cfg(test)]
mod share_read_tests {
    use super::*;
    use crate::{Control, Event, ReleaseType};
    use std::cell::RefCell;
    use std::collections::{HashSet, VecDeque};
    use std::io::{Error, ErrorKind};
    use std::rc::Rc;

    type Replies = Rc<RefCell<VecDeque<std::io::Result<Vec<evdev::InputEvent>>>>>;

    struct Script {
        name: String,
        replies: Replies,
    }
    impl ShareInput for Script {
        fn name(&self) -> String {
            self.name.clone()
        }
        fn fetch_events(&mut self) -> std::io::Result<Vec<evdev::InputEvent>> {
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(Error::from(ErrorKind::WouldBlock)))
        }
    }

    fn key_event(down: i32) -> evdev::InputEvent {
        evdev::InputEvent::new(evdev::EventType::KEY.0, evdev::KeyCode::KEY_RECORD.0, down)
    }

    fn script(
        replies: Vec<std::io::Result<Vec<evdev::InputEvent>>>,
    ) -> (Box<dyn ShareInput>, Replies) {
        let replies = Rc::new(RefCell::new(replies.into()));
        (
            Box::new(Script {
                name: "Xbox Wireless Controller".into(),
                replies: replies.clone(),
            }),
            replies,
        )
    }

    fn shares(into: &VecDeque<Input>) -> Vec<bool> {
        into.iter()
            .filter_map(|input| match input.raw {
                Raw::Kind(Kind::Share(down)) => Some(down),
                _ => None,
            })
            .collect()
    }

    /// A Share device that fails to read while Share is held must emit one release, then
    /// stay gone: no second release on the next read.
    #[test]
    fn a_lost_share_device_releases_share_once_when_it_was_held() {
        let (device, _) = script(vec![
            Ok(vec![key_event(1)]),
            Err(Error::from(ErrorKind::Other)),
        ]);
        let mut keys = ShareKeys::from_inputs(vec![(device, evdev::KeyCode::KEY_RECORD)]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        assert_eq!(shares(&into), [true], "the press is read");
        into.clear();
        keys.read(&mut into);
        assert_eq!(
            shares(&into),
            [false],
            "losing the device while Share is held emits one release"
        );
        assert!(keys.0.is_empty(), "the failed device is dropped");
        into.clear();
        keys.read(&mut into);
        assert!(
            shares(&into).is_empty(),
            "a dropped device emits no second release"
        );
    }

    /// Share already up: dropping the device adds no release.
    #[test]
    fn a_lost_share_device_emits_nothing_when_share_was_already_up() {
        let (device, _) = script(vec![
            Ok(vec![key_event(1)]),
            Ok(vec![key_event(0)]),
            Err(Error::from(ErrorKind::Other)),
        ]);
        let mut keys = ShareKeys::from_inputs(vec![(device, evdev::KeyCode::KEY_RECORD)]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        keys.read(&mut into);
        assert_eq!(shares(&into), [true, false]);
        into.clear();
        keys.read(&mut into);
        assert!(shares(&into).is_empty());
        assert!(keys.0.is_empty());
    }

    /// WouldBlock is idle, not a lost device: a held Share stays held.
    #[test]
    fn would_block_keeps_a_held_share_device() {
        let (device, replies) = script(vec![Ok(vec![key_event(1)])]);
        let mut keys = ShareKeys::from_inputs(vec![(device, evdev::KeyCode::KEY_RECORD)]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        assert_eq!(shares(&into), [true]);
        into.clear();
        replies
            .borrow_mut()
            .push_back(Err(Error::from(ErrorKind::WouldBlock)));
        keys.read(&mut into);
        assert!(shares(&into).is_empty());
        assert_eq!(keys.0.len(), 1);
    }

    /// Interrupted is retried next read, not treated as a lost device.
    #[test]
    fn interrupted_keeps_a_held_share_device() {
        let (device, replies) = script(vec![Ok(vec![key_event(1)])]);
        let mut keys = ShareKeys::from_inputs(vec![(device, evdev::KeyCode::KEY_RECORD)]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        into.clear();
        replies
            .borrow_mut()
            .push_back(Err(Error::from(ErrorKind::Interrupted)));
        keys.read(&mut into);
        assert!(shares(&into).is_empty());
        assert_eq!(keys.0.len(), 1);
    }

    /// Replacing the device list while Share is held releases it once.
    #[test]
    fn replacing_share_devices_releases_a_held_share_once() {
        let (device, _) = script(vec![Ok(vec![key_event(1)])]);
        let mut keys = ShareKeys::from_inputs(vec![(device, evdev::KeyCode::KEY_RECORD)]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        into.clear();
        keys.let_go(&mut into);
        assert_eq!(shares(&into), [false]);
        into.clear();
        keys.let_go(&mut into);
        assert!(shares(&into).is_empty(), "no duplicate release");
    }

    /// The queued release is a normal Share up: a seen press lets the mapping go.
    #[test]
    fn a_lost_held_share_becomes_a_release_the_keyboard_can_observe() {
        let (device, _) = script(vec![
            Ok(vec![key_event(1)]),
            Err(Error::from(ErrorKind::Other)),
        ]);
        let mut keys = ShareKeys::from_inputs(vec![(device, evdev::KeyCode::KEY_RECORD)]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        keys.read(&mut into);
        let share = Control::button(SHARE);
        let mut down = HashSet::new();
        let mut seen = Vec::new();
        for input in into {
            if let Raw::Kind(kind) = input.raw {
                seen.push(change(&mut down, kind, &input.name));
            }
        }
        assert_eq!(
            seen,
            [
                Some(Change::Event(Event::Press(share))),
                Some(Change::Event(Event::Release(share, ReleaseType::ButtonUp))),
            ]
        );
        assert!(down.is_empty());
    }

    /// One of two Share devices lost while the other still holds Share: no release yet.
    #[test]
    fn losing_an_idle_share_device_leaves_the_other_held() {
        let (held, _) = script(vec![Ok(vec![key_event(1)]), Ok(vec![])]);
        let (idle, _) = script(vec![Ok(vec![]), Err(Error::from(ErrorKind::Other))]);
        let mut keys = ShareKeys::from_inputs(vec![
            (held, evdev::KeyCode::KEY_RECORD),
            (idle, evdev::KeyCode::KEY_RECORD),
        ]);
        let mut into = VecDeque::new();
        keys.read(&mut into);
        assert_eq!(shares(&into), [true]);
        into.clear();
        keys.read(&mut into);
        assert!(shares(&into).is_empty());
        assert_eq!(keys.0.len(), 1);
        into.clear();
        keys.let_go(&mut into);
        assert_eq!(shares(&into), [false]);
    }
}
