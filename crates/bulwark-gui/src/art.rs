//! Original controller illustration for Bulwark. Geometry is our own, on a 300 x 200 unit canvas, following the
//! G7-style physical layout (offset sticks, faceplate, bumpers with L5/R5 next to them); no vendor artwork is used.

use gtk::cairo::{self, Context, LineJoin, LinearGradient};
use gtk::gdk::RGBA;
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgb {
    fn hex(s: &str) -> Rgb {
        let v = u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0);
        Rgb {
            r: ((v >> 16) & 0xff) as f64 / 255.0,
            g: ((v >> 8) & 0xff) as f64 / 255.0,
            b: (v & 0xff) as f64 / 255.0,
            a: 1.0,
        }
    }
    pub fn from_rgba(c: &RGBA) -> Rgb {
        Rgb { r: c.red() as f64, g: c.green() as f64, b: c.blue() as f64, a: c.alpha() as f64 }
    }
    fn with_alpha(self, a: f64) -> Rgb {
        Rgb { a, ..self }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ArtColors {
    /// shell
    pub body: Rgb,
    /// top of the face panel (the Black-Red edition's frosted red), fades into...
    pub face_top: Rgb,
    /// ...the lower face panel
    pub faceplate: Rgb,
    /// textured grips
    pub grips: Rgb,
    /// shoulder buttons
    pub bumpers: Rgb,
    /// light rings around the sticks
    pub ring: Rgb,
    /// face/centre buttons and stick caps
    pub buttons: Rgb,
    /// D-pad well
    pub dpad: Rgb,
    pub outline: Rgb,
    /// true: use the GTK theme's foreground instead (unknown edition)
    pub themed: bool,
}

#[allow(clippy::too_many_arguments)]
fn scheme(body: &str, top: &str, face: &str, grips: &str, bumpers: &str, ring: &str, buttons: &str, dpad: &str, outline: &str) -> ArtColors {
    ArtColors {
        body: Rgb::hex(body),
        face_top: Rgb::hex(top),
        faceplate: Rgb::hex(face),
        grips: Rgb::hex(grips),
        bumpers: Rgb::hex(bumpers),
        ring: Rgb::hex(ring),
        buttons: Rgb::hex(buttons),
        dpad: Rgb::hex(dpad),
        outline: Rgb::hex(outline),
        themed: false,
    }
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// Names offered in the colour override dropdown (index 0 = "Automatic").
pub const ART_SCHEME_NAMES: &[&str] =
    &["Automatic", "White", "Black", "Black-Red", "Black-Pink", "Blue", "Purple", "Orange", "Pink", "Gray", "Outline"];

/// Colour schemes by edition name ("White", "Black", "Black-Red", ...). Unknown names give a themed outline drawing.
pub fn art_colors_for(edition: &str) -> ArtColors {
    //                           body       faceTop    faceplate  grips      bumpers    ring       buttons    dpad       outline
    match norm(edition).as_str() {
        "white" => scheme("#e8e7e3", "#f7f7f5", "#f7f7f5", "#d0cfcb", "#c9cacc", "#ffffff", "#e4e3df", "#c4c6c9", "#3a3a3c"),
        "black" => scheme("#1d1d20", "#2a2b2f", "#202124", "#121214", "#85878b", "#d8d8d8", "#151517", "#9a9ca0", "#050506"),
        // semi-transparent red over a black shell: red at the top fading to black (the user's photos look lighter
        // only because of the flash)
        "blackred" | "redblack" => {
            scheme("#141416", "#8c1d25", "#121214", "#0e0e10", "#85878b", "#dedede", "#141416", "#9c9ea2", "#050506")
        }
        "blackpink" | "pinkblack" => {
            scheme("#1c1c1f", "#c25381", "#1f1f22", "#121214", "#85878b", "#dedede", "#141416", "#9c9ea2", "#050506")
        }
        "blue" => scheme("#22406e", "#4a7bc4", "#2e5590", "#1a3257", "#9db3d6", "#e6eefb", "#1b2f50", "#aab6c8", "#0a1424"),
        "purple" => scheme("#3d2c63", "#7a62b8", "#4d3a80", "#2e2149", "#b4a6d6", "#efeafa", "#2c2047", "#b2abc4", "#130c22"),
        "orange" => scheme("#1d1d20", "#e2843a", "#25252a", "#121214", "#d4772d", "#f6dcc4", "#151517", "#9c9ea2", "#050506"),
        "pink" | "gradientpink" => {
            scheme("#efc6d4", "#f3a9c3", "#f8dbe5", "#e2aec0", "#e9b3c6", "#ffffff", "#f3d3de", "#d9c3cb", "#4a2433")
        }
        "gray" | "grey" | "gradientgray" => {
            scheme("#7d8086", "#a7aab0", "#8d9096", "#62656a", "#b5b7bb", "#f0f0f0", "#6b6e73", "#c6c8cb", "#1d1e20")
        }
        _ => {
            let z = Rgb { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
            ArtColors {
                body: z,
                face_top: z,
                faceplate: z,
                grips: z,
                bumpers: z,
                ring: z,
                buttons: z,
                dpad: z,
                outline: z,
                themed: true,
            }
        }
    }
}

fn set(cr: &Context, c: Rgb, alpha: f64) {
    cr.set_source_rgba(c.r, c.g, c.b, c.a * alpha);
}

/// Geometry on a 300 x 200 canvas, measured from the user's photo of their G7 Pro (scale 0.27, centred on the guide
/// button, left/right averaged to cancel the camera's perspective). Face panel = 80 % of the width.
fn shell_path(cr: &Context) {
    cr.new_path();
    cr.move_to(150.0, 9.0);
    // left half, top centre -> bottom centre
    cr.curve_to(110.0, 9.0, 72.0, 10.0, 52.0, 14.0); // top edge (slight arch)
    cr.curve_to(38.0, 17.0, 31.0, 28.0, 29.0, 44.0); // top-left shoulder
    cr.curve_to(25.0, 66.0, 20.0, 92.0, 17.0, 122.0); // outer side, widening into the grip
    cr.curve_to(14.0, 150.0, 16.0, 176.0, 28.0, 187.0); // grip outer edge
    cr.curve_to(40.0, 197.0, 62.0, 196.0, 70.0, 186.0); // rounded grip tip
    cr.curve_to(76.0, 176.0, 82.0, 158.0, 92.0, 145.0); // grip inner edge up to the face corner
    cr.curve_to(112.0, 144.0, 130.0, 144.0, 150.0, 144.0); // bottom edge between the grips
    // right half, mirrored, bottom centre -> top centre
    cr.curve_to(170.0, 144.0, 188.0, 144.0, 208.0, 145.0);
    cr.curve_to(218.0, 158.0, 224.0, 176.0, 230.0, 186.0);
    cr.curve_to(238.0, 196.0, 260.0, 197.0, 272.0, 187.0);
    cr.curve_to(284.0, 176.0, 286.0, 150.0, 283.0, 122.0);
    cr.curve_to(280.0, 92.0, 275.0, 66.0, 271.0, 44.0);
    cr.curve_to(269.0, 28.0, 262.0, 17.0, 248.0, 14.0);
    cr.curve_to(228.0, 10.0, 190.0, 9.0, 150.0, 9.0);
    cr.close_path();
}

fn face_path(cr: &Context) {
    // front panel: arched top, sides slightly sloping inward, corners cut diagonally to a flat bottom edge
    cr.new_path();
    cr.move_to(150.0, 9.0);
    cr.curve_to(190.0, 9.0, 228.0, 10.0, 246.0, 14.0);
    cr.curve_to(254.0, 16.0, 258.0, 24.0, 258.0, 34.0);
    cr.line_to(252.0, 74.0);
    cr.line_to(211.0, 143.0);
    cr.line_to(89.0, 143.0);
    cr.line_to(48.0, 74.0);
    cr.line_to(42.0, 34.0);
    cr.curve_to(42.0, 24.0, 46.0, 16.0, 54.0, 14.0);
    cr.curve_to(72.0, 10.0, 110.0, 9.0, 150.0, 9.0);
    cr.close_path();
}

fn bumpers(cr: &Context, c: &ArtColors) {
    for right in [false, true] {
        let _ = cr.save();
        if right {
            cr.translate(300.0, 0.0);
            cr.scale(-1.0, 1.0);
        }
        cr.new_path(); // bumper peeking above the shell's top corner
        cr.move_to(40.0, 18.0);
        cr.curve_to(46.0, 7.0, 64.0, 3.0, 90.0, 4.0);
        cr.line_to(92.0, 10.0);
        cr.curve_to(70.0, 10.0, 54.0, 13.0, 46.0, 20.0);
        cr.close_path();
        set(cr, c.bumpers, 1.0);
        let _ = cr.fill_preserve();
        set(cr, c.outline, 1.0);
        let _ = cr.stroke();
        cr.new_path(); // L5 / R5 next to the cable port
        cr.rectangle(100.0, 3.0, 12.0, 5.0);
        set(cr, c.bumpers, 1.0);
        let _ = cr.fill_preserve();
        set(cr, c.outline, 1.0);
        let _ = cr.stroke();
        let _ = cr.restore();
    }
}

fn disc(cr: &Context, x: f64, y: f64, r: f64, fill: Rgb, line: Rgb, line_alpha: f64) {
    cr.new_path();
    cr.arc(x, y, r, 0.0, 2.0 * PI);
    set(cr, fill, 1.0);
    let _ = cr.fill_preserve();
    set(cr, line, line_alpha);
    let _ = cr.stroke();
}

fn pill(cr: &Context, cx: f64, cy: f64, w: f64, h: f64, fill: Rgb, line: Rgb) {
    let r = h / 2.0;
    cr.new_path();
    cr.arc(cx - w / 2.0 + r, cy, r, PI / 2.0, 3.0 * PI / 2.0);
    cr.arc(cx + w / 2.0 - r, cy, r, -PI / 2.0, PI / 2.0);
    cr.close_path();
    set(cr, fill, 1.0);
    let _ = cr.fill_preserve();
    set(cr, line, 1.0);
    let _ = cr.stroke();
}

fn stick(cr: &Context, x: f64, y: f64, c: &ArtColors) {
    disc(cr, x, y, 22.5, c.body, c.outline, 1.0); // opening
    cr.new_path(); // light ring
    cr.arc(x, y, 20.5, 0.0, 2.0 * PI);
    set(cr, c.ring, 0.9);
    cr.set_line_width(2.4);
    let _ = cr.stroke();
    cr.set_line_width(1.3);
    disc(cr, x, y, 15.5, c.buttons, c.outline, 1.0); // cap
    cr.new_path();
    cr.arc(x, y, 10.0, 0.0, 2.0 * PI);
    set(cr, c.outline, 0.35);
    let _ = cr.stroke();
}

fn letter(cr: &Context, x: f64, y: f64, t: &str, col: Rgb) {
    cr.select_font_face("sans-serif", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    cr.set_font_size(9.0);
    if let Ok(e) = cr.text_extents(t) {
        cr.move_to(x - e.width() / 2.0 - e.x_bearing(), y - e.height() / 2.0 - e.y_bearing());
        set(cr, col, 0.8);
        let _ = cr.show_text(t);
    }
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    Rgb { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: 1.0 }
}

/// Draws the controller into a w x h area (aspect 3:2 is ideal). `fg` is used for the themed scheme.
pub fn draw_controller(cr: &Context, w: f64, h: f64, input: &ArtColors, fg: Rgb) {
    let mut c = *input;
    if c.themed {
        // outline drawing in the theme's foreground colour
        let line = fg.with_alpha(0.9);
        let faint = fg.with_alpha(0.06);
        let mid = fg.with_alpha(0.18);
        c = ArtColors {
            body: faint,
            face_top: faint,
            faceplate: faint,
            grips: mid,
            bumpers: mid,
            ring: line,
            buttons: mid,
            dpad: mid,
            outline: line,
            themed: true,
        };
    }
    let s = (w / 300.0).min(h / 200.0);
    let _ = cr.save();
    cr.translate((w - 300.0 * s) / 2.0, (h - 200.0 * s) / 2.0);
    cr.scale(s, s);
    cr.set_line_width(1.3);
    cr.set_line_join(LineJoin::Round);

    bumpers(cr, &c);

    // shell, then textured grips (everything of the shell below the face panel), then the face panel
    shell_path(cr);
    set(cr, c.grips, 1.0);
    let _ = cr.fill_preserve();
    let _ = cr.save();
    cr.clip();
    set(cr, c.outline, 0.35); // grip texture: fine dot grid
    let mut y = 30.0;
    while y < 196.0 {
        let mut x = 20.0 + (y % 6.4) / 2.0;
        while x < 282.0 {
            cr.rectangle(x, y, 0.8, 0.8);
            x += 3.2;
        }
        y += 3.2;
    }
    let _ = cr.fill();
    let _ = cr.restore();
    face_path(cr);
    if c.themed {
        set(cr, c.faceplate, 1.0);
    } else {
        let g = LinearGradient::new(0.0, 9.0, 0.0, 143.0);
        let mid = mix(c.face_top, c.faceplate, 0.55);
        g.add_color_stop_rgb(0.0, c.face_top.r, c.face_top.g, c.face_top.b);
        g.add_color_stop_rgb(0.3, mid.r, mid.g, mid.b);
        g.add_color_stop_rgb(0.55, c.faceplate.r, c.faceplate.g, c.faceplate.b);
        g.add_color_stop_rgb(1.0, c.faceplate.r, c.faceplate.g, c.faceplate.b);
        let _ = cr.set_source(&g);
    }
    let _ = cr.fill_preserve();
    set(cr, c.outline, 0.7);
    let _ = cr.stroke();
    shell_path(cr);
    set(cr, c.outline, 1.0);
    cr.set_line_width(2.0);
    let _ = cr.stroke();
    cr.set_line_width(1.3);

    stick(cr, 75.0, 56.5, &c); // left stick, upper left
    stick(cr, 187.0, 104.5, &c); // right stick, lower right

    // D-pad: round well with a cross
    disc(cr, 110.0, 104.5, 23.5, c.body, c.outline, 1.0);
    disc(cr, 110.0, 104.5, 21.0, c.dpad, c.outline, 0.6);
    cr.new_path();
    cr.rectangle(105.5, 88.0, 9.0, 33.0);
    cr.rectangle(93.5, 100.0, 33.0, 9.0);
    set(cr, c.buttons, 1.0);
    let _ = cr.fill();

    // face buttons (letters are generic labels)
    for (x, y, t) in [(223.5, 37.5, "Y"), (203.0, 58.0, "X"), (243.5, 58.0, "B"), (223.5, 78.0, "A")] {
        disc(cr, x, y, 9.5, c.buttons, c.outline, 1.0);
        letter(cr, x, y, t, c.ring);
    }

    // centre: plain guide button, View / Menu, Share pill, M pill
    disc(cr, 149.0, 41.0, 11.5, c.ring, c.outline, 1.0); // guide button (plain, no logo)
    disc(cr, 149.0, 41.0, 8.0, c.buttons, c.outline, 0.5);
    disc(cr, 115.5, 33.0, 6.0, c.buttons, c.outline, 1.0); // View
    disc(cr, 184.0, 32.5, 6.0, c.buttons, c.outline, 1.0); // Menu
    pill(cr, 149.0, 65.5, 16.0, 8.0, c.buttons, c.outline); // Share
    pill(cr, 149.0, 124.0, 16.0, 8.0, c.buttons, c.outline); // M
    let _ = cr.restore();
}

/// Renders only the illustration to a PNG (no display needed), for checking it against reference photos.
pub fn render_to_png(path: &str, scheme: &str, width: i32) -> Result<(), String> {
    let h = width * 2 / 3;
    let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, width, h).map_err(|e| e.to_string())?;
    {
        let cr = Context::new(&surf).map_err(|e| e.to_string())?;
        let fg = Rgb { r: 0.9, g: 0.9, b: 0.9, a: 1.0 };
        draw_controller(&cr, width as f64, h as f64, &art_colors_for(scheme), fg);
    }
    let mut f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    surf.write_to_png(&mut f).map_err(|e| e.to_string())
}
