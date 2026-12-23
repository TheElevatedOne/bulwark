//! An in-memory G7 Pro in GIP APP mode. It answers the command set exactly as captured from the real
//! controller (protocol.rs): GIP 0x10 replies, request + 1 or 06, regions 1..5 (480 B) and 0x20 (511 B).
//! Like the real one it has firmware 2.5.5 and takes one change per session (`Controller::renew_session`);
//! `set_firmware("0251")` gives the older behaviour.

use crate::codec::default_profile_image;
use crate::devices::{find_model, Product, GAMESIR_VID};
use crate::gip::{self, Frame, Sequencer};
use crate::profile::PROFILE_SLOTS;
use crate::light::{Dock, EFFECTS, LEDS};
use crate::protocol::{
    cmd, region, InputState, ACCEL_LSB_PER_G, CALIBRATION_PARTS, CAL_FINISH, CAL_START, CHUNK, LIGHT_BYTES, REPLY_PAYLOAD,
};
use crate::transport::{DeviceIdentity, Error, Result, Transport};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct SimulatedTransport {
    pid: u16,
    /// index 1..5 = regions 1..5
    profiles: [Vec<u8>; PROFILE_SLOTS + 1],
    /// region 0x20
    light: Vec<u8>,
    active: u8,
    stream: bool,
    stream_tick: u32,
    out: VecDeque<Frame>,
    rumble: Vec<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    seq: Sequencer,
    input: bool,
    sent: usize,
    start: Instant,
    firmware: String,
    /// Writes and profile switches in this session
    changes: u32,
    sessions: u32,
    /// Answer this many more changes, then stop answering (a cable pulled halfway).
    unplug_after: Option<u32>,
    lose_answer: bool,
    calibrating: Option<(u8, Instant)>,
    calibrations: u32,
}

impl SimulatedTransport {
    pub fn new(pid: u16) -> Self {
        let product = find_model(GAMESIR_VID, pid).map_or(Product::G7Pro, |m| m.product);
        let mut profiles: [Vec<u8>; PROFILE_SLOTS + 1] = Default::default();
        for p in profiles.iter_mut().skip(1) {
            *p = default_profile_image(product);
        }
        let mut light = vec![0u8; LIGHT_BYTES];
        for e in 0..EFFECTS {
            // the factory's cyan
            let o = 1 + 124 * e;
            light[o..o + 4].copy_from_slice(&[1, 5, 10, 100]);
            for led in 0..LEDS {
                light[o + 4 + led * 3..o + 7 + led * 3].copy_from_slice(&[0x00, 0xFF, 0xFF]);
            }
        }
        light[0x1F1..0x1F6].copy_from_slice(&[0x00, 0x01, 0xFF, 0xFF, 0xFF]);
        Dock { auto_on_off: false, sleep_minutes: 10, led: true, brightness: 25 }.write(&mut light);
        SimulatedTransport {
            pid,
            profiles,
            light,
            active: 1,
            stream: false,
            stream_tick: 0,
            out: VecDeque::new(),
            rumble: Vec::new(),
            writes: Vec::new(),
            seq: Sequencer::default(),
            input: false,
            sent: 0,
            start: Instant::now(),
            firmware: "0255".into(),
            changes: 0,
            sessions: 1,
            unplug_after: None,
            lose_answer: false,
            calibrating: None,
            calibrations: 0,
        }
    }

    /// Four hex digits, e.g. "0251".
    pub fn set_firmware(&mut self, version: &str) {
        self.firmware = version.into();
    }
    /// The controller disappears after this many more changes.
    pub fn unplug_after(&mut self, changes: Option<u32>) {
        self.unplug_after = changes;
    }
    /// Carries out the next change without answering it.
    pub fn lose_next_answer(&mut self) {
        self.lose_answer = true;
    }
    pub fn sessions(&self) -> u32 {
        self.sessions
    }
    /// Finished (stored) calibrations.
    pub fn calibrations(&self) -> u32 {
        self.calibrations
    }
    fn one_change(&self) -> bool {
        self.firmware.as_str() >= "0255"
    }
    /// Counts a change; false = carried out, but not answered.
    fn count_change(&mut self) -> bool {
        self.changes += 1;
        !std::mem::take(&mut self.lose_answer) && (!self.one_change() || self.changes == 1)
    }

    /// Emit a moving input report on every receive() that has nothing else queued.
    pub fn set_input_simulation(&mut self, on: bool) {
        self.input = on;
    }
    /// Like pressing the profile button on the controller: switches and sends the 0F 30 notification.
    pub fn press_profile_button(&mut self, slot: u8) {
        self.active = slot;
        self.reply(vec![cmd::NOTIFY, 0x30, 0x00, 0x00, 0x00, 0x01]);
    }
    // Inspection for tests.
    pub fn memory(&self, slot: usize) -> &[u8] {
        &self.profiles[slot]
    }
    pub fn light(&self) -> &[u8] {
        &self.light
    }
    pub fn active_profile(&self) -> u8 {
        self.active
    }
    pub fn streaming(&self) -> bool {
        self.stream
    }
    pub fn rumble_log(&self) -> &[Vec<u8>] {
        &self.rumble
    }
    pub fn write_log(&self) -> &[Vec<u8>] {
        &self.writes
    }
    pub fn frames_sent(&self) -> usize {
        self.sent
    }

    fn reply(&mut self, mut payload: Vec<u8>) {
        payload.resize(REPLY_PAYLOAD, 0);
        let seq = self.seq.next(false);
        self.out.push_back(Frame::new(gip::VENDOR_REPLY, 0x00, seq, payload));
    }

    fn region(&mut self, r: u8) -> Option<&mut Vec<u8>> {
        if r == region::LIGHT {
            return Some(&mut self.light);
        }
        if (1..=PROFILE_SLOTS as u8).contains(&r) {
            return Some(&mut self.profiles[r as usize]);
        }
        None
    }
}

impl Transport for SimulatedTransport {
    fn send(&mut self, f: &Frame) -> Result<()> {
        self.sent += 1;
        if f.id == gip::RUMBLE {
            self.rumble.push(f.payload.clone());
            return Ok(());
        }
        if f.id != gip::VENDOR || f.payload.is_empty() {
            return Ok(()); // ACKs, power: nothing to do
        }
        let p = &f.payload;
        let change = matches!(p[0], cmd::WRITE_RANGE | cmd::SWITCH_PROFILE);
        if self.one_change() && self.changes > 1 && !matches!(p[0], cmd::USB_MODE | cmd::STREAM_START) {
            self.reply(vec![cmd::ACK, 0x01]); // busy until the session ends
            return Ok(());
        }
        if change && self.unplug_after == Some(0) {
            return Err(Error::transport("USB write: no device"));
        }
        if let (true, Some(n)) = (change, self.unplug_after.as_mut()) {
            *n -= 1;
        }
        match p[0] {
            cmd::READ_RANGE => {
                if p.len() < 5 {
                    return Ok(());
                }
                let addr = (p[2] as usize) << 8 | p[3] as usize;
                let len = p[4].min(CHUNK as u8);
                let Some(mem) = self.region(p[1]) else { return Ok(()) }; // unknown region: no reply
                let mut r = vec![cmd::READ_REPLY, p[1], p[2], p[3], len];
                for i in 0..len as usize {
                    r.push(mem.get(addr + i).copied().unwrap_or(0));
                }
                self.reply(r);
            }
            cmd::WRITE_RANGE => {
                if p.len() < 5 {
                    return Ok(());
                }
                let addr = (p[2] as usize) << 8 | p[3] as usize;
                let len = p[4] as usize;
                let data = p.clone();
                let Some(mem) = self.region(p[1]) else { return Ok(()) };
                if len > CHUNK || data.len() < 5 + len || addr + len > mem.len() {
                    return Ok(());
                }
                mem[addr..addr + len].copy_from_slice(&data[5..5 + len]);
                self.writes.push(data);
                if self.count_change() {
                    self.reply(vec![cmd::ACK]);
                }
            }
            cmd::READ_PROFILE_INDEX => {
                let a = self.active;
                self.reply(vec![cmd::PROFILE_INDEX_REPLY, a]);
            }
            cmd::SWITCH_PROFILE => {
                if let Some(&slot @ 1..=5) = p.get(1) {
                    self.active = slot;
                    if self.count_change() {
                        self.reply(vec![cmd::ACK]);
                    }
                }
            }
            cmd::VERSION => {
                let mut r = vec![cmd::VERSION_REPLY];
                r.extend(self.firmware.bytes().flat_map(|c| [c, 0]));
                self.reply(r);
            }
            // running GIP, stored advanced mode, picked on the controller: 23 is refused, as on hardware
            cmd::USB_MODE if self.one_change() => self.reply(vec![cmd::USB_MODE_REPLY, 4, 8, 1, 8, 8]),
            cmd::SET_USB_MODE if self.one_change() => self.reply(vec![cmd::SET_USB_MODE_REPLY, 1, 4, 8, 1, 8, 8]),
            cmd::CALIBRATE => match (p.get(1), p.get(2)) {
                (Some(&CAL_START), Some(&mask)) => self.calibrating = Some((mask, Instant::now())),
                (Some(&CAL_FINISH), _) if self.calibrating.take().is_some() => self.calibrations += 1,
                _ => self.calibrating = None,
            },
            cmd::STREAM_START => self.stream = true,
            _ => {} // 21 and anything else: no reply, like the real controller
        }
        Ok(())
    }

    fn receive(&mut self, timeout_ms: i32) -> Result<Option<Frame>> {
        if let Some(f) = self.out.pop_front() {
            return Ok(Some(f));
        }
        if self.stream {
            self.stream_tick = self.stream_tick.wrapping_add(1);
            if self.stream_tick % 4 == 0 {
                let mut e = vec![0u8; REPLY_PAYLOAD];
                e[0] = cmd::STREAM;
                e[1..5].fill(0x80); // stick centres
                (e[5], e[51]) = (0x0F, 0x0F); // hat idle
                e[47..51].fill(0x80); // raw sticks, high bytes
                let g = (ACCEL_LSB_PER_G as i16).to_le_bytes(); // lying flat
                e[23..25].copy_from_slice(&g);
                (e[28], e[29]) = (1, 80); // charging, 80 %
                for (i, led) in e[31..43].chunks_mut(3).enumerate() {
                    if i + 1 == self.active as usize {
                        led.copy_from_slice(&[0x00, 0xFF, 0xFF]);
                    }
                }
                if let Some((mask, since)) = self.calibrating {
                    // every part passes half a second after the one before
                    let passed = (since.elapsed().as_millis() / 500) as usize;
                    let bits = CALIBRATION_PARTS.iter().filter(|(b, _)| mask & b != 0).take(passed);
                    (e[26], e[27]) = (1, bits.fold(0, |all, (b, _)| all | b));
                }
                if self.input && (self.stream_tick / 240) % 2 == 1 {
                    e[53] = 0x08; // L4, so the test page has something to show
                }
                let seq = self.seq.next(false);
                return Ok(Some(Frame::new(gip::VENDOR_REPLY, 0x00, seq, e)));
            }
        }
        if self.input {
            let t = self.start.elapsed().as_secs_f64();
            let s = InputState {
                lx: (20000.0 * t.cos()) as i32,
                ly: (20000.0 * t.sin()) as i32,
                rx: (28000.0 * (t * 0.7).sin()) as i32,
                ry: (12000.0 * (t * 1.3).cos()) as i32,
                left_trigger: (511.0 + 511.0 * (t * 0.9).sin()) as i32,
                right_trigger: (511.0 + 511.0 * (t * 0.6).cos()) as i32,
                buttons: 1u16 << (4 + (t as i64 % 4)), // cycles A, B, X, Y
                guide: false,
                share: false,
            };
            let mut p = vec![0u8; 14];
            let mut put16 = |o: usize, v: i32| {
                p[o] = (v & 0xff) as u8;
                p[o + 1] = ((v >> 8) & 0xff) as u8;
            };
            put16(0, s.buttons as i32);
            put16(2, s.left_trigger);
            put16(4, s.right_trigger);
            put16(6, s.lx);
            put16(8, s.ly);
            put16(10, s.rx);
            put16(12, s.ry);
            let seq = self.seq.next(false);
            return Ok(Some(Frame::new(gip::INPUT, 0x00, seq, p)));
        }
        if timeout_ms > 0 {
            std::thread::sleep(Duration::from_millis(timeout_ms.min(5) as u64));
        }
        Ok(None)
    }

    fn identity(&self) -> DeviceIdentity {
        DeviceIdentity {
            vid: GAMESIR_VID,
            pid: self.pid,
            bcd_device: u16::from_str_radix(&self.firmware, 16).unwrap_or(0),
            serial: "SIMULATED".into(),
            bus_path: "simulator".into(),
        }
    }

    fn describe(&self) -> String {
        format!("simulated controller {:04x}:{:04x}", GAMESIR_VID, self.pid)
    }

    fn simulated(&self) -> bool {
        true
    }
    fn renew(&mut self) -> Result<()> {
        if self.unplug_after == Some(0) {
            return Err(Error::transport("the controller did not come back"));
        }
        self.changes = 0;
        self.sessions += 1;
        self.stream = false;
        self.out.clear();
        Ok(())
    }

    fn as_sim(&self) -> Option<&SimulatedTransport> {
        Some(self)
    }

    fn as_sim_mut(&mut self) -> Option<&mut SimulatedTransport> {
        Some(self)
    }
}
