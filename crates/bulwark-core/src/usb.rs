//! libusb access to the controller: scanning, the app-mode knock, the GIP transport and how sessions start and end.

use crate::devices::{find_model, DeviceModel, GAMESIR_VID};
use crate::gip::{self, Acknowledger, Frame};
use crate::protocol::{knock_reports, knock_reports_hid, PID_ADVANCED_FIRST, PID_ADVANCED_LAST};
use crate::transport::{DeviceIdentity, Error, Result, Transport};
use rusb::{Context, Device, DeviceHandle, Direction, TransferType, UsbContext};
use std::time::{Duration, Instant};

const GIP_CLASS: u8 = 0xFF;
const GIP_SUBCLASS: u8 = 0x47;
const GIP_PROTOCOL: u8 = 0xD0;
const XUSB_SUBCLASS: u8 = 0x5D;
const XUSB_PROTOCOL: u8 = 0x01;

/// Gip = APP mode (3537:109B, class FF/47/D0), XInput = default at plug-in (3537:100A, XUSB FF/5D/01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbMode {
    Gip,
    XInput,
    /// Advanced / XInputHID mode (3537:6700.., firmware 2.5.5+): HID gamepad on interface 0.
    Advanced,
    /// The 2.4 GHz dongle outside app mode (3537:1022 HID mode, or 3537:0575 while the pad is not linked).
    DongleIdle,
    Other,
}

impl UsbMode {
    /// Modes from which Bulwark can bring the controller into app mode.
    pub fn can_knock(self) -> bool {
        matches!(self, UsbMode::XInput | UsbMode::Advanced | UsbMode::DongleIdle)
    }
}

const USBDEVFS_CLAIM_PORT: libc::c_ulong = 0x8004_5518; // _IOR('U', 24, unsigned int)
const USBDEVFS_RELEASE_PORT: libc::c_ulong = 0x8004_5519; // _IOR('U', 25, unsigned int)

/// A hub port reserved through usbfs: while it is held, the kernel neither configures the device on that port nor
/// lets a driver bind to it. Needed for the 2.4 GHz dongle: any USB reset reboots the dongle, and xone-wired
/// resets every GIP device in its probe, so the dongle's app mode (3537:109c) loops forever when xone gets it
/// (hardware, 2026-12-19). Needs write access to the hub's device node (udev/70-bulwark.rules).
const PORT_BUSY: &str = "port already reserved";

/// True while the root service (`bulwark-cli dongle-guard`) holds the port of `path`: reserving it again fails
/// with EBUSY, and a hub node that only root may open means the service is the only way anyway.
fn guarded_elsewhere(err: &str) -> bool {
    err == PORT_BUSY
}

struct PortClaim {
    hub: std::fs::File,
    port: libc::c_uint,
}

impl PortClaim {
    fn new(path: &str) -> std::result::Result<Self, String> {
        let (bus, ports) = path.split_once('-').ok_or_else(|| format!("bad bus path {path}"))?;
        let (hub_sys, port) = match ports.rsplit_once('.') {
            Some((parent, port)) => (format!("/sys/bus/usb/devices/{bus}-{parent}"), port),
            None => (format!("/sys/bus/usb/devices/usb{bus}"), ports),
        };
        let num = |f: &str| -> std::result::Result<u32, String> {
            std::fs::read_to_string(format!("{hub_sys}/{f}"))
                .map_err(|e| format!("{hub_sys}/{f}: {e}"))?
                .trim()
                .parse()
                .map_err(|_| format!("{hub_sys}/{f}: not a number"))
        };
        let node = format!("/dev/bus/usb/{:03}/{:03}", num("busnum")?, num("devnum")?);
        let hub = std::fs::OpenOptions::new().read(true).write(true).open(&node).map_err(|e| {
            format!("cannot reserve the dongle's USB port: open {node}: {e} (install udev/70-bulwark.rules)")
        })?;
        let port: libc::c_uint = port.parse().map_err(|_| format!("bad bus path {path}"))?;
        use std::os::fd::AsRawFd;
        if unsafe { libc::ioctl(hub.as_raw_fd(), USBDEVFS_CLAIM_PORT, &port) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EBUSY) {
                return Err(PORT_BUSY.into());
            }
            return Err(format!("cannot reserve port {port} of {node}: {e}"));
        }
        Ok(PortClaim { hub, port })
    }
}

#[repr(C)]
struct UsbdevfsCtrlTransfer {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout: u32,
    data: *mut libc::c_void,
}
const USBDEVFS_CONTROL: libc::c_ulong = 0xC018_5500; // _IOWR('U', 0, struct usbdevfs_ctrltransfer), 64-bit
const USB_PORT_FEAT_POWER: u16 = 8;

impl PortClaim {
    fn port_feature(&self, set: bool) -> std::result::Result<(), String> {
        use std::os::fd::AsRawFd;
        let mut t = UsbdevfsCtrlTransfer {
            request_type: 0x23, // class request to "other" (a hub port)
            request: if set { 3 } else { 1 }, // SET_FEATURE / CLEAR_FEATURE
            value: USB_PORT_FEAT_POWER,
            index: self.port as u16,
            length: 0,
            timeout: 1000,
            data: std::ptr::null_mut(),
        };
        if unsafe { libc::ioctl(self.hub.as_raw_fd(), USBDEVFS_CONTROL, &mut t) } < 0 {
            return Err(format!("hub port power: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Switches the port's power off and on again. The only thing found that takes the dongle out of app mode
    /// (hardware, 2026-12-19): it starts cold as 0575, the pad links again (3 to 30 s) and it returns as the plain
    /// gamepad. Session end, GIP power mode 05, `F2` and USB resets all leave it in app mode.
    fn power_cycle(&self) -> std::result::Result<(), String> {
        self.port_feature(false)?;
        std::thread::sleep(Duration::from_millis(1500));
        self.port_feature(true)
    }
}

impl Drop for PortClaim {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe { libc::ioctl(self.hub.as_raw_fd(), USBDEVFS_RELEASE_PORT, &self.port) };
    }
}

/// Port claims of this process by bus path. They outlive the transport, because the port has to stay reserved
/// until the dongle has left app mode again (`finish_dongle_session`).
fn port_claims() -> &'static std::sync::Mutex<std::collections::HashMap<String, Option<PortClaim>>> {
    static CLAIMS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<PortClaim>>>> =
        std::sync::OnceLock::new();
    CLAIMS.get_or_init(Default::default)
}

/// Where the guard service listens. A program that wants the app-mode dongle for itself connects and keeps the
/// connection open for as long as it needs the device; the guard stops its own gamepad bridge meanwhile.
pub const GUARD_SOCKET: &str = "/run/bulwark/dongle-guard.sock";

/// `GUARD_SOCKET`, or $BULWARK_GUARD_SOCKET (for running the guard without root while testing).
fn guard_socket() -> String {
    std::env::var("BULWARK_GUARD_SOCKET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| GUARD_SOCKET.into())
}

static GUARD_PROCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn guard_link() -> &'static std::sync::Mutex<Option<std::os::unix::net::UnixStream>> {
    static LINK: std::sync::OnceLock<std::sync::Mutex<Option<std::os::unix::net::UnixStream>>> = std::sync::OnceLock::new();
    LINK.get_or_init(Default::default)
}

/// Reserves the port of `path` for this process, or accepts that the guard service already holds it (`None` in
/// the map) and tells the service that this process wants the device.
fn claim_port(path: &str) -> std::result::Result<(), String> {
    if GUARD_PROCESS.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(()); // the guard itself holds every reservation
    }
    {
        let mut link = guard_link().lock().unwrap();
        if link.is_none() {
            *link = std::os::unix::net::UnixStream::connect(guard_socket()).ok();
            if link.is_some() {
                std::thread::sleep(Duration::from_millis(300)); // the guard lets go of the interface
            }
        }
    }
    let mut claims = port_claims().lock().unwrap();
    if !claims.contains_key(path) {
        match PortClaim::new(path) {
            Ok(c) => claims.insert(path.to_string(), Some(c)),
            Err(e) if guarded_elsewhere(&e) => claims.insert(path.to_string(), None),
            Err(e) => {
                return Err(format!(
                    "{e}. The dongle needs its USB port reserved: enable bulwark-dongle-guard.service (packaging/install-dongle-guard.sh)"
                ))
            }
        };
    }
    Ok(())
}

/// True if this process itself holds the reservation (false: the guard service does, or nobody).
fn port_claimed_here(path: &str) -> bool {
    port_claims().lock().unwrap().get(path).is_some_and(|c| c.is_some())
}

fn release_port(path: &str) {
    port_claims().lock().unwrap().remove(path);
    *guard_link().lock().unwrap() = None; // the guard may take the device again
}

/// The active configuration, or the first one for a device the kernel left unconfigured (claimed port).
fn config_of<T: UsbContext>(dev: &Device<T>) -> Option<rusb::ConfigDescriptor> {
    dev.active_config_descriptor().ok().or_else(|| dev.config_descriptor(0).ok())
}

/// Sets configuration 1 on a device that was enumerated while its port was claimed, so that it works (and, once the
/// claim is gone, so that kernel drivers bind to it).
fn configure_if_needed<T: UsbContext>(dev: &Device<T>, h: &DeviceHandle<T>) {
    if dev.active_config_descriptor().is_err() {
        let _ = h.set_active_configuration(1);
    }
}

/// Interface 0 of the advanced-mode device: (interface, interrupt OUT endpoint).
fn find_hid_out<T: UsbContext>(dev: &Device<T>) -> Option<(u8, u8)> {
    let cfg = config_of(dev)?;
    for itf in cfg.interfaces() {
        for d in itf.descriptors() {
            if d.class_code() != 3 || d.interface_number() != 0 {
                continue;
            }
            for ep in d.endpoint_descriptors() {
                if ep.transfer_type() == TransferType::Interrupt && ep.direction() == Direction::Out {
                    return Some((0, ep.address()));
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct UsbCandidate {
    pub mode: UsbMode,
    pub bus: u8,
    pub address: u8,
    /// "bus-port.port"
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub bcd_device: u16,
    /// GIP interface number (class FF/47/D0)
    pub interface: Option<u8>,
    /// XUSB interface number (class FF/5D/01)
    pub xusb_interface: Option<u8>,
    /// "kernel driver attached" / "no kernel driver" / error text
    pub kernel_driver_note: String,
    pub model: Option<&'static DeviceModel>,
}

impl UsbCandidate {
    /// True for every identity of the 2.4 GHz dongle: 0575, 1022, 109C-style dongle PIDs, and 100A with the
    /// dongle's own bcdDevice (1.xx; the controller itself reports 2.xx).
    pub fn via_dongle(&self) -> bool {
        self.model.is_some_and(|m| m.link == crate::devices::Link::Dongle) || (self.pid == 0x100A && self.bcd_device < 0x0200)
    }
}

fn usb_err(what: &str, e: rusb::Error) -> Error {
    Error::transport(format!("{what}: {e}"))
}

fn bcd(v: rusb::Version) -> u16 {
    let major = v.major() as u16;
    (major / 10) << 12 | (major % 10) << 8 | (v.minor() as u16) << 4 | v.sub_minor() as u16
}

fn port_path<T: UsbContext>(dev: &Device<T>) -> String {
    let mut s = dev.bus_number().to_string();
    for (i, p) in dev.port_numbers().unwrap_or_default().iter().enumerate() {
        s.push(if i == 0 { '-' } else { '.' });
        s.push_str(&p.to_string());
    }
    s
}

/// Finds an interface of the given class triple and its interrupt endpoints: (interface, in, out).
fn find_interface<T: UsbContext>(dev: &Device<T>, sub: u8, proto: u8) -> Option<(u8, u8, u8)> {
    let cfg = config_of(dev)?;
    for itf in cfg.interfaces() {
        for d in itf.descriptors() {
            if d.class_code() != GIP_CLASS || d.sub_class_code() != sub || d.protocol_code() != proto || d.setting_number() != 0 {
                continue;
            }
            let (mut inp, mut out) = (0u8, 0u8);
            for ep in d.endpoint_descriptors() {
                if ep.transfer_type() != TransferType::Interrupt {
                    continue;
                }
                match ep.direction() {
                    Direction::In => inp = ep.address(),
                    Direction::Out => out = ep.address(),
                }
            }
            if inp != 0 && out != 0 {
                return Some((d.interface_number(), inp, out));
            }
        }
    }
    None
}

fn find_gip<T: UsbContext>(dev: &Device<T>) -> Option<(u8, u8, u8)> {
    find_interface(dev, GIP_SUBCLASS, GIP_PROTOCOL)
}

/// Lists every VID 0x3537 device. Never claims anything.
pub fn scan_usb() -> std::result::Result<Vec<UsbCandidate>, String> {
    let ctx = Context::new().map_err(|e| e.to_string())?;
    let list = ctx.devices().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for dev in list.iter() {
        let Ok(dd) = dev.device_descriptor() else { continue };
        if dd.vendor_id() != GAMESIR_VID {
            continue;
        }
        let mut c = UsbCandidate {
            mode: UsbMode::Other,
            bus: dev.bus_number(),
            address: dev.address(),
            path: port_path(&dev),
            vid: dd.vendor_id(),
            pid: dd.product_id(),
            bcd_device: bcd(dd.device_version()),
            interface: None,
            xusb_interface: find_interface(&dev, XUSB_SUBCLASS, XUSB_PROTOCOL).map(|i| i.0),
            kernel_driver_note: String::new(),
            model: find_model(dd.vendor_id(), dd.product_id()),
        };
        match find_gip(&dev) {
            None => {
                let advanced = (PID_ADVANCED_FIRST..=PID_ADVANCED_LAST).contains(&c.pid) && find_hid_out(&dev).is_some();
                c.mode = if c.xusb_interface.is_some() {
                    UsbMode::XInput
                } else if advanced {
                    UsbMode::Advanced
                } else if c.via_dongle() {
                    UsbMode::DongleIdle
                } else {
                    UsbMode::Other
                };
                c.kernel_driver_note = match c.mode {
                    UsbMode::XInput => "XInput mode (switch to app mode first)".into(),
                    UsbMode::Advanced => "advanced mode (switch to app mode first)".into(),
                    UsbMode::DongleIdle => "2.4 GHz dongle (switch to app mode first)".into(),
                    _ => "no GIP interface".into(),
                };
            }
            Some((iface, _, _)) => {
                c.mode = UsbMode::Gip;
                c.interface = Some(iface);
                // Checking the driver needs an open handle; opening does not claim anything.
                c.kernel_driver_note = match dev.open() {
                    Ok(h) => match h.kernel_driver_active(iface) {
                        Ok(true) => "kernel driver attached".into(),
                        Ok(false) => "no kernel driver".into(),
                        Err(e) => e.to_string(),
                    },
                    Err(_) => "no access (udev rule installed?)".into(),
                };
            }
        }
        out.push(c);
    }
    Ok(out)
}

fn scan_quiet() -> Vec<UsbCandidate> {
    scan_usb().unwrap_or_default()
}

fn find_device(ctx: &Context, bus: u8, address: u8) -> Option<Device<Context>> {
    ctx.devices().ok()?.iter().find(|d| d.bus_number() == bus && d.address() == address)
}

/// Sends the "gamesirapp" knock (protocol.rs) on the XUSB interface of a controller in XInput mode, the way
/// Nexus does on every connect. The controller drops off the bus and comes back as the GIP APP-mode device
/// about 1 s later. The switch is not persistent: unplugging, or the host leaving APP mode, returns it to XInput.
pub fn switch_to_app_mode(which: &UsbCandidate) -> std::result::Result<(), String> {
    if !which.mode.can_knock() {
        return Err(format!("device {} is not in XInput or advanced mode", which.path));
    }
    let ctx = Context::new().map_err(|e| format!("libusb init: {e}"))?;
    let dev = find_device(&ctx, which.bus, which.address).ok_or_else(|| format!("device {} is gone", which.path))?;
    if which.via_dongle() {
        // The port must be reserved before the dongle shows up in app mode, or xone-wired gets it (see PortClaim).
        claim_port(&which.path)?;
    }
    if which.mode == UsbMode::DongleIdle {
        // No knock is known for the dongle's HID identity. A USB reset reboots the dongle, and with the port
        // reserved it comes back in app mode (3537:109c), unconfigured (hardware, 2026-12-19).
        let h = dev.open().map_err(|e| format!("open {}: {e}", which.path))?;
        return match h.reset() {
            Ok(()) | Err(rusb::Error::NotFound) | Err(rusb::Error::NoDevice) => Ok(()),
            Err(e) => Err(format!("reset {}: {e}", which.path)),
        };
    }
    let (iface, out, reports): (u8, u8, Vec<Vec<u8>>) = if which.mode == UsbMode::Advanced {
        let (iface, out) = find_hid_out(&dev).ok_or("no HID interface with an OUT endpoint")?;
        (iface, out, knock_reports_hid().iter().map(|r| r.to_vec()).collect())
    } else {
        let (iface, _in, out) = find_interface(&dev, XUSB_SUBCLASS, XUSB_PROTOCOL).ok_or("no XUSB interface")?;
        (iface, out, knock_reports().iter().map(|r| r.to_vec()).collect())
    };
    let h = dev.open().map_err(|e| format!("open {}: {e}", which.path))?;
    let had_driver = h.kernel_driver_active(iface).unwrap_or(false);
    if had_driver {
        let _ = h.detach_kernel_driver(iface);
    }
    h.claim_interface(iface).map_err(|e| format!("claim interface: {e}"))?;
    let advanced = which.mode == UsbMode::Advanced;
    let (step, attempts) = if advanced { (25, 6) } else { (15, 1) };
    let mut result = Ok(());
    'attempts: for attempt in 0..attempts {
        for (i, r) in reports.iter().enumerate() {
            if let Err(e) = h.write_interrupt(out, r, Duration::from_millis(200)) {
                // The controller leaves the bus right after the last value report ("pp"), so the final stop fails
                // with NO_DEVICE or IO (seen on hardware). That is the switch happening, not an error.
                if attempt == 0 && i + 1 < reports.len() - 1 {
                    result = Err(format!("knock: {e}"));
                }
                break 'attempts;
            }
            std::thread::sleep(Duration::from_millis(step));
        }
        if advanced {
            // GameSir's helper repeats the sequence every 500 ms until the device has left the bus.
            std::thread::sleep(Duration::from_millis(500));
            if find_device(&ctx, which.bus, which.address).is_none() {
                break;
            }
        }
    }
    let _ = h.release_interface(iface);
    if had_driver {
        let _ = h.attach_kernel_driver(iface); // fails when the device has left the bus, which is the normal case
    }
    result
}

/// Polls the bus until the controller at `path` satisfies `ok`.
fn wait_for(path: &str, timeout: Duration, ok: impl Fn(&UsbCandidate) -> bool) -> Option<UsbCandidate> {
    let end = Instant::now() + timeout;
    loop {
        if let Some(c) = scan_quiet().into_iter().find(|c| c.path == path && ok(c)) {
            return Some(c);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Milliseconds since the device at `path` was enumerated.
fn connected_for(path: &str) -> Option<u64> {
    sysfs(path, "power/connected_duration")?.parse().ok()
}

/// How long a controller stays on the bus before it is knocked. ~0.5 s was too early on firmware 2.5.1 (hardware,
/// 2026-11-20): it cycled 100A -> 109B -> failed xone probe -> 1022 HID mode and needed a replug.
const KNOCK_SETTLE_MS: u64 = 1500;

/// Switches a controller to app mode for good and waits until it is a gamepad again.
pub fn stay_in_app_mode(which: &UsbCandidate) -> std::result::Result<(), String> {
    let c = enter_app_mode(which, Duration::from_secs(12))?;
    if !c.via_dongle() {
        wait_for_driver(&c, false);
    }
    Ok(())
}

/// Knocks a controller into app mode (never twice) and waits until it is back.
fn enter_app_mode(which: &UsbCandidate, timeout: Duration) -> std::result::Result<UsbCandidate, String> {
    if let Some(age) = connected_for(&which.path) {
        std::thread::sleep(Duration::from_millis(KNOCK_SETTLE_MS.saturating_sub(age)));
    }
    switch_to_app_mode(which)?;
    let c = wait_for(&which.path, timeout, |c| c.mode == UsbMode::Gip)
        .ok_or_else(|| format!("knock sent, but the controller did not come back in app mode at {}", which.path))?;
    if c.via_dongle() {
        std::thread::sleep(Duration::from_millis(1500));
    }
    Ok(c)
}

/// True once the kernel driver of the interface has made an input device of the controller.
fn has_gamepad(interface_dir: &std::path::Path) -> bool {
    fn search(dir: &std::path::Path, depth: u32) -> bool {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                e.file_type().is_ok_and(|t| t.is_dir()) && (e.file_name() == "input" || depth > 0 && search(&e.path(), depth - 1))
            })
        })
    }
    search(interface_dir, 2)
}

/// xone authenticates the controller right after it has made the input device; this is long enough for that.
const HANDSHAKE_MS: u64 = 3000;
/// Without a gamepad after this time the driver has failed, or there is none for app mode.
const DRIVER_FAILED_MS: u64 = 5000;

/// Waits until the kernel driver has a working gamepad and is done with its start-up. Taking the interface away in
/// the middle of that leaves the controller stuck (`UsbTransport::answers_properly`).
fn wait_for_driver(c: &UsbCandidate, handshake: bool) {
    let dir = std::path::PathBuf::from(format!("/sys/bus/usb/devices/{}:1.{}", c.path, c.interface.unwrap_or(0)));
    while let Some(age) = connected_for(&c.path) {
        let bound = dir.join("driver").exists();
        let ready = bound && has_gamepad(&dir) && (!handshake || age >= HANDSHAKE_MS);
        if ready || age >= DRIVER_FAILED_MS || (!bound && age >= HANDSHAKE_MS) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// After a restart: waits until the controller is back under a new address, with a gamepad for the system.
fn wait_restarted(path: &str, address: u8) -> std::result::Result<UsbCandidate, String> {
    let c = wait_for(path, Duration::from_secs(10), |c| c.mode == UsbMode::Gip && c.address != address)
        .ok_or_else(|| format!("the controller did not come back at {path}; unplug it and plug it in again"))?;
    wait_for_driver(&c, false);
    Ok(c)
}

/// After a session over the dongle: waits until the dongle has left app mode (the pad drops out ~2 s after the
/// last keep-alive), then releases the port and configures the device, so that the kernel's drivers get the plain
/// gamepad back. While the dongle still shows the GIP identity the port stays reserved, because releasing it would
/// hand the device to xone-wired and its reset loop.
fn finish_dongle_session(path: &str, timeout_ms: u64) -> std::result::Result<(), String> {
    let ours = port_claimed_here(path);
    if !ours {
        release_port(path); // the guard service takes over and keeps the pad usable as a gamepad
        return Ok(());
    }
    {
        let claims = port_claims().lock().unwrap();
        if let Some(Some(c)) = claims.get(path) {
            c.power_cycle()?;
        }
    }
    let end = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(250));
        let cand = scan_quiet().into_iter().find(|c| c.path == path);
        if cand.as_ref().is_some_and(|c| c.mode == UsbMode::Gip) {
            continue;
        }
        // Our own reservation: keep it until the pad is back, then hand the device to the kernel's drivers.
        let Some(c) = cand else { continue };
        if c.pid == 0x0575 {
            continue; // the dongle on its own, before the pad links
        }
        std::thread::sleep(Duration::from_millis(500));
        release_port(path);
        configure_device(c.bus, c.address);
        return Ok(());
    }
    if !scan_quiet().iter().any(|c| c.path == path && c.mode == UsbMode::Gip) {
        release_port(path);
        return Err(format!("the pad has not linked to the dongle at {path} again yet; press a button on it"));
    }
    Err(format!("the dongle at {path} is still in app mode; replug it to get the gamepad back"))
}

fn configure_device(bus: u8, address: u8) {
    if let Ok(ctx) = Context::new() {
        if let Some(dev) = find_device(&ctx, bus, address) {
            if let Ok(h) = dev.open() {
                configure_if_needed(&dev, &h);
            }
        }
    }
}

fn sysfs(path: &str, attr: &str) -> Option<String> {
    std::fs::read_to_string(format!("/sys/bus/usb/devices/{path}/{attr}")).ok().map(|s| s.trim().to_string())
}

/// True if at least one interface of the device at `path` has a kernel driver, or one with this sysfs subclass.
fn any_driver_bound(path: &str, subclass: Option<&str>) -> bool {
    std::fs::read_dir(format!("/sys/bus/usb/devices/{path}")).is_ok_and(|d| {
        d.flatten().any(|e| {
            let is = |s: &str| std::fs::read_to_string(e.path().join("bInterfaceSubClass")).is_ok_and(|v| v.trim() == s);
            e.path().join("driver").exists() && e.path().join("bInterfaceClass").exists() && subclass.map_or(true, is)
        })
    })
}

/// The root service behind `bulwark-cli dongle-guard`. It finds the 2.4 GHz dongle on whatever port it is plugged
/// into and keeps that port reserved (see `PortClaim`), so the dongle's app mode never reaches xone-wired:
///
/// - a dongle identity that is not app mode (0575, 1022, 100A) and has no driver yet is handed to the kernel:
///   release, set configuration 1 (the drivers bind inside that call), reserve again;
/// - the app-mode identity (109C) is left unconfigured for Bulwark. Nothing but a power cycle of the port takes
///   the dongle out of app mode, and that drops the pad's radio link, so by default the guard serves the pad
///   itself while nobody else uses it: `bridge_target()` tells the caller when to run the gamepad bridge on it.
///   With `power_cycle` set it cycles the port instead;
/// - anything else that turns up on a reserved port gets the port back.
#[derive(Default)]
pub struct DongleGuard {
    /// Return the dongle to its plain gamepad identity by cycling the port power (drops the pad's link).
    pub power_cycle: bool,
    listener: Option<std::os::unix::net::UnixListener>,
    clients: Vec<std::os::unix::net::UnixStream>,
    last_client: Option<Instant>,
    ready: Option<UsbCandidate>,
    claims: std::collections::HashMap<String, PortClaim>,
    /// (device address, first seen idle, kicks sent) of an app-mode dongle nobody is using
    idle: std::collections::HashMap<String, (u8, Instant, u32)>,
}

const IDLE_KICK: Duration = Duration::from_secs(3);
const MAX_KICKS: u32 = 3;

impl DongleGuard {
    /// Marks this process as the guard and opens the socket other programs use to ask for the device.
    pub fn start(&mut self) -> std::result::Result<(), String> {
        let sock = guard_socket();
        if std::os::unix::net::UnixStream::connect(&sock).is_ok() {
            // Two guards fight over the port and the pad (seen 2026-12-19: 163 virtual gamepads in two minutes).
            return Err(format!("another dongle guard is already running ({sock})"));
        }
        GUARD_PROCESS.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::remove_file(&sock);
        let l = std::os::unix::net::UnixListener::bind(&sock).map_err(|e| format!("{sock}: {e}"))?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o666));
        self.listener = Some(l);
        Ok(())
    }

    /// True while another program has asked for the device (and for a second after it let go).
    pub fn wanted_elsewhere(&mut self) -> bool {
        if let Some(l) = &self.listener {
            while let Ok((c, _)) = l.accept() {
                let _ = c.set_nonblocking(true);
                self.clients.push(c);
            }
        }
        use std::io::Read;
        self.clients.retain_mut(|c| !matches!(c.read(&mut [0u8; 16]), Ok(0)));
        if !self.clients.is_empty() {
            self.last_client = Some(Instant::now());
        }
        self.last_client.is_some_and(|t| t.elapsed() < Duration::from_millis(1000))
    }

    /// An app-mode dongle that nobody has used for a few seconds: run the gamepad bridge on it.
    pub fn bridge_target(&mut self) -> Option<UsbCandidate> {
        if self.wanted_elsewhere() {
            return None;
        }
        self.ready.take()
    }

    /// One pass; call it a few times a second. Returns log lines.
    pub fn tick(&mut self) -> Vec<String> {
        let mut log = Vec::new();
        self.ready = None;
        let list = scan_quiet();
        for c in list.iter().filter(|c| c.via_dongle()) {
            if !self.claims.contains_key(&c.path) {
                match PortClaim::new(&c.path) {
                    Ok(claim) => {
                        log.push(format!("dongle {:04x}:{:04x} at {}: port reserved", c.vid, c.pid, c.path));
                        self.claims.insert(c.path.clone(), claim);
                    }
                    Err(e) => log.push(format!("dongle at {}: {e}", c.path)),
                }
            }
        }
        let paths: Vec<String> = self.claims.keys().cloned().collect();
        for path in paths {
            let Some(vendor) = sysfs(&path, "idVendor") else {
                self.idle.remove(&path);
                continue; // nothing plugged in (or the pad is not linked): keep the port
            };
            let cand = list.iter().find(|c| c.path == path);
            let ours = vendor == format!("{GAMESIR_VID:04x}") && cand.is_some_and(|c| c.via_dongle());
            if ours && cand.is_some_and(|c| c.mode == UsbMode::Gip) {
                self.watch_app_mode(&path, cand.unwrap(), &mut log);
                continue;
            }
            self.idle.remove(&path);
            if any_driver_bound(&path, None) {
                continue;
            }
            let (Some(bus), Some(dev)) = (
                sysfs(&path, "busnum").and_then(|s| s.parse::<u8>().ok()),
                sysfs(&path, "devnum").and_then(|s| s.parse::<u8>().ok()),
            ) else {
                continue;
            };
            // Hand the device to the kernel's drivers; they bind inside the set-configuration call.
            self.claims.remove(&path);
            force_configuration(bus, dev);
            if ours {
                match PortClaim::new(&path) {
                    Ok(claim) => {
                        self.claims.insert(path.clone(), claim);
                    }
                    Err(e) => log.push(format!("{path}: could not reserve the port again: {e}")),
                }
                log.push(format!("dongle at {path} ({}): handed to the kernel drivers", sysfs(&path, "idProduct").unwrap_or_default()));
            } else {
                log.push(format!("{path}: another device ({vendor}) is on this port now, port released"));
            }
        }
        log
    }

    fn watch_app_mode(&mut self, path: &str, c: &UsbCandidate, log: &mut Vec<String>) {
        let now = Instant::now();
        let entry = self.idle.entry(path.to_string()).or_insert((c.address, now, 0));
        if entry.0 != c.address {
            *entry = (c.address, now, 0);
        }
        if now.duration_since(entry.1) < IDLE_KICK || (self.power_cycle && entry.2 >= MAX_KICKS) {
            return;
        }
        match app_mode_in_use(c) {
            Ok(true) => entry.1 = now,
            Ok(false) if !self.power_cycle => self.ready = Some(c.clone()),
            Ok(false) => {
                entry.2 += 1;
                entry.1 = now;
                let r = self.claims.get(path).map(|c| c.power_cycle()).unwrap_or(Ok(()));
                log.push(match r {
                    Ok(()) => format!("dongle at {path}: app mode unused, port power-cycled ({})", entry.2),
                    Err(e) => format!("dongle at {path}: {e}"),
                });
            }
            Err(e) => {
                entry.2 += 1;
                entry.1 = now;
                log.push(format!("dongle at {path}: {e}"));
            }
        }
    }
}

/// Sets configuration 1 even if the device already has it: with no driver bound the kernel then probes drivers.
fn force_configuration(bus: u8, address: u8) {
    if let Ok(ctx) = Context::new() {
        if let Some(dev) = find_device(&ctx, bus, address) {
            if let Ok(h) = dev.open() {
                let _ = h.set_active_configuration(1);
            }
        }
    }
}

/// True if another program holds the GIP interface of the app-mode dongle.
fn app_mode_in_use(c: &UsbCandidate) -> std::result::Result<bool, String> {
    let ctx = Context::new().map_err(|e| format!("libusb init: {e}"))?;
    let dev = find_device(&ctx, c.bus, c.address).ok_or("device is gone")?;
    let Some((iface, _, _)) = find_gip(&dev) else { return Ok(false) };
    if dev.active_config_descriptor().is_err() {
        return Ok(false); // nobody has even configured it
    }
    let h = dev.open().map_err(|e| format!("open: {e}"))?;
    match h.claim_interface(iface) {
        Err(rusb::Error::Busy) => Ok(true),
        Err(e) => Err(format!("claim interface: {e}")),
        Ok(()) => {
            let _ = h.release_interface(iface);
            Ok(false)
        }
    }
}

/// The claimed GIP interface. Dropping it releases the interface and gives it back to the kernel driver.
struct UsbLink {
    handle: DeviceHandle<Context>,
    iface: u8,
    ep_in: u8,
    ep_out: u8,
    reattach: bool,
    address: u8,
}

impl Drop for UsbLink {
    fn drop(&mut self) {
        let _ = self.handle.release_interface(self.iface);
        if self.reattach {
            let _ = self.handle.attach_kernel_driver(self.iface);
        }
    }
}

/// One controller, from the first claim until `close()`. `renew()` replaces the link underneath.
///
/// **How a session on the cable ends.** Once commands were sent, the controller leaves app mode ~2 s after the last
/// keep-alive. If the kernel driver gets the interface back at that moment, xone resets the controller and starts its
/// handshake, the mode change cuts that off, and the controller's protocol stack is stuck from then on: its next
/// answer to "identify" never ends, xone gives up on it (no gamepad), the gyro stands still and only one change per
/// session goes through (hardware, 2026-12-17 and 2026-12-23). So the driver is never attached again after a session.
/// The controller is told to restart instead (`gip::POWER_RESTART`), which also frees one that is stuck already.
pub struct UsbTransport {
    link: Option<UsbLink>,
    id: DeviceIdentity,
    /// The USB mode that `close()` leaves the controller in: the one it was found in, if it had a driver there.
    found: UsbMode,
    dongle: bool,
    /// A GameSir command was sent on this link, so the controller will leave app mode when it ends.
    used: bool,
}

impl UsbTransport {
    /// Takes a controller that is in app mode: waits for the kernel driver (xone_wired / xpad) to finish its start-up,
    /// detaches it from the GIP interface and claims that. Restarts a controller that turns out to be stuck.
    pub fn open(which: &UsbCandidate) -> Result<Self> {
        let mut t = UsbTransport {
            link: None,
            id: DeviceIdentity::default(),
            found: UsbMode::Gip,
            dongle: which.via_dongle(),
            used: false,
        };
        t.connect(which)?;
        Ok(t)
    }

    /// Like `open()`, and switches a controller in XInput or advanced mode to app mode first. It goes back there at the
    /// end unless no driver was bound: the xone package switches xpad off, so XInput mode is no gamepad then.
    pub fn open_any(which: &UsbCandidate) -> Result<Self> {
        if which.mode == UsbMode::Gip {
            return Self::open(which);
        }
        let usable = which.mode == UsbMode::Advanced || any_driver_bound(&which.path, Some("5d"));
        let app = enter_app_mode(which, Duration::from_secs(12)).map_err(Error::transport)?;
        let mut t = Self::open(&app)?;
        if usable {
            t.found = which.mode;
        }
        Ok(t)
    }

    fn connect(&mut self, which: &UsbCandidate) -> Result<()> {
        if self.dongle {
            return self.claim(which);
        }
        let mut which = which.clone();
        for _ in 0..3 {
            wait_for_driver(&which, true);
            self.claim(&which)?;
            if self.answers_properly()? {
                return Ok(());
            }
            which = self.restart()?;
        }
        self.link = None;
        Err(Error::transport("the controller does not answer properly; unplug it, switch it off and plug it in again"))
    }

    /// Asks for the GIP metadata and checks that the answer has an end. A stuck controller sends 64 KiB instead of
    /// ~300 bytes.
    fn answers_properly(&mut self) -> Result<bool> {
        self.send(&Frame::new(gip::IDENTIFY, gip::OPT_INTERNAL, 1, Vec::new()))?;
        let (mut acks, mut total) = (Acknowledger::default(), 0);
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            let Some(f) = self.receive(50)? else { continue };
            if let Some(ack) = acks.answer(&f) {
                self.send(&ack)?;
            }
            let (gip::IDENTIFY, Some(at)) = (f.id, f.chunk) else { continue };
            if f.options & gip::OPT_CHUNK_START != 0 {
                total = at;
            } else if f.payload.is_empty() {
                return Ok(true); // the end marker
            } else if at + f.payload.len() as u32 > total {
                return Ok(false);
            }
        }
        Ok(true) // no answer at all, which other controllers may do
    }

    /// Lets go of the controller for good. After a session on the cable it gets the power mode `last` and re-enumerates;
    /// the kernel binds its driver to the new device by itself. Returns the USB address it had.
    fn let_go(&mut self, last: u8) -> Option<u8> {
        let mut l = self.link.take()?;
        if self.used && !self.dongle {
            l.reattach = false;
            let f = gip::encode(&gip::make_power(last, 1));
            let _ = l.handle.write_interrupt(l.ep_out, &f, Duration::from_millis(500)); // or it is unplugged
        }
        Some(l.address)
    }

    /// Restarts the controller and waits until it can be claimed again.
    fn restart(&mut self) -> Result<UsbCandidate> {
        self.used = true; // so that it is restarted even if nothing was sent yet
        let address = self.let_go(gip::POWER_RESTART).unwrap_or_default();
        wait_restarted(&self.id.bus_path, address).map_err(Error::transport)
    }

    fn claim(&mut self, which: &UsbCandidate) -> Result<()> {
        let ctx = Context::new().map_err(|e| usb_err("libusb init", e))?;
        let dev = find_device(&ctx, which.bus, which.address)
            .ok_or_else(|| Error::transport(format!("device {} is gone", which.path)))?;
        let (iface, ep_in, ep_out) =
            find_gip(&dev).ok_or_else(|| Error::transport(format!("no GIP interface on {}", which.path)))?;
        if which.via_dongle() {
            claim_port(&which.path).map_err(Error::transport)?;
        }
        let handle = dev.open().map_err(|e| {
            let hint = if e == rusb::Error::Access { " (install udev/70-bulwark.rules)" } else { "" };
            Error::transport(format!("open {}: {e}{hint}", which.path))
        })?;
        let dd = dev.device_descriptor().map_err(|e| usb_err("device descriptor", e))?;
        let serial = handle.read_serial_number_string_ascii(&dd).unwrap_or_default();
        self.id = DeviceIdentity {
            vid: dd.vendor_id(),
            pid: dd.product_id(),
            bcd_device: bcd(dd.device_version()),
            serial,
            bus_path: which.path.clone(),
        };
        configure_if_needed(&dev, &handle);
        let had_driver = handle.kernel_driver_active(iface).unwrap_or(false);
        if had_driver {
            handle.detach_kernel_driver(iface).map_err(|e| usb_err("detach kernel driver", e))?;
        }
        // The guard service probes an idle app-mode dongle for a moment; try again before giving up.
        let mut claimed = handle.claim_interface(iface);
        for _ in 0..5 {
            if !matches!(claimed, Err(rusb::Error::Busy)) || !which.via_dongle() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            claimed = handle.claim_interface(iface);
        }
        if let Err(e) = claimed {
            if had_driver {
                let _ = handle.attach_kernel_driver(iface);
            }
            return Err(usb_err("claim interface", e));
        }
        self.link = Some(UsbLink { handle, iface, ep_in, ep_out, reattach: had_driver, address: which.address });
        self.used = false;
        if !had_driver {
            // Nobody initialised the controller; switch it on like xpad does.
            self.send(&gip::make_power(gip::POWER_ON, 1))?;
        }
        Ok(())
    }

    fn link(&self) -> Result<&UsbLink> {
        self.link.as_ref().ok_or_else(|| Error::transport("the session with the controller has ended"))
    }
}

impl Transport for UsbTransport {
    fn renew(&mut self) -> Result<()> {
        let next = if self.dongle {
            // The dongle stays in app mode; the pad ends the session ~2 s after the last keep-alive.
            let path = self.id.bus_path.clone();
            self.link = None;
            std::thread::sleep(Duration::from_millis(2500));
            wait_for(&path, Duration::from_secs(5), |c| c.mode == UsbMode::Gip)
                .ok_or_else(|| Error::transport(format!("the controller did not come back at {path}")))?
        } else {
            self.restart()?
        };
        self.connect(&next)
    }

    fn close(&mut self) -> Result<()> {
        let (path, used) = (self.id.bus_path.clone(), self.used);
        let back = if self.found == UsbMode::Gip { gip::POWER_RESTART } else { gip::POWER_LEAVE_APP_MODE };
        let Some(address) = self.let_go(back) else { return Ok(()) };
        self.used = false;
        if !used {
            return Ok(());
        }
        let r = if self.dongle {
            finish_dongle_session(&path, 20000)
        } else if self.found == UsbMode::Gip {
            wait_restarted(&path, address).map(|_| ())
        } else {
            wait_for(&path, Duration::from_secs(8), |c| c.mode != UsbMode::Gip)
                .map(|_| ())
                .ok_or_else(|| format!("the controller at {path} is still in app mode"))
        };
        r.map_err(Error::transport)
    }

    fn leave_app_mode(&mut self) {
        self.found = UsbMode::XInput;
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        let bytes = gip::encode(frame);
        self.used |= frame.id == gip::VENDOR;
        let l = self.link()?;
        let done = l
            .handle
            .write_interrupt(l.ep_out, &bytes, Duration::from_millis(500))
            .map_err(|e| usb_err("USB write", e))?;
        if done != bytes.len() {
            return Err(Error::transport("USB write: short transfer"));
        }
        Ok(())
    }

    fn receive(&mut self, timeout_ms: i32) -> Result<Option<Frame>> {
        let mut buf = [0u8; 64];
        let l = self.link()?;
        match l.handle.read_interrupt(l.ep_in, &mut buf, Duration::from_millis(timeout_ms.max(1) as u64)) {
            Ok(n) => Ok(gip::decode(&buf[..n])),
            Err(rusb::Error::Timeout) => Ok(None),
            Err(e) => Err(usb_err("USB read", e)),
        }
    }

    fn identity(&self) -> DeviceIdentity {
        self.id.clone()
    }

    fn describe(&self) -> String {
        format!("USB {:04x}:{:04x} at {}", self.id.vid, self.id.pid, self.id.bus_path)
    }
}

/// Without `close()` (an error, a panic) the controller is restarted all the same, only nobody waits for it.
impl Drop for UsbTransport {
    fn drop(&mut self) {
        self.let_go(gip::POWER_RESTART);
    }
}
