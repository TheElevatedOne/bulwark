//! Buttons that a profile maps to keyboard keys and mouse buttons. The controller has a keyboard and a mouse of its own
//! only outside app mode; in app mode such a button does nothing, and the computer has to press the key.

use crate::protocol::StreamState;
use std::ops::Range;
use std::time::Duration;

/// The part of a profile image with the button records (codec.rs).
pub const RECORDS: Range<usize> = 0x040..0x104;

/// (offset of [turbo on][presses per second], offset of [mapped][target1..3][toggle], is it pressed?)
type Record = (usize, usize, fn(&StreamState) -> bool);

const fn key(index: usize, pressed: fn(&StreamState) -> bool) -> Record {
    (0x040 + 7 * index, 0x042 + 7 * index, pressed)
}

fn hat(s: &StreamState, directions: [u8; 3]) -> bool {
    directions.contains(&(s.raw_buttons[0] & 0x0F))
}

const RECORD_TABLE: [Record; 22] = [
    key(0, |s| hat(s, [7, 0, 1])),
    key(1, |s| hat(s, [3, 4, 5])),
    key(2, |s| hat(s, [5, 6, 7])),
    key(3, |s| hat(s, [1, 2, 3])),
    key(4, |s| s.raw_buttons[1] & 0x01 != 0), // LB
    key(5, |s| s.raw_buttons[1] & 0x02 != 0), // RB
    key(6, |s| s.raw_buttons[1] & 0x40 != 0), // LS
    key(7, |s| s.raw_buttons[1] & 0x80 != 0), // RS
    key(8, |s| s.raw_buttons[0] & 0x20 != 0), // A
    key(9, |s| s.raw_buttons[0] & 0x40 != 0), // B
    key(10, |s| s.raw_buttons[0] & 0x10 != 0), // X
    key(11, |s| s.raw_buttons[0] & 0x80 != 0), // Y
    key(12, |s| s.raw_buttons[2] & 0x01 != 0), // Xbox
    key(13, |s| s.raw_buttons[1] & 0x10 != 0), // View
    key(14, |s| s.raw_buttons[1] & 0x20 != 0), // Menu
    key(15, |s| s.raw_buttons[2] & 0x02 != 0), // Share
    key(16, |s| s.extra.l4),
    key(17, |s| s.extra.l5),
    key(18, |s| s.extra.r4),
    key(19, |s| s.extra.r5),
    (0x0CC, 0x0CC + 7, |s| s.raw_buttons[1] & 0x04 != 0), // LT, with its dead zone before the mapping
    (0x0E8, 0x0E8 + 7, |s| s.raw_buttons[1] & 0x08 != 0), // RT
];

/// A target code (names.rs) that is a keyboard key, a mouse button or a turn of the mouse wheel.
pub fn is_host_key(code: u8) -> bool {
    matches!(code, 0x32..=0x9C | 0xC8..=0xCE)
}

struct HostKey {
    pressed: fn(&StreamState) -> bool,
    codes: Vec<u8>,
    /// Pressed once it is held until it is pressed again.
    toggle: bool,
    /// Presses per second, 0 = held.
    turbo: u8,
    was_pressed: bool,
    down_since: Option<Duration>,
}

/// The mapped keys of one profile.
#[derive(Default)]
pub struct HostKeys(Vec<HostKey>);

impl HostKeys {
    /// `records` is the part `RECORDS` of a profile image.
    pub fn new(records: &[u8]) -> Self {
        let at = |o: usize| records.get(o - RECORDS.start).copied().unwrap_or(0);
        let keys = RECORD_TABLE.iter().filter_map(|&(turbo, map, pressed)| {
            let codes: Vec<u8> = (1..=3).map(|i| at(map + i)).filter(|c| at(map) != 0 && is_host_key(*c)).collect();
            (!codes.is_empty()).then(|| HostKey {
                pressed,
                codes,
                toggle: at(map + 4) != 0,
                turbo: if at(turbo) != 0 { at(turbo + 1) } else { 0 },
                was_pressed: false,
                down_since: None,
            })
        });
        HostKeys(keys.collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The target codes that are down at the time `now`.
    pub fn held(&mut self, s: &StreamState, now: Duration) -> Vec<u8> {
        let mut out = Vec::new();
        for k in &mut self.0 {
            let pressed = (k.pressed)(s);
            let pushed = !std::mem::replace(&mut k.was_pressed, pressed) && pressed;
            let stays = if k.toggle { !pushed } else { pressed };
            k.down_since = match k.down_since {
                None if pushed => Some(now),
                Some(since) if stays => Some(since),
                _ => None,
            };
            let Some(since) = k.down_since else { continue };
            let half_periods = now.saturating_sub(since).as_millis() * 2 * k.turbo as u128 / 1000;
            if half_periods % 2 == 0 {
                out.extend(&k.codes);
            }
        }
        out
    }
}
