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
//! Nexus has no lighting page for the G7 Pro; the dock bytes were confirmed by labelled clicks (2026-12-17). The
//! controller has one light, the ring around the Xbox logo. It shows the active effect (hardware, 2026-12-23): `mode`
//! is the number of frames it fades through (1 = steady), a step takes (20 - speed) x 0.2 s, all profiles share it,
//! and the light sleeps after ~160 s without input. `brightness` and the extra LED did nothing in the stream's values.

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LampEffect {
    Off,
    #[default]
    Steady,
    /// The colour fades out and in again.
    Breathe,
    /// Through the colours of the rainbow, or whatever other frames are stored.
    Cycle,
}

/// The light around the Xbox logo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lamp {
    pub effect: LampEffect,
    /// Not used by `Off` and `Cycle`.
    pub color: [u8; 3],
    /// `LAMP_SPEEDS`; only for `Breathe` and `Cycle`.
    pub speed: u8,
}

/// Slowest (3.8 s per colour) to fastest (0.4 s); 20 only flickers.
pub const LAMP_SPEEDS: std::ops::RangeInclusive<u8> = 1..=18;
const RAINBOW: [[u8; 3]; 6] = [[255, 0, 0], [255, 255, 0], [0, 255, 0], [0, 255, 255], [0, 0, 255], [255, 0, 255]];

impl Default for Lamp {
    fn default() -> Self {
        Lamp { effect: LampEffect::Steady, color: [0, 255, 255], speed: 10 } // as from the factory
    }
}

impl Lamp {
    pub fn read(image: &[u8]) -> Option<Lamp> {
        let o = effect_offset((*image.first()? as usize).min(EFFECTS - 1));
        let e = image.get(o..o + EFFECT_BYTES)?;
        let frame = |f: usize| [0, 1, 2].map(|k| e[4 + f * LEDS * 3 + k]);
        let speed = (SPEED_MAX as u8).saturating_sub(e[2]).clamp(*LAMP_SPEEDS.start(), *LAMP_SPEEDS.end());
        let effect = match (e[0], frame(0), frame(1)) {
            (0 | 1, [0, 0, 0], _) => LampEffect::Off,
            (0 | 1, ..) => LampEffect::Steady,
            (2, _, [0, 0, 0]) => LampEffect::Breathe,
            _ => LampEffect::Cycle,
        };
        let color = if effect == LampEffect::Off { Lamp::default().color } else { frame(0) };
        Some(Lamp { effect, color, speed })
    }

    /// Changes the active effect of `image` if it is not this one already.
    pub fn write(&self, image: &mut [u8]) {
        let Some(now) = Lamp::read(image) else { return };
        if now == *self {
            return;
        }
        let frames: &[[u8; 3]] = match self.effect {
            LampEffect::Off => &[[0; 3]],
            LampEffect::Steady => &[self.color],
            LampEffect::Breathe => &[self.color, [0; 3]],
            LampEffect::Cycle => &RAINBOW,
        };
        let o = effect_offset((image[0] as usize).min(EFFECTS - 1));
        let e = &mut image[o..o + EFFECT_BYTES];
        e[2] = SPEED_MAX as u8 - self.speed.clamp(*LAMP_SPEEDS.start(), *LAMP_SPEEDS.end());
        if self.effect == LampEffect::Cycle && now.effect == LampEffect::Cycle {
            return; // keep its colours
        }
        e[0] = frames.len() as u8;
        for (i, c) in e[4..].iter_mut().enumerate() {
            *c = frames.get(i / (LEDS * 3)).map_or(0, |f| f[i % 3]);
        }
    }
}

/// Everything in the light region that has a page in Bulwark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lights {
    pub lamp: Lamp,
    pub dock: Dock,
}

impl Lights {
    pub fn read(image: &[u8]) -> Option<Lights> {
        Some(Lights { lamp: Lamp::read(image)?, dock: Dock::read(image)? })
    }

    pub fn write(&self, image: &mut [u8]) {
        self.lamp.write(image);
        self.dock.write(image);
    }
}

fn effect_offset(i: usize) -> usize {
    1 + EFFECT_BYTES * i
}

fn hex(c: &[u8]) -> Json {
    json!(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]))
}

fn parse_hex(v: &Json) -> Option<[u8; 3]> {
    parse_color(v.as_str()?)
}

/// "#RRGGBB" or "RRGGBB"
pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let s = Some(s.strip_prefix('#').unwrap_or(s)).filter(|s| s.len() == 6 && s.is_ascii())?;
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
