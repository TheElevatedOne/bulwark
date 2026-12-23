//! GIP (Xbox Gaming Input Protocol) framing as used on the USB interrupt endpoints.
//! Layout from the xone/xpad drivers; see REBUILD.md §4.

use crate::hex::to_hex;

pub const OPT_ACK: u8 = 0x10; // receiver must acknowledge
pub const OPT_INTERNAL: u8 = 0x20; // system message
pub const OPT_CHUNK_START: u8 = 0x40;
pub const OPT_CHUNK: u8 = 0x80;

pub const ACKNOWLEDGE: u8 = 0x01;
pub const ANNOUNCE: u8 = 0x02;
pub const STATUS: u8 = 0x03;
pub const IDENTIFY: u8 = 0x04;
pub const POWER: u8 = 0x05;
pub const AUTHENTICATE: u8 = 0x06;
pub const GUIDE_KEY: u8 = 0x07;
pub const RUMBLE: u8 = 0x09;
pub const LED: u8 = 0x0A;
/// GameSir configuration channel, host -> controller.
pub const VENDOR: u8 = 0x0F;
/// GameSir configuration channel, controller -> host (60-byte payloads).
pub const VENDOR_REPLY: u8 = 0x10;
pub const INPUT: u8 = 0x20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub id: u8,
    pub options: u8,
    pub sequence: u8,
    pub payload: Vec<u8>,
    /// Chunked frames: the length of the whole message in its first frame, the offset of this part in the others.
    pub chunk: Option<u32>,
}

impl Frame {
    pub fn new(id: u8, options: u8, sequence: u8, payload: Vec<u8>) -> Self {
        Frame { id, options, sequence, payload, chunk: None }
    }
    pub fn needs_ack(&self) -> bool {
        self.options & OPT_ACK != 0
    }
    pub fn internal(&self) -> bool {
        self.options & OPT_INTERNAL != 0
    }
}

pub fn encode_varint(mut value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            b |= 0x80;
        }
        out.push(b);
        if value == 0 {
            break;
        }
    }
    out
}

/// Returns (value, bytes consumed); `None` on malformed input.
pub fn decode_varint(data: &[u8]) -> Option<(u32, usize)> {
    let mut value = 0u32;
    for (i, &b) in data.iter().take(4).enumerate() {
        value |= ((b & 0x7f) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

pub fn encode(frame: &Frame) -> Vec<u8> {
    let mut out = vec![frame.id, frame.options, frame.sequence];
    out.extend(encode_varint(frame.payload.len() as u32));
    out.extend_from_slice(&frame.payload);
    out
}

/// Decodes one frame from a USB transfer. A chunked message comes as one frame per chunk.
pub fn decode(data: &[u8]) -> Option<Frame> {
    if data.len() < 4 {
        return None;
    }
    let mut f = Frame::new(data[0], data[1], data[2], Vec::new());
    let (len, used) = decode_varint(&data[3..])?;
    let mut start = 3 + used;
    if f.options & OPT_CHUNK != 0 {
        let (offset, used2) = decode_varint(data.get(start..)?)?;
        start += used2;
        f.chunk = Some(offset);
        f.payload = data.get(start..)?.iter().take(len as usize).copied().collect();
        return Some(f);
    }
    let end = start + len as usize;
    if end > data.len() {
        return None;
    }
    f.payload = data[start..end].to_vec();
    Some(f)
}

/// Acknowledges received frames. It follows chunked messages, because their acknowledgements count what has arrived
/// so far and what is missing; a wrong count leaves the sender stuck.
#[derive(Debug, Default, Clone)]
pub struct Acknowledger {
    /// Length of the chunked message that is coming in
    total: u32,
}

impl Acknowledger {
    /// The answer to `f`, if it needs one: frames that ask for it, and the last chunk of a message (like xone).
    pub fn answer(&mut self, f: &Frame) -> Option<Frame> {
        let len = f.payload.len() as u32;
        let (received, missing) = match f.chunk {
            None => (len, 0),
            Some(total) if f.options & OPT_CHUNK_START != 0 => {
                self.total = total;
                (len, total.saturating_sub(len))
            }
            Some(offset) => (offset + len, self.total.saturating_sub(offset + len)),
        };
        let last = f.chunk.is_some() && len > 0 && received == self.total;
        if !f.needs_ack() && !last {
            return None;
        }
        let client = f.options & 0x0f;
        let (received, missing) = ((received as u16).to_le_bytes(), (missing as u16).to_le_bytes());
        let payload = vec![
            0x00,
            f.id,
            (f.options & OPT_INTERNAL) | client,
            received[0],
            received[1],
            0x00,
            0x00,
            missing[0],
            missing[1],
        ];
        Some(Frame::new(ACKNOWLEDGE, OPT_INTERNAL | client, f.sequence, payload))
    }
}

/// Power modes. "On" is only needed when no kernel driver initialised the controller.
pub const POWER_ON: u8 = 0x00;
/// The controller leaves app mode for its standard or advanced mode; Nexus sends this when it closes.
pub const POWER_LEAVE_APP_MODE: u8 = 0x05;
/// The controller restarts as if it had been unplugged, and is back in app mode about two seconds later.
pub const POWER_RESTART: u8 = 0x07;

pub fn make_power(mode: u8, sequence: u8) -> Frame {
    Frame::new(POWER, OPT_INTERNAL, sequence, vec![mode])
}

/// Separate sequence counters for internal and normal messages, 1..255.
#[derive(Debug, Default, Clone)]
pub struct Sequencer {
    normal: u8,
    internal: u8,
}

impl Sequencer {
    pub fn next(&mut self, internal: bool) -> u8 {
        let s = if internal { &mut self.internal } else { &mut self.normal };
        *s = s.wrapping_add(1);
        if *s == 0 {
            *s = 1;
        }
        *s
    }
}

pub fn describe(frame: &Frame) -> String {
    format!(
        "id={:02X} opt={:02X} seq={:3} len={:2} | {}",
        frame.id,
        frame.options,
        frame.sequence,
        frame.payload.len(),
        to_hex(&frame.payload, Some(' '))
    )
}
