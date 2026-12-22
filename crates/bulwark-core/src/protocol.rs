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
    /// [07 slot 1..4] -> 06 (verified)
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
    /// [06 00 ..]
    pub const ACK: u8 = 0x06;
    /// [0A "0251" as UTF-16LE]
    pub const VERSION_REPLY: u8 = 0x0A;
    /// [0C slot]
    pub const PROFILE_INDEX_REPLY: u8 = 0x0C;
    /// [0F 30 00 00 00 01] unsolicited: profile changed on the controller
    pub const NOTIFY: u8 = 0x0F;
    /// ~62 Hz stream after F2 (sticks, IMU?); content not decoded
    pub const STREAM: u8 = 0xE0;
    /// Calibration (capture 2026-12-17): [FE 00 mask] starts, [FE 01 00] finishes; no reply frame.
    pub const CALIBRATE: u8 = 0xFE;
    // Seen statically in Nexus, never on the wire: meaning and replies unknown. Not used.
    //   0D light state, 21 (sent after every write, never answered), 23/24 USB mode, E2/E3 stick centre.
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

/// Calibration masks for `FE 00 mask` (bit layout inferred from the three calibrations Nexus ran).
pub const CALIBRATE_TRIGGERS: u8 = 0x03;
pub const CALIBRATE_STICKS: u8 = 0x0C;
pub const CALIBRATE_MOTION: u8 = 0x10;

/// Light region: dock ("pedestal") settings confirmed by labelled clicks (capture 2026-12-17).
pub const DOCK_AUTO_ON_OFF: usize = 0x1F6;
pub const DOCK_BRIGHTNESS: usize = 0x1F9;
pub const DOCK_BRIGHTNESS_STEPS: [u8; 5] = [0, 25, 50, 75, 100];

/// What only the app-mode `E0` stream reports (capture 2026-12-17, offsets from the E0 byte): the four back
/// paddles and M at [53]/[54]; Xbox and Share at [7].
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

/// Decodes a 0x10 reply payload that starts with E0.
pub fn parse_stream_report(p: &[u8]) -> Option<ExtraState> {
    if p.len() < 55 || p[0] != cmd::STREAM {
        return None;
    }
    Some(ExtraState {
        l4: p[53] & 0x08 != 0,
        r4: p[53] & 0x10 != 0,
        m: p[53] & 0x20 != 0,
        l5: p[54] & 0x01 != 0,
        r5: p[54] & 0x02 != 0,
        guide: p[7] & 0x01 != 0,
        share: p[7] & 0x02 != 0,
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
