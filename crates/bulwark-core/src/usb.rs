//! libusb access to the controller: scanning, the app-mode knock, the GIP transport and how sessions start and end.

use crate::devices::{find_model, is_dongle, DeviceModel, GAMESIR_VID};
use crate::dongle::GuardLink;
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
    /// The 2.4 GHz dongle with a controller linked, as a plain gamepad (3537:1022).
    DongleIdle,
    /// The dongle without a controller (3537:0575).
    DongleAlone,
    Other,
}

impl UsbMode {
    /// Modes from which Bulwark can bring the controller into app mode.
    pub fn can_knock(self) -> bool {
        matches!(self, UsbMode::XInput | UsbMode::Advanced | UsbMode::DongleIdle)
    }
}

/// The active configuration, or the first one for a device the kernel left unconfigured (claimed port).
fn config_of<T: UsbContext>(dev: &Device<T>) -> Option<rusb::ConfigDescriptor> {
    dev.active_config_descriptor().ok().or_else(|| dev.config_descriptor(0).ok())
}

/// Sets configuration 1 on a device that was enumerated on a reserved port (dongle.rs), so that it works.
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
    pub fn via_dongle(&self) -> bool {
        is_dongle(self.vid, self.pid, self.bcd_device)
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
        let old_firmware = c.pid == 0x1022 && !c.via_dongle();
        if old_firmware {
            c.model = find_model(c.vid, 0x100A);
        }
        match find_gip(&dev) {
            None => {
                let advanced = (PID_ADVANCED_FIRST..=PID_ADVANCED_LAST).contains(&c.pid) && find_hid_out(&dev).is_some();
                c.mode = if c.via_dongle() && c.pid == 0x0575 {
                    UsbMode::DongleAlone // with an XUSB interface that nothing answers on
                } else if c.xusb_interface.is_some() {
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
                    UsbMode::DongleIdle => "plain gamepad (bulwark-dongle-guard.service switches it to app mode)".into(),
                    UsbMode::DongleAlone => "no controller linked".into(),
                    _ if old_firmware => "HID mode of an old firmware".into(),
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
/// Over the dongle this needs the permission of the guard service (`GuardLink`).
pub fn switch_to_app_mode(which: &UsbCandidate) -> std::result::Result<(), String> {
    if !which.mode.can_knock() {
        return Err(format!("device {} is not in XInput or advanced mode", which.path));
    }
    let ctx = Context::new().map_err(|e| format!("libusb init: {e}"))?;
    let dev = find_device(&ctx, which.bus, which.address).ok_or_else(|| format!("device {} is gone", which.path))?;
    if which.mode == UsbMode::DongleIdle {
        // No knock is known for the dongle's HID identity, but a USB reset has the same effect.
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
    configure_if_needed(&dev, &h);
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
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Milliseconds since the device at `path` was enumerated.
fn connected_for(path: &str) -> Option<u64> {
    sysfs(path, "power/connected_duration")?.parse().ok()
}

/// How long a controller stays on the bus before it is knocked. ~0.5 s was too early on firmware 2.5.1 (hardware,
/// 2026-11-20): it cycled 100A -> 109B -> failed xone probe -> 1022 HID mode and needed a replug.
const KNOCK_SETTLE_MS: u64 = 1500;
/// Over the dongle even 0 ms were enough (2026-12-23), but libusb does not know the device right away.
const DONGLE_SETTLE_MS: u64 = 200;

/// Switches a controller on the cable to app mode for good and waits until it is a gamepad again.
pub fn stay_in_app_mode(which: &UsbCandidate) -> std::result::Result<(), String> {
    if which.via_dongle() {
        return Err("over the 2.4 GHz dongle bulwark-dongle-guard.service switches the controller to app mode".into());
    }
    wait_for_driver(&enter_app_mode(which, Duration::from_secs(12))?, false);
    Ok(())
}

/// Knocks a controller into app mode (never twice) and waits until it is back. `timeout` is for each step: a controller
/// that was switched off before is in XInput mode after the reset of the dongle, and has to be knocked as well.
pub(crate) fn enter_app_mode(which: &UsbCandidate, timeout: Duration) -> std::result::Result<UsbCandidate, String> {
    let mut c = which.clone();
    for _ in 0..2 {
        if let Some(age) = connected_for(&c.path) {
            let settle = if c.via_dongle() { DONGLE_SETTLE_MS } else { KNOCK_SETTLE_MS };
            std::thread::sleep(Duration::from_millis(settle.saturating_sub(age)));
        }
        switch_to_app_mode(&c)?;
        let next = wait_for(&c.path, timeout, |n| {
            let wakes = n.via_dongle() && matches!(n.mode, UsbMode::XInput | UsbMode::Advanced);
            n.address != c.address && (n.mode == UsbMode::Gip || wakes)
        });
        match next {
            Some(n) if n.mode == UsbMode::Gip => return Ok(n),
            Some(n) if c.mode == UsbMode::DongleIdle => c = n,
            _ => break,
        }
    }
    Err(format!("the controller at {} did not come back in app mode", which.path))
}

/// The controller that is linked to the dongle at `path`, in app mode. Needs the permission of the guard service. Waits up
/// to `timeout` for one that satisfies `ok`.
fn linked_controller(
    path: &str,
    timeout: Duration,
    ok: impl Fn(&UsbCandidate) -> bool,
) -> std::result::Result<UsbCandidate, String> {
    let c = wait_for(path, timeout, |c| (c.mode == UsbMode::Gip || c.mode.can_knock()) && ok(c))
        .ok_or("no controller is linked to the dongle; switch it on")?;
    if c.mode == UsbMode::Gip {
        return Ok(c);
    }
    enter_app_mode(&c, Duration::from_secs(5))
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

/// Sets configuration 1 on the device at `path`. With `rebind` also if it has it already, and the kernel looks for
/// drivers again.
pub(crate) fn configure(path: &str, rebind: bool) {
    let Some(list) = Context::new().ok().and_then(|ctx| ctx.devices().ok()) else { return };
    let Some(dev) = list.iter().find(|d| port_path(d) == path) else { return };
    let Ok(h) = dev.open() else { return };
    if rebind {
        let _ = h.set_active_configuration(1);
    } else {
        configure_if_needed(&dev, &h);
    }
}

fn sysfs(path: &str, attr: &str) -> Option<String> {
    std::fs::read_to_string(format!("/sys/bus/usb/devices/{path}/{attr}")).ok().map(|s| s.trim().to_string())
}

/// True if the XUSB interface of the device at `path` has a kernel driver.
fn xusb_driver_bound(path: &str) -> bool {
    std::fs::read_dir(format!("/sys/bus/usb/devices/{path}")).is_ok_and(|d| {
        d.flatten().any(|e| {
            let xusb = std::fs::read_to_string(e.path().join("bInterfaceSubClass")).is_ok_and(|v| v.trim() == "5d");
            xusb && e.path().join("driver").exists()
        })
    })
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
///
/// **Over the dongle** the controller stays in app mode between sessions, because the guard service (dongle.rs) is its
/// gamepad then.
pub struct UsbTransport {
    link: Option<UsbLink>,
    id: DeviceIdentity,
    /// The USB mode that `close()` leaves the controller in: the one it was found in, if it had a driver there.
    found: UsbMode,
    dongle: bool,
    /// A GameSir command was sent on this link, so the controller will leave app mode when it ends.
    used: bool,
    restart_wanted: bool,
    /// Over the dongle, except in the guard itself. After `link`, so that the interface is free before the guard hears.
    guard: Option<GuardLink>,
}

impl UsbTransport {
    /// Takes a controller that is in app mode: waits for the kernel driver (xone_wired / xpad) to finish its start-up,
    /// detaches it from the GIP interface and claims that. Restarts a controller that turns out to be stuck.
    /// Over the dongle only the guard service may call this; `open_any()` is for all others.
    pub fn open(which: &UsbCandidate) -> Result<Self> {
        Self::open_with(which, None)
    }

    fn open_with(which: &UsbCandidate, guard: Option<GuardLink>) -> Result<Self> {
        let mut t = UsbTransport {
            link: None,
            id: DeviceIdentity::default(),
            found: UsbMode::Gip,
            dongle: which.via_dongle(),
            used: false,
            restart_wanted: false,
            guard,
        };
        t.connect(which)?;
        Ok(t)
    }

    /// Like `open()`, and switches a controller in XInput or advanced mode to app mode first. It goes back there at the
    /// end unless no driver was bound: the xone package switches xpad off, so XInput mode is no gamepad then.
    /// Over the dongle it asks the guard service for the controller.
    pub fn open_any(which: &UsbCandidate) -> Result<Self> {
        if which.via_dongle() {
            let guard = GuardLink::ask().map_err(Error::transport)?;
            // The guard may have switched the controller to app mode just now, which gives it a new address.
            let c = linked_controller(&which.path, Duration::ZERO, |_| true).map_err(Error::transport)?;
            return Self::open_with(&c, Some(guard));
        }
        if which.mode == UsbMode::Gip {
            return Self::open(which);
        }
        let usable = which.mode == UsbMode::Advanced || xusb_driver_bound(&which.path);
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

    /// Lets go of the controller. If it gets the power mode `last`, it re-enumerates, and the kernel binds its driver to
    /// the new device by itself. Returns the USB address it had.
    fn let_go(&mut self, last: Option<u8>) -> Option<u8> {
        let mut l = self.link.take()?;
        if let Some(mode) = last {
            l.reattach = false;
            let f = gip::encode(&gip::make_power(mode, 1));
            let _ = l.handle.write_interrupt(l.ep_out, &f, Duration::from_millis(500)); // or it is unplugged
        }
        Some(l.address)
    }

    /// True if the controller has to re-enumerate at the end of the session.
    fn needs_restart(&self) -> bool {
        if self.dongle {
            // Without the guard nobody would be its gamepad in app mode.
            self.restart_wanted || self.guard.as_ref().is_some_and(|g| !g.alive())
        } else {
            self.used
        }
    }

    /// Restarts the controller and waits until it can be claimed again.
    fn restart(&mut self) -> Result<UsbCandidate> {
        let address = self.let_go(Some(gip::POWER_RESTART)).unwrap_or_default();
        let path = &self.id.bus_path;
        let back = if self.dongle {
            linked_controller(path, Duration::from_secs(20), |c| c.address != address)
        } else {
            wait_restarted(path, address)
        };
        back.map_err(Error::transport)
    }

    /// Restarts the controller for good, without waiting for it.
    pub fn restart_and_leave(mut self) {
        self.let_go(Some(gip::POWER_RESTART));
    }

    fn claim(&mut self, which: &UsbCandidate) -> Result<()> {
        let ctx = Context::new().map_err(|e| usb_err("libusb init", e))?;
        let dev = find_device(&ctx, which.bus, which.address)
            .ok_or_else(|| Error::transport(format!("device {} is gone", which.path)))?;
        let (iface, ep_in, ep_out) =
            find_gip(&dev).ok_or_else(|| Error::transport(format!("no GIP interface on {}", which.path)))?;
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
        if let Err(e) = handle.claim_interface(iface) {
            if had_driver {
                let _ = handle.attach_kernel_driver(iface);
            }
            return Err(usb_err("claim interface", e));
        }
        self.link = Some(UsbLink { handle, iface, ep_in, ep_out, reattach: had_driver, address: which.address });
        self.used = false;
        if !had_driver {
            // Nobody initialised the controller; switch it on like xpad does. Without this it takes one change only
            // and the gyro stands still (hardware, dongle, 2026-12-23).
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
        let next = self.restart()?;
        self.connect(&next)
    }

    fn close(&mut self) -> Result<()> {
        let path = self.id.bus_path.clone();
        let back = if self.found == UsbMode::Gip { gip::POWER_RESTART } else { gip::POWER_LEAVE_APP_MODE };
        let restarts = self.needs_restart();
        let Some(address) = self.let_go(restarts.then_some(back)) else { return Ok(()) };
        if self.dongle && restarts {
            let _ = wait_for(&path, Duration::from_secs(4), |c| c.address != address); // it links again by itself
        }
        self.guard = None;
        if self.dongle || !restarts {
            return Ok(());
        }
        let r = if self.found == UsbMode::Gip {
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

    fn restart_at_end(&mut self) {
        self.restart_wanted = true;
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
        let last = self.needs_restart().then_some(gip::POWER_RESTART);
        self.let_go(last);
    }
}
