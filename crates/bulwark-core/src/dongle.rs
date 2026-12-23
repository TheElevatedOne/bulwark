//! The 2.4 GHz dongle and the root service that looks after it (`bulwark-cli dongle-guard`).
//!
//! What the dongle does on Linux (hardware, 2026-12-19 and 2026-12-23):
//!
//! - On its own it is 3537:0575 for ~3 s and then leaves the bus. Once a controller links it is 3537:1022, a plain HID
//!   gamepad without vibration, paddles and gyro.
//! - A USB reset turns 1022 into 3537:109C, app mode with the same protocol as on the cable. If the controller was switched
//!   off before, it is 3537:100A, XInput mode, and has to be knocked first. App mode lasts until the controller is
//!   switched off or restarted (`gip::POWER_RESTART`).
//! - A reset of 109C makes it enumerate as 109C once more. xone resets every controller it binds, so the two would loop
//!   for ever. Only a hub port that is reserved through usbfs keeps the kernel's drivers away, and that takes root.
//!
//! Hence the service. It keeps the dongle's port reserved, switches every controller that links to app mode and has the
//! caller be its gamepad. Other programs ask for the controller through a socket (`GuardLink`).

use crate::devices::{is_dongle, GAMESIR_VID};
use crate::protocol::{PID_ADVANCED_FIRST, PID_ADVANCED_LAST};
use crate::usb::{self, UsbCandidate, UsbMode, UsbTransport};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, String>;

/// Where the service listens. $BULWARK_GUARD_SOCKET replaces it, for running the guard without root while testing.
pub const GUARD_SOCKET: &str = "/run/bulwark/dongle-guard.sock";

fn socket_path() -> String {
    std::env::var("BULWARK_GUARD_SOCKET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| GUARD_SOCKET.into())
}

/// The guard's answer to a program that can have the controller. Anything else is the reason why it cannot.
const READY: &str = "ready";

/// The guard's permission to use the controller on the dongle. It lasts until this is dropped.
pub struct GuardLink(UnixStream);

impl GuardLink {
    pub fn ask() -> Result<Self> {
        Self::ask_at(&socket_path())
    }

    /// Waits until the guard has let go of the controller. It may have to switch it to app mode first.
    pub fn ask_at(socket: &str) -> Result<Self> {
        let s = UnixStream::connect(socket).map_err(|e| {
            format!(
                "the 2.4 GHz dongle needs its service, which is not running: \
                 sudo systemctl enable --now bulwark-dongle-guard.service ({socket}: {e})"
            )
        })?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
        let mut line = String::new();
        let _ = BufReader::new(&s).read_line(&mut line);
        match line.trim() {
            READY => Ok(GuardLink(s)),
            "" => Err("the service of the 2.4 GHz dongle does not answer. After an update of Bulwark it has to be \
                       restarted: sudo systemctl restart bulwark-dongle-guard.service"
                .into()),
            why => Err(why.into()),
        }
    }

    /// False once the service has ended.
    pub fn alive(&self) -> bool {
        let _ = self.0.set_nonblocking(true);
        still_connected(&self.0)
    }
}

fn still_connected(mut s: &UnixStream) -> bool {
    match s.read(&mut [0u8; 16]) {
        Ok(n) => n > 0,
        Err(e) => e.kind() == ErrorKind::WouldBlock,
    }
}

/// The program that asks the guard for the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    None,
    /// It has not been answered yet.
    Waiting,
    /// It has the controller.
    Active,
}

/// The guard's end of the socket. One program at a time gets the controller.
pub struct GuardSocket {
    listener: UnixListener,
    client: Option<UnixStream>,
    answered: bool,
}

impl GuardSocket {
    pub fn open(path: &str) -> Result<Self> {
        if UnixStream::connect(path).is_ok() {
            // Two guards fight over the port and the pad (seen 2026-12-19: 163 virtual gamepads in two minutes).
            return Err(format!("another dongle guard is already running ({path})"));
        }
        let _ = std::fs::remove_file(path); // left over from one that was killed
        let listener = UnixListener::bind(path).map_err(|e| format!("{path}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666));
        Ok(GuardSocket { listener, client: None, answered: false })
    }

    /// Lets programs in and out. Call it often.
    pub fn client(&mut self) -> Client {
        if self.client.as_ref().is_some_and(|c| !still_connected(c)) {
            self.client = None;
        }
        while let Ok((mut c, _)) = self.listener.accept() {
            let _ = c.set_nonblocking(true);
            if self.client.is_some() {
                let _ = writeln!(c, "another Bulwark is using the controller");
            } else if still_connected(&c) {
                (self.client, self.answered) = (Some(c), false);
            }
        }
        match (&self.client, self.answered) {
            (None, _) => Client::None,
            (_, false) => Client::Waiting,
            (_, true) => Client::Active,
        }
    }

    /// Tells the waiting program that it can have the controller.
    pub fn answer(&mut self) {
        if let Some(c) = self.client.as_mut() {
            let _ = writeln!(c, "{READY}");
            self.answered = true;
        }
    }

    /// Turns the waiting program away and tells its user why.
    pub fn refuse(&mut self, why: &str) {
        if let Some(mut c) = self.client.take() {
            let _ = writeln!(c, "{why}");
        }
    }
}

/// A hub port reserved through usbfs: while it is held, the kernel neither configures a new device on that port nor lets
/// a driver bind to it. It ends with this process at the latest. Needs write access to the hub's device node.
struct PortClaim {
    hub: std::fs::File,
    port: libc::c_uint,
}

const USBDEVFS_CLAIM_PORT: libc::c_ulong = 0x8004_5518; // _IOR('U', 24, unsigned int)
const USBDEVFS_RELEASE_PORT: libc::c_ulong = 0x8004_5519; // _IOR('U', 25, unsigned int)

impl PortClaim {
    /// `None` if the port is reserved already, by whomever.
    fn new(path: &str) -> Result<Option<Self>> {
        let bad = || format!("bad bus path {path}");
        let (bus, ports) = path.split_once('-').ok_or_else(bad)?;
        let (hub, port) = match ports.rsplit_once('.') {
            Some((parent, port)) => (format!("{bus}-{parent}"), port),
            None => (format!("usb{bus}"), ports),
        };
        let port: libc::c_uint = port.parse().map_err(|_| bad())?;
        let number = |name: &str| attribute(Path::new(SYSFS), &hub, name)?.parse::<u32>().ok();
        let (Some(bus), Some(address)) = (number("busnum"), number("devnum")) else {
            return Err(format!("the hub of {path} is gone"));
        };
        let node = format!("/dev/bus/usb/{bus:03}/{address:03}");
        let hub = std::fs::OpenOptions::new().read(true).write(true).open(&node).map_err(|e| format!("{node}: {e}"))?;
        // SAFETY: the ioctl reads one unsigned int.
        if unsafe { libc::ioctl(hub.as_raw_fd(), USBDEVFS_CLAIM_PORT, &port) } == 0 {
            return Ok(Some(PortClaim { hub, port }));
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EBUSY) {
            return Ok(None);
        }
        Err(format!("cannot reserve port {port} of {node}: {e}"))
    }
}

impl Drop for PortClaim {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { libc::ioctl(self.hub.as_raw_fd(), USBDEVFS_RELEASE_PORT, &self.port) };
    }
}

pub const SYSFS: &str = "/sys/bus/usb/devices";

fn attribute(sysfs: &Path, device: &str, name: &str) -> Option<String> {
    std::fs::read_to_string(sysfs.join(device).join(name)).ok().map(|s| s.trim().to_string())
}

/// What is plugged into the guarded port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnPort {
    Nothing,
    /// 0575: the dongle while no controller is linked to it.
    Alone,
    /// 1022, 100A or 67xx: a controller is linked, as a plain gamepad.
    Plain,
    /// 109C: a controller is linked, in app mode.
    App,
    /// Some other device.
    Other,
}

/// True if the device has a GIP interface (class FF/47/D0). Works for a device without a configuration, too.
fn has_gip(device: &Path) -> bool {
    std::fs::read(device.join("descriptors")).is_ok_and(|d| d.windows(3).any(|w| w == [0xFF, 0x47, 0xD0]))
}

/// One look at a USB port: what is there, and its USB address (0 = nothing).
pub fn look(sysfs: &Path, port: &str) -> (OnPort, u8) {
    let address = || attribute(sysfs, port, "devnum")?.parse::<u8>().ok();
    let id = |name| u16::from_str_radix(&attribute(sysfs, port, name)?, 16).ok();
    let before = address();
    let ids = (id("idVendor"), id("idProduct"), id("bcdDevice"));
    let (Some(a), (Some(vid), Some(pid), Some(bcd))) = (before, ids) else { return (OnPort::Nothing, 0) };
    if address() != before {
        return (OnPort::Nothing, 0); // it changed just now; the next look will tell
    }
    let on = match pid {
        _ if !is_dongle(vid, pid, bcd) => OnPort::Other,
        0x0575 => OnPort::Alone,
        0x1022 | 0x100A | PID_ADVANCED_FIRST..=PID_ADVANCED_LAST => OnPort::Plain,
        _ if has_gip(&sysfs.join(port)) => OnPort::App,
        _ => OnPort::Other, // 1004 is a dongle in app mode and the T4 Kaleid as well
    };
    (on, a)
}

/// The port that a dongle is plugged into.
pub fn find_dongle(sysfs: &Path) -> Option<String> {
    let names = std::fs::read_dir(sysfs).ok()?.flatten().filter_map(|e| e.file_name().into_string().ok());
    let vendor = format!("{GAMESIR_VID:04x}");
    names
        .filter(|n| n.contains('-') && !n.contains(':'))
        .filter(|n| attribute(sysfs, n, "idVendor").is_some_and(|v| v == vendor))
        .find(|n| matches!(look(sysfs, n).0, OnPort::Alone | OnPort::Plain | OnPort::App))
}

/// What the guard does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Wait,
    /// Tell the waiting program that it can have the controller.
    Answer,
    /// Configure the lone dongle, without letting a driver bind.
    Configure,
    /// Switch the controller to app mode.
    Switch,
    /// Be the controller's gamepad.
    Serve,
    /// Restart the controller, which makes it a plain gamepad.
    Restart,
    /// Give the plain gamepad to the kernel's drivers.
    HandOver,
    /// It is not the dongle's port any more.
    Release,
}

/// Decides what to do. `works`: app mode has not been given up. `tried`: a `Configure`, `HandOver` or `Restart` was
/// already done for this very device.
pub fn next_action(on: OnPort, client: Client, works: bool, tried: bool) -> Action {
    match (on, client) {
        (OnPort::Other, _) => Action::Release,
        (OnPort::Alone, _) if !tried => Action::Configure,
        (_, Client::Active) => Action::Wait,
        (OnPort::Plain, _) if works => Action::Switch,
        (_, Client::Waiting) => Action::Answer,
        (OnPort::App, _) if works => Action::Serve,
        (OnPort::App, _) if !tried => Action::Restart,
        (OnPort::Plain, _) if !tried => Action::HandOver,
        _ => Action::Wait,
    }
}

/// What the caller of `DongleGuard::step()` has to do.
pub enum Step {
    Nothing,
    /// Open the controller, be its gamepad until `DongleGuard::wanted()`, and report to `DongleGuard::served()`.
    Serve(UsbCandidate),
    /// No controller is linked: the gamepad can go.
    ControllerOff,
}

struct Port {
    path: String,
    claim: Option<PortClaim>,
    /// Why the port could not be reserved.
    problem: Option<String>,
    address: u8,
    /// When this address turned up, or when the port became empty.
    since: Instant,
    trouble: Trouble,
    tried: bool,
}

/// How often app mode went wrong lately. When it is given up, the controller stays a plain gamepad until it has been off
/// for `SWITCHED_OFF`. Otherwise one that fails again and again would give the system a new gamepad every few seconds.
#[derive(Default, Clone, Copy)]
pub struct Trouble {
    failures: u32,
    losses: u32,
}

impl Trouble {
    /// `gone`: the controller has left the bus. Its user may have switched it off, so this has to happen more often.
    pub fn add(&mut self, gone: bool) {
        *(if gone { &mut self.losses } else { &mut self.failures }) += 1;
    }

    pub fn works(self) -> bool {
        self.failures < 3 && self.losses < 6
    }
}

/// The service: looks after one dongle, on whatever port it is.
pub struct DongleGuard {
    socket: GuardSocket,
    port: Option<Port>,
    log: Box<dyn Fn(&str)>,
}

/// A controller that was off for this long, or worked for `WORKED`, starts without trouble again.
const SWITCHED_OFF: Duration = Duration::from_secs(10);
const WORKED: Duration = Duration::from_secs(60);
const SWITCH_TIMEOUT: Duration = Duration::from_secs(5);

impl DongleGuard {
    pub fn start(log: impl Fn(&str) + 'static) -> Result<Self> {
        Ok(DongleGuard { socket: GuardSocket::open(&socket_path())?, port: None, log: Box::new(log) })
    }

    /// True as soon as another program asks for the controller.
    pub fn wanted(&mut self) -> bool {
        self.socket.client() != Client::None
    }

    /// One look at the port and one action. Call it a few times a second.
    pub fn step(&mut self) -> Step {
        let sysfs = Path::new(SYSFS);
        let empty = self.port.as_ref().map_or(true, |p| look(sysfs, &p.path).0 == OnPort::Nothing);
        if empty {
            if let Some(path) = find_dongle(sysfs) {
                if self.port.as_ref().map_or(true, |p| p.path != path) {
                    (self.log)(&format!("the dongle is at {path}"));
                    self.port = Some(Port::new(path));
                }
            }
        }
        let client = self.socket.client();
        let Some(port) = self.port.as_mut() else {
            if client == Client::Waiting {
                self.socket.answer(); // so that it can tell its user that there is no controller
            }
            return Step::Nothing;
        };
        let (on, address) = look(sysfs, &port.path);
        let changed = address != port.address;
        if changed {
            (port.address, port.since, port.tried) = (address, Instant::now(), false);
        }
        if port.claim.is_none() || changed && address != 0 {
            port.reserve(&self.log);
        }
        if port.claim.is_none() && on != OnPort::Other {
            // App mode without the reservation would start xone's loop.
            if client == Client::Waiting {
                self.socket.refuse(port.problem.as_deref().unwrap_or("the USB port is not reserved"));
            }
            return Step::Nothing;
        }
        if matches!(on, OnPort::Nothing | OnPort::Alone) && port.since.elapsed() > SWITCHED_OFF {
            port.trouble = Trouble::default();
        }
        let path = port.path.clone();
        match next_action(on, client, port.trouble.works(), port.tried) {
            Action::Wait => {}
            Action::Answer => self.socket.answer(),
            Action::Configure => {
                port.tried = true;
                usb::configure(&path, false);
            }
            Action::Switch => {
                if let Err(e) = find(&path).map_or(Ok(()), |c| usb::enter_app_mode(&c, SWITCH_TIMEOUT).map(|_| ())) {
                    port.trouble.add(false);
                    (self.log)(&format!("{path}: {e}"));
                }
            }
            Action::Serve => {
                if let Some(c) = find(&path).filter(|c| c.mode == UsbMode::Gip) {
                    return Step::Serve(c);
                }
            }
            Action::Restart => {
                port.tried = true;
                (self.log)(&format!("{path}: app mode does not work, back to the plain gamepad"));
                if let Err(e) = restart(&path) {
                    (self.log)(&format!("{path}: {e}"));
                }
            }
            Action::HandOver => {
                port.tried = true;
                port.claim = None;
                usb::configure(&path, true);
                port.reserve(&self.log);
                (self.log)(&format!("{path}: plain gamepad, until the controller has been off for ten seconds"));
            }
            Action::Release => {
                (self.log)(&format!("{path}: there is another device on this port now"));
                self.port = None;
                // Have the kernel start it like a device that was just plugged in.
                let authorize = |v: &str| std::fs::write(sysfs.join(&path).join("authorized"), v);
                if authorize("0").and_then(|_| authorize("1")).is_err() {
                    usb::configure(&path, true);
                }
            }
        }
        if client != Client::Active && matches!(on, OnPort::Nothing | OnPort::Alone) {
            return Step::ControllerOff;
        }
        Step::Nothing
    }

    /// How a `Step::Serve` that began at `start` has ended.
    pub fn served(&mut self, start: Instant, result: Result<()>) {
        let Some(port) = self.port.as_mut() else { return };
        let worked = start.elapsed() > WORKED;
        if worked {
            port.trouble = Trouble::default();
        }
        let Err(e) = result else { return };
        // The system may notice a moment later that the device has left the bus.
        let gone = (0..10).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            look(Path::new(SYSFS), &port.path).1 != port.address
        });
        if !worked {
            port.trouble.add(gone);
        }
        (self.log)(&format!("{}: {}", port.path, if gone { "the controller is switched off or restarts" } else { &e }));
    }

    /// Ends the service. The controller becomes a plain gamepad again, unless a program still uses it; that program
    /// restarts it at the end of its session then.
    pub fn stop(mut self) {
        let client = self.socket.client();
        let Some(port) = self.port.as_mut().filter(|_| client != Client::Active) else { return };
        match look(Path::new(SYSFS), &port.path).0 {
            OnPort::App => {
                if let Err(e) = restart(&port.path) {
                    (self.log)(&format!("{}: {e}", port.path));
                }
            }
            OnPort::Plain => {
                port.claim = None; // the kernel's drivers can bind again
                usb::configure(&port.path, true);
            }
            _ => {}
        }
    }
}

impl Port {
    fn new(path: String) -> Self {
        Port { path, claim: None, problem: None, address: 0, since: Instant::now(), trouble: Trouble::default(), tried: false }
    }

    /// Reserves the port. Done again for every new device: a hub that was unplugged forgets its reservations.
    fn reserve(&mut self, log: &dyn Fn(&str)) {
        let problem = match PortClaim::new(&self.path) {
            Ok(None) if self.claim.is_none() => Some("another program has reserved this USB port".to_string()),
            Ok(None) => None, // still ours
            Ok(claim) => {
                self.claim = claim;
                None
            }
            Err(e) => {
                self.claim = None;
                Some(e)
            }
        };
        if let Some(p) = problem.as_ref().filter(|_| problem != self.problem) {
            log(&format!("{}: {p}", self.path));
        }
        self.problem = problem;
    }
}

fn find(path: &str) -> Option<UsbCandidate> {
    usb::scan_usb().unwrap_or_default().into_iter().find(|c| c.path == path && c.via_dongle())
}

/// Restarts the controller. It links again as a plain gamepad about five seconds later, by itself.
fn restart(path: &str) -> Result<()> {
    let c = find(path).filter(|c| c.mode == UsbMode::Gip).ok_or("the controller is gone")?;
    UsbTransport::open(&c).map_err(|e| e.to_string())?.restart_and_leave();
    let (sysfs, start) = (Path::new(SYSFS), Instant::now());
    while look(sysfs, path).1 == c.address && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
