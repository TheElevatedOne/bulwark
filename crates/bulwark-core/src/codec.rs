//! Profile JSON <-> the controller's 480-byte profile image (regions 1..5).
//!
//! The layout was derived from Nexus-written profiles paired with the decrypted Nexus exports of the same
//! profiles; every mapped byte matched. `encode_profile()` patches the mapped fields onto an image read from the
//! controller and keeps every other byte, so a write never invents bytes. A change is writable exactly when it
//! survives encode -> decode (`unwritable_changes()`); unmapped fields and targets with unknown codes are refused.
//!
//! `LAYOUT_VERIFIED`: writes were tested on hardware from Linux on 2026-11-20 (profile 4: name and left motor, read
//! back in new sessions and restored byte for byte). The full field set is checked on hardware by writing a
//! Nexus-made profile through `encode_profile()` and comparing the result with Nexus' own bytes.
//!
//! Profile region layout (480 bytes):
//!
//! ```text
//!   0x000  32  name, ASCII, zero padded
//!   0x020   4  motors left, right, lt, rt = Nexus level (0..4) x 25
//!   0x024   2  trigger vibration LT / RT: 00 from the game, 01 force, 02 sync
//!   0x026   5  audio: enable, volume, mixer, micMute, micSensitivity
//!   0x02B   2  swapLS2DPad: Nexus writes both bytes, 00 00 / 01 01
//!   0x02D   1  dpadDiagonalLockEnable
//!   0x030   1  report rate: 00 (250 Hz) / 01 (500 Hz, default) / 02 (1000 Hz)
//!   0x032   1  joystick resolution: 00 = 12 bit .. 04 = 8 bit, i.e. 4 - extend.stickResolution
//!   0x041  7x20 buttons Up, Under, Left, Right, L1, R1, L3, R3, CRO, CIR, SQU, TRI, PS, Sel, Sta, Camera, FL1, FL2,
//!              FR1, FR2: [?][count][target1][target2][target3][toggle][?], target = device_target_code(); the first
//!              byte is 0x0A in the factory image and 00 after a Nexus save while Nexus exports turbo 0 for both
//!   0x0CD  28  L2, 0x0E9 R2: [?][01][dz begin end antiBegin antiEnd][5 x ?][hair: 0x80|mode or 00, begin, end]
//!              [01 type curvature][? ?][4 curve points x,y][?]
//!   0x13C  32  left stick, 0x15C right: [01][rawEnabled][01][dz x4][01 type curvature][? ?][points x8][01]
//!              [invert X][invert Y][axisRatio mouseDpi outputType][cross][wheel outline up under left right]
//!   0x17C  32  ? (Nexus writes 01 at 0x17C)
//!   0x19C  34  motion Aim, 0x1BE Tilt: [activate][triggerKey][X-axis mode][01][dz x4][01 type curvature][? ?]
//!              [points x8][01][invert X][invert Y][invert yaw][axisRatio mouseDpi outputType][?][wheel x5]
//! ```
//!
//! Settings capture 3 (2026-12-17, one labelled click per write, REBUILD.md): confirmed 0x02B-0x02D, 0x032, the
//! stick block's rawEnabled / invert / cross bytes (left stick; the right one is the same block + 0x20) and the
//! motion flags Aim invert Y (0x1B3) / yaw (0x1B4) and Tilt invert X (0x1D4) / Y (0x1D5). Decrypted exports of
//! the same steps gave the JSON names for rawEnabled, stickResolution and the stick invert flags. Aim invert X
//! (0x1B2) and Tilt invert yaw (0x1D6) follow from the shared layout but were not clicked: decoded, not written.
//! The X-axis mode byte is JSON orientation as a bit mask: 02 = 0 (yaw), 01 = 1 (roll), 03 = 2 (yaw + roll). Three
//! byte/JSON pairs in Nexus' log of 2026-11-21 (Aim) agree with the click order 02 -> 01 -> 03 of capture 3. Tilt
//! only has 02 / 01 in Nexus, so orientation 2 is not written there. The factory image has 00, which Nexus reads
//! as 0 and saves as 02.
//!
//! Curve points: x = 255 (p - dzBegin) / (dzEnd - dzBegin), y = 255 p / 100, rounded half to even (.NET), then
//! (255, 255). Bytes Nexus writes on every save without a JSON source ("01"/"02" flags) are written the same way.

use crate::devices::Product;
use crate::jsonx::{iv, json_eq, Json, JsonExt};
use crate::names::{device_target_code, device_target_id};
use crate::profile::default_profile;
use crate::protocol::PROFILE_BYTES;
use serde_json::json;

pub const LAYOUT_VERIFIED: bool = true;
/// 0x000..0x01F (capture 2026-11-21)
pub const NAME_BYTES: usize = 32;

const NAME: usize = 0x000;
const MOTORS: usize = 0x020;
const TRIG_VIB: usize = 0x024;
const AUDIO: usize = 0x026;
const REPORT_RATE: usize = 0x030;
const KEYS: usize = 0x041;
const KEY_STRIDE: usize = 7;
const MOTOR_KEYS: [&str; 4] = ["leftMotor", "rightMotor", "ltMotor", "rtMotor"];
const BUTTONS: [&str; 20] = [
    "Up", "Under", "Left", "Right", "L1", "R1", "L3", "R3", "CRO", "CIR", "SQU", "TRI", "PS", "Sel", "Sta", "Camera",
    "FL1", "FL2", "FR1", "FR2",
];
const WHEEL: [&str; 5] = ["outline", "up", "under", "left", "right"];
const TRIGGERS: [(&str, &str, usize); 2] = [("KeyProfiles", "L2", 0x0CD), ("KeyProfiles", "R2", 0x0E9)];
const STICKS: [(&str, &str, usize); 2] = [("Sticks", "Left", 0x13C), ("Sticks", "Right", 0x15C)];
const MOTION: [(&str, &str, usize); 2] = [("Motion", "Aim", 0x19C), ("Motion", "Tilt", 0x1BE)];
const SWAP_LS_DPAD: usize = 0x02B; // and 0x02C
const DPAD_DIAGONAL_LOCK: usize = 0x02D;
const STICK_RESOLUTION: usize = 0x032;
/// Motion block flags: (offset in the block, advanceMap key).
const MOTION_FLAGS: [(usize, &str); 3] =
    [(0x16, "reverseHorizontal"), (0x17, "reverseVertical"), (0x18, "reverseHorizontal_Yaw")];

/// Motion block + 2, indexed by JSON orientation (0 yaw, 1 roll, 2 yaw + roll).
const ORIENTATION_BYTES: [u8; 3] = [2, 1, 3];

/// The motion flags that a labelled capture confirmed for this block (the others are decoded only).
fn motion_flag_writable(side: &str, key: &str) -> bool {
    match side {
        "Aim" => key != "reverseHorizontal",
        _ => key != "reverseHorizontal_Yaw",
    }
}

fn round_even(v: f64) -> i64 {
    v.round_ties_even() as i64
}

fn u8c(v: i64) -> u8 {
    v.clamp(0, 255) as u8
}

fn target_code(id: &Json) -> Option<u8> {
    id.as_str().and_then(device_target_code)
}

fn target_name(code: u8) -> Json {
    match device_target_id(code) {
        Some(id) => json!(id),
        None => json!(format!("?{code}")),
    }
}

// ---- shared pieces ------------------------------------------------------------------------------

fn put_deadzone(b: &mut [u8], o: usize, dz: &Json) {
    b[o] = 1;
    b[o + 1] = u8c(iv(&dz["beginDeadzone"], 0));
    b[o + 2] = u8c(iv(&dz["endDeadzone"], 100));
    b[o + 3] = u8c(iv(&dz["beginAntiDeadzone"], 0));
    b[o + 4] = u8c(iv(&dz["endAntiDeadzone"], 100));
}

fn get_deadzone(b: &[u8], o: usize, dz: &mut Json) {
    *dz.at("beginDeadzone") = json!(b[o + 1]);
    *dz.at("endDeadzone") = json!(b[o + 2]);
    *dz.at("beginAntiDeadzone") = json!(b[o + 3]);
    *dz.at("endAntiDeadzone") = json!(b[o + 4]);
}

/// hdr: [01 type curvature], pts: 4 x (x, y)
fn put_curve(b: &mut [u8], hdr: usize, pts: usize, c: &Json, dz: &Json) {
    b[hdr] = 1;
    b[hdr + 1] = u8c(iv(&c["type"], 0));
    b[hdr + 2] = u8c(iv(&c["curvature"], 100));
    let lo = iv(&dz["beginDeadzone"], 0) as f64;
    let hi = iv(&dz["endDeadzone"], 100) as f64;
    for i in 0..3 {
        let d = 25 * (i as i64 + 1);
        let p = &c["points"][i];
        let x = iv(&p["x"], d) as f64;
        let y = iv(&p["y"], d) as f64;
        b[pts + 2 * i] = if hi > lo { u8c(round_even(255.0 * (x - lo) / (hi - lo))) } else { 0 };
        b[pts + 2 * i + 1] = u8c(round_even(255.0 * y / 100.0));
    }
    b[pts + 6] = 0xFF;
    b[pts + 7] = 0xFF;
}

fn get_curve(b: &[u8], hdr: usize, pts: usize, c: &mut Json, dz: &Json) {
    if b[hdr] == 0 {
        return; // factory image: no curve stored, keep the default
    }
    *c.at("type") = json!(b[hdr + 1]);
    *c.at("curvature") = json!(b[hdr + 2]);
    let lo = iv(&dz["beginDeadzone"], 0) as f64;
    let hi = iv(&dz["endDeadzone"], 100) as f64;
    let points: Vec<Json> = (0..3)
        .map(|i| {
            json!({"x": round_even(lo + b[pts + 2 * i] as f64 * (hi - lo) / 255.0),
                   "y": round_even(b[pts + 2 * i + 1] as f64 * 100.0 / 255.0)})
        })
        .collect();
    *c.at("points") = Json::Array(points);
}

fn put_advance(b: &mut [u8], o: usize, wheel: usize, a: &Json) {
    b[o] = u8c(iv(&a["axisRatio"], 50));
    b[o + 1] = u8c(iv(&a["mouseDpi"], 50));
    b[o + 2] = u8c(iv(&a["outputType"], 0));
    for (i, w) in WHEEL.iter().enumerate() {
        if let Some(code) = target_code(&a["wheelMapping"][*w]) {
            b[wheel + i] = code;
        }
    }
}

fn get_advance(b: &[u8], o: usize, wheel: usize, a: &mut Json) {
    if b[o] == 0 && b[o + 1] == 0 {
        return; // factory image: nothing stored
    }
    *a.at("axisRatio") = json!(b[o]);
    *a.at("mouseDpi") = json!(b[o + 1]);
    *a.at("outputType") = json!(b[o + 2]);
    for (i, w) in WHEEL.iter().enumerate() {
        *a.at("wheelMapping").at(w) = target_name(b[wheel + i]);
    }
}

/// A profile image like the controller's factory one (captured profile 1).
pub fn default_profile_image(_product: Product) -> Vec<u8> {
    // The factory image (captured profile 1, firmware 0251) is sparse: buttons with turbo 0x0A, back buttons
    // mapped to themselves, dead zones, hair trigger defaults, no curves. Nexus fills in the rest on its first save.
    let mut b = vec![0u8; PROFILE_BYTES];
    let spans: &[(usize, &[u8])] = &[
        (0x020, &[0x4B, 0x4B, 0x4B, 0x4B, 0x00, 0x00, 0x01, 0x32, 0x32, 0x00, 0x02]),
        (0x030, &[0x01]),
        (0x0B2, &[0x01, 0x11]),
        (0x0B9, &[0x01, 0x1F]),
        (0x0C0, &[0x01, 0x12]),
        (0x0C7, &[0x01, 0x20]),
        (0x0CE, &[0x01, 0x05, 0x5F, 0x00, 0x64]),
        (0x0D8, &[0x01, 0x0A, 0x5A]),
        (0x0EA, &[0x01, 0x05, 0x5F, 0x00, 0x64]),
        (0x0F4, &[0x01, 0x0A, 0x5A]),
        (0x13C, &[0x01, 0x00, 0x01, 0x0A, 0x64, 0x00, 0x64]),
        (0x15C, &[0x01, 0x00, 0x01, 0x0A, 0x64, 0x00, 0x64]),
        (0x19F, &[0x01, 0x00, 0x64, 0x00, 0x64]),
        (0x1C1, &[0x01, 0x05, 0x64, 0x00, 0x64]),
    ];
    for (off, bytes) in spans {
        b[*off..*off + bytes.len()].copy_from_slice(bytes);
    }
    for i in 0..20 {
        b[KEYS + KEY_STRIDE * i] = 0x0A;
    }
    b[0x0CD] = 0x0A;
    b[0x0E9] = 0x0A;
    b
}

/// Starts from the defaults for `product` and fills in every mapped field from the image.
pub fn decode_profile(b: &[u8], product: Product) -> Option<Json> {
    if b.len() < PROFILE_BYTES {
        return None;
    }
    let mut out = default_profile(product);
    let name: String = b[NAME..NAME + NAME_BYTES].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
    {
        let basic = out.at("BasicInfo");
        *basic.at("ProfileName") = json!(name);
        let mo = basic.at("motor");
        for (i, k) in MOTOR_KEYS.iter().enumerate() {
            *mo.at(k) = json!(round_even(b[MOTORS + i] as f64 / 25.0).clamp(0, 4));
        }
        // trigger vibration 0x024 (LT) / 0x025 (RT): 00 from the game, 01 force, 02 sync (paired with Nexus' JSON)
        *mo.at("ltMotorForcibly") = json!(b[TRIG_VIB] == 1);
        *mo.at("ltMotorSync") = json!(b[TRIG_VIB] == 2);
        *mo.at("rtMotorForcibly") = json!(b[TRIG_VIB + 1] == 1);
        *mo.at("rtMotorSync") = json!(b[TRIG_VIB + 1] == 2);
        let au = basic.at("audio");
        *au.at("audioEnable") = json!(b[AUDIO] != 0);
        *au.at("audioVolume") = json!(b[AUDIO + 1]);
        *au.at("audioMixer") = json!(b[AUDIO + 2]);
        *au.at("micMute") = json!(b[AUDIO + 3]);
        *au.at("micSensitivity") = json!(b[AUDIO + 4]);
        let ex = basic.at("extend");
        *ex.at("reportRate") = json!(b[REPORT_RATE]); // 00 / 01 (500 Hz, default) / 02 (1000 Hz)
        *ex.at("swapLS2DPad") = json!(b[SWAP_LS_DPAD] != 0);
        *ex.at("dpadDiagonalLockEnable") = json!(b[DPAD_DIAGONAL_LOCK] != 0);
        if product == Product::G7Pro {
            *ex.at("stickResolution") = json!(4 - (b[STICK_RESOLUTION] as i64).min(4));
        }
    }
    for (i, button) in BUTTONS.iter().enumerate() {
        let o = KEYS + KEY_STRIDE * i;
        let k = out.at("KeyProfiles").at(button).at("key");
        let count = (b[o + 1] as usize).min(3);
        *k.at("mapKeys") = Json::Array((0..count).map(|t| target_name(b[o + 2 + t])).collect());
        *k.at("toggleOnPress") = json!(b[o + 5] != 0); // hardware test 2026-11-21: held until pressed again
    }
    for (a, s, o) in TRIGGERS {
        let e = out.at(a).at(s);
        get_deadzone(b, o + 1, e.at("deadzone"));
        let h = e.at("hairTrigger");
        // 0x80 | mode when on, 00 when off (factory 01 = off with mode 1)
        let hb = b[o + 0x0B];
        *h.at("enabled") = json!(hb & 0x80 != 0);
        if hb & 0x7F != 0 {
            *h.at("mode") = json!(hb & 0x7F);
        }
        *h.at("beginRange") = json!(b[o + 0x0C]);
        *h.at("endRange") = json!(b[o + 0x0D]);
        let dz = e["deadzone"].clone();
        get_curve(b, o + 0x0E, o + 0x13, e.at("curve"), &dz);
    }
    for (a, s, o) in STICKS {
        let e = out.at(a).at(s);
        get_deadzone(b, o + 2, e.at("deadzone"));
        let dz = e["deadzone"].clone();
        get_curve(b, o + 7, o + 0x0C, e.at("curve"), &dz);
        get_advance(b, o + 0x17, o + 0x1B, e.at("advanceMap"));
        *e.at("rawEnabled") = json!(b[o + 1] != 0);
        *e.at("advanceMap").at("reverseHorizontal") = json!(b[o + 0x15] != 0);
        *e.at("advanceMap").at("reverseVertical") = json!(b[o + 0x16] != 0);
        *e.at("advanceMap").at("cross") = json!(b[o + 0x1A]);
    }
    for (a, s, o) in MOTION {
        let e = out.at(a).at(s);
        *e.at("activateBehavior") = json!(b[o]);
        *e.at("triggerKey") = if b[o + 1] != 0 { target_name(b[o + 1]) } else { json!("NC") };
        *e.at("orientation") = json!(ORIENTATION_BYTES.iter().position(|v| *v == b[o + 2]).unwrap_or(0));
        get_deadzone(b, o + 3, e.at("deadzone"));
        let dz = e["deadzone"].clone();
        get_curve(b, o + 8, o + 0x0D, e.at("curve"), &dz);
        get_advance(b, o + 0x19, o + 0x1D, e.at("advanceMap"));
        for (off, key) in MOTION_FLAGS {
            *e.at("advanceMap").at(key) = json!(b[o + off] != 0);
        }
    }
    Some(out)
}

/// Returns `base` (a full image read from the controller) with the writable fields of `p` patched in.
pub fn encode_profile(p: &Json, base: &[u8]) -> Vec<u8> {
    let mut b = base.to_vec();
    b.resize(PROFILE_BYTES, 0);
    let s = p["BasicInfo"]["ProfileName"].as_str().unwrap_or("");
    b[NAME..NAME + NAME_BYTES].fill(0);
    for (i, &c) in s.as_bytes().iter().take(NAME_BYTES).enumerate() {
        b[NAME + i] = if (0x20..0x7F).contains(&c) { c } else { b'?' };
    }
    let mo = &p["BasicInfo"]["motor"];
    for (i, k) in MOTOR_KEYS.iter().enumerate() {
        if mo[*k].is_number() {
            b[MOTORS + i] = u8c(iv(&mo[*k], 0).clamp(0, 4) * 25);
        }
    }
    let au = &p["BasicInfo"]["audio"];
    b[AUDIO] = u8c(iv(&au["audioEnable"], 1));
    b[AUDIO + 1] = u8c(iv(&au["audioVolume"], 50));
    b[AUDIO + 2] = u8c(iv(&au["audioMixer"], 50));
    b[AUDIO + 3] = u8c(iv(&au["micMute"], 0));
    b[AUDIO + 4] = u8c(iv(&au["micSensitivity"], 2));
    let trig = |f: &str, s: &str| -> u8 {
        if iv(&mo[f], 0) != 0 {
            1
        } else if iv(&mo[s], 0) != 0 {
            2
        } else {
            0
        }
    };
    b[TRIG_VIB] = trig("ltMotorForcibly", "ltMotorSync");
    b[TRIG_VIB + 1] = trig("rtMotorForcibly", "rtMotorSync");
    let ex = &p["BasicInfo"]["extend"];
    b[REPORT_RATE] = u8c(iv(&ex["reportRate"], 1).clamp(0, 2));
    let swap = (iv(&ex["swapLS2DPad"], 0) != 0) as u8;
    b[SWAP_LS_DPAD] = swap; // Nexus writes both bytes
    b[SWAP_LS_DPAD + 1] = swap;
    b[DPAD_DIAGONAL_LOCK] = (iv(&ex["dpadDiagonalLockEnable"], 0) != 0) as u8;
    if ex["stickResolution"].is_number() {
        b[STICK_RESOLUTION] = u8c(4 - iv(&ex["stickResolution"], 4).clamp(0, 4));
    }

    for (i, button) in BUTTONS.iter().enumerate() {
        let o = KEYS + KEY_STRIDE * i;
        let k = &p["KeyProfiles"][*button]["key"];
        // b[o]: 0x0A in the factory image, 00 after any Nexus save, but Nexus exports turbo 0 for both: not mapped.
        let codes: Vec<Option<u8>> = k["mapKeys"].as_array().map(|a| a.iter().map(target_code).collect()).unwrap_or_default();
        if codes.iter().any(|c| c.is_none()) {
            continue; // unknown code: keep
        }
        let codes: Vec<u8> = codes.into_iter().flatten().take(3).collect();
        b[o + 5] = (iv(&k["toggleOnPress"], 0) != 0) as u8; // Nexus writes 01 for on
        b[o + 1] = codes.len() as u8;
        for t in 0..3 {
            b[o + 2 + t] = codes.get(t).copied().unwrap_or(0);
        }
    }
    for (a, s, o) in TRIGGERS {
        let e = &p[a][s];
        put_deadzone(&mut b, o + 1, &e["deadzone"]);
        let h = &e["hairTrigger"];
        b[o + 0x0B] = if iv(&h["enabled"], 0) != 0 { u8c(0x80 | (iv(&h["mode"], 1) & 0x7F)) } else { 0 };
        b[o + 0x0C] = u8c(iv(&h["beginRange"], 10));
        b[o + 0x0D] = u8c(iv(&h["endRange"], 90));
        put_curve(&mut b, o + 0x0E, o + 0x13, &e["curve"], &e["deadzone"]);
    }
    for (a, s, o) in STICKS {
        let e = &p[a][s];
        b[o] = 1; // written by Nexus on every save
        b[o + 1] = (iv(&e["rawEnabled"], 0) != 0) as u8;
        put_deadzone(&mut b, o + 2, &e["deadzone"]);
        put_curve(&mut b, o + 7, o + 0x0C, &e["curve"], &e["deadzone"]);
        b[o + 0x14] = 1; // written by Nexus on every save
        let a = &e["advanceMap"];
        b[o + 0x15] = (iv(&a["reverseHorizontal"], 0) != 0) as u8;
        b[o + 0x16] = (iv(&a["reverseVertical"], 0) != 0) as u8;
        put_advance(&mut b, o + 0x17, o + 0x1B, a);
        b[o + 0x1A] = u8c(iv(&a["cross"], 0).clamp(0, 100));
    }
    b[0x17C] = 1; // written by Nexus on every save
    for (a, s, o) in MOTION {
        let e = &p[a][s];
        b[o] = u8c(iv(&e["activateBehavior"], 0));
        if let Some(t) = target_code(&e["triggerKey"]) {
            b[o + 1] = if t == 0 { 0xFF } else { t };
        }
        let orientation = iv(&e["orientation"], 0).clamp(0, 2) as usize;
        if s == "Aim" || orientation < 2 {
            b[o + 2] = ORIENTATION_BYTES[orientation];
        }
        put_deadzone(&mut b, o + 3, &e["deadzone"]);
        put_curve(&mut b, o + 8, o + 0x0D, &e["curve"], &e["deadzone"]);
        b[o + 0x15] = 1; // written by Nexus on every save
        for (off, key) in MOTION_FLAGS {
            if motion_flag_writable(s, key) {
                b[o + off] = (iv(&e["advanceMap"][key], 0) != 0) as u8;
            }
        }
        put_advance(&mut b, o + 0x19, o + 0x1D, &e["advanceMap"]);
    }
    b
}

/// JSON paths that differ between `before` and `after` but cannot be written (not writable, or not mapped at all).
pub fn unwritable_changes(before: &Json, after: &Json) -> Vec<String> {
    // A change is writable when it survives encode -> decode unchanged. Everything the codec does not map comes
    // back from decode() as it was in `before` (the controller's current state), so changes there are reported.
    let product = Product::G7Pro;
    let image = encode_profile(before, &default_profile_image(product));
    let round_trip = decode_profile(&encode_profile(after, &image), product).unwrap_or(Json::Null);
    let mut out = Vec::new();
    fn walk(b: &Json, a: &Json, r: &Json, at: &str, out: &mut Vec<String>) {
        if let Some(obj) = a.as_object() {
            for (k, v) in obj {
                // Slot bookkeeping from Nexus exports, not stored in the profile (Nexus' import replaces them).
                if at.is_empty() && (k == "ProfileId" || k == "ProfileIndex") {
                    continue;
                }
                let bk = b.as_object().and_then(|o| o.get(k)).unwrap_or(&Json::Null);
                let rk = r.as_object().and_then(|o| o.get(k)).unwrap_or(&Json::Null);
                walk(bk, v, rk, &format!("{at}/{k}"), out);
            }
            return;
        }
        if json_eq(a, b) || json_eq(a, r) {
            return; // unchanged, or changed and representable
        }
        out.push(if at.is_empty() { "/".into() } else { at.into() });
    }
    walk(before, after, &round_trip, "", &mut out);
    out
}

/// Human-readable summary of the fields `encode_profile()` writes (for help texts).
pub const WRITABLE_PATHS: &[&str] = &[
    "/BasicInfo/ProfileName",
    "/BasicInfo/motor/*",
    "/BasicInfo/audio/*",
    "/BasicInfo/extend/{reportRate,swapLS2DPad,dpadDiagonalLockEnable,stickResolution}",
    "/KeyProfiles/<button>/key/{mapKeys (one known target),toggleOnPress}",
    "/KeyProfiles/{L2,R2}/{deadzone,hairTrigger,curve}",
    "/Sticks/*/{rawEnabled,deadzone,curve}",
    "/Sticks/*/advanceMap/{axisRatio,mouseDpi,outputType,cross,reverseHorizontal,reverseVertical,wheelMapping}",
    "/Motion/*/{activateBehavior,triggerKey,orientation (Tilt: 0 or 1),deadzone,curve}",
    "/Motion/*/advanceMap/{axisRatio,mouseDpi,outputType,wheelMapping}",
    "/Motion/Aim/advanceMap/{reverseVertical,reverseHorizontal_Yaw}",
    "/Motion/Tilt/advanceMap/{reverseHorizontal,reverseVertical}",
];
