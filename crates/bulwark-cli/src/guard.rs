//! `bulwark-cli dongle-guard`: the root service for the 2.4 GHz dongle (`bulwark_core::dongle`), with the virtual gamepad
//! of the bridge as the controller's gamepad.

use crate::bridge::{self, VirtualPad};
use crate::live::{catch_signals, stopped};
use bulwark_core::dongle::{DongleGuard, Step};
use bulwark_core::transport::ReadOnlyTransport;
use bulwark_core::usb::{UsbCandidate, UsbTransport};
use bulwark_core::{Controller, ControllerOptions};
use std::time::{Duration, Instant};

pub fn run() -> Result<(), String> {
    catch_signals();
    let mut guard = DongleGuard::start(|line| eprintln!("{line}"))?;
    eprintln!("dongle guard running");
    // It stays while a program has the controller, and goes when the controller is switched off.
    let mut pad: Option<VirtualPad> = None;
    while !stopped() {
        match guard.step() {
            Step::Serve(c) => {
                let start = Instant::now();
                let result = serve(&c, &mut pad, &mut guard);
                guard.served(start, result);
            }
            Step::ControllerOff => pad = None,
            Step::Nothing => {}
        }
        if let Some(p) = &mut pad {
            p.requests();
        }
        std::thread::sleep(Duration::from_millis(if pad.is_some() { 20 } else { 200 }));
    }
    drop(pad);
    guard.stop();
    Ok(())
}

fn serve(c: &UsbCandidate, pad: &mut Option<VirtualPad>, guard: &mut DongleGuard) -> Result<(), String> {
    let transport = UsbTransport::open(c).map_err(|e| e.to_string())?;
    let mut ctl = Controller::new(Box::new(ReadOnlyTransport::new(Box::new(transport))), ControllerOptions::default());
    ctl.read_version().map_err(|e| e.to_string())?; // no gamepad for a controller that does not answer
    let pad = match pad {
        Some(p) => p,
        None => pad.insert(VirtualPad::new(&ctl.info().identity, bridge::Options::default())?),
    };
    bridge::serve(&mut ctl, pad, &mut || guard.wanted())
}
