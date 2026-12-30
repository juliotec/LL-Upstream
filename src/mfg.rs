//! (Windows) MFG Unlocker, a community mod (github.com/dashdogy/MFG-Unlocker, MIT) that Longshot neither ships nor
//! downloads. In a game that runs NVIDIA's DLSS Frame Generation through Streamline, it lets the frame generation run on
//! RTX 20 and 30 GPUs, and make more than one frame on RTX 40 GPUs. The player adds the `MFGUnlocker.dll` they have in
//! Settings: the launcher checks it is MFG Unlocker ([`PRODUCT`], [`LEAST_VERSION`] or newer, a 64-bit DLL that can stand
//! in for `winmm.dll`) and copies it once to a folder of its own ([`folder`]). Online, it also checks the file is one
//! of MFG Unlocker's official releases: each release on GitHub lists its DLL's SHA-256 ([`official`]).
//!
//! At Play, before the builder starts the game ([`before_play`]): for a version that takes Streamline, on an RTX 20, 30 or
//! 40 GPU, the launcher puts a copy beside the game's program as [`PROXY`]. The game's program imports `winmm.dll`, and
//! Windows loads it from the program's folder first: Windows loads the mod, not Longshot's code. Beside it the launcher
//! writes MFG Unlocker's [`SETTINGS`] once, so the mod's own menu never opens: Longshot's own Graphics rows are the only
//! controls ([`SETTINGS_TEXT`]). Any other
//! Play (the file removed in Settings, Streamline off, another GPU) takes the launcher's copy away again.
//!
//! What the launcher placed in a game folder is in a record there ([`RECORD`]), each file by its bytes, last write time,
//! identity and SHA-256, as [`crate::dlss5`] keeps its own. A file the record does not match is the player's (put there by
//! hand, or changed since: MFG Unlocker writes its settings file as the player changes them): it is never replaced or
//! deleted, and nothing is placed over it. Nothing is written or deleted through a linked folder.
mod pe;

use crate::dlss5::{self, Entry, Gpu};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

/// The name of the launcher's copy, as MFG Unlocker's release names it
pub(crate) const FILE_NAME: &str = "MFGUnlocker.dll";
/// The name the copy takes beside the game's program: a DLL the program imports, which MFG Unlocker stands in for
pub(crate) const PROXY: &str = "winmm.dll";
/// MFG Unlocker's own settings, beside the game's program
pub(crate) const SETTINGS: &str = "RTX40MFG-UI.ini";
/// What the launcher writes there when there is none, so MFG Unlocker's own menu never opens and Longshot's Graphics rows
/// stay the only controls: its first-start menu taken as shown, and its menu key F24 (0x87), a key keyboards do not have.
/// (MFG Unlocker has no key for none: a key it cannot bind is Backspace, its default; its `single_hotkey.h`)
pub(crate) const SETTINGS_TEXT: &str = "[Overlay]\r\nFirstLaunchMenuShown=1\r\nToggleKey=135\r\n";
/// The record of what the launcher placed in a game folder. Its name starts with a dot and ends in .txt: never a DLL
pub(crate) const RECORD: &str = ".longshot-launcher-mfg.txt";
/// The product name in MFG Unlocker's version resource (its `source/native/single_version.rc`)
pub(crate) const PRODUCT: &str = "MFG Unlocker";
/// The first version Longshot works with (1.7.3: the Vulkan support and `nvngx_dlssg` 310.9.16, the version Longshot's
/// Streamline ships)
pub(crate) const LEAST_VERSION: [u16; 4] = [1, 7, 3, 0];
/// What Longshot's game program imports from winmm.dll (longshot-game.exe, 2026-12): a file that stands in for it must
/// export each name, or the game does not start. At Play the game's own program is read instead
pub(crate) const GAME_NEEDS: &[&str] = &[
    "timeBeginPeriod",
    "waveOutClose",
    "waveOutGetDevCapsA",
    "waveOutGetDevCapsW",
    "waveOutGetNumDevs",
    "waveOutMessage",
    "waveOutOpen",
    "waveOutPrepareHeader",
    "waveOutReset",
    "waveOutUnprepareHeader",
    "waveOutWrite",
];
/// The game's program in a game folder: the builder's current name, then an older build's
const PROGRAMS: &[&str] = &["longshot-game.exe", "longshot.exe"];
/// No MFG Unlocker is near either size: a smaller or larger file is not one, and is not read
const LEAST: u64 = 64 << 10;
const MOST: u64 = 1 << 30;
/// A temporary copy older than this is one an Add or a Play never finished (the launcher stopped mid-copy)
const STALE: Duration = Duration::from_secs(10 * 60);
const PENDING: &str = "pending.";

// ---- the launcher's copy ----

/// A portable launcher's own folder for the copy, in its home
pub(crate) fn portable_folder(home: &Path) -> PathBuf {
    home.join("mfg")
}

fn portable_home() -> Option<PathBuf> {
    crate::home::resolve()
        .ok()
        .filter(|home| crate::home::is_portable(home))
}

/// The folder as the screens name it
pub(crate) fn shown_folder() -> String {
    portable_home().map_or_else(
        || r"%LOCALAPPDATA%\Longshot\mfg".into(),
        |home| crate::home::display(&portable_folder(&home)),
    )
}

/// The folder the copy goes in, [`portable_folder`] or `%LOCALAPPDATA%\Longshot\mfg`; none outside Windows, where the
/// mod does not run
pub(crate) fn folder() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(home) = portable_home() {
            return Some(portable_folder(&home));
        }
        crate::home::system_data_folder()
            .ok()
            .map(|data| data.join("Longshot").join("mfg"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The launcher's copy in folder and its bytes (a plain file, not a link); none when there is none
pub(crate) fn added(folder: &Path) -> Option<(PathBuf, u64)> {
    let path = folder.join(FILE_NAME);
    let meta = fs::symlink_metadata(&path).ok()?;
    (meta.is_file() && !crate::fsx::is_link(&meta)).then_some((path, meta.len()))
}

/// What a file's version resource says: its product name and version
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Product {
    pub name: String,
    pub version: [u16; 4],
}

/// path's version resource (Windows); none outside Windows
pub(crate) fn product(path: &Path) -> Option<Product> {
    #[cfg(windows)]
    {
        Some(Product {
            name: dlss5::windows::version_string(path, "ProductName")?,
            version: dlss5::windows::product_version(path)?,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// A version as the screens show it: 1.7.3.5, or 1.7.3 for 1.7.3.0
pub(crate) fn version_text(version: [u16; 4]) -> String {
    let shown = if version[3] == 0 { 3 } else { 4 };
    version[..shown]
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

/// A test switch, `1` to take any NVIDIA GPU as one MFG Unlocker is for (an RTX 50 too, where it changes nothing in
/// NVIDIA's code and only adds its menu), so Settings' section and the placing at Play can be tried on any NVIDIA card
pub(crate) const ANY_GPU: &str = "LONGSHOT_LAUNCHER_MFG_ANY_GPU";

/// The GPUs MFG Unlocker is for here: RTX 20, 30 and 40 (an RTX 50 makes several frames itself), or none found (unknown,
/// as Settings' DLSS 5 section takes it); with [`ANY_GPU`], any NVIDIA GPU too
pub(crate) fn for_gpus(gpus: &[Gpu]) -> bool {
    for_gpus_with(
        gpus,
        std::env::var_os(ANY_GPU).is_some_and(|value| value == "1"),
    )
}

fn for_gpus_with(gpus: &[Gpu], any_nvidia: bool) -> bool {
    gpus.is_empty()
        || (2..=4).contains(&dlss5::rtx_series(gpus))
        || (any_nvidia && gpus.iter().any(|gpu| gpu.nvidia))
}

/// Settings' section shows on Windows, for the GPUs MFG Unlocker is for
pub(crate) fn offered(windows: bool, gpus: &[Gpu]) -> bool {
    windows && for_gpus(gpus)
}

/// One Add, Remove or Play's placing at a time in this launcher
static WORK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    WORK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why a file is refused, in the player's words
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Gone,
    NotMfg,
    Old,
    Lacks(Vec<String>),
    Linked,
    NotOfficial,
}

impl Refusal {
    /// An English key for the catalogs
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Refusal::Gone => crate::i18n::key("The file is not there any more."),
            Refusal::NotMfg => crate::i18n::key("This is not MFG Unlocker (MFGUnlocker.dll)."),
            Refusal::Old => crate::i18n::key(
                "This MFG Unlocker is too old: Longshot needs version {0} or newer.",
            ),
            Refusal::Lacks(_) => crate::i18n::key(
                "This file cannot stand in for winmm.dll: it lacks {0}, which the game needs.",
            ),
            Refusal::Linked => crate::i18n::key(
                "A folder on the way to the MFG Unlocker file is a link, so the launcher does not write there.",
            ),
            Refusal::NotOfficial => crate::i18n::key(
                "This is not an official MFG Unlocker release: no release on GitHub lists this file's SHA-256.",
            ),
        }
    }

    /// Its value for `{0}`
    pub(crate) fn value(&self) -> String {
        match self {
            Refusal::Old => version_text(LEAST_VERSION),
            Refusal::Lacks(names) => names_text(names),
            _ => String::new(),
        }
    }
}

/// Names as a line: the first three, then an ellipsis
pub(crate) fn names_text(names: &[String]) -> String {
    let mut text = names.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 3 {
        text.push_str(", …");
    }
    text
}

/// An Add or a Remove that did not happen: refused; stopped at a file GitHub's release lists could not be asked of (the
/// player says whether to add it anyway); or failed (the file could not be read, copied or deleted)
#[derive(Debug)]
pub(crate) enum Failure {
    Refused(Refusal),
    Unchecked(Box<Unchecked>),
    Failed(io::Error),
}

/// A file an Add stopped at: it passed the other checks, but GitHub's release lists could not be asked (why: in English,
/// for the log). An Add of the same file (its SHA-256) with the player's yes copies it
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unchecked {
    pub sha256: String,
    pub why: String,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Failure::Failed(error)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Refused(why) => f.write_str(why.key()),
            Failure::Unchecked(file) => write!(f, "not checked with GitHub: {}", file.why),
            Failure::Failed(error) => error.fmt(f),
        }
    }
}

/// How an Add went: copied, or the same file already the launcher's copy (nothing copied)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    Copied,
    AlreadyIn,
}

/// An Add's copy: what it is, its bytes, how it got there, and what GitHub's release lists said of it (none: not asked,
/// the copy was in place already)
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Added {
    pub product: Product,
    pub bytes: u64,
    pub how: How,
    pub official: Option<Official>,
}

// ---- the official releases ----

/// MFG Unlocker's releases on GitHub, newest first. Each has a `SHA256SUMS.txt` beside its zip, a line of which is the
/// SHA-256 of its `MFGUnlocker.dll`
const RELEASES: &str = "https://api.github.com/repos/dashdogy/MFG-Unlocker/releases?per_page=50";
/// Where a release's own files are: a list of hashes from anywhere else is not read
const RELEASE_FILES: &str = "https://github.com/dashdogy/MFG-Unlocker/releases/download/";
const SUMS: &str = "SHA256SUMS.txt";
/// The most the whole release check takes: the list and every release's list of hashes share it
const CHECK_TIME: Duration = Duration::from_secs(30);
/// The most one request of it takes
const REQUEST_TIME: Duration = Duration::from_secs(15);

/// What GitHub's release lists say of a file
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Official {
    /// This release (its tag) lists the file's SHA-256
    Release(String),
    /// Every release's list was read, and none lists it: a changed or unofficial build
    NotListed,
    /// The lists could not all be read (offline, GitHub down, a format this launcher does not know), and none read lists
    /// it: why, in English for the log
    Unchecked(String),
}

#[derive(Deserialize)]
struct GitRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitAsset>,
}

#[derive(Deserialize)]
struct GitAsset {
    name: String,
    browser_download_url: String,
}

/// Whether a `SHA256SUMS.txt` lists sha256 for [`FILE_NAME`] (`<hash>  <name>`, the hash in either case, `*` before a name
/// in binary mode)
fn lists(sums: &str, sha256: &str) -> bool {
    sums.lines().any(|line| {
        let mut parts = line.split_whitespace();
        matches!((parts.next(), parts.next()), (Some(hash), Some(name))
            if hash.eq_ignore_ascii_case(sha256) && name.trim_start_matches('*').eq_ignore_ascii_case(FILE_NAME))
    })
}

/// The official release whose list of hashes holds sha256 (the file's, lower-case hex), within [`CHECK_TIME`] in all.
/// fetch: a page's text by its address, within the time given ([`fetch`], or a test's stand-in). Only the release list
/// and the lists of hashes are read; nothing of the player's file is sent. Off the window's thread
pub(crate) fn official(
    sha256: &str,
    fetch: &dyn Fn(&str, Duration) -> anyhow::Result<String>,
) -> Official {
    official_by(sha256, fetch, std::time::Instant::now() + CHECK_TIME)
}

/// [`official`] by a deadline: past it, what is not read yet is not checked
fn official_by(
    sha256: &str,
    fetch: &dyn Fn(&str, Duration) -> anyhow::Result<String>,
    deadline: std::time::Instant,
) -> Official {
    let left = || {
        deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|time| !time.is_zero())
            .map(|time| time.min(REQUEST_TIME))
    };
    let out_of_time = || Official::Unchecked("the release check ran out of time".into());
    let Some(time) = left() else {
        return out_of_time();
    };
    let releases =
        match fetch(RELEASES, time).map(|text| serde_json::from_str::<Vec<GitRelease>>(&text)) {
            Ok(Ok(releases)) => releases,
            Ok(Err(error)) => {
                return Official::Unchecked(format!(
                    "GitHub's release list could not be read: {error}"
                ));
            }
            Err(error) => return Official::Unchecked(format!("{error:#}")),
        };
    let mut missed = None;
    for release in releases.iter().filter(|release| !release.draft) {
        let Some(sums) = release.assets.iter().find(|asset| {
            asset.name == SUMS && asset.browser_download_url.starts_with(RELEASE_FILES)
        }) else {
            continue;
        };
        let Some(time) = left() else {
            return out_of_time();
        };
        match fetch(&sums.browser_download_url, time) {
            Ok(text) if lists(&text, sha256) => return Official::Release(release.tag_name.clone()),
            Ok(_) => {}
            Err(error) => {
                missed = Some(format!(
                    "{}'s {SUMS} could not be read: {error:#}",
                    release.tag_name
                ))
            }
        }
    }
    match missed {
        Some(why) => Official::Unchecked(why),
        None if releases.is_empty() => Official::Unchecked("GitHub listed no release".into()),
        None => Official::NotListed,
    }
}

/// A page's text from the web: HTTPS only, at most 4 MiB, within time
pub(crate) fn fetch(url: &str, time: Duration) -> anyhow::Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .proxy(crate::proxy::current()?)
        .timeout_global(Some(time))
        .build()
        .into();
    let mut response = agent
        .get(url)
        .header("User-Agent", "LongshotLauncher")
        .call()?;
    Ok(response
        .body_mut()
        .with_config()
        .limit(4 << 20)
        .read_to_string()?)
}

/// Why source can't be MFG Unlocker before any copy (none: it may be): it must be there and a Windows program file (MZ)
/// of a size MFG Unlocker could have
pub(crate) fn check(source: &Path) -> Option<Refusal> {
    let Ok(meta) = fs::metadata(source) else {
        return Some(Refusal::Gone);
    };
    if !meta.is_file() || !(LEAST..=MOST).contains(&meta.len()) {
        return Some(Refusal::NotMfg);
    }
    let mut head = [0u8; 2];
    match fs::File::open(source).and_then(|mut f| f.read_exact(&mut head)) {
        Ok(()) if head == *b"MZ" => None,
        Ok(()) => Some(Refusal::NotMfg),
        Err(_) => Some(Refusal::Gone),
    }
}

/// The names of needs that exports lacks (names match in case, as Windows' loader matches them)
pub(crate) fn lacking(exports: &[String], needs: &[impl AsRef<str>]) -> Vec<String> {
    needs
        .iter()
        .map(AsRef::as_ref)
        .filter(|need| !exports.iter().any(|name| name == need))
        .map(str::to_owned)
        .collect()
}

/// path checked as MFG Unlocker: a 64-bit DLL whose version resource names [`PRODUCT`] ([`LEAST_VERSION`] or newer) and
/// that exports what the game imports from winmm.dll ([`GAME_NEEDS`])
fn verify(path: &Path, product: &dyn Fn(&Path) -> Option<Product>) -> Result<Product, Failure> {
    let refused = |why| Err(Failure::Refused(why));
    let mut file = match pe::Pe::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return refused(Refusal::NotMfg);
        }
        Err(error) => return Err(error.into()),
    };
    if !file.is_x64_dll() {
        return refused(Refusal::NotMfg);
    }
    let Some(found) = product(path).filter(|p| p.name.trim().eq_ignore_ascii_case(PRODUCT)) else {
        return refused(Refusal::NotMfg);
    };
    if found.version < LEAST_VERSION {
        return refused(Refusal::Old);
    }
    let exports = match file.exports() {
        Ok(exports) => exports,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return refused(Refusal::NotMfg);
        }
        Err(error) => return Err(error.into()),
    };
    let missing = lacking(&exports, GAME_NEEDS);
    if !missing.is_empty() {
        return refused(Refusal::Lacks(missing));
    }
    Ok(found)
}

/// Refused when path, or a folder on the way to it from the Longshot folder that holds folder, is a link or a junction:
/// the launcher writes and deletes only through plain folders. A link above that (an AppData folder moved to another
/// drive with a junction) is the system's, and allowed
fn check_unlinked(folder: &Path, path: &Path) -> Result<(), Failure> {
    let top = folder.parent().unwrap_or(folder);
    for at in path.ancestors() {
        if crate::fsx::linked_location(at)? {
            return Err(Failure::Refused(Refusal::Linked));
        }
        if at == top {
            break;
        }
    }
    Ok(())
}

/// The launcher's own temporary copies in folder that an Add or a Play left behind (by their name, and old), deleted
fn drop_stale_copies(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with(".longshot-launcher-") && name.ends_with(".tmp")) {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .filter(|meta| meta.is_file() && !crate::fsx::is_link(meta))
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age > STALE);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A temporary file in folder for a copy, named so that nothing takes it for a DLL
fn temporary_in(folder: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".longshot-launcher-")
        .suffix(".tmp")
        .tempfile_in(folder)
}

/// from copied into to, hashed as it is read: its SHA-256 (lower-case hex). progress: the share copied so far, 0 to 1
fn copy_hashing(
    from: &Path,
    to: &mut fs::File,
    progress: &mut dyn FnMut(f64),
) -> io::Result<String> {
    let mut from = fs::File::open(from)?;
    let length = from.metadata()?.len();
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        to.write_all(&buffer[..n])?;
        done += n as u64;
        progress(if length == 0 {
            1.0
        } else {
            done as f64 / length as f64
        });
    }
    to.sync_all()?;
    Ok(dlss5::hex(&hash.finalize()))
}

/// source copied into folder as [`FILE_NAME`], replacing the copy there, once checked as MFG Unlocker. Read once, hashed
/// as it is copied into a temporary file in folder, checked as copied ([`verify`]; product: the version resource's
/// reader, [`product`] or a test's stand-in), then asked of the official releases (official: by the copy's SHA-256,
/// [`official`] or a stand-in; a file no release lists is refused; one that could not be asked stops the Add
/// ([`Failure::Unchecked`]) unless unchecked_ok is its SHA-256, the player's yes to it), then moved over the old copy in
/// one step. The copy picked again, or the same file, copies nothing. A refused, stopped or failed Add leaves the copy in
/// place and no temporary file. Off the window's thread
pub(crate) fn install(
    source: &Path,
    folder: &Path,
    product: impl Fn(&Path) -> Option<Product>,
    official: impl Fn(&str) -> Official,
    unchecked_ok: Option<&str>,
    mut progress: impl FnMut(f64),
) -> Result<Added, Failure> {
    if let Some(why) = check(source) {
        return Err(Failure::Refused(why));
    }
    let full = std::path::absolute(source)?;
    let destination = folder.join(FILE_NAME);
    check_unlinked(folder, &destination)?;
    // (the copy picked again, by any spelling of its path or through a link: the same file, not copied over itself)
    let picked = fs::File::open(&full).and_then(|file| dlss5::identity(&file))?;
    if fs::File::open(&destination)
        .and_then(|file| dlss5::identity(&file))
        .is_ok_and(|placed| placed == picked)
    {
        let found = verify(&destination, &product)?;
        return Ok(Added {
            product: found,
            bytes: fs::metadata(&destination)?.len(),
            how: How::AlreadyIn,
            official: None,
        });
    }
    fs::create_dir_all(folder)?;
    check_unlinked(folder, &destination)?;
    drop_stale_copies(folder);
    let mut copy = temporary_in(folder)?;
    let sha256 = copy_hashing(&full, copy.as_file_mut(), &mut progress)?;
    // (closed, still deleted when dropped: the checks read the copy by its path)
    let copy = copy.into_temp_path();
    let found = verify(&copy, &product)?;
    let bytes = fs::metadata(&copy)?.len();
    if Entry::of(&destination, None).is_ok_and(|now| now.sha256 == sha256) {
        return Ok(Added {
            product: found,
            bytes,
            how: How::AlreadyIn,
            official: None,
        });
    }
    let said = official(&sha256);
    match &said {
        Official::NotListed => return Err(Failure::Refused(Refusal::NotOfficial)),
        Official::Unchecked(why) if unchecked_ok != Some(sha256.as_str()) => {
            return Err(Failure::Unchecked(Box::new(Unchecked {
                sha256,
                why: why.clone(),
            })));
        }
        _ => {}
    }
    copy.persist(&destination).map_err(|error| error.error)?;
    Ok(Added {
        product: found,
        bytes,
        how: How::Copied,
        official: Some(said),
    })
}

/// The launcher's copy in folder deleted, then folder when it is left empty; false when there was none. Copies already
/// placed in game folders go at their next Play, or with [`take_away_from`]
pub(crate) fn remove(folder: &Path) -> Result<bool, Failure> {
    let path = folder.join(FILE_NAME);
    check_unlinked(folder, &path)?;
    drop_stale_copies(folder);
    let removed = match fs::remove_file(&path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if !crate::fsx::linked_location(folder).unwrap_or(true)
        && fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none())
    {
        let _ = fs::remove_dir(folder);
    }
    Ok(removed)
}

// ---- beside the game's program ----

/// What a Play's [`sync`] did in a game folder
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    /// The copy (or the settings file) put there
    Placed,
    /// The launcher's copy was there already, the same as its own
    Unchanged,
    /// The launcher's copy (and its settings file, unchanged) taken away
    TakenAway,
    /// Nothing of the launcher's there, and nothing wanted
    Nothing,
    /// A winmm.dll the launcher did not place is there: left alone, and nothing placed
    NotOurs,
    /// No game program in the folder (not built yet): nothing done
    NoProgram,
    /// The game's program imports nothing from winmm.dll, so Windows would never load the copy: none there
    NotImported,
    /// The copy lacks names the game's program imports from winmm.dll (the game would not start): none there
    Lacks(Vec<String>),
}

/// The record of a game folder: the copy placed and one being put in place (pending), and the same two for the settings
/// file. Each file is the launcher's while its content is the entry's (its bytes and SHA-256): not its identity or last
/// write time, which a copy to another drive changes and an edit in place can keep
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Record {
    placed: Option<Entry>,
    pending: Option<Entry>,
    settings: Option<Entry>,
    pending_settings: Option<Entry>,
}

impl Record {
    /// The record in game; a missing one holds nothing, a line it can't read is left out. Fails when it is there but
    /// can't be read, so a Play never writes it again without what it holds
    fn read(game: &Path) -> io::Result<Record> {
        let mut record = Record::default();
        let bytes = match fs::read(game.join(RECORD)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(record),
            Err(error) => return Err(error),
        };
        for line in String::from_utf8_lossy(&bytes).lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some(entry) = Entry::parse(value) else {
                continue;
            };
            let (pending, name) = match key.strip_prefix(PENDING) {
                Some(name) => (true, name),
                None => (false, key),
            };
            match (pending, name) {
                (false, PROXY) => record.placed = Some(entry),
                (true, PROXY) => record.pending = Some(entry),
                (false, SETTINGS) => record.settings = Some(entry),
                (true, SETTINGS) => record.pending_settings = Some(entry),
                _ => {}
            }
        }
        Ok(record)
    }

    /// Written whole or not at all; a record left with nothing is deleted
    fn write(&self, game: &Path) -> io::Result<()> {
        let path = game.join(RECORD);
        let mut text = String::new();
        for (key, entry) in [
            (PROXY.to_owned(), &self.placed),
            (format!("{PENDING}{PROXY}"), &self.pending),
            (SETTINGS.to_owned(), &self.settings),
            (format!("{PENDING}{SETTINGS}"), &self.pending_settings),
        ] {
            if let Some(entry) = entry {
                text.push_str(&format!("{key}={}\n", entry.line()));
            }
        }
        if text.is_empty() {
            return crate::fsx::remove_file_if_present(&path);
        }
        crate::fsx::atomic_write(&path, None, false, |file| {
            file.write_all(text.as_bytes())?;
            Ok(())
        })
        .map_err(io::Error::other)
    }

    fn holds_anything(&self) -> bool {
        self.placed.is_some()
            || self.pending.is_some()
            || self.settings.is_some()
            || self.pending_settings.is_some()
    }
}

/// The launcher's copy in a settled record deleted, its entry dropped only once it is gone
fn take_away_copy(target: &Path, record: &mut Record) -> io::Result<Placement> {
    if record.placed.is_none() {
        return Ok(Placement::Nothing);
    }
    fs::remove_file(target)?;
    record.placed = None;
    Ok(Placement::TakenAway)
}

/// What is at path, not read: anything there is never the launcher's ([`Now::Other`])
fn present(path: &Path) -> Now {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Now::Absent,
        _ => Now::Other,
    }
}

/// What is at a path now
#[derive(Clone, Debug, PartialEq, Eq)]
enum Now {
    Absent,
    /// A plain file: its bytes and SHA-256
    File(u64, String),
    /// Something else (a folder, a link): never the launcher's
    Other,
}

/// What path holds now, read whole. A file that is there but can't be read is an error, never taken as gone
fn now_at(path: &Path) -> io::Result<Now> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Now::Absent),
        Err(error) => return Err(error),
    };
    if !meta.is_file() || crate::fsx::is_link(&meta) {
        return Ok(Now::Other);
    }
    let entry = Entry::of(path, None)?;
    Ok(Now::File(entry.bytes, entry.sha256))
}

/// now is entry's content
fn holds(now: &Now, entry: &Entry) -> bool {
    matches!(now, Now::File(bytes, sha256) if *bytes == entry.bytes && *sha256 == entry.sha256)
}

/// A pair of entries settled against the file in place: a pending one in place is the launcher's (a replace stopped half
/// way); the placed one stays only while the file still holds it (gone, or changed since: not the launcher's any more)
fn settle(placed: &mut Option<Entry>, pending: &mut Option<Entry>, now: &Now) {
    if let Some(entry) = pending.take()
        && holds(now, &entry)
    {
        *placed = Some(entry);
    }
    if !placed.as_ref().is_some_and(|entry| holds(now, entry)) {
        *placed = None;
    }
}

/// MFG Unlocker beside the game's program in game: source (the launcher's copy) placed as [`PROXY`] with [`SETTINGS`]
/// when there is none, or (none) the launcher's files there taken away. Only the files whose content the record holds
/// are replaced or deleted ([`Record`]); an interrupted replace is settled first. A file that can't be read, or a delete
/// that fails, stops it with the record as it was for that file, so the next try still knows it. The settings file is
/// read only when the record holds it (MFG Unlocker may hold its own open), and one that can't be read never keeps the
/// copy from being taken away. The copy is placed only when the game's program imports winmm.dll and source exports
/// every name it imports from it. Never through a linked folder
pub(crate) fn sync(game: &Path, source: Option<&Path>) -> io::Result<Placement> {
    let target = game.join(PROXY);
    let settings = game.join(SETTINGS);
    if crate::fsx::linked_location(game)? || !game.is_dir() {
        return Ok(Placement::Nothing);
    }
    drop_stale_copies(game);
    let read = Record::read(game)?;
    let mut record = read.clone();
    let proxy_now = now_at(&target)?;
    settle(&mut record.placed, &mut record.pending, &proxy_now);
    let settings_now = if record.settings.is_some() || record.pending_settings.is_some() {
        now_at(&settings)
    } else {
        Ok(present(&settings))
    };
    let result = match (source, settings_now) {
        (source, Ok(settings_now)) => {
            // (a settings file changed since is MFG Unlocker's own now, or the player's)
            settle(
                &mut record.settings,
                &mut record.pending_settings,
                &settings_now,
            );
            match source {
                None => take_away(&target, &settings, &mut record),
                Some(source) => place(
                    game,
                    source,
                    (&target, &proxy_now),
                    (&settings, &settings_now),
                    &mut record,
                ),
            }
        }
        // (the settings file can't be read: the copy still goes, and the settings file's entries stay for the next try)
        (None, Err(error)) => take_away_copy(&target, &mut record).and(Err(error)),
        (Some(_), Err(error)) => Err(error),
    };
    if record != read {
        record.write(game)?;
    }
    result
}

/// The launcher's files in a settled record deleted, each entry dropped only once its file is gone
fn take_away(target: &Path, settings: &Path, record: &mut Record) -> io::Result<Placement> {
    let mut taken = take_away_copy(target, record)? == Placement::TakenAway;
    if record.settings.is_some() {
        fs::remove_file(settings)?;
        record.settings = None;
        taken = true;
    }
    Ok(if taken {
        Placement::TakenAway
    } else {
        Placement::Nothing
    })
}

/// file written into path through a temporary copy in game, recorded as pending first (slot) and as placed (into) once in
/// place: whichever is there after an interruption is still the launcher's. replace: over a file of the launcher's, else
/// only where there is none
fn put(
    game: &Path,
    path: &Path,
    entry: Entry,
    copy: tempfile::TempPath,
    record: &mut Record,
    settings: bool,
    replace: bool,
) -> io::Result<()> {
    let before = record.clone();
    if settings {
        record.pending_settings = Some(entry.clone());
    } else {
        record.pending = Some(entry.clone());
    }
    record.write(game)?;
    let moved = if replace {
        copy.persist(path).map_err(|error| error.error)
    } else {
        copy.persist_noclobber(path).map_err(|error| error.error)
    };
    if let Err(error) = moved {
        *record = before;
        record.write(game)?;
        return Err(error);
    }
    if settings {
        record.settings = Some(entry);
        record.pending_settings = None;
    } else {
        record.placed = Some(entry);
        record.pending = None;
    }
    Ok(())
}

fn place(
    game: &Path,
    source: &Path,
    (target, proxy_now): (&Path, &Now),
    (settings, settings_now): (&Path, &Now),
    record: &mut Record,
) -> io::Result<Placement> {
    let Some(program) = PROGRAMS
        .iter()
        .map(|name| game.join(name))
        .find(|path| path.is_file())
    else {
        return Ok(Placement::NoProgram);
    };
    let Some(needs) = pe::Pe::open(&program)?.imports_from(PROXY)? else {
        take_away(target, settings, record)?;
        return Ok(Placement::NotImported);
    };
    let missing = lacking(&pe::Pe::open(source)?.exports()?, &needs);
    if !missing.is_empty() {
        take_away(target, settings, record)?;
        return Ok(Placement::Lacks(missing));
    }
    if record.placed.is_none() && *proxy_now != Now::Absent {
        return Ok(Placement::NotOurs);
    }
    let mut placed = false;
    let wanted = Entry::of(source, None)?.sha256;
    // (the file in place is the record's, read whole above: the same as the launcher's copy, nothing to do)
    if !record
        .placed
        .as_ref()
        .is_some_and(|entry| entry.sha256 == wanted)
    {
        let mut copy = temporary_in(game)?;
        let sha256 = copy_hashing(source, copy.as_file_mut(), &mut |_| {})?;
        let copy = copy.into_temp_path();
        let entry = Entry::of(&copy, Some(sha256))?;
        put(game, target, entry, copy, record, false, true)?;
        placed = true;
    }
    if record.settings.is_none() && *settings_now == Now::Absent {
        let mut file = temporary_in(game)?;
        file.write_all(SETTINGS_TEXT.as_bytes())?;
        file.as_file().sync_all()?;
        let file = file.into_temp_path();
        let entry = Entry::of(&file, None)?;
        put(game, settings, entry, file, record, true, false)?;
        placed = true;
    }
    Ok(if placed {
        Placement::Placed
    } else {
        Placement::Unchanged
    })
}

/// The launcher's files taken away from each game folder ([`sync`] with none); the folders where that failed, and why
pub(crate) fn take_away_from(games: &[PathBuf]) -> Vec<(PathBuf, io::Error)> {
    games
        .iter()
        .filter_map(|game| sync(game, None).err().map(|error| (game.clone(), error)))
        .collect()
}

/// The game folders among games whose record holds a file the launcher placed, by the record alone (a record that can't
/// be read counts): Settings' Remove and Remove everything find them also when the launcher's own copy is gone
pub(crate) fn placed_in(games: &[PathBuf]) -> Vec<PathBuf> {
    games
        .iter()
        .filter(|game| Record::read(game).map_or(true, |record| record.holds_anything()))
        .cloned()
        .collect()
}

/// At Play, before the builder starts the game: MFG Unlocker placed beside the game's program in game when the player
/// added it, the version takes Streamline (streamline) and this PC's GPU is one it is for ([`for_gpus`]); else the
/// launcher's files there taken away. Said in the launcher's log; never in the way of the game's start
pub(crate) fn before_play(game: &Path, streamline: bool) {
    let Some(folder) = folder() else {
        return;
    };
    let _work = exclusive();
    let copy = added(&folder).map(|(path, _)| path);
    // (the GPUs read only when a copy is added)
    let gpu = copy.is_some() && for_gpus(&dlss5::gpus());
    let source = copy.as_deref().filter(|_| streamline && gpu);
    let shown = crate::home::display(game);
    if gpu && !streamline {
        eprintln!(
            "MFG Unlocker: not placed in {shown}: this version does not take Frame Generation through NVIDIA Streamline (off, its licence not accepted, a builder too old for it, or a Stable version)"
        );
    }
    match sync(game, source) {
        Ok(Placement::Placed) => eprintln!("MFG Unlocker: placed as {PROXY} in {shown}"),
        Ok(Placement::TakenAway) => eprintln!("MFG Unlocker: taken away from {shown}"),
        Ok(Placement::NotOurs) => eprintln!(
            "MFG Unlocker: not placed: a {PROXY} the launcher did not place is in {shown}, and is left alone"
        ),
        Ok(Placement::NotImported) => {
            eprintln!("MFG Unlocker: not placed: the game in {shown} does not import {PROXY}")
        }
        Ok(Placement::Lacks(names)) => eprintln!(
            "MFG Unlocker: not placed: it lacks {} of {PROXY}, which the game in {shown} imports",
            names_text(&names)
        ),
        Ok(Placement::Unchanged | Placement::Nothing | Placement::NoProgram) => {}
        Err(error) => eprintln!("MFG Unlocker: could not update {shown}: {error}"),
    }
}

#[cfg(test)]
mod tests;
