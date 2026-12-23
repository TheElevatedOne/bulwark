//! A virtual gamepad that also has the back paddles, M and Share, for `bulwark-cli bridge` and the dongle guard.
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
//!
//! A third one, "... Keyboard", exists only if a profile maps buttons to keyboard keys or mouse buttons.

use crate::live::{catch_signals, stopped};
use bulwark_core::controller::Controller;
use bulwark_core::gip::{self, Frame};
use bulwark_core::hostkeys::{self, HostKeys};
use bulwark_core::profile::SHIFT_SLOT;
use bulwark_core::protocol::{
    cmd, parse_input_report, parse_stream_report, region, ExtraState, InputState, StreamState, ACCEL_LSB_PER_G,
    GYRO_LSB_PER_DPS,
};
use bulwark_core::transport::DeviceIdentity;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventSummary, EventType, FFEffectCode, FFEffectData,
    FFEffectKind, InputEvent, InputId, KeyCode, MiscCode, PropType, RelativeAxisCode, UInputCode, UinputAbsSetup,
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

/// The keyboard keys in the order of their target codes, from 0x32 (names.rs).
const KEYBOARD: [KeyCode; 107] = [
    KeyCode::KEY_ESC, KeyCode::KEY_F1, KeyCode::KEY_F2, KeyCode::KEY_F3, KeyCode::KEY_F4, KeyCode::KEY_F5,
    KeyCode::KEY_F6, KeyCode::KEY_F7, KeyCode::KEY_F8, KeyCode::KEY_F9, KeyCode::KEY_F10, KeyCode::KEY_F11,
    KeyCode::KEY_F12, KeyCode::KEY_GRAVE, KeyCode::KEY_1, KeyCode::KEY_2, KeyCode::KEY_3, KeyCode::KEY_4,
    KeyCode::KEY_5, KeyCode::KEY_6, KeyCode::KEY_7, KeyCode::KEY_8, KeyCode::KEY_9, KeyCode::KEY_0,
    KeyCode::KEY_MINUS, KeyCode::KEY_EQUAL, KeyCode::KEY_BACKSPACE, KeyCode::KEY_TAB, KeyCode::KEY_Q, KeyCode::KEY_W,
    KeyCode::KEY_E, KeyCode::KEY_R, KeyCode::KEY_T, KeyCode::KEY_Y, KeyCode::KEY_U, KeyCode::KEY_I, KeyCode::KEY_O,
    KeyCode::KEY_P, KeyCode::KEY_LEFTBRACE, KeyCode::KEY_RIGHTBRACE, KeyCode::KEY_BACKSLASH, KeyCode::KEY_CAPSLOCK,
    KeyCode::KEY_A, KeyCode::KEY_S, KeyCode::KEY_D, KeyCode::KEY_F, KeyCode::KEY_G, KeyCode::KEY_H, KeyCode::KEY_J,
    KeyCode::KEY_K, KeyCode::KEY_L, KeyCode::KEY_SEMICOLON, KeyCode::KEY_APOSTROPHE, KeyCode::KEY_ENTER,
    KeyCode::KEY_LEFTSHIFT, KeyCode::KEY_Z, KeyCode::KEY_X, KeyCode::KEY_C, KeyCode::KEY_V, KeyCode::KEY_B,
    KeyCode::KEY_N, KeyCode::KEY_M, KeyCode::KEY_COMMA, KeyCode::KEY_DOT, KeyCode::KEY_SLASH,
    KeyCode::KEY_RIGHTSHIFT, KeyCode::KEY_LEFTCTRL, KeyCode::KEY_LEFTMETA, KeyCode::KEY_LEFTALT, KeyCode::KEY_SPACE,
    KeyCode::KEY_RIGHTALT, KeyCode::KEY_RIGHTCTRL, KeyCode::KEY_INSERT, KeyCode::KEY_HOME, KeyCode::KEY_PAGEUP,
    KeyCode::KEY_DELETE, KeyCode::KEY_END, KeyCode::KEY_PAGEDOWN, KeyCode::KEY_UP, KeyCode::KEY_DOWN,
    KeyCode::KEY_LEFT, KeyCode::KEY_RIGHT, KeyCode::KEY_NUMLOCK, KeyCode::KEY_KPSLASH, KeyCode::KEY_KPASTERISK,
    KeyCode::KEY_KPMINUS, KeyCode::KEY_KPPLUS, KeyCode::KEY_KPDOT, KeyCode::KEY_KPENTER, KeyCode::KEY_KP0,
    KeyCode::KEY_KP1, KeyCode::KEY_KP2, KeyCode::KEY_KP3, KeyCode::KEY_KP4, KeyCode::KEY_KP5, KeyCode::KEY_KP6,
    KeyCode::KEY_KP7, KeyCode::KEY_KP8, KeyCode::KEY_KP9, KeyCode::KEY_PLAYPAUSE, KeyCode::KEY_STOPCD,
    KeyCode::KEY_NEXTSONG, KeyCode::KEY_PREVIOUSSONG, KeyCode::KEY_MUTE, KeyCode::KEY_VOLUMEUP,
    KeyCode::KEY_VOLUMEDOWN, KeyCode::KEY_MICMUTE,
];
/// From 0xC8. Buttons 4 and 5 are the other way round on the controller.
const MOUSE: [KeyCode; 5] =
    [KeyCode::BTN_LEFT, KeyCode::BTN_MIDDLE, KeyCode::BTN_RIGHT, KeyCode::BTN_EXTRA, KeyCode::BTN_SIDE];

/// The event for a target code that goes down or up. A turn of the wheel has no "up".
fn host_event(code: u8, down: bool) -> Option<InputEvent> {
    let key = match code {
        0x32..=0x9C => KEYBOARD[code as usize - 0x32],
        0xC8..=0xCC => MOUSE[code as usize - 0xC8],
        0xCD | 0xCE if down => {
            let turn = if code == 0xCD { 1 } else { -1 };
            return Some(InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_WHEEL.0, turn));
        }
        _ => return None,
    };
    Some(InputEvent::new(EventType::KEY.0, key.code(), down as i32))
}

fn build_keyboard(vid: u16, pid: u16, version: u16) -> std::io::Result<VirtualDevice> {
    let keys: AttributeSet<KeyCode> = KEYBOARD.into_iter().chain(MOUSE).collect();
    // Without the pointer axes the system would not take it for a mouse.
    let axes: AttributeSet<RelativeAxisCode> =
        [RelativeAxisCode::REL_X, RelativeAxisCode::REL_Y, RelativeAxisCode::REL_WHEEL].into_iter().collect();
    VirtualDevice::builder()?
        .name("GameSir G7 Pro (Bulwark) Keyboard")
        .input_id(InputId::new(BusType::BUS_USB, vid, pid, version))
        .with_keys(&keys)?
        .with_relative_axes(&axes)?
        .build()
}

/// GIP rumble takes 0..100 per motor.
fn motor(v: u16) -> u8 {
    (v as u32 * 100 / 65535) as u8
}

/// The virtual gamepad with its motion sensors, and a keyboard once a profile needs one. It can outlive a session with
/// the controller, so that games do not lose it.
pub struct VirtualPad {
    pad: VirtualDevice,
    motion: Option<VirtualDevice>,
    keyboard: Option<VirtualDevice>,
    id: (u16, u16),
    effects: HashMap<i16, FFEffectData>,
    shown: Pad,
    keys_down: Vec<u8>,
    created: Instant,
    log: bool,
}

fn uinput(e: std::io::Error) -> String {
    format!("uinput: {e}")
}

impl VirtualPad {
    pub fn new(id: &DeviceIdentity, o: Options) -> Result<Self, String> {
        let mut pad = build_device(id.vid, id.pid, 0x0001)
            .map_err(|e| format!("cannot create the virtual gamepad (/dev/uinput: {e})"))?;
        // SAFETY: plain fcntl on a descriptor that `pad` keeps open.
        unsafe {
            let fd = pad.as_raw_fd();
            libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
        }
        if let Some(Ok(node)) = pad.enumerate_dev_nodes_blocking().ok().and_then(|mut nodes| nodes.next()) {
            eprintln!("virtual gamepad: {}", node.display());
        }
        let motion = o.motion.then(|| build_motion_device(id.vid, id.pid, 0x0001)).and_then(|d| {
            d.map_err(|e| eprintln!("no motion sensor device: {e}")).ok()
        });
        Ok(VirtualPad {
            pad,
            motion,
            keyboard: None,
            id: (id.vid, id.pid),
            effects: HashMap::new(),
            shown: Pad::default(),
            keys_down: Vec::new(),
            created: Instant::now(),
            log: o.log,
        })
    }

    fn show(&mut self, now: &Pad) -> Result<(), String> {
        if *now == self.shown {
            return Ok(());
        }
        let mut ev = Vec::new();
        for ((k, down), (_, was)) in key_states(now).into_iter().zip(key_states(&self.shown)) {
            if down != was {
                ev.push(InputEvent::new(EventType::KEY.0, k.code(), down as i32));
                if self.log {
                    println!("{:8.3} {k:?} {}", self.created.elapsed().as_secs_f64(), if down { "down" } else { "up" });
                }
            }
        }
        for ((a, v), (_, was)) in abs_states(now).into_iter().zip(abs_states(&self.shown)) {
            if v != was {
                ev.push(InputEvent::new(EventType::ABSOLUTE.0, a.0, v));
            }
        }
        self.shown = *now;
        if ev.is_empty() {
            return Ok(());
        }
        self.pad.emit(&ev).map_err(uinput)
    }

    fn show_motion(&mut self, s: &StreamState) -> Result<(), String> {
        let events = motion_events(s, self.created.elapsed());
        self.motion.as_mut().map_or(Ok(()), |m| m.emit(&events).map_err(uinput))
    }

    /// Holds exactly these target codes on the virtual keyboard.
    fn hold(&mut self, codes: Vec<u8>) -> Result<(), String> {
        if codes == self.keys_down {
            return Ok(());
        }
        let up = self.keys_down.iter().filter(|c| !codes.contains(c)).filter_map(|c| host_event(*c, false));
        let down = codes.iter().filter(|c| !self.keys_down.contains(c)).filter_map(|c| host_event(*c, true));
        let events: Vec<InputEvent> = up.chain(down).collect();
        self.keys_down = codes;
        match self.keyboard.as_mut() {
            Some(k) if !events.is_empty() => k.emit(&events).map_err(uinput),
            _ => Ok(()),
        }
    }

    /// Lets go of everything.
    fn release(&mut self) -> Result<(), String> {
        self.hold(Vec::new())?;
        self.show(&Pad::default())
    }

    fn add_keyboard(&mut self) {
        if self.keyboard.is_none() {
            match build_keyboard(self.id.0, self.id.1, 0x0001) {
                Ok(k) => self.keyboard = Some(k),
                Err(e) => eprintln!("no virtual keyboard: {e}"),
            }
        }
    }

    /// Answers the games' force feedback requests, which would block them otherwise. Returns the vibrations they want:
    /// strong and weak motor, and how long (`None` = until the next one).
    pub fn requests(&mut self) -> Vec<(u8, u8, Option<Duration>)> {
        let pending: Vec<InputEvent> = self.pad.fetch_events().map(|e| e.collect()).unwrap_or_default(); // WouldBlock
        let mut out = Vec::new();
        for e in pending {
            match e.destructure() {
                EventSummary::UInput(ue, UInputCode::UI_FF_UPLOAD, _) => {
                    if let Ok(mut up) = self.pad.process_ff_upload(ue) {
                        self.effects.insert(up.effect_id(), up.effect());
                        up.set_retval(0);
                    }
                }
                EventSummary::UInput(ue, UInputCode::UI_FF_ERASE, _) => {
                    if let Ok(mut er) = self.pad.process_ff_erase(ue) {
                        self.effects.remove(&(er.effect_id() as i16));
                        er.set_retval(0);
                    }
                }
                EventSummary::ForceFeedback(_, code, value) => {
                    let effect = self.effects.get(&(code.0 as i16)).filter(|_| value > 0);
                    out.push(match effect.map(|f| (f.kind, f.replay.length)) {
                        Some((FFEffectKind::Rumble { strong_magnitude, weak_magnitude }, length)) => (
                            motor(strong_magnitude),
                            motor(weak_magnitude),
                            (length != 0).then(|| Duration::from_millis(length as u64)),
                        ),
                        _ => (0, 0, None),
                    });
                }
                _ => {}
            }
        }
        out
    }
}

/// The controller plays a vibration for 2.55 s at most, so longer ones are sent again.
const VIBRATION_AGAIN: Duration = Duration::from_millis(2000);

/// The vibration that the controller plays.
#[derive(Default)]
struct Motors {
    strong: u8,
    weak: u8,
    end: Option<Instant>,
    again: Option<Instant>,
}

/// What the controller sent last. The frame handler fills it.
#[derive(Default, Clone, Copy)]
struct Seen {
    pad: Pad,
    input_reports: u64,
    stream_reports: u64,
    /// The active profile was changed on the controller.
    switched: bool,
}

fn follow(ctl: &mut Controller) -> Arc<Mutex<Seen>> {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let inner = seen.clone();
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        let mut s = inner.lock().unwrap();
        match f.id {
            gip::INPUT if parse_input_report(&f.payload, &mut s.pad.input) => s.input_reports += 1,
            gip::GUIDE_KEY => s.pad.input.guide = f.payload.first().is_some_and(|v| *v != 0),
            gip::VENDOR_REPLY if f.payload.first() == Some(&cmd::NOTIFY) => s.switched = true,
            gip::VENDOR_REPLY => {
                if let Some(report) = parse_stream_report(&f.payload) {
                    s.pad.stream = report;
                    s.stream_reports += 1;
                }
            }
            _ => {}
        }
    })));
    seen
}

/// Keyboard keys and mouse buttons of the active profile, and of the Shift layer, which counts while M is held.
struct Layers {
    slot: usize,
    active: HostKeys,
    shift: HostKeys,
}

impl Layers {
    fn read(ctl: &mut Controller, pad: &mut VirtualPad) -> bulwark_core::Result<Self> {
        let mut l = Layers { slot: 0, active: HostKeys::default(), shift: read_keys(ctl, SHIFT_SLOT)? };
        l.follow(ctl, pad)?;
        Ok(l)
    }

    /// Reads the mapping of the active profile if it is a different one now.
    fn follow(&mut self, ctl: &mut Controller, pad: &mut VirtualPad) -> bulwark_core::Result<()> {
        if let Some(slot) = ctl.read_profile_index()?.filter(|s| (1..SHIFT_SLOT).contains(s) && *s != self.slot) {
            (self.slot, self.active) = (slot, read_keys(ctl, slot)?);
        }
        if !self.active.is_empty() || !self.shift.is_empty() {
            pad.add_keyboard();
        }
        Ok(())
    }
}

fn read_keys(ctl: &mut Controller, slot: usize) -> bulwark_core::Result<HostKeys> {
    let at = hostkeys::RECORDS;
    Ok(HostKeys::new(&ctl.read_range(region::profile(slot), at.start as u16, at.len(), None)?))
}

/// A controller that is linked sends about 62 stream reports a second.
const SILENCE: Duration = Duration::from_secs(5);

/// Is the controller's gamepad until `stop` returns true (asked about fifty times a second), SIGINT or SIGTERM arrives, or
/// the controller is gone.
pub fn serve(ctl: &mut Controller, pad: &mut VirtualPad, stop: &mut dyn FnMut() -> bool) -> Result<(), String> {
    let seen = follow(ctl);
    let result = serve_loop(ctl, pad, stop, &seen);
    ctl.set_frame_handler(None);
    let _ = ctl.rumble(0, 0, 0, 0, 0);
    result.and(pad.release())
}

fn serve_loop(
    ctl: &mut Controller,
    pad: &mut VirtualPad,
    stop: &mut dyn FnMut() -> bool,
    seen: &Mutex<Seen>,
) -> Result<(), String> {
    let text = |e: bulwark_core::Error| e.to_string();
    let mut layers = Layers::read(ctl, pad).map_err(text)?;
    let mut motors = Motors::default();
    let (mut last, mut counted) = (Seen::default(), Seen::default());
    let mut heard = Instant::now();
    let (mut next_stop, mut next_log) = (heard, heard + Duration::from_secs(1));
    while !stopped() {
        ctl.pump_one(10).map_err(text)?;
        let (now, s) = (Instant::now(), *seen.lock().unwrap());
        if s.stream_reports != last.stream_reports {
            heard = now;
            pad.show_motion(&s.pad.stream)?;
        } else if now - heard > SILENCE {
            return Err("the controller has stopped sending".into());
        }
        pad.show(&s.pad)?;
        if s.stream_reports > 0 {
            let layer = if s.pad.stream.extra.m { &mut layers.shift } else { &mut layers.active };
            pad.hold(layer.held(&s.pad.stream, pad.created.elapsed()))?;
        }
        last = s;

        for (strong, weak, length) in pad.requests() {
            if pad.log {
                println!("{:8.3} rumble {strong} {weak}", pad.created.elapsed().as_secs_f64());
            }
            motors = Motors { strong, weak, end: length.map(|l| now + l), again: Some(now) };
        }
        if motors.again.is_some_and(|t| now >= t) {
            let left = motors.end.map_or(2550, |end| end.saturating_duration_since(now).as_millis().min(2550) as i32);
            ctl.rumble(0, 0, motors.strong, motors.weak, left).map_err(text)?;
            let more = motors.strong | motors.weak != 0 && left == 2550;
            motors.again = more.then_some(now + VIBRATION_AGAIN);
        }
        // While M is held the controller announces the Shift layer 16 times a second.
        if s.switched && !s.pad.stream.extra.m {
            seen.lock().unwrap().switched = false;
            layers.follow(ctl, pad).map_err(text)?;
        }
        if now >= next_stop {
            next_stop = now + Duration::from_millis(20);
            if stop() {
                break;
            }
        }
        if pad.log && now >= next_log {
            next_log = now + Duration::from_secs(1);
            let (input, stream) = (s.input_reports - counted.input_reports, s.stream_reports - counted.stream_reports);
            eprintln!("input reports {input} /s, stream reports {stream} /s");
            counted = s;
        }
    }
    Ok(())
}

/// `bulwark-cli bridge`: runs until SIGINT/SIGTERM, `seconds` have passed (0 = no limit) or the controller is gone.
pub fn run(ctl: &mut Controller, seconds: u64, o: Options) -> Result<(), String> {
    catch_signals();
    let mut pad = VirtualPad::new(&ctl.info().identity, o)?;
    eprintln!("bridge running; Ctrl+C stops it and gives the controller back to the kernel driver");
    let start = Instant::now();
    serve(ctl, &mut pad, &mut || seconds > 0 && start.elapsed() >= Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bulwark_core::names::{device_target_code, device_target_id};

    #[test]
    fn host_events() {
        for code in 0..=255u8 {
            let named = device_target_id(code).is_some_and(|id| id.starts_with("KB_") || id.starts_with("MS_"));
            assert_eq!(host_event(code, true).is_some(), named, "{code:02x}");
            assert_eq!(hostkeys::is_host_key(code), named, "{code:02x}");
        }
        for (id, key) in [
            ("KB_A", KeyCode::KEY_A),
            ("KB_0", KeyCode::KEY_0),
            ("KB_ENTER", KeyCode::KEY_ENTER),
            ("KB_RCTRL", KeyCode::KEY_RIGHTCTRL),
            ("KB_NUM_LEFT", KeyCode::KEY_LEFT),
            ("KB_NUM_9", KeyCode::KEY_KP9),
            ("KB_NUM_MIC_MUTE", KeyCode::KEY_MICMUTE),
            ("MS_RIGHT_CLICK", KeyCode::BTN_RIGHT),
            ("MS_BUTTON4", KeyCode::BTN_SIDE),
        ] {
            let e = host_event(device_target_code(id).unwrap(), true).unwrap();
            assert_eq!((e.code(), e.value()), (key.code(), 1), "{id}");
        }
        assert_eq!(host_event(0xCE, true).unwrap().value(), -1);
        assert!(host_event(0xCE, false).is_none());
    }
}
