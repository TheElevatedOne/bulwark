//! Small GTK 4 helpers: value bindings between widgets and the profile JSON, a curve editor, a two-handle range
//! slider, an input preview, card glyphs and layout helpers. Plain GTK 4, no libadwaita.

use crate::app::{App, Get, Pred, Set};
use bulwark_core::jsonx::{as_int, Json, JsonExt};
use gtk::prelude::*;
use gtk::cairo;
use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

// ---- bindings -----------------------------------------------------------------------------------

enum Kind {
    Scale(gtk::Scale),
    Switch(gtk::Switch),
    Drop(gtk::DropDown),
    Seg(Vec<gtk::ToggleButton>),
    Colour(gtk::ColorDialogButton),
    Redraw,
    Plain,
}

struct Binding {
    widget: gtk::Widget,
    kind: Kind,
    get: Option<Get>,
    sensitive: Option<Pred>,
    visible: Option<Pred>,
}

/// Widgets whose integer value mirrors something in the model. `refresh()` re-reads every bound value; a value
/// the user changes is written through its setter and followed by `App::model_changed()`.
#[derive(Default)]
pub struct Binder {
    list: RefCell<Vec<Binding>>,
    updating: Cell<bool>,
}

impl Binder {
    pub fn updating(&self) -> bool {
        self.updating.get()
    }

    /// Runs `f` with change notifications suppressed (for programmatic widget updates).
    pub fn quietly(&self, f: impl FnOnce()) {
        let was = self.updating.replace(true);
        f();
        self.updating.set(was);
    }

    fn add(&self, widget: gtk::Widget, kind: Kind, get: Option<Get>) {
        self.list.borrow_mut().push(Binding { widget, kind, get, sensitive: None, visible: None });
    }

    /// Re-reads every bound value from the model and re-evaluates sensitivity.
    pub fn refresh(&self, app: &App) {
        let was = self.updating.replace(true);
        let list = self.list.borrow();
        for b in list.iter() {
            let v = b.get.as_ref().map(|g| g(app)).unwrap_or(0);
            match &b.kind {
                Kind::Scale(s) => s.set_value(v as f64),
                Kind::Switch(s) => s.set_active(v != 0),
                Kind::Drop(d) => {
                    let n = d.model().map_or(0, |m| m.n_items());
                    d.set_selected(if v >= 0 && (v as u32) < n { v as u32 } else { 0 });
                }
                Kind::Seg(buttons) => {
                    for (i, t) in buttons.iter().enumerate() {
                        t.set_active(i as i64 == v);
                    }
                }
                Kind::Colour(c) => c.set_rgba(&rgba(v)),
                Kind::Redraw => b.widget.queue_draw(),
                Kind::Plain => {}
            }
            if let Some(p) = &b.sensitive {
                b.widget.set_sensitive(p(app));
            }
            if let Some(p) = &b.visible {
                b.widget.set_visible(p(app));
            }
        }
        self.updating.set(was);
    }

    /// Extra hook for sensitivity, evaluated on every refresh.
    pub fn set_sensitive(&self, w: &impl IsA<gtk::Widget>, pred: Pred) {
        self.with(w.as_ref(), |b| b.sensitive = Some(pred));
    }

    /// The same for visibility, for settings that only matter with a certain choice elsewhere.
    pub fn set_visible(&self, w: &impl IsA<gtk::Widget>, pred: Pred) {
        self.with(w.as_ref(), |b| b.visible = Some(pred));
    }

    fn with(&self, w: &gtk::Widget, change: impl FnOnce(&mut Binding)) {
        let mut list = self.list.borrow_mut();
        if let Some(b) = list.iter_mut().find(|b| &b.widget == w) {
            return change(b);
        }
        let mut b = Binding { widget: w.clone(), kind: Kind::Plain, get: None, sensitive: None, visible: None };
        change(&mut b);
        list.push(b);
    }

    /// A custom-drawn widget that reads the model itself: redrawn on every refresh().
    pub fn redraw<W: IsA<gtk::Widget>>(&self, w: W) -> W {
        self.add(w.clone().upcast(), Kind::Redraw, None);
        w
    }
}

fn changed_from(app: &Rc<App>, set: &Set, value: i64) {
    if app.binder.updating() {
        return; // set by refresh(), not by the user
    }
    set(app, value);
    app.model_changed();
}

pub fn scale(app: &Rc<App>, min: i64, max: i64, get: Get, set: Set) -> gtk::Scale {
    let s = gtk::Scale::with_range(gtk::Orientation::Horizontal, min as f64, max as f64, 1.0);
    s.set_digits(0);
    s.set_draw_value(true);
    s.set_value_pos(gtk::PositionType::Right);
    s.set_hexpand(true);
    s.set_size_request(180, -1);
    let weak = Rc::downgrade(app);
    s.connect_value_changed(move |r| {
        if let Some(app) = weak.upgrade() {
            changed_from(&app, &set, r.value().round() as i64);
        }
    });
    app.binder.add(s.clone().upcast(), Kind::Scale(s.clone()), Some(get));
    s
}

/// A GtkSwitch bound to a 0/1 value.
pub fn toggle(app: &Rc<App>, get: Get, set: Set) -> gtk::Switch {
    let s = gtk::Switch::new();
    s.set_halign(gtk::Align::End);
    s.set_valign(gtk::Align::Center);
    let weak = Rc::downgrade(app);
    s.connect_active_notify(move |s| {
        if let Some(app) = weak.upgrade() {
            changed_from(&app, &set, s.is_active() as i64);
        }
    });
    app.binder.add(s.clone().upcast(), Kind::Switch(s.clone()), Some(get));
    s
}

/// 0xRRGGBB
fn rgba(v: i64) -> gtk::gdk::RGBA {
    let c = |shift: u32| (v >> shift & 0xFF) as f32 / 255.0;
    gtk::gdk::RGBA::new(c(16), c(8), c(0), 1.0)
}

/// A colour picker bound to a 0xRRGGBB value.
pub fn colour_button(app: &Rc<App>, title: &str, get: Get, set: Set) -> gtk::ColorDialogButton {
    let dialog = gtk::ColorDialog::new();
    dialog.set_title(title);
    dialog.set_with_alpha(false);
    let b = gtk::ColorDialogButton::new(Some(dialog));
    b.set_halign(gtk::Align::End);
    let weak = Rc::downgrade(app);
    b.connect_rgba_notify(move |b| {
        if let Some(app) = weak.upgrade() {
            let c = b.rgba();
            let value = [c.red(), c.green(), c.blue()].iter().fold(0, |v, c| v << 8 | (c * 255.0).round() as i64);
            changed_from(&app, &set, value);
        }
    });
    app.binder.add(b.clone().upcast(), Kind::Colour(b.clone()), Some(get));
    b
}

pub fn dropdown(app: &Rc<App>, labels: &[String], get: Get, set: Set, searchable: bool) -> gtk::DropDown {
    let strs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let d = gtk::DropDown::from_strings(&strs);
    if searchable {
        d.set_enable_search(true);
        d.set_expression(Some(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            None::<&gtk::Expression>,
            "string",
        )));
    }
    d.set_halign(gtk::Align::End);
    let weak = Rc::downgrade(app);
    d.connect_selected_notify(move |d| {
        let sel = d.selected();
        if sel != gtk::INVALID_LIST_POSITION {
            if let Some(app) = weak.upgrade() {
                changed_from(&app, &set, sel as i64);
            }
        }
    });
    app.binder.add(d.clone().upcast(), Kind::Drop(d.clone()), Some(get));
    d
}

/// A row of grouped toggle buttons (one per label), for short choices.
pub fn segmented(app: &Rc<App>, labels: &[String], get: Get, set: Set) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bx.add_css_class("linked");
    bx.set_valign(gtk::Align::Center);
    let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
    for (i, l) in labels.iter().enumerate() {
        let t = gtk::ToggleButton::with_label(l);
        if let Some(first) = buttons.first() {
            t.set_group(Some(first));
        }
        let weak = Rc::downgrade(app);
        let set = set.clone();
        t.connect_toggled(move |t| {
            if !t.is_active() {
                return;
            }
            if let Some(app) = weak.upgrade() {
                changed_from(&app, &set, i as i64);
            }
        });
        bx.append(&t);
        buttons.push(t);
    }
    app.binder.add(bx.clone().upcast(), Kind::Seg(buttons), Some(get));
    bx
}

/// Integer accessors for the JSON value at `path` in the current profile (see `Model::resolve`).
pub fn json_get(path: &str) -> Get {
    let path = path.to_string();
    Rc::new(move |app: &App| {
        let mut m = app.model.borrow_mut();
        match m.resolve(&path) {
            Json::Bool(b) => *b as i64,
            j => as_int(j).unwrap_or(0),
        }
    })
}

pub fn json_set(path: &str, as_bool: bool) -> Set {
    let path = path.to_string();
    Rc::new(move |app: &App, v: i64| {
        let mut m = app.model.borrow_mut();
        *m.resolve(&path) = if as_bool { Json::Bool(v != 0) } else { Json::from(v) };
    })
}

// ---- curve editor -------------------------------------------------------------------------------

const PAD: f64 = 14.0;

fn iget(j: &Json, fallback: i64) -> f64 {
    as_int(j).unwrap_or(fallback) as f64
}

/// Model points of the curve in 0..100 space: start, 3 middle, end.
fn model_points(o: &Json) -> [(f64, f64); 5] {
    let dz = &o["deadzone"];
    let pts = &o["curve"]["points"];
    let mut p = [(0.0, 0.0); 5];
    p[0] = (iget(&dz["beginDeadzone"], 0), iget(&dz["beginAntiDeadzone"], 0));
    for i in 0..3 {
        let d = 25 * (i as i64 + 1);
        p[i + 1] = (iget(&pts[i]["x"], d), iget(&pts[i]["y"], d));
    }
    p[4] = (iget(&dz["endDeadzone"], 100), iget(&dz["endAntiDeadzone"], 100));
    p
}

/// Output for input t (0..1) for the non-custom curve types. The real firmware formulas are unknown; this is
/// only a visual approximation.
fn shape(kind: i64, curvature: i64, t: f64) -> f64 {
    let k = (curvature as f64 - 50.0) / 50.0; // -1..1
    match kind {
        1 => {
            if k >= 0.0 {
                t.powf(1.0 + 2.0 * k)
            } else {
                1.0 - (1.0 - t).powf(1.0 - 2.0 * k)
            }
        }
        2 => {
            let s = t * t * (3.0 - 2.0 * t);
            let sign = if k >= 0.0 { 1.0 } else { -1.0 };
            t + (s - t) * sign * if k == 0.0 { 1.0 } else { k.abs() }
        }
        _ => t,
    }
}

fn set_fg(cr: &cairo::Context, fg: &gtk::gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, alpha);
}

/// Response curve editor: draws deadzone/anti-deadzone/curve of the object at `owner` (which has "deadzone" and
/// "curve" members); the three middle points can be dragged when curve.type == 3 (custom).
pub fn curve_editor(app: &Rc<App>, owner: &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.add_css_class("bw-curve");
    area.set_content_width(260);
    area.set_content_height(220);
    let dragging = Rc::new(Cell::new(-1i32));
    let start = Rc::new(Cell::new((0.0f64, 0.0f64)));

    let weak = Rc::downgrade(app);
    let owner_d = owner.to_string();
    let drag_d = dragging.clone();
    area.set_draw_func(move |area, cr, w, h| {
        let Some(app) = weak.upgrade() else { return };
        let Ok(mut m) = app.model.try_borrow_mut() else { return };
        let o = m.resolve(&owner_d).clone();
        drop(m);
        let fg = area.color();
        let (w, h) = (w as f64, h as f64);
        let (x0, y0, sx, sy) = (PAD, h - PAD, (w - 2.0 * PAD) / 100.0, (h - 2.0 * PAD) / 100.0);
        let x = |v: f64| x0 + v * sx;
        let y = |v: f64| y0 - v * sy;

        // grid
        cr.set_line_width(1.0);
        set_fg(cr, &fg, 0.15);
        for i in 0..=4 {
            let v = i as f64 * 25.0;
            cr.move_to(x(v), y(0.0));
            cr.line_to(x(v), y(100.0));
            cr.move_to(x(0.0), y(v));
            cr.line_to(x(100.0), y(v));
        }
        let _ = cr.stroke();

        let p = model_points(&o);
        let kind = as_int(&o["curve"]["type"]).unwrap_or(0);
        let curvature = as_int(&o["curve"]["curvature"]).unwrap_or(100);
        // deadzone shading
        set_fg(cr, &fg, 0.08);
        cr.rectangle(x(0.0), y(100.0), p[0].0 * sx, 100.0 * sy);
        cr.rectangle(x(p[4].0), y(100.0), (100.0 - p[4].0) * sx, 100.0 * sy);
        let _ = cr.fill();

        // curve
        set_fg(cr, &fg, 0.9);
        cr.set_line_width(2.5);
        cr.move_to(x(0.0), y(0.0));
        cr.line_to(x(p[0].0), y(0.0));
        if kind == 3 {
            for q in &p {
                cr.line_to(x(q.0), y(q.1));
            }
        } else {
            for i in 0..=40 {
                let t = i as f64 / 40.0;
                let px = p[0].0 + t * (p[4].0 - p[0].0);
                let py = p[0].1 + shape(kind, curvature, t) * (p[4].1 - p[0].1);
                cr.line_to(x(px), y(py));
            }
        }
        cr.line_to(x(100.0), y(p[4].1));
        let _ = cr.stroke();

        if kind == 3 {
            for i in 1..=3 {
                let r = if i as i32 - 1 == drag_d.get() { 7.0 } else { 5.0 };
                cr.arc(x(p[i].0), y(p[i].1), r, 0.0, 2.0 * PI);
                let _ = cr.fill();
            }
        }
    });

    let drag = gtk::GestureDrag::new();
    {
        let weak = Rc::downgrade(app);
        let owner = owner.to_string();
        let (dragging, start) = (dragging.clone(), start.clone());
        drag.connect_drag_begin(move |g, px, py| {
            dragging.set(-1);
            let (Some(app), Some(a)) = (weak.upgrade(), g.widget()) else { return };
            let o = app.model.borrow_mut().resolve(&owner).clone();
            if as_int(&o["curve"]["type"]).unwrap_or(0) != 3 {
                return;
            }
            let (w, h) = (a.width() as f64, a.height() as f64);
            let (sx, sy) = ((w - 2.0 * PAD) / 100.0, (h - 2.0 * PAD) / 100.0);
            let p = model_points(&o);
            for i in 1..=3 {
                let (qx, qy) = (PAD + p[i].0 * sx, h - PAD - p[i].1 * sy);
                if (qx - px).hypot(qy - py) < 14.0 {
                    dragging.set(i as i32 - 1);
                }
            }
            start.set((px, py));
        });
    }
    {
        let weak = Rc::downgrade(app);
        let owner = owner.to_string();
        let (dragging, start) = (dragging.clone(), start.clone());
        drag.connect_drag_update(move |g, dx, dy| {
            let i = dragging.get();
            if i < 0 {
                return;
            }
            let (Some(app), Some(a)) = (weak.upgrade(), g.widget()) else { return };
            let i = i as usize;
            let (w, h) = (a.width() as f64, a.height() as f64);
            let (sx0, sy0) = start.get();
            let vx = (sx0 + dx - PAD) / ((w - 2.0 * PAD) / 100.0);
            let vy = (h - PAD - (sy0 + dy)) / ((h - 2.0 * PAD) / 100.0);
            {
                let mut m = app.model.borrow_mut();
                let o = m.resolve(&owner);
                let p = model_points(o);
                let lo = p[i].0 + 1.0;
                let hi = p[i + 2].0 - 1.0;
                let pt = o.at("curve").at("points").at_i(i);
                *pt.at("x") = Json::from(vx.clamp(lo, lo.max(hi)).round() as i64);
                *pt.at("y") = Json::from(vy.clamp(0.0, 100.0).round() as i64);
            }
            a.queue_draw();
        });
    }
    {
        let weak = Rc::downgrade(app);
        drag.connect_drag_end(move |g, _, _| {
            if dragging.get() < 0 {
                return;
            }
            dragging.set(-1);
            if let Some(a) = g.widget() {
                a.queue_draw();
            }
            if let Some(app) = weak.upgrade() {
                app.model_changed();
            }
        });
    }
    area.add_controller(drag);
    app.curve_editors.borrow_mut().push(area.clone());
    area
}

// ---- stick view ---------------------------------------------------------------------------------

/// Stick preview, both positions -1..1 with up positive: the ring is where the stick is, the dot what the
/// controller sends.
pub fn stick_view(value: impl Fn() -> ((f64, f64), (f64, f64)) + 'static) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(170);
    area.set_content_height(170);
    area.set_draw_func(move |a, cr, w, h| {
        let (raw, sent) = value();
        let fg = a.color();
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = w.min(h) as f64 / 2.0 - 8.0;
        set_fg(cr, &fg, 0.25);
        cr.set_line_width(1.0);
        cr.rectangle(cx - r, cy - r, 2.0 * r, 2.0 * r);
        cr.move_to(cx - r, cy);
        cr.line_to(cx + r, cy);
        cr.move_to(cx, cy - r);
        cr.line_to(cx, cy + r);
        let _ = cr.stroke();
        cr.arc(cx, cy, r, 0.0, 2.0 * PI);
        let _ = cr.stroke();
        set_fg(cr, &fg, 0.6);
        cr.set_line_width(2.0);
        cr.arc(cx + r * raw.0, cy - r * raw.1, 9.0, 0.0, 2.0 * PI);
        let _ = cr.stroke();
        set_fg(cr, &fg, 0.95);
        cr.arc(cx + r * sent.0, cy - r * sent.1, 5.0, 0.0, 2.0 * PI);
        let _ = cr.fill();
    });
    area
}

/// A bar that grows from the middle, for values -1..1.
pub fn centre_bar(value: impl Fn() -> f64 + 'static) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.add_css_class("bw-accent");
    area.set_hexpand(true);
    area.set_content_height(10);
    area.set_valign(gtk::Align::Center);
    area.set_draw_func(move |a, cr, w, h| {
        let v = value().clamp(-1.0, 1.0);
        let (c, w, h) = (a.color(), w as f64, h as f64);
        set_fg(cr, &c, 0.2);
        cr.rectangle(0.0, h / 2.0 - 2.0, w, 4.0);
        let _ = cr.fill();
        set_fg(cr, &c, 1.0);
        cr.rectangle(w / 2.0 + v.min(0.0) * w / 2.0, 0.0, v.abs() * w / 2.0 + 1.0, h);
        let _ = cr.fill();
    });
    area
}

// ---- range slider -------------------------------------------------------------------------------

const RANGE_PAD_L: f64 = 8.0;
const RANGE_PAD_R: f64 = 78.0;

fn range_x(min: i64, max: i64, v: i64, w: f64) -> f64 {
    RANGE_PAD_L + (w - RANGE_PAD_L - RANGE_PAD_R) * (v - min) as f64 / (max - min) as f64
}

/// Two-handle range slider over two integer model values (lo < hi), e.g. a dead zone's start and end.
pub fn range_slider(app: &Rc<App>, min: i64, max: i64, lo: &str, hi: &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.add_css_class("bw-range");
    area.set_hexpand(true);
    area.set_size_request(140, 26);
    let (lo, hi) = (lo.to_string(), hi.to_string());
    let read = {
        let (lo, hi) = (lo.clone(), hi.clone());
        move |app: &App| -> Option<(i64, i64)> {
            let mut m = app.model.try_borrow_mut().ok()?;
            let l = as_int(m.resolve(&lo)).unwrap_or(min);
            let h = as_int(m.resolve(&hi)).unwrap_or(max);
            Some((l, h))
        }
    };
    let read = Rc::new(read);
    {
        let weak = Rc::downgrade(app);
        let read = read.clone();
        area.set_draw_func(move |a, cr, w, h| {
            let Some(app) = weak.upgrade() else { return };
            let Some((l, hv)) = read(&app) else { return };
            let acc = a.color(); // .bw-range colour = theme accent
            let (w, h) = (w as f64, h as f64);
            let y = h / 2.0;
            let (x0, x1) = (range_x(min, max, l, w), range_x(min, max, hv, w));
            set_fg(cr, &acc, 0.25);
            cr.rectangle(RANGE_PAD_L, y - 1.5, w - RANGE_PAD_L - RANGE_PAD_R, 3.0);
            let _ = cr.fill();
            set_fg(cr, &acc, 1.0);
            cr.rectangle(x0, y - 2.5, x1 - x0, 5.0);
            let _ = cr.fill();
            for x in [x0, x1] {
                cr.new_sub_path();
                cr.arc(x, y, 7.0, 0.0, 2.0 * PI);
            }
            let _ = cr.fill();
            if let Some(p) = a.parent() {
                set_fg(cr, &p.color(), 1.0);
            }
            let text = format!("{l} – {hv}");
            cr.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
            cr.set_font_size(13.0);
            if let Ok(e) = cr.text_extents(&text) {
                cr.move_to(w - e.width() - e.x_bearing() - 2.0, y - e.height() / 2.0 - e.y_bearing());
                let _ = cr.show_text(&text);
            }
        });
    }
    let dragging = Rc::new(Cell::new(0i32)); // 0 = lo, 1 = hi
    let start_x = Rc::new(Cell::new(0.0f64));
    let apply: Rc<dyn Fn(&gtk::Widget, f64)> = {
        let weak = Rc::downgrade(app);
        let (lo, hi, dragging) = (lo.clone(), hi.clone(), dragging.clone());
        Rc::new(move |w: &gtk::Widget, x: f64| {
            let Some(app) = weak.upgrade() else { return };
            let width = w.width() as f64;
            let t = (x - RANGE_PAD_L) / (width - RANGE_PAD_L - RANGE_PAD_R).max(1.0);
            let v = min + (t.clamp(0.0, 1.0) * (max - min) as f64).round() as i64;
            {
                let mut m = app.model.borrow_mut();
                let l = as_int(m.resolve(&lo)).unwrap_or(min);
                let h = as_int(m.resolve(&hi)).unwrap_or(max);
                if dragging.get() == 0 {
                    *m.resolve(&lo) = Json::from(v.min(h - 1));
                } else {
                    *m.resolve(&hi) = Json::from(v.max(l + 1));
                }
            }
            w.queue_draw();
            app.model_changed();
        })
    };
    let drag = gtk::GestureDrag::new();
    {
        let weak = Rc::downgrade(app);
        let (read, dragging, start_x, apply) = (read.clone(), dragging.clone(), start_x.clone(), apply.clone());
        drag.connect_drag_begin(move |g, x, _| {
            let (Some(app), Some(w)) = (weak.upgrade(), g.widget()) else { return };
            let Some((l, h)) = read(&app) else { return };
            let width = w.width() as f64;
            let (x0, x1) = (range_x(min, max, l, width), range_x(min, max, h, width));
            dragging.set(if (x - x0).abs() <= (x - x1).abs() { 0 } else { 1 });
            start_x.set(x);
            apply(&w, x);
        });
    }
    drag.connect_drag_update(move |g, dx, _| {
        if let Some(w) = g.widget() {
            apply(&w, start_x.get() + dx);
        }
    });
    area.add_controller(drag);
    app.binder.redraw(area)
}

// ---- glyphs and layout --------------------------------------------------------------------------

/// Small glyph for the sidebar, drawn in the text colour.
pub fn glyph(name: &'static str) -> gtk::DrawingArea {
    let g = gtk::DrawingArea::new();
    g.set_content_width(16);
    g.set_content_height(16);
    g.set_valign(gtk::Align::Center);
    g.set_draw_func(move |a, cr, _, _| {
        let c = a.color();
        set_fg(cr, &c, c.alpha() as f64);
        cr.set_line_width(1.6);
        match name {
            "vibration" => {
                cr.rectangle(5.0, 4.0, 6.0, 8.0);
                let _ = cr.fill();
                for x in [2.0, 14.0] {
                    cr.move_to(x, 4.0);
                    cr.line_to(x, 12.0);
                }
                let _ = cr.stroke();
            }
            "trigger" => {
                cr.move_to(4.0, 14.0);
                cr.line_to(4.0, 6.0);
                cr.curve_to(4.0, 2.0, 12.0, 2.0, 12.0, 6.0);
                cr.line_to(12.0, 14.0);
                cr.close_path();
                let _ = cr.fill();
            }
            "stick" => {
                cr.arc(8.0, 8.0, 6.0, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                cr.arc(8.0, 8.0, 2.5, 0.0, 2.0 * PI);
                let _ = cr.fill();
            }
            "motion" => {
                cr.arc(8.0, 8.0, 6.0, 0.0, 2.0 * PI);
                let _ = cr.stroke();
                let _ = cr.save();
                cr.translate(8.0, 8.0);
                cr.scale(1.0, 0.4);
                cr.arc(0.0, 0.0, 6.0, 0.0, 2.0 * PI);
                let _ = cr.restore();
                let _ = cr.stroke();
            }
            "controller" => {
                cr.move_to(3.0, 5.0);
                cr.line_to(13.0, 5.0);
                cr.line_to(15.0, 13.0);
                cr.line_to(11.0, 12.0);
                cr.line_to(5.0, 12.0);
                cr.line_to(1.0, 13.0);
                cr.close_path();
                let _ = cr.fill();
            }
            "buttons" => {
                for (x, y) in [(8.0, 3.5), (12.5, 8.0), (8.0, 12.5), (3.5, 8.0)] {
                    cr.new_sub_path();
                    cr.arc(x, y, 2.2, 0.0, 2.0 * PI);
                }
                let _ = cr.fill();
            }
            "home" => {
                cr.move_to(1.5, 8.0);
                cr.line_to(8.0, 2.0);
                cr.line_to(14.5, 8.0);
                let _ = cr.stroke();
                cr.rectangle(4.0, 8.0, 8.0, 6.0);
                let _ = cr.fill();
            }
            "light" => {
                cr.arc(8.0, 8.0, 2.6, 0.0, 2.0 * PI);
                let _ = cr.fill();
                for i in 0..8 {
                    let (s, c) = (i as f64 * PI / 4.0).sin_cos();
                    cr.move_to(8.0 + 4.6 * c, 8.0 + 4.6 * s);
                    cr.line_to(8.0 + 6.6 * c, 8.0 + 6.6 * s);
                }
                let _ = cr.stroke();
            }
            "profile" => {
                cr.rectangle(3.0, 3.0, 10.0, 10.0);
                let _ = cr.stroke();
                cr.rectangle(5.5, 6.0, 5.0, 1.6);
                cr.rectangle(5.5, 9.0, 5.0, 1.6);
                let _ = cr.fill();
            }
            "curve" => {
                cr.move_to(2.0, 14.0);
                cr.curve_to(8.0, 14.0, 8.0, 2.0, 14.0, 2.0);
                let _ = cr.stroke();
            }
            "layout" => {
                for (x, y) in [(2.0, 2.0), (9.0, 2.0), (2.0, 9.0), (9.0, 9.0)] {
                    cr.rectangle(x, y, 5.0, 5.0);
                }
                let _ = cr.stroke();
            }
            _ => {
                // "test" and fallback
                cr.move_to(3.0, 8.0);
                cr.line_to(7.0, 12.0);
                cr.line_to(13.0, 4.0);
                let _ = cr.stroke();
            }
        }
    });
    g
}

/// A titled list of settings. Returns the whole and the box to append rows to.
pub fn section(title: &str) -> (gtk::Box, gtk::Box) {
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let t = gtk::Label::new(Some(title));
    t.add_css_class("heading");
    t.set_xalign(0.0);
    bx.append(&t);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for c in ["view", "frame", "bw-list"] {
        body.add_css_class(c);
    }
    bx.append(&body);
    (bx, body)
}

/// One setting: its name with an optional explanation on the left, the control on the right.
pub fn row(label: &str, control: Option<&gtk::Widget>, hint: Option<&str>) -> gtk::Box {
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_valign(gtk::Align::Center);
    let l = gtk::Label::new(Some(label));
    l.set_xalign(0.0);
    text.append(&l);
    let hint = hint.map(|h| {
        let h = note(h);
        h.add_css_class("bw-hint");
        text.append(&h);
        h
    });
    r.append(&text);
    if let Some(c) = control {
        if c.hexpands() {
            // sliders: the same left edge for all of them, so the hint wraps
            text.set_size_request(250, -1);
            if let Some(h) = hint {
                h.set_max_width_chars(30);
            }
        } else {
            text.set_hexpand(true);
        }
        c.set_valign(gtk::Align::Center);
        r.append(c);
    }
    r
}

/// Rows in side-by-side columns: the name takes what it needs, without the common left edge.
pub fn compact(r: gtk::Box) -> gtk::Box {
    if let Some(text) = r.first_child() {
        text.set_size_request(-1, -1);
    }
    r
}

pub fn side_switcher(labels: &[&str], on_select: impl Fn(usize) + 'static) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bx.add_css_class("linked");
    bx.set_halign(gtk::Align::Center);
    let on_select = Rc::new(on_select);
    let mut first: Option<gtk::ToggleButton> = None;
    for (i, l) in labels.iter().enumerate() {
        let b = gtk::ToggleButton::with_label(l);
        b.set_size_request(140, -1);
        match &first {
            Some(f) => b.set_group(Some(f)),
            None => {
                b.set_active(true);
                first = Some(b.clone());
            }
        }
        let f = on_select.clone();
        b.connect_toggled(move |t| {
            if t.is_active() {
                f(i);
            }
        });
        bx.append(&b);
    }
    bx
}

pub fn note(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("dim-label");
    l.set_wrap(true);
    l.set_xalign(0.0);
    l
}

/// Owned label list for option tables.
pub fn labels(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

