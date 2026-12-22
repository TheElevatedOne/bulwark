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
}

impl Frame {
    pub fn new(id: u8, options: u8, sequence: u8, payload: Vec<u8>) -> Self {
        Frame { id, options, sequence, payload }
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

/// Decodes one frame from a USB transfer. Chunked frames are returned as-is (payload = this chunk).
pub fn decode(data: &[u8]) -> Option<Frame> {
    if data.len() < 4 {
        return None;
    }
    let mut f = Frame::new(data[0], data[1], data[2], Vec::new());
    let (len, used) = decode_varint(&data[3..])?;
    let mut start = 3 + used;
    if f.options & OPT_CHUNK != 0 {
        // Chunked: an offset varint follows; keep the rest as payload.
        let (_offset, used2) = decode_varint(&data[start..])?;
        start += used2;
        f.payload = data[start..].to_vec();
        return Some(f);
    }
    let end = start + len as usize;
    if end > data.len() {
        return None;
    }
    f.payload = data[start..end].to_vec();
    Some(f)
}

/// Acknowledgement for a received frame that had `OPT_ACK` set.
pub fn make_ack(received: &Frame) -> Frame {
    let len = received.payload.len() as u16;
    Frame {
        id: ACKNOWLEDGE,
        options: OPT_INTERNAL | (received.options & 0x0f),
        sequence: received.sequence,
        payload: vec![
            0x00,
            received.id,
            (received.options & OPT_INTERNAL) | (received.options & 0x0f),
            (len & 0xff) as u8,
            (len >> 8) as u8,
            0x00,
            0x00,
            0x00,
            0x00,
        ],
    }
}

/// Power-on command (only needed when no kernel driver initialised the controller).
pub fn make_power_on(sequence: u8) -> Frame {
    Frame::new(POWER, OPT_INTERNAL, sequence, vec![0x00])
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
