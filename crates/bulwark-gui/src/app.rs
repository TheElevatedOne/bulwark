//! GUI state: connection, profiles, the main window and its actions.

use crate::art::{art_colors_for, ArtColors};
use crate::pages;
use crate::widgets::Binder;
use bulwark_core::codec::unwritable_changes;
use bulwark_core::devices::{link_name, Product};
use bulwark_core::gip::{self, Frame};
use bulwark_core::jsonx::{as_int, json_eq, Json, JsonExt};
use bulwark_core::profile::{
    default_profile, export_profile, import_profile, normalize_profile, slot_name, PROFILE_SLOTS, SHIFT_SLOT,
};
use bulwark_core::protocol::{parse_input_report, parse_stream_report, ExtraState, InputState};
use bulwark_core::usb::{mark_session_ended, restore_app_mode, scan_usb, switch_to_app_mode};
use bulwark_core::{open_simulated_controller, open_usb_controller, Controller, ControllerOptions};
use gtk::glib::{self, ControlFlow, SourceId};
use gtk::prelude::*;
use serde_json::json;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::Duration;

pub type Get = Rc<dyn Fn(&App) -> i64>;
pub type Set = Rc<dyn Fn(&App, i64)>;
pub type Pred = Rc<dyn Fn(&App) -> bool>;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// use the simulator
    pub dry_run: bool,
    /// force read-only even for the simulator
    pub read_only: bool,
    /// real hardware: allow commands that change the controller
    pub allow_writes: bool,
    pub unverified_layout: bool,
    pub self_test: bool,
    /// write a PNG of the window and quit
    pub screenshot: Option<String>,
    /// page to show first
    pub page: Option<String>,
    pub sim_pid: u16,
}

/// The profiles and view state the widgets are bound to.
pub struct Model {
    /// Edited copies, index 1..5 (5 = Shift layer).
    pub profiles: Vec<Json>,
    /// Last read from / written to the device.
    pub on_device: Vec<Json>,
    /// false = defaults shown, not read.
    pub from_device: Vec<bool>,
    pub slot: usize,
    pub active_slot: Option<usize>,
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
            from_device: vec![false; PROFILE_SLOTS + 1],
            slot: 1,
            active_slot: None,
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
}

pub struct Widgets {
    pub device_label: gtk::Label,
    pub mode_badge: gtk::Label,
    pub connect_button: gtk::Button,
    pub status_label: gtk::Label,
    pub apply_button: gtk::Button,
    pub revert_button: gtk::Button,
    pub activate_button: gtk::Button,
    pub banner: gtk::Label,
    /// index 1..5
    pub slot_buttons: Vec<gtk::ToggleButton>,
}

/// Widgets of single pages that the app updates directly.
#[derive(Default)]
pub struct PageWidgets {
    pub info_grid: OnceCell<gtk::Grid>,
    pub name_entry: OnceCell<gtk::Entry>,
    pub button_lamps: RefCell<Vec<(usize, gtk::Label)>>,
    pub lt_bar: OnceCell<gtk::LevelBar>,
    pub rt_bar: OnceCell<gtk::LevelBar>,
    pub input_hint: OnceCell<gtk::Label>,
}

pub struct App {
    pub opt: Options,
    pub gtk_app: gtk::Application,
    pub window: OnceCell<gtk::ApplicationWindow>,
    pub model: RefCell<Model>,
    pub ctl: RefCell<Option<Controller>>,
    pub input: Rc<Cell<InputState>>,
    pub extra: Rc<Cell<ExtraState>>,
    pub input_seen: Rc<Cell<bool>>,
    /// e.g. "0251"; empty when unknown
    pub firmware: RefCell<String>,
    pub pump_source: RefCell<Option<SourceId>>,
    pub scan_source: RefCell<Option<SourceId>>,
    /// pending reconnect after the app-mode knock
    pub app_mode_source: RefCell<Option<SourceId>>,
    /// failsafe: knocks the controller back into app mode after a session
    pub restore_thread: RefCell<Option<JoinHandle<Result<(), String>>>>,
    /// refreshed by the 2 s scan timer while disconnected
    pub scan_text: RefCell<String>,
    pub binder: Binder,
    pub curve_editors: RefCell<Vec<gtk::DrawingArea>>,
    pub live_views: RefCell<Vec<gtk::DrawingArea>>,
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
            input: Rc::new(Cell::new(InputState::default())),
            extra: Rc::new(Cell::new(ExtraState::default())),
            input_seen: Rc::new(Cell::new(false)),
            firmware: RefCell::new(String::new()),
            pump_source: RefCell::new(None),
            scan_source: RefCell::new(None),
            app_mode_source: RefCell::new(None),
            restore_thread: RefCell::new(None),
            scan_text: RefCell::new("No controller".into()),
            binder: Binder::default(),
            curve_editors: RefCell::new(Vec::new()),
            live_views: RefCell::new(Vec::new()),
            w: OnceCell::new(),
            pw: PageWidgets::default(),
        })
    }

    pub fn connected(&self) -> bool {
        self.ctl.borrow().is_some()
    }

    pub fn product(&self) -> Product {
        match self.ctl.borrow().as_ref().map(|c| c.info().product) {
            Some(p) if p != Product::Unknown => p,
            _ => Product::G7Pro,
        }
    }

    pub fn can_write_profiles(&self) -> Result<(), String> {
        match self.ctl.borrow().as_ref() {
            None => Err("not connected".into()),
            Some(c) => c.profile_writes_allowed(),
        }
    }

    pub fn can_send_commands(&self) -> bool {
        self.ctl.borrow().as_ref().is_some_and(|c| !c.info().read_only)
    }

    /// Edits in the current slot that the codec cannot write yet (JSON paths).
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
        if error {
            w.status_label.add_css_class("bw-error");
        } else {
            w.status_label.remove_css_class("bw-error");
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

    fn settings_path() -> std::path::PathBuf {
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
            self.status(&format!("could not save settings: {e}"), true);
        }
    }

    // ---- connection -----------------------------------------------------------------------------

    pub fn rescan(&self) {
        let mut text = "No controller".to_string();
        for c in scan_usb().unwrap_or_default() {
            if c.mode.can_knock() {
                text = format!("G7 Pro in XInput mode at {} — Connect switches it to app mode", c.path);
            } else if c.interface.is_some() {
                let name = c.model.map(|m| format!("{} {}", m.name, m.edition)).unwrap_or("GameSir device".into());
                text = format!("{name} found at {} ({})", c.path, c.kernel_driver_note);
                break;
            }
        }
        *self.scan_text.borrow_mut() = text;
    }

    pub fn connect(self: &Rc<Self>) {
        if self.connected() {
            return;
        }
        let res = if self.opt.dry_run {
            Ok(open_simulated_controller(self.opt.read_only, self.opt.sim_pid, true))
        } else {
            let o = ControllerOptions { allow_unverified_profile_writes: self.opt.unverified_layout, ..Default::default() };
            open_usb_controller(self.opt.allow_writes && !self.opt.read_only, None, o)
        };
        let mut ctl = match res {
            Ok(c) => c,
            Err(err) => {
                if !self.opt.dry_run {
                    // Like Nexus: a controller in XInput mode is knocked into GIP app mode, then we connect again.
                    if let Some(c) = scan_usb().unwrap_or_default().into_iter().find(|c| c.mode.can_knock()) {
                        match switch_to_app_mode(&c) {
                            Err(kerr) => self.status(&format!("could not switch to app mode: {kerr}"), true),
                            Ok(()) => {
                                self.status("switching the controller to app mode…", false);
                                if self.app_mode_source.borrow().is_none() {
                                    let weak = Rc::downgrade(self);
                                    let id = glib::timeout_add_local_once(Duration::from_millis(2500), move || {
                                        if let Some(app) = weak.upgrade() {
                                            *app.app_mode_source.borrow_mut() = None;
                                            app.connect();
                                        }
                                    });
                                    *self.app_mode_source.borrow_mut() = Some(id);
                                }
                            }
                        }
                        self.update_chrome();
                        return;
                    }
                }
                self.status(&format!("could not connect: {err}"), true);
                self.update_chrome();
                return;
            }
        };
        let (input, seen, extra) = (self.input.clone(), self.input_seen.clone(), self.extra.clone());
        ctl.set_frame_handler(Some(Box::new(move |f: &Frame| {
            if f.id == gip::VENDOR_REPLY {
                if let Some(e) = parse_stream_report(&f.payload) {
                    extra.set(e);
                }
                return;
            }
            let mut s = input.get();
            if f.id == gip::INPUT && parse_input_report(&f.payload, &mut s) {
                input.set(s);
                seen.set(true);
            } else if f.id == gip::GUIDE_KEY && !f.payload.is_empty() {
                s.guide = f.payload[0] != 0;
                input.set(s);
            }
        })));
        let transport = ctl.info().transport.clone();
        let queries = ctl.read_profile_index().and_then(|i| Ok((i, ctl.read_version()?)));
        *self.ctl.borrow_mut() = Some(ctl);
        self.status(&format!("connected: {transport}"), false);
        let active = match queries {
            Ok((idx, fw)) => {
                *self.firmware.borrow_mut() = fw;
                idx.filter(|i| (1..=PROFILE_SLOTS).contains(i))
            }
            Err(e) => {
                self.status(&format!("connected, but queries failed: {e}"), true);
                None
            }
        };
        let product = self.product();
        {
            let mut m = self.model.borrow_mut();
            m.active_slot = active;
            for s in 1..=PROFILE_SLOTS {
                m.profiles[s] = default_profile(product);
                m.on_device[s] = m.profiles[s].clone();
                m.from_device[s] = false;
            }
        }
        self.load_slot(active.unwrap_or(1));
        if self.pump_source.borrow().is_none() {
            let weak = Rc::downgrade(self);
            let id = glib::timeout_add_local(Duration::from_millis(16), move || {
                let Some(app) = weak.upgrade() else { return ControlFlow::Break };
                app.pump_tick()
            });
            *self.pump_source.borrow_mut() = Some(id);
        }
        if let Some(id) = self.scan_source.borrow_mut().take() {
            id.remove();
        }
        self.refresh_all();
    }

    fn pump_tick(self: &Rc<Self>) -> ControlFlow {
        let res = self.ctl.borrow_mut().as_mut().map(|c| c.pump(2));
        match res {
            None => {
                *self.pump_source.borrow_mut() = None;
                ControlFlow::Break
            }
            Some(Err(e)) => {
                *self.pump_source.borrow_mut() = None;
                self.disconnect(Some(&format!("connection lost: {e}")));
                ControlFlow::Break
            }
            Some(Ok(())) => {
                pages::update_test(self);
                ControlFlow::Continue
            }
        }
    }

    /// Releases the controller. If a config session ran, the controller leaves app mode ~2 s later; this then
    /// knocks it back (on a worker thread when `background`, reporting in the status bar; else blocking).
    pub fn end_session(self: &Rc<Self>, background: bool) {
        let Some(ctl) = self.ctl.borrow_mut().take() else { return };
        let need = ctl.app_session_started() && !ctl.info().simulated;
        let path = ctl.info().identity.bus_path.clone();
        drop(ctl); // releases the interface and re-attaches the kernel driver
        if !need {
            return;
        }
        if let Some(h) = self.restore_thread.borrow_mut().take() {
            let _ = h.join();
        }
        if !background {
            let _ = restore_app_mode(&path, 12000);
            mark_session_ended();
            return;
        }
        self.status("restoring app mode on the controller…", false);
        let handle = std::thread::spawn(move || {
            let r = restore_app_mode(&path, 12000);
            mark_session_ended();
            r
        });
        *self.restore_thread.borrow_mut() = Some(handle);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(app) = weak.upgrade() else { return ControlFlow::Break };
            if !app.restore_thread.borrow().as_ref().is_some_and(|h| h.is_finished()) {
                return if app.restore_thread.borrow().is_some() { ControlFlow::Continue } else { ControlFlow::Break };
            }
            let h = app.restore_thread.borrow_mut().take();
            match h.map(|h| h.join()) {
                Some(Ok(Ok(()))) => app.status("controller back in app mode; the kernel driver has it", false),
                Some(Ok(Err(e))) => app.status(&format!("could not restore app mode: {e}"), true),
                _ => {}
            }
            ControlFlow::Break
        });
    }

    /// Waits for a background restore that is still running (at exit).
    pub fn join_restore(&self) {
        if let Some(h) = self.restore_thread.borrow_mut().take() {
            let _ = h.join();
        }
    }

    pub fn disconnect(self: &Rc<Self>, reason: Option<&str>) {
        if let Some(id) = self.pump_source.borrow_mut().take() {
            id.remove();
        }
        self.end_session(true); // releases the interface, re-attaches xone/xpad, restores app mode
        self.input_seen.set(false);
        self.firmware.borrow_mut().clear();
        self.model.borrow_mut().active_slot = None;
        match reason {
            Some(r) => self.status(r, true),
            None => {
                if self.restore_thread.borrow().is_none() {
                    self.status("disconnected; the kernel driver has the controller again", false);
                }
            }
        }
        if !self.opt.dry_run {
            self.rescan();
            if self.scan_source.borrow().is_none() {
                let weak = Rc::downgrade(self);
                let id = glib::timeout_add_seconds_local(2, move || {
                    let Some(app) = weak.upgrade() else { return ControlFlow::Break };
                    if app.connected() {
                        *app.scan_source.borrow_mut() = None;
                        return ControlFlow::Break;
                    }
                    app.rescan();
                    app.update_chrome();
                    ControlFlow::Continue
                });
                *self.scan_source.borrow_mut() = Some(id);
            }
        }
        self.refresh_all();
    }

    // ---- profiles -------------------------------------------------------------------------------

    pub fn load_slot(&self, s: usize) {
        {
            let mut m = self.model.borrow_mut();
            m.slot = s;
            if m.from_device[s] {
                return;
            }
        }
        let product = self.product();
        let res = match self.ctl.borrow_mut().as_mut() {
            None => return,
            Some(c) => c.read_profile(s, None),
        };
        match res {
            Ok(mut p) => {
                normalize_profile(&mut p, product);
                let mut m = self.model.borrow_mut();
                m.profiles[s] = p.clone();
                m.on_device[s] = p;
                m.from_device[s] = true;
                drop(m);
                self.status(&format!("read {} from the controller", slot_name(s)), false);
            }
            Err(e) => self.status(&format!("reading {} failed: {e}", slot_name(s)), true),
        }
    }

    pub fn select_slot(&self, s: usize) {
        {
            let m = self.model.borrow();
            if s == m.slot && m.from_device[s] {
                return;
            }
        }
        self.load_slot(s);
        self.refresh_all();
    }

    pub fn apply(&self) {
        if let Err(why) = self.can_write_profiles() {
            self.status(&format!("not written: {why}"), true);
            return;
        }
        let product = self.product();
        let (slot, profile, notes) = {
            let mut m = self.model.borrow_mut();
            let notes = normalize_profile(m.profile(), product);
            (m.slot, m.profile().clone(), notes)
        };
        let res = match self.ctl.borrow_mut().as_mut() {
            Some(c) => c.write_profile(slot, &profile, None),
            None => return,
        };
        match res {
            Ok(()) => {
                {
                    let mut m = self.model.borrow_mut();
                    m.on_device[slot] = profile;
                    m.from_device[slot] = true;
                }
                let adj = if notes.is_empty() { "" } else { " (some values were adjusted)" };
                self.status(&format!("wrote {}{adj}", slot_name(slot)), false);
            }
            Err(e) => self.status(&format!("write failed: {e}"), true),
        }
        self.refresh_all();
    }

    pub fn revert(&self) {
        let slot = {
            let mut m = self.model.borrow_mut();
            let s = m.slot;
            m.profiles[s] = m.on_device[s].clone();
            s
        };
        self.status(&format!("changes to {} discarded", slot_name(slot)), false);
        self.refresh_all();
    }

    pub fn activate_slot(&self) {
        let slot = self.model.borrow().slot;
        let res = match self.ctl.borrow_mut().as_mut() {
            None => return,
            Some(c) => c.switch_profile(slot).and_then(|_| c.read_profile_index()),
        };
        match res {
            Ok(idx) => {
                self.model.borrow_mut().active_slot = idx;
                self.status(&format!("{} is now active on the controller", slot_name(slot)), false);
            }
            Err(e) => self.status(&format!("could not switch profile: {e}"), true),
        }
        self.update_chrome();
    }

    pub fn reset_slot(&self) {
        let product = self.product();
        let slot = {
            let mut m = self.model.borrow_mut();
            let name = m.profile()["BasicInfo"]["ProfileName"].as_str().unwrap_or("").to_string();
            *m.profile() = default_profile(product);
            *m.profile().at("BasicInfo").at("ProfileName") = json!(name);
            m.slot
        };
        self.status(&format!("{} reset to defaults (not written yet)", slot_name(slot)), false);
        self.refresh_all();
    }

    pub fn export_slot(&self) {
        let Some(win) = self.window.get() else { return };
        let (slot, text) = {
            let mut m = self.model.borrow_mut();
            (m.slot, export_profile(m.profile()))
        };
        win.clipboard().set_text(&text);
        self.status(&format!("{} copied to the clipboard as JSON", slot_name(slot)), false);
    }

    pub fn import_slot(self: &Rc<Self>) {
        let Some(win) = self.window.get() else { return };
        let clipboard = win.clipboard();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let res = clipboard.read_text_future().await;
            let Some(app) = weak.upgrade() else { return };
            let text = match res {
                Ok(Some(t)) => t.to_string(),
                Ok(None) => return app.status("clipboard: empty", true),
                Err(e) => return app.status(&format!("clipboard: {e}"), true),
            };
            match import_profile(&text) {
                Err(e) => app.status(&format!("import failed: {e}"), true),
                Ok(mut p) => {
                    let notes = normalize_profile(&mut p, app.product());
                    let slot = {
                        let mut m = app.model.borrow_mut();
                        *m.profile() = p;
                        m.slot
                    };
                    let adj = if notes.is_empty() { String::new() } else { format!(" ({} values adjusted)", notes.len()) };
                    app.status(&format!("imported into {}{adj}; not written yet", slot_name(slot)), false);
                    app.refresh_all();
                }
            }
        });
    }

    pub fn test_rumble(&self, triggers: bool) {
        let motor = self.model.borrow_mut().profile()["BasicInfo"]["motor"].clone();
        let lvl = |k: &str| (as_int(&motor[k]).unwrap_or(3).clamp(0, 4) * 255 / 4) as u8;
        let res = match self.ctl.borrow_mut().as_mut() {
            None => return,
            Some(c) => {
                if triggers {
                    c.rumble(lvl("ltMotor"), lvl("rtMotor"), 0, 0, 600)
                } else {
                    c.rumble(0, 0, lvl("leftMotor"), lvl("rightMotor"), 600)
                }
            }
        };
        if let Err(e) = res {
            self.status(&format!("vibration test: {e}"), true);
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
        pages::update_overview(self);
        self.update_chrome();
    }

    /// Header, slot buttons, apply button, banner.
    pub fn update_chrome(&self) {
        let Some(w) = self.w.get() else { return }; // still building the window
        let (dev, badge, simulated) = match self.ctl.borrow().as_ref() {
            Some(c) => {
                let i = c.info();
                let dev = match i.model {
                    Some(m) => format!("{}  ·  {}  ·  {}", m.name, m.edition, link_name(m.link)),
                    None => format!("Unknown GameSir device {:04x}:{:04x}", i.identity.vid, i.identity.pid),
                };
                let mut badge = if i.simulated { "SIMULATOR".to_string() } else { String::new() };
                if i.read_only {
                    badge += if badge.is_empty() { "READ-ONLY" } else { " · READ-ONLY" };
                }
                (dev, badge, Some(i.simulated))
            }
            None => {
                let dev = if self.opt.dry_run { "Simulator not connected".into() } else { self.scan_text.borrow().clone() };
                (dev, String::new(), None)
            }
        };
        let connected = simulated.is_some();
        w.connect_button.set_label(if connected { "Disconnect" } else { "Connect" });
        w.device_label.set_text(&dev);
        w.mode_badge.set_text(&badge);
        w.mode_badge.set_visible(!badge.is_empty());

        let (slot, active) = {
            let m = self.model.borrow();
            (m.slot, m.active_slot)
        };
        for s in 1..=PROFILE_SLOTS {
            let b = &w.slot_buttons[s];
            let mut label = if s == SHIFT_SLOT { "SHIFT".to_string() } else { format!("PROFILE {s}") };
            if connected && self.dirty(s) {
                label += " •";
            }
            b.set_label(&label);
            if Some(s) == active {
                b.add_css_class("bw-active-slot");
            } else {
                b.remove_css_class("bw-active-slot");
            }
            if s == slot && !b.is_active() {
                b.set_active(true);
            }
        }

        let mut can = self.can_write_profiles();
        let blocked = if connected { self.unwritable_edits() } else { Vec::new() };
        if can.is_ok() && !blocked.is_empty() {
            can = Err(format!("These changes cannot be written yet:\n{}", blocked.join("\n")));
        }
        let dirty = connected && self.dirty(slot);
        w.apply_button.set_sensitive(can.is_ok() && dirty);
        w.apply_button.set_tooltip_text(Some(match &can {
            Ok(()) => "Write this profile to the controller",
            Err(why) => why,
        }));
        w.revert_button.set_sensitive(dirty);
        w.activate_button.set_sensitive(self.can_send_commands() && Some(slot) != active && slot != SHIFT_SLOT);

        let banner = match simulated {
            Some(false) => {
                "Prototype: gyro mode, calibration and lighting are not available yet. \
                 Apply refuses changes it cannot write exactly (see its tooltip)."
            }
            Some(true) => "Simulator: nothing is sent to a real controller.",
            None => "",
        };
        w.banner.set_text(banner);
        w.banner.set_visible(!banner.is_empty());
    }
}

// ---- window ---------------------------------------------------------------------------------------

fn action_button(app: &Rc<App>, label: &str, tooltip: Option<&str>, action: fn(&Rc<App>)) -> gtk::Button {
    let b = gtk::Button::with_label(label);
    b.set_tooltip_text(tooltip);
    let weak = Rc::downgrade(app);
    b.connect_clicked(move |_| {
        if let Some(app) = weak.upgrade() {
            action(&app);
        }
    });
    b
}

/// Window class (Wayland app_id / X11 WM_CLASS) = the app name.
pub const WINDOW_CLASS: &str = "bulwark";

pub fn build_window(app: &Rc<App>) -> gtk::ApplicationWindow {
    let win = gtk::ApplicationWindow::builder()
        .application(&app.gtk_app)
        .title("Bulwark")
        .default_width(1060)
        .default_height(720)
        .decorated(false)
        .build();
    win.add_css_class("bw");
    win.connect_realize(|w| {
        if let Some(s) = w.surface() {
            if let Ok(t) = s.downcast::<gdk4_wayland::WaylandToplevel>() {
                t.set_application_id(WINDOW_CLASS);
            }
        }
    });
    let _ = app.window.set(win.clone());

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    win.set_child(Some(&root));

    // ---- header: brand + device | profile tabs (centred) | badge, connect, close
    let header = gtk::CenterBox::new();
    header.add_css_class("bw-header");
    let left = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let brand = gtk::Label::new(Some("BULWARK"));
    brand.add_css_class("bw-brand");
    brand.set_xalign(0.0);
    let device_label = gtk::Label::new(None);
    device_label.add_css_class("bw-device");
    device_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    device_label.set_max_width_chars(34);
    device_label.set_xalign(0.0);
    left.append(&brand);
    left.append(&device_label);
    header.set_start_widget(Some(&left));

    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    tabs.add_css_class("bw-ptabs");
    let mut slot_buttons = vec![gtk::ToggleButton::new()]; // index 0 unused
    for s in 1..=PROFILE_SLOTS {
        let label = if s == SHIFT_SLOT { "SHIFT".to_string() } else { format!("PROFILE {s}") };
        let b = gtk::ToggleButton::with_label(&label);
        b.add_css_class("bw-slot");
        b.set_tooltip_text(Some(&slot_name(s)));
        if s > 1 {
            b.set_group(Some(&slot_buttons[1]));
        }
        let weak = Rc::downgrade(app);
        b.connect_toggled(move |t| {
            if t.is_active() {
                if let Some(app) = weak.upgrade() {
                    app.select_slot(s);
                }
            }
        });
        tabs.append(&b);
        slot_buttons.push(b);
    }
    slot_buttons[1].set_active(true);
    header.set_center_widget(Some(&tabs));

    let right = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mode_badge = gtk::Label::new(None);
    mode_badge.add_css_class("bw-badge");
    let connect_button = gtk::Button::with_label("Connect");
    {
        let weak = Rc::downgrade(app);
        connect_button.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                if app.connected() {
                    app.disconnect(None);
                } else {
                    app.connect();
                }
            }
        });
    }
    let quit = gtk::Button::with_label("✕");
    quit.set_tooltip_text(Some("Quit"));
    {
        let win = win.clone();
        quit.connect_clicked(move |_| win.close());
    }
    for w in [mode_badge.upcast_ref::<gtk::Widget>(), connect_button.upcast_ref(), quit.upcast_ref()] {
        w.set_valign(gtk::Align::Center);
        right.append(w);
    }
    header.set_end_widget(Some(&right));
    root.append(&header);

    // ---- page tabs (centred), like the original's top navigation
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::None);
    type Build = fn(&Rc<App>) -> gtk::Widget;
    let page_defs: [(&str, &str, Build); 7] = [
        ("overview", "HOME", pages::page_overview),
        ("buttons", "BUTTONS", pages::page_buttons),
        ("sticks", "STICKS", pages::page_sticks),
        ("motion", "MOTION", pages::page_motion),
        ("triggers", "TRIGGERS", pages::page_triggers),
        ("vibration", "VIBRATION", pages::page_vibration),
        ("test", "BUTTON TEST", pages::page_test),
    ];
    let nav = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    nav.add_css_class("bw-nav");
    nav.set_halign(gtk::Align::Center);
    nav.set_hexpand(true);
    let nav_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    nav_row.add_css_class("bw-navrow");
    nav_row.append(&nav);
    let mut first_tab: Option<gtk::ToggleButton> = None;
    let mut wanted: Option<gtk::ToggleButton> = None;
    for (id, title, build) in page_defs {
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let content = build(app);
        content.add_css_class("bw-page");
        scroller.set_child(Some(&content));
        stack.add_named(&scroller, Some(id));
        let t = gtk::ToggleButton::with_label(title);
        t.add_css_class("bw-tab");
        match &first_tab {
            Some(f) => t.set_group(Some(f)),
            None => first_tab = Some(t.clone()),
        }
        let st = stack.clone();
        t.connect_toggled(move |tb| {
            if tb.is_active() {
                st.set_visible_child_name(id);
            }
        });
        if app.opt.page.as_deref() == Some(id) {
            wanted = Some(t.clone());
        }
        nav.append(&t);
    }
    if let Some(t) = wanted.or(first_tab) {
        t.set_active(true);
    }
    root.append(&nav_row);

    let banner = gtk::Label::new(None);
    banner.add_css_class("bw-banner");
    banner.set_wrap(true);
    banner.set_xalign(0.0);
    root.append(&banner);

    stack.set_vexpand(true);
    root.append(&stack);

    // ---- footer: status | profile actions | version
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.add_css_class("bw-footer");
    let status_label = gtk::Label::new(None);
    status_label.add_css_class("bw-status");
    status_label.set_xalign(0.0);
    status_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status_label.set_hexpand(true);
    footer.append(&status_label);
    let activate_button =
        action_button(app, "Make active", Some("Switch the controller to this profile"), |a| a.activate_slot());
    let exp = action_button(app, "Export", Some("Copy this profile as JSON"), |a| a.export_slot());
    let imp = action_button(app, "Import", Some("Paste a profile JSON from the clipboard"), |a| a.import_slot());
    let reset = action_button(app, "Default", None, |a| a.reset_slot());
    let revert_button = action_button(app, "Revert", None, |a| a.revert());
    let apply_button = action_button(app, "Apply", None, |a| a.apply());
    apply_button.add_css_class("bw-apply");
    for b in [&activate_button, &exp, &imp, &reset, &revert_button, &apply_button] {
        footer.append(b);
    }
    let version = gtk::Label::new(Some(&format!("v{}", bulwark_core::VERSION)));
    version.add_css_class("bw-version");
    footer.append(&version);
    root.append(&footer);

    let _ = app.w.set(Widgets {
        device_label,
        mode_badge,
        connect_button,
        status_label,
        apply_button,
        revert_button,
        activate_button,
        banner,
        slot_buttons,
    });
    win
}
