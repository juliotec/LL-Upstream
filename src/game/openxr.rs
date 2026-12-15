//! Whether this PC has an active OpenXR runtime, for Start in VR's panel (its VR runtime row): the runtime's
//! manifest found the way the OpenXR loader finds it. Whether it has a headset is the panel's probe (`xr_probe`).
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The active runtime's manifest, `None` when there is none.
pub(super) fn active_runtime() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(manifest) = var("XR_RUNTIME_JSON") {
        return Some(PathBuf::from(manifest)).filter(|m| m.is_file());
    }
    #[cfg(windows)]
    {
        windows_runtime()
    }
    #[cfg(not(windows))]
    {
        let home = var("HOME").map(PathBuf::from);
        linux_runtime(&var, home.as_deref(), std::env::consts::ARCH)
    }
}

/// Windows: the loader's `ActiveRuntime` (HKLM `SOFTWARE\Khronos\OpenXR\1`, the 64-bit view).
#[cfg(windows)]
fn windows_runtime() -> Option<PathBuf> {
    use winreg::{
        RegKey,
        enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY},
    };
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Khronos\OpenXR\1", KEY_READ | KEY_WOW64_64KEY)
        .ok()?;
    let manifest: String = key.get_value("ActiveRuntime").ok()?;
    Some(PathBuf::from(manifest)).filter(|m| m.is_file())
}

/// Linux: the first of `$XDG_CONFIG_HOME` (`~/.config`), each folder of `$XDG_CONFIG_DIRS` (`/etc/xdg`) and `/etc` whose
/// `openxr/1` has `active_runtime.<arch>.json` (newer loaders) or `active_runtime.json`, a link followed to its target.
/// A loader built for another prefix also looks in its own (`/usr/local/etc`), which is not searched here.
#[cfg_attr(windows, allow(dead_code))]
fn linux_runtime(
    var: &dyn Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
    arch: &str,
) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    match var("XDG_CONFIG_HOME") {
        Some(config) => dirs.push(config.into()),
        None => dirs.extend(home.map(|h| h.join(".config"))),
    }
    let system = var("XDG_CONFIG_DIRS").unwrap_or_else(|| OsString::from("/etc/xdg"));
    dirs.extend(std::env::split_paths(&system).filter(|d| !d.as_os_str().is_empty()));
    dirs.push("/etc".into());
    let names = [
        format!("active_runtime.{arch}.json"),
        "active_runtime.json".to_owned(),
    ];
    dirs.iter().find_map(|d| {
        names
            .iter()
            .map(|n| d.join("openxr/1").join(n))
            .find(|m| m.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_is_found_where_the_loader_looks() {
        let root = tempfile::tempdir().unwrap();
        let (home, system) = (root.path().join("home"), root.path().join("xdg"));
        let config = home.join(".config/openxr/1");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(system.join("openxr/1")).unwrap();
        let system_dirs = system.clone().into_os_string();
        let var = move |name: &str| (name == "XDG_CONFIG_DIRS").then(|| system_dirs.clone());
        // (the search ends at the PC's own /etc/openxr/1, read here too: only manifests under the test's folder count
        // before the first is written)
        let find = || linux_runtime(&var, Some(&home), "x86_64");
        let none_before = find().filter(|m| m.starts_with(root.path()));
        assert_eq!(none_before, None, "no manifest of ours yet");
        std::fs::write(system.join("openxr/1/active_runtime.json"), "{}").unwrap();
        assert_eq!(find(), Some(system.join("openxr/1/active_runtime.json")));
        std::fs::write(config.join("active_runtime.json"), "{}").unwrap();
        assert_eq!(
            find(),
            Some(config.join("active_runtime.json")),
            "the player's own first"
        );
        std::fs::write(config.join("active_runtime.x86_64.json"), "{}").unwrap();
        assert_eq!(
            find(),
            Some(config.join("active_runtime.x86_64.json")),
            "the architecture's name first"
        );
    }
}
