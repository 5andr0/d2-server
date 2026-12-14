//! Resolve command-line data options before opening a store or checking a save's layout.

use super::{BUILD, DataKind, DataRoot, LooseDirectory, is_installed_storage};
use std::path::{Path, PathBuf};

impl DataRoot {
    /// An explicit path is authoritative, even if it is missing or incomplete.
    pub fn from_options(kind: Option<DataKind>, dir: Option<PathBuf>) -> Result<Self, String> {
        resolve(kind, dir, windows_installs)
    }
}

fn resolve(
    kind: Option<DataKind>,
    dir: Option<PathBuf>,
    candidates: impl FnOnce() -> Vec<PathBuf>,
) -> Result<DataRoot, String> {
    if let Some(dir) = dir {
        if dir.as_os_str().is_empty() {
            return Err("--data-dir requires a nonempty path".into());
        }
        let layout = kind.unwrap_or_else(|| {
            if is_installed_storage(&dir) || has_build_marker(&dir) {
                DataKind::D2r
            } else {
                DataKind::Legacy
            }
        });
        return Ok(DataRoot::new(layout, dir));
    }
    if kind == Some(DataKind::Legacy) {
        return Err("--data legacy requires --data-dir PATH to the classic MPQ archives".into());
    }
    candidates()
        .into_iter()
        .find(|dir| dir.is_absolute() && is_installed_storage(dir) && dir.join("Data/data").is_dir())
        .map(|dir| DataRoot::new(kind.unwrap_or(DataKind::D2r), dir))
        .ok_or_else(|| "No D2R installation found. Use --data-dir PATH for an installation or a complete extraction, or --data legacy --data-dir PATH for classic MPQs.".into())
}

fn has_build_marker(dir: &Path) -> bool {
    if dir.join("data/global/dataversionbuild.txt").is_file() {
        return true;
    }
    // Extractions can preserve mixed-case member names on a case-sensitive filesystem.
    // Use the loose reader's lookup without reading or validating the build during parsing.
    matches!(
        LooseDirectory::open(dir).and_then(|mut files| files.resolve(BUILD)),
        Ok(Some((path, _))) if path.is_file()
    )
}

#[cfg(not(windows))]
fn windows_installs() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
fn windows_installs() -> Vec<PathBuf> {
    use std::{env, ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY,
        RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };

    let key = windows_sys::w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Diablo II Resurrected");
    let mut dirs = Vec::new();
    let mut buf = vec![0u16; 32768];
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY] {
            let mut size = (buf.len() * 2) as u32;
            // SAFETY: Both constant strings are terminated. The writable buffer holds
            // exactly the supplied number of bytes and remains live throughout the call.
            #[allow(unsafe_code)]
            let status = unsafe {
                RegGetValueW(
                    hive, key, windows_sys::w!("InstallLocation"), view | RRF_RT_REG_SZ,
                    ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size,
                )
            };
            if status == 0 && size >= 4 && size % 2 == 0 {
                let value = &buf[..size as usize / 2 - 1];
                dirs.push(PathBuf::from(OsString::from_wide(value)));
            }
        }
    }
    for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = env::var_os(variable) {
            dirs.push(PathBuf::from(base).join("Diablo II Resurrected"));
        }
    }
    dirs.push(PathBuf::from(r"C:\Program Files (x86)\Diablo II Resurrected"));
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn explicit_paths_and_layouts_bypass_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Game Files");
        let explicit = |kind| resolve(kind, Some(dir.clone()), || panic!("unexpected discovery")).unwrap();
        assert_eq!(explicit(None), DataRoot::legacy(&dir));
        assert_eq!(explicit(Some(DataKind::D2r)).dir, dir);
        fs::create_dir_all(dir.join("data/global")).unwrap();
        fs::write(dir.join("data/global/dataversionbuild.txt"), "93847").unwrap();
        assert_eq!(explicit(None).kind, DataKind::D2r);
        assert_eq!(explicit(Some(DataKind::D2rNative)), DataRoot::native_d2r(&dir));
        assert_eq!(explicit(Some(DataKind::Legacy)).kind, DataKind::Legacy);
        assert!(resolve(Some(DataKind::Legacy), None, || panic!("unexpected discovery")).is_err());
    }

    #[test]
    fn mixed_case_extraction_marker_selects_compatibility_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::create_dir_all(dir.join("Data/Global")).unwrap();
        fs::write(dir.join("Data/Global/DataVersionBuild.txt"), "95032").unwrap();

        let root = DataRoot::from_options(None, Some(dir.to_owned())).unwrap();
        assert_eq!(root.kind, DataKind::D2r);
        assert_eq!(root.open(true).unwrap().data_build().unwrap(), Some(95032));
    }

    #[test]
    fn discovery_skips_stale_entries_and_prefers_the_first_install() {
        let tmp = tempfile::tempdir().unwrap();
        let stale = tmp.path().join("stale");
        let registered = tmp.path().join("custom location");
        let default = tmp.path().join("default");
        for dir in [&stale, &registered, &default] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(".build.info"), "").unwrap();
        }
        assert!(resolve(None, None, || vec![stale.clone()]).unwrap_err().contains("--data-dir"));
        for dir in [&registered, &default] {
            fs::create_dir_all(dir.join("Data/data")).unwrap();
        }
        let dirs = || vec![stale.clone(), registered.clone(), default.clone()];
        assert_eq!(resolve(None, None, dirs).unwrap(), DataRoot::new(DataKind::D2r, &registered));
        assert_eq!(resolve(Some(DataKind::D2rNative), None, dirs).unwrap(), DataRoot::native_d2r(&registered));
        assert_eq!(resolve(Some(DataKind::D2r), None, || vec![stale, default.clone()]).unwrap().dir, default);
        assert_eq!(resolve(None, Some(registered), Vec::new).unwrap().kind, DataKind::D2r);
    }
}
