//! The guided calibration dialog.

use crate::app::{App, Live};
use crate::widgets::note;
use bulwark_core::calibration::{Calibration, State, MOTION_TIME};
use bulwark_core::protocol::{CALIBRATE_MOTION, CALIBRATE_STICKS, CALIBRATE_TRIGGERS};
use gtk::prelude::*;
use gtk::{glib, Orientation};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const COUNTDOWN: Duration = Duration::from_secs(3);

enum Step {
    /// Explains what will happen; waits for Start.
    Intro,
    /// Nothing may be touched when the calibration starts.
    Countdown(Instant),
    Running(Calibration),
    Finished,
}

/// Driven by `tick()` from the pump timer, so that it follows the controller's stream reports.
pub struct CalibrationDialog {
    window: gtk::Window,
    text: gtk::Label,
    parts: gtk::Box,
    button: gtk::Button,
    mask: u8,
    step: RefCell<Step>,
    /// stream report handled last
    seen: Cell<u64>,
}

impl CalibrationDialog {
    pub fn open(app: &Rc<App>, mask: u8) {
        if app.calibration.borrow().is_some() || app.can_write().is_err() {
            return;
        }
        let title = match mask {
            CALIBRATE_STICKS => "Calibrate the sticks",
            CALIBRATE_TRIGGERS => "Calibrate the triggers",
            _ => "Calibrate the motion sensor",
        };
        let window = gtk::Window::builder().title(title).modal(true).resizable(false).default_width(420).build();
        window.set_transient_for(app.window.get());
        let root = gtk::Box::new(Orientation::Vertical, 14);
        root.set_margin_top(18);
        root.set_margin_bottom(18);
        root.set_margin_start(18);
        root.set_margin_end(18);
        let text = note(if mask == CALIBRATE_MOTION {
            "Put the controller on a flat surface and press Start. Do not touch it until this is done."
        } else {
            "Let go of the sticks and triggers and press Start."
        });
        text.remove_css_class("dim-label");
        let warning = note("This replaces the calibration stored in the controller. It cannot be undone.");
        let parts = gtk::Box::new(Orientation::Vertical, 4);
        let button = gtk::Button::with_label("Start");
        button.add_css_class("suggested-action");
        button.set_halign(gtk::Align::End);
        root.append(&text);
        root.append(&parts);
        root.append(&warning);
        root.append(&button);
        window.set_child(Some(&root));

        let me = Rc::new(CalibrationDialog {
            window,
            text,
            parts,
            button,
            mask,
            step: RefCell::new(Step::Intro),
            seen: Cell::new(0),
        });
        let weak = Rc::downgrade(&me);
        me.button.connect_clicked(move |_| {
            let Some(me) = weak.upgrade() else { return };
            if matches!(*me.step.borrow(), Step::Intro) {
                *me.step.borrow_mut() = Step::Countdown(Instant::now() + COUNTDOWN);
                me.button.set_label("Cancel");
                me.button.remove_css_class("suggested-action");
            } else {
                me.window.close();
            }
        });
        let (weak_me, weak_app) = (Rc::downgrade(&me), Rc::downgrade(app));
        me.window.connect_close_request(move |_| {
            if let (Some(me), Some(app)) = (weak_me.upgrade(), weak_app.upgrade()) {
                me.cancel(&app);
                *app.calibration.borrow_mut() = None;
            }
            glib::Propagation::Proceed
        });
        *app.calibration.borrow_mut() = Some(me.clone());
        me.window.present();
    }

    /// Closes the window without telling the controller (the connection is gone).
    pub fn close(&self) {
        *self.step.borrow_mut() = Step::Finished;
        self.window.destroy();
    }

    fn cancel(&self, app: &App) {
        if let Step::Running(c) = self.step.replace(Step::Finished) {
            if let Some(ctl) = app.ctl.borrow_mut().as_mut() {
                let _ = c.cancel(ctl);
            }
            app.status("Calibration cancelled; the old one is kept", false);
        }
    }

    fn finish(&self, text: &str) {
        self.text.set_text(text);
        self.button.set_label("Close");
        *self.step.borrow_mut() = Step::Finished;
    }

    pub fn tick(&self, app: &App, live: &Live) {
        if live.reports == self.seen.replace(live.reports) {
            return;
        }
        let mut step = self.step.borrow_mut();
        let next = match &mut *step {
            Step::Intro | Step::Finished => None,
            Step::Countdown(end) => {
                let left = end.saturating_duration_since(Instant::now());
                if !left.is_zero() {
                    self.text.set_text(&format!("Do not touch the controller. Starting in {}…", left.as_secs() + 1));
                    None
                } else {
                    let r = app.ctl.borrow_mut().as_mut().map(|ctl| Calibration::start(ctl, self.mask));
                    match r {
                        Some(Ok(c)) => {
                            self.text.set_text(match self.mask {
                                CALIBRATE_STICKS => "Turn each stick slowly around its edge, three full circles.",
                                CALIBRATE_TRIGGERS => "Pull each trigger all the way and let go, three times.",
                                _ => "Keep the controller still.",
                            });
                            Some(Ok(Step::Running(c)))
                        }
                        Some(Err(e)) => Some(Err(format!("The calibration did not start: {e}"))),
                        None => None,
                    }
                }
            }
            Step::Running(c) => {
                let state = app.ctl.borrow_mut().as_mut().map(|ctl| c.step(ctl, &live.stream));
                self.show_parts(c);
                match state {
                    Some(Ok(State::Running)) | None => None,
                    Some(Ok(State::Stored)) => Some(Err("Done. The new calibration is stored.".into())),
                    Some(Ok(State::TimedOut)) => {
                        Some(Err("Not everything was moved far enough in time. The old calibration is kept.".into()))
                    }
                    Some(Err(e)) => Some(Err(format!("The calibration failed: {e}"))),
                }
            }
        };
        drop(step);
        match next {
            Some(Ok(running)) => *self.step.borrow_mut() = running,
            Some(Err(text)) => self.finish(&text),
            None => {}
        }
    }

    /// One line per stick or trigger with a check mark once it has passed.
    fn show_parts(&self, c: &Calibration) {
        if self.mask == CALIBRATE_MOTION {
            if self.parts.first_child().is_none() {
                let bar = gtk::ProgressBar::new();
                self.parts.append(&bar);
                let start = Instant::now();
                glib::timeout_add_local(Duration::from_millis(50), move || {
                    bar.set_fraction((start.elapsed().as_secs_f64() / MOTION_TIME.as_secs_f64()).min(1.0));
                    if bar.fraction() < 1.0 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
                });
            }
            return;
        }
        let mut child = self.parts.first_child();
        for (name, passed) in c.parts() {
            let mut name = name.to_string();
            name[..1].make_ascii_uppercase();
            let text = format!("{} {name}", if passed { "✓" } else { "○" });
            match child.and_downcast::<gtk::Label>() {
                Some(l) => {
                    l.set_text(&text);
                    child = l.next_sibling();
                }
                None => {
                    let l = gtk::Label::new(Some(&text));
                    l.set_xalign(0.0);
                    self.parts.append(&l);
                    child = None;
                }
            }
        }
    }
}
