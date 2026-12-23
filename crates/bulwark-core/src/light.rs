//! Region 0x20 (511 bytes): four light effects, one more LED and the charging dock, as Nexus' parser reads it
//! (`0x184513390`):
//!
//! ```text
//!   0x000    1  active effect
//!   0x001  124  effect 1, then 2..4: [mode][count][20 - speed][brightness][8 frames x 5 LEDs x RGB]
//!   0x1F1    5  LED: [on][value][R G B]
//!   0x1F6    9  dock: [auto on/off][sleep minutes][LED on][LED brightness][5 x 0]
//! ```
//!
//! Nexus has no lighting page for the G7 Pro; the dock bytes were confirmed by labelled clicks (2026-12-17).

use crate::jsonx::{as_int, Json};
use crate::protocol::LIGHT_BYTES;
use serde_json::json;

pub const EFFECTS: usize = 4;
pub const FRAMES: usize = 8;
pub const LEDS: usize = 5;
const EFFECT_BYTES: usize = 4 + FRAMES * LEDS * 3;
const LED: usize = 0x1F1;
const SPEED_MAX: i64 = 20;

pub const DOCK_AUTO_ON_OFF: usize = 0x1F6;
pub const DOCK_SLEEP: usize = 0x1F7;
pub const DOCK_LED: usize = 0x1F8;
pub const DOCK_BRIGHTNESS: usize = 0x1F9;
pub const DOCK_BRIGHTNESS_STEPS: [u8; 5] = [0, 25, 50, 75, 100];

/// Settings of the charging dock ("pedestal" in Nexus).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dock {
    /// Turn off when placed on the dock, on when taken off.
    pub auto_on_off: bool,
    /// Minutes without input until the controller switches off on the 2.4 GHz link.
    pub sleep_minutes: u8,
    pub led: bool,
    /// Percent
    pub brightness: u8,
}

impl Dock {
    pub fn read(image: &[u8]) -> Option<Dock> {
        let d = image.get(DOCK_AUTO_ON_OFF..DOCK_BRIGHTNESS + 1)?;
        Some(Dock { auto_on_off: d[0] != 0, sleep_minutes: d[1], led: d[2] != 0, brightness: d[3] })
    }

    pub fn write(&self, image: &mut [u8]) {
        image[DOCK_AUTO_ON_OFF] = self.auto_on_off as u8;
        image[DOCK_SLEEP] = self.sleep_minutes;
        image[DOCK_LED] = self.led as u8;
        image[DOCK_BRIGHTNESS] = self.brightness.min(100);
    }
}

fn effect_offset(i: usize) -> usize {
    1 + EFFECT_BYTES * i
}

fn hex(c: &[u8]) -> Json {
    json!(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]))
}

fn parse_hex(v: &Json) -> Option<[u8; 3]> {
    let s = v.as_str()?.strip_prefix('#').filter(|s| s.len() == 6 && s.is_ascii())?;
    let b = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
    Some([b(0)?, b(2)?, b(4)?])
}

/// The whole region as JSON. Frames after the last one that is not black are left out.
pub fn decode_light(b: &[u8]) -> Option<Json> {
    if b.len() < LIGHT_BYTES {
        return None;
    }
    let effects: Vec<Json> = (0..EFFECTS)
        .map(|i| {
            let e = &b[effect_offset(i)..effect_offset(i + 1)];
            let used = (0..FRAMES).rev().find(|f| e[4 + f * LEDS * 3..4 + (f + 1) * LEDS * 3].iter().any(|v| *v != 0));
            let frames: Vec<Json> = (0..used.map_or(0, |f| f + 1))
                .map(|f| (0..LEDS).map(|l| hex(&e[4 + (f * LEDS + l) * 3..])).collect())
                .collect();
            json!({"mode": e[0], "count": e[1], "speed": SPEED_MAX - e[2] as i64, "brightness": e[3], "frames": frames})
        })
        .collect();
    let d = Dock::read(b)?;
    Some(json!({
        "active": b[0],
        "effects": effects,
        "led": {"on": b[LED] != 0, "value": b[LED + 1], "color": hex(&b[LED + 2..])},
        "dock": {"autoOnOff": d.auto_on_off, "sleepMinutes": d.sleep_minutes, "led": d.led, "brightness": d.brightness},
    }))
}

/// Patches the fields present in `j` onto `base`. Anything missing keeps its bytes.
pub fn encode_light(j: &Json, base: &[u8]) -> Result<Vec<u8>, String> {
    if base.len() < LIGHT_BYTES {
        return Err("the light region is 511 bytes".into());
    }
    let mut b = base.to_vec();
    fn byte(v: &Json, lo: i64, hi: i64, what: &str) -> Result<Option<u8>, String> {
        if v.is_null() {
            return Ok(None);
        }
        let n = as_int(v).or_else(|| v.as_bool().map(|b| b as i64)).ok_or_else(|| format!("{what}: not a number"))?;
        if !(lo..=hi).contains(&n) {
            return Err(format!("{what}: {n} is outside {lo}..{hi}"));
        }
        Ok(Some(n as u8))
    }
    let mut set = |at: usize, v: Option<u8>| {
        if let Some(v) = v {
            b[at] = v;
        }
    };
    set(0, byte(&j["active"], 0, EFFECTS as i64 - 1, "active")?);
    for (i, e) in j["effects"].as_array().into_iter().flatten().enumerate() {
        if i >= EFFECTS {
            return Err(format!("effects: at most {EFFECTS}"));
        }
        let (o, w) = (effect_offset(i), format!("effects[{i}]"));
        set(o, byte(&e["mode"], 0, 255, &format!("{w}.mode"))?);
        set(o + 1, byte(&e["count"], 0, 255, &format!("{w}.count"))?);
        set(o + 2, byte(&e["speed"], 0, SPEED_MAX, &format!("{w}.speed"))?.map(|v| SPEED_MAX as u8 - v));
        set(o + 3, byte(&e["brightness"], 0, 100, &format!("{w}.brightness"))?);
        let Some(frames) = e["frames"].as_array() else { continue };
        if frames.len() > FRAMES || frames.iter().any(|f| f.as_array().map_or(true, |f| f.len() != LEDS)) {
            return Err(format!("{w}.frames: at most {FRAMES} frames of {LEDS} colours"));
        }
        for l in 0..FRAMES * LEDS {
            let c = match frames.get(l / LEDS) {
                Some(f) => parse_hex(&f[l % LEDS]).ok_or_else(|| format!("{w}.frames: colours are \"#RRGGBB\""))?,
                None => [0; 3],
            };
            (0..3).for_each(|k| set(o + 4 + l * 3 + k, Some(c[k])));
        }
    }
    let led = &j["led"];
    set(LED, byte(&led["on"], 0, 1, "led.on")?);
    set(LED + 1, byte(&led["value"], 0, 255, "led.value")?);
    if !led["color"].is_null() {
        let c = parse_hex(&led["color"]).ok_or("led.color: colours are \"#RRGGBB\"")?;
        (0..3).for_each(|k| set(LED + 2 + k, Some(c[k])));
    }
    let d = &j["dock"];
    set(DOCK_AUTO_ON_OFF, byte(&d["autoOnOff"], 0, 1, "dock.autoOnOff")?);
    set(DOCK_SLEEP, byte(&d["sleepMinutes"], 0, 255, "dock.sleepMinutes")?);
    set(DOCK_LED, byte(&d["led"], 0, 1, "dock.led")?);
    set(DOCK_BRIGHTNESS, byte(&d["brightness"], 0, 100, "dock.brightness")?);
    Ok(b)
}
