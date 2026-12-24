//! GameBanana in Add mods. The builder reads the site, downloads a file and installs the mods in it, and keeps where
//! each came from (`mod gamebanana`, [`gamebanana`]); the launcher shows its answers, and fetches the pictures at the
//! addresses it gives ([`preview`]). GameBanana shows only when the builder lists the `gamebanana` capability, and is
//! on or off for the PC in the builder (`mod gamebanana on|off`).
mod gamebanana;
pub(crate) mod preview;

pub(super) use gamebanana::{Asker, CAPABILITY, Query, Sort};

use super::{
    CatalogSource, Part, Review, Screen, Section, builder,
    builder::field,
    view::{byline, initials, parts_model, shown_name, shown_version},
    words,
};
use crate::{MainWindow, ModRow, Mods, OnlineFileRow, OnlineInstall, OnlineModRow, players};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, SharedString};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use url::Url;

type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;

/// Where a mod of the profile came from on GameBanana: its `installed` row's `gamebanana`, which the builder writes
/// when it installs the mod and keeps in the profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Origin {
    /// The profile's mod (its id).
    pub(super) id: String,
    /// The GameBanana mod's number.
    pub(super) gamebanana: u64,
    /// The file it came from: its number and name.
    pub(super) file: u64,
    pub(super) file_name: String,
    /// The file's version, as GameBanana lists it.
    pub(super) version: String,
    /// The GameBanana mod's name.
    pub(super) name: String,
}

impl Origin {
    /// A profile mod's origin (none: it did not come from GameBanana).
    pub(super) fn of(row: &Value) -> Option<Self> {
        let o = &row["gamebanana"];
        Some(Self {
            id: field(row, "id").to_owned(),
            gamebanana: o["mod"].as_u64()?,
            file: o["file"].as_u64().unwrap_or(0),
            file_name: words::clean(field(o, "file_name")),
            version: words::clean(field(o, "version")),
            name: words::clean(field(o, "name")),
        })
    }

    /// Its GameBanana page.
    pub(super) fn page(&self) -> String {
        page_url(self.gamebanana)
    }
}

/// A GameBanana mod's page, as the builder gives it.
fn page_url(id: u64) -> String {
    format!("https://gamebanana.com/mods/{id}")
}

/// The launcher's own record of where its GameBanana mods came from, from before the builder kept it, in its home.
const OLD_ORIGINS: &str = "mod-origins.json";

/// How long a pass of [`migrate_old_origins`] that kept records waits before a page load may try them again: doubled
/// after each pass that keeps some, up to [`OLD_ORIGINS_RETRY_MAX`].
const OLD_ORIGINS_RETRY: std::time::Duration = std::time::Duration::from_secs(60);
const OLD_ORIGINS_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The launcher's old record of origins moved to the builder: each mod adopted (`gamebanana_adopt`, which downloads its
/// file and checks the mod is that file's), then the record removed. Only while GameBanana is on (the caller says so).
/// In the background, as the downloads take time. A record the builder refuses for good (`refused`: a repository's mod;
/// `not_found`: no such mod or file; `hash_mismatch`: other files) is dropped with a line in the log, and its mod shows
/// as added from a file. Any other is kept and tried again at a later page load: `gamebanana_off`, `content_changed`,
/// offline, GameBanana down, an older builder; and a file over [`super::view::LARGE_DOWNLOAD`], which is not downloaded
/// in the background (it waits, logged: the player's own install or update of it records its origin). A pass that
/// keeps records waits [`OLD_ORIGINS_RETRY`] before the next, then twice as long each time.
pub(super) fn migrate_old_origins(root: &Path) {
    // (a pass that ended: when, and the passes in a row that kept records)
    type Ended = Option<(std::time::Instant, u32)>;
    // (the homes whose pass is under way (none), or ended)
    static PASSES: Mutex<Vec<(PathBuf, Ended)>> = Mutex::new(Vec::new());
    if !root.join(OLD_ORIGINS).exists() {
        return;
    }
    let kept_before = {
        let mut passes = PASSES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, ended)) = passes.iter_mut().find(|(home, _)| home == root) {
            let Some((at, kept)) = *ended else { return };
            let wait = OLD_ORIGINS_RETRY
                .saturating_mul(1 << kept.saturating_sub(1).min(6))
                .min(OLD_ORIGINS_RETRY_MAX);
            if at.elapsed() < wait {
                return;
            }
            *ended = None;
            kept
        } else {
            passes.push((root.to_owned(), None));
            0
        }
    };
    let root = root.to_owned();
    std::thread::spawn(move || {
        let all = adopt_old_origins(&root).unwrap_or_else(|error| {
            eprintln!("could not move the mods' origins to the builder: {error:#}");
            false
        });
        let mut passes = PASSES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, ended)) = passes.iter_mut().find(|(home, _)| *home == root) {
            let kept = if all {
                0
            } else {
                kept_before.saturating_add(1)
            };
            *ended = Some((std::time::Instant::now(), kept));
        }
    });
}

/// [`migrate_old_origins`]' work: every record of `mod-origins.json` (format 1: by profile folder, then by mod id,
/// `{gamebanana, fileId, ...}`) adopted by its profile's builder. The record is read again before it is written, and
/// only what this pass settled is taken out of it (another launcher may have changed it meanwhile). Whether every
/// record was settled.
pub(super) fn adopt_old_origins(root: &Path) -> Result<bool> {
    let file = root.join(OLD_ORIGINS);
    let store = crate::home::read_json(&file)?;
    ensure!(
        store["format"] == 1,
        "the old record of the mods' origins is of another format"
    );
    let profiles = crate::home::data_dir(root)?.join("profiles");
    // (the records settled, as they were read: adopted, or dropped for good)
    let mut settled: Vec<(String, String, Value)> = Vec::new();
    let mut all = true;
    for (key, mods) in store["profiles"].as_object().into_iter().flatten() {
        // (a profile's folder name, or `<profile>/modpacks/<pack>`)
        let profile = profiles.join(key);
        if key.split('/').any(|part| part == ".." || part.is_empty()) || !profile.is_dir() {
            eprintln!("dropped the GameBanana origins of {key}: no such profile");
            for (id, record) in mods.as_object().into_iter().flatten() {
                settled.push((key.clone(), id.clone(), record.clone()));
            }
            continue;
        }
        let ask = |words: &[&str]| {
            super::query(crate::game::mod_command_in(root, &profile)?, words).map(|(doc, _)| doc)
        };
        // (GameBanana on, with a builder that has it: else every record waits)
        let on = crate::game::mod_builder_can_in(root, &profile, CAPABILITY).unwrap_or(false)
            && ask(&["gamebanana", "status"]).is_ok_and(|doc| doc["on"] == true);
        if !on {
            all = false;
            continue;
        }
        // (each GameBanana mod's page read once a pass: its files' sizes, the archived ones too)
        let mut pages: BTreeMap<u64, Option<Value>> = BTreeMap::new();
        for (id, record) in mods.as_object().into_iter().flatten() {
            let (Some(gamebanana), Some(file_id)) = (
                record["gamebanana"].as_u64(),
                record["fileId"].as_u64().filter(|f| *f > 0),
            ) else {
                eprintln!("dropped the GameBanana origin of {id} in {key}: no file recorded");
                settled.push((key.clone(), id.clone(), record.clone()));
                continue;
            };
            let page = pages
                .entry(gamebanana)
                .or_insert_with(|| ask(&["gamebanana", "details", &gamebanana.to_string()]).ok());
            // (its page not read: kept; its file not on it: adopt answers whether it is gone, with no download;
            // listed with no size, or a large one: kept, never downloaded in the background)
            let Some(page) = page else {
                eprintln!(
                    "kept the GameBanana origin of {id} in {key}: its GameBanana page could not be read"
                );
                all = false;
                continue;
            };
            let listed = page["files"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|f| f["file"].as_u64() == Some(file_id));
            if let Some(listed) = listed {
                let size = listed["size"].as_u64().unwrap_or(0);
                if size == 0 || size > super::view::LARGE_DOWNLOAD {
                    let size = if size == 0 {
                        "not listed".to_owned()
                    } else {
                        format!("{size} bytes")
                    };
                    eprintln!(
                        "kept the GameBanana origin of {id} in {key}: its file's size is {size}, not downloaded in the background"
                    );
                    all = false;
                    continue;
                }
            }
            let adopted = builder::word(id).and_then(|id| {
                let never = std::sync::atomic::AtomicBool::new(false);
                builder::serve_with(
                    crate::game::mod_command_in(root, &profile)?,
                    "gamebanana_adopt",
                    &json!({"id": id, "mod": gamebanana, "file": file_id}),
                    builder::SERVE_IDLE,
                    builder::Stop {
                        cancel: &never,
                        download: true,
                    },
                    &mut |_, _| {},
                )
            });
            match adopted {
                Ok(_) => settled.push((key.clone(), id.clone(), record.clone())),
                Err(error) => match super::refusal(&error) {
                    // (for good: a repository's mod, no such mod or file, other files)
                    Some("refused" | "not_found" | "hash_mismatch") => {
                        eprintln!("dropped the GameBanana origin of {id} in {key}: {error:#}");
                        settled.push((key.clone(), id.clone(), record.clone()));
                    }
                    // (`gamebanana_off`: switched off meanwhile; `content_changed`: the mod changed while its file
                    // downloaded; offline, GameBanana down, the profile busy, a builder that failed: tried again)
                    _ => {
                        eprintln!(
                            "kept the GameBanana origin of {id} in {key} for later: {error:#}"
                        );
                        all = false;
                    }
                },
            }
        }
    }
    // (read again: only what this pass settled is taken out)
    let mut now = match crate::home::read_json(&file) {
        Ok(now) if now["format"] == 1 => now,
        _ => return Ok(all),
    };
    if let Some(profiles) = now["profiles"].as_object_mut() {
        for (key, id, record) in &settled {
            // (only the very record this pass read: one written again meanwhile, by another launcher, stays)
            if let Some(mods) = profiles.get_mut(key).and_then(Value::as_object_mut)
                && mods.get(id) == Some(record)
            {
                mods.remove(id);
            }
        }
        profiles.retain(|_, mods| mods.as_object().is_some_and(|m| !m.is_empty()));
    }
    if now["profiles"]
        .as_object()
        .is_none_or(serde_json::Map::is_empty)
    {
        crate::fsx::remove_file_if_present(&file)?;
    } else {
        crate::home::write_json(&file, &now)?;
    }
    Ok(all)
}

// The builder call under way: its progress, done of total (no total: none, or not known).
static PROGRESS_DONE: AtomicU64 = AtomicU64::new(0);
static PROGRESS_TOTAL: AtomicU64 = AtomicU64::new(0);

/// A builder call being followed: its total is taken away when it ends, however it ends.
struct Progress;

impl Progress {
    fn start() -> Self {
        PROGRESS_DONE.store(0, Ordering::Relaxed);
        PROGRESS_TOTAL.store(0, Ordering::Relaxed);
        Self
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        PROGRESS_TOTAL.store(0, Ordering::Relaxed);
    }
}

fn note_progress(done: u64, total: u64) {
    PROGRESS_DONE.store(done, Ordering::Relaxed);
    PROGRESS_TOTAL.store(total, Ordering::Relaxed);
}

/// How far the download has come, 0 to 1, or -1 when none is under way or its size is not known.
pub(super) fn download_fraction() -> f32 {
    let total = PROGRESS_TOTAL.load(Ordering::Relaxed);
    if total == 0 {
        return -1.0;
    }
    (PROGRESS_DONE.load(Ordering::Relaxed) as f64 / total as f64).min(1.0) as f32
}

/// A native repository's icon is already downloaded to the builder's cache.
pub(super) fn cached_icon(path: &Path) -> Option<Pixels> {
    let media = path.parent()?;
    if !path.is_absolute()
        || media.file_name()? != "media"
        || media.parent()?.file_name()? != "mods"
    {
        return None;
    }
    read_picture(path)
}

/// A picture of the cache's, small enough for a row (none: missing, too large, or not a picture).
pub(super) fn read_picture(path: &Path) -> Option<Pixels> {
    const LIMIT: u64 = 4 << 20;
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    preview::decode(&bytes, (128, 128))
}

/// Where the picture of GameBanana mod `gamebanana` is kept for its installed mods, so they show it offline.
fn picture_path(root: &Path, gamebanana: u64) -> Result<PathBuf> {
    let settings = crate::home::settings(root)?;
    Ok(crate::home::work(root, &settings)
        .join("gamebanana")
        .join(format!("{gamebanana}.png")))
}

/// The picture kept for a GameBanana mod, if the cache has it.
pub(super) fn picture(root: &Path, gamebanana: u64) -> Option<Pixels> {
    read_picture(&picture_path(root, gamebanana).ok()?)
}

fn save_picture(root: &Path, gamebanana: u64, pixels: &Pixels) -> Result<()> {
    use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};
    let path = picture_path(root, gamebanana)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::fsx::atomic_write(&path, None, false, |file| {
        PngEncoder::new(std::io::BufWriter::new(file)).write_image(
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            ExtendedColorType::Rgba8,
        )?;
        Ok(())
    })
}

/// A GameBanana mod's picture kept for its installed mods: the list's, else fetched at the address the builder gave
/// (none: they show their initials).
fn keep_picture(root: &Path, gamebanana: u64, picture: Option<&Pixels>, preview: Option<&Url>) {
    let fetched;
    let picture = match picture {
        Some(picture) => picture,
        None => {
            let Some(pixels) = preview.and_then(preview::picture) else {
                return;
            };
            fetched = pixels;
            &fetched
        }
    };
    if let Err(error) = save_picture(root, gamebanana, picture) {
        eprintln!("could not keep a GameBanana picture: {error:#}");
    }
}

#[derive(Default)]
pub(super) struct Listing {
    mods: Vec<Entry>,
    has_next: bool,
}

struct Entry {
    id: u64,
    name: String,
    author: String,
    version: String,
    install: OnlineInstall,
    preview: Option<Url>,
}

/// A mod's page: its words, its pictures and its current files, and which of the profile's mods came from it.
#[derive(Clone)]
pub(super) struct Details {
    name: String,
    author: String,
    version: String,
    category: String,
    description: String,
    licence: String,
    pictures: Vec<Url>,
    files: Vec<Download>,
}

impl Details {
    pub(super) fn author(&self) -> &str {
        &self.author
    }

    pub(super) fn description(&self) -> &str {
        &self.description
    }
}

struct Selection {
    index: usize,
    id: u64,
    profile: Option<Details>,
}

impl Entry {
    /// What its Install button does, from its page's files.
    fn set_files(&mut self, profile: &Details) {
        self.install = install_choice(&profile.files);
    }
}

/// A file of a GameBanana mod.
#[derive(Clone, Debug, PartialEq)]
struct Download {
    /// GameBanana's number of it.
    id: u64,
    name: String,
    /// Bytes, 0 when GameBanana does not say.
    size: u64,
    description: Option<String>,
    version: Option<String>,
    /// A ZIP, RAR, 7z or `.lsmod`: a kind a mod is shared as (the builder reads what it holds once it is downloaded).
    installable: bool,
}

fn install_choice(files: &[Download]) -> OnlineInstall {
    match files {
        [] => OnlineInstall::None,
        [one] if one.installable => OnlineInstall::Single,
        [_] => OnlineInstall::Unsupported,
        _ => OnlineInstall::Multiple,
    }
}

fn file_rows(files: &[Download], filter: &str) -> Vec<OnlineFileRow> {
    let filter = filter.trim().to_lowercase();
    files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let title = words::clean(&file.name);
            let description = file
                .description
                .as_deref()
                .map_or_else(String::new, words::clean);
            let version = file
                .version
                .as_deref()
                .map_or_else(String::new, words::clean);
            if ![&title, &description, &version]
                .iter()
                .any(|value| value.to_lowercase().contains(&filter))
            {
                return None;
            }
            let size = if file.size == 0 {
                String::new()
            } else {
                crate::storage::format_size(file.size)
            };
            // (the short facts first, its note last: the line elides from the end)
            let detail = [&version, &size, &description]
                .into_iter()
                .filter(|part| !part.is_empty())
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" · ");
            Some(OnlineFileRow {
                title: title.into(),
                detail: detail.into(),
                supported: file.installable,
                index: index as i32,
            })
        })
        .collect()
}

/// A GameBanana file to install once its confirm is answered: which, from which mod, and whether it updates mods.
pub(super) struct Fetch {
    file: Download,
    /// The GameBanana mod, its name, and its picture (the list's, or the address of one).
    mod_id: u64,
    name: String,
    picture: Option<Pixels>,
    preview: Option<Url>,
    /// The profile's mod (its id) this file updates, which its plan must replace: none for an install.
    updating: Option<String>,
}

/// The ids of a plan's rows that replace one of the profile's mods: what its confirm may replace, and nothing else.
pub(super) fn replaced_ids(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter(|row| row["replaces"] == true)
        .map(|row| field(row, "id").to_owned())
        .collect()
}

/// What a reviewed GameBanana install runs once confirmed: `gamebanana_install` of this file, over the profile's mods
/// of the same ids when the plan said it replaces them.
pub(super) struct Install {
    mod_id: u64,
    file: u64,
    /// The profile's mods its plan said it replaces: only these may be (the builder refuses any other).
    replace: Vec<String>,
    picture: Option<Pixels>,
    preview: Option<Url>,
}

/// Whether an install asks first, its size shown, before anything is downloaded: over
/// [`super::view::LARGE_DOWNLOAD`], or of no listed size (planned all the same: the builder keeps a plan's download
/// only by its listed size, so such a file is downloaded again by its install).
fn asks_first(size: u64) -> bool {
    size == 0 || size > super::view::LARGE_DOWNLOAD
}

// Every catalog mod's page fetched this session (choosing one again shows it at once), and the ones being fetched.
// (kept away from the screen's lock: a fetch ends while a job may hold it)
static PROFILES: Mutex<Vec<(u64, Details)>> = Mutex::new(Vec::new());
static FETCHING: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
/// Pages whose fetch failed this session: not fetched again on their own (after every job, say), only when the
/// player chooses the mod again ([`retry_profile`]).
static FAILED: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
/// Pages kept at most: past it the oldest choices are fetched again.
const PROFILES_KEPT: usize = 200;

/// Whether this session has read the page of GameBanana mod `id` already.
pub(super) fn profile_known(id: u64) -> bool {
    known(id).is_some()
}

fn known(id: u64) -> Option<Details> {
    PROFILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(kept, _)| *kept == id)
        .map(|(_, profile)| profile.clone())
}

fn remember(id: u64, profile: Details) {
    let mut kept = PROFILES.lock().unwrap_or_else(|e| e.into_inner());
    // (oldest first: a page read again moves to the end)
    kept.retain(|(old, _)| *old != id);
    if kept.len() >= PROFILES_KEPT {
        kept.remove(0);
    }
    kept.push((id, profile));
}

/// The player chose mod `id` again: a fetch that failed before may be tried again.
pub(super) fn retry_profile(id: u64) {
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
}

/// Whether a fetch of this page may start: none is under way already, and none failed since the player last chose
/// the mod.
pub(super) fn claim_profile(id: u64) -> bool {
    if FAILED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&id)
    {
        return false;
    }
    FETCHING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id)
}

/// A catalog mod's page from the builder, kept for [`Screen::sync_online_profile`] (claimed first with
/// [`claim_profile`]).
pub(super) fn fetch_profile(asker: Asker<'_>, id: u64) -> Result<()> {
    let fetched = gamebanana::details(asker, id);
    FETCHING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    match fetched {
        Ok(profile) => {
            remember(id, profile);
            Ok(())
        }
        Err(error) => {
            FAILED.lock().unwrap_or_else(|e| e.into_inner()).insert(id);
            Err(error)
        }
    }
}

/// The results page after `page` of a search, read away from the screen's lock.
pub(super) fn fetch_page(asker: Asker<'_>, query: &Query, page: u32) -> Result<Listing> {
    gamebanana::browse(asker, query, page)
}

/// What `gamebanana updates` said of a profile's mods from GameBanana, by profile folder: each listed mod's update
/// (none listed: up to date). The builder's rule decides what an update is: a later upload of the same file, or, the
/// file gone, the one file the mod still offers (a mod's other files are variants, never updates).
static UPDATES: Mutex<Vec<(PathBuf, BTreeMap<String, gamebanana::Update>)>> =
    Mutex::new(Vec::new());
/// The profiles whose updates are being read, or failed to be read since the player last chose a mod.
static UPDATES_ASKED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn known_updates(profile: &Path) -> Option<BTreeMap<String, gamebanana::Update>> {
    UPDATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(kept, _)| kept == profile)
        .map(|(_, updates)| updates.clone())
}

fn remember_updates(profile: &Path, updates: BTreeMap<String, gamebanana::Update>) {
    let mut kept = UPDATES.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|(old, _)| old != profile);
    kept.push((profile.to_owned(), updates));
}

/// Each profile's count of [`forget_updates`]: a read of its updates that started before the last one is stale.
static UPDATES_GENERATION: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

fn updates_generation(profile: &Path) -> u64 {
    UPDATES_GENERATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(kept, _)| kept == profile)
        .map_or(0, |(_, generation)| *generation)
}

/// `updates` kept for `profile` when no [`forget_updates`] came since their read started (at `generation`): a read
/// under way while an install changed the profile says what it was before.
fn remember_updates_read(
    profile: &Path,
    generation: u64,
    updates: BTreeMap<String, gamebanana::Update>,
) {
    let generations = UPDATES_GENERATION.lock().unwrap_or_else(|e| e.into_inner());
    let now = generations
        .iter()
        .find(|(kept, _)| kept == profile)
        .map_or(0, |(_, generation)| *generation);
    if now == generation {
        remember_updates(profile, updates);
    }
}

/// A profile's mods changed from GameBanana (installed, updated): its updates are read again, and a read under way
/// is dropped.
fn forget_updates(profile: &Path) {
    {
        let mut generations = UPDATES_GENERATION.lock().unwrap_or_else(|e| e.into_inner());
        match generations.iter_mut().find(|(kept, _)| kept == profile) {
            Some((_, generation)) => *generation += 1,
            None => generations.push((profile.to_owned(), 1)),
        }
    }
    UPDATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(old, _)| old != profile);
}

/// The player chose a mod: a read of the updates that failed may be tried again.
pub(super) fn retry_updates() {
    UPDATES_ASKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// A profile's updates read by the builder (claimed with [`Screen::updates_to_check`]), kept for the page.
pub(super) fn fetch_updates(asker: Asker<'_>, profile: &Path) -> Result<()> {
    let generation = updates_generation(profile);
    // (a failed read is tried again once the player chooses a mod: [`retry_updates`])
    let updates = gamebanana::updates(asker)?;
    remember_updates_read(profile, generation, updates);
    UPDATES_ASKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(profile);
    Ok(())
}

/// Whether GameBanana is on for this PC, as the builder last said, by launcher home (none: not asked yet this run).
/// The builder keeps it per PC, whichever version asks.
static ON: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

fn known_on(root: &Path) -> Option<bool> {
    ON.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(home, _)| home == root)
        .map(|(_, on)| *on)
}

fn note_on(root: &Path, on: bool) {
    let mut known = ON.lock().unwrap_or_else(|e| e.into_inner());
    known.retain(|(home, _)| home != root);
    known.push((root.to_owned(), on));
}

/// Whether GameBanana is on, asked of the builder once a run. A choice the launcher kept itself before
/// (`gameBananaEnabled` in its settings) is given to the builder first, once, and dropped.
fn gamebanana_on(asker: Asker<'_>) -> Result<bool> {
    if let Some(on) = known_on(asker.root) {
        return Ok(on);
    }
    let settings = crate::home::settings(asker.root)?;
    let kept = settings.get("gameBananaEnabled").map(|v| v == true);
    let on = gamebanana::switch(asker, kept.filter(|on| *on))?;
    if kept.is_some() {
        crate::home::patch_settings(asker.root, &json!({"gameBananaEnabled": null}))?;
    }
    note_on(asker.root, on);
    Ok(on)
}

/// GameBanana turned on or off for the PC.
fn set_gamebanana(asker: Asker<'_>, on: bool) -> Result<bool> {
    let on = gamebanana::switch(asker, Some(on))?;
    note_on(asker.root, on);
    // (a choice the launcher kept before is the builder's now)
    let _ = crate::home::patch_settings(asker.root, &json!({"gameBananaEnabled": null}));
    Ok(on)
}

pub(super) struct Browser {
    query: Query,
    page: u32,
    listing: Option<Listing>,
    selection: Option<Selection>,
    filter: String,
    listing_previews: preview::Batch,
}

impl Browser {
    fn new() -> Self {
        Self {
            query: Query::default(),
            page: 1,
            listing: None,
            selection: None,
            filter: String::new(),
            listing_previews: preview::Batch::new([]),
        }
    }

    fn load(&mut self, asker: Asker<'_>, query: Query) -> Result<()> {
        let listing = gamebanana::browse(asker, &query, 1)?;
        self.listing_previews =
            preview::Batch::new(listing.mods.iter().map(|entry| entry.preview.clone()));
        self.listing = Some(listing);
        self.query = query;
        self.page = 1;
        self.clear_selection();
        Ok(())
    }

    /// A next page of results, added below the ones shown (the list scrolls on rather than paging).
    fn append(&mut self, page: u32, more: Listing) {
        self.listing_previews = self
            .listing_previews
            .extended(more.mods.iter().map(|entry| entry.preview.clone()));
        let listing = self.listing.get_or_insert_with(Listing::default);
        listing.mods.extend(more.mods);
        listing.has_next = more.has_next;
        self.page = page;
    }

    fn entry(&self, index: usize) -> Result<&Entry> {
        self.listing
            .as_ref()
            .and_then(|listing| listing.mods.get(index))
            .context("Choose a mod from the catalog first.")
    }

    /// The mod at `index` chosen, with its page read again: its files can change after the catalog loads.
    fn refresh_selected(&mut self, asker: Asker<'_>, index: usize) -> Result<()> {
        let entry = self
            .listing
            .as_mut()
            .and_then(|listing| listing.mods.get_mut(index))
            .context("Choose a mod from the catalog first.")?;
        let id = entry.id;
        let profile = gamebanana::details(asker, id)?;
        remember(id, profile.clone());
        entry.set_files(&profile);
        if self
            .selection
            .as_ref()
            .is_none_or(|selection| selection.index != index)
        {
            self.filter.clear();
        }
        self.selection = Some(Selection {
            index,
            id,
            profile: Some(profile),
        });
        Ok(())
    }

    fn clear_selection(&mut self) {
        self.selection = None;
        self.filter.clear();
    }

    fn profile(&self) -> Option<&Details> {
        self.selection.as_ref()?.profile.as_ref()
    }

    /// `file`, one of the chosen mod's, to install: with the mod's name and its picture when the list has it.
    fn fetch_of(&self, file: Download) -> Option<Fetch> {
        let selection = self.selection.as_ref()?;
        let entry = self.entry(selection.index).ok()?;
        let profile = selection.profile.as_ref()?;
        Some(Fetch {
            file,
            mod_id: entry.id,
            name: if profile.name.is_empty() {
                entry.name.clone()
            } else {
                profile.name.clone()
            },
            picture: self.listing_previews.decoded(selection.index),
            preview: entry
                .preview
                .clone()
                .or_else(|| profile.pictures.first().cloned()),
            updating: None,
        })
    }
}

impl Screen {
    /// Who asks the builder for this page: the home, and the profile and builder it shows.
    pub(super) fn asker<'a>(&'a self, root: &'a Path) -> Asker<'a> {
        Asker {
            root,
            identity: self.identity.as_ref(),
        }
    }

    /// Whether the builder has GameBanana (its `info`'s capabilities), and whether it is on for this PC. Neither when
    /// the builder cannot say: Add mods then shows the repositories alone.
    pub(super) fn read_gamebanana(&mut self, root: &Path) {
        self.gamebanana_available = crate::game::mod_builder_can(root, CAPABILITY).unwrap_or(false);
        // (asked again at each page load: it may have been switched from the command line or another launcher home)
        ON.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(home, _)| home != root);
        self.gamebanana_enabled = self.gamebanana_available
            && gamebanana_on(self.asker(root)).unwrap_or_else(|error| {
                eprintln!("could not ask whether GameBanana is on: {error:#}");
                false
            });
        if !self.gamebanana_enabled && self.catalog_source == CatalogSource::GameBanana {
            self.catalog_source = CatalogSource::All;
        }
        if self.gamebanana_enabled {
            migrate_old_origins(root);
        }
    }

    /// GameBanana turned on or off for the PC (Manage repositories' checkbox, the first visit's choice).
    pub(super) fn switch_gamebanana(&mut self, root: &Path, on: bool) -> Result<()> {
        ensure!(
            self.gamebanana_available,
            "{}",
            self.words.t("GameBanana needs a newer Longshot.")
        );
        self.gamebanana_enabled = set_gamebanana(self.asker(root), on)?;
        if self.gamebanana_enabled {
            // (updates read while it was off, if any, are read again)
            if let Some((profile, _)) = &self.identity {
                forget_updates(profile);
            }
            migrate_old_origins(root);
        } else {
            self.online = None;
        }
        Ok(())
    }

    /// GameBanana's results are a search's, so the sort picker offers a search's orders.
    pub(super) fn sort_searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// The sort picker's option `index` chosen: GameBanana's results read again in that order. The repositories'
    /// mods, their pages and the selection stay as they are.
    pub(super) fn sort_online(&mut self, root: &Path, index: usize) -> Result<()> {
        ensure!(self.section == Section::Discover, "Open Add mods first.");
        self.sort = *Sort::options(self.sort_searching())
            .get(index)
            .context("Choose an order first.")?;
        self.load_online(root);
        Ok(())
    }

    pub(super) fn load_online(&mut self, root: &Path) {
        self.online_error.clear();
        self.online = None;
        if self.gamebanana_enabled
            && !self.basic
            && !matches!(self.catalog_source, CatalogSource::Repository(_))
        {
            let mut browser = Browser::new();
            self.sort = self.sort.fitted(self.sort_searching());
            let query = Query {
                text: self.query.trim().chars().take(150).collect(),
                sort: self.sort,
            };
            if let Err(error) = browser.load(self.asker(root), query) {
                // (switched off behind the page: shown off, not as a failure)
                if self.gamebanana_off_seen(&error) {
                    return;
                }
                self.online_error = self.say(&error);
            }
            self.online = Some(browser);
        }
    }

    pub(super) fn online_action(&mut self, root: &Path, action: &str, entry: &str) -> Result<()> {
        let needs_tools = self
            .words
            .t("Choose a Longshot version with mod tools to install and uninstall downloads here.");
        ensure!(!self.basic, "{needs_tools}");
        // (the catalog's Update: the file the builder lists as the update of the profile's mod, never the file picker)
        if action == "online-install" {
            let index: usize = entry.parse()?;
            let update = self
                .online
                .as_ref()
                .and_then(|browser| browser.entry(index).ok())
                .and_then(|entry| self.catalog_update(entry.id));
            if let Some((origin, file)) = update {
                let asker = Asker {
                    root,
                    identity: self.identity.as_ref(),
                };
                let browser = self
                    .online
                    .as_mut()
                    .context("Enable GameBanana in Manage repositories first.")?;
                browser.refresh_selected(asker, index)?;
                let mut fetch = browser
                    .fetch_of(file)
                    .context("Choose a mod from the catalog first.")?;
                fetch.updating = Some(origin.id);
                return self.fetch_or_ask(root, fetch);
            }
        }
        let asker = Asker {
            root,
            identity: self.identity.as_ref(),
        };
        let browser = self
            .online
            .as_mut()
            .context("Enable GameBanana in Manage repositories first.")?;
        match action {
            "online-install" | "online-download" => {
                let index: usize = entry.parse()?;
                let file = if action == "online-install" {
                    // The file list can change after the catalog loads. Open the picker if it does.
                    browser.refresh_selected(asker, index)?;
                    match browser.profile().map(|detail| detail.files.as_slice()) {
                        Some([file]) if file.installable => file,
                        _ => return Ok(()),
                    }
                } else {
                    browser
                        .profile()
                        .and_then(|detail| detail.files.get(index))
                        .context("Choose a file from this mod first.")?
                }
                .clone();
                // (a file chosen in the list is that file: an update only when it is the one the builder lists as the
                // update of the profile's mod from it; another is a variant, which its plan says it replaces or not)
                let mod_id = browser.selection.as_ref().map(|selection| selection.id);
                let mut fetch = browser
                    .fetch_of(file)
                    .context("Choose a mod from the catalog first.")?;
                fetch.updating = mod_id
                    .and_then(|id| self.catalog_update(id))
                    .filter(|(_, update)| update.id == fetch.file.id)
                    .map(|(origin, _)| origin.id);
                self.fetch_or_ask(root, fetch)
            }
            _ => bail!("Unknown mod catalog action."),
        }
    }

    /// An installed mod's GameBanana mod read again, and its newer file installed over it, reviewed as an install
    /// from Add mods is (its one newer file, else the newer one of the same name as the file it came from).
    pub(super) fn update_from_gamebanana(&mut self, root: &Path, row: &Value) -> Result<()> {
        let needs_tools = self
            .words
            .t("Choose a Longshot version with mod tools to install and uninstall downloads here.");
        ensure!(!self.basic, "{needs_tools}");
        ensure!(
            self.gamebanana_available && self.gamebanana_enabled,
            "{}",
            self.words
                .t("Enable GameBanana in Manage repositories first.")
        );
        let was = Origin::of(row).context("This mod did not come from GameBanana.")?;
        let profile = gamebanana::details(self.asker(root), was.gamebanana)?;
        remember(was.gamebanana, profile.clone());
        // (the builder's rule: a later upload of the same file, or the one file left when its own is gone)
        let generation = updates_generation(&self.updates_profile());
        let updates = gamebanana::updates(self.asker(root))?;
        remember_updates_read(&self.updates_profile(), generation, updates.clone());
        let file = match updates.get(&was.id) {
            Some(update) if !update.files.is_empty() => update.files[0].clone(),
            Some(update) if update.gone => {
                bail!(
                    self.words
                        .t("GameBanana no longer offers the file this mod came from.")
                )
            }
            _ => bail!(self.words.t("This mod is up to date.")),
        };
        let fetch = Fetch {
            file,
            mod_id: was.gamebanana,
            name: if profile.name.is_empty() {
                was.name.clone()
            } else {
                profile.name.clone()
            },
            picture: self.origin_pictures.get(&was.gamebanana).cloned(),
            preview: profile.pictures.first().cloned(),
            updating: Some(was.id.clone()),
        };
        self.fetch_or_ask(root, fetch)
    }

    /// A GameBanana file's install: its plan asked for at once, or, when it asks first ([`asks_first`]), a confirm
    /// that shows its size and downloads nothing until it is confirmed; the plan then ([`Self::fetch`]).
    fn fetch_or_ask(&mut self, root: &Path, fetch: Fetch) -> Result<()> {
        if !asks_first(fetch.file.size) {
            return self.fetch(root, fetch);
        }
        let w = &self.words;
        let warning = if fetch.file.size == 0 {
            w.t("GameBanana does not list this download's size. Confirm only if you have the space and the time for it.")
        } else {
            w.f(
                "This download is {0}. Confirm only if you have the space and the time for it.",
                &[&super::view::mod_size(fetch.file.size)],
            )
        };
        let name = fetch.name.clone();
        self.review = Some(Review {
            title: if fetch.updating.is_some() {
                w.f("Update {0}?", &[&name])
            } else {
                w.f("Install {0}?", &[&name])
            },
            subtitle: words::clean(&fetch.file.name),
            subject: name,
            parts: vec![Part::new(w.t("LARGE DOWNLOAD"), "text", vec![warning])],
            go: if fetch.updating.is_some() {
                w.t("Update")
            } else {
                w.t("Install")
            },
            fetch: Some(fetch),
            ..Default::default()
        });
        Ok(())
    }

    /// `gamebanana_install` of this page's profile over `mod serve`, its download followed and cancellable.
    fn serve_install(&mut self, root: &Path, args: &Value) -> Result<Value> {
        let _progress = Progress::start();
        let cancel = self.cancel.clone();
        self.step = if args["plan"] == true {
            "GameBanana download"
        } else {
            "GameBanana install"
        }
        .to_owned();
        builder::serve(
            root,
            "gamebanana_install",
            args,
            self.identity.as_ref(),
            builder::Stop {
                cancel: &cancel,
                // (a plan is a download, ended if it does not answer a Cancel; an install is let finish its step)
                download: args["plan"] == true,
            },
            &mut note_progress,
        )
    }

    /// A GameBanana file's plan (the builder downloads it and says what it holds), then reviewed as a file of the
    /// player's is: nothing is installed until it is confirmed.
    pub(super) fn fetch(&mut self, root: &Path, fetch: Fetch) -> Result<()> {
        let needs_tools = self
            .words
            .t("Choose a Longshot version with mod tools to install and uninstall downloads here.");
        ensure!(!self.basic, "{needs_tools}");
        let plan = self.serve_install(
            root,
            &json!({"mod": fetch.mod_id, "file": fetch.file.id, "plan": true}),
        )?;
        self.review_plan(&plan, fetch)
    }

    /// The review of `gamebanana_install`'s plan: what the file holds (each mod as `mod add --plan` or `import --plan`
    /// says it), what happens, what it asks for. The builder keeps the planned download for the install that follows,
    /// which its confirm runs ([`Self::install_gamebanana`]), accepting the code its warning showed.
    fn review_plan(&mut self, plan: &Value, fetch: Fetch) -> Result<()> {
        let w = self.words.clone();
        let rows = plan["mods"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .context("The builder found no mod in this file.")?;
        let replaces = rows.iter().any(|row| row["replaces"] == true);
        let code = rows.iter().any(|row| row["code"] == true);
        let file_name = words::clean(&fetch.file.name);
        // (an update goes over the mod it updates: a file whose mod comes under another id would be installed beside
        // it, which is no update; said, not installed)
        // (it must replace that very mod, by its id: one of the listing's other mods replaced instead, or none, is
        // no update of it)
        if let Some(updated) = &fetch.updating {
            let over = rows
                .iter()
                .any(|row| row["replaces"] == true && field(row, "id") == updated);
            if !over {
                let name = self
                    .installed_from(fetch.mod_id)
                    .into_iter()
                    .find(|(id, _)| id == updated)
                    .map_or_else(|| updated.clone(), |(_, name)| name);
                bail!(
                    "{}",
                    w.f(
                        "This update would be installed beside {0}, not over it: the new file names its mod differently. Remove {0} first, or install the file from Add mods to keep both.",
                        &[&name]
                    )
                );
            }
        }
        let updating =
            replaces && (fetch.updating.is_some() || !self.installed_from(fetch.mod_id).is_empty());
        let mut review = Review {
            subject: fetch.name.clone(),
            ..Default::default()
        };
        // (an update says from which version to which: the file's, as GameBanana lists them)
        let was = self
            .profile_mods
            .iter()
            .chain(&self.rows)
            .filter_map(Origin::of)
            .find(|o| o.gamebanana == fetch.mod_id)
            .map(|o| o.version)
            .unwrap_or_default();
        let now = fetch
            .file
            .version
            .as_deref()
            .map(words::clean)
            .unwrap_or_default();
        review.subtitle = if updating && !was.is_empty() && !now.is_empty() && was != now {
            words::clean(&format!(
                "{} → {}",
                shown_version(&was),
                shown_version(&now)
            ))
        } else {
            file_name.clone()
        };
        let mut happens = vec![w.t("Nothing is installed until you confirm.")];
        if code {
            happens.push(w.t("It changes the game's code: the next start builds it."));
        }
        let mut asks: Vec<String> = Vec::new();
        for row in rows {
            let mut permissions = builder::names(&row["permissions"]);
            if permissions.is_empty() && field(row, "kind") == "import" && row["code"] == true {
                permissions.push("exefs");
            }
            for p in permissions {
                let said = w.permission(p, &self.permissions);
                if !asks.contains(&said) {
                    asks.push(said);
                }
            }
        }
        if asks.is_empty() {
            happens.push(w.t("Asks for no permission."));
        }
        let what = w.f("{0}, a file from GameBanana.", &[&file_name]);
        let holds = if rows.len() > 1 {
            rows.iter()
                .map(|row| {
                    let id = field(row, "id");
                    let name = field(row, "name");
                    words::clean(&if name.is_empty() || name == id {
                        id.to_owned()
                    } else {
                        format!("{name}  ·  {id}")
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        review.parts = self.add_parts(what, holds, &happens, asks);
        // (an emulator mod's files the import does not take, said before it)
        let left: Vec<String> = rows
            .iter()
            .filter_map(|row| {
                let names = builder::names(&row["left_out"]);
                (!names.is_empty()).then(|| {
                    let names = names.join(", ");
                    words::clean(&if rows.len() == 1 {
                        names
                    } else {
                        format!("{}  ·  {names}", field(row, "id"))
                    })
                })
            })
            .collect();
        if !left.is_empty() {
            let at = 2.min(review.parts.len());
            review
                .parts
                .insert(at, Part::new(w.t("LEFT OUT"), "list", left));
        }
        // (what it replaces asked here, its code accepted with the confirm: never a replacement's, which asks again)
        self.apply_plan(&mut review, rows)?;
        (review.title, review.go) = match (replaces, updating) {
            (true, true) => (w.f("Update {0}?", &[&fetch.name]), w.t("Update")),
            (true, false) => (w.f("Replace {0}?", &[&fetch.name]), w.t("Replace it")),
            _ => (w.f("Install {0}?", &[&fetch.name]), w.t("Install")),
        };
        if fetch.file.size > 0 {
            review.parts.push(Part::new(
                w.t("SIZE"),
                "text",
                vec![super::view::mod_size(fetch.file.size)],
            ));
        }
        review.gamebanana = Some(Install {
            mod_id: fetch.mod_id,
            file: fetch.file.id,
            replace: replaced_ids(rows),
            picture: fetch.picture,
            preview: fetch.preview,
        });
        self.review = Some(review);
        Ok(())
    }

    /// `gamebanana_install`: the file downloaded and its mods installed by the builder, each keeping where it came from;
    /// the page read again.
    pub(super) fn install_gamebanana(&mut self, root: &Path, install: Install) -> Result<()> {
        let (profile, _) = self
            .identity
            .clone()
            .context("Choose a profile and game first.")?;
        // (a replacement writes over folders the game may have open)
        if !install.replace.is_empty() {
            players::ensure_paths_idle(&[&profile])?;
        }
        let mut args = json!({"mod": install.mod_id, "file": install.file});
        if !install.replace.is_empty() {
            args["replace"] = json!(install.replace);
        }
        let done = match self.serve_install(root, &args) {
            Ok(done) => done,
            Err(error) => {
                // (it may have written some of its mods before it stopped: the page shows what the profile has)
                if let Some((profile, _)) = &self.identity {
                    forget_updates(profile);
                }
                let section = match self.section {
                    Section::Discover => Section::Discover,
                    _ => Section::Installed,
                };
                if let Err(reload) = self.reload_keeping_selection(root, section) {
                    eprintln!("could not read the mods again after a failed install: {reload:#}");
                }
                return Err(error);
            }
        };
        let rows = done["mods"].as_array().cloned().unwrap_or_default();
        if rows.iter().any(|row| row["code"] == true) {
            self.code_changed = true;
        }
        if let Some((profile, _)) = &self.identity {
            forget_updates(profile);
        }
        keep_picture(
            root,
            install.mod_id,
            install.picture.as_ref(),
            install.preview.as_ref(),
        );
        if let Some(pixels) = picture(root, install.mod_id) {
            self.origin_pictures.insert(install.mod_id, pixels);
        }
        let section = match self.section {
            Section::Discover => Section::Discover,
            _ => Section::Installed,
        };
        self.reload_keeping_selection(root, section)?;
        if rows.iter().any(|row| row["grants_dropped"] == true) {
            let dropped = self.words.t(
                "What you allowed the installed one is not kept: the game asks again when you turn it on.",
            );
            if self.failed && !self.message.is_empty() {
                self.message.push('\n');
                self.message.push_str(&dropped);
            } else {
                self.message = dropped;
                self.failed = false;
            }
        }
        // (stopped part way: the mods written before stay, shown on the page; what stopped it is said, and the code of
        // those written is asked for when they are turned on, not accepted with this confirm)
        if let Some(failed) = done["failed"].as_object() {
            let id = failed.get("id").and_then(Value::as_str).unwrap_or_default();
            let text = failed
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("The mod command failed.");
            bail!(
                "{}",
                self.words.f(
                    "Installed {0} of this file's mods, then {1} could not be: {2}",
                    &[&rows.len().to_string(), id, text]
                )
            );
        }
        Ok(())
    }

    /// This profile's mods that came from GameBanana mod `gamebanana`: their ids and names.
    pub(super) fn installed_from(&self, gamebanana: u64) -> Vec<(String, String)> {
        let rows: &[Value] = if self.section == Section::Installed {
            &self.rows
        } else {
            &self.profile_mods
        };
        rows.iter()
            .filter(|row| Origin::of(row).is_some_and(|o| o.gamebanana == gamebanana))
            .map(|row| (field(row, "id").to_owned(), shown_name(row).to_owned()))
            .collect()
    }

    /// The file that updates a mod installed from GameBanana, when the builder's `gamebanana updates` lists one (its
    /// newest); known once the profile's updates were read, and none while GameBanana is off or not the builder's.
    fn builder_update(&self, origin: &Origin) -> Option<Download> {
        if !self.gamebanana_available || !self.gamebanana_enabled {
            return None;
        }
        let updates = known_updates(&self.updates_profile())?;
        updates.get(&origin.id)?.files.first().cloned()
    }

    /// What an installed mod's update is called: its file's version, else its GameBanana mod's, else the file's name
    /// (never empty, so an update with no version is offered all the same).
    pub(super) fn gamebanana_update(&self, origin: &Origin) -> Option<String> {
        let newest = self.builder_update(origin)?;
        Some(
            newest
                .version
                .as_deref()
                .map(words::clean)
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    known(origin.gamebanana)
                        .map(|page| page.version)
                        .filter(|v| !v.is_empty())
                })
                .unwrap_or_else(|| words::clean(&newest.name)),
        )
    }

    /// The update the builder lists for the profile's mods from GameBanana mod `gamebanana` (the first of them that has
    /// one): the file the catalog's Update installs.
    fn catalog_update(&self, gamebanana: u64) -> Option<(Origin, Download)> {
        self.profile_mods
            .iter()
            .filter_map(Origin::of)
            .filter(|origin| origin.gamebanana == gamebanana)
            .find_map(|origin| {
                let file = self.builder_update(&origin)?;
                Some((origin, file))
            })
    }

    /// Whether the selected installed mod's Update is GameBanana's (no repository's): its plan downloads the file.
    pub(super) fn updates_from_gamebanana(&self) -> bool {
        let row = self.selected();
        self.section == Section::Installed
            && !row["update"]["version"].is_string()
            && self.origin_of(row).is_some()
    }

    /// The profile the updates are kept for: the page's.
    fn updates_profile(&self) -> PathBuf {
        self.identity
            .as_ref()
            .map(|(profile, _)| profile.clone())
            .unwrap_or_default()
    }

    /// The profile whose updates are to be read, claimed: GameBanana on, mod tools, a mod of the profile from
    /// GameBanana, and not read (or being read, or failed) yet.
    pub(super) fn updates_to_check(&self) -> Option<PathBuf> {
        if !self.gamebanana_enabled || self.basic {
            return None;
        }
        if !self
            .profile_mods
            .iter()
            .chain(&self.rows)
            .any(|row| Origin::of(row).is_some())
        {
            return None;
        }
        let profile = self.updates_profile();
        if known_updates(&profile).is_some() {
            return None;
        }
        UPDATES_ASKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(profile.clone())
            .then_some(profile)
    }

    /// The page of the GameBanana mod an installed mod came from, when this session has read it.
    pub(super) fn gamebanana_page(&self, origin: &Origin) -> Option<Details> {
        known(origin.gamebanana)
    }

    /// The GameBanana mod the selected installed mod came from, to read again for its update (only while GameBanana is
    /// on, and once a session).
    pub(super) fn gamebanana_to_check(&self) -> Option<u64> {
        if !self.gamebanana_enabled || self.basic || self.section != Section::Installed {
            return None;
        }
        let id = self.origin_of(self.selected())?.gamebanana;
        (!profile_known(id)).then_some(id)
    }

    /// Chooses a catalog mod at once, without waiting on the builder. Gives back its id when its page is still to
    /// fetch: the caller fetches it away from the screen's lock ([`fetch_profile`]), then calls
    /// [`Screen::sync_online_profile`].
    pub(super) fn online_select_now(&mut self, index: usize) -> Option<u64> {
        let browser = self.online.as_mut()?;
        let id = browser.entry(index).ok()?.id;
        if browser
            .selection
            .as_ref()
            .is_some_and(|selection| selection.index == index && selection.profile.is_some())
        {
            return None;
        }
        if browser
            .selection
            .as_ref()
            .is_none_or(|selection| selection.index != index)
        {
            browser.filter.clear();
        }
        // (an earlier failure is not this choice's)
        self.online_error.clear();
        browser.selection = Some(Selection {
            index,
            id,
            profile: None,
        });
        self.sync_online_profile();
        let missing = self.online.as_ref().and_then(Browser::profile).is_none();
        missing.then_some(id)
    }

    /// The chosen catalog mod's page, once [`fetch_profile`] has it: shown, and its row's Install set from it.
    pub(super) fn sync_online_profile(&mut self) {
        let Some(browser) = self.online.as_mut() else {
            return;
        };
        let Some(selection) = browser
            .selection
            .as_mut()
            .filter(|selection| selection.profile.is_none())
        else {
            return;
        };
        let Some(profile) = known(selection.id) else {
            return;
        };
        if let Some(entry) = browser
            .listing
            .as_mut()
            .and_then(|listing| listing.mods.get_mut(selection.index))
            .filter(|entry| entry.id == selection.id)
        {
            entry.set_files(&profile);
        }
        selection.profile = Some(profile);
    }

    /// A page fetch that failed: said when its mod is still the one chosen (choosing it again tries again).
    /// A builder answer of `gamebanana_off` (GameBanana switched off, here or by another launcher): the page shows it
    /// off, as the builder says, and asks again whether it is on at its next read. Whether `error` was that.
    pub(super) fn gamebanana_off_seen(&mut self, error: &anyhow::Error) -> bool {
        if super::refusal(error) != Some("gamebanana_off") {
            return false;
        }
        ON.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.gamebanana_enabled = false;
        self.online = None;
        if self.catalog_source == CatalogSource::GameBanana {
            self.catalog_source = CatalogSource::All;
        }
        true
    }

    pub(super) fn online_profile_failed(&mut self, id: u64, error: &anyhow::Error) {
        if self.gamebanana_off_seen(error) {
            return;
        }
        let chosen = self
            .online
            .as_ref()
            .and_then(|browser| browser.selection.as_ref())
            .is_some_and(|selection| selection.id == id && selection.profile.is_none());
        if chosen {
            self.online_error = self.say(error);
        }
    }

    /// The search and page that come next in GameBanana's results, when there are more.
    pub(super) fn online_next_page(&self) -> Option<(Query, u32)> {
        let browser = self.online.as_ref()?;
        let more = browser.listing.as_ref()?.has_next;
        more.then(|| (browser.query.clone(), browser.page.saturating_add(1)))
    }

    /// A page read by [`fetch_page`]: added below the results it follows, or its failure said. Whether it failed.
    pub(super) fn online_page_read(
        &mut self,
        query: &Query,
        page: u32,
        read: Result<Listing>,
    ) -> bool {
        let Some(browser) = self
            .online
            .as_mut()
            .filter(|browser| browser.query == *query && browser.page.saturating_add(1) == page)
        else {
            // (another search took the list meanwhile)
            return false;
        };
        match read {
            Ok(more) => {
                browser.append(page, more);
                false
            }
            Err(error) => {
                if self.gamebanana_off_seen(&error) {
                    return false;
                }
                self.online_error = self.say(&error);
                true
            }
        }
    }

    pub(super) fn clear_online_selection(&mut self) {
        if let Some(browser) = &mut self.online {
            browser.clear_selection();
        }
    }

    pub(super) fn filter_online(&mut self, ui: &MainWindow, query: &str) {
        if let Some(browser) = &mut self.online {
            browser.filter = query.to_owned();
            Self::paint_online_files(&ui.global::<Mods>(), browser);
        }
    }

    fn paint_online_files(mods: &Mods<'_>, browser: &Browser) {
        let files = browser.profile().map_or(&[][..], |profile| &profile.files);
        mods.set_online_file_count(files.len() as i32);
        mods.set_online_files(ModelRc::from(file_rows(files, &browser.filter).as_slice()));
    }

    pub(super) fn paint_online(&self, ui: &MainWindow) {
        let mods = ui.global::<Mods>();
        mods.set_gamebanana_enabled(self.gamebanana_enabled);
        mods.set_gamebanana_available(self.gamebanana_available);
        let Some(browser) = &self.online else {
            mods.set_online_visible(false);
            mods.set_online_selected_index(-1);
            mods.set_online_loaded(false);
            mods.set_online_file_count(0);
            mods.set_online_files(ModelRc::default());
            mods.set_online_next(false);
            mods.set_online_rows(ModelRc::default());
            mods.set_online_preview_batch(0);
            mods.set_online_previews(ModelRc::default());
            return;
        };
        // (GameBanana's results carry no category: a category chosen for the repositories' mods hides them, rather
        // than showing them unfiltered under it)
        mods.set_online_visible(self.category == 0);
        mods.set_online_error(self.online_error.as_str().into());
        mods.set_online_selected_index(
            browser
                .selection
                .as_ref()
                .map_or(-1, |selection| selection.index as i32),
        );
        mods.set_online_loaded(browser.profile().is_some());
        mods.set_online_filter_text(browser.filter.as_str().into());
        Self::paint_online_files(&mods, browser);
        mods.set_online_next(
            browser
                .listing
                .as_ref()
                .is_some_and(|listing| listing.has_next),
        );
        browser.listing_previews.paint(ui);
        let rows = self.online_rows(browser);
        // Keep the focused card and its highlight when a page or its downloads finish loading.
        use slint::Model as _;
        if !mods.get_online_rows().iter().eq(rows.iter().cloned()) {
            mods.set_online_rows(ModelRc::from(rows.as_slice()));
        }
    }

    /// GameBanana's results as the list's rows: one installed in this profile says so, and offers its update.
    fn online_rows(&self, browser: &Browser) -> Vec<OnlineModRow> {
        browser
            .listing
            .iter()
            .flat_map(|listing| &listing.mods)
            .map(|entry| {
                // (written as the repositories' are: v1.2)
                let version = shown_version(&entry.version);
                // (installed in this profile: said, and its Install is an Update when GameBanana has a newer file)
                let installed = self
                    .profile_mods
                    .iter()
                    .filter_map(Origin::of)
                    .find(|origin| origin.gamebanana == entry.id);
                // (any of the profile's mods from it with an update: not only the first)
                let update = self
                    .catalog_update(entry.id)
                    .and_then(|(origin, _)| self.gamebanana_update(&origin))
                    .map_or_else(String::new, |v| shown_version(&v));
                OnlineModRow {
                    item: ModRow {
                        name: entry.name.as_str().into(),
                        initials: initials(&entry.name).into(),
                        tone: (entry.id % 5) as i32,
                        browser_url: page_url(entry.id).into(),
                        meta: ["GameBanana", entry.author.as_str(), version.as_str()]
                            .into_iter()
                            .filter(|text| !text.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ")
                            .into(),
                        badge: if entry.install == OnlineInstall::Unsupported {
                            self.words.t("Not supported").into()
                        } else if installed.is_some() && update.is_empty() {
                            self.words.t("Installed").into()
                        } else {
                            SharedString::default()
                        },
                        installed: installed.is_some(),
                        update: update.into(),
                        ..Default::default()
                    },
                    install: entry.install,
                }
            })
            .collect::<Vec<_>>()
    }

    pub(super) fn paint_online_selection(&self, ui: &MainWindow) {
        if self.section != Section::Discover {
            return;
        }
        let Some(browser) = &self.online else { return };
        let Some(selection) = &browser.selection else {
            return;
        };
        let Ok(entry) = browser.entry(selection.index) else {
            return;
        };
        let profile = selection.profile.as_ref();
        let mods = ui.global::<Mods>();
        mods.set_index(-1);
        mods.set_selected_name(profile.map_or(entry.name.as_str(), |p| &p.name).into());
        mods.set_selected_byline(
            byline(
                &self.words,
                profile
                    .map(|p| &p.author)
                    .filter(|author| !author.is_empty())
                    .map_or(entry.author.as_str(), String::as_str),
                profile.map_or(entry.version.as_str(), |p| &p.version),
                "",
            )
            .into(),
        );
        let tags = profile
            .map(|p| &p.category)
            .filter(|category| !category.is_empty())
            .map(|category| SharedString::from(category.as_str()))
            .into_iter()
            .collect::<Vec<_>>();
        mods.set_selected_tags(ModelRc::from(tags.as_slice()));
        let mut parts = Vec::new();
        if let Some(description) = profile
            .map(|p| &p.description)
            .filter(|text| !text.is_empty())
        {
            parts.push(Part::document(self.words.t("ABOUT"), description));
        }
        parts.push(Part::new(
            self.words.t("FROM"),
            "text",
            vec!["GameBanana".into()],
        ));
        if let Some(licence) = profile.map(|p| &p.licence).filter(|text| !text.is_empty()) {
            parts.push(Part::document(self.words.t("LICENCE"), licence));
        }
        mods.set_selected_parts(parts_model(&parts));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn download(id: u64, name: &str, size: u64, installable: bool) -> Download {
        Download {
            id,
            name: name.into(),
            size,
            description: None,
            version: None,
            installable,
        }
    }

    fn details(files: Vec<Download>) -> Details {
        Details {
            name: "L3 Sprint Toggle".into(),
            author: "Someone".into(),
            version: "1.1".into(),
            category: String::new(),
            description: String::new(),
            licence: String::new(),
            pictures: Vec::new(),
            files,
        }
    }

    #[test]
    fn an_install_button_follows_the_mods_current_files() {
        assert_eq!(install_choice(&[]), OnlineInstall::None);
        assert_eq!(
            install_choice(&[download(1, "a.zip", 1, true)]),
            OnlineInstall::Single
        );
        assert_eq!(
            install_choice(&[download(1, "a.tar", 1, false)]),
            OnlineInstall::Unsupported
        );
        assert_eq!(
            install_choice(&[download(1, "a.zip", 1, true), download(2, "b.rar", 1, true)]),
            OnlineInstall::Multiple
        );
        let edge = super::super::view::LARGE_DOWNLOAD;
        assert!(
            asks_first(edge + 1) && asks_first(8 << 30),
            "over 1 GiB asks first"
        );
        assert!(
            !asks_first(edge) && !asks_first(1),
            "up to 1 GiB starts at once"
        );
        assert!(asks_first(0), "a size not listed asks first");
    }

    #[test]
    fn filtering_files_keeps_the_chosen_downloads_original_index() {
        let files = [
            Download {
                description: Some("For Xbox".into()),
                ..download(3, "one.tar", 4096, false)
            },
            Download {
                description: Some("For PlayStation".into()),
                version: Some("1.1".into()),
                ..download(9, "two.zip", 2048, true)
            },
        ];
        let rows = file_rows(&files, "");
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].supported && rows[1].supported);
        let filtered = file_rows(&files, "playstation");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].detail, "1.1 · 2.0 KiB · For PlayStation");
        assert_eq!(files[filtered[0].index as usize].id, 9);
    }

    #[test]
    fn an_installed_mods_origin_is_the_builders() {
        let row = serde_json::json!({"id": "local/l3-sprint-toggle", "gamebanana":
            {"mod": 7, "file": 5, "file_name": "sprint.zip", "version": "1.0", "name": "L3 Sprint Toggle", "named": "L3"}});
        let origin = Origin::of(&row).unwrap();
        assert_eq!(
            origin,
            Origin {
                id: "local/l3-sprint-toggle".into(),
                gamebanana: 7,
                file: 5,
                file_name: "sprint.zip".into(),
                version: "1.0".into(),
                name: "L3 Sprint Toggle".into(),
            }
        );
        assert_eq!(origin.page(), "https://gamebanana.com/mods/7");
        assert!(Origin::of(&serde_json::json!({"id": "a/b", "gamebanana": null})).is_none());
        assert!(Origin::of(&serde_json::json!({"id": "a/b"})).is_none());
    }

    #[test]
    fn a_gamebanana_mod_installed_here_says_so_and_offers_the_builders_update() {
        let entry = Entry {
            id: 990_001,
            name: "L3 Sprint Toggle".into(),
            author: "Someone".into(),
            version: "1.0".into(),
            install: OnlineInstall::Single,
            preview: None,
        };
        let mut browser = Browser::new();
        browser.listing = Some(Listing {
            mods: vec![entry],
            has_next: false,
        });
        let mut screen = Screen {
            section: Section::Discover,
            gamebanana_available: true,
            gamebanana_enabled: true,
            ..Default::default()
        };
        // (no mod of the profile came from it: Install)
        let row = &screen.online_rows(&browser)[0];
        assert!(!row.item.installed && row.item.badge.is_empty());
        assert_eq!(row.item.browser_url, "https://gamebanana.com/mods/990001");
        screen.profile_mods = vec![serde_json::json!({"id": "local/l3-sprint-toggle",
            "gamebanana": {"mod": 990_001, "file": 5, "file_name": "sprint.zip", "version": "1.0", "name": "L3"}})];
        let row = &screen.online_rows(&browser)[0];
        assert!(row.item.installed && row.item.update.is_empty());
        assert_eq!(row.item.badge, "Installed");
        assert_eq!(row.item.meta, "GameBanana · Someone · v1.0");
        // (an update is what the builder's `gamebanana updates` lists, by its rule: the variants of mod 746156 are
        // siblings, never updates; a re-upload of the same file is one; the file gone with one file left is one)
        screen.profile_mods = vec![serde_json::json!({"id": "local/l3-sprint-toggle",
            "gamebanana": {"mod": 990_001, "file": 1_927_637, "file_name": "oot_manual_guarding_lb_35db6.zip",
            "version": "1.0", "name": "L3"}})];
        let files = |files: Vec<Download>| gamebanana::Update { files, gone: false };
        let rows = |screen: &Screen, updates: BTreeMap<String, gamebanana::Update>| {
            remember_updates(&screen.updates_profile(), updates);
            screen.online_rows(&browser)[0].item.update.to_string()
        };
        let variant = || download(1_927_644, "oot_manual_guarding_rb_9e969.zip", 1, true);
        // (a newer variant on its page, none listed by the builder: no update)
        remember(990_001, details(vec![variant()]));
        assert_eq!(rows(&screen, BTreeMap::new()), "");
        // (a re-upload of the same file: Update, to its version)
        let upload = Download {
            version: Some("1.1".into()),
            ..download(1_999_000, "oot_manual_guarding_lb_a1b2c.zip", 1, true)
        };
        let listed = |update| BTreeMap::from([("local/l3-sprint-toggle".to_owned(), update)]);
        assert_eq!(rows(&screen, listed(files(vec![upload.clone()]))), "v1.1");
        assert_eq!(screen.installed_from(990_001).len(), 1);
        // (no version on the file or the page: offered all the same, by the file's name)
        remember(
            990_001,
            Details {
                version: String::new(),
                ..details(vec![])
            },
        );
        let unnamed = Download {
            version: None,
            ..upload.clone()
        };
        assert_eq!(
            rows(&screen, listed(files(vec![unnamed]))),
            "oot_manual_guarding_lb_a1b2c.zip"
        );
        remember(990_001, details(vec![variant()]));
        // (the update of the listing's second mod from it, the first up to date)
        let mut two = screen.profile_mods.clone();
        two.insert(0, serde_json::json!({"id": "local/current",
            "gamebanana": {"mod": 990_001, "file": 1_927_639, "file_name": "oot_manual_guarding_rb_9e969.zip"}}));
        let first = std::mem::replace(&mut screen.profile_mods, two);
        assert_eq!(rows(&screen, listed(files(vec![upload.clone()]))), "v1.1");
        screen.profile_mods = first;
        // (GameBanana off: no update offered from what was read before)
        remember_updates(&screen.updates_profile(), listed(files(vec![upload])));
        screen.gamebanana_enabled = false;
        assert_eq!(screen.online_rows(&browser)[0].item.update, "");
        screen.gamebanana_enabled = true;
        // (its file gone, the one file left: Update, to the mod's version when that file has none)
        assert_eq!(
            rows(
                &screen,
                listed(gamebanana::Update {
                    files: vec![variant()],
                    gone: true
                })
            ),
            "v1.1"
        );
        // (gone with nothing left, or a file Longshot does not read: no update)
        assert_eq!(
            rows(
                &screen,
                listed(gamebanana::Update {
                    files: Vec::new(),
                    gone: true
                })
            ),
            ""
        );
        assert_eq!(
            rows(
                &screen,
                gamebanana::updates_of(&serde_json::json!([{"id": "local/l3-sprint-toggle",
                "files": [{"file": 9, "name": "b.tar", "installable": false}], "gone": false}]))
            ),
            ""
        );
        // (a mod whose page could not be read: none)
        assert_eq!(
            rows(
                &screen,
                gamebanana::updates_of(&serde_json::json!([{"id": "local/l3-sprint-toggle",
                "files": [], "error": "offline"}]))
            ),
            ""
        );
    }

    #[test]
    fn a_page_read_for_an_older_search_or_page_is_dropped() {
        let entry = |id| Entry {
            id,
            name: format!("Mod {id}"),
            author: String::new(),
            version: String::new(),
            install: OnlineInstall::Unknown,
            preview: None,
        };
        let page = |ids: &[u64]| Listing {
            mods: ids.iter().copied().map(entry).collect(),
            has_next: true,
        };
        let mut browser = Browser::new();
        browser.query = "sprint".into();
        browser.listing = Some(page(&[1, 2]));
        let mut screen = Screen {
            online: Some(browser),
            ..Default::default()
        };
        let ids = |screen: &Screen| -> Vec<u64> {
            let listing = screen.online.as_ref().unwrap().listing.as_ref().unwrap();
            listing.mods.iter().map(|e| e.id).collect()
        };
        let (sprint, other) = (Query::from("sprint"), Query::from("other"));
        let resorted = Query {
            sort: Sort::Newest,
            ..sprint.clone()
        };
        // (another search or sort took the list meanwhile, or the page is not the next one)
        assert!(!screen.online_page_read(&other, 2, Ok(page(&[9]))));
        assert!(!screen.online_page_read(&resorted, 2, Ok(page(&[9]))));
        assert!(!screen.online_page_read(&sprint, 3, Ok(page(&[9]))));
        assert!(!screen.online_page_read(&sprint, 1, Ok(page(&[9]))));
        assert_eq!(ids(&screen), [1, 2]);
        assert!(screen.online_error.is_empty());
        // (a stale failure is not said either)
        assert!(!screen.online_page_read(&other, 2, Err(anyhow::anyhow!("offline"))));
        assert!(screen.online_error.is_empty());
        // the next page of the same search is added below, and the one after it may follow
        assert!(!screen.online_page_read(&sprint, 2, Ok(page(&[3]))));
        assert_eq!(ids(&screen), [1, 2, 3]);
        assert_eq!(screen.online_next_page(), Some((sprint.clone(), 3)));
        // (the same page arriving twice is not added twice)
        assert!(!screen.online_page_read(&sprint, 2, Ok(page(&[3]))));
        assert_eq!(ids(&screen), [1, 2, 3]);
        assert!(screen.online_page_read(&sprint, 3, Err(anyhow::anyhow!("offline"))));
        assert!(!screen.online_error.is_empty());
    }

    #[test]
    fn catalog_downloads_require_the_builders_mod_tools() -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut screen = Screen {
            basic: true,
            online: Some(Browser::new()),
            ..Default::default()
        };
        let error = screen
            .online_action(home.path(), "online-download", "0")
            .unwrap_err();
        assert!(error.to_string().contains("install and uninstall"));
        Ok(())
    }

    /// A large GameBanana file asks first, its size shown, and asks nothing of the builder until confirmed (there is
    /// no builder here: a call would fail).
    #[test]
    fn a_large_download_asks_first_and_starts_nothing() -> Result<()> {
        let home = tempfile::tempdir()?;
        for (updating, go) in [(false, "Install"), (true, "Update")] {
            let mut screen = Screen::default();
            screen.fetch_or_ask(
                home.path(),
                Fetch {
                    file: download(1, "big.zip", 3 << 30, true),
                    mod_id: 7,
                    name: "Big".into(),
                    picture: None,
                    preview: None,
                    updating: updating.then(|| "me/big".to_owned()),
                },
            )?;
            let review = screen.review.take().context("Expected a confirm")?;
            assert!(review.fetch.is_some() && review.gamebanana.is_none());
            assert_eq!(review.go, go);
            assert!(
                review.parts[0].lines[0].contains("3.00 GB"),
                "{:?}",
                review.parts[0].lines
            );
        }
        assert_eq!(
            std::fs::read_dir(home.path())?.count(),
            0,
            "nothing was staged"
        );
        Ok(())
    }

    fn fetch(updating: Option<&str>) -> Fetch {
        Fetch {
            file: Download {
                version: Some("1.1".into()),
                ..download(6, "sprint.zip", 2048, true)
            },
            mod_id: 7,
            name: "L3 Sprint Toggle".into(),
            picture: None,
            preview: None,
            updating: updating.map(str::to_owned),
        }
    }

    /// An update whose file holds its mod under another id would be installed beside the one it updates: said, and
    /// nothing installed.
    #[test]
    fn an_update_whose_mod_comes_under_another_id_is_not_installed_beside_it() {
        let mut screen = Screen {
            rows: vec![
                serde_json::json!({"id": "local/l3-sprint-toggle", "manifest": {"name": "L3 Sprint"},
                "gamebanana": {"mod": 7, "file": 5, "file_name": "sprint.zip", "version": "1.0", "name": "L3"}}),
            ],
            ..Default::default()
        };
        let plan = serde_json::json!({"mods": [{"id": "local/sprint-v2", "replaces": false, "code": false,
            "kind": "import"}]});
        let error = screen
            .review_plan(&plan, fetch(Some("local/l3-sprint-toggle")))
            .unwrap_err();
        assert!(
            error.to_string().contains("installed beside L3 Sprint"),
            "{error}"
        );
        assert!(screen.review.is_none());
        // (another of the listing's mods replaced, not the one it updates: no update of it either)
        screen.rows.push(serde_json::json!({"id": "local/other", "manifest": {"name": "Other"},
            "gamebanana": {"mod": 7, "file": 4, "file_name": "other.zip", "version": "1.0", "name": "L3"}}));
        let plan = serde_json::json!({"mods": [{"id": "local/other", "replaces": true, "code": false,
            "kind": "import"}]});
        let error = screen
            .review_plan(&plan, fetch(Some("local/l3-sprint-toggle")))
            .unwrap_err();
        assert!(
            error.to_string().contains("installed beside L3 Sprint"),
            "{error}"
        );
        // (the mod it updates not found among the profile's: refused all the same, by its id)
        let error = screen
            .review_plan(&plan, fetch(Some("local/gone")))
            .unwrap_err();
        assert!(
            error.to_string().contains("installed beside local/gone"),
            "{error}"
        );
    }

    /// The builder's plan of a file is reviewed as the player's own file is: what it holds, what happens, its code's
    /// warning (accepted with the confirm), and the install it confirms.
    #[test]
    fn a_files_plan_is_reviewed_before_anything_is_installed() -> Result<()> {
        let mut screen = Screen::default();
        let plan = serde_json::json!({"mod": 7, "name": "L3 Sprint Toggle", "plan": true, "file": {"file": 6},
        "mods": [
            {"id": "me/sprint", "version": "1.1.0", "sha256": "abc", "replaces": false, "same_content": false,
             "code": true, "permissions": ["settings.read"], "kind": "package", "name": "Sprint"},
            {"id": "local/l3-sprint-toggle", "replaces": false, "code": true, "kind": "import"}
        ]});
        screen.review_plan(&plan, fetch(None))?;
        let review = screen.review.take().context("Expected a review")?;
        assert_eq!(review.title, "Install L3 Sprint Toggle?");
        assert_eq!(review.go, "Install");
        assert_eq!(review.ids, ["me/sprint", "local/l3-sprint-toggle"]);
        let said = super::super::tests::says(&review);
        assert!(
            said.contains("sprint.zip, a file from GameBanana."),
            "{said}"
        );
        assert!(said.contains("Sprint  ·  me/sprint"), "{said}");
        assert!(said.contains("It changes the game's code"), "{said}");
        let accepted: Vec<(&str, &str, bool)> = review
            .accepts
            .iter()
            .map(|s| (s.id.as_str(), s.sha256.as_str(), s.imported))
            .collect();
        assert_eq!(
            accepted,
            [
                ("me/sprint", "abc", false),
                ("local/l3-sprint-toggle", "", true)
            ]
        );
        let install = review.gamebanana.context("Expected an install")?;
        assert_eq!(
            (install.mod_id, install.file, install.replace.is_empty()),
            (7, 6, true)
        );
        assert!(!review.waits_for_game);

        // (over the profile's mod from the same GameBanana mod: an update, which replaces it and asks its code again)
        screen.profile_mods = vec![serde_json::json!({"id": "me/sprint",
            "gamebanana": {"mod": 7, "file": 5, "file_name": "sprint.zip", "version": "1.0", "name": "L3"}})];
        let plan = serde_json::json!({"mods": [{"id": "me/sprint", "version": "1.1.0", "sha256": "abd",
            "replaces": true, "same_content": false, "code": true, "permissions": [], "kind": "package"}]});
        screen.review_plan(&plan, fetch(Some("me/sprint")))?;
        let review = screen.review.take().context("Expected a review")?;
        assert_eq!(review.title, "Update L3 Sprint Toggle?");
        assert_eq!(review.subtitle, "v1.0 → v1.1");
        assert!(review.accepts.is_empty());
        assert!(review.waits_for_game);
        assert_eq!(
            review.gamebanana.context("Expected an install")?.replace,
            ["me/sprint"]
        );
        // (a file that holds no mod: nothing to review)
        assert!(
            screen
                .review_plan(&serde_json::json!({"mods": []}), fetch(None))
                .is_err()
        );
        Ok(())
    }

    /// The launcher's GameBanana against a real builder (no game needed, GameBanana's network used): on, search,
    /// details, a plan and install, a cancel while a plan downloads, the old origins adopted, an import plan. Run by
    /// hand: `LONGSHOT_GB_BUILDER=<longshot-builder> LONGSHOT_GB_HOME=<empty scratch folder> cargo test real_builder
    /// -- --ignored --nocapture`.
    #[test]
    #[ignore = "a real builder and GameBanana's network: LONGSHOT_GB_BUILDER and LONGSHOT_GB_HOME"]
    fn real_builder_gamebanana() -> Result<()> {
        use super::super::tests::says;
        let builder =
            PathBuf::from(std::env::var_os("LONGSHOT_GB_BUILDER").context("LONGSHOT_GB_BUILDER")?);
        let home = PathBuf::from(std::env::var_os("LONGSHOT_GB_HOME").context("LONGSHOT_GB_HOME")?);
        let home = home.as_path();
        let version = home.join("versions/v9.9.9");
        let profile = home.join("profiles/default");
        std::fs::create_dir_all(version.join("builds/default"))?;
        std::fs::create_dir_all(&profile)?;
        let exe = version.join(if cfg!(windows) {
            "Longshot.exe"
        } else {
            "Longshot.x86_64"
        });
        if !exe.exists() {
            std::fs::hard_link(&builder, &exe)
                .or_else(|_| std::fs::copy(&builder, &exe).map(|_| ()))?;
        }
        crate::game::describe_fake_version(&version, "v9.9.9")?;
        let mut screen = Screen::default();
        screen.act(home, "installed", "", None)?;
        println!(
            "1. capability: available={} on={}",
            screen.gamebanana_available, screen.gamebanana_enabled
        );
        ensure!(
            screen.gamebanana_available,
            "the builder lists no gamebanana capability"
        );
        screen.load(home, Section::Sources)?;
        screen.act(home, "gamebanana-enable", "", None)?;
        screen.load(home, Section::Installed)?;
        let status = gamebanana::switch(screen.asker(home), None)?;
        println!(
            "2. on: enabled={} status on={status}",
            screen.gamebanana_enabled
        );
        ensure!(
            screen.gamebanana_enabled && status,
            "GameBanana did not turn on"
        );

        let listing = fetch_page(screen.asker(home), &Query::from("manual guarding"), 1)?;
        println!(
            "3. search \"manual guarding\": {} mods, has_next={}",
            listing.mods.len(),
            listing.has_next
        );
        for entry in listing.mods.iter().take(5) {
            println!(
                "   {} {} by {} ({:?})",
                entry.id, entry.name, entry.author, entry.install
            );
        }
        ensure!(
            listing.mods.iter().any(|e| e.id == 746_156),
            "746156 not found"
        );

        let page = gamebanana::details(screen.asker(home), 746_156)?;
        println!(
            "4. details 746156: {} by {}, {} files",
            page.name,
            page.author,
            page.files.len()
        );
        for file in &page.files {
            println!(
                "   file {} {} {} B installable={}",
                file.id, file.name, file.size, file.installable
            );
        }
        let file = |id| {
            page.files
                .iter()
                .find(|f| f.id == id)
                .cloned()
                .context("no such file")
        };
        let fetch = |file: Download| Fetch {
            file,
            mod_id: 746_156,
            name: page.name.clone(),
            picture: None,
            preview: None,
            updating: None,
        };
        let installed_origin = |screen: &mut Screen, id: &str| -> Result<Option<Origin>> {
            screen.act(home, "installed", "", None)?;
            let row = screen
                .rows
                .iter()
                .find(|row| field(row, "id") == id)
                .with_context(|| format!("{id} is not installed"))?;
            Ok(Origin::of(row))
        };
        let downloads = |file: u64| -> Vec<PathBuf> {
            fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
                for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        walk(&path, found);
                    } else if path
                        .parent()
                        .is_some_and(|p| p.ends_with("gamebanana-downloads"))
                    {
                        found.push(path);
                    }
                }
            }
            let mut found = Vec::new();
            walk(home, &mut found);
            found.retain(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{file}-")))
            });
            found
        };

        // (a 2.1.0 launcher home: the mod imported as 2.1.0 imported a GameBanana download, `import <zip>
        // --name=<zip stem>` with the file under its GameBanana name and no origin, and its only record 2.1.0's
        // mod-origins.json)
        screen.fetch(home, fetch(file(1_927_637)?))?;
        let review = screen.review.take().context("no review")?;
        println!(
            "5. plan of file 1927637: {:?}, ids {:?}",
            review.title, review.ids
        );
        println!("   says: {}", says(&review).replace('\n', " | "));
        let kept = downloads(1_927_637);
        let kept = kept.first().context("the plan's download was not kept")?;
        let legacy = home.join("legacy");
        std::fs::create_dir_all(&legacy)?;
        let gb_file = file(1_927_637)?;
        let zip = legacy.join(&gb_file.name);
        std::fs::copy(kept, &zip)?;
        let stem = zip
            .file_stem()
            .context("stem")?
            .to_string_lossy()
            .into_owned();
        let imported = super::super::query(
            crate::game::mod_command(home)?,
            &[
                "import",
                zip.to_str().context("path")?,
                &format!("--name={stem}"),
            ],
        )?;
        println!("6. as 2.1.0 imported it, no origin: {}", imported.0);
        let id = imported.0[0]["id"]
            .as_str()
            .context("no id imported")?
            .to_owned();
        ensure!(
            installed_origin(&mut screen, &id)?.is_none(),
            "{id} has an origin before adoption"
        );
        // (2.1.0's record: camelCase, by profile folder, then by mod id)
        std::fs::write(
            home.join(OLD_ORIGINS),
            json!({"format": 1, "profiles": {"default": {
                id.clone(): {"gamebanana": 746_156, "url": "https://gamebanana.com/mods/746156",
                    "name": page.name, "author": page.author, "version": gb_file.version, "description": "",
                    "file": gb_file.name, "fileId": 1_927_637, "preview": null},
                "local/not-there": {"gamebanana": 746_156, "fileId": 1_927_637}
            }}})
            .to_string(),
        )?;
        adopt_old_origins(home)?;
        let origin = installed_origin(&mut screen, &id)?;
        println!(
            "7. adopt: old record left={}, {id}'s origin now {origin:?}",
            home.join(OLD_ORIGINS).exists()
        );
        ensure!(!home.join(OLD_ORIGINS).exists(), "the old record stayed");
        ensure!(
            origin
                .as_ref()
                .is_some_and(|o| o.gamebanana == 746_156 && o.file == 1_927_637),
            "{id} was not adopted"
        );

        // (an update from GameBanana over it: in place, by its id, no second copy)
        screen.fetch(
            home,
            Fetch {
                updating: Some(id.clone()),
                ..fetch(file(1_927_637)?)
            },
        )?;
        let review = screen.review.as_ref().context("no review")?;
        let install = review.gamebanana.as_ref().context("no install")?;
        println!(
            "8. update of {id} from file 1927637: {:?}, replace {:?}",
            review.title, install.replace
        );
        println!("   says: {}", says(review).replace('\n', " | "));
        ensure!(
            install.replace == [id.clone()],
            "replace is not exactly {id}"
        );
        screen.act(home, "confirm", "", None)?;
        let origin = installed_origin(&mut screen, &id)?;
        let copies: Vec<String> = screen
            .rows
            .iter()
            .filter(|row| Origin::of(row).is_some_and(|o| o.gamebanana == 746_156))
            .map(|row| field(row, "id").to_owned())
            .collect();
        println!("   installed: {origin:?}; the profile's mods from 746156: {copies:?}");
        ensure!(
            origin.is_some_and(|o| o.file == 1_927_637),
            "no origin after the update"
        );
        ensure!(copies == [id.clone()], "a second copy: {copies:?}");
        let updates = gamebanana::updates(screen.asker(home))?;
        println!("   updates: {updates:?}");

        // (a cancel while the builder downloads a plan's file)
        let token = screen.cancel.clone();
        let canceller = std::thread::spawn(move || {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
            while std::time::Instant::now() < end {
                if download_fraction() > 0.05 {
                    println!("   cancelling at {:.0} %", download_fraction() * 100.0);
                    token.store(true, std::sync::atomic::Ordering::Release);
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        });
        let started = std::time::Instant::now();
        let cancelled = screen.fetch(home, fetch(file(1_927_644)?));
        let asked = canceller.join().unwrap_or(false);
        let error = match cancelled {
            Ok(()) => bail!("the plan of 1927644 finished though Cancel was asked ({asked})"),
            Err(error) => error,
        };
        println!(
            "9. cancel of file 1927644 after {:?}: cancelled={} said {:?}; kept downloads {:?}; review {}",
            started.elapsed(),
            error.is::<builder::Cancelled>(),
            screen.say(&error),
            downloads(1_927_644),
            screen.review.is_some()
        );
        ensure!(
            asked && error.is::<builder::Cancelled>(),
            "not cancelled: {error:#}"
        );
        ensure!(
            screen.say(&error) == "The download was cancelled.",
            "said otherwise"
        );
        ensure!(
            downloads(1_927_644).is_empty(),
            "a cancelled download was kept"
        );
        ensure!(screen.review.is_none(), "a cancelled plan left a review");
        screen.cancel = builder::CancelToken::default();

        // (an emulator mod's zip: the builder's import plan in the review, then imported; again, it replaces that one)
        let zip = home.join("Synthetic Mod.zip");
        {
            use std::io::Write as _;
            let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip)?);
            writer.start_file(
                "romfs/synthetic.txt",
                zip::write::SimpleFileOptions::default(),
            )?;
            writer.write_all(b"synthetic mod content")?;
            writer.start_file("cheats/c.txt", zip::write::SimpleFileOptions::default())?;
            writer.write_all(b"cheat")?;
            writer.finish()?;
        }
        for (step, replaces) in [("first", false), ("again", true)] {
            screen.act(home, "add", "", Some(zip.clone()))?;
            let review = screen.review.as_ref().context("no review")?;
            println!(
                "10. import --plan ({step}): {:?}, ids {:?}, args {:?}",
                review.title, review.ids, review.args
            );
            println!(
                "   plan: {}",
                review
                    .preview
                    .as_ref()
                    .map(|(_, plan)| plan.to_string())
                    .unwrap_or_default()
            );
            println!("   says: {}", says(review).replace('\n', " | "));
            let tail: Vec<_> = review.args.iter().rev().take(2).rev().cloned().collect();
            ensure!(
                (tail == builder::args(&["--replace", "local/synthetic-mod"])) == replaces,
                "replace args {:?}",
                review.args
            );
            screen.act(home, "confirm", "", None)?;
        }
        Ok(())
    }
}
