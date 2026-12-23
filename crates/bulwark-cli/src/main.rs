//! bulwark-cli: command line access to GameSir G7-family controllers.

mod bridge;
mod live;

use bulwark_core::codec::{decode_profile, encode_profile};
use bulwark_core::backup;
use bulwark_core::devices::{device_table, link_name, Link, Product};
use bulwark_core::gip::{self, Frame};
use bulwark_core::hex::{from_hex, to_hex};
use bulwark_core::jsonx::{dump_pretty, str_of};
use bulwark_core::profile::{default_profile, import_profile, normalize_profile, slot_name};
use bulwark_core::light::{decode_light, encode_light, parse_color, Lamp, LampEffect, DOCK_BRIGHTNESS_STEPS, LAMP_SPEEDS};
use bulwark_core::names::usb_mode_name;
use bulwark_core::protocol::{self, firmware_name};
use bulwark_core::usb::{scan_usb, stay_in_app_mode, UsbMode};
use bulwark_core::{open_simulated_controller, open_usb_controller, Controller, ControllerOptions, Error};
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = r#"Usage: bulwark-cli [options] <command> [args]

Options:
  --sim               use the built-in simulated G7 Pro instead of USB
  --sim-pid PID       simulate another model (hex, e.g. 1010 for a G7 SE)
  --device PATH       USB bus path from `list` (default: first controller)
  --read-only         refuse every command that changes the controller
  --allow-writes      also let `raw` send commands that change the controller
  --unverified-layout allow profile writes even if the layout is marked unverified
  --no-backup         do not save a backup before a command that changes settings
  -v, --verbose       print every GIP frame
  -h, --help          show this help
  -V, --version       show the version

Controller:
  list                         list GameSir USB devices and their mode (does not claim them)
  status                       firmware, battery, active profile and USB mode
  monitor [SECONDS] [--json]   live sticks, triggers, buttons, gyro, accelerometer and battery, until Ctrl+C
  calibrate WHAT               guided calibration of triggers, sticks, both or motion. Stored only when every part
                               passed; Ctrl+C keeps the old calibration
  usb-mode [standard|advanced] show or set the mode the controller uses when no program configures it. It refuses
                               this if the mode was picked on the controller (hold View + X for 3 seconds)
  bridge [SECONDS] [log] [--no-motion]
                               virtual gamepad with the back paddles (L4 R4 L5 R5), M and Share, and a motion
                               sensor device, until Ctrl+C. `log` prints every button change

Profiles (N = 1-4, 5 = Shift layer):
  profile dump N [FILE]        read a profile as JSON
  profile write N FILE         write a JSON profile (a profile from the vendor app's export works too)
  profile switch N             make a profile the active one
  profile save N FILE.bin      save the raw 480-byte image
  profile restore N FILE.bin   write a raw image back
  profile image N              hex dump of the raw image
  profile default              print the default G7 Pro profile
  profile check FILE           validate a JSON profile and print what had to be fixed

Light and dock:
  light                        show the light around the Xbox button
  light off|steady|breathe|cycle [COLOUR] [SPEED]
                               change it. COLOUR is RRGGBB, e.g. ff8000; SPEED is 1 to 18
  dock                         show the charging dock settings
  dock auto on|off             turn off on the dock, turn on when taken off
  dock sleep MINUTES           2.4 GHz: switch off after this time without input
  dock led on|off              dock light
  dock brightness N            dock light: 0, 25, 50, 75 or 100 percent
  light json                   everything in the light region as JSON
  light write FILE.json        change it that way; what the file leaves out stays
  light save|restore FILE.bin  the raw 511-byte region

Backup:
  backup DIR                   save everything the controller stores (profiles, Shift layer, lights, dock)
  restore DIR                  write a backup back. Commands that change settings save one first, below
                               ~/.local/state/bulwark/backups

Tools:
  batch "CMD" ["CMD"...]       run several commands in one session, e.g. batch "status" "profile dump 1 p1.json"
  rumble [LT RT L R MS]        vibration test (0-100 each, default 0 0 50 50 500)
  app-mode                     switch a controller in standard or advanced mode to app mode
  xinput-mode                  leave app mode for the controller's own standard or advanced mode. Standard mode is
                               no gamepad with the xone driver installed; app-mode brings it back
  dongle-guard [--power-cycle] root service for the 2.4 GHz dongle (bulwark-dongle-guard.service): finds it on
                               any port, keeps kernel drivers off its app mode and serves the pad as a virtual
                               gamepad while it is in app mode. --power-cycle: cut the port's power instead
                               to get the plain gamepad back (drops the pad's radio link)
  models                       print the known device table
  codec decode IMAGE.bin       offline: decode a 480-byte profile image to JSON
  codec encode JSON BASE OUT   offline: encode a JSON profile onto a base image, write OUT
  read REGION ADDR LEN         raw range read (hex region/address), e.g. `read 20 01F6 4`
  raw HEX...                   send one GIP 0x0F payload and print the reply
  sniff [SECONDS]              print every frame the controller sends (default 5)

FILE may be - for standard input.

A command takes the controller away from games while it runs (the kernel driver xone/xpad is detached). Afterwards the
controller restarts and is back about three seconds later. If a change was interrupted, run the same command again."#;

/// Errors of one command: a refusal (exit 3) or anything else (exit 1).
enum CliError {
    Refused(String),
    Other(String),
}

impl From<Error> for CliError {
    fn from(e: Error) -> Self {
        match e {
            Error::Refused(s) => CliError::Refused(s),
            Error::Transport(s) | Error::NoReply(s) => CliError::Other(s),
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
    move |d, t| eprint!("\r{verb} {d}/{t}{}", if d == t { "\n" } else { "" })
}

fn on_off(s: &str) -> CliResult<bool> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("on or off, not {s}").into()),
    }
}

/// What a command does to the controller, so that nobody needs a flag for a command that exists to change it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Effect {
    /// Reads, or only offline work
    Query,
    /// Switches something, but overwrites no settings
    Change,
    /// Overwrites settings: a backup comes first
    Overwrite,
}

fn lamp_effect_name(e: LampEffect) -> &'static str {
    match e {
        LampEffect::Off => "off",
        LampEffect::Steady => "steady",
        LampEffect::Breathe => "breathe",
        LampEffect::Cycle => "cycle",
    }
}

/// `light EFFECT [COLOUR] [SPEED]`
fn change_lamp(l: &mut Lamp, effect: &str, how: &[&str]) -> Result<(), String> {
    let all = [LampEffect::Off, LampEffect::Steady, LampEffect::Breathe, LampEffect::Cycle];
    l.effect = all
        .into_iter()
        .find(|e| lamp_effect_name(*e) == effect)
        .ok_or("usage: light [off|steady|breathe|cycle [COLOUR] [SPEED] | json | write FILE | save FILE | restore FILE]")?;
    for arg in how {
        match (parse_color(arg), arg.parse()) {
            (Some(c), _) => l.color = c,
            (None, Ok(speed)) if LAMP_SPEEDS.contains(&speed) => l.speed = speed,
            _ => return Err(format!("{arg}: neither a colour (RRGGBB) nor a speed (1 to 18)")),
        }
    }
    Ok(())
}

fn effect(a: &[&str]) -> Effect {
    match a {
        ["batch", cmds @ ..] => {
            let one = |c: &&str| effect(&c.split_whitespace().collect::<Vec<_>>());
            cmds.iter().map(one).max().unwrap_or(Effect::Query)
        }
        ["profile", "write" | "restore", ..] | ["dock", _, ..] => Effect::Overwrite,
        ["light", "write" | "restore" | "off" | "steady" | "breathe" | "cycle", ..] => Effect::Overwrite,
        ["restore", ..] => Effect::Overwrite,
        ["profile", "switch", ..] | ["profile-index", _, ..] | ["usb-mode", _, ..] => Effect::Change,
        ["calibrate", ..] | ["xinput-mode", ..] => Effect::Change,
        _ => Effect::Query,
    }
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
        ["status" | "info", ..] => {
            let stream = live::Stream::follow(ctl)?;
            println!("firmware    {}", firmware_name(&ctl.read_version()?));
            if let Some(s) = stream.next(ctl, &mut 0)? {
                println!("battery     {} %{}", s.battery, if s.charging { ", charging" } else { "" });
            }
            if let Some(slot) = ctl.read_profile_index()?.filter(|i| (1..=5).contains(i)) {
                let name = ctl.read_profile(slot, None)?["BasicInfo"]["ProfileName"].clone();
                let name = Some(str_of(&name)).filter(|n| !n.is_empty()).map(|n| format!(" ({n})"));
                println!("profile     {}{}", slot_name(slot), name.unwrap_or_default());
            }
            if let Some(m) = ctl.read_usb_mode()? {
                println!(
                    "USB mode    {}{}, now in {}",
                    usb_mode_name(m.stored),
                    if m.forced { ", picked on the controller" } else { "" },
                    usb_mode_name(m.running)
                );
            }
        }
        ["usb-mode", rest @ ..] => {
            let m = match rest.first() {
                None => ctl.read_usb_mode()?.ok_or("this firmware does not report its USB mode")?,
                Some(&"standard") => ctl.set_usb_mode(0x06, 0x00)?,
                Some(&"advanced") => ctl.set_usb_mode(0x08, 0x00)?,
                Some(_) => return Err("usage: usb-mode [standard|advanced]".into()),
            };
            println!("{}{}", usb_mode_name(m.stored), if m.forced { ", picked on the controller" } else { "" });
        }
        ["monitor", rest @ ..] => {
            let secs = rest.iter().find_map(|s| s.parse::<u64>().ok()).unwrap_or(0);
            live::monitor(ctl, secs, rest.contains(&"--json"))?;
        }
        ["backup", dir, ..] => {
            backup::save(ctl, Path::new(dir))?;
            eprintln!("saved to {dir}");
        }
        ["restore", dir, ..] => {
            backup::load(Path::new(dir))?; // complain about a missing file before anything is written
            backup::restore(ctl, Path::new(dir), Some(&mut progress("writing")))?;
            eprintln!("restored from {dir}");
        }
        ["profile", "switch", n, ..] => {
            let slot = parse_slot(n)?;
            ctl.switch_profile(slot)?;
            println!("{}", slot_name(slot));
        }
        ["profile-index", rest @ ..] => {
            if let Some(n) = rest.first() {
                ctl.switch_profile(parse_slot(n)?)?;
            }
            println!("{}", ctl.read_profile_index()?.map_or(-1, |i| i as i64));
        }
        ["profile", "dump", n, rest @ ..] => {
            let p = ctl.read_profile(parse_slot(n)?, None)?;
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
            eprintln!("{} is written", slot_name(slot));
        }
        ["xinput-mode", ..] => {
            ctl.leave_app_mode()?; // takes effect when the session ends
        }
        ["profile", "restore", n, file, ..] => {
            let slot = parse_slot(n)?;
            let raw = read_file(file)?;
            ctl.write_profile_image(slot, &raw, Some(&mut progress("writing")))?;
            eprintln!("{} is restored", slot_name(slot));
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
            ctl.write_light_image(&raw, Some(&mut progress("writing")))?;
            eprintln!("light region restored");
        }
        ["light", "write", file, ..] => {
            let j: serde_json::Value = serde_json::from_str(&read_text(file)?).map_err(|e| format!("{file}: {e}"))?;
            let image = encode_light(&j, &ctl.read_light(None)?)?;
            ctl.write_light_image(&image, Some(&mut progress("writing")))?;
            eprintln!("light region written");
        }
        ["light", "json", ..] => {
            let light = ctl.read_light(None)?;
            println!("{}", dump_pretty(&decode_light(&light).ok_or("the light region is too short")?));
        }
        ["light", rest @ ..] => {
            let mut lights = ctl.read_lights()?;
            if let [effect, how @ ..] = rest {
                change_lamp(&mut lights.lamp, effect, how)?;
                ctl.write_lights(lights)?;
                lights = ctl.read_lights()?;
            }
            let l = lights.lamp;
            println!("effect        {}", lamp_effect_name(l.effect));
            if matches!(l.effect, LampEffect::Steady | LampEffect::Breathe) {
                println!("colour        {}", to_hex(&l.color, None));
            }
            if matches!(l.effect, LampEffect::Breathe | LampEffect::Cycle) {
                println!("speed         {}", l.speed);
            }
        }
        ["dock", rest @ ..] => {
            let mut lights = ctl.read_lights()?;
            let d = &mut lights.dock;
            match rest {
                [] => {}
                ["auto", v, ..] => d.auto_on_off = on_off(v)?,
                ["led", v, ..] => d.led = on_off(v)?,
                ["sleep", n, ..] => {
                    d.sleep_minutes = u8::try_from(parse_num(n, 10)?)
                        .ok()
                        .filter(|m| (1..=60).contains(m))
                        .ok_or("the sleep time is 1 to 60 minutes")?
                }
                ["brightness", n, ..] => {
                    d.brightness = u8::try_from(parse_num(n, 10)?)
                        .ok()
                        .filter(|b| DOCK_BRIGHTNESS_STEPS.contains(b))
                        .ok_or("the dock brightness is 0, 25, 50, 75 or 100")?
                }
                _ => return Err("usage: dock [auto on|off | sleep MINUTES | led on|off | brightness N]".into()),
            }
            let d = *d;
            if !rest.is_empty() {
                ctl.write_lights(lights)?;
            }
            println!("auto on/off   {}", if d.auto_on_off { "on" } else { "off" });
            println!("sleep after   {} min", d.sleep_minutes);
            println!("light         {}, {} %", if d.led { "on" } else { "off" }, d.brightness);
        }
        ["calibrate", what, ..] => {
            let mask = match *what {
                "triggers" => protocol::CALIBRATE_TRIGGERS,
                "sticks" => protocol::CALIBRATE_STICKS,
                "both" => protocol::CALIBRATE_TRIGGERS | protocol::CALIBRATE_STICKS,
                "motion" => protocol::CALIBRATE_MOTION,
                _ => return Err("usage: calibrate triggers|sticks|both|motion".into()),
            };
            return Ok(Some(if live::calibrate(ctl, mask, 3)? { 0 } else { 1 }));
        }
        ["bridge", rest @ ..] => {
            let secs = rest.iter().find_map(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let o = bridge::Options { log: rest.contains(&"log"), motion: !rest.contains(&"--no-motion") };
            bridge::run(ctl, secs, o)?;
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
            let mut v = [0i64, 0, 50, 50, 500];
            for (i, s) in rest.iter().take(5).enumerate() {
                v[i] = parse_num(s, 10)?;
            }
            let b = |x: i64| x.clamp(0, 100) as u8;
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

/// Ends the USB session and waits until the system has its gamepad back.
fn end_session(ctl: Controller) {
    if !ctl.app_session_started() || ctl.info().simulated {
        return;
    }
    eprint!("giving the controller back…");
    match ctl.close() {
        Ok(()) => eprintln!(" done"),
        Err(e) => eprintln!(" {e}"),
    }
}

struct Options {
    sim: bool,
    sim_pid: u16,
    device: Option<String>,
    allow_writes: bool,
    read_only: bool,
    backup: bool,
    unverified: bool,
    verbose: bool,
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
                stay_in_app_mode(c)?;
                println!("the controller at {} is in app mode", c.path);
                return Ok(0);
            }
            println!("no controller in standard or advanced mode found (see `list`)");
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
                            let r = bridge::run_until(&mut ctl, 0, bridge::Options::default(), &mut || guard.wanted_elsewhere());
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

    let effect = effect(&a);
    let writable = !o.read_only && (o.allow_writes || effect > Effect::Query);
    let mut ctl = if o.sim {
        open_simulated_controller(!writable, o.sim_pid, false)
    } else {
        let opts = ControllerOptions { allow_unverified_profile_writes: o.unverified, ..Default::default() };
        // A controller in standard or advanced mode is switched to app mode first, as the vendor app does.
        match open_usb_controller(writable, o.device.as_deref(), opts) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("error: {e}");
                return Ok(1);
            }
        }
    };
    if o.verbose {
        ctl.set_frame_handler(Some(Box::new(|f: &Frame| eprintln!("<< {}", gip::describe(f)))));
    }
    let info = ctl.info();
    let model = info.model.map(|m| format!(" — {} {}", m.name, m.edition)).unwrap_or_default();
    eprintln!("{}{model}", info.transport);

    let result = (|| -> CliResult<u8> {
        if effect == Effect::Overwrite && writable && o.backup && !o.sim {
            eprintln!("backup: {}", backup::save_automatic(&mut ctl)?.display());
        }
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
    end_session(ctl);
    result
}

fn main() -> ExitCode {
    let mut o = Options {
        sim: false,
        sim_pid: 0x109B,
        device: None,
        allow_writes: false,
        read_only: false,
        backup: true,
        unverified: false,
        verbose: false,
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
            "--read-only" => o.read_only = true,
            "--no-backup" => o.backup = false,
            "--unverified-layout" => o.unverified = true,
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
            eprintln!("{why}");
            if why.contains("read-only") {
                eprintln!("(raw commands that change the controller need --allow-writes)");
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
