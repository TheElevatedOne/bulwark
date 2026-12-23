//! One connected controller: sends GameSir commands over a Transport, matches replies, ACKs what the
//! device asks to be acknowledged and hands everything else (input reports, notifications) to a callback.

use crate::codec::{decode_profile, encode_profile, unwritable_changes, LAYOUT_VERIFIED};
use crate::devices::{find_model, DeviceModel, Product};
use crate::gip::{self, Frame, Sequencer};
use crate::hex::to_hex;
use crate::jsonx::Json;
use crate::light::Dock;
use crate::profile::{normalize_profile, PROFILE_SLOTS};
use crate::protocol::*;
use crate::sim::SimulatedTransport;
use crate::transport::{DeviceIdentity, Error, ReadOnlyTransport, Result, Transport};
use crate::usb::{scan_usb, session_cooldown_remaining_ms, UsbTransport};
use std::time::{Duration, Instant};

pub type Progress<'a> = Option<&'a mut dyn FnMut(usize, usize)>;
pub type FrameHandler = Box<dyn FnMut(&Frame) + Send>;

#[derive(Debug, Clone)]
pub struct ControllerOptions {
    pub reply_timeout_ms: u64,
    pub retries: u32,
    /// Real hardware: refuse profile writes while the byte layout is unverified (codec.rs).
    pub allow_unverified_profile_writes: bool,
    /// Switch a controller in XInput or advanced mode to app mode instead of reporting an error.
    pub switch_mode: bool,
}

impl Default for ControllerOptions {
    fn default() -> Self {
        ControllerOptions { reply_timeout_ms: 300, retries: 2, allow_unverified_profile_writes: false, switch_mode: true }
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
/// therefore sends F2 first and then F2 00 every `KEEP_ALIVE_MS` from command() and pump(). End the session with
/// `close()`: the controller leaves app mode ~2 s later, and `close()` puts it back into the mode it was found in.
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
    /// Reply to `09`, e.g. "0255"; over the dongle the pad comes first ("02550147"). Empty until asked.
    firmware: String,
    renewed: u32,
}

/// Fewest blocks of at most `CHUNK` bytes that cover every byte in which `now` differs from `base`.
pub fn plan_blocks(base: &[u8], now: &[u8]) -> Vec<std::ops::Range<usize>> {
    let differs = |i: &usize| base.get(*i) != now.get(*i);
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = (from..now.len()).find(differs) {
        let limit = (start + CHUNK).min(now.len());
        let end = (start..limit).rev().find(differs).unwrap_or(start) + 1;
        out.push(start..end);
        from = limit;
    }
    out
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
            firmware: String::new(),
            renewed: 0,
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
    /// How often `renew_session()` ran, i.e. how many extra sessions the changes so far needed.
    pub fn sessions_renewed(&self) -> u32 {
        self.renewed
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

    /// Firmware 2.5.5 takes one change per app session (hardware, 2026-12-17 and 2026-12-23): the first `03` write
    /// or `07` profile switch is acknowledged, a second one is carried out without an answer, and from then on
    /// every command but `21` gets `06 01` (busy) until the controller has left app mode. Waiting, reading the
    /// block back (`04`, `10`), `21`, keep-alives and the stored USB mode make no difference, and Nexus 2.6.7 loses
    /// the controller the same way. Firmware 2.5.1 has no such limit.
    fn single_change_firmware(&mut self) -> bool {
        if self.firmware.is_empty() {
            let _ = self.read_version();
        }
        match self.firmware.get(..4).and_then(|v| u16::from_str_radix(v, 16).ok()) {
            Some(v) => v >= 0x0255,
            None => self.info.identity.bcd_device >= 0x0255,
        }
    }

    /// Ends the app session and starts a new one with the same controller. Over USB the controller leaves the bus
    /// and comes back twice, which takes several seconds; the frame handler gets nothing meanwhile.
    pub fn renew_session(&mut self) -> Result<()> {
        self.transport.renew()?;
        self.info.identity = self.transport.identity();
        self.session_started = false;
        self.last_vendor = None;
        self.changes_sent = 0;
        self.seq = Sequencer::default();
        self.renewed += 1;
        Ok(())
    }

    /// Makes room for one `03` or `07`: starts a new session when this one has had its change.
    fn prepare_change(&mut self) -> Result<()> {
        if self.changes_sent >= 1 && self.single_change_firmware() {
            self.renew_session()?;
        }
        self.changes_sent += 1;
        Ok(())
    }

    /// Ends the session and leaves the controller in the USB mode it was found in. Blocks for several seconds if
    /// commands were sent over USB. Dropping a `Controller` without this only releases the interface.
    pub fn close(mut self) -> Result<()> {
        self.handler = None;
        self.transport.close()
    }

    fn send_vendor(&mut self, payload: &[u8]) -> Result<()> {
        if !self.session_started && payload != [cmd::STREAM_START] {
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
    /// `reply_id` (request + 1, or 0x06 for writes and profile switches). Queries are repeated on timeout; a change
    /// never is, because it may have been carried out without an answer.
    pub fn command(&mut self, payload: &[u8], reply_id: u8) -> Result<Vec<u8>> {
        let change = matches!(payload.first(), Some(&cmd::WRITE_RANGE) | Some(&cmd::SWITCH_PROFILE));
        if change {
            self.prepare_change()?;
        }
        // The first command of a session gets more time: the controller may still be settling after xone's start-up.
        // So does a change: storing it sometimes takes longer than 300 ms (hardware, 2026-12-23).
        let slow = change || !self.session_started;
        let timeout = if slow { self.opt.reply_timeout_ms.max(1000) } else { self.opt.reply_timeout_ms };
        let name = || format!("command 0x{:02X}", payload.first().copied().unwrap_or(0));
        for _ in 0..=if change { 0 } else { self.opt.retries } {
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
                if f.id == gip::VENDOR_REPLY {
                    if f.payload.starts_with(&[cmd::ACK, 0x01]) {
                        return Err(Error::NoReply(format!("the controller is busy ({})", name())));
                    }
                    if f.payload.first() == Some(&reply_id) {
                        return Ok(f.payload);
                    }
                }
                self.dispatch(&f);
            }
        }
        Err(Error::NoReply(format!("no reply to {} (expected 0x{reply_id:02X})", name())))
    }

    // Commands (all verified on the wire, see protocol.rs)

    /// Firmware, e.g. "0251".
    pub fn read_version(&mut self) -> Result<String> {
        self.firmware = parse_version_reply(&self.command(&[cmd::VERSION], cmd::VERSION_REPLY)?);
        Ok(self.firmware.clone())
    }

    /// `None` on firmware that does not know the query (2.5.1).
    pub fn read_usb_mode(&mut self) -> Result<Option<UsbModeStatus>> {
        match self.command(&[cmd::USB_MODE], cmd::USB_MODE_REPLY) {
            Ok(r) => Ok(parse_usb_mode_reply(&r).map(|m| m.1)),
            Err(Error::NoReply(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Sets the XInput type (06 standard, 08 advanced) and the stored mode (00 = automatic). The controller refuses
    /// it while the mode was picked with View + X on the controller itself ("forced", hardware 2026-12-23).
    pub fn set_usb_mode(&mut self, xinput_type: u8, stored: u8) -> Result<UsbModeStatus> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("USB mode change refused: {w}")))?;
        let r = self.command(&[cmd::SET_USB_MODE, xinput_type, stored], cmd::SET_USB_MODE_REPLY)?;
        match parse_usb_mode_reply(&r) {
            Some((0, m)) => Ok(m),
            Some((1, _)) => Err(Error::refused(
                "the controller refused the mode change; hold View + X on it for 3 seconds to switch between standard and advanced mode",
            )),
            Some((2, _)) => Err(Error::NoReply("the controller is busy (USB mode)".into())),
            _ => Err(Error::transport("unexpected reply to the USB mode change")),
        }
    }

    /// 1..4, 5 = Shift layer, or `None` for a malformed reply.
    pub fn read_profile_index(&mut self) -> Result<Option<usize>> {
        let r = self.command(&[cmd::READ_PROFILE_INDEX], cmd::PROFILE_INDEX_REPLY)?;
        Ok(r.get(1).map(|&s| s as usize))
    }

    pub fn switch_profile(&mut self, slot: usize) -> Result<()> {
        check_slot(slot)?;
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
    // writable fields onto it (codec.rs), writes only the changed blocks and reads them back to verify.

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
        self.write_image(region::profile(slot), &image, progress)?;
        self.images[slot] = image;
        Ok(())
    }

    /// Writes a raw 480-byte image (e.g. a backup) to a slot; changed blocks only, verified.
    pub fn write_profile_image(&mut self, slot: usize, image: &[u8], progress: Progress) -> Result<()> {
        check_slot(slot)?;
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("profile write refused: {w}")))?;
        if image.len() != PROFILE_BYTES {
            return Err(Error::refused("profile write refused: an image is 480 bytes"));
        }
        self.write_image(region::profile(slot), image, progress)?;
        self.images[slot] = image.to_vec();
        Ok(())
    }

    /// Writes a raw 511-byte light-region image (e.g. a backup): changed blocks only, verified.
    pub fn write_light_image(&mut self, image: &[u8], progress: Progress) -> Result<()> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("light write refused: {w}")))?;
        if image.len() != LIGHT_BYTES {
            return Err(Error::refused("light write refused: the light region is 511 bytes"));
        }
        self.write_image(region::LIGHT, image, progress)
    }

    pub fn read_dock(&mut self) -> Result<Dock> {
        let l = self.read_light(None)?;
        Dock::read(&l).ok_or_else(|| Error::transport("the light region is too short"))
    }

    /// Changes only the dock settings of the light region.
    pub fn write_dock(&mut self, dock: Dock) -> Result<()> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("dock write refused: {w}")))?;
        let mut image = self.read_light(None)?;
        dock.write(&mut image);
        self.write_image(region::LIGHT, &image, None)
    }

    /// Starts a calibration of the parts in `mask` (protocol::CALIBRATE_*). There is no reply; progress is in the
    /// stream (`StreamState::calibration_mode` and `calibration_passed`). Nothing is stored before
    /// `calibrate_finish()`.
    pub fn calibrate_start(&mut self, mask: u8) -> Result<()> {
        self.calibrate(CAL_START, mask)
    }

    /// Ends the running calibration and stores the result. This replaces the stored calibration for good.
    pub fn calibrate_finish(&mut self) -> Result<()> {
        self.calibrate(CAL_FINISH, 0)
    }

    /// Ends the running calibration and keeps the stored one.
    pub fn calibrate_cancel(&mut self) -> Result<()> {
        self.calibrate(CAL_CANCEL, 0)
    }

    fn calibrate(&mut self, step: u8, mask: u8) -> Result<()> {
        self.profile_writes_allowed().map_err(|w| Error::refused(format!("calibration refused: {w}")))?;
        self.send_vendor(&[cmd::CALIBRATE, step, mask])
    }

    /// Brings a region to `target`: reads it, writes the blocks that differ and reads each one back. On firmware
    /// 2.5.5 every block after the first needs a new session (`renew_session`). Safe to call again after an error:
    /// it continues with whatever still differs.
    fn write_image(&mut self, region: u8, target: &[u8], mut progress: Progress) -> Result<()> {
        let mut current = self.read_range(region, 0, target.len(), None)?;
        let total = plan_blocks(&current, target).len();
        let mut unanswered = 0;
        while let Some(block) = plan_blocks(&current, target).into_iter().next() {
            let left = plan_blocks(&current, target).len();
            match self.write_block(region, block.start, &target[block.clone()]) {
                Ok(()) => {
                    current[block.clone()].copy_from_slice(&target[block]);
                    if let Some(p) = progress.as_mut() {
                        p(total.max(left) - left + 1, total.max(left));
                    }
                }
                Err(Error::NoReply(_)) if unanswered < 2 => {
                    // Unknown whether it was carried out: look at the region again in a new session.
                    unanswered += 1;
                    self.renew_session()?;
                    current = self.read_range(region, 0, target.len(), None)?;
                }
                Err(e) if left < total => {
                    return Err(Error::transport(format!(
                        "{e} ({} of {total} blocks are written; write the same settings again to finish)",
                        total - left
                    )))
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn write_block(&mut self, region: u8, at: usize, data: &[u8]) -> Result<()> {
        self.write_range(region, at as u16, data, None)?;
        if self.read_range(region, at as u16, data.len(), None)? != data {
            return Err(Error::transport(format!(
                "write did not stick at 0x{}",
                to_hex(&[(at >> 8) as u8, at as u8], None)
            )));
        }
        Ok(())
    }
}

/// Opens the first USB controller (or the one at a specific bus path). Read-only unless `allow_writes`.
/// A controller in XInput or advanced mode is switched to app mode first (`ControllerOptions::switch_mode`).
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
    let list = scan_usb()?;
    let mut mine = list.iter().filter(|c| path.map_or(true, |w| w == c.path));
    let found = mine.clone().find(|c| c.interface.is_some()).or_else(|| mine.find(|c| c.mode.can_knock()));
    let c = found.ok_or("no GameSir controller found")?;
    if c.interface.is_none() && !options.switch_mode {
        return Err(format!(
            "the controller at {} ({:04x}:{:04x}) is not in app mode; switch it first (bulwark-cli app-mode)",
            c.path, c.vid, c.pid
        ));
    }
    let t = UsbTransport::open_any(c).map_err(|e| e.to_string())?;
    let t: Box<dyn Transport> = if allow_writes { Box::new(t) } else { Box::new(ReadOnlyTransport::new(Box::new(t))) };
    Ok(Controller::new(t, options))
}

pub fn open_simulated_controller(read_only: bool, pid: u16, simulate_input: bool) -> Controller {
    let mut sim = SimulatedTransport::new(pid);
    sim.set_input_simulation(simulate_input);
    let t: Box<dyn Transport> =
        if read_only { Box::new(ReadOnlyTransport::new(Box::new(sim))) } else { Box::new(sim) };
    Controller::new(t, ControllerOptions::default())
}
