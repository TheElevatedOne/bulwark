//! Bulwark core: GIP framing, the GameSir command set, the profile model and byte codec, a simulated controller
//! and libusb access for GameSir G7-family controllers. See REBUILD.md for the reverse-engineered protocol.

pub mod backup;
pub mod calibration;
pub mod codec;
pub mod controller;
pub mod devices;
pub mod dongle;
pub mod gip;
pub mod hex;
pub mod hostkeys;
pub mod jsonx;
pub mod light;
pub mod names;
pub mod profile;
pub mod protocol;
pub mod sim;
pub mod transport;
pub mod usb;

pub use controller::{open_simulated_controller, open_usb_controller, Controller, ControllerInfo, ControllerOptions};
pub use jsonx::Json;
pub use transport::{Error, Result};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
