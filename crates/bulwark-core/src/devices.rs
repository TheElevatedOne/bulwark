//! Device table recovered from GameSir Nexus 2.5.24.0 (REBUILD.md §3). Static analysis only.

use crate::protocol::{PID_ADVANCED_FIRST, PID_ADVANCED_LAST};
use std::sync::OnceLock;

pub const GAMESIR_VID: u16 = 0x3537;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    G7,
    G7SE,
    G7SEPlus,
    G7Mini,
    G7Pro,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Cable,
    Dongle,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceModel {
    pub product: Product,
    /// Nexus product type string, used in profile JSON exports.
    pub product_type: &'static str,
    /// Shown to the user.
    pub name: &'static str,
    /// Colour / special edition.
    pub edition: &'static str,
    pub pid: u16,
    /// Third id in Nexus' record; meaning unknown (NOT the XInput-mode PID: that is 0x100A).
    pub second_id: u16,
    /// G7 Pro edition code, 0 if none.
    pub sku: u16,
    pub link: Link,
    pub has_motion: bool,
    pub has_stick_resolution: bool,
}

fn g7pro(out: &mut Vec<DeviceModel>, edition: &'static str, cable: u16, dongle: u16, second: u16, sku: u16) {
    let m = |pid, sku, link| DeviceModel {
        product: Product::G7Pro,
        product_type: "G7Pro",
        name: "G7 Pro",
        edition,
        pid,
        second_id: second,
        sku,
        link,
        has_motion: true,
        has_stick_resolution: true,
    };
    out.push(m(cable, sku, Link::Cable));
    out.push(m(dongle, sku + 1, Link::Dongle));
}

fn plain(out: &mut Vec<DeviceModel>, product: Product, ty: &'static str, name: &'static str, ed: &'static str, pid: u16, second: u16) {
    out.push(DeviceModel {
        product,
        product_type: ty,
        name,
        edition: ed,
        pid,
        second_id: second,
        sku: 0,
        link: Link::Cable,
        has_motion: false,
        has_stick_resolution: false,
    });
}

fn build() -> Vec<DeviceModel> {
    let mut t = Vec::new();
    // G7 Pro: one PID over the cable, one through the 2.4 GHz dongle (fn 0x184243520). These are the GIP
    // "APP mode" PIDs. The other edition names come from Nexus' records and are unverified.
    // Every G7 Pro starts in XInput mode as 0x100A (entry below).
    // The user's controller is black with red accents and enumerates as 0x109B, so the two names read from Nexus'
    // records for 0x0930 and 0x109B were swapped; 0x0930 = Black is therefore an inference, not a check.
    g7pro(&mut t, "Black", 0x0930, 0x0931, 0x100A, 0x672E);
    g7pro(&mut t, "Black-Red", 0x109B, 0x109C, 0x109D, 0x6708);
    // XInput mode at plug-in (XUSB + HID); switch to APP mode with the knock (protocol.rs).
    t.push(DeviceModel {
        product: Product::G7Pro,
        product_type: "G7Pro",
        name: "G7 Pro",
        edition: "XInput mode",
        pid: 0x100A,
        second_id: 0,
        sku: 0,
        link: Link::Cable,
        has_motion: true,
        has_stick_resolution: true,
    });
    // The 2.4 GHz dongle as seen on Linux (2026-12-19, dongle bcd 1.47): 0x0575 for ~3 s after plug-in ("Xbox 360
    // Controller for Windows"), then, once the pad has linked in its stored advanced mode, 0x1022 (bcd 1.00): two
    // plain HID interfaces. In 0x1022 neither the vendor report 0x0F nor any rumble knock gets an answer.
    for (edition, pid) in [("dongle, XInput mode", 0x0575u16), ("dongle, HID mode", 0x1022)] {
        t.push(DeviceModel {
            product: Product::G7Pro,
            product_type: "G7Pro",
            name: "G7 Pro",
            edition,
            pid,
            second_id: 0,
            sku: 0,
            link: Link::Dongle,
            has_motion: true,
            has_stick_resolution: true,
        });
    }
    g7pro(&mut t, "White", 0x1003, 0x1004, 0x100A, 0x6700);
    g7pro(&mut t, "BlackPink", 0x092E, 0x092F, 0x100A, 0x672C);
    g7pro(&mut t, "ZZZ", 0x105D, 0x105E, 0x105F, 0x670C);
    g7pro(&mut t, "Wuchang Fallen Feathers", 0x10A7, 0x10A8, 0x10A9, 0x670E);
    g7pro(&mut t, "Dragon's Dogma", 0x106A, 0x106B, 0x106C, 0x670A);
    g7pro(&mut t, "Amazon", 0x10BA, 0x10BB, 0x100A, 0x6712);
    g7pro(&mut t, "Gradient Silver", 0x10E2, 0x10E3, 0x10E4, 0x6716);
    g7pro(&mut t, "Gradient Pink", 0x1019, 0x1021, 0x100A, 0x6722);
    g7pro(&mut t, "Gradient Gray", 0x090B, 0x090C, 0x100A, 0x6724);
    g7pro(&mut t, "Silver", 0x10F6, 0x10F7, 0x10F8, 0x6718);
    g7pro(&mut t, "Blue", 0x10F9, 0x10FA, 0x100A, 0x6720);
    g7pro(&mut t, "Purple", 0x10BF, 0x10C1, 0x100A, 0x671A);
    g7pro(&mut t, "Orange", 0x10C2, 0x10C3, 0x100A, 0x671C);
    g7pro(&mut t, "RuLong", 0x091F, 0x0920, 0x100A, 0x6726);
    g7pro(&mut t, "Aimlabs", 0x10DE, 0x10DF, 0x10E1, 0x6714);
    g7pro(&mut t, "GTA Sunset Boulevard", 0x0923, 0x0924, 0x100A, 0x6728);
    g7pro(&mut t, "GTA Ocean Breeze", 0x0925, 0x0926, 0x100A, 0x672A);
    g7pro(&mut t, "MechaBreak", 0x10CB, 0x10CC, 0x10CB, 0x6730);
    // Wired G7 family (fn 0x184242870 and friends).
    use Product::*;
    plain(&mut t, G7, "G7", "G7", "Black", 0x1001, 0x10A0);
    for pid in [0x1010, 0x1069, 0x1071, 0x1073, 0x1075, 0x1077, 0x108F, 0x106D] {
        plain(&mut t, G7SE, "G7SE", "G7 SE", "White", pid, 0x10A0);
    }
    for pid in [0x1064, 0x1065, 0x1079] {
        plain(&mut t, G7SE, "G7SE", "G7 HE", "White", pid, 0x10A0);
    }
    plain(&mut t, G7SEPlus, "G7SEPlus", "G7 SE Plus", "White", 0x10A3, 0x10A4);
    plain(&mut t, G7Mini, "G7Mini", "G7 Mini", "Purple", 0x10CF, 0x10D1);
    plain(&mut t, G7Mini, "G7Mini", "G7 Mini", "Pink", 0x0904, 0x100C);
    t
}

pub fn device_table() -> &'static [DeviceModel] {
    static TABLE: OnceLock<Vec<DeviceModel>> = OnceLock::new();
    TABLE.get_or_init(build)
}

/// `None` when the PID is not known.
pub fn find_model(vid: u16, pid: u16) -> Option<&'static DeviceModel> {
    if vid != GAMESIR_VID {
        return None;
    }
    // Advanced (XInputHID) mode has its own PID range; show it as the plug-in model.
    let pid = if (PID_ADVANCED_FIRST..=PID_ADVANCED_LAST).contains(&pid) { 0x100A } else { pid };
    device_table().iter().find(|m| m.pid == pid)
}

/// The 2.4 GHz dongle. Outside app mode it uses ids that a controller on the cable can have as well, but its own version
/// is 1.xx and theirs 2.xx.
pub fn is_dongle(vid: u16, pid: u16, bcd_device: u16) -> bool {
    match pid {
        0x0575 | 0x1022 | 0x100A | PID_ADVANCED_FIRST..=PID_ADVANCED_LAST => vid == GAMESIR_VID && bcd_device < 0x0200,
        _ => find_model(vid, pid).is_some_and(|m| m.link == Link::Dongle),
    }
}

pub fn product_name(p: Product) -> &'static str {
    match p {
        Product::G7 => "G7",
        Product::G7SE => "G7 SE",
        Product::G7SEPlus => "G7 SE Plus",
        Product::G7Mini => "G7 Mini",
        Product::G7Pro => "G7 Pro",
        Product::Unknown => "unknown",
    }
}

pub fn link_name(l: Link) -> &'static str {
    match l {
        Link::Cable => "USB cable",
        Link::Dongle => "2.4 GHz dongle",
        Link::Unknown => "unknown",
    }
}
