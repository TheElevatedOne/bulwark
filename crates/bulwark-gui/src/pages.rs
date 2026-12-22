//! The pages of the main window, mirroring Nexus' G7 Pro pages (REBUILD.md §7).

use crate::app::{App, Get, Set};
use crate::art::{draw_controller, Rgb, ART_SCHEME_NAMES};
use crate::widgets::*;
use bulwark_core::codec::NAME_BYTES;
use bulwark_core::devices::{link_name, Product};
use bulwark_core::jsonx::{as_int, Json};
use bulwark_core::names::*;
use bulwark_core::profile::slot_name;
use bulwark_core::protocol::{EXTRA_BUTTON_NAMES, INPUT_BUTTON_NAMES};
use gtk::prelude::*;
use std::rc::Rc;

fn page() -> gtk::Box {
    let p = gtk::Box::new(gtk::Orientation::Vertical, 14);
    p.set_margin_start(18);
    p.set_margin_end(18);
    p.set_margin_top(14);
    p.set_margin_bottom(18);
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

/// Index-over-ids accessors for a string id at `path` (index 0 when the id is not in the list).
fn id_accessors(path: &str, ids: Rc<Vec<String>>) -> (Get, Set) {
    let (p1, p2, ids2) = (path.to_string(), path.to_string(), ids.clone());
    let get: Get = Rc::new(move |app: &App| {
        let mut m = app.model.borrow_mut();
        let id = m.resolve(&p1).as_str().unwrap_or("").to_string();
        ids.iter().position(|i| *i == id).unwrap_or(0) as i64
    });
    let set: Set = Rc::new(move |app: &App, v: i64| {
        let mut m = app.model.borrow_mut();
        *m.resolve(&p2) = Json::from(ids2[v.max(0) as usize].clone());
    });
    (get, set)
}

/// Map-target dropdown over a string id. `first` is the label of index 0 (the `empty_id`).
fn target_drop(app: &Rc<App>, path: &str, first: &str, empty_id: &str, controller_only: bool) -> gtk::DropDown {
    let mut ids = vec![empty_id.to_string()];
    let mut names = vec![first.to_string()];
    for t in map_targets() {
        if (controller_only && t.group != TargetGroup::Controller) || t.id == empty_id {
            continue;
        }
        if device_target_code(t.id).is_none() {
            continue; // code not known yet: could not be written
        }
        let prefix = match t.group {
            TargetGroup::Keyboard => "Keyboard: ",
            TargetGroup::Mouse => "Mouse: ",
            _ => "",
        };
        ids.push(t.id.to_string());
        names.push(format!("{prefix}{}", t.label));
    }
    let (get, set) = id_accessors(path, Rc::new(ids));
    dropdown(app, &names, get, set, true)
}

/// Mapping dropdown for one button's first target (empty mapKeys = the button's own function).
fn map_drop(app: &Rc<App>, key: &str) -> gtk::DropDown {
    let mut ids = vec![String::new()];
    let mut names = vec!["Default".to_string()];
    for t in map_targets() {
        if device_target_code(t.id).is_none() {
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
    let ids = Rc::new(ids);
    let path = format!("KeyProfiles/{key}/key/mapKeys");
    let (p1, p2, ids1) = (path.clone(), path, ids.clone());
    let get: Get = Rc::new(move |app: &App| {
        let mut m = app.model.borrow_mut();
        let first = m.resolve(&p1).get(0).and_then(|v| v.as_str()).map(str::to_string);
        first.and_then(|f| ids1.iter().position(|i| *i == f)).unwrap_or(0) as i64
    });
    let set: Set = Rc::new(move |app: &App, v: i64| {
        let mut m = app.model.borrow_mut();
        *m.resolve(&p2) = if v <= 0 { Json::Array(vec![]) } else { Json::Array(vec![Json::from(ids[v as usize].clone())]) };
    });
    dropdown(app, &names, get, set, true)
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

fn deadzone_section(app: &Rc<App>, pg: &gtk::Box, owner: &str) {
    let (s, b) = section("DEADZONE", Some("stick"));
    pg.append(&s);
    let dz = |k: &str| format!("{owner}/deadzone/{k}");
    b.append(&row(
        "Dead zone",
        Some(w(&range_slider(app, 0, 100, &dz("beginDeadzone"), &dz("endDeadzone")))),
        Some("No output below the start; full output above the end"),
    ));
    b.append(&row(
        "Anti dead zone",
        Some(w(&range_slider(app, 0, 100, &dz("beginAntiDeadzone"), &dz("endAntiDeadzone")))),
        Some("Output range once the dead zone is passed (for games with their own dead zone)"),
    ));
}

fn curve_section(app: &Rc<App>, pg: &gtk::Box, owner: &str) {
    let (s, b) = section("RESPONSE CURVE", Some("curve"));
    pg.append(&s);
    let type_path = format!("{owner}/curve/type");
    let curvature = format!("{owner}/curve/curvature");
    b.append(&row(
        "Curve",
        Some(w(&dropdown(app, &labels(CURVE_TYPE_NAMES), json_get(&type_path), json_set(&type_path, false), false))),
        Some("Custom: drag the three points"),
    ));
    let curv = scale(app, 0, 100, json_get(&curvature), json_set(&curvature, false));
    let tget = json_get(&type_path);
    app.binder.set_sensitive(&curv, Rc::new(move |a: &App| matches!(tget(a), 1 | 2)));
    b.append(&row("Curvature", Some(w(&curv)), Some("Concave / convex and S-curve strength")));
    let editor = curve_editor(app, owner);
    editor.set_halign(gtk::Align::Start);
    b.append(&editor);
}

fn controller_art(app: &Rc<App>, width: i32, height: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.add_css_class("bw-art");
    area.set_content_width(width);
    area.set_content_height(height);
    let weak = Rc::downgrade(app);
    area.set_draw_func(move |a, cr, w, h| {
        let Some(app) = weak.upgrade() else { return };
        let fg = Rgb::from_rgba(&a.color());
        draw_controller(cr, w as f64, h as f64, &app.art_colors(), fg);
    });
    app.binder.redraw(area)
}

// ---- overview -----------------------------------------------------------------------------------

/// Home: a dashboard of cards in three columns (left: vibration, triggers; centre: controller, sticks, profile;
/// right: motion, controller info, extra buttons), like the original app's main screen.
pub fn page_overview(app: &Rc<App>) -> gtk::Widget {
    let pg = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    pg.add_css_class("bw-dashboard");
    pg.set_homogeneous(true);
    let col: Vec<gtk::Box> = (0..3)
        .map(|_| {
            let c = gtk::Box::new(gtk::Orientation::Vertical, 14);
            c.set_hexpand(true);
            pg.append(&c);
            c
        })
        .collect();
    let mo = |k: &str| format!("BasicInfo/motor/{k}");
    let dz = |side: &str, k: &str| {
        if side == "L2" || side == "R2" {
            format!("KeyProfiles/{side}/deadzone/{k}")
        } else {
            format!("Sticks/{side}/deadzone/{k}")
        }
    };

    // ---- left column
    let (vib, vb) = section("VIBRATION", Some("vibration"));
    col[0].append(&vib);
    for (label, key) in
        [("Left grip", "leftMotor"), ("Right grip", "rightMotor"), ("Left trigger", "ltMotor"), ("Right trigger", "rtMotor")]
    {
        vb.append(&compact(scale_row(app, label, 0, 4, &mo(key), None)));
    }
    let (trg, tb) = section("TRIGGERS", Some("trigger"));
    col[0].append(&trg);
    for t in ["L2", "R2"] {
        let l = gtk::Label::new(Some(if t == "L2" { "LT" } else { "RT" }));
        l.add_css_class("bw-subtitle");
        l.set_xalign(0.0);
        tb.append(&l);
        tb.append(&compact(row(
            "Dead zone",
            Some(w(&range_slider(app, 0, 100, &dz(t, "beginDeadzone"), &dz(t, "endDeadzone")))),
            None,
        )));
        let (get, set) = hair_accessors(&format!("KeyProfiles/{t}/hairTrigger"));
        tb.append(&compact(row("Hair trigger", Some(w(&segmented(app, &labels(HAIR_TRIGGER_NAMES), get, set))), None)));
    }

    // ---- centre column
    let art = controller_art(app, 330, 220);
    art.set_halign(gtk::Align::Center);
    col[1].append(&art);
    let model = gtk::Label::new(Some("G7 PRO"));
    model.add_css_class("bw-model");
    col[1].append(&model);
    {
        let get: Get = Rc::new(|app: &App| {
            let s = app.model.borrow().art_scheme.clone();
            ART_SCHEME_NAMES.iter().position(|n| *n == s).unwrap_or(0) as i64
        });
        let set: Set = Rc::new(|app: &App, v: i64| {
            let i = (v.max(0) as usize).min(ART_SCHEME_NAMES.len() - 1);
            app.model.borrow_mut().art_scheme = ART_SCHEME_NAMES[i].to_string();
            app.save_settings();
        });
        let colours = dropdown(app, &labels(ART_SCHEME_NAMES), get, set, false);
        colours.set_tooltip_text(Some("Colours of the drawing. Automatic follows the connected controller's edition."));
        colours.set_halign(gtk::Align::Center);
        col[1].append(&colours);
    }
    let (sticks, sb) = section("STICKS", Some("stick"));
    col[1].append(&sticks);
    let sgrid = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for side in ["Left", "Right"] {
        let sc = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let l = gtk::Label::new(Some(if side == "Left" { "LEFT STICK" } else { "RIGHT STICK" }));
        l.add_css_class("bw-subtitle");
        l.set_xalign(0.0);
        sc.append(&l);
        sc.append(&compact(row(
            "Dead zone",
            Some(w(&range_slider(app, 0, 100, &dz(side, "beginDeadzone"), &dz(side, "endDeadzone")))),
            None,
        )));
        sc.append(&compact(row(
            "Anti dead zone",
            Some(w(&range_slider(app, 0, 100, &dz(side, "beginAntiDeadzone"), &dz(side, "endAntiDeadzone")))),
            None,
        )));
        sgrid.append(&sc);
    }
    sb.append(&sgrid);
    let (prof, pb) = section("PROFILE", Some("profile"));
    col[1].append(&prof);
    let name_entry = gtk::Entry::new();
    name_entry.set_max_length(NAME_BYTES as i32);
    name_entry.set_hexpand(true);
    {
        let weak = Rc::downgrade(app);
        name_entry.connect_changed(move |e| {
            let Some(app) = weak.upgrade() else { return };
            if app.binder.updating() {
                return;
            }
            let t = e.text().to_string();
            {
                let mut m = app.model.borrow_mut();
                let n = m.resolve("BasicInfo/ProfileName");
                if n.as_str() == Some(t.as_str()) {
                    return;
                }
                *n = Json::from(t);
            }
            app.model_changed();
        });
    }
    pb.append(&compact(row("Name", Some(w(&name_entry)), Some("At most 32 characters (ASCII)"))));
    let _ = app.pw.name_entry.set(name_entry);
    let rr = "BasicInfo/extend/reportRate";
    pb.append(&compact(row(
        "Report rate",
        Some(w(&segmented(app, &labels(REPORT_RATE_NAMES), json_get(rr), json_set(rr, false)))),
        None,
    )));

    // ---- right column
    let (mot, mb) = section("MOTION", Some("motion"));
    col[2].append(&mot);
    mb.append(&compact(drop_row(app, "Turn on", MOTION_ACTIVATE_NAMES, "Motion/Aim/activateBehavior", None)));
    mb.append(&compact(row(
        "Activation",
        Some(w(&target_drop(app, "Motion/Aim/triggerKey", "None", "NC", true))),
        None,
    )));
    mb.append(&compact(drop_row(app, "Output as", MOTION_OUTPUT_NAMES, "Motion/Aim/advanceMap/outputType", None)));
    let (info, ib) = section("CONTROLLER", Some("controller"));
    col[2].append(&info);
    let grid = gtk::Grid::new();
    grid.set_column_spacing(18);
    grid.set_row_spacing(4);
    ib.append(&grid);
    let _ = app.pw.info_grid.set(grid);
    let (extra, eb) = section("EXTRA BUTTONS", Some("buttons"));
    col[2].append(&extra);
    for (key, label) in [("FL1", "L4 (back)"), ("FR1", "R4 (back)"), ("FL2", "L5 (shoulder)"), ("FR2", "R5 (shoulder)")] {
        eb.append(&compact(row(label, Some(w(&map_drop(app, key))), None)));
    }
    pg.upcast()
}

pub fn update_overview(app: &App) {
    let Some(grid) = app.pw.info_grid.get() else { return };
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let mut rows: Vec<(String, String)> = Vec::new();
    match app.ctl.borrow().as_ref() {
        None => {
            rows.push(("Status".into(), "not connected — press Connect".into()));
            rows.push((
                "Note".into(),
                "Connecting detaches the kernel driver (xone/xpad); the controller is unavailable to games until \
                 you disconnect."
                    .into(),
            ));
        }
        Some(c) => {
            let i = c.info();
            rows.push(("Model".into(), i.model.map_or("unknown", |m| m.name).into()));
            if let Some(m) = i.model {
                rows.push(("Edition".into(), m.edition.into()));
            }
            rows.push(("Connection".into(), i.model.map_or("?", |m| link_name(m.link)).into()));
            rows.push((
                "USB IDs".into(),
                format!("{:04x}:{:04x}  (bcdDevice {:04x})", i.identity.vid, i.identity.pid, i.identity.bcd_device),
            ));
            let fw = app.firmware.borrow();
            if !fw.is_empty() {
                rows.push(("Firmware".into(), fw.clone()));
            }
            rows.push(("Mode".into(), "GIP app mode".into()));
            let active = app.model.borrow().active_slot;
            rows.push(("Active profile".into(), active.map_or("?".into(), slot_name)));
        }
    }
    for (r, (k, v)) in rows.iter().enumerate() {
        let kl = gtk::Label::new(Some(k));
        kl.add_css_class("bw-key");
        kl.set_xalign(0.0);
        let vl = gtk::Label::new(Some(v));
        vl.set_xalign(0.0);
        vl.set_wrap(true);
        vl.set_selectable(true);
        grid.attach(&kl, 0, r as i32, 1, 1);
        grid.attach(&vl, 1, r as i32, 1, 1);
    }
    if let Some(e) = app.pw.name_entry.get() {
        let name = app.model.borrow_mut().resolve("BasicInfo/ProfileName").as_str().unwrap_or("").to_string();
        if name != e.text().as_str() {
            app.binder.quietly(|| e.set_text(&name));
        }
    }
}

// ---- buttons ------------------------------------------------------------------------------------

/// Buttons: the controller drawing in the middle and a "maps to" choice for every input around it, in the order the
/// inputs sit on the controller (left side on the left, right side on the right), like the original app.
pub fn page_buttons(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let label = |id: &str| profile_keys().iter().find(|k| k.id == id).map_or(id.to_string(), |k| k.label.to_string());
    let (map, body) = section("BUTTON MAPPING", Some("buttons"));
    pg.append(&map);
    let cols = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    body.append(&cols);
    let column = |ids: &[&str]| {
        let c = gtk::Box::new(gtk::Orientation::Vertical, 2);
        c.set_hexpand(true);
        c.set_valign(gtk::Align::Center);
        for id in ids {
            c.append(&compact(row(&label(id), Some(w(&map_drop(app, id))), None)));
        }
        c
    };
    cols.append(&column(&["L2", "L1", "FL2", "L3", "Up", "Under", "Left", "Right", "FL1", "Sel", "Camera"]));
    let mid = gtk::Box::new(gtk::Orientation::Vertical, 8);
    mid.set_valign(gtk::Align::Center);
    mid.append(&controller_art(app, 330, 220));
    mid.append(&note(
        "Default = the button keeps its own function. One target per button (keys, mouse buttons or another \
         controller input); the G7 Pro has no turbo.",
    ));
    cols.append(&mid);
    cols.append(&column(&["R2", "R1", "FR2", "TRI", "CIR", "CRO", "SQU", "R3", "FR1", "Sta", "PS"]));

    let (lay, lb) = section("LAYOUT", Some("layout"));
    pg.append(&lay);
    lb.append(&switch_row(app, "Swap left stick and D-pad", "BasicInfo/extend/swapLS2DPad", None));
    lb.append(&switch_row(app, "D-pad diagonal lock", "BasicInfo/extend/dpadDiagonalLockEnable", None));
    pg.upcast()
}

// ---- sticks -------------------------------------------------------------------------------------

pub fn page_sticks(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let weak = Rc::downgrade(app);
    pg.append(&side_switcher(&["LEFT STICK", "RIGHT STICK"], move |i| {
        if let Some(app) = weak.upgrade() {
            app.model.borrow_mut().stick_side = if i == 0 { "Left" } else { "Right" };
            app.refresh_all();
        }
    }));
    deadzone_section(app, &pg, "Sticks/$stick");
    curve_section(app, &pg, "Sticks/$stick");

    let (s, b) = section("OUTPUT", Some("stick"));
    pg.append(&s);
    b.append(&switch_row(
        app,
        "Raw trajectory",
        "Sticks/$stick/rawEnabled",
        Some("Off: circular outer edge. On: raw square-ish edge, easier diagonals."),
    ));
    b.append(&drop_row(
        app,
        "Joystick resolution",
        STICK_RESOLUTION_NAMES,
        "BasicInfo/extend/stickResolution",
        Some("G7 Pro only. Applies to both sticks."),
    ));
    let am = |k: &str| format!("Sticks/$stick/advanceMap/{k}");
    b.append(&drop_row(
        app,
        "Output as",
        STICK_OUTPUT_NAMES,
        &am("outputType"),
        None,
    ));
    b.append(&scale_row(app, "X/Y sensitivity ratio", 0, 100, &am("axisRatio"), Some("50 = equal, 0 = only X, 100 = only Y")));
    let overlap = scale(app, 0, 100, json_get(&am("cross")), json_set(&am("cross"), false));
    let out = json_get(&am("outputType"));
    app.binder.set_sensitive(&overlap, Rc::new(move |a: &App| out(a) == 3));
    b.append(&row(
        "Direction overlap",
        Some(w(&overlap)),
        Some("With direction buttons as output: 0 = four directions, 50 = eight, 100 = diagonals only"),
    ));
    b.append(&scale_row(app, "Mouse speed", 0, 100, &am("mouseDpi"), None));
    b.append(&switch_row(app, "Invert X", &am("reverseHorizontal"), None));
    b.append(&switch_row(app, "Invert Y", &am("reverseVertical"), None));
    pg.upcast()
}

// ---- motion -------------------------------------------------------------------------------------

pub fn page_motion(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    pg.append(&note("Gyro aiming (G7 Pro). Aim and Tilt are two set-ups; only one can be switched on at a time."));
    let weak = Rc::downgrade(app);
    pg.append(&side_switcher(&["AIM", "TILT"], move |i| {
        if let Some(app) = weak.upgrade() {
            app.model.borrow_mut().motion_side = if i == 0 { "Aim" } else { "Tilt" };
            app.refresh_all();
        }
    }));
    let m = |k: &str| format!("Motion/$motion/{k}");
    let am = |k: &str| format!("Motion/$motion/advanceMap/{k}");
    let (s, b) = section("ACTIVATION", Some("motion"));
    pg.append(&s);
    b.append(&not_yet(drop_row(app, "Mode", MOTION_MODE_NAMES, &m("mappingType"), None)));
    b.append(&drop_row(app, "Turn on", MOTION_ACTIVATE_NAMES, &m("activateBehavior"), None));
    b.append(&row("Activation button", Some(w(&target_drop(app, &m("triggerKey"), "None", "NC", true))), None));
    b.append(&drop_row(
        app,
        "Horizontal from",
        MOTION_ORIENTATION_NAMES,
        &m("orientation"),
        Some("Tilt takes yaw or roll only"),
    ));

    let (o, ob) = section("OUTPUT", Some("stick"));
    pg.append(&o);
    ob.append(&drop_row(app, "Output as", MOTION_OUTPUT_NAMES, &am("outputType"), None));
    ob.append(&scale_row(app, "Mouse speed (DPI)", 0, 100, &am("mouseDpi"), None));
    ob.append(&scale_row(app, "X/Y sensitivity ratio", 0, 100, &am("axisRatio"), None));
    // Confirmed by capture: Aim has invert yaw and invert Y, Tilt has invert X and invert Y (codec.rs).
    for (label, key, side) in [("Invert X (roll)", "reverseHorizontal", "Tilt"), ("Invert yaw", "reverseHorizontal_Yaw", "Aim")] {
        let path = am(key);
        let sw = toggle(app, json_get(&path), json_set(&path, true));
        app.binder.set_sensitive(&sw, Rc::new(move |a: &App| a.model.borrow().motion_side == side));
        ob.append(&row(label, Some(w(&sw)), Some(if side == "Aim" { "Aim only" } else { "Tilt only" })));
    }
    ob.append(&switch_row(app, "Invert Y", &am("reverseVertical"), None));

    deadzone_section(app, &pg, "Motion/$motion");
    curve_section(app, &pg, "Motion/$motion");
    app.binder.set_sensitive(&pg, Rc::new(|a: &App| a.product() == Product::G7Pro));
    pg.upcast()
}

// ---- triggers -----------------------------------------------------------------------------------

pub fn page_triggers(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let weak = Rc::downgrade(app);
    pg.append(&side_switcher(&["LEFT TRIGGER", "RIGHT TRIGGER"], move |i| {
        if let Some(app) = weak.upgrade() {
            app.model.borrow_mut().trigger_side = if i == 0 { "L2" } else { "R2" };
            app.refresh_all();
        }
    }));
    deadzone_section(app, &pg, "KeyProfiles/$trigger");
    curve_section(app, &pg, "KeyProfiles/$trigger");

    let (s, b) = section("HAIR TRIGGER", Some("trigger"));
    pg.append(&s);
    let base = "KeyProfiles/$trigger/hairTrigger";
    let (get, set) = hair_accessors(base);
    b.append(&row(
        "Mode",
        Some(w(&dropdown(app, &labels(HAIR_TRIGGER_NAMES), get.clone(), set, false))),
        Some("Adaptive: re-triggers as soon as the trigger moves back down. Fixed: triggers at a fixed point."),
    ));
    for (label, key, min, max) in [("Range start", "beginRange", 1, 99), ("Range end", "endRange", 2, 100)] {
        let path = format!("{base}/{key}");
        let sc = scale(app, min, max, json_get(&path), json_set(&path, false));
        let g = get.clone();
        app.binder.set_sensitive(&sc, Rc::new(move |a: &App| g(a) != 0));
        b.append(&row(label, Some(w(&sc)), None));
    }
    pg.upcast()
}

// ---- vibration ----------------------------------------------------------------------------------

pub fn page_vibration(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let mo = |k: &str| format!("BasicInfo/motor/{k}");
    let (s, b) = section("STRENGTH", Some("vibration"));
    pg.append(&s);
    b.append(&scale_row(app, "Left grip", 0, 4, &mo("leftMotor"), Some("0 = off")));
    b.append(&scale_row(app, "Right grip", 0, 4, &mo("rightMotor"), None));
    b.append(&scale_row(app, "Left trigger", 0, 4, &mo("ltMotor"), None));
    b.append(&scale_row(app, "Right trigger", 0, 4, &mo("rtMotor"), None));

    let (t, tb) = section("TRIGGER VIBRATION", Some("trigger"));
    pg.append(&t);
    let modes = labels(&["From the game", "Force (stronger the deeper you press)", "Sync with grips"]);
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
            Some("Force and sync override the game's trigger vibration"),
        ));
    }

    let (x, xb) = section("TRY IT", Some("vibration"));
    pg.append(&x);
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    for (label, triggers) in [("Try grip vibration", false), ("Try trigger vibration", true)] {
        let btn = gtk::Button::with_label(label);
        let weak = Rc::downgrade(app);
        btn.connect_clicked(move |_| {
            if let Some(app) = weak.upgrade() {
                app.test_rumble(triggers);
            }
        });
        app.binder.set_sensitive(&btn, Rc::new(|a: &App| a.can_send_commands()));
        bx.append(&btn);
    }
    xb.append(&bx);
    xb.append(&note("Plays the levels above for 0.6 s using the standard GIP rumble message."));
    pg.upcast()
}

// ---- button test --------------------------------------------------------------------------------

pub fn page_test(app: &Rc<App>) -> gtk::Widget {
    let pg = page();
    let hint = note("");
    pg.append(&hint);
    let _ = app.pw.input_hint.set(hint);
    let (s, b) = section("STICKS AND TRIGGERS", Some("stick"));
    pg.append(&s);
    let sticks = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    let (i1, i2) = (app.input.clone(), app.input.clone());
    let ls = stick_view(move || {
        let s = i1.get();
        (s.lx, s.ly)
    });
    let rs = stick_view(move || {
        let s = i2.get();
        (s.rx, s.ry)
    });
    sticks.append(&ls);
    sticks.append(&rs);
    *app.live_views.borrow_mut() = vec![ls, rs];
    b.append(&sticks);
    let bars: Vec<gtk::LevelBar> = (0..2)
        .map(|_| {
            let bar = gtk::LevelBar::for_interval(0.0, 1023.0);
            bar.set_mode(gtk::LevelBarMode::Continuous);
            for o in [gtk::LEVEL_BAR_OFFSET_LOW, gtk::LEVEL_BAR_OFFSET_HIGH, gtk::LEVEL_BAR_OFFSET_FULL] {
                bar.remove_offset_value(Some(o));
            }
            bar.set_hexpand(true);
            bar
        })
        .collect();
    b.append(&row("Left trigger", Some(w(&bars[0])), None));
    b.append(&row("Right trigger", Some(w(&bars[1])), None));
    let _ = app.pw.lt_bar.set(bars[0].clone());
    let _ = app.pw.rt_bar.set(bars[1].clone());

    let (bs, bb) = section("BUTTONS", Some("buttons"));
    pg.append(&bs);
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(16);
    for (i, name) in INPUT_BUTTON_NAMES.iter().enumerate() {
        if *name == "?" {
            continue;
        }
        let l = gtk::Label::new(Some(name));
        l.add_css_class("bw-lamp");
        flow.append(&l);
        app.pw.button_lamps.borrow_mut().push((i, l));
    }
    // Back paddles, M, Share and Xbox come from the app-mode stream (bit 16 + index in EXTRA_BUTTON_NAMES).
    for (i, name) in EXTRA_BUTTON_NAMES.iter().enumerate() {
        let l = gtk::Label::new(Some(name));
        l.add_css_class("bw-lamp");
        flow.append(&l);
        app.pw.button_lamps.borrow_mut().push((16 + i, l));
    }
    bb.append(&flow);

    let (cal, cb) = section("CALIBRATION", Some("test"));
    pg.append(&cal);
    cb.append(&note(
        "Calibration replaces what the controller has stored and cannot be undone, so it is only in the command \
         line: bulwark-cli --allow-writes calibrate triggers|sticks|motion. The stick centre fine-tune is not \
         available yet.",
    ));
    pg.upcast()
}

pub fn update_test(app: &App) {
    let (Some(lt), Some(rt), Some(hint)) = (app.pw.lt_bar.get(), app.pw.rt_bar.get(), app.pw.input_hint.get()) else {
        return;
    };
    hint.set_text(if !app.connected() {
        "Connect a controller to see its inputs."
    } else if !app.input_seen.get() {
        "Waiting for input reports… move a stick."
    } else {
        "Live values from the controller's standard input report (after its own mapping)."
    });
    for v in app.live_views.borrow().iter() {
        v.queue_draw();
    }
    let s = app.input.get();
    lt.set_value(s.left_trigger as f64);
    rt.set_value(s.right_trigger as f64);
    let e = app.extra.get();
    let mut bits = s.buttons as u32;
    for (i, on) in e.bits().iter().enumerate() {
        let on = *on || (i == 5 && s.share) || (i == 6 && s.guide);
        bits |= (on as u32) << (16 + i);
    }
    for (i, l) in app.pw.button_lamps.borrow().iter() {
        if bits & (1 << i) != 0 {
            l.add_css_class("bw-lamp-on");
        } else {
            l.remove_css_class("bw-lamp-on");
        }
    }
}
