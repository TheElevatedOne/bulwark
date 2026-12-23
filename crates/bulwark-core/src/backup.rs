//! Raw copies of everything the controller stores: the four profiles, the Shift layer and the light region.
//! One backup is a directory with one file per region. The programs make one before they change anything.

use crate::controller::{Controller, Progress};
use crate::protocol::{region, LIGHT_BYTES, PROFILE_BYTES};
use std::path::{Path, PathBuf};

/// File name, region, size
pub const FILES: [(&str, u8, usize); 6] = [
    ("p1.bin", 1, PROFILE_BYTES),
    ("p2.bin", 2, PROFILE_BYTES),
    ("p3.bin", 3, PROFILE_BYTES),
    ("p4.bin", 4, PROFILE_BYTES),
    ("p5.bin", region::SHIFT, PROFILE_BYTES),
    ("light.bin", region::LIGHT, LIGHT_BYTES),
];

/// `$XDG_STATE_HOME/bulwark/backups`, normally `~/.local/state/bulwark/backups`.
pub fn default_root() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let state = state.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("bulwark/backups"))
}

/// "2026-12-23_19-05-00", local time.
fn timestamp() -> String {
    // SAFETY: both structs are plain data owned here; localtime_r only writes to `tm`.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

fn read_all(ctl: &mut Controller) -> crate::Result<Vec<Vec<u8>>> {
    FILES.iter().map(|(_, region, size)| ctl.read_range(*region, 0, *size, None)).collect()
}

fn write_all(dir: &Path, images: &[Vec<u8>]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for ((name, ..), image) in FILES.iter().zip(images) {
        std::fs::write(dir.join(name), image)?;
    }
    Ok(())
}

/// Reads the controller and writes the six files to `dir`, replacing what is there.
pub fn save(ctl: &mut Controller, dir: &Path) -> Result<(), String> {
    let images = read_all(ctl).map_err(|e| e.to_string())?;
    write_all(dir, &images).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Makes a backup below `default_root()`, unless the newest one there already has the same content.
/// Returns the directory that holds the current state.
pub fn save_automatic(ctl: &mut Controller) -> Result<PathBuf, String> {
    let root = default_root().ok_or("no home directory for the backup")?;
    let images = read_all(ctl).map_err(|e| e.to_string())?;
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&root).into_iter().flatten().flatten().map(|d| d.path()).collect();
    dirs.sort();
    if let Some(last) = dirs.pop() {
        if load(&last).is_ok_and(|old| old.iter().map(|(_, image)| image).eq(images.iter())) {
            return Ok(last);
        }
    }
    let dir = root.join(timestamp());
    write_all(&dir, &images).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// (region, image) of every file; all six must be there and have the right size.
pub fn load(dir: &Path) -> Result<Vec<(u8, Vec<u8>)>, String> {
    let one = |(name, region, size): &(&str, u8, usize)| {
        let path = dir.join(name);
        let image = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if image.len() != *size {
            return Err(format!("{}: {} bytes instead of {size}", path.display(), image.len()));
        }
        Ok((*region, image))
    };
    FILES.iter().map(one).collect()
}

/// Writes a backup back: only what differs, verified. Safe to run again after an error.
pub fn restore(ctl: &mut Controller, dir: &Path, mut progress: Progress) -> Result<(), String> {
    for (region, image) in load(dir)? {
        let p: Progress = match progress.as_mut() {
            Some(f) => Some(&mut **f),
            None => None,
        };
        let r = if region == region::LIGHT {
            ctl.write_light_image(&image, p)
        } else {
            ctl.write_profile_image(region as usize, &image, p)
        };
        r.map_err(|e| e.to_string())?;
    }
    Ok(())
}
