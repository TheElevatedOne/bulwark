//! `bulwark-cli bridge`: a virtual gamepad that also has the back paddles, M and Share.
//!
//! The G7 Pro reports L4/R4/L5/R5 and M only in the `E0` stream of app mode (capture 2026-12-17); no kernel
//! driver sees them. The bridge holds the controller in app mode (which takes it away from xone, so games see
//! one pad, not two), reads the standard GIP input report plus the stream, and feeds a uinput gamepad:
//!
//!   A/B/X/Y, LB/RB, View, Menu, Xbox, LS/RS, D-pad (hat), sticks, triggers   as xone reports them
//!   R4, L4, R5, L5   BTN_TRIGGER_HAPPY5..8 (what SDL and Steam Input take as paddles 1..4)
//!   Share            BTN_TRIGGER_HAPPY10 (not KEY_RECORD: any keyboard key makes compositors treat the pad as a
//!                    keyboard, and Hyprland re-runs its config hooks for every new keyboard)
//!   M                BTN_TRIGGER_HAPPY9 (the pad itself also switches to its Shift layer while M is held)
//!
//! Rumble from games (FF_RUMBLE) is passed on as GIP rumble.

use bulwark_core::controller::Controller;
use bulwark_core::gip::{self, Frame};
use bulwark_core::protocol::{parse_input_report, parse_stream_report, ExtraState, InputState};
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventSummary, EventType, FFEffectCode, FFEffectData,
    FFEffectKind, InputEvent, InputId, KeyCode, UInputCode, UinputAbsSetup,
};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Pad {
    input: InputState,
    extra: ExtraState,
    seen_stream: bool,
}

/// (bit in InputState::buttons, key)
const BUTTONS: [(u16, KeyCode); 10] = [
    (2, KeyCode::BTN_START),
    (3, KeyCode::BTN_SELECT),
    (4, KeyCode::BTN_SOUTH),
    (5, KeyCode::BTN_EAST),
    (6, KeyCode::BTN_NORTH), // X, as xpad/xone name it
    (7, KeyCode::BTN_WEST),  // Y
    (12, KeyCode::BTN_TL),
    (13, KeyCode::BTN_TR),
    (14, KeyCode::BTN_THUMBL),
    (15, KeyCode::BTN_THUMBR),
];

fn extra_keys(e: &ExtraState, guide: bool, share: bool) -> [(KeyCode, bool); 7] {
    [
        (KeyCode::BTN_TRIGGER_HAPPY5, e.r4),
        (KeyCode::BTN_TRIGGER_HAPPY6, e.l4),
        (KeyCode::BTN_TRIGGER_HAPPY7, e.r5),
        (KeyCode::BTN_TRIGGER_HAPPY8, e.l5),
        (KeyCode::BTN_TRIGGER_HAPPY9, e.m),
        (KeyCode::BTN_TRIGGER_HAPPY10, share),
        (KeyCode::BTN_MODE, guide),
    ]
}

fn key_states(p: &Pad) -> Vec<(KeyCode, bool)> {
    let mut v: Vec<(KeyCode, bool)> = BUTTONS.iter().map(|(bit, k)| (*k, p.input.buttons & (1 << bit) != 0)).collect();
    v.extend(extra_keys(&p.extra, p.input.guide || p.extra.guide, p.input.share || p.extra.share));
    v
}

fn abs_states(p: &Pad) -> [(AbsoluteAxisCode, i32); 8] {
    let b = p.input.buttons;
    let bit = |n: u16| (b >> n & 1) as i32;
    [
        (AbsoluteAxisCode::ABS_X, p.input.lx),
        (AbsoluteAxisCode::ABS_Y, -p.input.ly - 1), // GIP: up is positive; evdev: up is negative
        (AbsoluteAxisCode::ABS_RX, p.input.rx),
        (AbsoluteAxisCode::ABS_RY, -p.input.ry - 1),
        (AbsoluteAxisCode::ABS_Z, p.input.left_trigger),
        (AbsoluteAxisCode::ABS_RZ, p.input.right_trigger),
        (AbsoluteAxisCode::ABS_HAT0X, bit(11) - bit(10)),
        (AbsoluteAxisCode::ABS_HAT0Y, bit(9) - bit(8)),
    ]
}

fn build_device(vid: u16, pid: u16, version: u16) -> std::io::Result<VirtualDevice> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for (k, _) in key_states(&Pad::default()) {
        keys.insert(k);
    }
    let mut ff = AttributeSet::<FFEffectCode>::new();
    ff.insert(FFEffectCode::FF_RUMBLE);
    let mut b = VirtualDevice::builder()?
        .name("GameSir G7 Pro (Bulwark)")
        .input_id(InputId::new(BusType::BUS_USB, vid, pid, version))
        .with_keys(&keys)?
        .with_ff(&ff)?
        .with_ff_effects_max(16);
    for (axis, min, max, fuzz, flat) in [
        (AbsoluteAxisCode::ABS_X, -32768, 32767, 16, 128),
        (AbsoluteAxisCode::ABS_Y, -32768, 32767, 16, 128),
        (AbsoluteAxisCode::ABS_RX, -32768, 32767, 16, 128),
        (AbsoluteAxisCode::ABS_RY, -32768, 32767, 16, 128),
        (AbsoluteAxisCode::ABS_Z, 0, 1023, 0, 0),
        (AbsoluteAxisCode::ABS_RZ, 0, 1023, 0, 0),
        (AbsoluteAxisCode::ABS_HAT0X, -1, 1, 0, 0),
        (AbsoluteAxisCode::ABS_HAT0Y, -1, 1, 0, 0),
    ] {
        b = b.with_absolute_axis(&UinputAbsSetup::new(axis, AbsInfo::new(0, min, max, fuzz, flat, 0)))?;
    }
    b.build()
}

/// GIP rumble takes 0..100 per motor.
fn motor(v: u16) -> u8 {
    (v as u32 * 100 / 65535) as u8
}

/// Runs until SIGINT/SIGTERM, `seconds` have passed (0 = no limit) or the controller is gone.
/// With `log`, prints every key change and a line per second with the report counts.
pub fn run(ctl: &mut Controller, seconds: u64, log: bool) -> Result<(), String> {
    run_until(ctl, seconds, log, &mut || false)
}

/// Like `run`, and also ends as soon as `stop` returns true (asked about ten times a second).
pub fn run_until(ctl: &mut Controller, seconds: u64, log: bool, stop: &mut dyn FnMut() -> bool) -> Result<(), String> {
    unsafe {
        libc::signal(libc::SIGINT, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
    let id = ctl.info().identity.clone();
    let mut dev = build_device(id.vid, id.pid, 0x0001)
        .map_err(|e| format!("cannot create the virtual gamepad (/dev/uinput: {e})"))?;
    unsafe {
        let fd = dev.as_raw_fd();
        libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
    }
    if let Ok(mut nodes) = dev.enumerate_dev_nodes_blocking() {
        if let Some(Ok(node)) = nodes.next() {
            eprintln!("virtual gamepad: {}", node.display());
        }
    }

    let state = Arc::new(Mutex::new(Pad::default()));
    let counts = Arc::new(Mutex::new((0u64, 0u64)));
    let (st, cn) = (state.clone(), counts.clone());
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        let mut p = st.lock().unwrap();
        if f.id == gip::INPUT {
            let mut s = p.input;
            if parse_input_report(&f.payload, &mut s) {
                p.input = s;
                cn.lock().unwrap().0 += 1;
            }
        } else if f.id == gip::GUIDE_KEY && !f.payload.is_empty() {
            p.input.guide = f.payload[0] != 0;
        } else if f.id == gip::VENDOR_REPLY {
            if let Some(e) = parse_stream_report(&f.payload) {
                p.extra = e;
                p.seen_stream = true;
                cn.lock().unwrap().1 += 1;
            }
        }
    })));
    // Any query opens the app session (F2 first); pump() then keeps it alive.
    ctl.read_version().map_err(|e| e.to_string())?;

    let mut effects: HashMap<i16, FFEffectData> = HashMap::new();
    let mut rumble_until: Option<Instant> = None;
    let mut last = Pad::default();
    let mut last_keys = key_states(&last);
    let mut last_abs = abs_states(&last);
    let start = Instant::now();
    let mut next_report = start + Duration::from_secs(1);
    let mut last_stop_check = start;
    eprintln!("bridge running; Ctrl+C stops it and gives the controller back to the kernel driver");
    while !STOP.load(Ordering::SeqCst) {
        if seconds > 0 && start.elapsed() >= Duration::from_secs(seconds) {
            break;
        }
        if last_stop_check.elapsed() >= Duration::from_millis(100) {
            last_stop_check = Instant::now();
            if stop() {
                break;
            }
        }
        ctl.pump(4).map_err(|e| e.to_string())?;
        let now = *state.lock().unwrap();
        if now != last {
            let mut ev: Vec<InputEvent> = Vec::new();
            let keys = key_states(&now);
            for (i, (k, down)) in keys.iter().enumerate() {
                if last_keys[i].1 != *down {
                    ev.push(InputEvent::new(EventType::KEY.0, k.code(), *down as i32));
                    if log {
                        println!("{:8.3} {:?} {}", start.elapsed().as_secs_f64(), k, if *down { "down" } else { "up" });
                    }
                }
            }
            let abs = abs_states(&now);
            for (i, (a, v)) in abs.iter().enumerate() {
                if last_abs[i].1 != *v {
                    ev.push(InputEvent::new(EventType::ABSOLUTE.0, a.0, *v));
                }
            }
            if !ev.is_empty() {
                dev.emit(&ev).map_err(|e| format!("uinput: {e}"))?;
            }
            (last, last_keys, last_abs) = (now, keys, abs);
        }

        // Force feedback requests from games.
        let pending: Vec<InputEvent> = match dev.fetch_events() {
            Ok(it) => it.collect(),
            Err(_) => Vec::new(), // WouldBlock
        };
        for e in pending {
            match e.destructure() {
                EventSummary::UInput(ue, UInputCode::UI_FF_UPLOAD, _) => {
                    if let Ok(mut up) = dev.process_ff_upload(ue) {
                        effects.insert(up.effect_id(), up.effect());
                        up.set_retval(0);
                    }
                }
                EventSummary::UInput(ue, UInputCode::UI_FF_ERASE, _) => {
                    if let Ok(mut er) = dev.process_ff_erase(ue) {
                        effects.remove(&(er.effect_id() as i16));
                        er.set_retval(0);
                    }
                }
                EventSummary::ForceFeedback(_, code, value) => {
                    let fx = effects.get(&(code.0 as i16)).copied();
                    let (strong, weak, len) = match fx.map(|f| (f.kind, f.replay.length)) {
                        Some((FFEffectKind::Rumble { strong_magnitude, weak_magnitude }, len)) if value > 0 => {
                            (strong_magnitude, weak_magnitude, len)
                        }
                        _ => (0, 0, 0),
                    };
                    let ms = if len == 0 { 2550 } else { (len as i32).min(2550) };
                    let _ = ctl.rumble(0, 0, motor(strong), motor(weak), if strong | weak == 0 { 0 } else { ms });
                    rumble_until =
                        (strong | weak != 0 && len == 0).then(|| Instant::now() + Duration::from_millis(2400));
                    if log {
                        println!("{:8.3} rumble {} {}", start.elapsed().as_secs_f64(), motor(strong), motor(weak));
                    }
                }
                _ => {}
            }
        }
        if rumble_until.is_some_and(|t| Instant::now() >= t) {
            rumble_until = None; // an endless effect: GIP rumble lasts 2.55 s at most, games re-trigger it
        }
        if log && Instant::now() >= next_report {
            next_report += Duration::from_secs(1);
            let mut c = counts.lock().unwrap();
            eprintln!("input reports {} /s, stream reports {} /s", c.0, c.1);
            *c = (0, 0);
        }
    }
    let _ = ctl.rumble(0, 0, 0, 0, 0);
    // The standard input report only arrives when something changes, the stream runs all the time.
    if !state.lock().unwrap().seen_stream {
        return Err("bridge ended without a single stream report from the controller".into());
    }
    Ok(())
}
