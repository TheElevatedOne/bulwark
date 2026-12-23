//! bulwark: GTK 4 configuration tool for GameSir G7-family controllers.

#![allow(clippy::needless_range_loop, clippy::type_complexity)]

mod app;
mod art;
mod dialogs;
mod pages;
mod widgets;

use app::{build_window, App, Options};
use bulwark_core::jsonx::{as_int, JsonExt};
use bulwark_core::light::{Lamp, LampEffect};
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
  --read-only          never change the controller
  --unverified-layout  write profiles even if the byte layout is marked unverified
  --page NAME          open on a page (home, buttons, sticks, triggers, motion, vibration, lights, controller, test)
  --screenshot FILE    render the window to a PNG (implies --dry-run) and quit
  --render-art FILE [SCHEME] [WIDTH]
                       draw only the controller illustration to a PNG (no display needed) and quit
  --self-test          exercise the GUI against the simulator without showing it; exit 77 without a display
  --self-test-device   the same path with the real controller: renames profile 4, checks it and puts it back
  -h, --help           show this help
  -V, --version        show the version";

fn load_css() {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let p = gtk::CssProvider::new();
    p.load_from_string(STYLESHEET);
    gtk::style_context_add_provider_for_display(&display, &p, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

/// Runs the main loop until the current job has ended.
fn wait_for_job(app: &App) {
    while app.busy() {
        glib::MainContext::default().iteration(true);
    }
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
    check(app.busy(), "connecting runs in the background");
    wait_for_job(app);
    check(app.connected(), "connect to simulator");
    if !app.connected() {
        return 1;
    }
    check(app.model.borrow().slot == 1 && !app.dirty(1), "profile 1 read");
    *app.model.borrow_mut().profile().at("BasicInfo").at("extend").at("noSuchSetting") = json!(true);
    app.model_changed();
    check(!app.unwritable_edits().is_empty(), "an edit without a place on the controller is flagged");
    app.revert();
    check(!app.dirty(1), "revert");
    {
        let mut m = app.model.borrow_mut();
        *m.profile().at("BasicInfo").at("motor").at("leftMotor") = json!(1);
        *m.profile().at("BasicInfo").at("ProfileName") = json!("Test");
        *m.profile().at("Motion").at("Tilt").at("activateBehavior") = json!(3);
    }
    app.model_changed();
    check(app.dirty(1) && app.unwritable_edits().is_empty(), "edit marks profile dirty");
    app.apply();
    wait_for_job(app);
    check(!app.dirty(1), "apply clears dirty");
    let stored = |app: &App| {
        let mut ctl = app.ctl.borrow_mut();
        let ctl = ctl.as_mut()?;
        let p = ctl.read_profile(1, None).ok()?;
        Some((as_int(&p["BasicInfo"]["motor"]["leftMotor"])?, ctl.sessions_renewed()))
    };
    let after = stored(app);
    check(after.is_some_and(|s| s.0 == 1), "apply reaches the device");
    check(after.is_some_and(|s| s.1 == 0), "without a restart of the controller");
    app.scope.set(pages::Scope::Lights);
    let mut lights = app.model.borrow().lights;
    lights.dock.sleep_minutes = 15;
    lights.lamp = Lamp { effect: LampEffect::Breathe, color: [255, 0, 0], speed: 4 };
    app.model.borrow_mut().lights = lights;
    app.apply();
    wait_for_job(app);
    check(app.model.borrow().lights_on_device == Some(lights), "light and dock settings");
    app.scope.set(pages::Scope::Profile);
    app.select_slot(5);
    check(app.model.borrow().slot == 5, "shift layer selected");
    app.select_slot(2);
    app.activate_slot();
    wait_for_job(app);
    check(app.model.borrow().active_slot == Some(2), "activate profile 2");
    for _ in 0..20 {
        if let Some(c) = app.ctl.borrow_mut().as_mut() {
            let _ = c.pump(1);
        }
    }
    check(app.live().input_seen && app.live().reports > 0, "input and stream reports");
    app.disconnect(None);
    wait_for_job(app);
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

/// Connects to the real controller, changes the name of profile 4, puts it back and disconnects.
fn self_test_device(app: &Rc<App>) -> u8 {
    build_window(app);
    app.connect();
    wait_for_job(app);
    let text = |app: &App| app.w.get().map(|w| w.status_label.text().to_string()).unwrap_or_default();
    if !app.connected() {
        eprintln!("self-test: {}", text(app));
        return 1;
    }
    app.select_slot(4);
    let image = app.ctl.borrow_mut().as_mut().and_then(|c| c.read_profile_image(4, None).ok());
    let old = app.model.borrow_mut().profile()["BasicInfo"]["ProfileName"].clone();
    let mut ok = true;
    for name in [json!("Bulwark self-test"), old] {
        *app.model.borrow_mut().profile().at("BasicInfo").at("ProfileName") = name;
        app.model_changed();
        app.apply();
        wait_for_job(app);
        eprintln!("self-test: {}", text(app));
        ok &= app.connected() && !app.dirty(4);
    }
    // The first change also fills in what the factory image leaves out (codec.rs).
    let restored = image.zip(app.ctl.borrow_mut().as_mut()).map(|(image, c)| c.write_profile_image(4, &image, None));
    ok &= matches!(restored, Some(Ok(())));
    app.disconnect(None);
    wait_for_job(app);
    eprintln!("self-test: {}", text(app));
    println!("self-test: {}", if ok { "ok" } else { "failed" });
    !ok as u8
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
    if app.window.get().is_some() {
        return app.reopen();
    }
    load_css();
    app.load_settings();
    let win = build_window(app);
    if app.opt.dry_run {
        app.connect();
    } else {
        app.status("Plug the controller in with its cable or switch it on", false);
        app.start_scan(); // connects as soon as there is one
    }
    app.refresh_all();
    win.present();
    if app.opt.screenshot.is_some() {
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_millis(1200), move || take_screenshot(&app, 0));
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
            "--self-test-device" => {
                o.self_test = true;
                o.test_device = true;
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
        return ExitCode::from(if app.opt.test_device { self_test_device(&app) } else { self_test(&app) });
    }

    // One window per user for the real controller; the simulator does not get in its way.
    let flags = if opt.dry_run { gio::ApplicationFlags::NON_UNIQUE } else { gio::ApplicationFlags::default() };
    let gapp = gtk::Application::new(Some(APP_ID), flags);
    let app = App::new(opt, gapp.clone());
    {
        let app = app.clone();
        gapp.connect_activate(move |_| activate(&app));
    }
    let rc = gapp.run_with_args(&args[..1]);
    // Normally App::quit() has ended the session by now; this is for a main loop that ended some other way.
    if let Some(c) = app.ctl.borrow_mut().take() {
        let _ = c.close();
    }
    if rc == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

