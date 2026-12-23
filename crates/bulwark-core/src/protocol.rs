//! GameSir command set inside GIP (REBUILD.md §5 and "Windows capture + first Linux GIP contact").
//!
//! Verified on the wire (Windows capture of Nexus 2.5.24.0, and from Linux on 2026-11-20):
//!   host -> controller   GIP 0x0F, options 0x00, own seq: [cmd ...]
//!   controller -> host   GIP 0x10, options 0x00, its own seq: 60-byte payload, [reply ...]
//! A reply is the request + 1 (04 -> 05, 09 -> 0A, 0B -> 0C) or 06 (generic ACK for 03 and 07).

pub mod cmd {
    // Requests (GIP 0x0F)
    /// [03 region addr_hi addr_lo len data..] -> 06 (verified)
    pub const WRITE_RANGE: u8 = 0x03;
    /// [04 region addr_hi addr_lo len] -> 05 (verified)
    pub const READ_RANGE: u8 = 0x04;
    /// [07 slot] -> 06 (verified); 1..4 = profile, 5 = Shift layer
    pub const SWITCH_PROFILE: u8 = 0x07;
    /// [09] -> 0A (verified)
    pub const VERSION: u8 = 0x09;
    /// [0B] -> 0C (verified)
    pub const READ_PROFILE_INDEX: u8 = 0x0B;
    /// [F2] starts the E0 stream, [F2 00] keeps it alive (~316 ms)
    pub const STREAM_START: u8 = 0xF2;
    // Replies (GIP 0x10)
    /// [05 region addr_hi addr_lo len data..]
    pub const READ_REPLY: u8 = 0x05;
    /// [06 status]: 00 done, 01 busy (the controller is stuck, see `Controller::renew_session`), 03 profile selection
    /// not saved
    pub const ACK: u8 = 0x06;
    /// [0A "0251" as UTF-16LE]
    pub const VERSION_REPLY: u8 = 0x0A;
    /// [0C slot]
    pub const PROFILE_INDEX_REPLY: u8 = 0x0C;
    /// [0F 30 00 00 00 01] unsolicited: profile changed on the controller
    pub const NOTIFY: u8 = 0x0F;
    /// ~62 Hz stream after F2, see `StreamState`
    pub const STREAM: u8 = 0xE0;
    /// Calibration: [FE type mask], type `CAL_*`, mask `CALIBRATE_*`; no reply frame, progress is in the stream.
    pub const CALIBRATE: u8 = 0xFE;
    /// [21] -> 22 (firmware 2.5.5; 2.5.1 does not answer), see `UsbModeStatus`
    pub const USB_MODE: u8 = 0x21;
    pub const USB_MODE_REPLY: u8 = 0x22;
    /// [23 <XInput type 06|08> <stored mode>] -> 24 status + the bytes of 22
    pub const SET_USB_MODE: u8 = 0x23;
    pub const SET_USB_MODE_REPLY: u8 = 0x24;
    // Known, not used: 10 region addr_hi addr_lo len -> 11 (same data as 04 -> 05; Nexus reads with it after a
    // "profile changed" notification), E2 side direction 00 offset -> E3 status (stick centre), 0D light state.
}

/// The region byte of 03/04 selects what is addressed; every region starts at address 0.
pub mod region {
    /// Shift layer, same layout as a profile.
    pub const SHIFT: u8 = 0x05;
    /// Light settings.
    pub const LIGHT: u8 = 0x20;
    /// 1..4, 5 = Shift.
    pub const fn profile(slot: usize) -> u8 {
        slot as u8
    }
}

/// Max data bytes per read/write (55).
pub const CHUNK: usize = 0x37;
/// Every 0x10 reply payload is 60 bytes.
pub const REPLY_PAYLOAD: usize = 60;
/// Regions 1..5 (8 x 0x37 + 0x28).
pub const PROFILE_BYTES: usize = 480;
/// Region 0x20 (9 x 0x37 + 0x10).
pub const LIGHT_BYTES: usize = 511;

/// USB identity of the G7 Pro in XInput mode at plug-in.
pub const PID_XINPUT_MODE: u16 = 0x100A;

pub fn build_read_range(region: u8, addr: u16, len: u8) -> Vec<u8> {
    vec![cmd::READ_RANGE, region, (addr >> 8) as u8, (addr & 0xff) as u8, len]
}

pub fn build_write_range(region: u8, addr: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![cmd::WRITE_RANGE, region, (addr >> 8) as u8, (addr & 0xff) as u8, data.len() as u8];
    p.extend_from_slice(data);
    // Nexus always sends a write as a full 60-byte payload, zero padded (every capture). Firmware 2.5.5 accepts
    // one short write and then answers `06 01` to everything and drops the session (hardware, 2026-12-17).
    p.resize(REPLY_PAYLOAD, 0);
    p
}

/// GIP 0x09 payload: 00 0F LT RT L R duration/10 delay repeat. Nexus' stop is "00 0F 00 00 00 00 FF 00 EB".
pub fn build_rumble(lt: u8, rt: u8, left: u8, right: u8, duration_ms: i32) -> Vec<u8> {
    let d = (duration_ms / 10).clamp(0, 255) as u8;
    vec![0x00, 0x0F, lt, rt, left, right, d, 0x00, 0x00]
}

/// The "gamesirapp" knock: ten 8-byte XUSB rumble OUT reports (value, stop, value, stop, ...) that Nexus sends
/// ~15 ms apart on the XInput-mode interface 0 to switch the controller into GIP APP mode. Not persistent.
pub fn knock_reports() -> Vec<[u8; 8]> {
    let word = b"gamesirapp";
    let mut out = Vec::new();
    for pair in word.chunks(2) {
        out.push([0x00, 0x08, 0x00, pair[0], pair[1], 0x00, 0x00, 0x00]);
        out.push([0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    }
    out
}

/// Advanced ("XInputHID") mode, firmware 2.5.5 and later: a plain HID gamepad. Nexus' INF covers 0x6700..=0x68FF.
pub const PID_ADVANCED_FIRST: u16 = 0x6700;
pub const PID_ADVANCED_LAST: u16 = 0x68FF;

/// The knock for advanced mode, as GameSir's driver helper sends it (decompiled GameSirNexusDriverInstaller.exe,
/// `SendXInputHidSequence`): HID output report 2 `02 0F 00 00 L R FF 00 00` with each letter scaled to 0..100
/// (`v * 100 / 255`), 25 ms apart, no stop in between, then one all-zero report. The helper repeats the whole
/// sequence every 500 ms until the device is gone.
pub fn knock_reports_hid() -> Vec<[u8; 9]> {
    let scale = |v: u8| (v as u32 * 100 / 255) as u8;
    let mut out: Vec<[u8; 9]> =
        b"gamesirapp".chunks(2).map(|p| [0x02, 0x0F, 0x00, 0x00, scale(p[0]), scale(p[1]), 0xFF, 0x00, 0x00]).collect();
    out.push([0x02, 0x0F, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00]);
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeReply {
    pub region: u8,
    pub addr: u16,
    pub data: Vec<u8>,
}

/// Parses [05 region addr_hi addr_lo len data..].
pub fn parse_range_reply(p: &[u8]) -> Option<RangeReply> {
    if p.len() < 5 || p[0] != cmd::READ_REPLY {
        return None;
    }
    let len = p[4] as usize;
    if 5 + len > p.len() {
        return None;
    }
    Some(RangeReply { region: p[1], addr: (p[2] as u16) << 8 | p[3] as u16, data: p[5..5 + len].to_vec() })
}

/// Parses [0A <UTF-16LE digits>] into e.g. "0251".
pub fn parse_version_reply(p: &[u8]) -> String {
    let mut s = String::new();
    if p.is_empty() || p[0] != cmd::VERSION_REPLY {
        return s;
    }
    let mut i = 1;
    while i + 1 < p.len() {
        let c = p[i] as u16 | (p[i + 1] as u16) << 8;
        if c == 0 {
            break;
        }
        s.push(if c < 0x80 { c as u8 as char } else { '?' });
        i += 2;
    }
    s
}

/// Standard GIP input report (message 0x20), layout from xpad.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputState {
    /// Bit names in `INPUT_BUTTON_NAMES`.
    pub buttons: u16,
    /// 0..1023
    pub left_trigger: i32,
    pub right_trigger: i32,
    /// -32768..32767
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    pub guide: bool,
    /// Payload [14] bit 0 (capture 2026-12-17).
    pub share: bool,
}

/// Calibration commands and masks as Nexus' builder makes them (`0x18493dc00`). The masks are the bits of
/// `StreamState::calibration_passed`.
pub const CAL_START: u8 = 0x00;
/// Ends the calibration and stores the result.
pub const CAL_FINISH: u8 = 0x01;
/// Ends the calibration, keeps the stored one.
pub const CAL_CANCEL: u8 = 0x02;
pub const CALIBRATE_STICKS: u8 = 0x03;
pub const CALIBRATE_TRIGGERS: u8 = 0x0C;
pub const CALIBRATE_MOTION: u8 = 0x10;
/// (bit, name) of the parts a calibration reports as passed.
pub const CALIBRATION_PARTS: [(u8, &str); 5] =
    [(0x01, "left stick"), (0x02, "right stick"), (0x04, "left trigger"), (0x08, "right trigger"), (0x10, "motion sensor")];

/// "0255" -> "2.5.5"; over the dongle both versions, "02550147" -> "2.5.5, dongle 1.4.7".
pub fn firmware_name(raw: &str) -> String {
    let one = |v: &str| {
        let d = v.trim_start_matches('0').chars().map(String::from).collect::<Vec<_>>();
        d.join(".")
    };
    match (raw.is_ascii(), raw.len()) {
        (true, 4) => one(raw),
        (true, 8) => format!("{}, dongle {}", one(&raw[..4]), one(&raw[4..])),
        _ => raw.into(),
    }
}

/// Reply to `21` (and, after the status byte, to `23`): USB modes are 04 GIP app mode, 06 XInput, 08 XInputHID.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsbModeStatus {
    pub running: u8,
    /// The mode the controller goes back to by itself; `forced` when it was picked on the controller.
    pub stored: u8,
    pub forced: bool,
    /// Where it goes when the app-mode keep-alive stops.
    pub after_session: u8,
    pub xinput_type: u8,
}

/// Parses [22 running stored forced after type] or [24 status running ...] into (status, modes).
pub fn parse_usb_mode_reply(p: &[u8]) -> Option<(u8, UsbModeStatus)> {
    let (status, m) = match *p.first()? {
        cmd::USB_MODE_REPLY => (0, p.get(1..6)?),
        cmd::SET_USB_MODE_REPLY => (*p.get(1)?, p.get(2..7)?),
        _ => return None,
    };
    Some((
        status,
        UsbModeStatus { running: m[0], stored: m[1], forced: m[2] != 0, after_session: m[3], xinput_type: m[4] },
    ))
}

/// The seven buttons that the standard GIP input report does not have (or only in part).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtraState {
    pub l4: bool,
    pub r4: bool,
    pub l5: bool,
    pub r5: bool,
    pub m: bool,
    pub share: bool,
    pub guide: bool,
}

pub const EXTRA_BUTTON_NAMES: [&str; 7] = ["L4", "R4", "L5", "R5", "M", "Share", "Xbox"];

impl ExtraState {
    /// In the order of `EXTRA_BUTTON_NAMES`.
    pub fn bits(&self) -> [bool; 7] {
        [self.l4, self.r4, self.l5, self.r5, self.m, self.share, self.guide]
    }
}

/// Buttons as three bytes of the stream: [hat | X 10 A 20 B 40 Y 80], [LB 01 RB 02 LT 04 RT 08 View 10 Menu 20
/// LS 40 RS 80], [Xbox 01 Share 02 ..]. The hat is 0 = up, clockwise to 7, 0F = idle.
pub const STREAM_BUTTONS: [(usize, u8, &str); 14] = [
    (0, 0x20, "A"),
    (0, 0x40, "B"),
    (0, 0x10, "X"),
    (0, 0x80, "Y"),
    (1, 0x01, "LB"),
    (1, 0x02, "RB"),
    (1, 0x04, "LT"),
    (1, 0x08, "RT"),
    (1, 0x10, "View"),
    (1, 0x20, "Menu"),
    (1, 0x40, "LS"),
    (1, 0x80, "RS"),
    (2, 0x01, "Xbox"),
    (2, 0x02, "Share"),
];

/// The app-mode stream (`E0`, ~62 Hz), as Nexus' parser reads it (`0x18452ca30`) and as captured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamState {
    /// After the controller's own mapping: LX, LY, RX, RY, 0..255, centre 128; 0 is left and up.
    pub sticks: [u8; 4],
    /// After mapping: LT, RT, 0..254.
    pub triggers: [u8; 2],
    /// After mapping, see `STREAM_BUTTONS`.
    pub buttons: [u8; 3],
    /// What is physically pressed, same layout.
    pub raw_buttons: [u8; 3],
    pub extra: ExtraState,
    /// Unprocessed stick positions, 0..65535, centre near 32768, same directions.
    pub raw_sticks: [u16; 4],
    pub raw_triggers: [u8; 2],
    /// `GYRO_LSB_PER_DPS` counts per degree per second around x (right), y (up) and z (towards the player); positive is
    /// front edge up, turning left, leaning left. The same axes as SDL and the kernel's PlayStation driver.
    pub gyro: [i16; 3],
    /// `ACCEL_LSB_PER_G` counts per g along the same axes; y is +1 g while the controller lies flat.
    pub accel: [i16; 3],
    pub calibration_mode: u8,
    /// `CALIBRATION_PARTS` bits
    pub calibration_passed: u8,
    pub charging: bool,
    /// Percent.
    pub battery: u8,
    /// The four profile LEDs, RGB.
    pub leds: [[u8; 3]; 4],
}

pub const GYRO_LSB_PER_DPS: f64 = 16.4;
pub const ACCEL_LSB_PER_G: f64 = 8192.0;

impl StreamState {
    /// Names of the pressed buttons after mapping (`raw` = as physically pressed); the hat comes first.
    pub fn pressed(&self, raw: bool) -> Vec<&'static str> {
        let b = if raw { &self.raw_buttons } else { &self.buttons };
        const HAT: [&str; 8] = ["Up", "Up+Right", "Right", "Down+Right", "Down", "Down+Left", "Left", "Up+Left"];
        let mut out: Vec<&str> = HAT.get((b[0] & 0x0F) as usize).copied().into_iter().collect();
        out.extend(STREAM_BUTTONS.iter().filter(|(i, m, _)| b[*i] & m != 0).map(|(_, _, n)| *n));
        if raw {
            let e = self.extra;
            let more = [(e.l4, "L4"), (e.r4, "R4"), (e.l5, "L5"), (e.r5, "R5"), (e.m, "M")];
            out.extend(more.iter().filter(|(on, _)| *on).map(|(_, n)| *n));
        }
        out
    }
}

/// Decodes a 0x10 reply payload that starts with E0.
pub fn parse_stream_report(p: &[u8]) -> Option<StreamState> {
    if p.len() < 57 || p[0] != cmd::STREAM {
        return None;
    }
    let le = |o: usize| i16::from_le_bytes([p[o], p[o + 1]]);
    let rgb = |o: usize| [p[o], p[o + 1], p[o + 2]];
    let raw = |i: usize| u16::from_le_bytes([p[43 + i], p[47 + i]]);
    Some(StreamState {
        sticks: [p[1], p[2], p[3], p[4]],
        triggers: [p[8], p[9]],
        buttons: [p[5], p[6], p[7]],
        raw_buttons: [p[51], p[52], p[53] & 0x03],
        extra: ExtraState {
            l4: p[53] & 0x08 != 0,
            r4: p[53] & 0x10 != 0,
            m: p[53] & 0x20 != 0,
            l5: p[54] & 0x01 != 0,
            r5: p[54] & 0x02 != 0,
            guide: p[7] & 0x01 != 0,
            share: p[7] & 0x02 != 0,
        },
        raw_sticks: [raw(0), raw(1), raw(2), raw(3)],
        raw_triggers: [p[55], p[56]],
        gyro: [le(13), le(15), le(17)],
        accel: [le(19), le(21), le(23)],
        calibration_mode: p[26],
        calibration_passed: p[27],
        charging: p[28] == 1,
        battery: p[29].min(100),
        leds: [rgb(31), rgb(34), rgb(37), rgb(40)],
    })
}

pub fn parse_input_report(p: &[u8], s: &mut InputState) -> bool {
    if p.len() < 14 {
        return false;
    }
    let u16at = |o: usize| p[o] as u16 | (p[o + 1] as u16) << 8;
    s.buttons = u16at(0);
    s.left_trigger = u16at(2) as i32;
    s.right_trigger = u16at(4) as i32;
    s.lx = u16at(6) as i16 as i32;
    s.ly = u16at(8) as i16 as i32;
    s.rx = u16at(10) as i16 as i32;
    s.ry = u16at(12) as i16 as i32;
    s.share = p.get(14).is_some_and(|b| b & 0x01 != 0);
    true
}

/// 16 entries, bit order of `InputState::buttons`.
pub const INPUT_BUTTON_NAMES: [&str; 16] =
    ["Sync", "?", "Menu", "View", "A", "B", "X", "Y", "Up", "Down", "Left", "Right", "LB", "RB", "LS", "RS"];

impl InputState {
    /// Names of the pressed buttons.
    pub fn pressed(&self) -> Vec<&'static str> {
        let bits = INPUT_BUTTON_NAMES.iter().enumerate().filter(|(i, n)| self.buttons & (1 << i) != 0 && **n != "?");
        let mut out: Vec<&str> = bits.map(|(_, n)| *n).collect();
        out.extend(self.guide.then_some("Xbox"));
        out.extend(self.share.then_some("Share"));
        out
    }
}
