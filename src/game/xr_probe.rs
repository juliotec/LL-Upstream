//! Whether the active OpenXR runtime has a headset now, for Start in VR's panel: an OpenXR instance is made, its
//! head-mounted system asked for, and the instance destroyed before the answer is given. Nothing of the runtime is held
//! between probes, nor when the game starts.
//!
//! The OpenXR loader is opened as the game opens it (Longshot's `gpu/vk/vk_headset.cpp`): `libopenxr_loader.so.1` of the
//! system on Linux; on Windows `openxr_loader.dll` from the default folders, then from an installed version's game
//! folder, where Longshot ships it. It is opened once and kept, and with it the runtime's library the loader opens. No
//! instance outlives a probe. A runtime may keep `xrCreateInstance` waiting while it has no headset (WiVRn's server
//! does): the probe runs on a thread of its own, never on the window's, and only one runs at a time.
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What a probe found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Headset {
    /// The runtime gave a head-mounted system: a headset is connected.
    Connected,
    /// The loader opened, but no runtime answered or it has no headset yet (`XR_ERROR_FORM_FACTOR_UNAVAILABLE`).
    Waiting,
    /// No OpenXR loader could be opened.
    NoLoader,
}

type XrResult = i32;
type XrInstance = u64;
type XrSystemId = u64;
type VoidFunction = Option<unsafe extern "system" fn()>;
type GetInstanceProcAddr =
    unsafe extern "system" fn(XrInstance, *const c_char, *mut VoidFunction) -> XrResult;
type CreateInstance =
    unsafe extern "system" fn(*const InstanceCreateInfo, *mut XrInstance) -> XrResult;
type GetSystem =
    unsafe extern "system" fn(XrInstance, *const SystemGetInfo, *mut XrSystemId) -> XrResult;
type DestroyInstance = unsafe extern "system" fn(XrInstance) -> XrResult;

const TYPE_INSTANCE_CREATE_INFO: i32 = 3;
const TYPE_SYSTEM_GET_INFO: i32 = 4;
const FORM_FACTOR_HEAD_MOUNTED_DISPLAY: i32 = 1;
/// `XR_MAKE_VERSION(1, 0, 0)`, as the game asks.
const API_VERSION_1_0: u64 = 1 << 48;

/// `XrApplicationInfo`.
#[repr(C)]
struct ApplicationInfo {
    application_name: [c_char; 128],
    application_version: u32,
    engine_name: [c_char; 128],
    engine_version: u32,
    api_version: u64,
}

/// `XrInstanceCreateInfo`.
#[repr(C)]
struct InstanceCreateInfo {
    ty: i32,
    next: *const c_void,
    create_flags: u64,
    application_info: ApplicationInfo,
    enabled_api_layer_count: u32,
    enabled_api_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    enabled_extension_names: *const *const c_char,
}

/// `XrSystemGetInfo`.
#[repr(C)]
struct SystemGetInfo {
    ty: i32,
    next: *const c_void,
    form_factor: i32,
}

/// `name` in a fixed-size C string field.
fn c_name(name: &str) -> [c_char; 128] {
    let mut out = [0 as c_char; 128];
    for (slot, byte) in out.iter_mut().zip(name.bytes().take(127)) {
        *slot = byte as c_char;
    }
    out
}

/// Where the loader is looked for on Windows beyond the default folders: the selected version's folder and its game
/// folders (`builds/<name>`), where the game's own `openxr_loader.dll` is. Only a copy inside that installation is
/// taken: the version's folder, `builds`, the game folder and the DLL itself are none of them a link (as
/// `info::describe` refuses a linked build folder), so no library from elsewhere is loaded into the launcher.
pub(super) fn windows_loader_paths(version: &Path) -> Vec<PathBuf> {
    let plain = |p: &Path| matches!(crate::fsx::linked_location(p), Ok(false));
    let mut out = Vec::new();
    if !plain(version) {
        return out;
    }
    let file = |p: PathBuf| (plain(&p) && p.is_file()).then_some(p);
    out.extend(file(version.join("openxr_loader.dll")));
    let builds = version.join("builds");
    if plain(&builds)
        && let Ok(entries) = std::fs::read_dir(&builds)
    {
        let mut games: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| plain(p) && p.is_dir())
            .collect();
        games.sort();
        out.extend(
            games
                .into_iter()
                .filter_map(|g| file(g.join("openxr_loader.dll"))),
        );
    }
    out
}

/// The system's loader, opened once and kept (a library of the system's own, as the game opens it).
static SYSTEM: OnceLock<libloading::Library> = OnceLock::new();

fn system_loader() -> Option<&'static libloading::Library> {
    if let Some(open) = SYSTEM.get() {
        return Some(open);
    }
    let opened = open_system_loader()?;
    Some(SYSTEM.get_or_init(|| opened))
}

/// Whether the system's loader is open (the selected version's copy need not be looked for).
pub(super) fn loader_open() -> bool {
    SYSTEM.get().is_some()
}

/// Linux: the system's library folders a distribution's OpenXR loader is installed in, for `arch` (`x86_64`,
/// `aarch64`), tried by full path when the loader is not found by its name (a launcher started with a library path of
/// its own, as some AppImage and Flatpak setups give their programs).
#[cfg_attr(windows, allow(dead_code))]
pub(super) fn linux_loader_paths(arch: &str) -> Vec<PathBuf> {
    [
        format!("/usr/lib/{arch}-linux-gnu"),
        "/usr/lib64".to_owned(),
        "/usr/lib".to_owned(),
        "/usr/local/lib".to_owned(),
    ]
    .into_iter()
    .map(|dir| Path::new(&dir).join("libopenxr_loader.so.1"))
    .collect()
}

#[cfg(not(windows))]
fn open_system_loader() -> Option<libloading::Library> {
    // SAFETY: the Khronos loader's initialisers have no precondition, as the game's dlopen of the same name relies on.
    unsafe {
        libloading::Library::new("libopenxr_loader.so.1")
            .ok()
            .or_else(|| {
                linux_loader_paths(std::env::consts::ARCH)
                    .into_iter()
                    .filter(|p| p.is_file())
                    .find_map(|p| libloading::Library::new(p).ok())
            })
    }
}

#[cfg(windows)]
fn open_system_loader() -> Option<libloading::Library> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, Library};
    // SAFETY: as on Linux; the search flags keep the current folder and PATH out, as the game's LoadLibraryExA does.
    unsafe {
        Library::load_with_flags("openxr_loader.dll", LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
            .ok()
            .map(Into::into)
    }
}

/// Windows: the selected version's own copy (`extra`, [`windows_loader_paths`]), for one probe alone: dropped once it
/// answered, so no DLL of a version stays mapped into the launcher (a version's removal renames its folder).
#[cfg(windows)]
fn open_version_loader(extra: &[PathBuf]) -> Option<libloading::Library> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
    };
    // SAFETY: as the system's; the DLL's own folder first, then the default ones, never PATH or the current folder.
    extra.iter().find_map(|p| unsafe {
        Library::load_with_flags(
            p,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
        .ok()
        .map(Into::into)
    })
}

#[cfg(not(windows))]
fn open_version_loader(_extra: &[PathBuf]) -> Option<libloading::Library> {
    None
}

/// One function of the loader or the instance, `None` when it has none.
fn function<F: Copy>(get: GetInstanceProcAddr, instance: XrInstance, name: &CStr) -> Option<F> {
    assert_eq!(size_of::<F>(), size_of::<unsafe extern "system" fn()>());
    let mut found: VoidFunction = None;
    // SAFETY: `get` is the loader's xrGetInstanceProcAddr; `name` is a C string and `found` a function slot.
    let r = unsafe { get(instance, name.as_ptr(), &raw mut found) };
    // SAFETY: F is the type the OpenXR specification gives the function `name` (the callers pair them), of a
    // function pointer's size (asserted).
    found
        .filter(|_| r >= 0)
        .map(|f| unsafe { std::mem::transmute_copy::<_, F>(&f) })
}

/// Whether the active runtime has a headset now: an instance made and destroyed. May wait as long as the runtime keeps
/// `xrCreateInstance` (see the module): call it on a thread of its own.
pub(super) fn probe(extra: &[PathBuf]) -> Headset {
    if let Some(system) = system_loader() {
        return probe_with(system);
    }
    // (the version's copy, released when this probe is done with it)
    match open_version_loader(extra) {
        Some(version) => probe_with(&version),
        None => Headset::NoLoader,
    }
}

/// [`probe`] through the loader `library`.
fn probe_with(library: &libloading::Library) -> Headset {
    // SAFETY: the symbol is the loader's xrGetInstanceProcAddr, of that type.
    let Ok(get) = (unsafe { library.get::<GetInstanceProcAddr>(b"xrGetInstanceProcAddr\0") })
    else {
        return Headset::NoLoader;
    };
    let get = *get;
    let Some(create) = function::<CreateInstance>(get, 0, c"xrCreateInstance") else {
        return Headset::NoLoader;
    };
    let info = InstanceCreateInfo {
        ty: TYPE_INSTANCE_CREATE_INFO,
        next: std::ptr::null(),
        create_flags: 0,
        application_info: ApplicationInfo {
            application_name: c_name("Longshot Launcher"),
            application_version: 0,
            engine_name: c_name("Longshot"),
            engine_version: 0,
            api_version: API_VERSION_1_0,
        },
        enabled_api_layer_count: 0,
        enabled_api_layer_names: std::ptr::null(),
        enabled_extension_count: 0,
        enabled_extension_names: std::ptr::null(),
    };
    let mut instance: XrInstance = 0;
    // SAFETY: a whole create info with no layers or extensions, and a handle slot.
    if unsafe { create(&raw const info, &raw mut instance) } < 0 || instance == 0 {
        return Headset::Waiting;
    }
    let Some(destroy) = function::<DestroyInstance>(get, instance, c"xrDestroyInstance") else {
        // (a runtime without xrDestroyInstance breaks the specification: its instance cannot be let go)
        return Headset::Waiting;
    };
    let system = function::<GetSystem>(get, instance, c"xrGetSystem").map_or(0, |get_system| {
        let ask = SystemGetInfo {
            ty: TYPE_SYSTEM_GET_INFO,
            next: std::ptr::null(),
            form_factor: FORM_FACTOR_HEAD_MOUNTED_DISPLAY,
        };
        let mut system: XrSystemId = 0;
        // SAFETY: the live instance, a whole get info and a system slot.
        let r = unsafe { get_system(instance, &raw const ask, &raw mut system) };
        if r < 0 { 0 } else { system }
    });
    // SAFETY: the instance made above, destroyed once, before the answer is given.
    unsafe { destroy(instance) };
    if system == 0 {
        Headset::Waiting
    } else {
        Headset::Connected
    }
}

/// The active runtime's name for the panel: its manifest's `runtime.name`, else the manifest's file name (the link
/// `active_runtime.json` followed) without `openxr_` and `.json`.
pub(super) fn runtime_name(manifest: &Path) -> String {
    let named = std::fs::read(manifest)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|v| {
            v.pointer("/runtime/name")
                .and_then(|n| n.as_str())
                .map(str::trim)
                .map(str::to_owned)
        })
        .filter(|n| !n.is_empty());
    named.unwrap_or_else(|| {
        let real = std::fs::canonicalize(manifest).unwrap_or_else(|_| manifest.to_path_buf());
        let stem = real
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        stem.strip_prefix("openxr_")
            .map(str::to_owned)
            .unwrap_or(stem)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_structures_are_openxrs() {
        // (openxr.h's layouts on a 64-bit target: the pointers and the 64-bit fields aligned to 8)
        assert_eq!(size_of::<ApplicationInfo>(), 272);
        assert_eq!(std::mem::offset_of!(ApplicationInfo, api_version), 264);
        assert_eq!(size_of::<InstanceCreateInfo>(), 328);
        assert_eq!(
            std::mem::offset_of!(InstanceCreateInfo, application_info),
            24
        );
        assert_eq!(
            std::mem::offset_of!(InstanceCreateInfo, enabled_extension_names),
            320
        );
        assert_eq!(size_of::<SystemGetInfo>(), 24);
        assert_eq!(std::mem::offset_of!(SystemGetInfo, form_factor), 16);
    }

    #[test]
    fn a_name_fits_its_field_with_its_end() {
        let long = "x".repeat(300);
        let field = c_name(&long);
        assert_eq!(field[126], b'x' as c_char);
        assert_eq!(field[127], 0, "always ended");
        assert_eq!(
            &c_name("Longshot")[..9],
            b"Longshot\0".map(|b| b as c_char).as_slice()
        );
    }

    #[test]
    fn the_runtime_is_named_by_its_manifest_else_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("openxr_wivrn.json");
        std::fs::write(
            &named,
            r#"{"file_format_version":"1.0.0","runtime":{"name":"WiVRn","library_path":"x.so"}}"#,
        )
        .unwrap();
        assert_eq!(runtime_name(&named), "WiVRn");
        let unnamed = dir.path().join("openxr_monado.json");
        std::fs::write(&unnamed, r#"{"runtime":{"library_path":"x.so"}}"#).unwrap();
        assert_eq!(runtime_name(&unnamed), "monado");
        let broken = dir.path().join("steamxr_linux64.json");
        std::fs::write(&broken, "{").unwrap();
        assert_eq!(runtime_name(&broken), "steamxr_linux64");
        #[cfg(unix)]
        {
            let link = dir.path().join("active_runtime.json");
            std::os::unix::fs::symlink(&unnamed, &link).unwrap();
            assert_eq!(
                runtime_name(&link),
                "monado",
                "the link followed to the manifest's own name"
            );
        }
    }

    #[test]
    fn linux_looks_in_the_systems_library_folders_by_full_path() {
        let paths = linux_loader_paths("x86_64");
        assert_eq!(
            paths[0],
            Path::new("/usr/lib/x86_64-linux-gnu/libopenxr_loader.so.1"),
            "Debian and Ubuntu's multiarch folder first"
        );
        assert!(
            paths.contains(&PathBuf::from("/usr/lib64/libopenxr_loader.so.1")),
            "Fedora's"
        );
        assert!(
            paths.contains(&PathBuf::from("/usr/lib/libopenxr_loader.so.1")),
            "Arch's"
        );
        assert_eq!(
            linux_loader_paths("aarch64")[0],
            Path::new("/usr/lib/aarch64-linux-gnu/libopenxr_loader.so.1")
        );
    }

    #[test]
    fn windows_looks_in_the_selected_versions_own_folders_alone() {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("versions/abc");
        for game in ["default", "benchmark", "empty"] {
            std::fs::create_dir_all(version.join("builds").join(game)).unwrap();
        }
        for dll in [
            "openxr_loader.dll",
            "builds/default/openxr_loader.dll",
            "builds/benchmark/openxr_loader.dll",
        ] {
            std::fs::write(version.join(dll), "").unwrap();
        }
        std::fs::write(version.join("builds/notes.txt"), "").unwrap();
        // (only the copies there: the game folders in order, a folder without one left out)
        assert_eq!(
            windows_loader_paths(&version),
            vec![
                version.join("openxr_loader.dll"),
                version.join("builds/benchmark/openxr_loader.dll"),
                version.join("builds/default/openxr_loader.dll"),
            ]
        );
        assert!(windows_loader_paths(&dir.path().join("versions/none")).is_empty());
        // (a link anywhere on the way is refused: a game folder, a DLL, the builds folder, the version itself)
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = dir.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("openxr_loader.dll"), "").unwrap();
            symlink(&outside, version.join("builds/linked")).unwrap();
            std::fs::remove_file(version.join("builds/default/openxr_loader.dll")).unwrap();
            symlink(
                outside.join("openxr_loader.dll"),
                version.join("builds/default/openxr_loader.dll"),
            )
            .unwrap();
            assert_eq!(
                windows_loader_paths(&version),
                vec![
                    version.join("openxr_loader.dll"),
                    version.join("builds/benchmark/openxr_loader.dll"),
                ],
                "the linked game folder and the linked DLL left out"
            );
            let linked_builds = dir.path().join("versions/linked-builds");
            std::fs::create_dir_all(&linked_builds).unwrap();
            symlink(version.join("builds"), linked_builds.join("builds")).unwrap();
            assert!(
                windows_loader_paths(&linked_builds).is_empty(),
                "a linked builds folder"
            );
            let linked_version = dir.path().join("versions/linked");
            symlink(&version, &linked_version).unwrap();
            assert!(
                windows_loader_paths(&linked_version).is_empty(),
                "a linked version folder"
            );
        }
    }
}
