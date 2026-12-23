//! Profile model: the same JSON shape Nexus uses (REBUILD.md §6), so exports stay compatible.

use crate::devices::Product;
use crate::jsonx::{as_int, dump, iv, json_eq, Json, JsonExt};
use crate::names::{device_target_code, map_target_index, profile_keys};
use serde_json::json;

/// Profile slots on the controller. Slot 5 is the Shift layer.
pub const PROFILE_SLOTS: usize = 5;
pub const SHIFT_SLOT: usize = 5;

/// "Profile 1".."Profile 4", "Shift layer"
pub fn slot_name(slot: usize) -> String {
    if slot == SHIFT_SLOT {
        "Shift layer".into()
    } else {
        format!("Profile {slot}")
    }
}

fn deadzone(begin: i64, end: i64) -> Json {
    json!({"beginDeadzone": begin, "endDeadzone": end, "beginAntiDeadzone": 0, "endAntiDeadzone": 100})
}

fn curve() -> Json {
    json!({"type": 0, "curvature": 100,
           "points": [{"x": 25, "y": 25}, {"x": 50, "y": 50}, {"x": 75, "y": 75}]})
}

fn wheel_mapping() -> Json {
    json!({"outline": "", "up": "", "under": "", "left": "", "right": ""})
}

fn advance_map(output_type: i64) -> Json {
    // Nexus exports carry reverseHorizontal_Yaw for sticks and motion alike.
    json!({"outputType": output_type, "reverseHorizontal": false, "reverseVertical": false, "cross": 0,
           "axisRatio": 50, "mouseDpi": 50, "wheelMapping": wheel_mapping(), "reverseHorizontal_Yaw": false,
           "stickSensitivity": 0})
}

fn key(map_keys: &[&str]) -> Json {
    json!({"key": {"turbo": 0, "mapKeys": map_keys, "toggleOnPress": false}})
}

fn motion_side(begin_dz: i64) -> Json {
    json!({"outputTriggerRange": 0, "mappingType": 0, "orientation": 0, "triggerKey": "NC", "activateBehavior": 0,
           "deadzone": deadzone(begin_dz, 100), "curve": curve(), "advanceMap": advance_map(0)})
}

/// Default profile for a product, written from the defaults found in the Nexus UI.
pub fn default_profile(product: Product) -> Json {
    let mut extend = json!({"swapLS2DPad": false, "dpadDiagonalLockEnable": false, "xinputAbxyChange": false,
                            "switchAbxyChange": false,
                            "reportRate": if product == Product::G7SEPlus { 0 } else { 1 }});
    if product == Product::G7Pro {
        // Same fields and types as a Nexus G7 Pro export.
        *extend.at("autoSleep") = json!(0);
        *extend.at("sensorQuickMode") = json!(false);
        *extend.at("stickResolution") = json!(4);
        *extend.at("animationIndex") = json!(0);
    }
    let mut keys = json!({});
    for k in profile_keys() {
        let back = matches!(k.id, "FL1" | "FL2" | "FR1" | "FR2");
        *keys.at(k.id) = if back { key(&[k.id]) } else { key(&[]) };
    }
    for t in ["L2", "R2"] {
        let e = keys.at(t);
        *e.at("deadzone") = deadzone(5, 95);
        *e.at("hairTrigger") = json!({"enabled": false, "mode": 1, "beginRange": 10, "endRange": 90});
        *e.at("curve") = curve();
    }
    json!({
        "BasicInfo": {
            "ProfileName": "",
            "motor": {"leftMotor": 3, "rightMotor": 3, "ltMotor": 3, "rtMotor": 3,
                      "ltMotorForcibly": false, "ltMotorSync": false, "rtMotorForcibly": false, "rtMotorSync": false},
            "audio": {"audioEnable": true, "audioVolume": 50, "audioMixer": 50, "micMute": 0, "micSensitivity": 2},
            "extend": extend,
        },
        "KeyProfiles": keys,
        "Sticks": {
            "Left": {"rawEnabled": false, "deadzone": deadzone(10, 100), "curve": curve(), "advanceMap": advance_map(1)},
            "Right": {"rawEnabled": false, "deadzone": deadzone(10, 100), "curve": curve(), "advanceMap": advance_map(2)},
        },
        "Motion": {"Aim": motion_side(0), "Tilt": motion_side(5)},
        "TouchKeyProfiles": {},
    })
}

fn clamp_int(v: &mut Json, lo: i64, hi: i64, fallback: i64, what: &str, notes: &mut Vec<String>) -> i64 {
    let x = if v.is_number() { as_int(v).unwrap_or(fallback) } else if let Some(b) = v.as_bool() { b as i64 } else { fallback };
    let c = x.clamp(lo, hi);
    if !v.is_number() || c != x {
        let was = if v.is_null() { "missing".to_string() } else { dump(v) };
        notes.push(format!("{what}: {was} -> {c}"));
    }
    *v = json!(c);
    c
}

fn to_bool(v: &mut Json) -> bool {
    let b = match v {
        Json::Bool(b) => *b,
        Json::Number(_) => as_int(v).unwrap_or(0) != 0,
        _ => false,
    };
    *v = json!(b);
    b
}

fn normalize_deadzone(dz: &mut Json, what: &str, n: &mut Vec<String>) {
    let b = clamp_int(dz.at("beginDeadzone"), 0, 99, 0, &format!("{what}.beginDeadzone"), n);
    let e = clamp_int(dz.at("endDeadzone"), 1, 100, 100, &format!("{what}.endDeadzone"), n);
    if e <= b {
        *dz.at("endDeadzone") = json!(b + 1);
    }
    let ab = clamp_int(dz.at("beginAntiDeadzone"), 0, 99, 0, &format!("{what}.beginAntiDeadzone"), n);
    let ae = clamp_int(dz.at("endAntiDeadzone"), 1, 100, 100, &format!("{what}.endAntiDeadzone"), n);
    if ae <= ab {
        *dz.at("endAntiDeadzone") = json!(ab + 1);
    }
}

fn normalize_curve(c: &mut Json, what: &str, n: &mut Vec<String>) {
    clamp_int(c.at("type"), 0, 3, 0, &format!("{what}.type"), n);
    clamp_int(c.at("curvature"), 0, 100, 100, &format!("{what}.curvature"), n);
    let p = c.at("points");
    if p.as_array().map_or(true, |a| a.len() != 3) {
        *p = curve()["points"].clone();
        n.push(format!("{what}.points: reset (needs 3 middle points)"));
    }
    let mut last_x = 0;
    for i in 0..3 {
        let d = 25 * (i as i64 + 1);
        let pt = p.at_i(i);
        let x = clamp_int(pt.at("x"), 1, 99, d, &format!("{what}.points.x"), n);
        clamp_int(pt.at("y"), 0, 100, d, &format!("{what}.points.y"), n);
        if x <= last_x {
            *pt.at("x") = json!(99.min(last_x + 1));
        }
        last_x = iv(&pt["x"], 0);
    }
}

fn normalize_advance_map(a: &mut Json, max_output: i64, what: &str, n: &mut Vec<String>) {
    clamp_int(a.at("outputType"), 0, max_output, 0, &format!("{what}.outputType"), n);
    to_bool(a.at("reverseHorizontal"));
    to_bool(a.at("reverseVertical"));
    clamp_int(a.at("cross"), 0, 100, 0, &format!("{what}.cross"), n);
    clamp_int(a.at("axisRatio"), 0, 100, 50, &format!("{what}.axisRatio"), n);
    clamp_int(a.at("mouseDpi"), 0, 100, 50, &format!("{what}.mouseDpi"), n);
    if !a["wheelMapping"].is_object() {
        *a.at("wheelMapping") = wheel_mapping();
    }
}

/// Truncate to at most `max` bytes without splitting a UTF-8 sequence.
fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s[..cut].to_string()
}

/// Clamps every known field into its valid range and enforces the device rules
/// (name <= 32 UTF-8 bytes, one map target on the G7 Pro (3 elsewhere), force/sync exclusive, one motion mode
/// active). Returns human-readable notes about what was changed.
pub fn normalize_profile(p: &mut Json, product: Product) -> Vec<String> {
    let mut n = Vec::new();
    if !p.is_object() {
        *p = default_profile(product);
        n.push("profile was not an object, replaced with defaults".into());
        return n;
    }
    let def = default_profile(product);
    // Fill in anything missing from the defaults (keeps unknown extra fields untouched).
    if let (Some(d), Some(obj)) = (def.as_object(), p.as_object_mut()) {
        for (k, v) in d {
            if !obj.contains_key(k) {
                obj.insert(k.clone(), v.clone());
                n.push(format!("{k}: missing, defaults used"));
            }
        }
    }

    {
        let basic = p.at("BasicInfo");
        if !basic["ProfileName"].is_string() {
            *basic.at("ProfileName") = json!("");
        }
        let name = basic["ProfileName"].as_str().unwrap_or("").to_string();
        if name.len() > 32 {
            *basic.at("ProfileName") = json!(truncate_utf8(&name, 32));
            n.push("ProfileName: cut to 32 UTF-8 bytes".into());
        }
        let motor = basic.at("motor");
        for m in ["leftMotor", "rightMotor", "ltMotor", "rtMotor"] {
            clamp_int(motor.at(m), 0, 4, 3, &format!("motor.{m}"), &mut n);
        }
        for side in ["lt", "rt"] {
            let f = format!("{side}MotorForcibly");
            let s = format!("{side}MotorSync");
            let force = to_bool(motor.at(&f));
            let sync = to_bool(motor.at(&s));
            if force && sync {
                *motor.at(&s) = json!(false);
                n.push(format!("motor.{s}: cleared, force and sync are exclusive"));
            }
        }
        let ext = basic.at("extend");
        for b in ["swapLS2DPad", "dpadDiagonalLockEnable", "xinputAbxyChange", "switchAbxyChange"] {
            to_bool(ext.at(b));
        }
        clamp_int(ext.at("reportRate"), 0, 2, 1, "extend.reportRate", &mut n);
        if product == Product::G7Pro {
            clamp_int(ext.at("stickResolution"), 0, 4, 4, "extend.stickResolution", &mut n);
            to_bool(ext.at("sensorQuickMode")); // a boolean in Nexus exports
            clamp_int(ext.at("autoSleep"), 0, 255, 0, "extend.autoSleep", &mut n);
            clamp_int(ext.at("animationIndex"), 0, 255, 0, "extend.animationIndex", &mut n);
        }
    }

    {
        let keys = p.at("KeyProfiles");
        for k in profile_keys() {
            let entry = keys.at(k.id);
            if !entry.is_object() || !entry["key"].is_object() {
                *entry = def["KeyProfiles"][k.id].clone();
            }
            let kk = entry.at("key");
            clamp_int(kk.at("turbo"), 0, 255, 0, &format!("{}.turbo", k.id), &mut n);
            to_bool(kk.at("toggleOnPress"));
            let maps = kk.at("mapKeys");
            if !maps.is_array() {
                *maps = json!([]);
            }
            // The G7 Pro stores one target per button (capture 2026-11-21: Nexus never writes t2/t3); others allow 3.
            let max_targets = if product == Product::G7Pro { 1 } else { 3 };
            let mut clean = Vec::new();
            for m in maps.as_array().cloned().unwrap_or_default() {
                let ok = m.as_str().is_some_and(|s| !s.is_empty() && device_target_code(s).is_some());
                if ok && clean.len() < max_targets {
                    clean.push(m);
                } else {
                    n.push(format!("{}.mapKeys: dropped {}", k.id, dump(&m)));
                }
            }
            // With turbo on, a button without a target sends nothing at all (hardware, 2026-12-23), so it gets itself.
            let special = as_int(&entry["key"]["turbo"]) != Some(0) || entry["key"]["toggleOnPress"] == true;
            if clean.is_empty() && special {
                clean.push(json!(k.id));
            }
            *entry.at("key").at("mapKeys") = Json::Array(clean);
        }
        for t in ["L2", "R2"] {
            let e = keys.at(t);
            normalize_deadzone(e.at("deadzone"), &format!("{t}.deadzone"), &mut n);
            normalize_curve(e.at("curve"), &format!("{t}.curve"), &mut n);
            let h = e.at("hairTrigger");
            to_bool(h.at("enabled"));
            clamp_int(h.at("mode"), 1, 2, 1, &format!("{t}.hairTrigger.mode"), &mut n);
            let b = clamp_int(h.at("beginRange"), 1, 99, 10, &format!("{t}.hairTrigger.beginRange"), &mut n);
            let en = clamp_int(h.at("endRange"), 2, 100, 90, &format!("{t}.hairTrigger.endRange"), &mut n);
            if en <= b {
                *h.at("endRange") = json!(b + 1);
            }
        }
    }
    for s in ["Left", "Right"] {
        let st = p.at("Sticks").at(s);
        to_bool(st.at("rawEnabled"));
        normalize_deadzone(st.at("deadzone"), &format!("Sticks.{s}.deadzone"), &mut n);
        normalize_curve(st.at("curve"), &format!("Sticks.{s}.curve"), &mut n);
        normalize_advance_map(st.at("advanceMap"), 4, &format!("Sticks.{s}.advanceMap"), &mut n);
    }
    let mut active = 0;
    for s in ["Aim", "Tilt"] {
        let m = p.at("Motion").at(s);
        let w = format!("Motion.{s}");
        clamp_int(m.at("mappingType"), 0, 1, 0, &format!("{w}.mappingType"), &mut n);
        clamp_int(m.at("orientation"), 0, 2, 0, &format!("{w}.orientation"), &mut n);
        let act = clamp_int(m.at("activateBehavior"), 0, 3, 0, &format!("{w}.activateBehavior"), &mut n);
        clamp_int(m.at("outputTriggerRange"), 0, 100, 0, &format!("{w}.outputTriggerRange"), &mut n);
        if !m["triggerKey"].as_str().is_some_and(|k| map_target_index(k).is_some()) {
            *m.at("triggerKey") = json!("NC");
        }
        normalize_deadzone(m.at("deadzone"), &format!("{w}.deadzone"), &mut n);
        normalize_curve(m.at("curve"), &format!("{w}.curve"), &mut n);
        normalize_advance_map(m.at("advanceMap"), 4, &format!("{w}.advanceMap"), &mut n);
        to_bool(m.at("advanceMap").at("reverseHorizontal_Yaw"));
        to_bool(m.at("advanceMap").at("reverseVertical"));
        if act > 0 {
            active += 1;
            if active > 1 {
                *m.at("activateBehavior") = json!(0);
                n.push(format!("{w}: turned off, only one motion mode can be active"));
            }
        }
    }
    if product == Product::G7Pro {
        drop_unstored(p, &def, &mut n);
    }
    n
}

/// Fields of Nexus' JSON that the G7 Pro has no memory for (its parser never sets them). Imports from other
/// controllers can carry them; they go back to the default, so they never look like a change waiting to be written.
const NOT_STORED: &[&[&str]] = &[
    &["BasicInfo", "extend", "autoSleep"],
    &["BasicInfo", "extend", "animationIndex"],
    &["Motion", "Aim", "mappingType"],
    &["Motion", "Tilt", "mappingType"],
    &["Motion", "Aim", "outputTriggerRange"],
    &["Motion", "Tilt", "outputTriggerRange"],
    &["Motion", "Aim", "advanceMap", "stickSensitivity"],
    &["Motion", "Tilt", "advanceMap", "stickSensitivity"],
    &["Sticks", "Left", "advanceMap", "stickSensitivity"],
    &["Sticks", "Right", "advanceMap", "stickSensitivity"],
    &["Sticks", "Left", "advanceMap", "reverseHorizontal_Yaw"],
    &["Sticks", "Right", "advanceMap", "reverseHorizontal_Yaw"],
];

fn drop_unstored(p: &mut Json, def: &Json, n: &mut Vec<String>) {
    for path in NOT_STORED {
        let want = path.iter().fold(def, |v, k| &v[*k]);
        let v = path.iter().fold(&mut *p, |v, k| v.at(k));
        if !v.is_null() && !json_eq(v, want) {
            n.push(format!("{}: ignored, the G7 Pro does not store it", path.join(".")));
        }
        *v = want.clone();
    }
}

/// Accepts a bare profile or Nexus' export wrapper ({"ExportType":..,"Profile":{..}}).
pub fn import_profile(text: &str) -> Result<Json, String> {
    let mut j: Json = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if j.get("Profile").is_some_and(|p| p.is_object()) {
        j = j["Profile"].take();
    }
    if !j.is_object() || j.get("KeyProfiles").is_none() {
        return Err("not a GameSir profile (no KeyProfiles)".into());
    }
    Ok(j)
}

pub fn export_profile(profile: &Json) -> String {
    dump(profile)
}
