//! bulwark-cli: command line access to GameSir G7-family controllers.

mod bridge;

use bulwark_core::codec::{decode_profile, encode_profile};
use bulwark_core::devices::{device_table, link_name, Link, Product};
use bulwark_core::gip::{self, Frame};
use bulwark_core::hex::{from_hex, to_hex};
use bulwark_core::jsonx::dump_pretty;
use bulwark_core::profile::{default_profile, import_profile, normalize_profile, slot_name};
use bulwark_core::usb::{
    mark_session_ended, restore_app_mode, scan_usb, session_cooldown_remaining_ms, switch_to_app_mode, UsbMode,
};
use bulwark_core::{open_simulated_controller, open_usb_controller, Controller, ControllerOptions, Error};
use std::io::{Read, Write};
use std::process::ExitCode;

const USAGE: &str = r#"Usage: bulwark-cli [options] <command> [args]

Options:
  --sim               use the built-in simulated G7 Pro instead of USB
  --sim-pid PID       simulate another model (hex, e.g. 1010 for a G7 SE)
  --device PATH       USB bus path from `list` (default: first controller)
  --allow-writes      allow commands that change the controller (default on USB: read-only)
  --unverified-layout allow profile writes even if the layout is marked unverified
  --no-restore        do not knock the controller back into app mode after a session
  -v, --verbose       print every GIP frame
  -h, --help          show this help
  -V, --version       show the version

Commands:
  list                         list GameSir USB devices and their mode (does not claim them)
  models                       print the known device table
  xinput-mode                  the reverse: ask the controller to leave app mode (needs --allow-writes; the
                               automatic switch back is skipped for this command)
  app-mode                     switch a controller in XInput mode (3537:100A) to GIP app mode, as
                               the vendor app does on connect (five rumble pulses, then it reconnects; not persistent)
  info                         firmware version, active profile
  profile-index [N]            show or switch the active profile (1-4)
  profile dump N [FILE]        read profile slot N (1-4, 5 = Shift layer) as JSON
  profile image N              hex dump of slot N's 480-byte image
  profile save N FILE.bin      back up slot N's raw 480-byte image
  profile restore N FILE.bin   write a raw 480-byte image back to slot N (changed bytes only, verified)
  profile write N FILE         write a JSON profile to slot N (fields that are not mapped yet are refused)
  profile default              print the default G7 Pro profile
  profile check FILE           validate/normalize a JSON profile and print what changed
  light                        hex dump of the 511-byte light region (0x20) and the dock settings
  dock                         show the charging dock settings
  dock auto on|off             dock "Auto On/Off" (needs --allow-writes)
  dock brightness N            dock LED brightness: 0, 25, 50, 75 or 100 (needs --allow-writes)
  calibrate WHAT [SECONDS]     WHAT = triggers, sticks or motion: starts the calibration, waits SECONDS
                               (default 10) while you move them through their full range (motion: leave
                               the controller flat and still), then finishes. Replaces the stored calibration
                               and cannot be undone (needs --allow-writes)
  dongle-guard [--power-cycle] root service for the 2.4 GHz dongle (bulwark-dongle-guard.service): finds it on
                               any port, keeps kernel drivers off its app mode and serves the pad as a virtual
                               gamepad while it is in app mode. --power-cycle: cut the port's power instead
                               to get the plain gamepad back (drops the pad's radio link)
  bridge [SECONDS] [log]       virtual gamepad with the back paddles (L4 R4 L5 R5), M and Share for Steam
                               Input and other programs; runs until Ctrl+C. `log` prints every button change
  light save FILE.bin          back up the raw light region
  light restore FILE.bin       write a raw light-region image back (changed bytes only, verified)
  codec decode IMAGE.bin       offline: decode a 480-byte profile image to JSON
  codec encode JSON BASE OUT   offline: encode a JSON profile onto a base image, write OUT
  read REGION ADDR LEN         raw range read (hex region/address), e.g. `read 20 01F6 4`
  raw HEX...                   send one GIP 0x0F payload and print the reply
  rumble [LT RT L R MS]        vibration test (0-255 each, default 0 0 128 128 500)
  sniff [SECONDS]              print every frame the controller sends (default 5)
  batch "CMD" ["CMD"...]       run several of the commands above in ONE session, e.g.
                               batch "info" "profile dump 1 p1.json" "light"

FILE may be - for standard input.

Without --allow-writes, a USB controller is opened read-only: only query commands are sent.
Opening a USB controller detaches the kernel driver (xone/xpad) until the command finishes;
the gamepad is unavailable to games meanwhile. The controller leaves app mode ~2 s after a config
session ends; bulwark-cli then waits for it and switches it back (failsafe, see --no-restore)."#;

/// Errors of one command: a refusal (exit 3) or anything else (exit 1).
enum CliError {
    Refused(String),
    Other(String),
}

impl From<Error> for CliError {
    fn from(e: Error) -> Self {
        match e {
            Error::Refused(s) => CliError::Refused(s),
            Error::Transport(s) => CliError::Other(s),
        }
    }
}

impl From<String> for CliError {
    fn from(s: String) -> Self {
        CliError::Other(s)
    }
}

impl From<&str> for CliError {
    fn from(s: &str) -> Self {
        CliError::Other(s.into())
    }
}

type CliResult<T> = Result<T, CliError>;

fn parse_num(s: &str, radix: u32) -> CliResult<i64> {
    let t = s.trim();
    let r = if radix == 0 {
        // like strtol base 0: 0x.. hex, 0.. octal, else decimal
        if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            i64::from_str_radix(h, 16)
        } else if t.len() > 1 && t.starts_with('0') {
            i64::from_str_radix(&t[1..], 8)
        } else {
            t.parse()
        }
    } else {
        i64::from_str_radix(t, radix)
    };
    r.map_err(|_| CliError::Other(format!("not a number: {s}")))
}

fn parse_slot(s: &str) -> CliResult<usize> {
    let n = parse_num(s, 10)?;
    usize::try_from(n).map_err(|_| CliError::Other("profile slot out of range (1..5)".into()))
}

fn read_file(path: &str) -> CliResult<Vec<u8>> {
    if path == "-" {
        let mut v = Vec::new();
        std::io::stdin().read_to_end(&mut v).map_err(|e| e.to_string())?;
        return Ok(v);
    }
    std::fs::read(path).map_err(|_| CliError::Other(format!("cannot open {path}")))
}

fn read_text(path: &str) -> CliResult<String> {
    String::from_utf8(read_file(path)?).map_err(|_| CliError::Other(format!("{path} is not UTF-8 text")))
}

fn write_file(path: &str, data: &[u8]) -> CliResult<()> {
    std::fs::write(path, data).map_err(|e| CliError::Other(format!("cannot write {path}: {e}")))
}

fn hexdump(d: &[u8], base: usize) {
    for (i, row) in d.chunks(16).enumerate() {
        println!("{:04x}  {}", base + i * 16, to_hex(row, Some(' ')));
    }
}

fn progress(verb: &'static str) -> impl FnMut(usize, usize) {
    move |d, t| eprint!("\r{verb} {d}/{t}")
}

fn cmd_list() -> u8 {
    let list = match scan_usb() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("libusb: {e}");
            Vec::new()
        }
    };
    if list.is_empty() {
        println!("no GameSir (VID 3537) USB devices");
        return 1;
    }
    for c in list {
        let what = match c.model {
            Some(m) => format!("{} {} via {}", m.name, m.edition, link_name(m.link)),
            None => "unknown GameSir device".into(),
        };
        let mode = match c.mode {
            UsbMode::Gip => "app mode",
            UsbMode::XInput => "XInput mode",
            UsbMode::Advanced => "advanced mode",
            UsbMode::DongleIdle => "dongle, not in app mode",
            UsbMode::Other => "",
        };
        let iface = c.interface.map(|i| format!("GIP interface {i}, ")).unwrap_or_default();
        println!(
            "{:<8} {:04x}:{:04x}  bcd {:04x}  {what}  {mode}  [{iface}{}]",
            c.path, c.vid, c.pid, c.bcd_device, c.kernel_driver_note
        );
    }
    0
}

fn cmd_models() -> u8 {
    for m in device_table() {
        println!(
            "{:04x}  {:<10} {:<24} {:<7} second {:04x}  sku {:04x}",
            m.pid,
            m.name,
            m.edition,
            if m.link == Link::Dongle { "dongle" } else { "cable" },
            m.second_id,
            m.sku
        );
    }
    0
}

/// Runs one command that needs a connected controller. `None` for an unknown command.
fn run_device_command(ctl: &mut Controller, args: &[String]) -> CliResult<Option<u8>> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let product = ctl.info().product;
    match a.as_slice() {
        ["info", ..] => {
            println!("firmware     {}", ctl.read_version()?);
            let idx = ctl.read_profile_index()?;
            println!("profile      {}", idx.filter(|&i| i > 0).map(slot_name).unwrap_or_else(|| "?".into()));
            println!("bcdDevice    {:04x}", ctl.info().identity.bcd_device);
        }
        ["profile-index", rest @ ..] => {
            if let Some(n) = rest.first() {
                ctl.switch_profile(parse_slot(n)?)?;
            }
            println!("{}", ctl.read_profile_index()?.map_or(-1, |i| i as i64));
        }
        ["profile", "dump", n, rest @ ..] => {
            let p = ctl.read_profile(parse_slot(n)?, Some(&mut progress("reading")))?;
            eprintln!();
            let out = dump_pretty(&p) + "\n";
            match rest.first() {
                Some(f) => write_file(f, out.as_bytes())?,
                None => print!("{out}"),
            }
        }
        ["profile", "write", n, file, ..] => {
            let mut p = import_profile(&read_text(file)?)?;
            for note in normalize_profile(&mut p, product) {
                eprintln!("fixed: {note}");
            }
            let slot = parse_slot(n)?;
            ctl.read_profile_image(slot, None)?;
            ctl.write_profile(slot, &p, Some(&mut progress("writing")))?;
            eprintln!("\ndone");
        }
        ["xinput-mode", ..] => {
            ctl.set_power_mode(0x05)?;
            println!("asked the controller to leave app mode; it reconnects in XInput mode (100A) in ~2 s");
        }
        ["profile", "restore", n, file, ..] => {
            let slot = parse_slot(n)?;
            let raw = read_file(file)?;
            ctl.read_profile_image(slot, None)?;
            ctl.write_profile_image(slot, &raw, Some(&mut progress("writing")))?;
            eprintln!("\nrestored");
        }
        ["profile", "save", n, file, ..] => {
            let img = ctl.read_profile_image(parse_slot(n)?, None)?;
            write_file(file, &img)?;
        }
        ["profile", "image", n, ..] => hexdump(&ctl.read_profile_image(parse_slot(n)?, None)?, 0),
        ["light", "save", file, ..] => {
            let img = ctl.read_light(None)?;
            write_file(file, &img)?;
        }
        ["light", "restore", file, ..] => {
            let raw = read_file(file)?;
            ctl.write_light_image(&raw, None)?;
            eprintln!("light region restored");
        }
        ["light", ..] => {
            let light = ctl.read_light(None)?;
            hexdump(&light, 0);
            // Dock ("pedestal") settings at the end of the light region (capture 2026-11-21), shown read-only.
            if light.len() > 0x1F9 {
                println!("dock wake-up          {} (0x1F6)", if light[0x1F6] != 0 { "on" } else { "off" });
                println!("wireless sleep time   {} (0x1F7)", light[0x1F7]);
                println!(
                    "dock brightness       {}, {} % (0x1F8 / 0x1F9)",
                    if light[0x1F8] != 0 { "on" } else { "off" },
                    light[0x1F9]
                );
            }
        }
        ["dock", rest @ ..] => {
            let (auto, brightness) = match rest {
                [] => ctl.read_dock()?,
                ["auto", v @ ("on" | "off"), ..] => ctl.set_dock(Some(*v == "on"), None)?,
                ["brightness", n, ..] => ctl.set_dock(None, Some(parse_num(n, 10)?.clamp(0, 255) as u8))?,
                _ => return Err("usage: dock | dock auto on|off | dock brightness 0|25|50|75|100".into()),
            };
            println!("dock auto on/off   {}", if auto { "on" } else { "off" });
            println!("dock brightness    {brightness} %");
        }
        ["calibrate", what, rest @ ..] => {
            let mask = match *what {
                "triggers" => bulwark_core::protocol::CALIBRATE_TRIGGERS,
                "sticks" => bulwark_core::protocol::CALIBRATE_STICKS,
                "motion" => bulwark_core::protocol::CALIBRATE_MOTION,
                _ => return Err("usage: calibrate triggers|sticks|motion [SECONDS]".into()),
            };
            let secs = rest.first().map(|s| parse_num(s, 10)).transpose()?.unwrap_or(10).clamp(1, 120);
            ctl.calibrate_start(mask)?;
            eprintln!("calibrating {what} for {secs} s…");
            ctl.pump(secs as u64 * 1000)?;
            ctl.calibrate_finish()?;
            ctl.pump(500)?;
            eprintln!("calibration of {what} finished");
        }
        ["bridge", rest @ ..] => {
            let secs = rest.iter().find_map(|s| s.parse::<u64>().ok()).unwrap_or(0);
            bridge::run(ctl, secs, rest.contains(&"log"))?;
        }
        ["read", region, addr, len, ..] => {
            let region = parse_num(region, 16)? as u8;
            let addr = parse_num(addr, 16)? as u16;
            let len = parse_num(len, 0)? as usize;
            hexdump(&ctl.read_range(region, addr, len, None)?, addr as usize);
        }
        ["raw", hex @ ..] if !hex.is_empty() => {
            let bytes = from_hex(&hex.join(" ")).filter(|b| !b.is_empty()).ok_or("bad hex")?;
            ctl.post(gip::VENDOR, &bytes)?;
            ctl.set_frame_handler(Some(Box::new(|f: &Frame| println!("<< {}", gip::describe(f)))));
            ctl.pump(500)?;
        }
        ["rumble", rest @ ..] => {
            let mut v = [0i64, 0, 128, 128, 500];
            for (i, s) in rest.iter().take(5).enumerate() {
                v[i] = parse_num(s, 10)?;
            }
            let b = |x: i64| x.clamp(0, 255) as u8;
            ctl.rumble(b(v[0]), b(v[1]), b(v[2]), b(v[3]), v[4] as i32)?;
            ctl.pump(v[4].max(0) as u64)?;
        }
        ["sniff", rest @ ..] => {
            let secs = rest.first().map(|s| parse_num(s, 10)).transpose()?.unwrap_or(5);
            ctl.set_frame_handler(Some(Box::new(|f: &Frame| println!("{}", gip::describe(f)))));
            ctl.pump(secs.max(0) as u64 * 1000)?;
        }
        _ => return Ok(None),
    }
    Ok(Some(0))
}

/// Ends the USB session and, if GameSir commands were sent, waits for the controller to drop to XInput
/// mode and knocks it back into app mode, so xone keeps a working gamepad.
fn end_session(ctl: Controller, restore: bool) {
    let session = ctl.app_session_started() && !ctl.info().simulated;
    let path = ctl.info().identity.bus_path.clone();
    let dongle = ctl.info().model.is_some_and(|m| m.link == bulwark_core::devices::Link::Dongle);
    drop(ctl); // releases the interface and re-attaches the kernel driver
    if restore && dongle {
        // Over the dongle the pad stays in app mode; the guard service serves it as a virtual gamepad from here.
        match restore_app_mode(&path, 20000) {
            Ok(()) => eprintln!("done; the dongle guard takes the pad back as a gamepad in a few seconds"),
            Err(e) => eprintln!("after the session: {e}"),
        }
    } else if restore && session {
        eprint!("checking that the controller stays in app mode…");
        match restore_app_mode(&path, 12000) {
            Ok(()) => eprintln!(" ok, in app mode"),
            Err(e) => eprintln!(" failed: {e} (run `bulwark-cli app-mode`)"),
        }
    }
    if session {
        mark_session_ended();
    }
}

struct Options {
    sim: bool,
    sim_pid: u16,
    device: Option<String>,
    allow_writes: bool,
    unverified: bool,
    verbose: bool,
    restore: bool,
}

fn run(o: &mut Options, args: &[String]) -> CliResult<u8> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["list", ..] => return Ok(cmd_list()),
        ["models", ..] => return Ok(cmd_models()),
        ["profile", "default", ..] => {
            println!("{}", dump_pretty(&default_profile(Product::G7Pro)));
            return Ok(0);
        }
        ["profile", "check", file, ..] => {
            let mut p = import_profile(&read_text(file)?)?;
            let notes = normalize_profile(&mut p, Product::G7Pro);
            for n in &notes {
                println!("fixed: {n}");
            }
            if notes.is_empty() {
                println!("profile is valid");
            }
            return Ok(0);
        }
        // Offline codec helpers (no controller): decode a 480-byte image to JSON, or encode JSON onto a base image.
        ["codec", "decode", file, ..] => {
            let p = decode_profile(&read_file(file)?, Product::G7Pro).ok_or("not a 480-byte profile image")?;
            println!("{}", dump_pretty(&p));
            return Ok(0);
        }
        ["codec", "encode", json, base, out, ..] => {
            let p = import_profile(&read_text(json)?)?;
            write_file(out, &encode_profile(&p, &read_file(base)?))?;
            return Ok(0);
        }
        ["app-mode", ..] => {
            if o.sim {
                println!("the simulator is always in app mode");
                return Ok(0);
            }
            let list = scan_usb().unwrap_or_default();
            let wanted = |p: &str| o.device.as_deref().map_or(true, |d| d == p);
            if let Some(c) = list.iter().find(|c| c.mode.can_knock() && wanted(&c.path)) {
                switch_to_app_mode(c)?;
                println!("knock sent to {}; the controller reconnects in app mode in about a second", c.path);
                return Ok(0);
            }
            println!("no controller in XInput mode found (see `list`)");
            return Ok(1);
        }
        ["dongle-guard", rest @ ..] => {
            // Root service: keeps kernel drivers away from the 2.4 GHz dongle's app mode (see DongleGuard).
            let mut guard = bulwark_core::usb::DongleGuard::default();
            guard.power_cycle = rest.contains(&"--power-cycle");
            if let Err(e) = guard.start() {
                eprintln!("error: {e}");
                return Ok(1);
            }
            eprintln!("bulwark dongle guard running");
            // Every bridge start creates an input device, which desktops react to. Never do that in a tight loop.
            let mut pause = std::time::Duration::from_secs(0);
            let mut not_before = std::time::Instant::now();
            loop {
                for line in guard.tick() {
                    eprintln!("{line}");
                }
                let target = if std::time::Instant::now() >= not_before { guard.bridge_target() } else { None };
                if let Some(c) = target {
                    let started = std::time::Instant::now();
                    // The pad sits in app mode with no kernel driver: be its gamepad until somebody wants it.
                    match bulwark_core::usb::UsbTransport::open(&c) {
                        Ok(t) => {
                            eprintln!("dongle at {}: app mode, serving it as a virtual gamepad", c.path);
                            let mut ctl = Controller::new(Box::new(t), ControllerOptions::default());
                            let r = bridge::run_until(&mut ctl, 0, false, &mut || guard.wanted_elsewhere());
                            drop(ctl);
                            eprintln!("dongle at {}: virtual gamepad stopped{}", c.path, r.err().map(|e| format!(" ({e})")).unwrap_or_default());
                        }
                        Err(e) => eprintln!("dongle at {}: {e}", c.path),
                    }
                    // A bridge that ends within a minute, for whatever reason, doubles the wait: 10 s .. 10 min.
                    pause = if started.elapsed() < std::time::Duration::from_secs(60) {
                        (pause * 2).clamp(std::time::Duration::from_secs(10), std::time::Duration::from_secs(600))
                    } else {
                        std::time::Duration::from_secs(0)
                    };
                    not_before = std::time::Instant::now() + pause.max(std::time::Duration::from_secs(2));
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
        _ => {}
    }

    let mut ctl = if o.sim {
        open_simulated_controller(false, o.sim_pid, false)
    } else {
        let opts = ControllerOptions { allow_unverified_profile_writes: o.unverified, ..Default::default() };
        let wait = session_cooldown_remaining_ms();
        if wait > 0 {
            eprintln!("waiting {:.1} s for the controller to settle after the last session", wait as f64 / 1000.0);
        }
        // A controller waiting in XInput or advanced mode is switched to app mode first, as the vendor app does.
        let list = scan_usb().unwrap_or_default();
        let wanted = |p: &str| o.device.as_deref().map_or(true, |d| d == p);
        if !list.iter().any(|c| c.mode == UsbMode::Gip && wanted(&c.path)) {
            if let Some(c) = list.iter().find(|c| c.mode.can_knock() && wanted(&c.path)) {
                eprintln!("switching the controller at {} to app mode…", c.path);
                if let Err(e) = restore_app_mode(&c.path, 20000) {
                    eprintln!("error: {e}");
                    return Ok(1);
                }
            }
        }
        match open_usb_controller(o.allow_writes, o.device.as_deref(), opts) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("error: {e}");
                return Ok(1);
            }
        }
    };
    if args.iter().any(|a| a.contains("xinput-mode")) {
        o.restore = false;
    }
    if o.verbose {
        ctl.set_frame_handler(Some(Box::new(|f: &Frame| eprintln!("<< {}", gip::describe(f)))));
    }
    let info = ctl.info();
    let model = info.model.map(|m| format!(" — {} {}", m.name, m.edition)).unwrap_or_default();
    eprintln!("{}{model}", info.transport);

    let result = (|| -> CliResult<u8> {
        if a[0] == "batch" {
            // One session for several commands, so the controller sees one connect and one knock-back.
            if args.len() < 2 {
                return Err("batch needs at least one command".into());
            }
            for line in &args[1..] {
                let cmd: Vec<String> = line.split_whitespace().map(String::from).collect();
                if cmd.is_empty() {
                    continue;
                }
                eprintln!("== {line}");
                match run_device_command(&mut ctl, &cmd)? {
                    None => return Err(format!("unknown command in batch: {line}").into()),
                    Some(0) => {}
                    Some(rc) => return Ok(rc),
                }
            }
            return Ok(0);
        }
        match run_device_command(&mut ctl, args)? {
            Some(rc) => Ok(rc),
            None => {
                println!("{USAGE}");
                Ok(2)
            }
        }
    })();
    end_session(ctl, o.restore);
    result
}

fn main() -> ExitCode {
    let mut o = Options {
        sim: false,
        sim_pid: 0x109B,
        device: None,
        allow_writes: false,
        unverified: false,
        verbose: false,
        restore: true,
    };
    let mut args = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--sim" => o.sim = true,
            "--sim-pid" => match it.next().and_then(|v| u16::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
                Some(pid) => {
                    o.sim = true;
                    o.sim_pid = pid;
                }
                None => {
                    eprintln!("--sim-pid needs a hex product id");
                    return ExitCode::from(2);
                }
            },
            "--device" => o.device = it.next(),
            "--allow-writes" => o.allow_writes = true,
            "--unverified-layout" => o.unverified = true,
            "--no-restore" => o.restore = false,
            "-v" | "--verbose" => o.verbose = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("bulwark-cli {}", bulwark_core::VERSION);
                return ExitCode::SUCCESS;
            }
            _ => args.push(a),
        }
    }
    if args.is_empty() {
        println!("{USAGE}");
        return ExitCode::from(2);
    }
    let rc = match run(&mut o, &args) {
        Ok(rc) => rc,
        Err(CliError::Refused(why)) => {
            eprintln!("refused: {why}");
            if why.contains("read-only") {
                eprintln!("(use --allow-writes to change the controller)");
            }
            3
        }
        Err(CliError::Other(e)) => {
            eprintln!("error: {e}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    ExitCode::from(rc)
}
