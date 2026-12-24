//! v9 ticket 67: what each known device's USB descriptors say, for `doctor`: IDs, model name,
//! firmware, serial, and every interface with its alternate settings, endpoints and driver.
//! Read from sysfs only: no root, no lsusb, nothing sent to a device. The `ep_*` folders show
//! only the setting in use, so the endpoints come from the `descriptors` file, which has all.
//! A field that can't be read says `unreadable`; nothing is filled in.
use std::{
    fs,
    path::{Path, PathBuf},
};

const UNREADABLE: &str = "unreadable";
/// Class, subclass and protocol of an Xbox controller's interfaces (MS-GIPUSB; both Series X|S).
const GIP: [u8; 3] = [0xff, 0x47, 0xd0];

/// The devices doctor always looks for, in the order shown; then the ones [`Known`] names.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Xbox,
    /// xone's dongle or the 360's receiver: the controller behind it has no USB descriptors.
    XboxDongle,
    Akai,
    Nommo,
    Firefly,
    G502,
    Other,
}
const EXPECTED: [(Kind, &str); 5] = [
    (Kind::Xbox, "Xbox controller"),
    (Kind::Akai, "Akai MPK mini"),
    (Kind::Nommo, "Razer Nommo"),
    (Kind::Firefly, "Razer Firefly"),
    (Kind::G502, "Logitech G502"),
];

/// Devices doctor's other checks found on this machine, beside the [`EXPECTED`] ones.
#[derive(Default)]
pub struct Known {
    /// Vendor and product: the connected controllers and the added button devices.
    pub ids: Vec<(u16, u16)>,
    /// The kernel's names of keyboards whose lights it checked, each `<board>: <light>` or
    /// `<board>`.
    pub boards: Vec<String>,
    /// The controllers connected over Bluetooth, which has no USB descriptors.
    pub bluetooth: Vec<String>,
}

struct Endpoint {
    address: u8,
    kind: u8,
    max_packet: u16,
    interval: u8,
}

struct Setting {
    interface: u8,
    alternate: u8,
    class: [u8; 3],
    endpoints: Vec<Endpoint>,
}

/// The active configuration's settings, from the `descriptors` file.
struct Configuration {
    settings: Vec<Setting>,
    /// Bytes there and bytes the device says it has, when they differ: the kernel cuts off
    /// what it can't parse.
    cut: Option<(usize, usize)>,
}

/// None when the active configuration isn't there or a descriptor doesn't add up: part of a
/// list would read as the whole of it.
fn configuration(descriptors: &[u8], active: u8) -> Option<Configuration> {
    let mut rest = descriptors.get(18..)?;
    let mut found: Option<(Configuration, usize, usize)> = None;
    while !rest.is_empty() {
        let one = rest.get(..usize::from(rest[0])).filter(|d| d.len() >= 2)?;
        rest = &rest[one.len()..];
        // Each configuration runs to the next one, whatever length it claims.
        if one[1] == 2 {
            if found.is_some() {
                break;
            }
            if *one.get(5)? == active {
                let settings = Vec::new();
                let claimed = usize::from(u16::from_le_bytes([one[2], one[3]]));
                found = Some((
                    Configuration {
                        settings,
                        cut: None,
                    },
                    one.len(),
                    claimed,
                ));
            }
            continue;
        }
        let Some((config, length, _)) = &mut found else {
            continue;
        };
        *length += one.len();
        match one[1] {
            4 if one.len() >= 9 => config.settings.push(Setting {
                interface: one[2],
                alternate: one[3],
                class: [one[5], one[6], one[7]],
                endpoints: Vec::new(),
            }),
            5 if one.len() >= 7 => config.settings.last_mut()?.endpoints.push(Endpoint {
                address: one[2],
                kind: one[3] & 3,
                max_packet: u16::from_le_bytes([one[4], one[5]]),
                interval: one[6],
            }),
            4 | 5 => return None,
            _ => {} // HID, audio, SuperSpeed and other extra descriptors
        }
    }
    let (mut config, length, claimed) = found?;
    config.cut = (length != claimed).then_some((length, claimed));
    Some(config)
}

impl Endpoint {
    fn text(&self) -> String {
        let direction = if self.address & 0x80 == 0 {
            "OUT"
        } else {
            "IN"
        };
        let kind = ["control", "isochronous", "bulk", "interrupt"][usize::from(self.kind)];
        // Bits 11 and 12: extra packets per microframe (high speed).
        let packets = match self.max_packet >> 11 & 3 {
            0 => String::new(),
            more => format!("{}×", more + 1),
        };
        format!(
            "{direction} {:#04x} {kind} {packets}{} B interval {}",
            self.address,
            self.max_packet & 0x7ff,
            self.interval
        )
    }
}

fn interface_name(number: u8, class: [u8; 3]) -> String {
    match (class, number) {
        (GIP, 0) => "GIP data".into(),
        (GIP, 1) => "audio".into(),
        (GIP, 2) => "bulk".into(),
        ([0xff, 0x5d, 0x01], _) => "Xbox 360 data".into(),
        ([3, ..], _) => "HID".into(),
        ([1, 1, _], _) => "audio control".into(),
        ([1, 2, _], _) => "audio streaming".into(),
        ([1, 3, _], _) => "MIDI".into(),
        ([a, b, c], _) => format!("class {a:02x}/{b:02x}/{c:02x}"),
    }
}

/// The text of a serial sent as hex-coded ASCII, as the Xbox Series X|S does.
fn decoded(serial: &str) -> Option<String> {
    if serial.len() < 16 || !serial.len().is_multiple_of(2) || !serial.is_ascii() {
        return None;
    }
    (0..serial.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&serial[i..i + 2], 16).ok())
        .map(|b| b.filter(u8::is_ascii_alphanumeric).map(char::from))
        .collect()
}

struct UsbDevice {
    dir: PathBuf,
    port: String,
    ids: (u16, u16),
    /// The active configuration's number, empty when the device isn't configured.
    active: Option<String>,
    descriptors: Option<Vec<u8>>,
    configuration: Option<Configuration>,
}

impl UsbDevice {
    fn open(dir: PathBuf) -> Option<Self> {
        let port = dir.file_name()?.to_str()?.to_owned();
        let hex = |f: &str| u16::from_str_radix(&field(&dir, f)?, 16).ok();
        let ids = (hex("idVendor")?, hex("idProduct")?); // else a hub port or an interface
        let active = field(&dir, "bConfigurationValue");
        let descriptors = fs::read(dir.join("descriptors"))
            .ok()
            .filter(|d| d.len() >= 18 && d[..2] == [18, 1]);
        let configuration = (active.as_ref())
            .and_then(|active| configuration(descriptors.as_ref()?, active.parse().ok()?));
        Some(UsbDevice {
            dir,
            port,
            ids,
            active,
            descriptors,
            configuration,
        })
    }
    fn settings(&self) -> &[Setting] {
        self.configuration.as_ref().map_or(&[], |c| &c.settings)
    }
    fn interface_dir(&self, number: u8) -> Option<PathBuf> {
        let active = self.active.as_ref()?;
        Some(self.dir.join(format!("{}:{active}.{number}", self.port)))
    }
    /// The drivers on its interfaces' folders, whether or not its descriptors can be read.
    fn drivers(&self) -> Vec<String> {
        let own = format!("{}:", self.port);
        (fs::read_dir(&self.dir).into_iter().flatten().flatten())
            .filter(|e| e.file_name().to_string_lossy().starts_with(&own))
            .filter_map(|e| fs::read_link(e.path().join("driver")).ok())
            .filter_map(|link| Some(link.file_name()?.to_string_lossy().into_owned()))
            .collect()
    }
    /// The kernel driver bound to an interface: Some(None) when it has none, None when that
    /// can't be read.
    fn driver(&self, number: u8) -> Option<Option<String>> {
        let dir = self.interface_dir(number)?;
        match fs::read_link(dir.join("driver")) {
            Ok(link) => Some(Some(link.file_name()?.to_string_lossy().into_owned())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && dir.is_dir() => Some(None),
            Err(_) => None,
        }
    }
    /// By its IDs too, so one whose name or descriptors can't be read isn't called missing.
    fn kind(&self) -> Kind {
        let drivers = self.drivers();
        let bound = |name: &str| drivers.iter().any(|d| d.starts_with(name));
        let product = field(&self.dir, "product").unwrap_or_default();
        match self.ids {
            (0x045e, 0x02e6 | 0x02fe | 0x0291 | 0x0719) => Kind::XboxDongle,
            _ if bound("xone-dongle") => Kind::XboxDongle,
            // Microsoft's wired IDs in the kernel's xpad.
            (0x045e, 0x028e | 0x02d1 | 0x02dd | 0x02e3 | 0x02ea | 0x0b00 | 0x0b0a | 0x0b12) => {
                Kind::Xbox
            }
            _ if bound("xone") || bound("xpad") => Kind::Xbox,
            _ if self.settings().iter().any(|s| s.class == GIP) => Kind::Xbox,
            (0x09e8, 0x1049) => Kind::Akai,
            (0x09e8, _) if product.contains("MPK mini") => Kind::Akai,
            (0x1532, 0x0517) => Kind::Nommo,
            (0x1532, _) if product.contains("Nommo") => Kind::Nommo,
            (0x1532, 0x0c04) => Kind::Firefly,
            (0x1532, _) if product.contains("Firefly") => Kind::Firefly,
            (0x046d, 0xc08b) => Kind::G502,
            (0x046d, _) if product.contains("G502") => Kind::G502,
            _ => Kind::Other,
        }
    }
    fn is_known(&self, known: &Known) -> bool {
        // The kernel names a keyboard `<manufacturer> <product>`, with a suffix for some parts,
        // or by its IDs without either; OpenRazer by its product.
        let [maker, product] =
            ["manufacturer", "product"].map(|f| field(&self.dir, f).unwrap_or_default());
        let full = format!("{maker} {product}").trim().to_owned();
        let ids = format!("HID {:04x}:{:04x}", self.ids.0, self.ids.1);
        known.ids.contains(&self.ids)
            || known.boards.iter().any(|name| {
                let board = name
                    .rsplit_once(": ")
                    .map_or(name.as_str(), |(board, _)| board);
                let is = |own: &str| {
                    (board.strip_prefix(own)).is_some_and(|r| r.is_empty() || r.starts_with(' '))
                };
                (!product.is_empty() && (is(&full) || board == product)) || is(&ids)
            })
    }
    fn lines(&self) -> Vec<String> {
        // A string the device doesn't have (index 0) differs from one that can't be read.
        let text = |f: &str, index: usize| match field(&self.dir, f) {
            Some(text) if !text.is_empty() => text,
            _ if self.descriptors.as_ref().is_some_and(|d| d[index] == 0) => "none reported".into(),
            _ => UNREADABLE.into(),
        };
        let read = |f: &str| field(&self.dir, f).unwrap_or_else(|| UNREADABLE.into());
        let model = match (self.ids, self.kind()) {
            ((0x045e, 0x0b12), _) => "Xbox Series X|S controller · ",
            (_, Kind::Xbox) => "Xbox controller · ",
            (_, Kind::XboxDongle) => {
                "Xbox wireless dongle (a controller on it has no USB descriptors) · "
            }
            _ => "",
        };
        let firmware = match field(&self.dir, "bcdDevice") {
            Some(bcd) if bcd.len() == 4 => {
                format!("{}.{}", bcd[..2].trim_start_matches('0'), &bcd[2..])
            }
            _ => UNREADABLE.into(),
        };
        let firmware = match firmware.strip_prefix('.') {
            Some(minor) => format!("0.{minor}"),
            None => firmware,
        };
        let serial = text("serial", 16);
        let decoded = decoded(&serial).map_or(String::new(), |t| format!(" (text {t})"));
        let mut out = vec![
            format!(
                "{model}{} · {:04x}:{:04x} · bus {} device {} · port {}",
                text("product", 15),
                self.ids.0,
                self.ids.1,
                read("busnum"),
                read("devnum"),
                self.port
            ),
            format!("  firmware {firmware} · serial {serial}{decoded}"),
        ];
        match &self.configuration {
            None if self.active.as_deref() == Some("") => {
                out.push("  interfaces and endpoints: none (the device isn't configured)".into());
            }
            None => out.push(format!("  interfaces and endpoints: {UNREADABLE}")),
            Some(Configuration {
                cut: Some((there, claimed)),
                ..
            }) => out.push(format!(
                "  descriptors: {there} of the {claimed} bytes the device claims; some may be missing below"
            )),
            Some(_) => {}
        }
        let mut shown = None;
        for setting in self.settings() {
            let number = setting.interface;
            if shown != Some(number) {
                shown = Some(number);
                let driver = match self.driver(number) {
                    Some(Some(driver)) => driver,
                    Some(None) => "none".into(),
                    None => UNREADABLE.into(),
                };
                let used = self
                    .interface_dir(number)
                    .and_then(|dir| field(&dir, "bAlternateSetting"))
                    .unwrap_or_else(|| UNREADABLE.into());
                out.push(format!(
                    "  interface {number} {} · driver {driver} · setting in use: {used}",
                    interface_name(number, setting.class)
                ));
            }
            let endpoints = (setting.endpoints.iter())
                .map(Endpoint::text)
                .collect::<Vec<_>>();
            out.push(format!(
                "    setting {}: {}",
                setting.alternate,
                match endpoints.is_empty() {
                    true => "no endpoints".into(),
                    false => endpoints.join(" · "),
                }
            ));
        }
        out
    }
}

/// A sysfs text file, trimmed. A device's own strings reach the terminal: no control characters.
fn field(dir: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(dir.join(name)).ok()?;
    Some((text.trim().chars().filter(|c| !c.is_control())).collect())
}

/// Doctor's USB lines for the devices it knows, under `devices` (/sys/bus/usb/devices).
pub fn report(devices: &Path, known: &Known) -> Vec<String> {
    let mut out = vec!["USB devices".to_owned()];
    let entries = match fs::read_dir(devices) {
        Ok(entries) => entries,
        Err(e) => {
            out.push(format!("  {UNREADABLE}: read {}: {e}", devices.display()));
            return out;
        }
    };
    let mut found = (entries.flatten())
        .filter_map(|e| UsbDevice::open(e.path()))
        .map(|d| (d.kind(), d))
        .filter(|(kind, d)| *kind != Kind::Other || d.is_known(known))
        .collect::<Vec<_>>();
    found.sort_by(|(a, x), (b, y)| (a, &x.port).cmp(&(b, &y.port)));
    for (_, device) in &found {
        out.extend(device.lines().into_iter().map(|line| format!("  {line}")));
    }
    if !known.bluetooth.is_empty() {
        out.push(format!(
            "  On Bluetooth, which has no USB descriptors: {}",
            known.bluetooth.join(", ")
        ));
    }
    let missing = (EXPECTED.iter())
        .filter(|(kind, _)| !found.iter().any(|(k, _)| k == kind))
        .map(|(_, name)| *name)
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        out.push(format!("  Not connected by USB: {}", missing.join(", ")));
    }
    out
}

/// The USB link of the device `vendor:product` (lowercase hex, as sysfs writes it), read from
/// `<sys>/bus/usb/devices`: its speed and each input endpoint's kind and interval. None when
/// it isn't on USB here.
pub fn usb_link(sys: &Path, vendor: &str, product: &str) -> Option<String> {
    let read = |p: &Path| std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned());
    let devices = sys.join(DEVICES);
    let mut entries = std::fs::read_dir(&devices)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect::<Vec<_>>();
    entries.sort();
    let device = entries.iter().find(|d| {
        read(&d.join("idVendor")).as_deref() == Some(vendor)
            && read(&d.join("idProduct")).as_deref() == Some(product)
    })?;
    let name = device.file_name()?.to_str()?.to_owned();
    let speed = read(&device.join("speed")).unwrap_or_else(|| "?".into());
    let mut ins = Vec::new();
    for interface in entries.iter().filter(|e| {
        e.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&format!("{name}:")))
    }) {
        let mut endpoints = std::fs::read_dir(interface)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("ep_"))
            })
            .collect::<Vec<_>>();
        endpoints.sort();
        for ep in endpoints {
            if read(&ep.join("direction")).as_deref() != Some("in") {
                continue;
            }
            let text = match read(&ep.join("type")).as_deref() {
                Some("Interrupt") => format!(
                    "polled every {}",
                    read(&ep.join("interval")).unwrap_or_else(|| "?".into())
                ),
                Some("Bulk") => "bulk, read on demand".into(),
                _ => continue,
            };
            if !ins.contains(&text) {
                ins.push(text);
            }
        }
    }
    let mut link = format!("USB {speed} Mb/s");
    for text in ins {
        link.push_str(&format!(" · {text}"));
    }
    Some(link)
}

/// Where the kernel lists the USB devices, under `/sys`.
pub const DEVICES: &str = "bus/usb/devices";

#[cfg(test)]
mod tests {
    use super::*;

    /// testdata/usb/sysfs.txt as a folder of its own, removed on drop.
    struct Tree(PathBuf);
    impl Tree {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("vibeconsole-usb-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let text = include_str!("../../../../testdata/usb/sysfs.txt");
            for line in text.lines().filter(|l| !l.starts_with('#')) {
                if let Some((path, driver)) = line.split_once(" -> ") {
                    fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
                    let target = Path::new("../../../../bus/usb/drivers").join(driver);
                    std::os::unix::fs::symlink(target, root.join(path)).unwrap();
                } else if let Some((path, value)) = line.split_once(" = ") {
                    fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
                    let bytes = match value.strip_prefix("hex:") {
                        Some(hex) => (0..hex.len())
                            .step_by(2)
                            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                            .collect(),
                        None => format!("{value}\n").into_bytes(),
                    };
                    fs::write(root.join(path), bytes).unwrap();
                }
            }
            Tree(root)
        }
        fn report(&self) -> String {
            report(&self.0, &Known::default()).join("\n")
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Both controllers and the Akai, as the 21 Dec table had them: every alternate setting,
    /// also the ones not in use, whose endpoints have no `ep_*` folder.
    #[test]
    fn two_xbox_controllers_and_the_akai_show_everything_their_descriptors_say() {
        let tree = Tree::new("all");
        let xbox = |port: &str, device: u8, serial: &str| {
            format!(
                "  Xbox Series X|S controller · Controller · 045e:0b12 · bus 3 device {device} · port {port}
    firmware 5.09 · serial {serial}
    interface 0 GIP data · driver xone-wired · setting in use: 1
      setting 0: OUT 0x02 interrupt 64 B interval 4 · IN 0x82 interrupt 64 B interval 4
      setting 1: OUT 0x02 interrupt 64 B interval 4 · IN 0x82 interrupt 64 B interval 2
    interface 1 audio · driver xone-wired · setting in use: 0
      setting 0: no endpoints
      setting 1: OUT 0x03 isochronous 228 B interval 1 · IN 0x83 isochronous 64 B interval 1
    interface 2 bulk · driver none · setting in use: 0
      setting 0: no endpoints
      setting 1: OUT 0x04 bulk 64 B interval 0 · IN 0x84 bulk 64 B interval 0
"
            )
        };
        let expected = format!(
            "USB devices\n{}{}  MPK mini 3 · 09e8:1049 · bus 3 device 9 · port 3-3.3
    firmware 2.00 · serial none reported
    interface 0 HID · driver usbhid · setting in use: 0
      setting 0: IN 0x81 interrupt 32 B interval 1 · OUT 0x01 interrupt 32 B interval 1
    interface 1 audio control · driver snd-usb-audio · setting in use: 0
      setting 0: no endpoints
    interface 2 MIDI · driver snd-usb-audio · setting in use: 0
      setting 0: OUT 0x02 bulk 32 B interval 0 · IN 0x83 bulk 32 B interval 0
  Not connected by USB: Razer Nommo, Razer Firefly, Logitech G502",
            xbox(
                "3-4.1",
                18,
                "3031323334353637383930313233 (text 01234567890123)"
            ),
            xbox(
                "3-4.2",
                19,
                "3938373635343332313039383736 (text 98765432109876)"
            ),
        );
        assert_eq!(tree.report(), expected);
    }

    /// Each field that can't be read says so and the rest still shows.
    #[test]
    fn a_missing_field_reads_unreadable_never_a_guess() {
        let tree = Tree::new("missing");
        let akai = tree.0.join("3-3.3");
        let pad = tree.0.join("3-4.1");
        for gone in ["serial", "bcdDevice", "devnum", "product"] {
            fs::remove_file(pad.join(gone)).unwrap();
        }
        fs::remove_dir_all(pad.join("3-4.1:1.2")).unwrap();
        fs::remove_file(akai.join("descriptors")).unwrap();
        let report_text = tree.report();
        for line in [
            "  Xbox Series X|S controller · unreadable · 045e:0b12 · bus 3 device unreadable · port 3-4.1",
            "    firmware unreadable · serial unreadable",
            "    interface 2 bulk · driver unreadable · setting in use: unreadable",
            // Whether the Akai has a serial is in its descriptors too.
            "    firmware 2.00 · serial unreadable\n    interfaces and endpoints: unreadable",
        ] {
            assert!(report_text.contains(line), "{line}\n{report_text}");
        }
        // Cut inside a descriptor, or no such configuration: no part of a list, and the
        // controller still isn't called missing.
        let pad = tree.0.join("3-4.2");
        let whole = fs::read(pad.join("descriptors")).unwrap();
        fs::remove_dir_all(tree.0.join("3-4.1")).unwrap();
        let unreadable = "    interfaces and endpoints: unreadable\n  MPK";
        for bytes in [&whole[..whole.len() - 1], &whole[..40], &whole[..5], &[]] {
            fs::write(pad.join("descriptors"), bytes).unwrap();
            let text = tree.report();
            assert!(text.contains(unreadable), "{}: {text}", bytes.len());
            assert!(!text.contains("USB: Xbox"), "{text}");
        }
        fs::write(pad.join("descriptors"), &whole).unwrap();
        fs::write(pad.join("bConfigurationValue"), "2\n").unwrap();
        assert!(tree.report().contains(unreadable));
        // No sysfs at all.
        let none = report(&tree.0.join("nowhere"), &Known::default()).join("\n");
        assert!(none.contains("unreadable: ") && !none.contains("Not connected"));
    }

    /// A device another check named (a button device, a lit keyboard) gets the same lines, any
    /// other none; its own text can't send the terminal escape codes; a Bluetooth controller
    /// says why it has no lines.
    #[test]
    fn only_known_devices_are_listed_and_a_bluetooth_controller_says_why_not() {
        let tree = Tree::new("known");
        for (port, product) in [("1-1", "Pad\u{1b}[2J 9"), ("1-2", "Board"), ("1-3", "Pro")] {
            let dir = tree.0.join(port);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("idVendor"), "1111\n").unwrap();
            fs::write(dir.join("idProduct"), format!("000{}\n", &port[2..])).unwrap();
            fs::write(dir.join("manufacturer"), "Acme\n").unwrap();
            fs::write(dir.join("product"), format!("{product}\n")).unwrap();
        }
        for pad in ["3-4.1", "3-4.2"] {
            fs::remove_dir_all(tree.0.join(pad)).unwrap();
        }
        let known = Known {
            ids: vec![(0x1111, 1)],
            boards: vec!["Acme Board Pro: Scroll Lock".into()],
            bluetooth: vec!["DualSense".into()],
        };
        let text = report(&tree.0, &known).join("\n");
        assert!(text.contains("  Pad[2J 9 · 1111:0001"), "{text}");
        assert!(text.contains("  Board · 1111:0002"), "{text}");
        assert!(
            !text.contains("Pro ·") && !text.contains('\u{1b}'),
            "{text}"
        );
        assert!(
            text.contains(
                "  On Bluetooth, which has no USB descriptors: DualSense
  Not connected by USB: Xbox controller, Razer Nommo"
            ),
            "{text}"
        );
    }

    /// The configuration in use among several, bytes the kernel cut off, a device that isn't
    /// configured, and a dongle, which isn't a controller.
    #[test]
    fn odd_devices_say_what_is_true_of_them() {
        let tree = Tree::new("odd");
        let akai = tree.0.join("3-3.3");
        let whole = fs::read(akai.join("descriptors")).unwrap();
        // The real configuration as number 2, after a bare one.
        let mut two = [&whole[..18], &[9, 2, 9, 0, 0, 1, 0, 0x80, 50], &whole[18..]].concat();
        two[18 + 9 + 5] = 2;
        fs::write(akai.join("descriptors"), &two).unwrap();
        fs::write(akai.join("bConfigurationValue"), "2\n").unwrap();
        for i in 0..3 {
            let name = |c| akai.join(format!("3-3.3:{c}.{i}"));
            fs::rename(name(1), name(2)).unwrap();
        }
        let whole_text = Tree::new("odd-whole").report();
        let akai_lines = |text: &str| text[text.find("  MPK").unwrap()..].to_owned();
        assert_eq!(akai_lines(&tree.report()), akai_lines(&whole_text));
        // Its last descriptor (5 bytes) cut off by the kernel.
        fs::write(akai.join("descriptors"), &two[..two.len() - 5]).unwrap();
        let text = tree.report();
        assert!(
            text.contains("    descriptors: 128 of the 133 bytes"),
            "{text}"
        );
        assert!(text.contains("IN 0x83 bulk"), "{text}");
        // Not configured: said so, and it still has no serial.
        fs::write(akai.join("bConfigurationValue"), "\n").unwrap();
        let text = tree.report();
        assert!(
            text.contains("serial none reported\n    interfaces and endpoints: none (the device isn't configured)"),
            "{text}"
        );
        // Dongles, by driver or by ID.
        fs::remove_dir_all(tree.0.join("3-4.1")).unwrap();
        let driver = tree.0.join("3-4.2/3-4.2:1.0/driver");
        fs::write(tree.0.join("3-4.2/idProduct"), "02fe\n").unwrap();
        fs::remove_file(&driver).unwrap();
        std::os::unix::fs::symlink("../../xone-dongle", driver).unwrap();
        let text = tree.report();
        assert!(text.contains("  Xbox wireless dongle ("), "{text}");
        assert!(text.contains("USB: Xbox controller, "), "{text}");
    }
}
