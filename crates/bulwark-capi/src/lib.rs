//! libbulwark: the C API (`include/bulwark/bulwark.h`, prefix `bw_`) over bulwark-core.
//! Strings returned by the library are malloc'd; free them with bw_free().

#![allow(clippy::missing_safety_doc)]

use bulwark_core::profile::{import_profile, normalize_profile};
use bulwark_core::usb::{mark_session_ended, restore_app_mode};
use bulwark_core::{open_simulated_controller, open_usb_controller, Controller, ControllerOptions, Error};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const BW_OK: c_int = 0;
pub const BW_ERR_NOT_FOUND: c_int = -1;
pub const BW_ERR_IO: c_int = -2;
pub const BW_ERR_REFUSED: c_int = -3;
pub const BW_ERR_ARGUMENT: c_int = -4;

pub struct BwDevice {
    ctl: Option<Controller>,
    error: CString,
}

thread_local! {
    static OPEN_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', " ")).unwrap_or_default()
}

fn set_open_error(s: &str) {
    OPEN_ERROR.with(|e| *e.borrow_mut() = cstring(s));
}

/// malloc'd copy of `s`, for bw_free().
fn dup_string(s: &str) -> *mut c_char {
    let c = cstring(s);
    let bytes = c.as_bytes_with_nul();
    unsafe {
        let p = libc_malloc(bytes.len()) as *mut c_char;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, p, bytes.len());
        }
        p
    }
}

extern "C" {
    #[link_name = "malloc"]
    fn libc_malloc(size: usize) -> *mut c_void;
    #[link_name = "free"]
    fn libc_free(p: *mut c_void);
}

/// Runs `f` on the device's controller, turning errors (and panics) into codes and the handle's error text.
fn guarded(dev: *mut BwDevice, f: impl FnOnce(&mut Controller) -> Result<c_int, Error>) -> c_int {
    let Some(dev) = (unsafe { dev.as_mut() }) else { return BW_ERR_ARGUMENT };
    let Some(ctl) = dev.ctl.as_mut() else { return BW_ERR_ARGUMENT };
    match catch_unwind(AssertUnwindSafe(|| f(ctl))) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            dev.error = cstring(e.message());
            if e.is_refused() {
                BW_ERR_REFUSED
            } else {
                BW_ERR_IO
            }
        }
        Err(_) => {
            dev.error = cstring("internal error");
            BW_ERR_IO
        }
    }
}

#[no_mangle]
pub extern "C" fn bw_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

/// Opens the first USB controller. Without allow_writes the device is opened read-only.
#[no_mangle]
pub extern "C" fn bw_open_usb(allow_writes: c_int) -> *mut BwDevice {
    match catch_unwind(|| open_usb_controller(allow_writes != 0, None, ControllerOptions::default())) {
        Ok(Ok(ctl)) => Box::into_raw(Box::new(BwDevice { ctl: Some(ctl), error: CString::default() })),
        Ok(Err(e)) => {
            set_open_error(&e);
            std::ptr::null_mut()
        }
        Err(_) => {
            set_open_error("internal error");
            std::ptr::null_mut()
        }
    }
}

/// Opens a simulated G7 Pro (pid 0 = 3537:109B, GIP app mode).
#[no_mangle]
pub extern "C" fn bw_open_simulated(pid: u16) -> *mut BwDevice {
    let ctl = open_simulated_controller(false, if pid != 0 { pid } else { 0x109B }, false);
    Box::into_raw(Box::new(BwDevice { ctl: Some(ctl), error: CString::default() }))
}

/// Closes the device; if a config session ran, waits for the controller to leave app mode and switches it back.
#[no_mangle]
pub unsafe extern "C" fn bw_close(dev: *mut BwDevice) {
    if dev.is_null() {
        return;
    }
    let mut dev = Box::from_raw(dev);
    let Some(ctl) = dev.ctl.take() else { return };
    let restore = ctl.app_session_started() && !ctl.info().simulated;
    let path = ctl.info().identity.bus_path.clone();
    drop(ctl); // releases the interface and re-attaches the kernel driver
    if restore {
        let _ = restore_app_mode(&path, 12000);
        mark_session_ended();
    }
}

/// Last error message for this handle (or the last failed open when dev is NULL). Do not free.
#[no_mangle]
pub unsafe extern "C" fn bw_last_error(dev: *const BwDevice) -> *const c_char {
    match dev.as_ref() {
        Some(d) => d.error.as_ptr(),
        None => OPEN_ERROR.with(|e| e.borrow().as_ptr()),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bw_get_ids(dev: *mut BwDevice, vid: *mut u16, pid: *mut u16) -> c_int {
    guarded(dev, |c| {
        let id = &c.info().identity;
        if !vid.is_null() {
            *vid = id.vid;
        }
        if !pid.is_null() {
            *pid = id.pid;
        }
        Ok(BW_OK)
    })
}

/// Returns the active profile slot (1-4) or a negative error.
#[no_mangle]
pub extern "C" fn bw_get_profile_index(dev: *mut BwDevice) -> c_int {
    guarded(dev, |c| Ok(c.read_profile_index()?.map_or(BW_ERR_IO, |s| s as c_int)))
}

#[no_mangle]
pub extern "C" fn bw_set_profile_index(dev: *mut BwDevice, slot: c_int) -> c_int {
    if !(1..=4).contains(&slot) {
        return BW_ERR_ARGUMENT;
    }
    guarded(dev, |c| c.switch_profile(slot as usize).map(|_| BW_OK))
}

/// Firmware version as reported by the controller, e.g. "0251". NULL on error. Free with bw_free().
#[no_mangle]
pub extern "C" fn bw_get_firmware_version(dev: *mut BwDevice) -> *mut c_char {
    let mut out = std::ptr::null_mut();
    guarded(dev, |c| {
        out = dup_string(&c.read_version()?);
        Ok(BW_OK)
    });
    out
}

/// Reads a profile slot (1-4, 5 = Shift layer) as JSON. NULL on error. Free with bw_free().
#[no_mangle]
pub extern "C" fn bw_read_profile_json(dev: *mut BwDevice, slot: c_int) -> *mut c_char {
    let mut out = std::ptr::null_mut();
    if slot < 1 {
        return out;
    }
    guarded(dev, |c| {
        let p = c.read_profile(slot as usize, None)?;
        out = dup_string(&bulwark_core::jsonx::dump(&p));
        Ok(BW_OK)
    });
    out
}

/// Writes a profile JSON to a slot: re-reads the slot first and refuses (BW_ERR_REFUSED) any change the
/// library cannot write exactly.
#[no_mangle]
pub unsafe extern "C" fn bw_write_profile_json(dev: *mut BwDevice, slot: c_int, json: *const c_char) -> c_int {
    if json.is_null() || slot < 1 {
        return BW_ERR_ARGUMENT;
    }
    let text = CStr::from_ptr(json).to_string_lossy().into_owned();
    let parsed = import_profile(&text);
    let Some(d) = dev.as_mut() else { return BW_ERR_ARGUMENT };
    let mut p = match parsed {
        Ok(p) => p,
        Err(e) => {
            d.error = cstring(&e);
            return BW_ERR_ARGUMENT;
        }
    };
    guarded(dev, |c| {
        normalize_profile(&mut p, c.info().product);
        c.read_profile_image(slot as usize, None)?;
        c.write_profile(slot as usize, &p, None)?;
        Ok(BW_OK)
    })
}

#[no_mangle]
pub extern "C" fn bw_rumble(dev: *mut BwDevice, lt: u8, rt: u8, left: u8, right: u8, duration_ms: c_int) -> c_int {
    guarded(dev, |c| c.rumble(lt, rt, left, right, duration_ms).map(|_| BW_OK))
}

#[no_mangle]
pub unsafe extern "C" fn bw_free(p: *mut c_void) {
    libc_free(p);
}

#[allow(dead_code)]
const _UNUSED: c_int = BW_ERR_NOT_FOUND;
