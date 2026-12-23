//! Offline tests: framing, codecs, simulator, read-only guard. No hardware needed.

use bulwark_core::codec::*;
use bulwark_core::devices::{is_dongle, Product};
use bulwark_core::dongle::*;
use bulwark_core::gip::{self, Acknowledger, Frame, Sequencer};
use bulwark_core::hex::from_hex;
use bulwark_core::hostkeys::{HostKeys, RECORDS};
use bulwark_core::jsonx::{dump, json_eq, Json, JsonExt};
use bulwark_core::light::*;
use bulwark_core::names::{device_target_code, device_target_id};
use bulwark_core::profile::*;
use bulwark_core::protocol::*;
use bulwark_core::controller::plan_blocks;
use bulwark_core::{open_simulated_controller, Error};
use serde_json::json;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn golden_path(name: &str) -> String {
    format!("{}/../../tests/golden/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// tests/golden/<name>.hex holds the expected bytes as hex text ('#' starts a comment).
fn golden(name: &str) -> Vec<u8> {
    let text = std::fs::read_to_string(golden_path(&format!("{name}.hex"))).expect("golden file");
    let all: String = text.lines().map(|l| l.split('#').next().unwrap_or("").to_string() + " ").collect();
    from_hex(&all).expect("golden hex")
}

fn golden_json(name: &str) -> Json {
    serde_json::from_str(&std::fs::read_to_string(golden_path(name)).unwrap()).unwrap()
}

fn assert_json(a: &Json, b: &Json) {
    assert!(json_eq(a, b), "JSON differs:\n{}\n{}", dump(a), dump(b));
}

#[test]
fn varint() {
    for v in [0u32, 1, 0x3C, 0x7F, 0x80, 0x3FFF, 0x12345] {
        let e = gip::encode_varint(v);
        assert_eq!(gip::decode_varint(&e), Some((v, e.len())));
    }
    assert_eq!(gip::encode_varint(0x80), vec![0x80, 0x01]);
}

#[test]
fn frames() {
    let f = Frame::new(gip::VENDOR, 0x00, 1, vec![cmd::READ_PROFILE_INDEX]);
    assert_eq!(gip::encode(&f), golden("read_profile_index"));
    let d = gip::decode(&golden("read_profile_index")).unwrap();
    assert!(d.id == 0x0F && d.sequence == 1 && d.payload == f.payload);

    let r = Frame::new(gip::RUMBLE, 0x00, 7, build_rumble(10, 20, 128, 64, 500));
    assert_eq!(gip::encode(&r), golden("rumble"));

    let inp = Frame::new(gip::STATUS, gip::OPT_ACK | gip::OPT_INTERNAL, 9, vec![1, 2, 3, 4]);
    let ack = Acknowledger::default().answer(&inp).unwrap();
    assert!(ack.id == gip::ACKNOWLEDGE && ack.sequence == 9 && ack.payload.len() == 9);
    assert!(ack.payload[1] == gip::STATUS && ack.payload[3] == 4);

    assert_eq!(gip::encode(&gip::make_power(gip::POWER_ON, 1)), vec![0x05, 0x20, 0x01, 0x01, 0x00]);

    // The start of the controller's metadata (hardware, 2026-12-23): 260 bytes in chunks of 58. The first chunk asks
    // for an acknowledgement, the last one gets one all the same (like xone does), the end marker does not.
    let chunk = |options: u8, len: u8, at: [u8; 2]| {
        let mut b = vec![gip::IDENTIFY, options, 1, len, at[0], at[1]];
        b.resize(6 + len as usize, 0x55);
        gip::decode(&b).unwrap()
    };
    let mut acks = Acknowledger::default();
    let first = chunk(0xF0, 58, [0x84, 0x02]);
    assert!(first.chunk == Some(260) && first.payload.len() == 58);
    assert_eq!(acks.answer(&first).unwrap().payload, [0, 4, 0x20, 58, 0, 0, 0, 202, 0]);
    assert!(acks.answer(&chunk(0xA0, 58, [0xBA, 0x00])).is_none());
    let last = chunk(0xA0, 28, [0xE8, 0x01]);
    assert_eq!(last.chunk, Some(232));
    assert_eq!(acks.answer(&last).unwrap().payload, [0, 4, 0x20, 4, 1, 0, 0, 0, 0]);
    assert!(acks.answer(&chunk(0xA0, 0, [0x84, 0x02])).is_none());
    assert!(gip::decode(&golden("read_profile_index")[..3]).is_none());

    let mut s = Sequencer::default();
    assert!(s.next(false) == 1 && s.next(false) == 2 && s.next(true) == 1);
    for _ in 0..300 {
        assert_ne!(s.next(false), 0);
    }
}

#[test]
fn builders() {
    assert_eq!(build_read_range(region::LIGHT, 0x01F7, 1), golden("read_01f7"));
    // Writes are zero padded to the full 60-byte payload, as Nexus sends them.
    let w = build_write_range(3, 0x0137, &[0xAA, 0x55]);
    assert_eq!((w.len(), &w[..7], w[7..].iter().all(|b| *b == 0)), (60, &[0x03, 0x03, 0x01, 0x37, 0x02, 0xAA, 0x55][..], true));
    assert_eq!(from_hex("0x0F, 0x01 0b"), Some(vec![0x0F, 0x01, 0x0B]));
    assert!(from_hex("zz").is_none());
    let knock: Vec<u8> = knock_reports().concat();
    assert_eq!(knock, golden("knock"));
    let mut inp = vec![0u8; 14];
    inp[0] = 0x10; // A
    inp[6] = 0xFF;
    inp[7] = 0x7F; // LX = 32767
    let mut st = InputState::default();
    assert!(parse_input_report(&inp, &mut st) && st.buttons == 0x10 && st.lx == 32767);
}

/// Requests and replies recorded from the real controller.
#[test]
fn captured_frames() {
    let f = Frame::new(gip::VENDOR, 0x00, 3, build_read_range(region::profile(1), 0, CHUNK as u8));
    assert_eq!(gip::encode(&f), golden("read_profile1_0000"));
    let fv = gip::decode(&golden("reply_version")).unwrap();
    assert!(fv.id == gip::VENDOR_REPLY && fv.payload.len() == REPLY_PAYLOAD);
    assert_eq!(parse_version_reply(&fv.payload), "0251");
    let fr = gip::decode(&golden("reply_read_profile1_0000")).unwrap();
    let rr = parse_range_reply(&fr.payload).unwrap();
    assert!(rr.region == 1 && rr.addr == 0 && rr.data.len() == CHUNK);
    assert!(rr.data[0x20] == 0x4B && rr.data[0x23] == 0x4B); // motors at level 3
}

#[test]
fn profile() {
    let mut p = default_profile(Product::G7Pro);
    assert!(normalize_profile(&mut p, Product::G7Pro).is_empty());
    assert_eq!(p["BasicInfo"]["extend"]["stickResolution"], json!(4));
    assert_eq!(p["KeyProfiles"]["FL1"]["key"]["mapKeys"][0], json!("FL1"));

    let mut bad = p.clone();
    *bad.at("BasicInfo").at("motor").at("leftMotor") = json!(9);
    *bad.at("BasicInfo").at("ProfileName") = json!("x".repeat(40));
    *bad.at("BasicInfo").at("motor").at("ltMotorForcibly") = json!(true);
    *bad.at("BasicInfo").at("motor").at("ltMotorSync") = json!(true);
    *bad.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!(["CIR", "SQU", "TRI", "CRO", "BOGUS"]);
    *bad.at("Motion").at("Aim").at("activateBehavior") = json!(1);
    *bad.at("Motion").at("Tilt").at("activateBehavior") = json!(2);
    // Turbo needs a target.
    let mut turbo = p.clone();
    for id in ["SQU", "FL1"] {
        *turbo.at("KeyProfiles").at(id).at("key").at("turbo") = json!(10);
    }
    assert!(normalize_profile(&mut turbo, Product::G7Pro).is_empty());
    let map = |id: &str| turbo["KeyProfiles"][id]["key"]["mapKeys"].clone();
    assert_eq!((map("SQU"), map("FL1"), map("TRI")), (json!(["SQU"]), json!(["FL1"]), json!([])));

    let notes = normalize_profile(&mut bad, Product::G7Pro);
    assert!(!notes.is_empty());
    assert_eq!(bad["BasicInfo"]["motor"]["leftMotor"], json!(4));
    assert_eq!(bad["BasicInfo"]["ProfileName"].as_str().unwrap().len(), 32);
    assert_eq!(bad["BasicInfo"]["motor"]["ltMotorSync"], json!(false));
    assert_eq!(bad["KeyProfiles"]["CRO"]["key"]["mapKeys"].as_array().unwrap().len(), 1); // one target on the G7 Pro
    assert_eq!(bad["Motion"]["Tilt"]["activateBehavior"], json!(0));

    let wrapped = format!(r#"{{"ExportType":"x","Profile":{}}}"#, dump(&p));
    assert_json(&import_profile(&wrapped).unwrap(), &p);
    assert!(import_profile("{}").is_err());
}

#[test]
fn codec() {
    // The factory image decodes to the Nexus defaults (motors 3, trigger dead zones 5..95, sticks 10..100).
    let factory = golden("profile_factory");
    assert_eq!(factory.len(), PROFILE_BYTES);
    assert_eq!(default_profile_image(Product::G7Pro), factory);
    let p = decode_profile(&factory, Product::G7Pro).unwrap();
    assert_json(&p, &default_profile(Product::G7Pro));

    // Nexus' own profile 3 (export JSON + the bytes Nexus wrote): encoding the JSON onto the factory image gives
    // Nexus' bytes, except the turbo value of the 22 button/trigger records (0x0A factory, 00 Nexus; turbo is off).
    let nexus_json = golden_json("profile3_nexus.json");
    let nexus_image = golden("profile3_nexus");
    let ours = encode_profile(&nexus_json, &factory);
    let differ: Vec<usize> = (0..PROFILE_BYTES).filter(|i| ours[*i] != nexus_image[*i]).collect();
    let mut turbo: Vec<usize> = (0..20).map(|i| 0x041 + 7 * i).collect();
    turbo.extend([0x0CD, 0x0E9]);
    assert_eq!(differ, turbo);
    assert!(turbo.iter().all(|o| ours[*o] == 0x0A && nexus_image[*o] == 0x00));
    // The gyro-orientation bytes (0x19E, 0x1C0) come out as Nexus writes them (02 = yaw).
    assert!(ours[0x19E] == 2 && ours[0x1C0] == 2);

    // A real image survives decode -> encode unchanged, and decodes to Nexus' JSON on every mapped field.
    let from_image = decode_profile(&nexus_image, Product::G7Pro).unwrap();
    assert_eq!(encode_profile(&from_image, &nexus_image), nexus_image);
    assert_eq!(from_image["Motion"]["Tilt"]["triggerKey"], json!("Sta"));
    assert_json(&from_image["Motion"]["Tilt"]["curve"], &nexus_json["Motion"]["Tilt"]["curve"]);
    assert_eq!(from_image["Sticks"]["Left"]["advanceMap"]["wheelMapping"]["up"], json!("NC"));
    assert_eq!(from_image["KeyProfiles"]["FL2"]["key"]["mapKeys"], json!(["FL2"]));
    // Codes found on hardware: L2/R2 and the stick directions.
    assert_eq!(device_target_code("L2"), Some(19));
    assert_eq!(device_target_code("R2"), Some(20));
    assert_eq!(device_target_code("LSUp"), Some(21));
    assert_eq!(device_target_code("RSRight"), Some(28));
    assert_eq!(device_target_id(23), Some("LSLeft"));
    let mut ls_up = from_image.clone();
    *ls_up.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!(["LSUp"]);
    let e = encode_profile(&ls_up, &nexus_image);
    assert!(e[0x07A] == 1 && e[0x07B] == 21);

    // Name, motors and button mappings land on the captured offsets.
    let mut q = p.clone();
    *q.at("BasicInfo").at("ProfileName") = json!("Profile 2");
    *q.at("BasicInfo").at("motor").at("leftMotor") = json!(4); // 0x64, as Nexus wrote
    *q.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!(["CIR"]); // A -> B: 01 0A, as Nexus wrote
    let out = encode_profile(&q, &factory);
    assert!(&out[..9] == b"Profile 2" && out[9] == 0);
    assert!(out[0x020] == 0x64 && out[0x07A] == 0x01 && out[0x07B] == 0x0A);
    *q.at("BasicInfo").at("ProfileName") = json!("n".repeat(40)); // the name field is 32 bytes
    let out = encode_profile(&q, &factory);
    assert!(out[31] == b'n' && out[32] == 0x64);

    // Writable: dead zones (with their curve table), the A/B swap. Not writable: fields without a byte.
    let mut r = p.clone();
    *r.at("Sticks").at("Left").at("deadzone").at("beginDeadzone") = json!(28);
    *r.at("BasicInfo").at("extend").at("xinputAbxyChange") = json!(true);
    *r.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!(["KB_A"]);
    *r.at("KeyProfiles").at("L2").at("hairTrigger").at("enabled") = json!(true);
    assert!(unwritable_changes(&p, &r).is_empty());
    let mut no_byte = r.clone();
    *no_byte.at("BasicInfo").at("extend").at("autoSleep") = json!(99);
    assert_eq!(unwritable_changes(&p, &no_byte), vec!["/BasicInfo/extend/autoSleep".to_string()]);
    let notes = normalize_profile(&mut no_byte, Product::G7Pro); // an import must not get stuck on it
    assert!(notes.iter().any(|n| n.contains("autoSleep")) && unwritable_changes(&p, &no_byte).is_empty());
    let dz = encode_profile(&r, &factory);
    assert!(dz[0x02E] == 1 && dz[0x02F] == 0);
    assert!(dz[0x13F] == 28 && dz[0x148] == 0x00 && dz[0x14A] == 0x4E); // x = 255 (p - 28) / 72, clamped at 0

    // Capture 2026-11-21: key codes, trigger vibration, hair trigger and report rate.
    assert_eq!(device_target_code("KB_A"), Some(0x5C));
    assert_eq!(device_target_code("KB_ESC"), Some(0x32));
    assert_eq!(device_target_code("KB_SPACE"), Some(0x77));
    assert_eq!(device_target_code("KB_LCTRL"), Some(0x74));
    assert_eq!(device_target_code("KB_F1"), Some(0x33));
    assert_eq!(device_target_code("KB_NUM_MIC_MUTE"), Some(0x9C));
    assert_eq!(device_target_code("MS_LEFT_CLICK"), Some(0xC8));
    assert_eq!(device_target_code("MS_WHEEL_UP"), Some(0xCD));
    assert_eq!(device_target_id(0x5C), Some("KB_A"));
    let mut t = p.clone();
    *t.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!(["KB_SPACE"]);
    *t.at("BasicInfo").at("motor").at("ltMotorSync") = json!(true);
    *t.at("BasicInfo").at("motor").at("rtMotorForcibly") = json!(true);
    *t.at("KeyProfiles").at("L2").at("hairTrigger").at("enabled") = json!(true);
    *t.at("BasicInfo").at("extend").at("reportRate") = json!(2);
    let ti = encode_profile(&t, &factory);
    assert!(ti[0x07A] == 0x01 && ti[0x07B] == 0x77);
    assert!(ti[0x024] == 0x02 && ti[0x025] == 0x01 && ti[0x0D8] == 0x81 && ti[0x030] == 0x02);
    let tb = decode_profile(&ti, Product::G7Pro).unwrap();
    assert_eq!(tb["KeyProfiles"]["CRO"]["key"]["mapKeys"], json!(["KB_SPACE"]));
    assert_eq!(tb["BasicInfo"]["motor"]["ltMotorSync"], json!(true));
    assert_eq!(tb["KeyProfiles"]["L2"]["hairTrigger"]["enabled"], json!(true));
    assert_eq!(tb["BasicInfo"]["extend"]["reportRate"], json!(2));
    assert!(unwritable_changes(&p, &t).is_empty());
    let mut tg = p.clone();
    *tg.at("KeyProfiles").at("FL1").at("key").at("toggleOnPress") = json!(true); // byte 6 of the record (0x0B6)
    assert_eq!(encode_profile(&tg, &factory)[0x0B6], 0x01);
    assert!(unwritable_changes(&p, &tg).is_empty());
}

/// Changes one JSON value of the factory profile and returns the bytes that change, as (offset, value).
fn effect_of(edit: impl Fn(&mut Json)) -> Vec<(usize, u8)> {
    let base = golden("profile3_nexus");
    let p = decode_profile(&base, Product::G7Pro).unwrap();
    let mut q = p.clone();
    edit(&mut q);
    assert!(unwritable_changes(&p, &q).is_empty());
    let out = encode_profile(&q, &base);
    assert_json(&decode_profile(&out, Product::G7Pro).unwrap(), &q);
    (0..PROFILE_BYTES).filter(|i| out[*i] != base[*i]).map(|i| (i, out[i])).collect()
}

#[test]
fn codec_vendor_layout() {
    // Key records, 7 bytes from 0x040: [turbo on][turbo value][mapped][t1][t2][t3][toggle]
    let key = |b: &'static str, k: &'static str, v: Json| {
        effect_of(move |p| *p.at("KeyProfiles").at(b).at("key").at(k) = v.clone())
    };
    assert_eq!(key("Up", "turbo", json!(12)), vec![(0x040, 1), (0x041, 12)]);
    let three = key("CRO", "mapKeys", json!(["CIR", "SQU", "TRI"]));
    assert_eq!(three, vec![(0x07A, 1), (0x07B, 10), (0x07C, 11), (0x07D, 12)]); // 01 is a flag, not the count
    assert_eq!(key("FR2", "toggleOnPress", json!(true)), vec![(0x0CB, 1)]);
    // L2 / R2 can be remapped like any button, inside their 28-byte blocks.
    assert_eq!(key("L2", "mapKeys", json!(["CRO"]))[..], [(0x0D3, 1), (0x0D4, 9)][..]);
    assert_eq!(key("R2", "turbo", json!(7)), vec![(0x0E8, 1), (0x0E9, 7)]);
    assert_eq!(key("R2", "toggleOnPress", json!(true)), vec![(0x0F3, 1)]);

    // BasicInfo.extend flags
    for (name, at) in [("dpadDiagonalLockEnable", 0x02D), ("xinputAbxyChange", 0x02E), ("switchAbxyChange", 0x02F)] {
        let on = move |p: &mut Json| *p.at("BasicInfo").at("extend").at(name) = json!(true);
        assert_eq!(effect_of(on), vec![(at, 1)], "{name}");
    }

    // Direction targets: up, under, left, right, outline, after the overlap byte.
    let wheel = |s: &'static str, side: &'static str| {
        effect_of(move |p| {
            let a = p.at(s).at(side).at("advanceMap");
            for (dir, target) in [("up", "Up"), ("under", "Under"), ("left", "Left"), ("right", "Right"), ("outline", "L3")] {
                *a.at("wheelMapping").at(dir) = json!(target);
            }
            *a.at("cross") = json!(33);
        })
    };
    for (s, side, at) in [("Sticks", "Left", 0x156), ("Sticks", "Right", 0x176), ("Motion", "Aim", 0x1B8), ("Motion", "Tilt", 0x1DA)] {
        assert_eq!(wheel(s, side), vec![(at, 33), (at + 1, 1), (at + 2, 2), (at + 3, 3), (at + 4, 4), (at + 5, 7)], "{s} {side}");
    }
    // All three gyro inversions on both sides
    for (side, at) in [("Aim", 0x1B2), ("Tilt", 0x1D4)] {
        for (i, k) in ["reverseHorizontal", "reverseVertical", "reverseHorizontal_Yaw"].iter().enumerate() {
            let on = move |p: &mut Json| *p.at("Motion").at(side).at("advanceMap").at(k) = json!(true);
            assert_eq!(effect_of(on), vec![(at + i, 1)], "{side} {k}");
        }
    }
}

#[test]
fn light() {
    let mut image = vec![0u8; LIGHT_BYTES];
    // Every byte that has a meaning gets its own value; the five reserved ones at the end stay 0.
    for (i, b) in image[..0x1FA].iter_mut().enumerate() {
        *b = (i * 7 % 251) as u8;
    }
    for (at, v) in [(0, 2), (0x1F1, 1), (0x1F6, 1), (0x1F7, 10), (0x1F8, 0), (0x1F9, 25)] {
        image[at] = v;
    }
    for e in 0..EFFECTS {
        image[1 + 124 * e + 2] = 5 + e as u8; // 20 - speed
        image[1 + 124 * e + 3] = 60 + e as u8; // brightness
    }
    let j = decode_light(&image).unwrap();
    assert_eq!((&j["active"], &j["effects"][1]["speed"]), (&json!(2), &json!(14)));
    assert_eq!(j["effects"][0]["frames"].as_array().unwrap().len(), 8);
    assert_eq!(encode_light(&j, &vec![0; LIGHT_BYTES]).unwrap(), image); // nothing is lost
    assert_eq!(encode_light(&json!({}), &image).unwrap(), image); // missing fields keep their bytes
    let red = json!({"effects": [{"frames": [["#FF0000", "#00FF00", "#0000FF", "#010203", "#000000"]]}]});
    let out = encode_light(&red, &image).unwrap();
    assert_eq!(&out[5..20], &[255, 0, 0, 0, 255, 0, 0, 0, 255, 1, 2, 3, 0, 0, 0]);
    assert!(encode_light(&json!({"effects": [{"brightness": 101}]}), &image).is_err());
    assert!(encode_light(&json!({"led": {"color": "red"}}), &image).is_err());
    let d = Dock::read(&image).unwrap();
    assert_eq!(d, Dock { auto_on_off: true, sleep_minutes: 10, led: false, brightness: 25 });

    // The light around the Xbox button is the active effect, here the third.
    let (from, to) = (1 + 124 * 2, 1 + 124 * 3);
    let mut out = image.clone();
    let red = Lamp { effect: LampEffect::Breathe, color: [255, 0, 0], speed: 18 };
    red.write(&mut out);
    assert_eq!(Lamp::read(&out), Some(red));
    assert_eq!((out[from], out[from + 1], out[from + 2], out[from + 3]), (2, image[from + 1], 2, image[from + 3]));
    assert_eq!((&out[from + 16..from + 19], out[from + 19..to].iter().max()), (&[255, 0, 0][..], Some(&0)));
    assert_eq!((&out[..from], &out[to..]), (&image[..from], &image[to..]));
    for effect in [LampEffect::Off, LampEffect::Cycle, LampEffect::Steady, LampEffect::Breathe] {
        Lamp { effect, speed: 7, ..red }.write(&mut out);
        let now = Lamp::read(&out).unwrap();
        assert_eq!((now.effect, now.speed), (effect, 7));
        assert_eq!(now.color == red.color, effect != LampEffect::Off);
    }
}

#[test]
fn stream() {
    // A captured report: pad lying flat, on the cable, nothing pressed but L4 and Share.
    let mut r = vec![0u8; REPLY_PAYLOAD];
    r[..10].copy_from_slice(&[0xE0, 0x80, 0x7F, 0x80, 0x80, 0x2F, 0x00, 0x02, 0x00, 0xFE]);
    r[13..15].copy_from_slice(&(-164i16).to_le_bytes());
    r[23..25].copy_from_slice(&8192i16.to_le_bytes());
    (r[26], r[27], r[28], r[29]) = (1, 0x0C, 1, 87);
    r[31..34].copy_from_slice(&[0, 0xFF, 0xFF]);
    (r[43], r[47]) = (0xC7, 0x80);
    (r[51], r[53], r[55]) = (0x2F, 0x0A, 9);
    let s = parse_stream_report(&r).unwrap();
    assert_eq!((s.battery, s.charging, s.calibration_passed), (87, true, CALIBRATE_TRIGGERS));
    assert_eq!(s.gyro[0] as f64 / GYRO_LSB_PER_DPS, -10.0);
    assert_eq!(s.accel[2] as f64 / ACCEL_LSB_PER_G, 1.0);
    assert_eq!((s.raw_sticks[0], s.triggers[1], s.leds[0]), (0x80C7, 0xFE, [0, 255, 255]));
    assert!(s.extra.l4 && s.extra.share && !s.extra.m);
    assert_eq!(s.pressed(true), vec!["A", "Share", "L4"]);
    assert_eq!(s.pressed(false), vec!["A", "Share"]);
    assert!(parse_stream_report(&r[..40]).is_none());
}

#[test]
fn usb_mode() {
    let m = UsbModeStatus { running: 4, stored: 8, forced: true, after_session: 8, xinput_type: 8 };
    assert_eq!(parse_usb_mode_reply(&[0x22, 4, 8, 1, 8, 8, 0]), Some((0, m))); // captured 2026-12-23
    assert_eq!(parse_usb_mode_reply(&[0x24, 1, 4, 8, 1, 8, 8]), Some((1, m)));
    assert_eq!(parse_usb_mode_reply(&[0x06, 1]), None);
}

#[test]
fn blocks() {
    let base = vec![0u8; PROFILE_BYTES];
    assert!(plan_blocks(&base, &base).is_empty());
    let mut now = base.clone();
    for i in [3, 57, 58, 200] {
        now[i] = 1;
    }
    assert_eq!(plan_blocks(&base, &now), vec![3..58, 58..59, 200..201]);
    let all = plan_blocks(&base, &vec![1; PROFILE_BYTES]);
    assert_eq!((all.len(), all.iter().all(|b| b.len() <= CHUNK)), (9, true));
}

#[test]
fn large_and_interrupted_changes() {
    let mut ctl = open_simulated_controller(false, 0x109B, false);
    let mut p = ctl.read_profile(4, None).unwrap();
    *p.at("BasicInfo").at("ProfileName") = json!("All of it");
    *p.at("Motion").at("Tilt").at("activateBehavior") = json!(1);
    let mut seen = Vec::new();
    ctl.write_profile(4, &p, Some(&mut |i, n| seen.push((i, n)))).unwrap();
    let blocks = seen.len();
    assert!(blocks > 1 && seen == (1..=blocks).map(|i| (i, blocks)).collect::<Vec<_>>(), "{seen:?}");
    assert_json(&ctl.read_profile(4, None).unwrap(), &p);
    ctl.switch_profile(5).unwrap(); // the Shift layer
    assert_eq!(ctl.sim().unwrap().sessions(), 1);

    // Interrupted: the error says how far it got, and writing the same profile again finishes it.
    let mut q = p.clone();
    *q.at("BasicInfo").at("ProfileName") = json!("Halfway");
    *q.at("Sticks").at("Right").at("deadzone").at("endDeadzone") = json!(90);
    *q.at("Motion").at("Aim").at("activateBehavior") = json!(0);
    *q.at("Motion").at("Aim").at("deadzone").at("beginDeadzone") = json!(20);
    ctl.sim_mut().unwrap().unplug_after(Some(1));
    let e = ctl.write_profile(4, &q, None).unwrap_err().to_string();
    assert!(e.contains("1 of 3 blocks are written"), "{e}");
    ctl.sim_mut().unwrap().unplug_after(None);
    ctl.write_profile(4, &q, None).unwrap();
    assert_json(&ctl.read_profile(4, None).unwrap(), &q);

    // A lost answer: the change went through, so it is not sent again.
    let sent = ctl.sim().unwrap().write_log().len();
    ctl.sim_mut().unwrap().lose_next_answer();
    let mut r = q.clone();
    *r.at("BasicInfo").at("ProfileName") = json!("Once");
    ctl.write_profile(4, &r, None).unwrap();
    assert_eq!(ctl.sim().unwrap().write_log().len(), sent + 1);
}

#[test]
fn stuck_controller() {
    // It answers one change, does the second silently and is busy from then on: Bulwark restarts it and goes on.
    let mut ctl = open_simulated_controller(false, 0x109B, false);
    let mut p = ctl.read_profile(4, None).unwrap();
    *p.at("BasicInfo").at("ProfileName") = json!("Stuck");
    *p.at("Motion").at("Tilt").at("activateBehavior") = json!(1);
    ctl.sim_mut().unwrap().set_stuck();
    ctl.write_profile(4, &p, None).unwrap();
    assert_eq!(ctl.sessions_renewed(), 1);
    assert_json(&ctl.read_profile(4, None).unwrap(), &p);

    ctl.sim_mut().unwrap().set_stuck();
    ctl.switch_profile(2).unwrap();
    ctl.switch_profile(3).unwrap();
    assert_eq!((ctl.sessions_renewed(), ctl.read_profile_index().unwrap()), (2, Some(3)));
}

#[test]
fn calibration() {
    let mut ctl = open_simulated_controller(false, 0x109B, false);
    ctl.start_stream().unwrap();
    ctl.calibrate_start(CALIBRATE_TRIGGERS).unwrap();
    let passed = Arc::new(AtomicU8::new(0));
    let p2 = passed.clone();
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        if let Some(s) = parse_stream_report(&f.payload) {
            p2.store(s.calibration_passed, Ordering::Relaxed);
        }
    })));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while passed.load(Ordering::Relaxed) != CALIBRATE_TRIGGERS && std::time::Instant::now() < end {
        ctl.pump(5).unwrap();
    }
    assert_eq!(passed.load(Ordering::Relaxed), CALIBRATE_TRIGGERS);
    ctl.calibrate_cancel().unwrap();
    assert_eq!(ctl.sim().unwrap().calibrations(), 0);
    ctl.calibrate_start(CALIBRATE_MOTION).unwrap();
    ctl.calibrate_finish().unwrap();
    assert_eq!(ctl.sim().unwrap().calibrations(), 1);
}

#[test]
fn simulator() {
    let mut ctl = open_simulated_controller(false, 0x109B, false);
    assert_eq!(ctl.info().product, Product::G7Pro);
    assert_eq!(ctl.info().identity.pid, 0x109B);
    assert_eq!(ctl.read_version().unwrap(), "0255");
    assert_eq!(ctl.read_profile_index().unwrap(), Some(1));
    ctl.switch_profile(3).unwrap();
    assert_eq!(ctl.read_profile_index().unwrap(), Some(3));
    assert!(matches!(ctl.switch_profile(6), Err(Error::Transport(_))));
    assert_eq!(ctl.read_usb_mode().unwrap().unwrap().stored, 8);
    assert!(ctl.set_usb_mode(8, 0).unwrap_err().is_refused());
    let mut lights = ctl.read_lights().unwrap();
    assert!(!lights.dock.auto_on_off && lights.dock.brightness == 25);
    lights.dock.auto_on_off = true;
    ctl.write_lights(lights).unwrap();
    assert_eq!(ctl.read_lights().unwrap(), lights);
    assert_eq!(ctl.read_range(region::LIGHT, 0x1F6, 4, None).unwrap(), vec![1, 10, 1, 25]);
    assert_eq!(ctl.read_light(None).unwrap().len(), LIGHT_BYTES);

    let p = ctl.read_profile(2, None).unwrap();
    assert_json(&p, &default_profile(Product::G7Pro));
    let mut changed = p.clone();
    *changed.at("BasicInfo").at("motor").at("leftMotor") = json!(0);
    *changed.at("BasicInfo").at("ProfileName") = json!("FPS");
    let mut progress_calls = 0;
    let writes_before = ctl.sim().unwrap().write_log().len();
    ctl.write_profile(2, &changed, Some(&mut |_, _| progress_calls += 1)).unwrap();
    // Small writes of the changed runs only; the first save also fills in what Nexus writes (curves, flags).
    let sim = ctl.sim().unwrap();
    assert!(progress_calls > 0 && progress_calls == sim.write_log().len() - writes_before);
    assert!(sim.memory(2)[0x020] == 0x00 && &sim.memory(2)[..3] == b"FPS");
    assert_json(&ctl.read_profile(2, None).unwrap(), &changed);
    assert_json(&ctl.read_profile(1, None).unwrap(), &p);

    let mut dz = changed.clone();
    *dz.at("Sticks").at("Left").at("deadzone").at("beginDeadzone") = json!(20);
    ctl.write_profile(2, &dz, None).unwrap();
    assert_json(&ctl.read_profile(2, None).unwrap(), &dz);
    assert_eq!(ctl.sim().unwrap().memory(2)[0x13F], 20);
    let mut unmapped = dz.clone();
    *unmapped.at("BasicInfo").at("extend").at("autoSleep") = json!(99);
    assert!(ctl.write_profile(2, &unmapped, None).unwrap_err().is_refused());
    assert!(ctl.write_profile(4, &changed, None).unwrap_err().is_refused()); // slot 4 was never read

    // Unsolicited "profile changed" notification reaches the frame handler.
    let notified = Arc::new(AtomicUsize::new(0));
    let n2 = notified.clone();
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        if f.id == gip::VENDOR_REPLY && f.payload.first() == Some(&cmd::NOTIFY) {
            n2.fetch_add(1, Ordering::Relaxed);
        }
    })));
    ctl.sim_mut().unwrap().press_profile_button(4);
    ctl.pump(5).unwrap();
    assert_eq!(notified.load(Ordering::Relaxed), 1);
    assert_eq!(ctl.read_profile_index().unwrap(), Some(4));

    let stream = Arc::new(AtomicUsize::new(0));
    let s2 = stream.clone();
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        if f.id == gip::VENDOR_REPLY && f.payload.first() == Some(&cmd::STREAM) {
            s2.fetch_add(1, Ordering::Relaxed);
        }
    })));
    ctl.start_stream().unwrap();
    for _ in 0..20 {
        ctl.pump(1).unwrap();
    }
    assert!(ctl.sim().unwrap().streaming() && stream.load(Ordering::Relaxed) > 0);

    ctl.rumble(0, 0, 200, 100, 300).unwrap();
    let log = ctl.sim().unwrap().rumble_log();
    assert!(log.len() == 1 && log[0][4] == 200 && log[0][6] == 30);
}

#[test]
fn read_only() {
    let mut ctl = open_simulated_controller(true, 0x109B, false);
    assert!(ctl.info().read_only);
    assert_eq!(ctl.read_profile_index().unwrap(), Some(1)); // queries pass
    assert_eq!(ctl.read_version().unwrap(), "0255");
    assert_json(&ctl.read_profile(1, None).unwrap(), &default_profile(Product::G7Pro));
    ctl.start_stream().unwrap(); // F2 is allowed: it changes no setting
    assert!(ctl.switch_profile(2).unwrap_err().is_refused());
    assert!(ctl.write_profile(1, &default_profile(Product::G7Pro), None).unwrap_err().is_refused());
    ctl.rumble(0, 0, 1, 1, 10).unwrap(); // vibration stores nothing, so read-only lets it through
    assert!(ctl.post(gip::VENDOR, &[cmd::WRITE_RANGE, 0x20, 0, 0, 1, 0]).unwrap_err().is_refused());
    assert!(ctl.post(gip::VENDOR, &[cmd::CALIBRATE, CAL_START, CALIBRATE_STICKS]).unwrap_err().is_refused());
    assert!(ctl.read_usb_mode().unwrap().is_some() && ctl.set_usb_mode(6, 0).unwrap_err().is_refused());
    assert!(ctl.profile_writes_allowed().is_err_and(|w| !w.is_empty()));
}

#[test]
fn input_simulation() {
    let mut ctl = open_simulated_controller(false, 0x109B, true);
    let inputs = Arc::new(AtomicUsize::new(0));
    let i2 = inputs.clone();
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        let mut s = InputState::default();
        if f.id == gip::INPUT && parse_input_report(&f.payload, &mut s) {
            i2.fetch_add(1, Ordering::Relaxed);
        }
    })));
    ctl.pump(20).unwrap();
    assert!(inputs.load(Ordering::Relaxed) > 0);
    assert_eq!(ctl.read_profile_index().unwrap(), Some(1)); // replies still found among input reports
}

#[test]
fn golden_json_round_trip() {
    // The decoded Nexus profile normalizes without notes (all values in range), like any Nexus export.
    let mut j = golden_json("profile3_nexus.json");
    let notes = normalize_profile(&mut j, Product::G7Pro);
    assert!(notes.is_empty(), "{notes:?}");
}

/// Settings capture 3 (2026-12-17): one labelled click in Nexus per write (settings3/all-replay.txt).
#[test]
fn settings_capture_3() {
    let factory = golden("profile_factory");
    let p = default_profile(Product::G7Pro);
    let enc = |f: &dyn Fn(&mut Json)| {
        let mut q = p.clone();
        f(&mut q);
        assert!(unwritable_changes(&p, &q).is_empty(), "{:?}", unwritable_changes(&p, &q));
        let image = encode_profile(&q, &factory);
        assert_json(&decode_profile(&image, Product::G7Pro).unwrap(), &q);
        image
    };
    // "Swap Left Stick and D-pad" is one 2-byte write; "D-Pad Diagonal Lock" is the byte after it.
    let b = enc(&|q| *q.at("BasicInfo").at("extend").at("swapLS2DPad") = json!(true));
    assert_eq!(&b[0x02B..0x02E], [1, 1, 0]);
    let b = enc(&|q| *q.at("BasicInfo").at("extend").at("dpadDiagonalLockEnable") = json!(true));
    assert_eq!(&b[0x02B..0x02E], [0, 0, 1]);
    // Joystick resolution: 12 bit (JSON 4) = 00, 11 = 01, 10 = 02, 8 bit (JSON 0, from the decrypted export) = 04.
    for (json_value, byte) in [(4, 0u8), (3, 1), (2, 2), (0, 4)] {
        let b = enc(&|q| *q.at("BasicInfo").at("extend").at("stickResolution") = json!(json_value));
        assert_eq!(b[0x032], byte);
    }
    let b = enc(&|q| *q.at("BasicInfo").at("extend").at("reportRate") = json!(0)); // 250 Hz
    assert_eq!(b[0x030], 0);
    // Left stick block (right stick = + 0x20).
    for (side, o) in [("Left", 0x13C), ("Right", 0x15C)] {
        let b = enc(&|q| *q.at("Sticks").at(side).at("rawEnabled") = json!(true));
        assert_eq!(b[o + 1], 1); // 0x13D: 00 circle, 01 raw
        let b = enc(&|q| *q.at("Sticks").at(side).at("advanceMap").at("reverseHorizontal") = json!(true));
        assert_eq!((b[o + 0x15], b[o + 0x16]), (1, 0)); // 0x151
        let b = enc(&|q| *q.at("Sticks").at(side).at("advanceMap").at("reverseVertical") = json!(true));
        assert_eq!((b[o + 0x15], b[o + 0x16]), (0, 1)); // 0x152
        let b = enc(&|q| {
            *q.at("Sticks").at(side).at("advanceMap").at("outputType") = json!(3); // direction buttons
            *q.at("Sticks").at(side).at("advanceMap").at("cross") = json!(49); // overlap area
        });
        assert_eq!((b[o + 0x19], b[o + 0x1A]), (3, 0x31)); // 0x155, 0x156
    }
    // Motion flags: Aim invert Y 0x1B3 / yaw 0x1B4, Tilt invert X 0x1D4 / Y 0x1D5 (the others: codec_vendor_layout).
    let b = enc(&|q| *q.at("Motion").at("Aim").at("advanceMap").at("reverseVertical") = json!(true));
    assert_eq!(&b[0x1B2..0x1B5], [0, 1, 0]);
    let b = enc(&|q| *q.at("Motion").at("Aim").at("advanceMap").at("reverseHorizontal_Yaw") = json!(true));
    assert_eq!(&b[0x1B2..0x1B5], [0, 0, 1]);
    let b = enc(&|q| *q.at("Motion").at("Tilt").at("advanceMap").at("reverseHorizontal") = json!(true));
    assert_eq!(&b[0x1D4..0x1D7], [1, 0, 0]);
    let b = enc(&|q| *q.at("Motion").at("Tilt").at("advanceMap").at("reverseVertical") = json!(true));
    assert_eq!(&b[0x1D4..0x1D7], [0, 1, 0]);
    // X-axis output mode = JSON orientation: yaw 02, roll 01, yaw + roll 03 (Nexus log pairs 2026-11-21 + click
    // order). Tilt only has yaw / roll in Nexus.
    for (json_value, byte) in [(0, 2u8), (1, 1), (2, 3)] {
        let b = enc(&|q| *q.at("Motion").at("Aim").at("orientation") = json!(json_value));
        assert_eq!(b[0x19E], byte);
    }
    let b = enc(&|q| *q.at("Motion").at("Tilt").at("orientation") = json!(1));
    assert_eq!(b[0x1C0], 1);
    // Tilt with yaw + roll does not exist in Nexus: refused.
    let mut q = p.clone();
    *q.at("Motion").at("Tilt").at("orientation") = json!(2);
    assert_eq!(unwritable_changes(&p, &q), vec!["/Motion/Tilt/orientation".to_string()]);

    // Button record of A: mapped + target at 0x07A, "continuous trigger" at 0x07E; labelled target codes.
    for (id, code) in [
        ("Mute", 0xE6u8), ("Shift", 0xE7), ("Camera", 0x10), ("NC", 0xFF), ("MS_MID_CLICK", 0xC9),
        ("MS_RIGHT_CLICK", 0xCA), ("MS_BUTTON4", 0xCC), ("MS_BUTTON5", 0xCB), ("MS_WHEEL_DOWN", 0xCE), ("CRO", 0x09),
    ] {
        assert_eq!(device_target_code(id), Some(code));
        assert_eq!(device_target_id(code), Some(id));
        let b = enc(&|q| *q.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!([id]));
        assert_eq!((b[0x07A], b[0x07B]), (1, code));
    }
    let b = enc(&|q| *q.at("KeyProfiles").at("CRO").at("key").at("toggleOnPress") = json!(true));
    assert_eq!(b[0x07E], 1);
}

/// A new directory below cargo's own one for tests.
fn test_dir(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn guard_decisions() {
    use {Action::*, Client::*, OnPort::*};
    // A controller links: the lone dongle, the plain gamepad, app mode. Later it is switched off.
    assert_eq!(next_action(Alone, None, true, false), Configure);
    assert_eq!(next_action(Alone, None, true, true), Wait);
    assert_eq!(next_action(Plain, None, true, false), Switch);
    assert_eq!(next_action(App, None, true, false), Serve);
    assert_eq!(next_action(Nothing, None, true, false), Wait);
    // A program asks for the controller, uses it and leaves. It gets no answer before app mode is reached, and as long
    // as it has the controller the guard touches nothing, even if the program restarts it.
    assert_eq!(next_action(Plain, Waiting, true, false), Switch);
    for on in [Nothing, App] {
        assert_eq!(next_action(on, Waiting, true, false), Answer);
    }
    for on in [Nothing, Plain, App] {
        assert_eq!(next_action(on, Active, true, false), Wait);
    }
    // App mode was given up: it ends as a plain gamepad, and each last step is tried once.
    assert_eq!(next_action(App, None, false, false), Restart);
    assert_eq!(next_action(App, None, false, true), Wait);
    assert_eq!(next_action(Plain, None, false, false), HandOver);
    assert_eq!(next_action(Plain, None, false, true), Wait);
    assert_eq!(next_action(Plain, Waiting, false, true), Answer);
    // Something else is plugged into the port.
    for client in [None, Waiting, Active] {
        assert_eq!(next_action(Other, client, true, false), Release);
    }
}

#[test]
fn guard_gives_up() {
    let after = |failures: u32, losses: u32| {
        let mut t = Trouble::default();
        (0..failures).for_each(|_| t.add(false));
        (0..losses).for_each(|_| t.add(true));
        t.works()
    };
    assert!(after(2, 5)); // switched off and on five times within a minute each
    assert!(!after(3, 0) && !after(0, 6));
}

#[test]
fn dongle_ports() {
    let sysfs = test_dir("sysfs");
    let plug = |port: &str, vid: u16, pid: u16, bcd: u16, address: u8| {
        let dir = sysfs.join(port);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, value) in [("idVendor", vid), ("idProduct", pid), ("bcdDevice", bcd)] {
            std::fs::write(dir.join(name), format!("{value:04x}\n")).unwrap();
        }
        std::fs::write(dir.join("devnum"), format!("{address}\n")).unwrap();
        let class: [u8; 3] = if matches!(pid, 0x109B | 0x109C) { [0xFF, 0x47, 0xD0] } else { [0xFF, 0x5D, 0x01] };
        std::fs::write(dir.join("descriptors"), [&[9, 4, 0, 0, 2], &class[..], &[0]].concat()).unwrap();
    };
    plug("usb1", 0x1D6B, 0x0002, 0x0703, 1);
    plug("1-2", 0x046D, 0xC547, 0x0402, 3);
    plug("3-1", 0x3537, 0x1022, 0x0239, 4); // a controller with old firmware on the cable
    plug("3-2", 0x3537, 0x109B, 0x0255, 5); // one on the cable in app mode
    plug("3-3", 0x3537, 0x1004, 0x0110, 6); // another controller with the id that a white G7 Pro's dongle has
    assert_eq!(look(&sysfs, "1-4"), (OnPort::Nothing, 0));
    assert_eq!(find_dongle(&sysfs), None);
    for (pid, bcd, on) in [
        (0x0575, 0x0147, OnPort::Alone),
        (0x1022, 0x0100, OnPort::Plain),
        (0x100A, 0x0147, OnPort::Plain),
        (0x6700, 0x0147, OnPort::Plain),
        (0x109C, 0x0147, OnPort::App),
    ] {
        plug("1-4.2", 0x3537, pid, bcd, 9);
        assert_eq!(look(&sysfs, "1-4.2"), (on, 9));
        assert_eq!(find_dongle(&sysfs).as_deref(), Some("1-4.2"));
    }
    for port in ["1-2", "3-1", "3-2", "3-3"] {
        assert_eq!(look(&sysfs, port).0, OnPort::Other, "{port}");
    }
    assert!(!is_dongle(0x3537, 0x100A, 0x0255) && !is_dongle(0x1234, 0x0575, 0x0147));
    std::fs::remove_dir_all(sysfs).unwrap();
}

#[test]
fn guard_socket() {
    let dir = test_dir("guard");
    let path = dir.join("guard.sock").to_string_lossy().into_owned();
    assert!(GuardLink::ask_at(&path).is_err_and(|e| e.contains("not running")));
    let mut guard = GuardSocket::open(&path).unwrap();
    assert!(GuardSocket::open(&path).is_err_and(|e| e.contains("already running")));
    assert_eq!(guard.client(), Client::None); // the second guard has left again

    let ask = || {
        let path = path.clone();
        std::thread::spawn(move || GuardLink::ask_at(&path))
    };
    let wait_for = |guard: &mut GuardSocket, want: Client| {
        let end = Instant::now() + Duration::from_secs(5);
        while guard.client() != want {
            assert!(Instant::now() < end, "still not {want:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let first = ask();
    wait_for(&mut guard, Client::Waiting);
    guard.answer();
    let first = first.join().unwrap().unwrap();
    assert!(first.alive() && guard.client() == Client::Active);
    let second = ask();
    while !second.is_finished() {
        assert_eq!(guard.client(), Client::Active);
    }
    assert!(second.join().unwrap().is_err_and(|e| e.contains("another Bulwark")));
    drop(first);
    wait_for(&mut guard, Client::None);
    let third = ask();
    wait_for(&mut guard, Client::Waiting);
    guard.refuse("no such port");
    assert_eq!(third.join().unwrap().err().as_deref(), Some("no such port"));
    let third = ask();
    wait_for(&mut guard, Client::Waiting);
    guard.answer();
    let third = third.join().unwrap().unwrap();
    drop(guard);
    assert!(!third.alive());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn host_keys() {
    let base = golden("profile_factory");
    assert!(HostKeys::new(&base[RECORDS]).is_empty());
    // A on the A button, Left Shift + Tab on L4 until it is pressed again, the left mouse button ten times a second on LT.
    let mut p = decode_profile(&base, Product::G7Pro).unwrap();
    *p.at("KeyProfiles").at("CRO").at("key").at("mapKeys") = json!(["KB_A"]);
    *p.at("KeyProfiles").at("FL1").at("key") = json!({"mapKeys": ["KB_LSHIFT", "KB_TAB"], "toggleOnPress": true, "turbo": 0});
    *p.at("KeyProfiles").at("L2").at("key") = json!({"mapKeys": ["MS_LEFT_CLICK"], "toggleOnPress": false, "turbo": 10});
    *p.at("KeyProfiles").at("CIR").at("key").at("mapKeys") = json!(["TRI"]);
    let mut keys = HostKeys::new(&encode_profile(&p, &base)[RECORDS]);
    let code = |id| device_target_code(id).unwrap();
    let state = |a: bool, b: bool, l4: bool, lt: bool| {
        let raw = [0x0F | (a as u8) << 5 | (b as u8) << 6, (lt as u8) << 2, 0];
        StreamState { raw_buttons: raw, extra: ExtraState { l4, ..Default::default() }, ..Default::default() }
    };
    let mut at = |ms: u64, s: StreamState| keys.held(&s, Duration::from_millis(ms));
    let idle = state(false, false, false, false);
    assert!(at(0, idle).is_empty());
    assert!(at(10, state(false, true, false, false)).is_empty()); // B is Y, which the controller does by itself
    assert_eq!(at(20, state(true, false, false, false)), [code("KB_A")]);
    assert!(at(30, idle).is_empty());
    let both = [code("KB_LSHIFT"), code("KB_TAB")];
    for (ms, l4, held) in [(40, true, true), (50, true, true), (60, false, true), (70, true, false), (80, false, false)] {
        assert_eq!(at(ms, state(false, false, l4, false)), if held { &both[..] } else { &[] }, "{ms}");
    }
    for (ms, down) in [(1000, true), (1049, true), (1050, false), (1099, false), (1100, true)] {
        assert_eq!(!at(ms, state(false, false, false, true)).is_empty(), down, "{ms}");
    }
    assert!(at(1101, idle).is_empty());
}
