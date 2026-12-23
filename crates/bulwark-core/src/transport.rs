//! Transports move whole GIP frames. Three implementations:
//!   `UsbTransport`       - libusb on the controller's GIP interface (detaches xone/xpad while open)
//!   `SimulatedTransport` - an in-memory controller that answers the command set (--dry-run, tests)
//!   `ReadOnlyTransport`  - wraps another transport and refuses anything that could change the device

use crate::gip::{self, Frame};
use crate::protocol::cmd;
use crate::sim::SimulatedTransport;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// USB error, no reply, bad argument.
    Transport(String),
    /// Refused: read-only mode, or a write the codec cannot do exactly. Callers can tell it apart from I/O errors.
    Refused(String),
    /// A command got no answer, or only "busy". A change may have been carried out all the same.
    NoReply(String),
}

impl Error {
    pub fn transport(s: impl Into<String>) -> Self {
        Error::Transport(s.into())
    }
    pub fn refused(s: impl Into<String>) -> Self {
        Error::Refused(s.into())
    }
    pub fn is_refused(&self) -> bool {
        matches!(self, Error::Refused(_))
    }
    pub fn message(&self) -> &str {
        match self {
            Error::Transport(s) | Error::Refused(s) | Error::NoReply(s) => s,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub vid: u16,
    pub pid: u16,
    pub bcd_device: u16,
    pub serial: String,
    /// e.g. "3-2" (USB) or "simulator"
    pub bus_path: String,
}

pub trait Transport: Send {
    fn send(&mut self, frame: &Frame) -> Result<()>;
    /// Waits up to `timeout_ms` for one frame. `None` on timeout.
    fn receive(&mut self, timeout_ms: i32) -> Result<Option<Frame>>;
    fn identity(&self) -> DeviceIdentity;
    fn describe(&self) -> String;
    fn simulated(&self) -> bool {
        false
    }
    fn read_only(&self) -> bool {
        false
    }
    /// Restarts the controller and starts a new session with it. Takes about five seconds over USB.
    fn renew(&mut self) -> Result<()>;
    /// Ends the session for good, leaves the controller in the USB mode it was found in and waits until the system
    /// has its gamepad back.
    fn close(&mut self) -> Result<()> {
        Ok(())
    }
    /// `close()` shall leave the controller in standard or advanced mode, even if it was found in app mode.
    fn leave_app_mode(&mut self) {}
    /// `close()` shall restart the controller, even where it would not have to.
    fn restart_at_end(&mut self) {}
    /// The simulator behind this transport, for tests and the GUI's dry-run mode.
    fn as_sim(&self) -> Option<&SimulatedTransport> {
        None
    }
    fn as_sim_mut(&mut self) -> Option<&mut SimulatedTransport> {
        None
    }
}

/// Commands allowed through `ReadOnlyTransport`: reads only (REBUILD.md §5).
pub fn is_query_command(f: &Frame) -> bool {
    if f.id == gip::ACKNOWLEDGE {
        return true; // acknowledging the device changes nothing
    }
    if f.id == gip::RUMBLE {
        return true; // vibration stores nothing
    }
    if f.id != gip::VENDOR || f.payload.is_empty() {
        return false;
    }
    // F2 starts/keeps the E0 data stream; changes no setting
    matches!(
        f.payload[0],
        cmd::READ_RANGE | cmd::VERSION | cmd::READ_PROFILE_INDEX | cmd::STREAM_START | cmd::USB_MODE
    )
}

pub struct ReadOnlyTransport {
    inner: Box<dyn Transport>,
}

impl ReadOnlyTransport {
    pub fn new(inner: Box<dyn Transport>) -> Self {
        ReadOnlyTransport { inner }
    }
}

impl Transport for ReadOnlyTransport {
    fn send(&mut self, frame: &Frame) -> Result<()> {
        if !is_query_command(frame) {
            return Err(Error::refused(format!("read-only mode: refused {}", gip::describe(frame))));
        }
        self.inner.send(frame)
    }
    fn receive(&mut self, timeout_ms: i32) -> Result<Option<Frame>> {
        self.inner.receive(timeout_ms)
    }
    fn identity(&self) -> DeviceIdentity {
        self.inner.identity()
    }
    fn describe(&self) -> String {
        format!("{} (read-only)", self.inner.describe())
    }
    fn simulated(&self) -> bool {
        self.inner.simulated()
    }
    fn read_only(&self) -> bool {
        true
    }
    fn renew(&mut self) -> Result<()> {
        self.inner.renew()
    }
    fn leave_app_mode(&mut self) {
        self.inner.leave_app_mode()
    }
    fn close(&mut self) -> Result<()> {
        self.inner.close()
    }
    fn as_sim(&self) -> Option<&SimulatedTransport> {
        self.inner.as_sim()
    }
    fn as_sim_mut(&mut self) -> Option<&mut SimulatedTransport> {
        self.inner.as_sim_mut()
    }
}
