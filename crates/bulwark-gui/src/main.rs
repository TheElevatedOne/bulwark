//! bulwark: GTK 4 configuration tool for GameSir G7-family controllers.

#![allow(clippy::needless_range_loop, clippy::type_complexity)]

mod app;
mod art;
mod pages;
mod widgets;

use app::{build_window, App, Options};
use bulwark_core::jsonx::{as_int, JsonExt};
use gtk::glib;
use gtk::prelude::*;
use gtk::{gio, graphene};
use serde_json::json;
use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

const APP_ID: &str = "io.github.theelevatedone.bulwark";
const STYLESHEET: &str = include_str!("../../../data/bulwark.css");

const USAGE: &str = "Usage: bulwark [options]
  --dry-run            use a simulated G7 Pro instead of the USB controller
  --sim-pid HEX        simulate another model (e.g. 1010 for a G7 SE), implies --dry-run
  --read-only          never send commands that change the controller
  --allow-writes       allow commands that change a real controller (default: read-only)
  --unverified-layout  read/write profiles on real hardware with the unverified byte layout
  --page NAME          open on a page (overview, buttons, sticks, motion, triggers, vibration, test)
  --screenshot FILE    render the window to a PNG (implies --dry-run) and quit
  --render-art FILE [SCHEME] [WIDTH]
                       draw only the controller illustration to a PNG (no display needed) and quit
  --self-test          exercise the GUI against the simulator without showing it; exit 77 without a display
  -h, --help           show this help
  -V, --version        show the version";

fn load_css() {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let p = gtk::CssProvider::new();
    p.load_from_string(STYLESHEET);
    // Above USER priority: pywal-style user stylesheets (~/.config/gtk-4.0) style every `button`, which would turn
    // the flat tabs back into filled buttons. Our rules only target Bulwark's own classes and use theme colours.
    gtk::style_context_add_provider_for_display(&display, &p, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
}

/// Builds the window against the simulator without showing it and exercises the main paths.
fn self_test(app: &Rc<App>) -> u8 {
    let failures = Cell::new(0);
    let check = |ok: bool, what: &str| {
        if !ok {
            eprintln!("self-test: FAILED {what}");
            failures.set(failures.get() + 1);
        }
    };
    build_window(app);
    app.connect();
    check(app.connected(), "connect to simulator");
    if !app.connected() {
        return 1;
    }
    check(app.model.borrow().from_device[1], "profile 1 read");
    *app.model.borrow_mut().profile().at("BasicInfo").at("extend").at("xinputAbxyChange") = json!(true); // no byte known
    app.model_changed();
    check(!app.unwritable_edits().is_empty(), "unmapped edit is flagged");
    app.revert();
    {
        let mut m = app.model.borrow_mut();
        *m.profile().at("BasicInfo").at("motor").at("leftMotor") = json!(1);
        *m.profile().at("BasicInfo").at("ProfileName") = json!("Test");
    }
    app.model_changed();
    check(app.dirty(1) && app.unwritable_edits().is_empty(), "edit marks profile dirty");
    app.apply();
    check(!app.dirty(1), "apply clears dirty");
    let left = app
        .ctl
        .borrow_mut()
        .as_mut()
        .and_then(|c| c.read_profile(1, None).ok())
        .and_then(|p| as_int(&p["BasicInfo"]["motor"]["leftMotor"]));
    check(left == Some(1), "apply reaches the device");
    app.select_slot(5);
    check(app.model.borrow().slot == 5 && app.model.borrow().from_device[5], "shift layer read");
    app.select_slot(2);
    app.activate_slot();
    check(app.model.borrow().active_slot == Some(2), "activate profile 2");
    for _ in 0..20 {
        if let Some(c) = app.ctl.borrow_mut().as_mut() {
            let _ = c.pump(1);
        }
    }
    check(app.input_seen.get(), "input reports");
    app.disconnect(None);
    check(!app.connected(), "disconnect");
    if let Some(w) = app.window.get() {
        w.destroy();
    }
    let ok = failures.get() == 0;
    println!("self-test: {}", if ok { "ok" } else { "failed" });
    if ok {
        0
    } else {
        1
    }
}

fn take_screenshot(app: &Rc<App>, attempts: u32) {
    let Some(w) = app.window.get() else { return };
    // Live pages (button test) relayout on every input tick, which can leave no frame to snapshot: freeze the
    // updates and retry a few times before giving up.
    if let Some(id) = app.pump_source.borrow_mut().take() {
        id.remove();
    }
    let (width, height) = (w.width(), w.height());
    let paintable = gtk::WidgetPaintable::new(Some(w));
    let snap = gtk::Snapshot::new();
    paintable.snapshot(&snap, width as f64, height as f64);
    let node = snap.to_node();
    if node.is_none() && attempts < 10 {
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(100), move || take_screenshot(&app, attempts + 1));
        return;
    }
    let path = app.opt.screenshot.clone().unwrap_or_default();
    let result = match (node, w.native().and_then(|n| n.renderer())) {
        (Some(node), Some(renderer)) => {
            let rect = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
            let tex = renderer.render_texture(&node, Some(&rect));
            tex.save_to_png(&path).map_err(|e| e.to_string())
        }
        (None, _) => Err("empty render node".into()),
        (_, None) => Err("no renderer".into()),
    };
    match &result {
        Ok(()) => eprintln!("screenshot {path}: written ({width}x{height})"),
        Err(e) => eprintln!("screenshot {path}: failed ({e})"),
    }
    app.gtk_app.quit();
}

fn activate(app: &Rc<App>) {
    if let Some(w) = app.window.get() {
        w.present();
        return;
    }
    load_css();
    app.load_settings();
    let win = build_window(app);
    if app.opt.dry_run {
        app.connect();
    } else {
        app.disconnect(None); // starts watching for controllers, does not claim one
    }
    app.status(
        if app.opt.dry_run {
            "simulator: nothing is sent to a real controller"
        } else {
            "press Connect to configure the controller (it is released again on Disconnect)"
        },
        false,
    );
    app.refresh_all();
    win.present();
    if app.opt.screenshot.is_some() {
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(900), move || take_screenshot(&app, 0));
    }
}

fn parse_args() -> Result<Options, ExitCode> {
    let mut o = Options { sim_pid: 0x109B, ..Default::default() };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dry-run" => o.dry_run = true,
            "--sim-pid" => {
                let Some(pid) = it.next().and_then(|v| u16::from_str_radix(v.trim_start_matches("0x"), 16).ok()) else {
                    eprintln!("--sim-pid needs a hex product id");
                    return Err(ExitCode::from(2));
                };
                o.dry_run = true;
                o.sim_pid = pid;
            }
            "--read-only" => o.read_only = true,
            "--allow-writes" => o.allow_writes = true,
            "--unverified-layout" => o.unverified_layout = true,
            "--page" => o.page = it.next().cloned(),
            "--screenshot" => {
                o.screenshot = it.next().cloned();
                o.dry_run = true;
            }
            "--self-test" => {
                o.self_test = true;
                o.dry_run = true;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Err(ExitCode::SUCCESS);
            }
            "-V" | "--version" => {
                println!("bulwark {}", bulwark_core::VERSION);
                return Err(ExitCode::SUCCESS);
            }
            _ => {
                eprintln!("unknown option {a}");
                eprintln!("{USAGE}");
                return Err(ExitCode::from(2));
            }
        }
    }
    Ok(o)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // --render-art OUT.png [SCHEME] [WIDTH]: draw only the controller illustration (no display needed).
    if args.get(1).map(String::as_str) == Some("--render-art") {
        let Some(out) = args.get(2) else {
            eprintln!("--render-art needs an output file");
            return ExitCode::from(2);
        };
        let scheme = args.get(3).map_or("Black-Red", String::as_str);
        let width = args.get(4).and_then(|w| w.parse().ok()).unwrap_or(900);
        return match art::render_to_png(out, scheme, width) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("render-art: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let opt = match parse_args() {
        Ok(o) => o,
        Err(code) => return code,
    };
    glib::set_prgname(Some(app::WINDOW_CLASS));
    glib::set_application_name("Bulwark");

    if opt.self_test {
        if gtk::init().is_err() {
            println!("self-test: no display, skipped");
            return ExitCode::from(77);
        }
        let gapp = gtk::Application::new(Some(&format!("{APP_ID}.selftest")), gio::ApplicationFlags::NON_UNIQUE);
        let _ = gapp.register(None::<&gio::Cancellable>);
        let app = App::new(opt, gapp);
        return ExitCode::from(self_test(&app));
    }

    let gapp = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    let app = App::new(opt, gapp.clone());
    {
        let app = app.clone();
        gapp.connect_activate(move |_| activate(&app));
    }
    let rc = gapp.run_with_args(&args[..1]);
    app.end_session(false); // releases the interface, re-attaches the kernel driver, restores app mode (blocking)
    app.join_restore();
    if rc == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

