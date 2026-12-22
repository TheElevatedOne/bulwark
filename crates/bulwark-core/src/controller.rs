//! One connected controller: sends GameSir commands over a Transport, matches replies, ACKs what the
//! device asks to be acknowledged and hands everything else (input reports, notifications) to a callback.

use crate::codec::{decode_profile, encode_profile, unwritable_changes, LAYOUT_VERIFIED};
use crate::devices::{find_model, DeviceModel, Product};
use crate::gip::{self, Frame, Sequencer};
use crate::hex::to_hex;
use crate::jsonx::Json;
use crate::profile::{normalize_profile, PROFILE_SLOTS};
use crate::protocol::*;
use crate::sim::SimulatedTransport;
use crate::transport::{DeviceIdentity, Error, ReadOnlyTransport, Result, Transport};
use crate::usb::{scan_usb, session_cooldown_remaining_ms, UsbTransport};
use std::time::{Duration, Instant};

pub type Progress<'a> = Option<&'a mut dyn FnMut(usize, usize)>;
pub type FrameHandler = Box<dyn FnMut(&Frame)>;

#[derive(Debug, Clone)]
pub struct ControllerOptions {
    pub reply_timeout_ms: u64,
    pub retries: u32,
    /// Real hardware: refuse profile writes while the byte layout is unverified (codec.rs).
    pub allow_unverified_profile_writes: bool,
}

impl Default for ControllerOptions {
    fn default() -> Self {
        ControllerOptions { reply_timeout_ms: 300, retries: 2, allow_unverified_profile_writes: false }
    }
}

#[derive(Debug, Clone)]
pub struct ControllerInfo {
    pub identity: DeviceIdentity,
    /// `None` for an unknown PID.
    pub model: Option<&'static DeviceModel>,
    pub product: Product,
    pub transport: String,
    pub simulated: bool,
    pub read_only: bool,
}

/// App session (hardware, 2026-11-20): the first GameSir command opens a session. If no 0x0F message follows
/// for ~1.8 s, the controller leaves GIP app mode and re-enumerates in XInput mode (100A). The Controller
/// therefore sends F2 first and then F2 00 every `KEEP_ALIVE_MS` from command() and pump(). When the session ends
/// (Controller dropped), the controller drops to XInput mode ~2 s later; see `restore_app_mode()` in usb.rs.
pub const KEEP_ALIVE_MS: u64 = 300;

pub struct Controller {
    transport: Box<dyn Transport>,
    opt: ControllerOptions,
    info: ControllerInfo,
    seq: Sequencer,
    /// GIP 0x09 has its own counter (Windows capture).
    rumble_seq: Sequencer,
    /// Last image read/written per slot.
    images: [Vec<u8>; PROFILE_SLOTS + 1],
    handler: Option<FrameHandler>,
    session_started: bool,
    last_vendor: Option<Instant>,
    /// Write / switch-profile commands sent in this session (see `single_change_firmware`).
    changes_sent: u32,
}

fn check_slot(slot: usize) -> Result<()> {
    if !(1..=PROFILE_SLOTS).contains(&slot) {
        return Err(Error::transport("profile slot out of range (1..5)"));
    }
    Ok(())
}

fn ms(d: u64) -> Duration {
    Duration::from_millis(d)
}

impl Controller {
    pub fn new(transport: Box<dyn Transport>, opt: ControllerOptions) -> Self {
        let identity = transport.identity();
        let model = find_model(identity.vid, identity.pid);
        let info = ControllerInfo {
            model,
            product: model.map_or(Product::Unknown, |m| m.product),
            transport: transport.describe(),
            simulated: transport.simulated(),
            read_only: transport.read_only(),
            identity,
        };
        Controller {
            transport,
            opt,
            info,
            seq: Sequencer::default(),
            rumble_seq: Sequencer::default(),
            images: Default::default(),
            handler: None,
            session_started: false,
            last_vendor: None,
            changes_sent: 0,
        }
    }

    pub fn info(&self) -> &ControllerInfo {
        &self.info
    }
    pub fn transport(&self) -> &dyn Transport {
        self.transport.as_ref()
    }
    pub fn transport_mut(&mut self) -> &mut dyn Transport {
        self.transport.as_mut()
    }
    pub fn sim(&self) -> Option<&SimulatedTransport> {
        self.transport.as_sim()
    }
    pub fn sim_mut(&mut self) -> Option<&mut SimulatedTransport> {
        self.transport.as_sim_mut()
    }
    pub fn set_frame_handler(&mut self, h: Option<FrameHandler>) {
        self.handler = h;
    }
    pub fn app_session_started(&self) -> bool {
        self.session_started
    }

    /// Product for the codec: the model's, or the G7 Pro for an unknown PID.
    fn codec_product(&self) -> Product {
        if self.info.product == Product::Unknown {
            Product::G7Pro
        } else {
            self.info.product
        }
    }

    fn send_raw(&mut self, payload: Vec<u8>) -> Result<()> {
        let seq = self.seq.next(false);
        self.transport.send(&Frame::new(gip::VENDOR, 0x00, seq, payload))?;
        self.last_vendor = Some(Instant::now());
        Ok(())
    }

    /// Firmware 2.5.5 (bcdDevice 0255; hardware, 2026-12-17, same with the C++ prototype): the first `03` write or
    /// `07` profile switch of an app session is acknowledged, the second is applied without an answer, and from
    /// then on every command gets `06 01` until the controller has left app mode. Firmware 2.5.1 had no such
    /// limit. What the vendor app sends to avoid it has not been captured, so Bulwark sends one such command per
    /// session and refuses the next one before it reaches the controller.
    pub fn single_change_firmware(&self) -> bool {
        !self.info.simulated && self.info.identity.bcd_device >= 0x0255
    }

    fn send_vendor(&mut self, payload: &[u8]) -> Result<()> {
        if matches!(payload.first(), Some(&cmd::WRITE_RANGE) | Some(&cmd::SWITCH_PROFILE)) {
            if self.single_change_firmware() && self.changes_sent >= 1 {
                return Err(Error::refused(
                    "firmware 2.5.5 takes one change per connection: disconnect, wait for the controller to return, and send the next one",
                ));
            }
            self.changes_sent += 1;
        }
        if !self.session_started && !self.info.simulated && payload != [cmd::STREAM_START] {
            self.send_raw(vec![cmd::STREAM_START])?; // like Nexus: F2 opens the session, F2 00 keeps it
            std::thread::sleep(ms(20)); // Nexus waits ~16 ms before the next command
        }
        self.session_started = true;
        self.send_raw(payload.to_vec())
    }

    fn keep_session_alive(&mut self) -> Result<()> {
        if !self.session_started || self.info.simulated {
            return Ok(());
        }
        if self.last_vendor.is_some_and(|t| t.elapsed() < ms(KEEP_ALIVE_MS)) {
            return Ok(());
        }
        match self.send_raw(vec![cmd::STREAM_START, 0x00]) {
            Err(e) if !e.is_refused() => Err(e),
            _ => Ok(()),
        }
    }

    /// Sends a GIP message without waiting for a reply.
    pub fn post(&mut self, gip_message: u8, payload: &[u8]) -> Result<()> {
        let seq = if gip_message == gip::RUMBLE { self.rumble_seq.next(false) } else { self.seq.next(false) };
        if gip_message == gip::VENDOR {
            self.session_started = true; // any 0x0F command opens an app session that ends in a mode drop
        }
        self.transport.send(&Frame::new(gip_message, 0x00, seq, payload.to_vec()))
    }

    /// ACKs frames that ask for it.
    fn handle_incoming(&mut self, f: &Frame) -> Result<()> {
        if f.needs_ack() {
            match self.transport.send(&gip::make_ack(f)) {
                Err(e) if !e.is_refused() => return Err(e),
                _ => {} // ACKs are whitelisted; nothing else can end up here.
            }
        }
        Ok(())
    }

    fn dispatch(&mut self, f: &Frame) {
        if let Some(h) = self.handler.as_mut() {
            h(f);
        }
    }

    /// Reads incoming frames for up to `timeout_ms`, ACKing and dispatching them to the handler.
    pub fn pump(&mut self, timeout_ms: u64) -> Result<()> {
        let end = Instant::now() + ms(timeout_ms);
        loop {
            self.keep_session_alive()?;
            let wait = end.saturating_duration_since(Instant::now()).as_millis() as u64;
            if let Some(f) = self.transport.receive(wait.min(KEEP_ALIVE_MS / 3) as i32)? {
                self.handle_incoming(&f)?;
                self.dispatch(&f);
            }
            if Instant::now() >= end {
                return Ok(());
            }
        }
    }

    /// Sends one GameSir command (GIP 0x0F) and waits for a GIP 0x10 reply whose payload starts with
    /// `reply_id` (request + 1, or 0x06 for writes and profile switches). Retries on timeout.
    pub fn command(&mut self, payload: &[u8], reply_id: u8) -> Result<Vec<u8>> {
        // The first command of a session gets more time: the controller may still be settling after xone's start-up.
        let timeout = if self.session_started { self.opt.reply_timeout_ms } else { self.opt.reply_timeout_ms.max(1000) };
        for _ in 0..=self.opt.retries {
            self.send_vendor(payload)?;
            let deadline = Instant::now() + ms(timeout);
            loop {
                let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
                if left == 0 {
                    break;
                }
                self.keep_session_alive()?;
                let Some(f) = self.transport.receive(left.min(KEEP_ALIVE_MS / 3) as i32)? else { continue };
                self.handle_incoming(&f)?;
                if f.id == gip::VENDOR_REPLY && f.payload.first() == Some(&reply_id) {
                    return Ok(f.payload);
                }
                self.dispatch(&f);
            }
        }
        Err(Error::transport(format!(
            "no reply to command 0x{:02X} (expected 0x{:02X})",
            payload.first().copied().unwrap_or(0),
            reply_id
        )))
    }

    // Commands (all verified on the wire, see protocol.rs)

    /// Firmware, e.g. "0251".
    pub fn read_version(&mut self) -> Result<String> {
        Ok(parse_version_reply(&self.command(&[cmd::VERSION], cmd::VERSION_REPLY)?))
    }

    /// 1..4, or `None` for a malformed reply.
    pub fn read_profile_index(&mut self) -> Result<Option<usize>> {
        let r = self.command(&[cmd::READ_PROFILE_INDEX], cmd::PROFILE_INDEX_REPLY)?;
        Ok(r.get(1).map(|&s| s as usize))
    }

    pub fn switch_profile(&mut self, slot: usize) -> Result<()> {
        if !(1..=4).contains(&slot) {
            return Err(Error::transport("profile slot out of range (1..4)"));
        }
        self.command(&[cmd::SWITCH_PROFILE, slot as u8], cmd::ACK).map(|_| ())
    }

    /// F2: the controller starts its ~62 Hz E0 stream.
    pub fn start_stream(&mut self) -> Result<()> {
        self.send_vendor(&[cmd::STREAM_START])
    }
    /// F2 00, every ~300 ms while the stream is wanted.
    pub fn keep_stream_alive(&mut self) -> Result<()> {
        self.send_vendor(&[cmd::STREAM_START, 0x00])
    }

    pub fn read_range(&mut self, region: u8, addr: u16, len: usize, mut progress: Progress) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        let mut done = 0;
        while done < len {
            let n = CHUNK.min(len - done);
            let a = addr.wrapping_add(done as u16);
            let mut parsed: Option<RangeReply> = None;
            // A late reply to an earlier read can arrive first; skip replies for other addresses.
            for _ in 0..3 {
                if parsed.as_ref().is_some_and(|p| p.region == region && p.addr == a) {
                    break;
                }
                parsed = parse_range_reply(&self.command(&build_read_range(region, a, n as u8), cmd::READ_REPLY)?);
            }
            match parsed {
                Some(p) if p.region == region && p.addr == a && p.data.len() >= n => out.extend_from_slice(&p.data[..n]),
                _ => {
                    return Err(Error::transport(format!(
                        "unexpected reply to read at 0x{}",
                        to_hex(&[(a >> 8) as u8, a as u8], None)
                    )))
                }
            }
            done += n;
            if let Some(p) = progress.as_mut() {
                p(done, len);
            }
        }
        Ok(out)
    }

    pub fn write_range(&mut self, region: u8, addr: u16, data: &[u8], mut progress: Progress) -> Result<()> {
        let mut done = 0;
        while done < data.len() {
            let n = CHUNK.min(data.len() - done);
            let a = addr.wrapping_add(done as u16);
            self.command(&build_write_range(region, a, &data[done..done + n]), cmd::ACK)?;
            done += n;
            if let Some(p) = progress.as_mut() {
                p(done, data.len());
            }
        }
        Ok(())
    }

    pub fn rumble(&mut self, lt: u8, rt: u8, left: u8, right: u8, duration_ms: i32) -> Result<()> {
        self.post(gip::RUMBLE, &build_rumble(lt, rt, left, right, duration_ms))
    }

    /// GIP power message (options 0x20). Mode 0x05 makes the controller leave app mode for XInput mode (100A), as
    /// Nexus does when it closes (Windows capture: 05 20 seq 01 05). The device drops off the bus ~1 s later.
    pub fn set_power_mode(&mut self, mode: u8) -> Result<()> {
        let seq = self.seq.next(true);
        self.transport.send(&Frame::new(gip::POWER, gip::OPT_INTERNAL, seq, vec![mode]))
    }

    /// `Err(reason)` when profile writes are not possible.
    pub fn profile_writes_allowed(&self) -> std::result::Result<(), String> {
        if self.info.read_only {
            return Err("connected read-only".into());
        }
        if !LAYOUT_VERIFIED && !self.info.simulated && !self.opt.allow_unverified_profile_writes {
            return Err("profile writes are not verified for this layout yet".into());
        }
        Ok(())
    }

    // Profiles: slot 1..4, 5 = Shift layer. read_profile() keeps the raw image; write_profile() patches the
    // writable fields onto it (codec.rs), writes only the changed bytes and reads them back to verify.

    pub fn read_profile_image(&mut self, slot: usize, progress: Progress) -> Result<Vec<u8>> {
        check_slot(slot)?;
        let img = self.read_range(region::profile(slot), 0, PROFILE_BYTES, progress)?;
        self.images[slot] = img.clone();
        Ok(img)
    }

    pub fn read_profile(&mut self, slot: usize, progress: Progress) -> Result<Json> {
        let bytes = self.read_profile_image(slot, progress)?;
        decode_profile(&bytes, self.codec_product()).ok_or_else(|| Error::transport("could not decode profile"))
    }

    pub fn read_light(&mut self, progress: Progress) -> Result<Vec<u8>> {
        self.read_range(region::LIGHT, 0, LIGHT_BYTES, progress)
    }

    /// Refuses if the profile changes fields that cannot be written, or if the slot was not read.
    pub fn write_profile(&mut self, slot: usize, profile: &Json, progress: Progress) -> Result<()> {
        check_slot(slot)?;
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("profile write refused: {w}")))?;
        let base = self.images[slot].clone();
        if base.len() != PROFILE_BYTES {
            return Err(Error::refused("profile write refused: read the profile first"));
        }
        let product = self.codec_product();
        let mut current = decode_profile(&base, product).unwrap_or(Json::Null);
        normalize_profile(&mut current, product); // callers compare against normalized profiles too
        let blocked = unwritable_changes(&current, profile);
        if !blocked.is_empty() {
            return Err(Error::refused(format!(
                "profile write refused: these changes cannot be written yet: {}",
                blocked.join(", ")
            )));
        }
        let image = encode_profile(profile, &base);
        self.write_image_runs(region::profile(slot), &base, &image, progress)?;
        self.images[slot] = image;
        Ok(())
    }

    /// Writes a raw 480-byte image (e.g. a backup) to a slot that was read first; changed runs only, verified.
    pub fn write_profile_image(&mut self, slot: usize, image: &[u8], progress: Progress) -> Result<()> {
        check_slot(slot)?;
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("profile write refused: {w}")))?;
        if image.len() != PROFILE_BYTES {
            return Err(Error::refused("profile write refused: an image is 480 bytes"));
        }
        let base = self.images[slot].clone();
        if base.len() != PROFILE_BYTES {
            return Err(Error::refused("profile write refused: read the profile first"));
        }
        self.write_image_runs(region::profile(slot), &base, image, progress)?;
        self.images[slot] = image.to_vec();
        Ok(())
    }

    /// Writes a raw 511-byte light-region image (e.g. a backup): reads the region, writes changed runs, verifies.
    pub fn write_light_image(&mut self, image: &[u8], progress: Progress) -> Result<()> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("light write refused: {w}")))?;
        if image.len() != LIGHT_BYTES {
            return Err(Error::refused("light write refused: the light region is 511 bytes"));
        }
        let base = self.read_light(None)?;
        self.write_image_runs(region::LIGHT, &base, image, progress)
    }

    /// Dock settings in the light region: "Auto On/Off" (0x1F6) and LED brightness (0x1F9: 0, 25, 50, 75 or 100).
    /// Reads the region, changes only these bytes, verifies. Returns (auto, brightness) as stored afterwards.
    pub fn set_dock(&mut self, auto: Option<bool>, brightness: Option<u8>) -> Result<(bool, u8)> {
        let base = self.read_light(None)?;
        let mut image = base.clone();
        if let Some(a) = auto {
            image[DOCK_AUTO_ON_OFF] = a as u8;
        }
        if let Some(v) = brightness {
            if !DOCK_BRIGHTNESS_STEPS.contains(&v) {
                return Err(Error::refused("dock brightness must be 0, 25, 50, 75 or 100"));
            }
            image[DOCK_BRIGHTNESS] = v;
        }
        if image != base {
            self.profile_writes_allowed().map_err(|w| Error::refused(format!("dock write refused: {w}")))?;
            self.write_image_runs(region::LIGHT, &base, &image, None)?;
        }
        Ok((image[DOCK_AUTO_ON_OFF] != 0, image[DOCK_BRIGHTNESS]))
    }

    pub fn read_dock(&mut self) -> Result<(bool, u8)> {
        let l = self.read_range(region::LIGHT, DOCK_AUTO_ON_OFF as u16, 4, None)?;
        Ok((l[0] != 0, l[3]))
    }

    /// Starts a calibration (`FE 00 mask`, protocol::CALIBRATE_*). The controller sends no reply. The result
    /// replaces the stored calibration and cannot be undone, so this counts as a write.
    pub fn calibrate_start(&mut self, mask: u8) -> Result<()> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("calibration refused: {w}")))?;
        self.send_vendor(&[cmd::CALIBRATE, 0x00, mask])
    }

    /// Finishes the running calibration (`FE 01 00`).
    pub fn calibrate_finish(&mut self) -> Result<()> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("calibration refused: {w}")))?;
        self.send_vendor(&[cmd::CALIBRATE, 0x01, 0x00])
    }

    fn write_image_runs(&mut self, region: u8, base: &[u8], now: &[u8], mut progress: Progress) -> Result<()> {
        // Changed runs, merged across gaps of up to 4 bytes, at most CHUNK long (Nexus writes only changed blocks).
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for i in 0..now.len() {
            if now[i] == base[i] {
                continue;
            }
            match runs.last_mut() {
                Some((off, n)) if i - (*off + *n) <= 4 && i + 1 - *off <= CHUNK => *n = i + 1 - *off,
                _ => runs.push((i, 1)),
            }
        }
        if self.single_change_firmware() && runs.len() > 1 {
            // One write per session: send everything as a single block if it fits, else refuse before writing.
            let (first, last) = (runs[0].0, runs[runs.len() - 1].0 + runs[runs.len() - 1].1);
            if last - first > CHUNK {
                return Err(Error::refused(format!(
                    "this change spans {} bytes in {} blocks; firmware 2.5.5 takes one block of at most {} bytes per connection. Change one setting at a time",
                    last - first,
                    runs.len(),
                    CHUNK
                )));
            }
            runs = vec![(first, last - first)];
        }
        let total: usize = runs.iter().map(|r| r.1).sum();
        let mut done = 0;
        for (off, n) in runs {
            let data = &now[off..off + n];
            self.write_range(region, off as u16, data, None)?;
            if self.read_range(region, off as u16, n, None)? != data {
                return Err(Error::transport(format!(
                    "write did not stick at 0x{}",
                    to_hex(&[(off >> 8) as u8, off as u8], None)
                )));
            }
            done += n;
            if let Some(p) = progress.as_mut() {
                p(done, total);
            }
        }
        Ok(())
    }
}

/// Opens the first USB controller in GIP app mode (or a specific bus path). Read-only unless `allow_writes`.
/// A controller in XInput mode (3537:100A) is reported as an error; switch it with `switch_to_app_mode()`.
/// Waits first if the previous config session ended less than `SESSION_COOLDOWN_MS` ago (usb.rs).
pub fn open_usb_controller(
    allow_writes: bool,
    path: Option<&str>,
    options: ControllerOptions,
) -> std::result::Result<Controller, String> {
    let wait = session_cooldown_remaining_ms();
    if wait > 0 {
        std::thread::sleep(ms(wait as u64));
    }
    let (list, scan_error) = match scan_usb() {
        Ok(l) => (l, String::new()),
        Err(e) => (Vec::new(), e),
    };
    let wanted = |p: &str| path.map_or(true, |w| w == p);
    if let Some(c) = list.iter().find(|c| c.interface.is_some() && wanted(&c.path)) {
        let t = UsbTransport::open(c).map_err(|e| e.to_string())?;
        let t: Box<dyn Transport> =
            if allow_writes { Box::new(t) } else { Box::new(ReadOnlyTransport::new(Box::new(t))) };
        return Ok(Controller::new(t, options));
    }
    let xinput = list.iter().any(|c| c.mode.can_knock() && wanted(&c.path));
    Err(if xinput {
        "the controller is in XInput mode (3537:100A); switch it to app mode first (bulwark-cli app-mode)".into()
    } else if scan_error.is_empty() {
        "no GameSir GIP controller found".into()
    } else {
        scan_error
    })
}

pub fn open_simulated_controller(read_only: bool, pid: u16, simulate_input: bool) -> Controller {
    let mut sim = SimulatedTransport::new(pid);
    sim.set_input_simulation(simulate_input);
    let t: Box<dyn Transport> =
        if read_only { Box::new(ReadOnlyTransport::new(Box::new(sim))) } else { Box::new(sim) };
    Controller::new(t, ControllerOptions::default())
}
