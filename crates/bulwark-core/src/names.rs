//! Human names for the internal identifiers used by Nexus profiles (REBUILD.md §6).

#[derive(Debug, Clone, Copy)]
pub struct NamedValue {
    /// Internal name as stored in profile JSON ("CRO", "KB_A", ...).
    pub id: &'static str,
    /// What the user sees ("A", "Keyboard A", ...).
    pub label: &'static str,
}

const fn nv(id: &'static str, label: &'static str) -> NamedValue {
    NamedValue { id, label }
}

/// Physical inputs that have an entry in KeyProfiles, in a stable order.
pub const PROFILE_KEYS: &[NamedValue] = &[
    nv("CRO", "A"),
    nv("CIR", "B"),
    nv("SQU", "X"),
    nv("TRI", "Y"),
    nv("Up", "D-pad up"),
    nv("Under", "D-pad down"),
    nv("Left", "D-pad left"),
    nv("Right", "D-pad right"),
    nv("L1", "LB"),
    nv("R1", "RB"),
    nv("L2", "LT"),
    nv("R2", "RT"),
    nv("L3", "Left stick click"),
    nv("R3", "Right stick click"),
    nv("Sel", "View"),
    nv("Sta", "Menu"),
    nv("PS", "Xbox"),
    nv("Camera", "Share"),
    // Hardware check 2026-11-20: FL1/FR1 are the back buttons (printed L4/R4), FL2/FR2 the buttons between
    // bumper and trigger (printed L5/R5).
    nv("FL1", "L4 (back left)"),
    nv("FR1", "R4 (back right)"),
    nv("FL2", "L5 (left shoulder)"),
    nv("FR2", "R5 (right shoulder)"),
];

pub fn profile_keys() -> &'static [NamedValue] {
    PROFILE_KEYS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetGroup {
    Controller,
    Keyboard,
    Mouse,
    Special,
}

#[derive(Debug, Clone, Copy)]
pub struct MapTarget {
    pub id: &'static str,
    pub label: &'static str,
    pub group: TargetGroup,
}

const fn c(id: &'static str, label: &'static str) -> MapTarget {
    MapTarget { id, label, group: TargetGroup::Controller }
}
const fn s(id: &'static str, label: &'static str) -> MapTarget {
    MapTarget { id, label, group: TargetGroup::Special }
}
const fn m(id: &'static str, label: &'static str) -> MapTarget {
    MapTarget { id, label, group: TargetGroup::Mouse }
}
const fn k(id: &'static str, label: &'static str) -> MapTarget {
    MapTarget { id, label, group: TargetGroup::Keyboard }
}

/// Everything a key can be mapped to. Controller/keyboard ids are from Nexus.
pub const MAP_TARGETS: &[MapTarget] = &[
    // controller
    c("CRO", "A"), c("CIR", "B"), c("SQU", "X"), c("TRI", "Y"), c("Up", "D-pad up"),
    c("Under", "D-pad down"), c("Left", "D-pad left"), c("Right", "D-pad right"), c("L1", "LB"), c("R1", "RB"),
    c("L2", "LT"), c("R2", "RT"), c("L3", "Left stick click"), c("R3", "Right stick click"), c("Sel", "View"),
    c("Sta", "Menu"), c("PS", "Xbox"), c("Camera", "Share"), c("FL1", "L4 (back)"), c("FR1", "R4 (back)"),
    c("FL2", "L5 (shoulder)"), c("FR2", "R5 (shoulder)"), c("LSUp", "Left stick up"),
    c("LSUnder", "Left stick down"), c("LSLeft", "Left stick left"), c("LSRight", "Left stick right"),
    c("RSUp", "Right stick up"), c("RSUnder", "Right stick down"), c("RSLeft", "Right stick left"),
    c("RSRight", "Right stick right"),
    // special
    s("Shift", "Shift layer"), s("Mute", "Mute"), s("NC", "No operation"),
    // mouse
    m("MS_LEFT_CLICK", "Left mouse button"), m("MS_MID_CLICK", "Middle mouse button"),
    m("MS_RIGHT_CLICK", "Right mouse button"), m("MS_BUTTON4", "Mouse button 4"), m("MS_BUTTON5", "Mouse button 5"),
    m("MS_WHEEL_UP", "Scroll up"), m("MS_WHEEL_DOWN", "Scroll down"),
    // keyboard: Nexus' key enum, in its order (device code = 0x32 + position, see device_target_code)
    k("KB_ESC", "Esc"), k("KB_F1", "F1"), k("KB_F2", "F2"), k("KB_F3", "F3"), k("KB_F4", "F4"), k("KB_F5", "F5"),
    k("KB_F6", "F6"), k("KB_F7", "F7"), k("KB_F8", "F8"), k("KB_F9", "F9"), k("KB_F10", "F10"), k("KB_F11", "F11"),
    k("KB_F12", "F12"), k("KB_BACKQUOTE", "`"), k("KB_1", "1"), k("KB_2", "2"), k("KB_3", "3"), k("KB_4", "4"),
    k("KB_5", "5"), k("KB_6", "6"), k("KB_7", "7"), k("KB_8", "8"), k("KB_9", "9"), k("KB_0", "0"),
    k("KB_DEC", "-"), k("KB_ADD", "="), k("KB_BACKSPACE", "Backspace"), k("KB_TAB", "Tab"), k("KB_Q", "Q"),
    k("KB_W", "W"), k("KB_E", "E"), k("KB_R", "R"), k("KB_T", "T"), k("KB_Y", "Y"), k("KB_U", "U"), k("KB_I", "I"),
    k("KB_O", "O"), k("KB_P", "P"), k("KB_LBRACKETS", "["), k("KB_RBRACKETS", "]"), k("KB_BACKSLASH", "\\"),
    k("KB_CAPSLOCK", "Caps Lock"), k("KB_A", "A"), k("KB_S", "S"), k("KB_D", "D"), k("KB_F", "F"), k("KB_G", "G"),
    k("KB_H", "H"), k("KB_J", "J"), k("KB_K", "K"), k("KB_L", "L"), k("KB_SEMI", ";"), k("KB_QUOTE", "'"),
    k("KB_ENTER", "Enter"), k("KB_LSHIFT", "Left Shift"), k("KB_Z", "Z"), k("KB_X", "X"), k("KB_C", "C"),
    k("KB_V", "V"), k("KB_B", "B"), k("KB_N", "N"), k("KB_M", "M"), k("KB_COMMA", ","), k("KB_DOT", "."),
    k("KB_SLASH", "/"), k("KB_RSHIFT", "Right Shift"), k("KB_LCTRL", "Left Ctrl"), k("KB_WIN", "Super"),
    k("KB_LALT", "Left Alt"), k("KB_SPACE", "Space"), k("KB_RALT", "Right Alt"), k("KB_RCTRL", "Right Ctrl"),
    k("KB_NUM_INSERT", "Insert"), k("KB_NUM_HOME", "Home"), k("KB_NUM_PGUP", "Page Up"),
    k("KB_NUM_DELETE", "Delete"), k("KB_NUM_END", "End"), k("KB_NUM_PGDN", "Page Down"),
    k("KB_NUM_UP", "Arrow up"), k("KB_NUM_DOWN", "Arrow down"), k("KB_NUM_LEFT", "Arrow left"),
    k("KB_NUM_RIGHT", "Arrow right"), k("KB_NUM_LOCK", "Num Lock"), k("KB_NUM_DIV", "Keypad /"),
    k("KB_NUM_MUL", "Keypad *"), k("KB_NUM_DEC", "Keypad -"), k("KB_NUM_ADD", "Keypad +"),
    k("KB_NUM_DOT", "Keypad ."), k("KB_NUM_ENTER", "Keypad Enter"), k("KB_NUM_0", "Keypad 0"),
    k("KB_NUM_1", "Keypad 1"), k("KB_NUM_2", "Keypad 2"), k("KB_NUM_3", "Keypad 3"), k("KB_NUM_4", "Keypad 4"),
    k("KB_NUM_5", "Keypad 5"), k("KB_NUM_6", "Keypad 6"), k("KB_NUM_7", "Keypad 7"), k("KB_NUM_8", "Keypad 8"),
    k("KB_NUM_9", "Keypad 9"), k("KB_NUM_PLAY", "Play/Pause"), k("KB_NUM_STOP", "Media stop"),
    k("KB_NUM_NEXT", "Next track"), k("KB_NUM_PREV", "Previous track"), k("KB_NUM_MUTE", "Mute"),
    k("KB_NUM_VOL_UP", "Volume up"), k("KB_NUM_VOL_DOWN", "Volume down"), k("KB_NUM_MIC_MUTE", "Mic mute"),
];

pub fn map_targets() -> &'static [MapTarget] {
    MAP_TARGETS
}

/// Index in `MAP_TARGETS`, `None` if unknown.
pub fn map_target_index(id: &str) -> Option<usize> {
    MAP_TARGETS.iter().position(|t| t.id == id)
}

pub fn key_label(id: &str) -> String {
    match (map_target_index(id), id.strip_prefix('?')) {
        (Some(i), _) => MAP_TARGETS[i].label.to_string(),
        (None, Some(code)) => format!("Special function {code}"),
        _ => id.to_string(),
    }
}

/// Byte codes found in Nexus-written profiles and on hardware.
const TARGET_CODES: &[(&str, u8)] = &[
    ("Up", 1), ("Under", 2), ("Left", 3), ("Right", 4), ("L1", 5), ("R1", 6), ("L3", 7),
    ("R3", 8), ("CRO", 9), ("CIR", 10), ("SQU", 11), ("TRI", 12), ("PS", 13), ("Sel", 14),
    ("Sta", 15), ("Camera", 16), ("FL1", 17), ("FR1", 18),
    // 19..28: hardware test 2026-11-20 (D-pad remapped on profile 4, output read from the xone input device)
    ("L2", 19), ("R2", 20), ("LSUp", 21), ("LSUnder", 22), ("LSLeft", 23), ("LSRight", 24),
    ("RSUp", 25), ("RSUnder", 26), ("RSLeft", 27), ("RSRight", 28),
    ("FL2", 31), ("FR2", 32), ("NC", 0xFF),
    // Labelled capture 2026-12-17: every mouse target of Nexus' dialog. Buttons 4 and 5 are swapped against
    // Nexus' enum order (button 4 = CC, button 5 = CB).
    ("MS_LEFT_CLICK", 0xC8), ("MS_MID_CLICK", 0xC9), ("MS_RIGHT_CLICK", 0xCA), ("MS_BUTTON5", 0xCB),
    ("MS_BUTTON4", 0xCC), ("MS_WHEEL_UP", 0xCD), ("MS_WHEEL_DOWN", 0xCE),
    // Same capture: the microphone icon (mic mute) = E6; the "swap" icon = E7, taken to be the Shift target.
    ("Mute", 0xE6), ("Shift", 0xE7),
    ("", 0),
];

/// Nexus' key and mouse enums in order (from the DLL's metadata). Hardware/capture check 2026-11-21: keyboard code =
/// 0x32 + position (Esc 0x32, F1 0x33, A 0x5C, Left Ctrl 0x74, Space 0x77). The mouse codes are in TARGET_CODES.
const KEY_ENUM: &[&str] = &[
    "KB_ESC", "KB_F1", "KB_F2", "KB_F3", "KB_F4", "KB_F5", "KB_F6", "KB_F7", "KB_F8", "KB_F9", "KB_F10", "KB_F11",
    "KB_F12", "KB_BACKQUOTE", "KB_1", "KB_2", "KB_3", "KB_4", "KB_5", "KB_6", "KB_7", "KB_8", "KB_9", "KB_0",
    "KB_DEC", "KB_ADD", "KB_BACKSPACE", "KB_TAB", "KB_Q", "KB_W", "KB_E", "KB_R", "KB_T", "KB_Y", "KB_U", "KB_I",
    "KB_O", "KB_P", "KB_LBRACKETS", "KB_RBRACKETS", "KB_BACKSLASH", "KB_CAPSLOCK", "KB_A", "KB_S", "KB_D", "KB_F",
    "KB_G", "KB_H", "KB_J", "KB_K", "KB_L", "KB_SEMI", "KB_QUOTE", "KB_ENTER", "KB_LSHIFT", "KB_Z", "KB_X", "KB_C",
    "KB_V", "KB_B", "KB_N", "KB_M", "KB_COMMA", "KB_DOT", "KB_SLASH", "KB_RSHIFT", "KB_LCTRL", "KB_WIN", "KB_LALT",
    "KB_SPACE", "KB_RALT", "KB_RCTRL", "KB_NUM_INSERT", "KB_NUM_HOME", "KB_NUM_PGUP", "KB_NUM_DELETE", "KB_NUM_END",
    "KB_NUM_PGDN", "KB_NUM_UP", "KB_NUM_DOWN", "KB_NUM_LEFT", "KB_NUM_RIGHT", "KB_NUM_LOCK", "KB_NUM_DIV",
    "KB_NUM_MUL", "KB_NUM_DEC", "KB_NUM_ADD", "KB_NUM_DOT", "KB_NUM_ENTER", "KB_NUM_0", "KB_NUM_1", "KB_NUM_2",
    "KB_NUM_3", "KB_NUM_4", "KB_NUM_5", "KB_NUM_6", "KB_NUM_7", "KB_NUM_8", "KB_NUM_9", "KB_NUM_PLAY", "KB_NUM_STOP",
    "KB_NUM_NEXT", "KB_NUM_PREV", "KB_NUM_MUTE", "KB_NUM_VOL_UP", "KB_NUM_VOL_DOWN", "KB_NUM_MIC_MUTE",
];
const KEY_BASE: usize = 0x32;

/// Byte code the controller stores for a map target, from Nexus-written profiles (REBUILD.md, profile layout):
/// the 16 front inputs in Nexus' KeyProfiles order + 1 (Up = 1 .. Camera = 16), FL1 = 17, FR1 = 18, L2 = 19, R2 = 20,
/// LS up/down/left/right = 21..24, RS up/down/left/right = 25..28 (hardware-tested), FL2 = 31, FR2 = 32,
/// "NC" (no operation) = 0xFF, "" (not set) = 0. 29/30 give no gamepad output. `None` for targets not known yet.
pub fn device_target_code(id: &str) -> Option<u8> {
    if let Some(&(_, code)) = TARGET_CODES.iter().find(|(n, _)| *n == id) {
        return Some(code);
    }
    if let Some(raw) = id.strip_prefix('?') {
        return raw.parse().ok().filter(|c| *c != 0); // a code without a name, see `target_name`
    }
    KEY_ENUM.iter().position(|n| *n == id).map(|i| (KEY_BASE + i) as u8)
}

/// Name for a stored target code. Codes that Nexus' lists do not have become "?196" and are written back
/// unchanged; 190..196 were seen on a real controller (mapped on the pad itself, meaning unknown).
pub fn target_name(code: u8) -> String {
    device_target_id(code).map_or_else(|| format!("?{code}"), String::from)
}

/// Inverse of `device_target_code`; `None` for an unknown code.
pub fn device_target_id(code: u8) -> Option<&'static str> {
    if let Some(&(name, _)) = TARGET_CODES.iter().find(|(_, c)| *c == code) {
        return Some(name);
    }
    let c = code as usize;
    if (KEY_BASE..KEY_BASE + KEY_ENUM.len()).contains(&c) {
        return Some(KEY_ENUM[c - KEY_BASE]);
    }
    None
}

// Option lists: value = index.
/// curve.type
pub const CURVE_TYPE_NAMES: &[&str] = &["Linear", "Concave / convex", "S-curve", "Custom"];
/// 0 off, 1 adaptive, 2 fixed (UI order)
pub const HAIR_TRIGGER_NAMES: &[&str] = &["Off", "Adaptive", "Fixed"];
/// extend.reportRate (00 = 250 Hz confirmed 2026-12-17)
pub const REPORT_RATE_NAMES: &[&str] = &["250 Hz", "500 Hz", "1000 Hz"];
pub const STICK_RESOLUTION_NAMES: &[&str] = &["8 bit", "9 bit", "10 bit", "11 bit", "12 bit"];
/// Sticks.*.advanceMap.outputType (1..4 labelled in Nexus, capture 2026-12-17)
pub const STICK_OUTPUT_NAMES: &[&str] = &["None", "Left stick", "Right stick", "Direction buttons", "Mouse"];
pub const MOTION_ORIENTATION_NAMES: &[&str] = &["Yaw", "Roll", "Yaw + roll"];
pub const MOTION_ACTIVATE_NAMES: &[&str] = &["Off", "Hold to turn on", "Press to toggle", "Always on"];
/// index 0 = none, 1..4
pub const MOTION_OUTPUT_NAMES: &[&str] = &["None", "Left stick", "Right stick", "Wheel", "Mouse"];
/// 0..4
pub const MOTOR_LEVEL_NAMES: &[&str] = &["Off", "1", "2", "3", "4"];

pub fn usb_mode_name(mode: u8) -> &'static str {
    match mode {
        0x00 => "automatic",
        0x04 => "app mode (GIP)",
        0x05 => "Android",
        0x06 => "standard (XInput)",
        0x07 => "Steam",
        0x08 => "advanced (HID)",
        _ => "unknown",
    }
}
