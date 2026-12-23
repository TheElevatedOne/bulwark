//! Commands that follow the live stream: `monitor` and the guided `calibrate`.

use bulwark_core::calibration::{Calibration, State, MOTION_TIME};
use bulwark_core::gip::Frame;
use bulwark_core::protocol::*;
use bulwark_core::{Controller, Error};
use serde_json::json;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// From now on Ctrl+C and SIGTERM only set a flag, so that the session can be ended properly.
pub fn catch_signals() {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
}

pub fn stopped() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// The newest stream report and a counter, filled in while `Controller::pump` runs.
#[derive(Clone, Default)]
pub struct Stream(Arc<Mutex<(u64, StreamState)>>);

impl Stream {
    pub fn follow(ctl: &mut Controller) -> Result<Stream, Error> {
        let stream = Stream::default();
        let inner = stream.0.clone();
        ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
            if let Some(s) = parse_stream_report(&f.payload) {
                let mut now = inner.lock().unwrap();
                *now = (now.0 + 1, s);
            }
        })));
        ctl.read_version()?; // any query starts the session, and with it the stream
        Ok(stream)
    }

    /// Pumps until a report newer than `seen` is there; `None` after two seconds without one.
    pub fn next(&self, ctl: &mut Controller, seen: &mut u64) -> Result<Option<StreamState>, Error> {
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end && !stopped() {
            ctl.pump(4)?;
            let (n, s) = *self.0.lock().unwrap();
            if n > *seen {
                *seen = n;
                return Ok(Some(s));
            }
        }
        Ok(None)
    }
}

/// -1..1, right and up positive (the stream counts Y downwards).
fn stick(s: &StreamState, axis: usize) -> f64 {
    let v = ((s.sticks[axis] as f64 - 128.0) / 127.0).clamp(-1.0, 1.0);
    if axis % 2 == 1 { 0.0 - v } else { v }
}

fn to_json(s: &StreamState) -> serde_json::Value {
    json!({
        "sticks": s.sticks, "triggers": s.triggers, "buttons": s.pressed(false),
        "raw": {"sticks": s.raw_sticks, "triggers": s.raw_triggers, "buttons": s.pressed(true)},
        "gyro": s.gyro.map(|v| v as f64 / GYRO_LSB_PER_DPS),
        "accel": s.accel.map(|v| v as f64 / ACCEL_LSB_PER_G),
        "battery": s.battery, "charging": s.charging,
        "leds": s.leds.map(|c| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])),
    })
}

/// Prints the live state until Ctrl+C or for `seconds` (0 = no limit): one line that is rewritten in a terminal,
/// five lines per second in a pipe, or every report as a JSON object per line.
pub fn monitor(ctl: &mut Controller, seconds: u64, json: bool) -> Result<(), Error> {
    catch_signals();
    let stream = Stream::follow(ctl)?;
    let (start, terminal, mut seen) = (Instant::now(), std::io::stdout().is_terminal(), 0);
    let mut next_line = start;
    while !stopped() && (seconds == 0 || start.elapsed().as_secs() < seconds) {
        let Some(s) = stream.next(ctl, &mut seen)? else {
            return if stopped() { Ok(()) } else { Err(Error::transport("the live stream stopped")) };
        };
        let mut out = std::io::stdout().lock();
        let r = if json {
            writeln!(out, "{}", to_json(&s))
        } else if Instant::now() >= next_line {
            next_line += Duration::from_millis(if terminal { 50 } else { 200 });
            let (g, a) = (s.gyro.map(|v| v as f64 / GYRO_LSB_PER_DPS), s.accel.map(|v| v as f64 / ACCEL_LSB_PER_G));
            write!(
                out,
                "{}L {:+.2} {:+.2}  R {:+.2} {:+.2}  LT {:3} RT {:3}  gyro {:+6.0} {:+6.0} {:+6.0} °/s  accel {:+.2} {:+.2} {:+.2} g  {} %{}  {}{}",
                if terminal { "\r" } else { "" },
                stick(&s, 0),
                stick(&s, 1),
                stick(&s, 2),
                stick(&s, 3),
                s.triggers[0],
                s.triggers[1],
                g[0],
                g[1],
                g[2],
                a[0],
                a[1],
                a[2],
                s.battery,
                if s.charging { " charging" } else { "" },
                s.pressed(true).join(" "),
                if terminal { "\x1b[K" } else { "\n" },
            )
        } else {
            Ok(())
        };
        if r.and_then(|_| out.flush()).is_err() {
            return Ok(()); // the reader of the pipe is gone
        }
    }
    if terminal && !json {
        println!();
    }
    Ok(())
}

/// The guided calibration. Stores only when every part passed; Ctrl+C and the time limit keep the old one.
pub fn calibrate(ctl: &mut Controller, mask: u8, countdown: u32) -> Result<bool, Error> {
    catch_signals();
    let stream = Stream::follow(ctl)?;
    let motion = mask == CALIBRATE_MOTION;
    if motion {
        eprintln!("Put the controller on a flat surface and do not touch it.");
    } else {
        eprintln!("Do not touch the sticks and triggers.");
    }
    for left in (1..=countdown).rev() {
        eprint!("\rstarting in {left}… ");
        ctl.pump(1000)?;
        if stopped() {
            eprintln!("\nstopped; nothing was changed");
            return Ok(false);
        }
    }
    eprintln!();
    let mut cal = Calibration::start(ctl, mask)?;
    if motion {
        eprintln!("calibrating for {:.0} s, keep it still", MOTION_TIME.as_secs_f32());
    } else {
        if mask & CALIBRATE_STICKS != 0 {
            eprintln!("Now turn each stick slowly around its edge, three full circles.");
        }
        if mask & CALIBRATE_TRIGGERS != 0 {
            eprintln!("Now pull each trigger all the way and let go, three times.");
        }
    }
    let (mut seen, mut shown) = (0, String::new());
    loop {
        let Some(s) = stream.next(ctl, &mut seen)? else {
            let _ = cal.cancel(ctl);
            eprintln!("\ncancelled; the old calibration is kept");
            return if stopped() { Ok(false) } else { Err(Error::transport("the live stream stopped")) };
        };
        match cal.step(ctl, &s)? {
            State::Running => {}
            State::Stored => {
                ctl.pump(500)?;
                eprintln!("\nthe new calibration is stored");
                return Ok(true);
            }
            State::TimedOut => {
                eprintln!("\nnot everything passed in time; the old calibration is kept");
                return Ok(false);
            }
        }
        if !motion {
            let line: Vec<String> = cal.parts().map(|(n, ok)| format!("{n} {}", if ok { "ok" } else { "…" })).collect();
            if line.join("  ") != shown {
                shown = line.join("  ");
                eprint!("\r{shown}\x1b[K");
            }
        }
    }
}
