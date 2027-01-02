//! v9 ticket 02: `vibeconsole-xbox`, run by hand as root (sudo) or, v9 ticket 70, as a service
//! under its own account (`vibeconsole-xbox install`, see `service.rs`). Takes one Xbox controller
//! on the cable (the first, or `--serial`/`--port`) from its kernel driver, gives games one virtual controller through uinput, and
//! on exit stops the motors and hands the controller back to the kernel driver.
use evdev::{AttributeSet, BusType, EventSummary, FFEffectCode, FFEffectKind, InputId, UInputCode};
use evdev::{UinputAbsSetup, uinput::VirtualDevice};
use nusb::MaybeFuture;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Direction, In, Interrupt, Out};
use std::os::fd::AsRawFd;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use vibeconsole_xbox::{choice, ff, gip, pad, service, triggers};

/// GIP's interface: vendor class, subclass 0x47, protocol 0xD0 ([MS-GIPUSB] §2.2.9.1).
const GIP_INTERFACE: (u8, u8, u8) = (0xFF, 0x47, 0xD0);

type Result<T> = std::result::Result<T, String>;

/// `--trace`: print every transfer, both ways.
fn trace() -> bool {
    std::env::args().any(|a| a == "--trace")
}

fn main() -> ExitCode {
    let args = std::env::args().collect::<Vec<_>>();
    if let [_, flag, interface] = &args[..]
        && flag == "--watch"
    {
        return watch(interface);
    }
    let done = match &args[..] {
        [_, command] if command == "install" => install(),
        [_, command] if command == "uninstall" => {
            service::uninstall("/".as_ref(), &mut command_line).and_then(|()| report(false))
        }
        _ => run(),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vibeconsole-xbox: {e}");
            ExitCode::FAILURE
        }
    }
}

/// v9 ticket 70: installs the service, then says which controllers it holds, read back.
fn install() -> Result<()> {
    // Run by hand, a driver would keep its controller from the service.
    choice::lock(choice::LOCK.as_ref(), true)?;
    let exe = std::env::current_exe().map_err(|e| format!("install: this program: {e}"))?;
    service::install("/".as_ref(), &exe, &mut command_line)?;
    report(true)
}

/// Which driver has each controller the service is for, after it was installed or removed.
fn report(installed: bool) -> Result<()> {
    println!(
        "{}",
        if installed {
            "installed"
        } else {
            "uninstalled"
        }
    );
    let started = Instant::now();
    loop {
        let all = controllers()?
            .iter()
            .filter(|(f, ..)| f.id == service::MODEL)
            .map(|(f, info, number)| {
                let driver = driver_of(&interface_name(info, &f.port, *number)?);
                Ok((f.port.clone(), driver))
            })
            .collect::<Result<Vec<_>>>()?;
        let right = |d: &Option<String>| match d.as_deref() {
            Some("usbfs") => installed,
            Some(_) => !installed,
            None => false,
        };
        let wrong = all.iter().find(|(_, d)| !right(d));
        if let Some((port, driver)) = wrong {
            if started.elapsed() < Duration::from_secs(8) {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            return Err(format!(
                "read back: the controller on port {port} is held by {}; replug it, and see \
                 journalctl -u 'vibeconsole-xbox@*'",
                driver.as_deref().unwrap_or("no driver")
            ));
        }
        for (port, driver) in &all {
            let driver = driver.as_deref().filter(|d| *d != "usbfs");
            let driver = driver.unwrap_or("the service");
            println!("the controller on port {port} is held by {driver}");
        }
        return Ok(());
    }
}

/// Runs a command for [`service`].
fn command_line(args: &[&str]) -> Result<()> {
    let output = std::process::Command::new(args[0])
        .args(&args[1..])
        .output()
        .map_err(|e| format!("{}: {e}", args[0]))?;
    match output.status.success() {
        true => Ok(()),
        false => Err(format!(
            "{}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

fn run() -> Result<()> {
    let options = choice::parse(std::env::args().skip(1))?;
    // v9 ticket 70: an instance of the service, started by udev for this one device.
    let service = matches!(options.which, choice::Which::Device(..));
    let started = Instant::now();
    let (mut devices, found, chosen) = loop {
        let devices = controllers()?;
        let found = devices.iter().map(|(f, ..)| f.clone()).collect::<Vec<_>>();
        match choice::choose(&found, &options.which) {
            Ok(chosen) => break (devices, found, chosen),
            Err(_) if options.hand_back => return Ok(()), // unplugged
            // The kernel announces a device before it has read its interfaces.
            Err(_) if service && started.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    };
    if options.list {
        found.iter().for_each(|f| println!("{f}"));
        return Ok(());
    }
    let (this, info, number) = devices.swap_remove(chosen);
    // Its sysfs name, e.g. 3-4.1:1.0: port, configuration, interface.
    let name = interface_name(&info, &this.port, number)?;
    // In the service's runtime folder from before the controller is taken until it is handed back.
    let taken = std::env::var_os("RUNTIME_DIRECTORY")
        .filter(|_| service)
        .map(|dir| std::path::Path::new(&dir).join("taken"));
    if options.hand_back {
        let done = taken.is_none_or(|t| !t.exists()) && driver_of(&name).is_some();
        return if done { Ok(()) } else { hand_back(&name) };
    }
    if driver_of(&name).as_deref() == Some("usbfs") {
        return Err(format!(
            "find: another program already holds {this}; if it is the service: sudo systemctl \
             stop 'vibeconsole-xbox@*'"
        ));
    }
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&stop))
            .map_err(|e| format!("signals: {e}"))?;
    }
    // The service's instances each have their own controller and socket, and /run is root's.
    let _lock = match service {
        true => None,
        false => choice::lock(choice::LOCK.as_ref(), options.check)?,
    };
    if options.check {
        return Ok(());
    }
    let (vendor, product) = this.id;
    let version = info.device_version();
    println!("taking {this}");
    if found.len() > 1 && options.which == choice::Which::First {
        println!(
            "it is the first of {}; --list shows them, --serial or --port chooses one",
            found.len()
        );
    }
    let device = info
        .open()
        .wait()
        .map_err(|e| format!("open: {e} (run it with sudo)"))?;
    // Before the controller is taken: whatever ends this process, even kill -9, the watcher sees
    // its pipe close and hands the controller back.
    let exe = std::env::current_exe().map_err(|e| format!("watcher: {e}"))?;
    if let Some(taken) = &taken {
        std::fs::write(taken, "").map_err(|e| format!("{}: {e}", taken.display()))?;
    }
    let mut watcher = std::process::Command::new(exe)
        .args(["--watch", &name])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("watcher: {e}"))?;
    let interface = device
        .detach_and_claim_interface(number)
        .wait()
        .map_err(|e| format!("claim: {e}"))?;
    println!("took interface {number} from the kernel driver");
    let result = drive(&interface, (vendor, product, version), &stop);
    drop((interface, device));
    drop(watcher.stdin.take());
    if let (Ok(status), Some(taken)) = (watcher.wait(), &taken)
        && status.success()
    {
        let _ = std::fs::remove_file(taken); // left there, it is only handed back once more
    }
    // Unplugged is no failure: the service must not start again for it.
    let here = std::fs::read_to_string(info.sysfs_path().join("devnum"));
    if result.is_err() && here.ok().and_then(|n| n.trim().parse().ok()) != Some(this.device) {
        println!("unplugged");
        return Ok(());
    }
    result
}

/// Every Xbox controller on USB, with its device and GIP interface. Reads sysfs only.
fn controllers() -> Result<Vec<(choice::Found, nusb::DeviceInfo, u8)>> {
    let devices = nusb::list_devices()
        .wait()
        .map_err(|e| format!("find: cannot list USB devices: {e}"))?;
    Ok(devices
        .filter_map(|d| {
            let number = d
                .interfaces()
                .find(|i| (i.class(), i.subclass(), i.protocol()) == GIP_INTERFACE)?
                .interface_number();
            let port = d.sysfs_path().file_name().unwrap_or_default();
            let found = choice::Found {
                id: (d.vendor_id(), d.product_id()),
                bus: d.busnum(),
                device: d.device_address(),
                port: port.to_string_lossy().into(),
                serial: d.serial_number().map(Into::into),
            };
            Some((found, d, number))
        })
        .collect())
}

/// `--watch <interface>`: waits for the driver to end (its pipe closes, however it ended) and
/// for its claim to go, then hands the controller back.
fn watch(interface: &str) -> ExitCode {
    use std::io::Read;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // Ctrl+C, and the service's stop, reach both processes; the watcher must outlive the
        // driver.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    for _ in 0..40 {
        if driver_of(interface).as_deref() != Some("usbfs") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    match hand_back(interface) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vibeconsole-xbox: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The sysfs name of a controller's GIP interface, e.g. 3-4.1:1.0.
fn interface_name(info: &nusb::DeviceInfo, port: &str, number: u8) -> Result<String> {
    let config = std::fs::read_to_string(info.sysfs_path().join("bConfigurationValue"))
        .map_err(|e| format!("find: {port}: {e}"))?;
    Ok(format!("{port}:{}.{number}", config.trim()))
}

/// The driver holding `interface` (e.g. 3-4.1:1.0); usbfs is a program like this one.
fn driver_of(interface: &str) -> Option<String> {
    let link = std::path::Path::new("/sys/bus/usb/devices").join(interface);
    let driver = std::fs::read_link(link.join("driver")).ok()?;
    Some(driver.file_name()?.to_string_lossy().into())
}

/// Resets the controller so it starts over as if just plugged in, and checks a kernel driver
/// (xone, xpad) took it. Seen 22 Dec 2026: after kill -9 the kernel leaves the interface unbound;
/// and a controller already started stops sending the Hello a kernel driver waits for, so xone
/// bound again but made no gamepad until a reset.
fn hand_back(interface: &str) -> Result<()> {
    let mut reset = reset_controller(interface);
    for _ in 0..3 {
        match &reset {
            Err(e) if e == "unplugged" => return Ok(()), // bound again when it's plugged back in
            Err(_) => reset = reset_controller(interface),
            Ok(()) => break,
        }
    }
    for _ in 0..60 {
        match driver_of(interface) {
            Some(name) if name != "usbfs" => {
                // Without the reset the kernel driver holds a controller that stays silent.
                reset.map_err(|e| {
                    format!("hand back: {interface} is on {name} but wasn't reset: {e}; replug it")
                })?;
                println!("handed {interface} back to {name}");
                return Ok(());
            }
            Some(_) => {}
            // The device itself, not /sys, which only root can write: the service isn't root.
            None => {
                let _ = open(interface)
                    .and_then(|(d, n)| d.attach_kernel_driver(n).map_err(|e| e.to_string()));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let why = reset
        .err()
        .map(|e| format!(" (reset: {e})"))
        .unwrap_or_default();
    Err(format!(
        "hand back: {interface} has no driver{why}; replug the controller"
    ))
}

/// The device of `interface` (e.g. 3-4.1:1.0) and the interface's number.
fn open(interface: &str) -> Result<(nusb::Device, u8)> {
    let (port, number) = interface.split_once(':').unwrap_or_default();
    let number = number
        .rsplit('.')
        .next()
        .and_then(|n| n.parse().ok())
        .ok_or("bad interface name")?;
    let info = nusb::list_devices()
        .wait()
        .map_err(|e| e.to_string())?
        .find(|d| d.sysfs_path().file_name().is_some_and(|n| n == port))
        .ok_or("unplugged")?;
    let device = info.open().wait().map_err(|e| e.to_string())?;
    Ok((device, number))
}

/// Tells the controller behind `interface` to start over (Set Device State Reset), so the kernel
/// driver gets the Hello it waits for. A USB reset is not enough: after one the controller said
/// nothing for 10 s (usbmon, 22 Dec 2026).
fn reset_controller(interface: &str) -> Result<()> {
    let (device, number) = open(interface)?;
    let claimed = device
        .detach_and_claim_interface(number)
        .wait()
        .map_err(|e| e.to_string())?;
    let (out, _) = endpoints(&claimed)?;
    let mut controller = Controller {
        out: claimed
            .endpoint::<Interrupt, Out>(out)
            .map_err(|e| e.to_string())?,
        seq: gip::Sequence::default(),
    };
    let seq = controller.seq.next();
    controller.send(&gip::set_state(seq, gip::State::Reset))
}

/// The GIP data endpoints, read from the interface's descriptor (both Series X|S show OUT 0x02 /
/// IN 0x82, the spec's example 0x01 / 0x81).
fn endpoints(interface: &nusb::Interface) -> Result<(u8, u8)> {
    let descriptor = interface
        .descriptor()
        .ok_or("endpoints: no interface descriptor")?;
    let find = |dir: Direction| {
        descriptor
            .endpoints()
            .find(|e| e.transfer_type() == TransferType::Interrupt && e.direction() == dir)
            .map(|e| e.address())
    };
    Ok((
        find(Direction::Out).ok_or("endpoints: no interrupt OUT")?,
        find(Direction::In).ok_or("endpoints: no interrupt IN")?,
    ))
}

struct Controller {
    out: nusb::Endpoint<Interrupt, Out>,
    seq: gip::Sequence,
}

impl Controller {
    fn send(&mut self, message: &[u8]) -> Result<()> {
        if trace() {
            println!("out {message:02x?}");
        }
        let mut buffer = Buffer::new(message.len());
        buffer.extend_from_slice(message);
        // On a timeout it cancels the transfer, so the motor stop sent after that error is not
        // taken for the old one's end.
        let done = self
            .out
            .transfer_blocking(buffer, Duration::from_millis(500));
        done.status.map_err(|e| format!("send: {e}"))
    }
    fn motors(&mut self, rumble: gip::Rumble) -> Result<()> {
        let seq = self.seq.next();
        self.send(&gip::motors(seq, rumble))
    }
}

fn drive(
    interface: &nusb::Interface,
    (vendor, product, version): (u16, u16, u16),
    stop: &AtomicBool,
) -> Result<()> {
    let (out, inp) = endpoints(interface)?;
    println!("endpoints: OUT {out:#04x}, IN {inp:#04x}");
    let mut controller = Controller {
        out: interface
            .endpoint::<Interrupt, Out>(out)
            .map_err(|e| format!("endpoint OUT: {e}"))?,
        seq: gip::Sequence::default(),
    };
    let mut reader = interface
        .endpoint::<Interrupt, In>(inp)
        .map_err(|e| format!("endpoint IN: {e}"))?;
    for _ in 0..4 {
        let buffer = reader.allocate(64);
        reader.submit(buffer);
    }
    // v9 ticket 68: only while this driver holds a controller. Without it the rest still works.
    let group = std::env::var("SUDO_GID").ok().and_then(|g| g.parse().ok());
    let runtime = std::env::var_os("RUNTIME_DIRECTORY").map(Into::into);
    let (socket, group, mode) = triggers::place(runtime, group);
    let requests = triggers::Requests::listen(&socket, group, mode)
        .inspect_err(|e| eprintln!("trigger motors: {}: {e}", socket.display()))
        .ok();
    // After the socket: VibeConsole looks for it once it sees the controller.
    let mut pad = virtual_pad(vendor, product, version)?;
    // §3.1.5.5.5: Start ends the Hellos; §3.1.5.5.7: the host sets the light after Start.
    let seq = controller.seq.next();
    controller
        .send(&gip::set_state(seq, gip::State::Start))
        .map_err(|e| format!("start: {e}"))?;
    let seq = controller.seq.next();
    controller
        .send(&gip::guide_led(seq, triggers::LIGHT))
        .map_err(|e| format!("light: {e}"))?;
    println!("started; virtual controller ready (Ctrl+C to stop)");
    let result = serve(
        &mut controller,
        &mut reader,
        &mut pad,
        requests.as_ref(),
        stop,
    );
    drop(requests);
    // Safety Rules: vibration is stopped on exit and on error.
    let stopped = controller.motors(gip::Rumble::default());
    result.and(stopped.map_err(|e| format!("stop motors: {e}")))
}

fn virtual_pad(vendor: u16, product: u16, version: u16) -> Result<VirtualDevice> {
    let keys = AttributeSet::from_iter(pad::keys());
    let ff = AttributeSet::from_iter([FFEffectCode::FF_RUMBLE]);
    let mut builder = VirtualDevice::builder()
        .and_then(|b| {
            b.name("Microsoft Xbox Controller")
                .input_id(InputId::new(BusType::BUS_USB, vendor, product, version))
                .with_keys(&keys)
        })
        .map_err(|e| format!("virtual controller: /dev/uinput: {e}"))?;
    for (axis, info) in pad::axes() {
        builder = builder
            .with_absolute_axis(&UinputAbsSetup::new(axis, info))
            .map_err(|e| format!("virtual controller: axis {axis:?}: {e}"))?;
    }
    let device = builder
        .with_ff(&ff)
        .map(|b| b.with_ff_effects_max(16))
        .and_then(|b| b.build())
        .map_err(|e| format!("virtual controller: {e}"))?;
    // Rumble requests are read in the same loop as the controller, so never block on them.
    let fd = device.as_raw_fd();
    unsafe {
        libc::fcntl(
            fd,
            libc::F_SETFL,
            libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK,
        )
    };
    Ok(device)
}

fn serve(
    controller: &mut Controller,
    reader: &mut nusb::Endpoint<Interrupt, In>,
    pad: &mut VirtualDevice,
    requests: Option<&triggers::Requests>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut games = ff::Games::default();
    let mut motors = triggers::Motors::default();
    let seen_input = &mut false;
    let started = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if let Some(done) = reader.wait_next_complete(Duration::from_millis(8)) {
            done.status.map_err(|e| format!("read: {e} (unplugged?)"))?;
            let transfer = &done.buffer[..done.actual_len];
            if trace() {
                println!("{:?} in  {transfer:02x?}", started.elapsed());
            }
            match gip::split(transfer) {
                Ok(messages) => {
                    for (header, payload) in &messages {
                        if header.needs_ack() {
                            controller
                                .send(&gip::ack(header))
                                .map_err(|e| format!("ack: {e}"))?;
                        }
                        match gip::decode(header, payload) {
                            Ok(gip::Message::Input(input)) => {
                                if !*seen_input {
                                    *seen_input = true;
                                    println!("first input report: {input:?}");
                                }
                                pad.emit(&pad::events(&input))
                            }
                            Ok(gip::Message::Guide { pressed }) => pad.emit(&[pad::guide(pressed)]),
                            Ok(gip::Message::Status(status)) => {
                                println!("status: {status:?}");
                                Ok(())
                            }
                            Ok(_) => Ok(()),
                            Err(e) => {
                                eprintln!("{e}");
                                Ok(())
                            }
                        }
                        .map_err(|e| format!("virtual controller: {e}"))?;
                    }
                }
                Err(e) => eprintln!("{e}"),
            }
            let mut buffer = done.buffer;
            buffer.clear();
            reader.submit(buffer);
        }
        let (pulse, light) = requests.map_or((None, None), triggers::Requests::newest);
        if let Some(light) = light {
            let seq = controller.seq.next();
            controller
                .send(&gip::guide_led(seq, light))
                .map_err(|e| format!("light: {e}"))?;
        }
        if let Some(pulse) = pulse {
            motors.pulse(pulse, Instant::now());
        }
        let now = Instant::now();
        let games_changed = games.apply(&mut motors, now);
        if games_changed || motors.expire(now) || pulse.is_some() {
            controller.motors(motors.rumble())?;
        }
        let events = match pad.fetch_events() {
            Ok(events) => events.collect::<Vec<_>>(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
            Err(e) => return Err(format!("virtual controller: rumble requests: {e}")),
        };
        for event in events {
            match event.destructure() {
                EventSummary::UInput(event, UInputCode::UI_FF_UPLOAD, _) => {
                    let upload = pad
                        .process_ff_upload(event)
                        .map_err(|e| format!("rumble upload: {e}"))?;
                    let effect = upload.effect();
                    if let FFEffectKind::Rumble {
                        strong_magnitude,
                        weak_magnitude,
                    } = effect.kind
                    {
                        let length = Duration::from_millis(effect.replay.length.into());
                        let delay = Duration::from_millis(effect.replay.delay.into());
                        games.upload(
                            upload.effect_id(),
                            strong_magnitude,
                            weak_magnitude,
                            length,
                            delay,
                            Instant::now(),
                        );
                        if games.apply(&mut motors, Instant::now()) {
                            controller.motors(motors.rumble())?;
                        }
                    }
                }
                EventSummary::UInput(event, UInputCode::UI_FF_ERASE, _) => {
                    let erase = pad
                        .process_ff_erase(event)
                        .map_err(|e| format!("rumble erase: {e}"))?;
                    let id = erase.effect_id() as i16;
                    games.erase(id);
                    // Its stop may have been lost (a full event queue): erased is silent too.
                    if games.apply(&mut motors, Instant::now()) {
                        controller.motors(motors.rumble())?;
                    }
                }
                EventSummary::ForceFeedback(_, code, value) => {
                    games.playback(code.0 as i16, value, Instant::now());
                    if games.apply(&mut motors, Instant::now()) {
                        controller.motors(motors.rumble())?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
