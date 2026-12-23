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
//!
//! A second device, "... Motion Sensors", carries the accelerometer (ABS_X/Y/Z) and the gyro (ABS_RX/RY/RZ) with
//! INPUT_PROP_ACCELEROMETER, the way the kernel's PlayStation driver does it; the controller has the same axes.

use bulwark_core::controller::Controller;
use bulwark_core::gip::{self, Frame};
use crate::live::{catch_signals, stopped};
use bulwark_core::protocol::{
    parse_input_report, parse_stream_report, ExtraState, InputState, StreamState, ACCEL_LSB_PER_G, GYRO_LSB_PER_DPS,
};
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventSummary, EventType, FFEffectCode, FFEffectData,
    FFEffectKind, InputEvent, InputId, KeyCode, MiscCode, PropType, UInputCode, UinputAbsSetup,
};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Options {
    /// Print every key change, and the report rates once a second.
    pub log: bool,
    /// Create the motion sensor device.
    pub motion: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { log: false, motion: true }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Pad {
    input: InputState,
    stream: StreamState,
}

/// Units per °/s, as the kernel's PlayStation driver has it.
const GYRO_RESOLUTION: i32 = 1024;
const MOTION_AXES: [AbsoluteAxisCode; 6] = [
    AbsoluteAxisCode::ABS_X,
    AbsoluteAxisCode::ABS_Y,
    AbsoluteAxisCode::ABS_Z,
    AbsoluteAxisCode::ABS_RX,
    AbsoluteAxisCode::ABS_RY,
    AbsoluteAxisCode::ABS_RZ,
];

fn build_motion_device(vid: u16, pid: u16, version: u16) -> std::io::Result<VirtualDevice> {
    let mut props = AttributeSet::<PropType>::new();
    props.insert(PropType::ACCELEROMETER);
    let mut msc = AttributeSet::<MiscCode>::new();
    msc.insert(MiscCode::MSC_TIMESTAMP);
    let mut b = VirtualDevice::builder()?
        .name("GameSir G7 Pro (Bulwark) Motion Sensors")
        .input_id(InputId::new(BusType::BUS_USB, vid, pid, version))
        .with_properties(&props)?
        .with_msc(&msc)?;
    let gyro_max = (32768.0 / GYRO_LSB_PER_DPS) as i32 * GYRO_RESOLUTION;
    for (i, axis) in MOTION_AXES.into_iter().enumerate() {
        let (max, resolution) = if i < 3 { (32768, ACCEL_LSB_PER_G as i32) } else { (gyro_max, GYRO_RESOLUTION) };
        b = b.with_absolute_axis(&UinputAbsSetup::new(axis, AbsInfo::new(0, -max, max, 16, 0, resolution)))?;
    }
    b.build()
}

fn motion_events(s: &StreamState, since_start: Duration) -> Vec<InputEvent> {
    let gyro = s.gyro.map(|v| (v as f64 * GYRO_RESOLUTION as f64 / GYRO_LSB_PER_DPS) as i32);
    let values = s.accel.iter().map(|v| *v as i32).chain(gyro);
    let mut ev: Vec<InputEvent> =
        MOTION_AXES.iter().zip(values).map(|(a, v)| InputEvent::new(EventType::ABSOLUTE.0, a.0, v)).collect();
    let micros = since_start.as_micros() as u32 as i32; // wraps, like the kernel's
    ev.push(InputEvent::new(EventType::MISC.0, MiscCode::MSC_TIMESTAMP.0, micros));
    ev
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
    let e = &p.stream.extra;
    v.extend(extra_keys(e, p.input.guide || e.guide, p.input.share || e.share));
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
pub fn run(ctl: &mut Controller, seconds: u64, o: Options) -> Result<(), String> {
    run_until(ctl, seconds, o, &mut || false)
}

/// Like `run`, and also ends as soon as `stop` returns true (asked about ten times a second).
pub fn run_until(ctl: &mut Controller, seconds: u64, o: Options, stop: &mut dyn FnMut() -> bool) -> Result<(), String> {
    let log = o.log;
    catch_signals();
    let id = ctl.info().identity.clone();
    let mut dev = build_device(id.vid, id.pid, 0x0001)
        .map_err(|e| format!("cannot create the virtual gamepad (/dev/uinput: {e})"))?;
    // SAFETY: plain fcntl on a descriptor that `dev` keeps open.
    unsafe {
        let fd = dev.as_raw_fd();
        libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
    }
    if let Ok(mut nodes) = dev.enumerate_dev_nodes_blocking() {
        if let Some(Ok(node)) = nodes.next() {
            eprintln!("virtual gamepad: {}", node.display());
        }
    }
    let mut motion = None;
    if o.motion {
        match build_motion_device(id.vid, id.pid, 0x0001) {
            Ok(d) => motion = Some(d),
            Err(e) => eprintln!("no motion sensor device: {e}"),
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
            if let Some(s) = parse_stream_report(&f.payload) {
                p.stream = s;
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
    let (mut stream_reports, mut last_count) = (0u64, 0u64);
    eprintln!("bridge running; Ctrl+C stops it and gives the controller back to the kernel driver");
    while !stopped() {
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
        let count = counts.lock().unwrap().1;
        if count != last_count {
            stream_reports += count.saturating_sub(last_count);
            last_count = count;
            if let Some(m) = motion.as_mut() {
                m.emit(&motion_events(&now.stream, start.elapsed())).map_err(|e| format!("uinput: {e}"))?;
            }
        }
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
            last_count = 0;
        }
    }
    let _ = ctl.rumble(0, 0, 0, 0, 0);
    // The standard input report only arrives when something changes, the stream runs all the time.
    if stream_reports == 0 {
        return Err("bridge ended without a single stream report from the controller".into());
    }
    Ok(())
}
