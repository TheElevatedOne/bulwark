//! The pages of the main window.

use crate::app::{App, Get, Live, Set};
use crate::art::{draw_controller, Rgb, ART_SCHEME_NAMES};
use crate::dialogs::CalibrationDialog;
use crate::widgets::*;
use bulwark_core::codec::NAME_BYTES;
use bulwark_core::devices::{link_name, Product};
use bulwark_core::jsonx::{as_int, Json};
use bulwark_core::light::{LampEffect, Lights, DOCK_BRIGHTNESS_STEPS, LAMP_SPEEDS};
use bulwark_core::names::*;
use bulwark_core::protocol::*;
use gtk::prelude::*;
use gtk::{Align, Orientation};
use std::rc::Rc;

/// What the Apply button of the window writes while a page is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The profile picked above the page
    Profile,
    /// The light and dock settings, which all profiles share
    Lights,
    /// The page has nothing to apply
    None,
}

pub struct Page {
    pub id: &'static str,
    pub title: &'static str,
    pub glyph: &'static str,
    pub scope: Scope,
    pub build: fn(&Rc<App>) -> gtk::Widget,
}

pub const PAGES: &[Page] = &[
    Page { id: "home", title: "Home", glyph: "home", scope: Scope::Profile, build: page_home },
    Page { id: "buttons", title: "Buttons", glyph: "buttons", scope: Scope::Profile, build: page_buttons },
    Page { id: "sticks", title: "Sticks", glyph: "stick", scope: Scope::Profile, build: page_sticks },
    Page { id: "triggers", title: "Triggers", glyph: "trigger", scope: Scope::Profile, build: page_triggers },
    Page { id: "motion", title: "Motion", glyph: "motion", scope: Scope::Profile, build: page_motion },
    Page { id: "vibration", title: "Vibration", glyph: "vibration", scope: Scope::Profile, build: page_vibration },
    Page { id: "lights", title: "Light & dock", glyph: "light", scope: Scope::Lights, build: page_lights },
    Page { id: "controller", title: "Controller", glyph: "controller", scope: Scope::None, build: page_controller },
    Page { id: "test", title: "Test", glyph: "test", scope: Scope::None, build: page_test },
];

fn page() -> gtk::Box {
    let p = gtk::Box::new(Orientation::Vertical, 18);
    p.set_margin_start(24);
    p.set_margin_end(24);
    p.set_margin_top(18);
    p.set_margin_bottom(24);
    p
}

fn w<W: IsA<gtk::Widget>>(x: &W) -> &gtk::Widget {
    x.upcast_ref()
}

fn scale_row(app: &Rc<App>, label: &str, min: i64, max: i64, path: &str, hint: Option<&str>) -> gtk::Box {
    row(label, Some(w(&scale(app, min, max, json_get(path), json_set(path, false)))), hint)
}

fn switch_row(app: &Rc<App>, label: &str, path: &str, hint: Option<&str>) -> gtk::Box {
    row(label, Some(w(&toggle(app, json_get(path), json_set(path, true)))), hint)
}

fn drop_row(app: &Rc<App>, label: &str, opts: &[&str], path: &str, hint: Option<&str>) -> gtk::Box {
    row(label, Some(w(&dropdown(app, &labels(opts), json_get(path), json_set(path, false), false))), hint)
}

/// Shows `widget` only while the value at `path` is one of `values`.
fn only_when(app: &Rc<App>, widget: &gtk::Box, path: &str, values: &'static [i64]) {
    let get = json_get(path);
    app.binder.set_visible(widget, Rc::new(move |a: &App| values.contains(&get(a))));
}

/// Which mapping targets a dropdown offers.
#[derive(Clone, Copy, PartialEq)]
enum Targets {
    All,
    /// Only what is on the controller, e.g. as the button that turns the gyro on
    Controller,
}

/// The target list of a dropdown: `first` (id, label), the targets, and a last entry for a code that Bulwark has no
/// name for. That one is only shown; picking it changes nothing.
struct TargetList {
    ids: Vec<String>,
    names: Vec<String>,
}

impl TargetList {
    fn new(first: (&str, &str), which: Targets) -> Rc<TargetList> {
        let (mut ids, mut names) = (vec![first.0.to_string()], vec![first.1.to_string()]);
        for t in map_targets() {
            let offered = which == Targets::All || t.group == TargetGroup::Controller;
            if !offered || t.id == first.0 || device_target_code(t.id).is_none() {
                continue;
            }
            let prefix = match t.group {
                TargetGroup::Keyboard => "Key: ",
                TargetGroup::Mouse => "Mouse: ",
                _ => "",
            };
            ids.push(t.id.to_string());
            names.push(format!("{prefix}{}", t.label));
        }
        names.push("Set on the controller".into());
        Rc::new(TargetList { ids, names })
    }

    fn index(&self, id: Option<&str>) -> i64 {
        match id.filter(|i| !i.is_empty()) {
            None => 0,
            Some(id) => self.ids.iter().position(|i| i == id).unwrap_or(self.ids.len()) as i64,
        }
    }

    fn id(&self, index: i64) -> Option<&str> {
        self.ids.get(index.max(0) as usize).map(String::as_str)
    }
}

/// Dropdown over a target id stored as a string at `path`. `first` is the entry for "nothing".
fn target_drop(app: &Rc<App>, path: &str, first: (&str, &str), which: Targets) -> gtk::DropDown {
    let list = TargetList::new(first, which);
    let (p1, p2, l1, l2) = (path.to_string(), path.to_string(), list.clone(), list.clone());
    let get: Get = Rc::new(move |app: &App| l1.index(app.model.borrow_mut().resolve(&p1).as_str()));
    let set: Set = Rc::new(move |app: &App, v: i64| {
        if let Some(id) = l2.id(v) {
            *app.model.borrow_mut().resolve(&p2) = Json::from(id);
        }
    });
    dropdown(app, &list.names, get, set, true)
}

/// What a button does: its own function or one other target.
fn map_drop(app: &Rc<App>, key: &str) -> gtk::DropDown {
    let list = TargetList::new(("", "Default"), Targets::All);
    let path = format!("KeyProfiles/{key}/key/mapKeys");
    let (p1, p2, l1, l2) = (path.clone(), path, list.clone(), list.clone());
    let get: Get = Rc::new(move |app: &App| {
        let mut m = app.model.borrow_mut();
        l1.index(m.resolve(&p1).get(0).and_then(|v| v.as_str()))
    });
    let set: Set = Rc::new(move |app: &App, v: i64| {
        let Some(id) = l2.id(v) else { return };
        let keys = if id.is_empty() { vec![] } else { vec![Json::from(id)] };
        *app.model.borrow_mut().resolve(&p2) = Json::Array(keys);
    });
    dropdown(app, &list.names, get, set, true)
}

/// Hair trigger as one choice: 0 off, 1 adaptive, 2 fixed.
fn hair_accessors(base: &str) -> (Get, Set) {
    let (b1, b2) = (base.to_string(), base.to_string());
    let get: Get = Rc::new(move |app: &App| {
        let mut m = app.model.borrow_mut();
        let on = m.resolve(&format!("{b1}/enabled")).as_bool().unwrap_or(false);
        if on {
            as_int(m.resolve(&format!("{b1}/mode"))).unwrap_or(1)
        } else {
            0
        }
    });
    let set: Set = Rc::new(move |app: &App, v: i64| {
        let mut m = app.model.borrow_mut();
        *m.resolve(&format!("{b2}/enabled")) = Json::Bool(v != 0);
        if v != 0 {
            *m.resolve(&format!("{b2}/mode")) = Json::from(v);
        }
    });
    (get, set)
}

fn response_section(app: &Rc<App>, pg: &gtk::Box, owner: &str) {
    let columns = gtk::Box::new(Orientation::Horizontal, 18);
    pg.append(&columns);
    let (s, b) = section("Response");
    s.set_hexpand(true);
    columns.append(&s);
    let dz = |k: &str| format!("{owner}/deadzone/{k}");
    b.append(&row(
        "Dead zone",
        Some(w(&range_slider(app, 0, 100, &dz("beginDeadzone"), &dz("endDeadzone")))),
        Some("No output before the start, full output after the end"),
    ));
    b.append(&row(
        "Output range",
        Some(w(&range_slider(app, 0, 100, &dz("beginAntiDeadzone"), &dz("endAntiDeadzone")))),
        Some("Raise the start for games with a dead zone of their own"),
    ));
    let type_path = format!("{owner}/curve/type");
    let curvature = format!("{owner}/curve/curvature");
    b.append(&drop_row(app, "Curve", CURVE_TYPE_NAMES, &type_path, Some("Custom: drag the three points")));
    let bend = scale_row(app, "Bend", 0, 100, &curvature, Some("50 is straight"));
    only_when(app, &bend, &type_path, &[1, 2]);
    b.append(&bend);
    let editor = gtk::Frame::new(None);
    editor.set_valign(Align::End);
    editor.set_child(Some(&curve_editor(app, owner)));
    columns.append(&editor);
}

/// Targets for the four directions and the outer ring, for a stick or the gyro used as buttons.
fn direction_rows(app: &Rc<App>, body: &gtk::Box, advance: &str) {
    let out = format!("{advance}/outputType");
    let overlap = scale_row(
        app,
        "Direction overlap",
        0,
        100,
        &format!("{advance}/cross"),
        Some("0: four directions, 50: eight, 100: diagonals only"),
    );
    only_when(app, &overlap, &out, &[3]);
    body.append(&overlap);
    for (label, dir) in
        [("Up", "up"), ("Down", "under"), ("Left", "left"), ("Right", "right"), ("Outer ring", "outline")]
    {
        let path = format!("{advance}/wheelMapping/{dir}");
        let r = row(label, Some(w(&target_drop(app, &path, ("", "Nothing"), Targets::All))), None);
        only_when(app, &r, &out, &[3]);
        body.append(&r);
    }
}

fn controller_art(app: &Rc<App>, width: i32, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(width);
    area.set_content_height(height);
    area.set_halign(Align::Center);
    let weak = Rc::downgrade(app);
    area.set_draw_func(move |a, cr, w, h| {
        let Some(app) = weak.upgrade() else { return };
        let fg = Rgb::from_rgba(&a.color());
        draw_controller(cr, w as f64, h as f64, &app.art_colors(), fg);
    });
    app.binder.redraw(area)
}

// ---- home ---------------------------------------------------------------------------------------

fn page_home(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    pg.append(&controller_art(app, 420, 280));

    let (prof, pb) = section("Profile");
    pg.append(&prof);
    let name_entry = gtk::Entry::new();
    name_entry.set_max_length(NAME_BYTES as i32);
    name_entry.set_width_chars(26);
    name_entry.set_placeholder_text(Some("No name"));
    {
        let weak = Rc::downgrade(app);
        name_entry.connect_changed(move |e| {
            let Some(app) = weak.upgrade() else { return };
            if app.binder.updating() {
                return;
            }
            *app.model.borrow_mut().resolve("BasicInfo/ProfileName") = Json::from(e.text().as_str());
            app.model_changed();
        });
    }
    pb.append(&row("Name", Some(w(&name_entry)), None));
    let _ = app.pw.name_entry.set(name_entry);
    let rate = "BasicInfo/extend/reportRate";
    pb.append(&row(
        "Polling rate",
        Some(w(&segmented(app, &labels(REPORT_RATE_NAMES), json_get(rate), json_set(rate, false)))),
        None,
    ));

    let (info, ib) = section("Controller");
    pg.append(&info);
    let grid = gtk::Grid::new();
    grid.set_column_spacing(24);
    grid.set_row_spacing(6);
    ib.append(&grid);
    let _ = app.pw.info_grid.set(grid);
    pg.upcast()
}

/// The controller summary on the home page, the profile name and the USB mode.
pub fn update_info(app: &App) {
    let Some(grid) = app.pw.info_grid.get() else { return };
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let m = app.model.borrow();
    let mut rows: Vec<(&str, String)> = Vec::new();
    match app.ctl.borrow().as_ref() {
        None => rows.push((
            "Not connected",
            "Plug the controller in with its cable, or switch it on if you use the 2.4 GHz dongle. While Bulwark is connected to it, \
             games get no input from it."
                .into(),
        )),
        Some(c) => {
            let i = c.info();
            rows.push(("Model", i.model.map_or("Unknown".into(), |m| format!("{} {}", m.name, m.edition))));
            rows.push(("Connection", i.model.map_or("Unknown", |m| link_name(m.link)).into()));
            rows.push(("Firmware", firmware_name(&m.firmware)));
            rows.push(("Active profile", m.active_slot.map_or("Unknown".into(), |s| m.title(s))));
        }
    }
    for (r, (k, v)) in rows.iter().enumerate() {
        let kl = note(k);
        kl.set_valign(Align::Start);
        let vl = gtk::Label::new(Some(v));
        vl.set_xalign(0.0);
        vl.set_wrap(true);
        vl.set_selectable(true);
        grid.attach(&kl, 0, r as i32, 1, 1);
        grid.attach(&vl, 1, r as i32, 1, 1);
    }
    if let Some(l) = app.pw.usb_mode_label.get() {
        l.set_text(&match m.usb_mode {
            Some(u) => usb_mode_name(u.stored).to_string(),
            None => "unknown".into(),
        });
    }
    let name = m.profiles[m.slot]["BasicInfo"]["ProfileName"].as_str().unwrap_or("").to_string();
    drop(m);
    if let Some(e) = app.pw.name_entry.get().filter(|e| e.text().as_str() != name) {
        app.binder.quietly(|| e.set_text(&name));
    }
}

// ---- buttons ------------------------------------------------------------------------------------

/// The controller drawing in the middle and a choice for every input around it, in the order the inputs sit on the
/// controller.
fn page_buttons(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let (map, body) = section("What each button does");
    pg.append(&map);
    let cols = gtk::Box::new(Orientation::Horizontal, 18);
    body.append(&cols);
    let column = |ids: &[&str]| {
        let c = gtk::Box::new(Orientation::Vertical, 6);
        c.set_hexpand(true);
        c.set_valign(Align::Center);
        for id in ids {
            let label = profile_keys().iter().find(|k| k.id == *id).map_or(*id, |k| k.label);
            c.append(&compact(row(label, Some(w(&button_controls(app, id, label))), None)));
        }
        c
    };
    cols.append(&column(&["L2", "L1", "FL2", "L3", "Up", "Under", "Left", "Right", "FL1", "Sel", "Camera"]));
    let art = controller_art(app, 210, 140);
    art.set_valign(Align::Center);
    cols.append(&art);
    cols.append(&column(&["R2", "R1", "FR2", "TRI", "CIR", "CRO", "SQU", "R3", "FR1", "Sta", "PS"]));

    let (lay, lb) = section("Layout");
    pg.append(&lay);
    lb.append(&switch_row(
        app,
        "Nintendo layout",
        "BasicInfo/extend/xinputAbxyChange",
        Some("Swaps A with B and X with Y"),
    ));
    lb.append(&switch_row(app, "Swap left stick and D-pad", "BasicInfo/extend/swapLS2DPad", None));
    lb.append(&switch_row(
        app,
        "No D-pad diagonals",
        "BasicInfo/extend/dpadDiagonalLockEnable",
        Some("Only one direction at a time"),
    ));
    pg.upcast()
}

/// Target dropdown plus a button for the rarely used options of one input.
fn button_controls(app: &Rc<App>, id: &str, label: &str) -> gtk::Box {
    let bx = gtk::Box::new(Orientation::Horizontal, 0);
    bx.add_css_class("linked");
    bx.append(&map_drop(app, id));
    let options = gtk::Box::new(Orientation::Vertical, 6);
    let title = gtk::Label::new(Some(label));
    title.add_css_class("heading");
    options.append(&title);
    options.append(&switch_row(
        app,
        "Hold until pressed again",
        &format!("KeyProfiles/{id}/key/toggleOnPress"),
        None,
    ));
    options.append(&scale_row(
        app,
        "Turbo",
        0,
        50,
        &format!("KeyProfiles/{id}/key/turbo"),
        Some("Presses per second while held, 0 is off"),
    ));
    let popover = gtk::Popover::new();
    popover.set_child(Some(&options));
    let more = gtk::MenuButton::new();
    more.set_icon_name("view-more-symbolic");
    more.set_tooltip_text(Some("More options"));
    more.set_popover(Some(&popover));
    bx.append(&more);
    bx
}

// ---- sticks -------------------------------------------------------------------------------------

fn page_sticks(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let weak = Rc::downgrade(app);
    pg.append(&side_switcher(&["Left stick", "Right stick"], move |i| {
        if let Some(app) = weak.upgrade() {
            app.model.borrow_mut().stick_side = if i == 0 { "Left" } else { "Right" };
            app.refresh_all();
        }
    }));
    response_section(app, &pg, "Sticks/$stick");

    let am = |k: &str| format!("Sticks/$stick/advanceMap/{k}");
    let (s, b) = section("Output");
    pg.append(&s);
    b.append(&drop_row(app, "Use as", STICK_OUTPUT_NAMES, &am("outputType"), None));
    direction_rows(app, &b, "Sticks/$stick/advanceMap");
    let speed = scale_row(app, "Mouse speed", 0, 100, &am("mouseDpi"), None);
    only_when(app, &speed, &am("outputType"), &[4]);
    b.append(&speed);
    b.append(&scale_row(app, "X/Y balance", 0, 100, &am("axisRatio"), Some("50: equal, 0: only X, 100: only Y")));
    b.append(&switch_row(app, "Invert X", &am("reverseHorizontal"), None));
    b.append(&switch_row(app, "Invert Y", &am("reverseVertical"), None));
    b.append(&switch_row(
        app,
        "Raw range",
        "Sticks/$stick/rawEnabled",
        Some("Keeps the corners instead of a round edge"),
    ));

    let (both, bb) = section("Both sticks");
    pg.append(&both);
    bb.append(&drop_row(app, "Resolution", STICK_RESOLUTION_NAMES, "BasicInfo/extend/stickResolution", None));
    pg.upcast()
}

// ---- triggers -----------------------------------------------------------------------------------

fn page_triggers(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let weak = Rc::downgrade(app);
    pg.append(&side_switcher(&["Left trigger", "Right trigger"], move |i| {
        if let Some(app) = weak.upgrade() {
            app.model.borrow_mut().trigger_side = if i == 0 { "L2" } else { "R2" };
            app.refresh_all();
        }
    }));
    response_section(app, &pg, "KeyProfiles/$trigger");

    let (s, b) = section("Hair trigger");
    pg.append(&s);
    let base = "KeyProfiles/$trigger/hairTrigger";
    let (get, set) = hair_accessors(base);
    b.append(&row(
        "Mode",
        Some(w(&segmented(app, &labels(HAIR_TRIGGER_NAMES), get.clone(), set))),
        Some("Adaptive: releases as soon as the trigger moves back. Fixed: at a fixed point"),
    ));
    let range = row(
        "Range",
        Some(w(&range_slider(app, 1, 100, &format!("{base}/beginRange"), &format!("{base}/endRange")))),
        None,
    );
    app.binder.set_visible(&range, Rc::new(move |a: &App| get(a) != 0));
    b.append(&range);
    pg.upcast()
}

// ---- motion -------------------------------------------------------------------------------------

fn page_motion(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let weak = Rc::downgrade(app);
    pg.append(&side_switcher(&["Aim", "Tilt"], move |i| {
        if let Some(app) = weak.upgrade() {
            app.model.borrow_mut().motion_side = if i == 0 { "Aim" } else { "Tilt" };
            app.refresh_all();
        }
    }));
    let m = |k: &str| format!("Motion/$motion/{k}");
    let am = |k: &str| format!("Motion/$motion/advanceMap/{k}");
    let (s, b) = section("Gyro");
    pg.append(&s);
    b.append(&drop_row(
        app,
        "Turn on",
        MOTION_ACTIVATE_NAMES,
        &m("activateBehavior"),
        Some("Aim follows how fast you turn the controller, Tilt how far. Only one of them can be on"),
    ));
    let button = row(
        "Activation button",
        Some(w(&target_drop(app, &m("triggerKey"), ("NC", "None"), Targets::Controller))),
        None,
    );
    only_when(app, &button, &m("activateBehavior"), &[1, 2]);
    b.append(&button);
    b.append(&drop_row(app, "Use as", MOTION_OUTPUT_NAMES, &am("outputType"), None));
    direction_rows(app, &b, "Motion/$motion/advanceMap");
    let speed = scale_row(app, "Mouse speed", 0, 100, &am("mouseDpi"), None);
    only_when(app, &speed, &am("outputType"), &[4]);
    b.append(&speed);
    b.append(&drop_row(
        app,
        "Left and right by",
        MOTION_ORIENTATION_NAMES,
        &m("orientation"),
        Some("Yaw: turning, roll: tilting sideways. Tilt takes one of them only"),
    ));
    b.append(&scale_row(app, "X/Y balance", 0, 100, &am("axisRatio"), Some("50: equal, 0: only X, 100: only Y")));
    b.append(&switch_row(app, "Invert yaw", &am("reverseHorizontal_Yaw"), None));
    b.append(&switch_row(app, "Invert roll", &am("reverseHorizontal"), None));
    b.append(&switch_row(app, "Invert up and down", &am("reverseVertical"), None));

    response_section(app, &pg, "Motion/$motion");
    let (both, bb) = section("Aim and Tilt");
    pg.append(&both);
    bb.append(&switch_row(
        app,
        "Fast mode",
        "BasicInfo/extend/sensorQuickMode",
        Some("On: one gyro at 1000 Hz. Off: two gyros at 500 Hz"),
    ));
    app.binder.set_sensitive(&pg, Rc::new(|a: &App| a.product() == Product::G7Pro));
    pg.upcast()
}

// ---- vibration ----------------------------------------------------------------------------------

fn page_vibration(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let mo = |k: &str| format!("BasicInfo/motor/{k}");
    let (s, b) = section("Vibration strength");
    pg.append(&s);
    for (label, key) in
        [("Left grip", "leftMotor"), ("Right grip", "rightMotor"), ("Left trigger", "ltMotor"), ("Right trigger", "rtMotor")]
    {
        b.append(&row(
            label,
            Some(w(&segmented(app, &labels(MOTOR_LEVEL_NAMES), json_get(&mo(key)), json_set(&mo(key), false)))),
            None,
        ));
    }
    let buttons = gtk::Box::new(Orientation::Horizontal, 6);
    for (label, triggers) in [("Grips", false), ("Triggers", true)] {
        let btn = gtk::Button::with_label(label);
        let weak = Rc::downgrade(app);
        btn.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.test_rumble(triggers);
            }
        });
        app.binder.set_sensitive(&btn, Rc::new(|a: &App| a.connected()));
        buttons.append(&btn);
    }
    b.append(&row("Try it", Some(w(&buttons)), None));

    let (t, tb) = section("Trigger vibration");
    pg.append(&t);
    let modes = labels(&["From the game", "Stronger the deeper you press", "Same as the grips"]);
    for side in ["lt", "rt"] {
        let f = mo(&format!("{side}MotorForcibly"));
        let sy = mo(&format!("{side}MotorSync"));
        let (f1, sy1) = (f.clone(), sy.clone());
        let get: Get = Rc::new(move |app: &App| {
            let mut m = app.model.borrow_mut();
            if m.resolve(&f1).as_bool() == Some(true) {
                1
            } else if m.resolve(&sy1).as_bool() == Some(true) {
                2
            } else {
                0
            }
        });
        let set: Set = Rc::new(move |app: &App, v: i64| {
            let mut m = app.model.borrow_mut();
            *m.resolve(&f) = Json::Bool(v == 1);
            *m.resolve(&sy) = Json::Bool(v == 2);
        });
        tb.append(&row(
            if side == "lt" { "Left trigger" } else { "Right trigger" },
            Some(w(&dropdown(app, &modes, get, set, false))),
            None,
        ));
    }
    pg.upcast()
}

// ---- light and dock -----------------------------------------------------------------------------

const LAMP_EFFECTS: [LampEffect; 4] = [LampEffect::Off, LampEffect::Steady, LampEffect::Breathe, LampEffect::Cycle];

fn page_lights(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    fn get(f: fn(&Lights) -> i64) -> Get {
        Rc::new(move |a: &App| f(&a.model.borrow().lights))
    }
    fn set(f: fn(&mut Lights, i64)) -> Set {
        Rc::new(move |a: &App, v: i64| f(&mut a.model.borrow_mut().lights, v))
    }
    let only_with = |r: &gtk::Box, effects: &'static [LampEffect]| {
        app.binder.set_visible(r, Rc::new(move |a: &App| effects.contains(&a.model.borrow().lights.lamp.effect)));
    };

    let (l, lb) = section("Light around the Xbox button");
    pg.append(&l);
    let effect = segmented(
        app,
        &labels(&["Off", "Steady", "Breathe", "Colour cycle"]),
        get(|l| LAMP_EFFECTS.iter().position(|e| *e == l.lamp.effect).map_or(-1, |i| i as i64)),
        set(|l, v| l.lamp.effect = LAMP_EFFECTS[v.clamp(0, 3) as usize]),
    );
    lb.append(&row("Effect", Some(w(&effect)), None));
    let colour = colour_button(
        app,
        "Light around the Xbox button",
        get(|l| l.lamp.color.iter().fold(0, |v, c| v << 8 | *c as i64)),
        set(|l, v| l.lamp.color = [(v >> 16) as u8, (v >> 8) as u8, v as u8]),
    );
    let r = row("Colour", Some(w(&colour)), Some("A darker colour makes the light dimmer"));
    only_with(&r, &[LampEffect::Steady, LampEffect::Breathe]);
    lb.append(&r);
    let (slow, fast) = (*LAMP_SPEEDS.start() as i64, *LAMP_SPEEDS.end() as i64);
    let speed = scale(app, slow, fast, get(|l| l.lamp.speed as i64), set(|l, v| l.lamp.speed = v as u8));
    let r = row("Speed", Some(w(&speed)), None);
    only_with(&r, &[LampEffect::Breathe, LampEffect::Cycle]);
    lb.append(&r);

    let (s, b) = section("Charging dock");
    pg.append(&s);
    b.append(&row(
        "Turn off on the dock",
        Some(w(&toggle(app, get(|l| l.dock.auto_on_off as i64), set(|l, v| l.dock.auto_on_off = v != 0)))),
        Some("And on again when it is taken off"),
    ));
    b.append(&row("Dock light", Some(w(&toggle(app, get(|l| l.dock.led as i64), set(|l, v| l.dock.led = v != 0)))), None));
    let steps: Vec<String> = DOCK_BRIGHTNESS_STEPS.iter().map(|s| format!("{s} %")).collect();
    let brightness = segmented(
        app,
        &steps,
        get(|l| DOCK_BRIGHTNESS_STEPS.iter().position(|s| *s == l.dock.brightness).map_or(-1, |i| i as i64)),
        set(|l, v| l.dock.brightness = DOCK_BRIGHTNESS_STEPS[v.clamp(0, 4) as usize]),
    );
    b.append(&row("Dock light brightness", Some(w(&brightness)), None));

    let (p, pb) = section("Standby");
    pg.append(&p);
    let minutes = scale(app, 1, 60, get(|l| l.dock.sleep_minutes as i64), set(|l, v| l.dock.sleep_minutes = v as u8));
    pb.append(&row("Turn off without input after", Some(w(&minutes)), Some("Minutes, on the wireless dongle")));
    app.binder.set_sensitive(&pg, Rc::new(|a: &App| a.model.borrow().lights_on_device.is_some()));
    pg.upcast()
}

// ---- controller ---------------------------------------------------------------------------------

fn page_controller(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let action = |label: &str, action: fn(&Rc<App>)| {
        let b = gtk::Button::with_label(label);
        let weak = Rc::downgrade(app);
        b.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                action(&app);
            }
        });
        b
    };
    let needs_writes = |b: &gtk::Button| app.binder.set_sensitive(b, Rc::new(|a: &App| a.can_write().is_ok()));

    let (c, cb) = section("Calibration");
    pg.append(&c);
    let entries: [(&str, &str, fn(&Rc<App>)); 3] = [
        ("Sticks", "When a stick drifts or does not reach its edge", |a| CalibrationDialog::open(a, CALIBRATE_STICKS)),
        ("Triggers", "When a trigger does not reach 0 or 100 %", |a| CalibrationDialog::open(a, CALIBRATE_TRIGGERS)),
        ("Motion sensor", "When the gyro drifts while the controller lies still", |a| {
            CalibrationDialog::open(a, CALIBRATE_MOTION)
        }),
    ];
    for (label, hint, run) in entries {
        let b = action("Calibrate…", run);
        needs_writes(&b);
        cb.append(&row(label, Some(w(&b)), Some(hint)));
    }

    let (k, kb) = section("Backup");
    pg.append(&k);
    let save = action("Back up now", |a| a.backup_now());
    app.binder.set_sensitive(&save, Rc::new(|a: &App| a.connected()));
    kb.append(&row(
        "Save everything the controller stores",
        Some(w(&save)),
        Some("Also happens by itself before the first change after connecting"),
    ));
    let restore = action("Restore…", |a| a.restore_backup());
    needs_writes(&restore);
    kb.append(&row("Bring back a saved state", Some(w(&restore)), None));

    let (u, ub) = section("USB");
    pg.append(&u);
    let mode = gtk::Label::new(None);
    ub.append(&row(
        "Mode for games",
        Some(w(&mode)),
        Some("Hold View + X on the controller for 3 seconds to switch between standard and advanced"),
    ));
    let _ = app.pw.usb_mode_label.set(mode);

    let (l, lb) = section("Appearance");
    pg.append(&l);
    let get: Get = Rc::new(|app: &App| {
        let m = app.model.borrow();
        ART_SCHEME_NAMES.iter().position(|n| *n == m.art_scheme).unwrap_or(0) as i64
    });
    let set: Set = Rc::new(|app: &App, v: i64| {
        let i = (v.max(0) as usize).min(ART_SCHEME_NAMES.len() - 1);
        app.model.borrow_mut().art_scheme = ART_SCHEME_NAMES[i].to_string();
        app.save_settings();
    });
    lb.append(&row(
        "Colours of the controller drawing",
        Some(w(&dropdown(app, &labels(ART_SCHEME_NAMES), get, set, false))),
        Some("Automatic: the edition that is connected"),
    ));
    pg.upcast()
}

// ---- test ---------------------------------------------------------------------------------------

pub struct TestWidgets {
    hint: gtk::Label,
    drawings: Vec<gtk::DrawingArea>,
    triggers: [gtk::LevelBar; 2],
    /// (name, what is pressed, what the controller sends)
    lamps: Vec<(&'static str, gtk::Label)>,
    sent: gtk::Label,
    motion: gtk::Box,
    accel: gtk::Label,
}

/// Stick positions as -1..1 with up positive, for the stick or its raw reading.
fn stick(live: &Live, right: bool, raw: bool) -> (f64, f64) {
    let i = right as usize * 2;
    if live.reports == 0 {
        let s = &live.input;
        let (x, y) = if right { (s.rx, s.ry) } else { (s.lx, s.ly) };
        return (x as f64 / 32768.0, y as f64 / 32768.0);
    }
    let one = |i: usize| {
        if raw {
            (live.stream.raw_sticks[i] as f64 - 32768.0) / 32768.0
        } else {
            (live.stream.sticks[i] as f64 - 127.5) / 127.5
        }
    };
    (one(i), -one(i + 1)) // the stream counts downwards
}

fn page_test(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let hint = note("");
    pg.append(&hint);

    let (s, b) = section("Sticks and triggers");
    pg.append(&s);
    let views = gtk::Box::new(Orientation::Horizontal, 36);
    views.set_halign(Align::Center);
    let mut drawings = Vec::new();
    for right in [false, true] {
        let live = app.live.clone();
        let v = stick_view(move || {
            let l = *live.lock().unwrap();
            (stick(&l, right, true), stick(&l, right, false))
        });
        views.append(&v);
        drawings.push(v);
    }
    let centred = gtk::CenterBox::new(); // full width, for the line below it
    centred.set_center_widget(Some(&views));
    b.append(&centred);
    let triggers = [(); 2].map(|_| {
        let bar = gtk::LevelBar::for_interval(0.0, 1.0);
        for o in [gtk::LEVEL_BAR_OFFSET_LOW, gtk::LEVEL_BAR_OFFSET_HIGH, gtk::LEVEL_BAR_OFFSET_FULL] {
            bar.remove_offset_value(Some(o));
        }
        bar.set_hexpand(true);
        bar
    });
    b.append(&row("Left trigger", Some(w(&triggers[0])), None));
    b.append(&row("Right trigger", Some(w(&triggers[1])), None));

    let (bs, bb) = section("Buttons");
    pg.append(&bs);
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(12);
    let mut lamps = Vec::new();
    for name in ["Up", "Down", "Left", "Right"].into_iter().chain(STREAM_BUTTONS.iter().map(|b| b.2)).chain(["L4", "R4", "L5", "R5", "M"]) {
        let l = gtk::Label::new(Some(name));
        l.add_css_class("bw-lamp");
        flow.append(&l);
        lamps.push((name, l));
    }
    bb.append(&flow);
    let sent = gtk::Label::new(None);
    bb.append(&row("The game gets", Some(w(&sent)), None));

    let (motion, mb) = section("Motion sensor");
    pg.append(&motion);
    // Directions found by moving the controller (hardware, 2026-12-23)
    let axes = [("Pitch", "To the right: front edge up"), ("Yaw", "To the right: turning left"), ("Roll", "To the right: leaning left")];
    for (i, (name, direction)) in axes.into_iter().enumerate() {
        let live = app.live.clone();
        let bar = centre_bar(move || live.lock().unwrap().stream.gyro[i] as f64 / GYRO_LSB_PER_DPS / 500.0);
        mb.append(&row(name, Some(w(&bar)), Some(direction)));
        drawings.push(bar);
    }
    let accel = gtk::Label::new(None);
    accel.add_css_class("numeric");
    mb.append(&row("Acceleration", Some(w(&accel)), None));

    let _ = app.pw.test.set(TestWidgets { hint, drawings, triggers, lamps, sent, motion, accel });
    pg.upcast()
}

pub fn update_test(app: &App, live: &Live) {
    let Some(t) = app.pw.test.get() else { return };
    let streams = live.reports > 0;
    t.hint.set_text(if streams {
        "Ring: where the stick is. Dot: what the controller makes of it with the settings stored on it."
    } else if live.input_seen {
        "Values from the standard input report, with the settings stored on the controller."
    } else {
        "Waiting for the controller… move a stick."
    });
    t.motion.set_visible(streams);
    t.drawings.iter().for_each(|d| d.queue_draw());
    let s = &live.stream;
    let (pressed, sent, triggers) = if streams {
        (s.pressed(true), s.pressed(false).join(", "), s.raw_triggers.map(|v| v as f64 / 255.0))
    } else {
        let i = &live.input;
        (i.pressed(), String::new(), [i.left_trigger, i.right_trigger].map(|v| v as f64 / 1023.0))
    };
    for (bar, v) in t.triggers.iter().zip(triggers) {
        bar.set_value(v);
    }
    for (name, lamp) in &t.lamps {
        // the stream reports a diagonal as one name, "Up+Right"
        if pressed.iter().any(|p| p.split('+').any(|p| p == *name)) {
            lamp.add_css_class("on");
        } else {
            lamp.remove_css_class("on");
        }
    }
    t.sent.set_text(if sent.is_empty() { "–" } else { &sent });
    let g = s.accel.map(|v| v as f64 / ACCEL_LSB_PER_G);
    t.accel.set_text(&format!("X {:+.2} g   Y {:+.2} g   Z {:+.2} g", g[0], g[1], g[2]));
}
