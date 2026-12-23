//! GUI state: connection, profiles, background jobs, the main window and its actions.

use crate::art::{art_colors_for, ArtColors};
use crate::dialogs::CalibrationDialog;
use crate::pages::{self, Scope};
use crate::widgets::{glyph, Binder};
use bulwark_core::backup;
use bulwark_core::codec::unwritable_changes;
use bulwark_core::devices::{link_name, Product};
use bulwark_core::gip::{self, Frame};
use bulwark_core::jsonx::{as_int, json_eq, str_of, Json, JsonExt};
use bulwark_core::light::Lights;
use bulwark_core::profile::{
    default_profile, export_profile, import_profile, normalize_profile, slot_name, PROFILE_SLOTS, SHIFT_SLOT,
};
use bulwark_core::protocol::{cmd, parse_input_report, parse_stream_report, InputState, StreamState, UsbModeStatus};
use bulwark_core::usb::{scan_usb, UsbCandidate, UsbMode};
use bulwark_core::{open_simulated_controller, open_usb_controller, Controller, ControllerOptions};
use gtk::glib::{self, ControlFlow, Propagation, SourceId};
use gtk::prelude::*;
use gtk::{gio, Align, Orientation};
use serde_json::json;
use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type Get = Rc<dyn Fn(&App) -> i64>;
pub type Set = Rc<dyn Fn(&App, i64)>;
pub type Pred = Rc<dyn Fn(&App) -> bool>;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// use the simulator
    pub dry_run: bool,
    /// never change the controller
    pub read_only: bool,
    pub unverified_layout: bool,
    pub self_test: bool,
    /// the self-test uses the real controller
    pub test_device: bool,
    /// write a PNG of the window and quit
    pub screenshot: Option<String>,
    /// page to show first
    pub page: Option<String>,
    pub sim_pid: u16,
}

/// The settings and view state the widgets are bound to.
pub struct Model {
    /// Edited copies, index 1..5 (5 = Shift layer).
    pub profiles: Vec<Json>,
    /// Last read from / written to the device.
    pub on_device: Vec<Json>,
    pub slot: usize,
    pub active_slot: Option<usize>,
    pub lights: Lights,
    pub lights_on_device: Option<Lights>,
    pub usb_mode: Option<UsbModeStatus>,
    /// e.g. "0255"; empty when unknown
    pub firmware: String,
    /// Controller drawing: "Automatic" (from the connected edition) or a name from ART_SCHEME_NAMES.
    pub art_scheme: String,
    // sub-page selectors
    pub stick_side: &'static str,
    pub trigger_side: &'static str,
    pub motion_side: &'static str,
}

impl Model {
    fn new() -> Self {
        let d = default_profile(Product::G7Pro);
        Model {
            profiles: vec![d.clone(); PROFILE_SLOTS + 1],
            on_device: vec![d; PROFILE_SLOTS + 1],
            slot: 1,
            active_slot: None,
            lights: Lights::default(),
            lights_on_device: None,
            usb_mode: None,
            firmware: String::new(),
            art_scheme: "Automatic".into(),
            stick_side: "Left",
            trigger_side: "L2",
            motion_side: "Aim",
        }
    }

    pub fn profile(&mut self) -> &mut Json {
        &mut self.profiles[self.slot]
    }

    /// The value at a '/'-separated path in the current profile, created if missing. `$stick`, `$trigger` and
    /// `$motion` stand for the side picked on the sticks, triggers and motion pages.
    pub fn resolve(&mut self, path: &str) -> &mut Json {
        let (stick, trigger, motion) = (self.stick_side, self.trigger_side, self.motion_side);
        let mut v = &mut self.profiles[self.slot];
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let key = match part {
                "$stick" => stick,
                "$trigger" => trigger,
                "$motion" => motion,
                p => p,
            };
            v = v.at(key);
        }
        v
    }

    pub fn dirty(&self, s: usize) -> bool {
        !json_eq(&self.profiles[s], &self.on_device[s])
    }

    pub fn lights_dirty(&self) -> bool {
        self.lights_on_device.is_some_and(|l| l != self.lights)
    }

    /// The name stored in the profile, or "Profile 1".
    pub fn title(&self, s: usize) -> String {
        let name = str_of(&self.profiles[s]["BasicInfo"]["ProfileName"]).trim().to_string();
        if name.is_empty() || s == SHIFT_SLOT {
            slot_name(s)
        } else {
            name
        }
    }
}

/// What the controller sent last. The frame handler fills it on whatever thread the controller is on.
#[derive(Default, Clone, Copy)]
pub struct Live {
    pub input: InputState,
    pub input_seen: bool,
    pub stream: StreamState,
    /// Number of stream reports so far; 0 = this controller does not send the stream.
    pub reports: u64,
    /// The active profile was changed on the controller.
    pub profile_changed: bool,
}

fn follow(ctl: &mut Controller, live: Arc<Mutex<Live>>) {
    ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
        let mut l = live.lock().unwrap();
        match f.id {
            gip::VENDOR_REPLY if f.payload.first() == Some(&cmd::NOTIFY) => l.profile_changed = true,
            gip::VENDOR_REPLY => {
                if let Some(s) = parse_stream_report(&f.payload) {
                    l.stream = s;
                    l.reports += 1;
                }
            }
            gip::INPUT => l.input_seen |= parse_input_report(&f.payload, &mut l.input),
            gip::GUIDE_KEY => l.input.guide = f.payload.first().is_some_and(|v| *v != 0),
            _ => {}
        }
    })));
}

/// Everything the window shows, read in one go after connecting.
struct Snapshot {
    firmware: String,
    active: Option<usize>,
    usb_mode: Option<UsbModeStatus>,
    /// index 1..5
    profiles: Vec<Json>,
    lights: Option<Lights>,
}

fn read_snapshot(ctl: &mut Controller) -> bulwark_core::Result<Snapshot> {
    let product = ctl.info().product;
    let firmware = ctl.read_version()?;
    let active = ctl.read_profile_index()?.filter(|i| (1..=PROFILE_SLOTS).contains(i));
    let usb_mode = ctl.read_usb_mode()?;
    let mut profiles = vec![Json::Null];
    for s in 1..=PROFILE_SLOTS {
        let mut p = ctl.read_profile(s, None)?;
        normalize_profile(&mut p, product);
        profiles.push(p);
    }
    Ok(Snapshot { firmware, active, usb_mode, profiles, lights: ctl.read_lights().ok() })
}

/// Progress of the running job, written by its thread.
#[derive(Default)]
pub struct Progress {
    done: AtomicUsize,
    total: AtomicUsize,
}

impl Progress {
    fn set(&self, done: usize, total: usize) {
        self.done.store(done, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }
}

struct Job {
    title: String,
    progress: Arc<Progress>,
    /// updates the progress bar
    timer: SourceId,
}

pub struct Widgets {
    pub device_label: gtk::Label,
    pub connect_button: gtk::Button,
    pub battery: gtk::Box,
    pub battery_icon: gtk::Image,
    pub battery_label: gtk::Label,
    pub status_label: gtk::Label,
    pub progress: gtk::ProgressBar,
    pub actions: gtk::Box,
    pub apply_button: gtk::Button,
    pub revert_button: gtk::Button,
    pub activate_button: gtk::Button,
    pub profile_bar: gtk::Box,
    /// index 1..5
    pub slot_buttons: Vec<gtk::ToggleButton>,
    pub stack: gtk::Stack,
}

/// Widgets of single pages that the app updates directly.
#[derive(Default)]
pub struct PageWidgets {
    pub info_grid: OnceCell<gtk::Grid>,
    pub name_entry: OnceCell<gtk::Entry>,
    pub usb_mode_label: OnceCell<gtk::Label>,
    pub test: OnceCell<pages::TestWidgets>,
}

pub struct App {
    pub opt: Options,
    pub gtk_app: gtk::Application,
    pub window: OnceCell<gtk::ApplicationWindow>,
    pub model: RefCell<Model>,
    /// `None` while disconnected and while a job has it.
    pub ctl: RefCell<Option<Controller>>,
    pub live: Arc<Mutex<Live>>,
    job: RefCell<Option<Job>>,
    pub scope: Cell<Scope>,
    /// The user disconnected, or connecting failed: do not connect again until the controller was unplugged.
    keep_off: Cell<bool>,
    quitting: Cell<bool>,
    /// A backup was made since the controller was connected.
    backed_up: Cell<bool>,
    pub pump_source: RefCell<Option<SourceId>>,
    scan_source: RefCell<Option<SourceId>>,
    /// refreshed by the 2 s scan timer while disconnected
    scan_text: RefCell<String>,
    last_index_query: Cell<Option<Instant>>,
    pub calibration: RefCell<Option<Rc<CalibrationDialog>>>,
    pub binder: Binder,
    pub curve_editors: RefCell<Vec<gtk::DrawingArea>>,
    pub w: OnceCell<Widgets>,
    pub pw: PageWidgets,
}

impl App {
    pub fn new(opt: Options, gtk_app: gtk::Application) -> Rc<App> {
        Rc::new(App {
            opt,
            gtk_app,
            window: OnceCell::new(),
            model: RefCell::new(Model::new()),
            ctl: RefCell::new(None),
            live: Arc::default(),
            job: RefCell::new(None),
            scope: Cell::new(Scope::Profile),
            keep_off: Cell::new(false),
            quitting: Cell::new(false),
            backed_up: Cell::new(false),
            pump_source: RefCell::new(None),
            scan_source: RefCell::new(None),
            scan_text: RefCell::new("No controller".into()),
            last_index_query: Cell::new(None),
            calibration: RefCell::new(None),
            binder: Binder::default(),
            curve_editors: RefCell::new(Vec::new()),
            w: OnceCell::new(),
            pw: PageWidgets::default(),
        })
    }

    pub fn connected(&self) -> bool {
        self.ctl.borrow().is_some()
    }

    pub fn busy(&self) -> bool {
        self.job.borrow().is_some()
    }

    pub fn live(&self) -> Live {
        *self.live.lock().unwrap()
    }

    pub fn product(&self) -> Product {
        match self.ctl.borrow().as_ref().map(|c| c.info().product) {
            Some(p) if p != Product::Unknown => p,
            _ => Product::G7Pro,
        }
    }

    /// Ok if settings can be written right now, else why not.
    pub fn can_write(&self) -> Result<(), String> {
        match self.ctl.borrow().as_ref() {
            _ if self.busy() => Err("Another task is running".into()),
            None => Err("No controller is connected".into()),
            Some(c) => c.profile_writes_allowed(),
        }
    }

    /// Edits in the current slot that the codec cannot write (JSON paths).
    pub fn unwritable_edits(&self) -> Vec<String> {
        let m = self.model.borrow();
        unwritable_changes(&m.on_device[m.slot], &m.profiles[m.slot])
    }

    pub fn dirty(&self, s: usize) -> bool {
        self.model.borrow().dirty(s)
    }

    pub fn status(&self, text: &str, error: bool) {
        let Some(w) = self.w.get() else { return };
        w.status_label.set_text(text);
        w.status_label.set_tooltip_text(Some(text));
        if error {
            w.status_label.add_css_class("error");
        } else {
            w.status_label.remove_css_class("error");
        }
    }

    pub fn art_colors(&self) -> ArtColors {
        let scheme = self.model.borrow().art_scheme.clone();
        if scheme != "Automatic" {
            return art_colors_for(&scheme);
        }
        match self.ctl.try_borrow().ok().and_then(|c| c.as_ref().and_then(|c| c.info().model)) {
            Some(m) => art_colors_for(m.edition),
            None => art_colors_for(""), // not connected: outline in theme colours
        }
    }

    // ---- settings -------------------------------------------------------------------------------

    fn settings_path() -> PathBuf {
        glib::user_config_dir().join("bulwark").join("settings.ini")
    }

    pub fn load_settings(&self) {
        let kf = glib::KeyFile::new();
        if kf.load_from_file(Self::settings_path(), glib::KeyFileFlags::NONE).is_ok() {
            if let Ok(v) = kf.string("ui", "controller-colours") {
                self.model.borrow_mut().art_scheme = v.to_string();
            }
        }
    }

    pub fn save_settings(&self) {
        let kf = glib::KeyFile::new();
        let path = Self::settings_path();
        let _ = kf.load_from_file(&path, glib::KeyFileFlags::KEEP_COMMENTS);
        kf.set_string("ui", "controller-colours", &self.model.borrow().art_scheme);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = kf.save_to_file(&path) {
            self.status(&format!("Could not save the settings: {e}"), true);
        }
    }

    // ---- jobs -----------------------------------------------------------------------------------

    /// Runs `work` on another thread, with the controller moved into it, because connecting, disconnecting and large
    /// changes take seconds. `done` runs on the main thread afterwards. One job at a time; a second one is ignored.
    fn run_job<T: Send + 'static>(
        self: &Rc<Self>,
        title: &str,
        work: impl FnOnce(Option<Controller>, &Progress) -> (Option<Controller>, T) + Send + 'static,
        done: impl FnOnce(&Rc<App>, T) + 'static,
    ) {
        if self.busy() {
            return;
        }
        let progress = Arc::new(Progress::default());
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local(Duration::from_millis(100), move || match weak.upgrade() {
            Some(app) => {
                app.show_progress();
                ControlFlow::Continue
            }
            None => ControlFlow::Break,
        });
        *self.job.borrow_mut() = Some(Job { title: title.into(), progress: progress.clone(), timer });
        let ctl = self.ctl.borrow_mut().take();
        self.show_progress();
        self.update_chrome();
        let hold = self.gtk_app.hold(); // a closed window must not end the program halfway
        let handle = gio::spawn_blocking(move || work(ctl, &progress));
        let app = self.clone();
        glib::spawn_future_local(async move {
            let result = handle.await;
            if let Some(job) = app.job.borrow_mut().take() {
                job.timer.remove();
            }
            match result {
                Ok((ctl, value)) => {
                    *app.ctl.borrow_mut() = ctl;
                    done(&app, value);
                }
                Err(_) => app.status("Internal error, see the terminal output", true),
            }
            app.refresh_all();
            if app.quitting.get() {
                app.quit();
            }
            drop(hold);
        });
    }

    fn show_progress(&self) {
        let (Some(w), Some(job)) = (self.w.get(), self.job.borrow().as_ref().map(|j| (j.title.clone(), j.progress.clone())))
        else {
            return;
        };
        let (done, total) = (job.1.done.load(Ordering::Relaxed), job.1.total.load(Ordering::Relaxed));
        if total > 1 {
            w.progress.set_fraction(done as f64 / total as f64);
            self.status(&format!("{} – step {} of {total}. Do not unplug the controller.", job.0, (done + 1).min(total)), false);
        } else {
            w.progress.pulse();
            self.status(&format!("{}…", job.0), false);
        }
    }

    // ---- connection -----------------------------------------------------------------------------

    /// Looks for controllers and updates the text for the header. Returns the one that `connect()` would take.
    fn rescan(&self) -> Option<UsbCandidate> {
        let list = scan_usb().unwrap_or_default();
        let found = list.into_iter().filter(|c| c.interface.is_some() || c.mode.can_knock());
        let found = found.min_by_key(|c| c.interface.is_none());
        *self.scan_text.borrow_mut() = match &found {
            None => "No controller".into(),
            Some(c) => c.model.map_or("GameSir controller".into(), |m| format!("{} {}", m.name, m.edition)),
        };
        found
    }

    /// Watches the USB bus while disconnected. A controller on the cable is connected right away; over the dongle
    /// that would interrupt a running game, so it waits for the button.
    pub fn start_scan(self: &Rc<Self>) {
        if self.opt.dry_run || self.scan_source.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let tick = move || {
            let Some(app) = weak.upgrade() else { return ControlFlow::Break };
            if app.connected() {
                *app.scan_source.borrow_mut() = None;
                return ControlFlow::Break;
            }
            if app.busy() || app.quitting.get() {
                return ControlFlow::Continue;
            }
            match app.rescan() {
                None => app.keep_off.set(false),
                Some(c) if !app.keep_off.get() && !c.via_dongle() && c.mode != UsbMode::Other => app.connect(),
                Some(_) => {}
            }
            app.update_chrome();
            ControlFlow::Continue
        };
        let id = glib::timeout_add_seconds_local(2, tick.clone());
        *self.scan_source.borrow_mut() = Some(id);
        let _ = tick();
    }

    pub fn connect(self: &Rc<Self>) {
        if self.connected() || self.busy() {
            return;
        }
        *self.live.lock().unwrap() = Live::default();
        let (opt, live) = (self.opt.clone(), self.live.clone());
        let open = move || -> Result<(Controller, Snapshot), String> {
            let mut ctl = if opt.dry_run {
                open_simulated_controller(opt.read_only, opt.sim_pid, true)
            } else {
                let o =
                    ControllerOptions { allow_unverified_profile_writes: opt.unverified_layout, ..Default::default() };
                open_usb_controller(!opt.read_only, None, o)?
            };
            follow(&mut ctl, live);
            match read_snapshot(&mut ctl) {
                Ok(s) => Ok((ctl, s)),
                Err(e) => {
                    let _ = ctl.close();
                    Err(e.to_string())
                }
            }
        };
        let work = move |_: Option<Controller>, _: &Progress| match open() {
            Ok((ctl, s)) => (Some(ctl), Ok(s)),
            Err(e) => (None, Err(e)),
        };
        self.run_job("Connecting", work, |app, r| match r {
            Ok(s) => app.connected_with(s),
            Err(e) => {
                app.keep_off.set(true);
                app.status(&format!("Could not connect: {e}"), true);
                app.start_scan();
            }
        });
    }

    fn connected_with(self: &Rc<Self>, s: Snapshot) {
        self.backed_up.set(false);
        {
            let mut m = self.model.borrow_mut();
            m.slot = s.active.unwrap_or(1);
        }
        self.take_snapshot(s);
        self.status("Connected. Games cannot see the controller until you disconnect or close Bulwark.", false);
        if self.pump_source.borrow().is_none() {
            let weak = Rc::downgrade(self);
            let id = glib::timeout_add_local(Duration::from_millis(16), move || {
                let Some(app) = weak.upgrade() else { return ControlFlow::Break };
                app.pump_tick()
            });
            *self.pump_source.borrow_mut() = Some(id);
        }
    }

    fn take_snapshot(&self, s: Snapshot) {
        let mut m = self.model.borrow_mut();
        m.firmware = s.firmware;
        m.active_slot = s.active;
        m.usb_mode = s.usb_mode;
        m.on_device = s.profiles.clone();
        m.profiles = s.profiles;
        m.lights = s.lights.unwrap_or_default();
        m.lights_on_device = s.lights;
    }

    fn pump_tick(self: &Rc<Self>) -> ControlFlow {
        if self.busy() {
            return ControlFlow::Continue; // the job keeps the session alive
        }
        let res = self.ctl.borrow_mut().as_mut().map(|c| c.pump(2));
        let res = match res {
            None => {
                *self.pump_source.borrow_mut() = None;
                return ControlFlow::Break;
            }
            Some(r) => r.and_then(|_| self.follow_profile_switch()),
        };
        if let Err(e) = res {
            *self.pump_source.borrow_mut() = None;
            self.disconnect(Some(format!("Connection lost: {e}")));
            return ControlFlow::Break;
        }
        let live = self.live();
        if let Some(w) = self.w.get() {
            self.update_battery(w, &live);
            if w.stack.visible_child_name().as_deref() == Some("test") {
                pages::update_test(self, &live);
            }
        }
        let calibration = self.calibration.borrow().clone();
        if let Some(c) = calibration {
            c.tick(self, &live);
        }
        ControlFlow::Continue
    }

    /// The controller announces a switch made with its own buttons without saying to which profile. While M is
    /// held (Shift layer) it does so 16 times a second.
    fn follow_profile_switch(&self) -> bulwark_core::Result<()> {
        let due = self.last_index_query.get().map_or(true, |t| t.elapsed() > Duration::from_millis(250));
        if !due || !std::mem::take(&mut self.live.lock().unwrap().profile_changed) {
            return Ok(());
        }
        self.last_index_query.set(Some(Instant::now()));
        let index = match self.ctl.borrow_mut().as_mut() {
            Some(c) => c.read_profile_index()?,
            None => return Ok(()),
        };
        self.model.borrow_mut().active_slot = index;
        self.update_chrome();
        Ok(())
    }

    /// Ends the session. The controller goes back to the USB mode it was found in, which takes several seconds.
    pub fn disconnect(self: &Rc<Self>, reason: Option<String>) {
        if let Some(id) = self.pump_source.borrow_mut().take() {
            id.remove();
        }
        if let Some(c) = self.calibration.borrow_mut().take() {
            c.close();
        }
        if !self.connected() {
            return self.start_scan();
        }
        self.keep_off.set(reason.is_none());
        let work = |ctl: Option<Controller>, _: &Progress| (None, ctl.map_or(Ok(()), |c| c.close()));
        self.run_job("Giving the controller back", work, move |app, r| {
            {
                let mut m = app.model.borrow_mut();
                m.active_slot = None;
                m.usb_mode = None;
                m.lights_on_device = None;
                m.firmware.clear();
            }
            match (reason, r) {
                (Some(why), _) => app.status(&why, true),
                (None, Ok(())) => app.status("Disconnected. Games can use the controller again.", false),
                (None, Err(e)) => app.status(&format!("Disconnected, but: {e}"), true),
            }
            app.start_scan();
        });
    }

    /// Ends the program once the running job is done and the controller has been given back.
    pub fn quit(self: &Rc<Self>) {
        self.quitting.set(true);
        if let Some(w) = self.window.get() {
            w.set_visible(false);
        }
        if self.busy() {
            return; // run_job() calls again
        }
        if self.connected() {
            return self.disconnect(None);
        }
        self.gtk_app.quit();
    }

    /// Started again while the last session was still ending.
    pub fn reopen(self: &Rc<Self>) {
        self.quitting.set(false);
        self.keep_off.set(false);
        if let Some(w) = self.window.get() {
            w.present();
        }
        self.start_scan();
    }

    // ---- profiles -------------------------------------------------------------------------------

    pub fn select_slot(&self, s: usize) {
        if std::mem::replace(&mut self.model.borrow_mut().slot, s) != s {
            self.refresh_all();
        }
    }

    /// Writes what was changed on the visible page: the profile, or the light and dock settings.
    pub fn apply(self: &Rc<Self>) {
        if let Err(why) = self.can_write() {
            return self.status(&format!("Not written: {why}"), true);
        }
        match self.scope.get() {
            Scope::Profile => self.apply_profile(),
            Scope::Lights => self.apply_lights(),
            Scope::None => {}
        }
    }

    /// Before the first change after connecting: a copy of everything the controller stores.
    fn backup_first(&self) -> impl FnOnce(&mut Controller) -> Result<(), String> + Send + 'static {
        let needed = !self.opt.dry_run && !self.backed_up.replace(true);
        move |ctl| if needed { backup::save_automatic(ctl).map(|_| ()) } else { Ok(()) }
    }

    fn apply_profile(self: &Rc<Self>) {
        let product = self.product();
        let (slot, title, profile) = {
            let mut m = self.model.borrow_mut();
            normalize_profile(m.profile(), product);
            (m.slot, m.title(m.slot), m.profile().clone())
        };
        let backup = self.backup_first();
        let work = move |ctl: Option<Controller>, p: &Progress| {
            let Some(mut ctl) = ctl else { return (None, (Err("not connected".to_string()), None)) };
            let r = backup(&mut ctl).and_then(|_| {
                let mut step = |d, t| p.set(d, t);
                ctl.write_profile(slot, &profile, Some(&mut step)).map_err(|e| e.to_string())
            });
            let now = ctl.read_profile(slot, None).ok().map(|mut now| {
                normalize_profile(&mut now, product);
                now
            });
            (Some(ctl), (r, now))
        };
        self.run_job(&format!("Writing {title}"), work, move |app, (r, now)| {
            if let Some(now) = now {
                app.model.borrow_mut().on_device[slot] = now;
            }
            match r {
                Ok(()) => app.status(&format!("{title} is stored on the controller"), false),
                Err(e) => app.status(&format!("Writing {title} failed: {e}"), true),
            }
        });
    }

    fn apply_lights(self: &Rc<Self>) {
        let lights = self.model.borrow().lights;
        let backup = self.backup_first();
        let work = move |ctl: Option<Controller>, _: &Progress| {
            let Some(mut ctl) = ctl else { return (None, (Err("not connected".to_string()), None)) };
            let r = backup(&mut ctl).and_then(|_| ctl.write_lights(lights).map_err(|e| e.to_string()));
            let now = ctl.read_lights().ok();
            (Some(ctl), (r, now))
        };
        self.run_job("Writing the light and dock settings", work, |app, (r, now)| {
            if let Some(now) = now {
                let mut m = app.model.borrow_mut();
                m.lights_on_device = Some(now);
                if r.is_ok() {
                    m.lights = now; // without what the chosen effect does not use
                }
            }
            match r {
                Ok(()) => app.status("The light and dock settings are stored on the controller", false),
                Err(e) => app.status(&format!("Writing the light and dock settings failed: {e}"), true),
            }
        });
    }

    pub fn revert(&self) {
        {
            let mut m = self.model.borrow_mut();
            let s = m.slot;
            match self.scope.get() {
                Scope::Lights => m.lights = m.lights_on_device.unwrap_or_default(),
                _ => m.profiles[s] = m.on_device[s].clone(),
            }
        }
        self.status("Changes discarded", false);
        self.refresh_all();
    }

    pub fn activate_slot(self: &Rc<Self>) {
        let (slot, title) = {
            let m = self.model.borrow();
            (m.slot, m.title(m.slot))
        };
        let work = move |ctl: Option<Controller>, _: &Progress| {
            let Some(mut ctl) = ctl else { return (None, Err("not connected".to_string())) };
            let r = ctl.switch_profile(slot).and_then(|_| ctl.read_profile_index()).map_err(|e| e.to_string());
            (Some(ctl), r)
        };
        self.run_job(&format!("Switching to {title}"), work, move |app, r| match r {
            Ok(index) => {
                app.model.borrow_mut().active_slot = index;
                app.status(&format!("{title} is now active on the controller"), false);
            }
            Err(e) => app.status(&format!("Could not switch to {title}: {e}"), true),
        });
    }

    pub fn reset_slot(&self) {
        let product = self.product();
        {
            let mut m = self.model.borrow_mut();
            let name = m.profile()["BasicInfo"]["ProfileName"].clone();
            *m.profile() = default_profile(product);
            *m.profile().at("BasicInfo").at("ProfileName") = json!(str_of(&name));
        }
        self.status("Defaults loaded; press Apply to store them on the controller", false);
        self.refresh_all();
    }

    fn import_text(&self, text: &str) {
        match import_profile(text) {
            Err(e) => self.status(&format!("Import failed: {e}"), true),
            Ok(mut p) => {
                let notes = normalize_profile(&mut p, self.product());
                *self.model.borrow_mut().profile() = p;
                let adjusted = if notes.is_empty() { String::new() } else { format!(" ({} values adjusted)", notes.len()) };
                self.status(&format!("Imported{adjusted}; press Apply to store it on the controller"), false);
                self.refresh_all();
            }
        }
    }

    pub fn copy_slot(&self) {
        let Some(win) = self.window.get() else { return };
        win.clipboard().set_text(&export_profile(self.model.borrow_mut().profile()));
        self.status("Copied to the clipboard as JSON", false);
    }

    pub fn paste_slot(self: &Rc<Self>) {
        let Some(win) = self.window.get() else { return };
        let (clipboard, app) = (win.clipboard(), self.clone());
        glib::spawn_future_local(async move {
            match clipboard.read_text_future().await {
                Ok(Some(t)) => app.import_text(&t),
                Ok(None) => app.status("The clipboard is empty", true),
                Err(e) => app.status(&format!("Clipboard: {e}"), true),
            }
        });
    }

    fn file_dialog(&self, title: &str) -> gtk::FileDialog {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Profiles (JSON)"));
        filter.add_pattern("*.json");
        gtk::FileDialog::builder().title(title).default_filter(&filter).modal(true).build()
    }

    pub fn export_slot(self: &Rc<Self>) {
        let (name, text) = {
            let mut m = self.model.borrow_mut();
            (m.title(m.slot), export_profile(m.profile()))
        };
        let dialog = self.file_dialog("Export profile");
        dialog.set_initial_name(Some(&format!("{}.json", name.replace('/', "-"))));
        let app = self.clone();
        glib::spawn_future_local(async move {
            let Ok(file) = dialog.save_future(app.window.get()).await else { return };
            let Some(path) = file.path() else { return };
            match std::fs::write(&path, text) {
                Ok(()) => app.status(&format!("Exported to {}", path.display()), false),
                Err(e) => app.status(&format!("{}: {e}", path.display()), true),
            }
        });
    }

    pub fn import_slot(self: &Rc<Self>) {
        let (dialog, app) = (self.file_dialog("Import profile"), self.clone());
        glib::spawn_future_local(async move {
            let Ok(file) = dialog.open_future(app.window.get()).await else { return };
            let Some(path) = file.path() else { return };
            match std::fs::read_to_string(&path) {
                Ok(text) => app.import_text(&text),
                Err(e) => app.status(&format!("{}: {e}", path.display()), true),
            }
        });
    }

    // ---- backup ---------------------------------------------------------------------------------

    pub fn backup_now(self: &Rc<Self>) {
        let work = |ctl: Option<Controller>, _: &Progress| {
            let Some(mut ctl) = ctl else { return (None, Err("not connected".to_string())) };
            let r = backup::save_automatic(&mut ctl);
            (Some(ctl), r)
        };
        self.run_job("Saving a backup", work, |app, r| match r {
            Ok(dir) => app.status(&format!("Backup: {}", dir.display()), false),
            Err(e) => app.status(&format!("Backup failed: {e}"), true),
        });
    }

    pub fn restore_backup(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Backup to restore").modal(true).build();
        if let Some(root) = backup::default_root().filter(|r| r.is_dir()) {
            dialog.set_initial_folder(Some(&gio::File::for_path(root)));
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            let Ok(folder) = dialog.select_folder_future(app.window.get()).await else { return };
            let Some(dir) = folder.path() else { return };
            if let Err(e) = backup::load(&dir) {
                return app.status(&format!("Not a complete backup: {e}"), true);
            }
            let question = gtk::AlertDialog::builder()
                .message("Restore this backup?")
                .detail(format!(
                    "All profiles, the Shift layer, the light and the dock settings on the controller are replaced with those \
                     from {}. This can take two minutes.",
                    dir.file_name().unwrap_or_default().to_string_lossy()
                ))
                .buttons(["Cancel", "Restore"])
                .cancel_button(0)
                .default_button(1)
                .modal(true)
                .build();
            if question.choose_future(app.window.get()).await == Ok(1) {
                app.restore_from(dir);
            }
        });
    }

    pub fn restore_from(self: &Rc<Self>, dir: PathBuf) {
        let first = self.backup_first();
        let work = move |ctl: Option<Controller>, p: &Progress| {
            let Some(mut ctl) = ctl else { return (None, (Err("not connected".to_string()), None)) };
            let r = first(&mut ctl).and_then(|_| backup::restore(&mut ctl, &dir, Some(&mut |d, t| p.set(d, t))));
            let now = read_snapshot(&mut ctl).ok();
            (Some(ctl), (r, now))
        };
        self.run_job("Restoring the backup", work, |app, (r, now)| {
            if let Some(s) = now {
                app.take_snapshot(s);
            }
            match r {
                Ok(()) => app.status("The backup is restored", false),
                Err(e) => app.status(&format!("Restoring failed: {e}"), true),
            }
        });
    }

    pub fn test_rumble(&self, triggers: bool) {
        let motor = self.model.borrow_mut().profile()["BasicInfo"]["motor"].clone();
        let lvl = |k: &str| (as_int(&motor[k]).unwrap_or(3).clamp(0, 4) * 25) as u8;
        let res = match self.ctl.borrow_mut().as_mut() {
            None => return,
            Some(c) if triggers => c.rumble(lvl("ltMotor"), lvl("rtMotor"), 0, 0, 600),
            Some(c) => c.rumble(0, 0, lvl("leftMotor"), lvl("rightMotor"), 600),
        };
        if let Err(e) = res {
            self.status(&format!("Vibration test: {e}"), true);
        }
    }

    // ---- view updates ---------------------------------------------------------------------------

    /// A bound value changed.
    pub fn model_changed(&self) {
        let product = self.product();
        normalize_profile(self.model.borrow_mut().profile(), product); // keep ranges and exclusive options consistent
        for e in self.curve_editors.borrow().iter() {
            e.queue_draw();
        }
        self.binder.refresh(self); // dependent sensitivity, exclusive options
        self.update_chrome();
    }

    /// Re-reads every widget from the model.
    pub fn refresh_all(&self) {
        self.binder.refresh(self);
        for e in self.curve_editors.borrow().iter() {
            e.queue_draw();
        }
        pages::update_info(self);
        self.update_chrome();
    }

    fn update_battery(&self, w: &Widgets, live: &Live) {
        if live.reports == 0 {
            return w.battery.set_visible(false);
        }
        let (level, charging) = (live.stream.battery, live.stream.charging);
        let text = format!("{level} %");
        if w.battery_label.text() != text || !w.battery.is_visible() {
            w.battery_label.set_text(&text);
            w.battery.set_visible(true);
        }
        let step = (level as u32 + 5) / 10 * 10;
        let icon = format!("battery-level-{step}{}-symbolic", if charging { "-charging" } else { "" });
        if w.battery_icon.icon_name().as_deref() != Some(&icon) {
            w.battery_icon.set_icon_name(Some(&icon));
            w.battery.set_tooltip_text(Some(if charging { "Battery, charging" } else { "Battery" }));
        }
    }

    /// Header, profile buttons, footer.
    pub fn update_chrome(&self) {
        let Some(w) = self.w.get() else { return }; // still building the window
        let connected = self.connected();
        let busy = self.busy();
        let device = match self.ctl.borrow().as_ref() {
            Some(c) => {
                let i = c.info();
                let mut dev = match i.model {
                    Some(m) => format!("{} {} · {}", m.name, m.edition, link_name(m.link)),
                    None => format!("Unknown GameSir device {:04x}:{:04x}", i.identity.vid, i.identity.pid),
                };
                if i.simulated {
                    dev += " · simulator";
                }
                if i.read_only {
                    dev += " · read-only";
                }
                Some(dev)
            }
            None if busy => None, // keep the text while a job has the controller
            None if self.opt.dry_run => Some("Simulator".into()),
            None => Some(self.scan_text.borrow().clone()),
        };
        if let Some(d) = device {
            w.device_label.set_text(&d);
        }
        if !busy {
            w.connect_button.set_label(if connected { "Disconnect" } else { "Connect" });
            if !connected {
                w.battery.set_visible(false);
            }
        }
        let available = connected || self.opt.dry_run || self.scan_text.borrow().as_str() != "No controller";
        w.connect_button.set_sensitive(!busy && available);
        w.progress.set_visible(busy);

        let scope = self.scope.get();
        w.profile_bar.set_visible(scope == Scope::Profile);
        w.actions.set_visible(scope != Scope::None);
        let (slot, active, dirty) = {
            let m = self.model.borrow();
            for s in 1..=PROFILE_SLOTS {
                let mut label = m.title(s);
                if m.active_slot == Some(s) {
                    label += " (active)";
                }
                if connected && m.dirty(s) {
                    label += " •";
                }
                w.slot_buttons[s].set_label(&label);
            }
            let dirty = if scope == Scope::Lights { m.lights_dirty() } else { m.dirty(m.slot) };
            (m.slot, m.active_slot, connected && dirty)
        };
        if !w.slot_buttons[slot].is_active() {
            w.slot_buttons[slot].set_active(true);
        }

        let mut can = self.can_write();
        if can.is_ok() && dirty && scope == Scope::Profile {
            let blocked = self.unwritable_edits();
            if !blocked.is_empty() {
                can = Err(format!("The controller has no place for:\n{}", blocked.join("\n")));
            }
        }
        w.apply_button.set_sensitive(can.is_ok() && dirty);
        w.apply_button.set_tooltip_text(Some(match &can {
            Ok(()) => "Store the changes on the controller",
            Err(why) => why,
        }));
        w.revert_button.set_sensitive(dirty && !busy);
        w.activate_button.set_sensitive(can.is_ok() && Some(slot) != active && slot != SHIFT_SLOT);
    }
}

// ---- window ---------------------------------------------------------------------------------------

/// Window class (Wayland app_id / X11 WM_CLASS) = the app name.
pub const WINDOW_CLASS: &str = "bulwark";

fn button(app: &Rc<App>, label: &str, action: fn(&Rc<App>)) -> gtk::Button {
    let b = gtk::Button::with_label(label);
    let weak = Rc::downgrade(app);
    b.connect_clicked(move |_| {
        if let Some(app) = weak.upgrade() {
            action(&app);
        }
    });
    b
}

fn menu_button(app: &Rc<App>, win: &gtk::ApplicationWindow) -> gtk::MenuButton {
    type Entry = (&'static str, &'static str, fn(&Rc<App>));
    let sections: [&[Entry]; 3] = [
        &[
            ("import", "Import profile…", |a| a.import_slot()),
            ("export", "Export profile…", |a| a.export_slot()),
            ("copy", "Copy profile as JSON", |a| a.copy_slot()),
            ("paste", "Paste profile from JSON", |a| a.paste_slot()),
        ],
        &[("reset", "Load the default settings", |a| a.reset_slot())],
        &[("about", "About Bulwark", |a| show_about(a))],
    ];
    let menu = gio::Menu::new();
    for entries in sections {
        let section = gio::Menu::new();
        for (name, label, action) in entries {
            section.append(Some(label), Some(&format!("win.{name}")));
            let a = gio::SimpleAction::new(name, None);
            let (weak, action) = (Rc::downgrade(app), *action);
            a.connect_activate(move |_, _| {
                if let Some(app) = weak.upgrade() {
                    action(&app);
                }
            });
            win.add_action(&a);
        }
        menu.append_section(None, &section);
    }
    let b = gtk::MenuButton::new();
    b.set_icon_name("open-menu-symbolic");
    b.set_tooltip_text(Some("Menu"));
    b.set_primary(true);
    b.set_menu_model(Some(&menu));
    b
}

fn show_about(app: &Rc<App>) {
    let d = gtk::AboutDialog::builder()
        .program_name("Bulwark")
        .version(bulwark_core::VERSION)
        .comments("Configuration tool for GameSir G7-family controllers.\nNot affiliated with GameSir.")
        .website("https://github.com/TheElevatedOne/bulwark")
        .license_type(gtk::License::Gpl30)
        .logo_icon_name("bulwark")
        .modal(true)
        .build();
    d.set_transient_for(app.window.get());
    d.present();
}

pub fn build_window(app: &Rc<App>) -> gtk::ApplicationWindow {
    let win = gtk::ApplicationWindow::builder()
        .application(&app.gtk_app)
        .title("Bulwark")
        .icon_name("bulwark")
        .default_width(1100)
        .default_height(740)
        .build();
    win.connect_realize(|w| {
        if let Some(s) = w.surface() {
            if let Ok(t) = s.downcast::<gdk4_wayland::WaylandToplevel>() {
                t.set_application_id(WINDOW_CLASS);
            }
        }
    });
    let _ = app.window.set(win.clone());
    {
        let weak = Rc::downgrade(app);
        win.connect_close_request(move |_| match weak.upgrade() {
            Some(app) => {
                app.quit();
                Propagation::Stop
            }
            None => Propagation::Proceed,
        });
    }

    // ---- header bar: connect | title and device | battery, menu
    let header = gtk::HeaderBar::new();
    let connect_button = button(app, "Connect", |a| if a.connected() { a.disconnect(None) } else { a.connect() });
    header.pack_start(&connect_button);
    let titles = gtk::Box::new(Orientation::Vertical, 0);
    titles.set_valign(Align::Center);
    let title = gtk::Label::new(Some("Bulwark"));
    title.add_css_class("title");
    let device_label = gtk::Label::new(None);
    device_label.add_css_class("subtitle");
    device_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    titles.append(&title);
    titles.append(&device_label);
    header.set_title_widget(Some(&titles));
    header.pack_end(&menu_button(app, &win));
    let battery = gtk::Box::new(Orientation::Horizontal, 4);
    let (battery_icon, battery_label) = (gtk::Image::new(), gtk::Label::new(None));
    battery.append(&battery_icon);
    battery.append(&battery_label);
    battery.set_visible(false);
    header.pack_end(&battery);
    win.set_titlebar(Some(&header));

    // ---- sidebar | profiles, page, footer
    let root = gtk::Box::new(Orientation::Horizontal, 0);
    win.set_child(Some(&root));
    let sidebar = gtk::ListBox::new();
    sidebar.add_css_class("navigation-sidebar");
    sidebar.set_selection_mode(gtk::SelectionMode::Browse);
    let sidebar_scroller = gtk::ScrolledWindow::builder().child(&sidebar).hscrollbar_policy(gtk::PolicyType::Never).build();
    sidebar_scroller.set_size_request(190, -1);
    root.append(&sidebar_scroller);
    root.append(&gtk::Separator::new(Orientation::Vertical));
    let main = gtk::Box::new(Orientation::Vertical, 0);
    main.set_hexpand(true);
    root.append(&main);

    let profile_bar = gtk::Box::new(Orientation::Horizontal, 12);
    profile_bar.add_css_class("toolbar");
    let slots = gtk::Box::new(Orientation::Horizontal, 0);
    slots.add_css_class("linked");
    let mut slot_buttons = vec![gtk::ToggleButton::new()]; // index 0 unused
    for s in 1..=PROFILE_SLOTS {
        let b = gtk::ToggleButton::with_label(&slot_name(s));
        b.set_tooltip_text(Some(&if s == SHIFT_SLOT {
            "Shift layer: these settings apply while M is held".into()
        } else {
            slot_name(s)
        }));
        if s > 1 {
            b.set_group(Some(&slot_buttons[1]));
        }
        let weak = Rc::downgrade(app);
        b.connect_toggled(move |t| {
            if let (true, Some(app)) = (t.is_active(), weak.upgrade()) {
                app.select_slot(s);
            }
        });
        slots.append(&b);
        slot_buttons.push(b);
    }
    slot_buttons[1].set_active(true);
    profile_bar.append(&slots);
    let activate_button = button(app, "Make active", |a| a.activate_slot());
    activate_button.set_tooltip_text(Some("Switch the controller to this profile"));
    activate_button.set_hexpand(true);
    activate_button.set_halign(Align::End);
    profile_bar.append(&activate_button);
    main.append(&profile_bar);

    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    let mut wanted = 0;
    for (i, p) in pages::PAGES.iter().enumerate() {
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_child(Some(&(p.build)(app)));
        stack.add_named(&scroller, Some(p.id));
        let item = gtk::Box::new(Orientation::Horizontal, 10);
        item.append(&glyph(p.glyph));
        item.append(&gtk::Label::new(Some(p.title)));
        sidebar.append(&item);
        if app.opt.page.as_deref() == Some(p.id) {
            wanted = i;
        }
    }
    {
        let (weak, stack) = (Rc::downgrade(app), stack.clone());
        sidebar.connect_row_selected(move |_, row| {
            let (Some(row), Some(app)) = (row, weak.upgrade()) else { return };
            let p = &pages::PAGES[row.index() as usize];
            stack.set_visible_child_name(p.id);
            app.scope.set(p.scope);
            app.update_chrome();
        });
    }
    main.append(&stack);

    let footer = gtk::ActionBar::new();
    let state = gtk::Box::new(Orientation::Vertical, 4);
    state.set_valign(Align::Center);
    state.set_hexpand(true);
    state.set_margin_start(6);
    state.set_margin_end(12);
    let status_label = gtk::Label::new(None);
    status_label.set_xalign(0.0);
    status_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let progress = gtk::ProgressBar::new();
    progress.set_visible(false);
    state.append(&status_label);
    state.append(&progress);
    footer.pack_start(&state);
    let actions = gtk::Box::new(Orientation::Horizontal, 6);
    let revert_button = button(app, "Revert", |a| a.revert());
    let apply_button = button(app, "Apply", |a| a.apply());
    apply_button.add_css_class("suggested-action");
    actions.append(&revert_button);
    actions.append(&apply_button);
    footer.pack_end(&actions);
    main.append(&footer);

    let _ = app.w.set(Widgets {
        device_label,
        connect_button,
        battery,
        battery_icon,
        battery_label,
        status_label,
        progress,
        actions,
        apply_button,
        revert_button,
        activate_button,
        profile_bar,
        slot_buttons,
        stack,
    });
    sidebar.select_row(sidebar.row_at_index(wanted as i32).as_ref());
    win
}
