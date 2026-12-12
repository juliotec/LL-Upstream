//! The default library belongs to the launcher. In a custom library only folders
//! created for this installation and paired with its local ownership record are managed.
use super::process::executable;
use super::versions::{linked, managed_folder, valid_name};
use crate::{home, players};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const LOCATIONS: &str = "version-locations";
const OWNER: &str = ".longshot-launcher-owner";

pub(crate) const FETCH_LOCK: &str = ".launcher-fetch.lock";

pub(super) fn tool_file(name: &std::ffi::OsStr) -> bool {
    let program = super::process::executable();
    // The builder's self-update keeps the program it replaced as `.old`, written through `.old.part`.
    let replaced = name
        .to_str()
        .and_then(|name| name.strip_prefix(program))
        .is_some_and(|suffix| matches!(suffix, ".old" | ".old.part"));
    replaced
        || name == program
        || name == super::upscaler::LIBRARY
        || matches!(
            name.to_str(),
            Some(
                OWNER
                    | FETCH_LOCK
                    | ".longshot-builder.lock"
                    | "launcher-instance.json"
                    | "longshot_release.json"
                    | "longshot_self_update.json"
                    | "source.json"
                    | "builder-linux-x64.json"
                    | "builder-windows-x64.json"
            )
        )
}

pub fn install_root(home: &Path, settings: &Value) -> PathBuf {
    // A Versions location the player chose comes first, so an installed copy can keep its
    // library on another drive than the data folder (#478); the same spelling the folder
    // change saves is read back plain, for the builder's clang (#297).
    if let Some(s) = settings["buildsFolder"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        return home.join(crate::fsx::plain(Path::new(s)));
    }
    let data = home::data_folder(home, settings);
    if data != home {
        return data.join("versions");
    }
    home.join("versions")
}

fn safe_path(path: &Path) -> bool {
    path.is_absolute() && path.ancestors().all(|p| !linked(p))
}

fn record_path(home: &Path, folder: &Path) -> PathBuf {
    let hash = Sha256::digest(folder.as_os_str().as_encoded_bytes());
    home.join(LOCATIONS).join(format!("{hash:x}.json"))
}

pub(super) fn recorded_owner(home: &Path, folder: &Path) -> Option<String> {
    let record = home::read_json(&record_path(home, folder)).ok()?;
    (record["format"] == 1 && record["folder"].as_str().map(Path::new) == Some(folder))
        .then(|| {
            record["owner"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .flatten()
}

pub(super) fn record_move(home: &Path, folder: &Path, token: &str) -> Result<()> {
    ensure!(
        safe_path(&home.join(LOCATIONS)),
        "Invalid version locations directory."
    );
    home::write_json(
        &record_path(home, folder),
        &json!({"format":1,"folder":folder,"owner":token}),
    )
}

fn read_record(path: &Path) -> Option<PathBuf> {
    if !players::is_file(path) {
        return None;
    }
    let value = home::read_json(path).ok()?;
    let folder = PathBuf::from(value["folder"].as_str()?);
    let token = value["owner"].as_str()?;
    let owner = folder.join(OWNER);
    (value["format"] == 1
        && !token.is_empty()
        && safe_path(&folder)
        && players::is_file(&owner)
        && fs::read_to_string(owner).is_ok_and(|s| s == token))
    .then_some(folder)
}

/// A renamed or moved custom-library folder keeps its ownership marker but its record names
/// the old path. The old path of that record, when it is gone and only it carries the marker.
pub(super) fn previous_location(home: &Path, folder: &Path) -> Option<PathBuf> {
    let marker = folder.join(OWNER);
    if !players::is_file(&marker) {
        return None;
    }
    let token = fs::read_to_string(marker).ok()?;
    // The same strict scan and the same ownership rule the folder choice applies: one
    // ledger, one shape. A ledger the choice would refuse (a link, an unreadable entry,
    // a record without its folder, a name that does not hash to the folder it points
    // at) refuses recovery here, and so does a token that names another live folder,
    // which reads there as a copied marker: no install passes one consumer and drops at
    // the next (#479 review).
    let ledger = read_ledger(home);
    if ledger.damaged {
        return None;
    }
    let now = fs::canonicalize(folder).ok();
    let mut stale = 0usize;
    let mut conflict = false;
    let mut found: Option<PathBuf> = None;
    for record in &ledger.records {
        if record["format"] != 1 || record["owner"] != token.as_str() {
            continue;
        }
        let old = PathBuf::from(record["folder"].as_str()?);
        if old == folder
            || fs::canonicalize(&old)
                .ok()
                .zip(now.clone())
                .is_some_and(|(a, b)| a == b)
        {
            continue;
        }
        if old.try_exists().is_ok_and(|exists| !exists) {
            stale += 1;
            if found.is_none() {
                found = Some(old);
            }
        } else {
            conflict = true;
        }
    }
    if stale == 1 && !conflict { found } else { None }
}

pub fn owned_folder(home: &Path, folder: &Path) -> bool {
    if !players::is_dir(folder) {
        return false;
    }
    let default = home.join("versions");
    if folder
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(valid_name)
        && folder.parent().is_some_and(|parent| {
            parent == default
                || (cfg!(windows) && default.canonicalize().is_ok_and(|path| path == parent))
        })
    {
        return players::is_dir(&default);
    }
    players::is_dir(&home.join(LOCATIONS))
        && read_record(&record_path(home, folder)).as_deref() == Some(folder)
}

/// The token inside an install folder's own ownership marker, when it carries a plain one.
/// Probe and open are fallible: an unreadable marker is an error, never an absence (#479 review).
pub(crate) fn marker_token(folder: &Path) -> Result<Option<String>> {
    let marker = folder.join(OWNER);
    match fs::symlink_metadata(&marker) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| {
            format!(
                "Could not check the ownership marker in {}.",
                home::display(folder)
            )
        }),
        Ok(meta) if !meta.is_file() || crate::fsx::is_link(&meta) => Ok(None),
        Ok(_) => match fs::read_to_string(&marker) {
            Ok(token) => Ok(Some(token)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| {
                format!(
                    "Could not read the ownership marker in {}.",
                    home::display(folder)
                )
            }),
        },
    }
}

/// The launcher's move and recovery ledger, read strictly once. An entry that cannot be
/// listed, opened or parsed, that is not a plain file, or that carries no folder counts
/// as damage: it could have been the record that rules a copied marker out, and damage
/// vetoes stale-path recovery (#479 review). A record is kept only under the name
/// discovery reads it at, the hash of the folder it points at, so nothing here can be
/// settled by a file the listing itself would ignore. Loading once per validation also
/// keeps a library full of installs from rereading every record for every child.
pub(crate) struct Ledger {
    records: Vec<Value>,
    damaged: bool,
}

pub(crate) fn read_ledger(home: &Path) -> Ledger {
    let mut ledger = Ledger {
        records: Vec::new(),
        damaged: false,
    };
    // Discovery reads records only from a ledger folder it can see directly, never
    // through a link: what this scan settles must be settled by the same folder, or a
    // choice here and the listing later disagree (#479 review).
    let locations = home.join(LOCATIONS);
    if !players::is_dir(&locations) {
        ledger.damaged = true;
        return ledger;
    }
    let Ok(entries) = fs::read_dir(&locations) else {
        ledger.damaged = true;
        return ledger;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            ledger.damaged = true;
            continue;
        };
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        // The type comes from the directory listing itself: never open a link, never
        // block on a FIFO, never read a directory as a record (#479 review).
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            ledger.damaged = true;
            continue;
        }
        // Read strictly: home::read_json answers a missing file with an empty object,
        // and an empty object must not pass as an unrelated record.
        let Ok(text) = fs::read_to_string(&path) else {
            ledger.damaged = true;
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            ledger.damaged = true;
            continue;
        };
        // A record is a record only under the name discovery reads it at: the filename
        // is the hash of the folder the record points at. A file that does not fit that
        // shape names nothing discoverable and settles no ownership, in either
        // direction, so it is not an entry at all (#479 review).
        let Some(recorded) = record["folder"].as_str() else {
            ledger.damaged = true;
            continue;
        };
        if record_path(home, Path::new(recorded)) != path {
            continue;
        }
        ledger.records.push(record);
    }
    ledger
}

impl Ledger {
    /// Whether a marker's token traces `folder` to this launcher. Read order cannot flip
    /// the answer: a record naming this very folder settles it, a record naming a gone
    /// path reads as a move or recovery, and a record naming another live folder vetoes
    /// that reading unless a settled match already won. Recovery needs exactly one gone
    /// record for the token; two is ambiguous, and reconnection refuses that too, so an
    /// install cannot pass selection here and then drop out when it is reconnected later.
    pub(crate) fn owns(&self, token: &str, folder: &Path) -> bool {
        let now = fs::canonicalize(folder).ok();
        let mut exact = false;
        let mut stale = 0usize;
        let mut live_conflict = self.damaged;
        for record in &self.records {
            if record["format"] != 1 || record["owner"] != token {
                continue;
            }
            let Some(recorded) = record["folder"].as_str() else {
                live_conflict = true;
                continue;
            };
            let old = Path::new(recorded);
            if old == folder
                || fs::canonicalize(old)
                    .ok()
                    .zip(now.clone())
                    .is_some_and(|(a, b)| a == b)
            {
                exact = true;
            } else if old.try_exists().is_ok_and(|exists| !exists) {
                stale += 1;
            } else {
                live_conflict = true;
            }
        }
        exact || (stale == 1 && !live_conflict)
    }
}

/// Libraries named by the launcher's own move and recovery records. Reclaim still counts
/// their leftovers after a second move from one chosen folder to another (#479 review).
pub(crate) fn recorded_libraries(home: &Path) -> Vec<PathBuf> {
    read_ledger(home)
        .records
        .iter()
        .filter(|record| record["format"] == 1)
        .filter_map(|record| record["folder"].as_str())
        .filter_map(|recorded| Path::new(recorded).parent())
        .map(Path::to_path_buf)
        .collect()
}

/// Whether the ownership marker in `folder` matches a record of this launcher: one that
/// names this very folder (under any spelling that resolves here), or, with no live
/// conflict anywhere in the ledger and no damage, one whose recorded path no longer exists,
/// which is how a moved or recovered installation looks. A record still naming a different
/// live folder means the marker was copied, and it vetoes the stale-path reading.
#[cfg(test)]
pub(crate) fn marker_is_ours(home: &Path, folder: &Path) -> bool {
    match marker_token(folder) {
        Ok(Some(token)) => read_ledger(home).owns(&token, folder),
        _ => false,
    }
}

/// Whether a folder already holds a builder, with the same rules about unreadable folders
/// and links: discovery ignores linked builders, so the guard must not be startled by them.
pub(crate) fn holds_builder(folder: &Path) -> Result<bool> {
    match fs::symlink_metadata(folder.join(executable())) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error)
            .with_context(|| format!("Could not check the builder in {}.", home::display(folder))),
        Ok(meta) => Ok(meta.is_file() && !crate::fsx::is_link(&meta)),
    }
}

/// Folders this launcher owns that hold a builder, before stable's folders are set aside.
pub(super) fn owned_candidates(home: &Path) -> Result<Vec<PathBuf>> {
    let default = home.join("versions");
    ensure!(!linked(&default), "The default versions folder is a link.");
    let mut result = Vec::new();
    match fs::read_dir(&default) {
        Ok(entries) => {
            for entry in entries {
                let folder = entry?.path();
                if owned_folder(home, &folder) && managed_folder(&folder) {
                    result.push(folder);
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let locations = home.join(LOCATIONS);
    if players::is_dir(&locations) {
        for entry in fs::read_dir(locations)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json")
                && let Some(folder) = read_record(&path)
                && path == record_path(home, &folder)
                && managed_folder(&folder)
                && !result.contains(&folder)
            {
                result.push(folder);
            }
        }
    }
    Ok(result)
}

/// Every folder that may hold a version of this launcher's, for a list that must not miss one
/// ([`super::game_folders`]): each folder in the default versions folder, and each folder a version location record
/// names. No ownership or builder check, as [`owned_candidates`] makes (a folder whose check fails is in this list too),
/// and none through a link: a record whose folder has a link in its path is left out, as the version scan leaves it
/// ([`safe_path`]). Only a path that is not there counts as none: a folder, record or list that can't be looked at or
/// read is an error, by its path
pub(super) fn version_candidates(home: &Path) -> Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    let default = home.join("versions");
    ensure!(!linked(&default), "The default versions folder is a link.");
    let unreadable = |path: &Path| format!("Could not read {}.", home::display(path));
    if plain_kind(&default).map_err(|()| anyhow::anyhow!(unreadable(&default)))? == Some(true) {
        for entry in fs::read_dir(&default).with_context(|| unreadable(&default))? {
            let folder = entry.with_context(|| unreadable(&default))?.path();
            if plain_kind(&folder).map_err(|()| anyhow::anyhow!(unreadable(&folder)))? == Some(true)
            {
                result.push(folder);
            }
        }
    }
    let locations = home.join(LOCATIONS);
    if plain_kind(&locations).map_err(|()| anyhow::anyhow!(unreadable(&locations)))? != Some(true) {
        return Ok(result);
    }
    for entry in fs::read_dir(&locations).with_context(|| unreadable(&locations))? {
        let path = entry.with_context(|| unreadable(&locations))?.path();
        if !path.extension().is_some_and(|e| e == "json") {
            continue;
        }
        let record = home::read_json(&path).with_context(|| unreadable(&path))?;
        // (a record that names no folder, as text, is damaged: the version it was for can't be found, so it is an error,
        // never a skip)
        let Some(folder) = record["folder"]
            .as_str()
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from)
        else {
            anyhow::bail!(
                "{} names no version folder: the version it records could not be listed.",
                home::display(&path)
            );
        };
        if !safe_path(&folder) || result.contains(&folder) {
            continue;
        }
        if plain_kind(&folder).map_err(|()| anyhow::anyhow!(unreadable(&folder)))? == Some(true) {
            result.push(folder);
        }
    }
    Ok(result)
}

/// What is at path, by its own metadata (a link not followed): Some(true) a folder, Some(false) a file, None nothing
/// there or a link; Err when it can't be looked at (any error but not found)
fn plain_kind(path: &Path) -> std::result::Result<Option<bool>, ()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
        Ok(meta) if crate::fsx::is_link(&meta) => Ok(None),
        Ok(meta) if meta.is_dir() => Ok(Some(true)),
        Ok(meta) if meta.is_file() => Ok(Some(false)),
        Ok(_) => Ok(None),
    }
}

pub fn managed_folders(home: &Path) -> Result<Vec<PathBuf>> {
    let mut result = owned_candidates(home)?;
    if let Ok(reserved) = super::registry::stable_only(home) {
        result.retain(|folder| !super::registry::overlaps(folder, &reserved));
    }
    Ok(result)
}

pub(super) fn existing(home: &Path, settings: &Value, tag: &str) -> Result<Option<PathBuf>> {
    let playable = super::versions::listed(home)?
        .into_iter()
        .find(|v| v.tag == tag && owned_folder(home, &v.folder));
    if let Some(version) = playable {
        return Ok(Some(version.folder));
    }
    let base = install_root(home, settings);
    let here = base.canonicalize().unwrap_or(base).join(tag);
    Ok((owned_folder(home, &here)
        && managed_folder(&here)
        && !super::registry::overlaps(&here, &super::registry::stable_only(home)?))
    .then_some(here))
}

#[cfg(test)]
pub(super) fn destination(home: &Path, settings: &Value, tag: &str) -> Result<PathBuf> {
    ensure!(valid_name(tag), "Invalid builder version.");
    if let Some(existing) = existing(home, settings, tag)? {
        return Ok(existing);
    }
    reserve(home, settings, tag)
}

// Tools can be shared across installations. Game builds need their own output directory.
pub(super) fn new_build(home: &Path, settings: &Value, tag: &str) -> Result<PathBuf> {
    ensure!(valid_name(tag), "Invalid builder version.");
    use std::hash::{BuildHasher, RandomState};
    let name = format!("{:016x}", RandomState::new().hash_one(tag));
    reserve_inner(home, settings, &name, true)
}

/// Discard only a fresh attempt, leaving every registered and protected copy in place.
pub(super) fn discard_build(home: &Path, folder: &Path, game: Option<&Path>) -> Result<()> {
    use super::versions;
    let _lease = super::move_lease(home)?;
    ensure!(
        owned_folder(home, folder)
            && safe_path(folder)
            && super::registry::record(folder).is_none()
            && folder
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "The cancelled build folder is no longer a fresh launcher installation."
    );
    let mut reserved = crate::storage::protected_paths(home)?;
    reserved.extend(
        super::registry::described(home)?
            .iter()
            .map(super::registry::Described::build),
    );
    reserved.extend(game.map(Path::to_owned));
    ensure!(
        !crate::storage::overlaps_private(folder, &reserved)?,
        "The cancelled build folder is still referenced by an installation or contains a game source."
    );
    players::ensure_paths_idle(&[folder])?;
    let guards = versions::installed_tree(folder)?;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        ensure!(
            tool_file(&name) || name == "builds" || name == versions::INSTALLING,
            "The cancelled build folder contains additional files."
        );
    }
    let parent = folder
        .parent()
        .context("The cancelled build folder has no parent")?;
    let quarantine = tempfile::Builder::new()
        .prefix(".cancelled-")
        .tempdir_in(parent)?;
    let guards = versions::stage_for_removal(folder, &quarantine.path().join("version"), guards)?;
    drop(guards);
    quarantine.close()?;
    forget_moved_version(home, folder);
    Ok(())
}

pub(super) fn build_output_exists(folder: &Path) -> Result<bool> {
    let builds = folder.join("builds");
    if linked(&builds) {
        return Ok(true);
    }
    match fs::read_dir(builds) {
        Ok(mut children) => Ok(children.next().transpose()?.is_some()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
fn reserve(home: &Path, settings: &Value, name: &str) -> Result<PathBuf> {
    reserve_inner(home, settings, name, false)
}

fn reserve_inner(home: &Path, settings: &Value, name: &str, fresh: bool) -> Result<PathBuf> {
    ensure!(valid_name(name), "Invalid builder version.");
    ensure!(
        !super::registry::overlaps(
            &install_root(home, settings).join(name),
            &super::registry::stable_only(home)?
        ),
        "This folder belongs to the stable launcher. Choose another installation folder."
    );
    let base = install_root(home, settings);
    ensure!(
        !linked(&base),
        "Choose a regular folder for the build library."
    );
    let managed = managed_folders(home)?;
    let ancestor = base.ancestors().find_map(|p| p.canonicalize().ok());
    ensure!(
        !ancestor.as_ref().is_some_and(|parent| managed
            .iter()
            .any(|p| p.canonicalize().is_ok_and(|p| parent.starts_with(p)))),
        "Choose a library outside installed versions."
    );
    fs::create_dir_all(&base)?;
    if base == home.join("versions") {
        let folder = base.join(name);
        ensure!(!linked(&folder), "The version folder is a link.");
        if fresh {
            fs::create_dir(&folder)?;
        } else {
            fs::create_dir_all(&folder)?;
        }
        return Ok(folder);
    }
    // Canonicalize once so a parent symlink can never silently redirect a recorded install.
    let base = fs::canonicalize(base)?;
    let folder = base.join(name);
    let locations = home.join(LOCATIONS);
    ensure!(
        !linked(&locations),
        "The version locations folder is a link."
    );
    fs::create_dir_all(&locations)?;
    let lock_path = locations.join("reserve.lock");
    ensure!(!linked(&lock_path), "The version locations lock is a link.");
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    if !fresh && owned_folder(home, &folder) {
        return Ok(folder);
    }
    // Never adopt an existing directory in a user-selected library. It may belong to another application.
    let mut temp = tempfile::NamedTempFile::new_in(&locations)?;
    fs::create_dir(&folder).with_context(|| {
        format!(
            "Cannot create {}. Choose an empty location for this version.",
            crate::home::display(&folder)
        )
    })?;
    let token = temp
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let owner = folder.join(OWNER);
    let store = || -> Result<()> {
        fs::File::create_new(&owner)?.write_all(token.as_bytes())?;
        serde_json::to_writer(
            &mut temp,
            &json!({"format":1,"folder":folder,"owner":token}),
        )?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(record_path(home, &folder))?;
        Ok(())
    };
    if let Err(e) = store() {
        let _ = fs::remove_file(owner);
        let _ = fs::remove_dir(&folder);
        return Err(e);
    }
    Ok(folder)
}

pub(crate) fn check_move_record(home: &Path, folder: &Path) -> Result<()> {
    ensure!(
        !linked(&home.join(LOCATIONS)),
        "The version locations folder is a link."
    );
    let path = record_path(home, folder);
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
        Ok(_) => anyhow::bail!(
            "A version ownership record already exists for {}.",
            folder.display()
        ),
    }
}

/// Record a newly published copy. The move owns this directory and has already refused
/// collisions. A copied marker must not remain linked to the original folder.
pub(crate) fn record_moved_version(home: &Path, folder: &Path) -> Result<()> {
    let locations = home.join(LOCATIONS);
    ensure!(
        !linked(&locations),
        "The version locations folder is a link."
    );
    let dest = record_path(home, folder);
    if fs::symlink_metadata(&dest).is_ok() {
        ensure!(
            read_record(&dest).as_deref() == Some(folder),
            "The version ownership record changed during publication."
        );
        return Ok(());
    }
    let owner = folder.join(OWNER);
    if fs::symlink_metadata(&owner).is_ok() {
        fs::remove_file(&owner)?;
    }
    fs::create_dir_all(&locations)?;
    let mut record = tempfile::NamedTempFile::new_in(&locations)?;
    let token = record
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut marker = fs::File::create_new(&owner)?;
    marker.write_all(token.as_bytes())?;
    marker.sync_all()?;
    serde_json::to_writer(
        &mut record,
        &json!({"format":1,"folder":folder,"owner":token}),
    )?;
    record.flush()?;
    record.as_file().sync_all()?;
    record.persist_noclobber(&dest)?;
    Ok(())
}
pub(crate) fn forget_moved_version(home: &Path, old: &Path) {
    if !old.exists() {
        let _ = fs::remove_file(record_path(home, old));
    }
}

/// A custom library can contain other programs. Only the private version directory
/// and the top-level files written by the launcher and builder may be reclaimed.
pub(super) fn removable(home: &Path, folder: &Path) -> Result<()> {
    ensure!(
        owned_folder(home, folder),
        "Only managed version folders can be deleted."
    );
    if folder.parent() == Some(home.join("versions").as_path()) {
        return Ok(());
    }
    removable_contents(folder)
}

pub(super) fn removable_contents(folder: &Path) -> Result<()> {
    for item in fs::read_dir(folder)? {
        let name = item?.file_name();
        ensure!(
            tool_file(&name)
                || name == "builds"
                || name == super::registry::RECORD
                // An install that never finished leaves its marker.
                || name == super::versions::INSTALLING,
            "This custom version folder contains an additional entry at {:?}. Its contents have been kept.",
            name
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::process::executable;

    #[test]
    fn marker_ownership_survives_record_order_and_vetoes_conflicts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("control");
        let ledger = home.join(LOCATIONS);
        fs::create_dir_all(&ledger)?;
        let lib = temp.path().join("lib/nightly-1-aabbcc");
        fs::create_dir_all(&lib)?;
        fs::write(lib.join(OWNER), "tok")?;
        let other = temp.path().join("lib/nightly-2-ccddee");
        fs::create_dir_all(&other)?;
        // Records live under the name discovery reads them at: the hash of the folder
        // they point at. A record written under any other name is skipped, like any
        // junk file in that folder.
        let record = |folder: &Path| -> Result<()> {
            fs::write(
                record_path(&home, folder),
                json!({"format": 1, "folder": folder, "owner": "tok"}).to_string(),
            )?;
            Ok(())
        };
        // A record naming this folder settles it even when another live folder shares
        // the token, in either read order.
        record(&other)?;
        record(&lib)?;
        assert!(marker_is_ours(&home, &lib));
        // Only a live conflict elsewhere: this marker is a copy, not ours.
        fs::remove_file(record_path(&home, &lib))?;
        assert!(!marker_is_ours(&home, &lib));
        // The recorded path is gone: a moved or recovered installation.
        fs::remove_file(record_path(&home, &other))?;
        record(&temp.path().join("gone"))?;
        assert!(marker_is_ours(&home, &lib));
        // Stale recovery and a live conflict together: the conflict vetoes it.
        record(&other)?;
        assert!(!marker_is_ours(&home, &lib));
        fs::remove_file(record_path(&home, &other))?;
        // A half-written record cannot be parsed, and a link that goes nowhere is caught
        // by the listing itself before anything opens it: neither can become a record, and
        // either could have been the record that rules a copied marker out, so recovery
        // waits for both.
        fs::write(ledger.join("c.json"), b"half-writ")?;
        assert!(!marker_is_ours(&home, &lib));
        #[cfg(unix)]
        {
            fs::remove_file(ledger.join("c.json"))?;
            std::os::unix::fs::symlink(ledger.join("gone.json"), ledger.join("d.json"))?;
            assert!(!marker_is_ours(&home, &lib));
        }
        Ok(())
    }

    #[test]
    fn a_misnamed_record_cannot_make_recovery_ambiguous() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("control");
        let ledger = home.join(LOCATIONS);
        fs::create_dir_all(&ledger)?;
        let lib = temp.path().join("lib/nightly-1-aabbcc");
        fs::create_dir_all(&lib)?;
        fs::write(lib.join(OWNER), "tok")?;
        let gone = temp.path().join("gone");
        fs::write(
            record_path(&home, &gone),
            json!({"format": 1, "folder": gone, "owner": "tok"}).to_string(),
        )?;
        assert_eq!(
            previous_location(&home, &lib).as_deref(),
            Some(gone.as_path())
        );
        // A copied fragment naming a second gone path, under a name discovery never
        // reads: the choice already ignores it, so reconnection must too, or an install
        // passes selection and then refuses to reconnect later (#479 review).
        fs::write(
            ledger.join("copy.json"),
            json!({"format": 1, "folder": temp.path().join("gone2"), "owner": "tok"}).to_string(),
        )?;
        assert_eq!(
            previous_location(&home, &lib).as_deref(),
            Some(gone.as_path())
        );
        assert!(marker_is_ours(&home, &lib));
        // A live path elsewhere sharing the token reads as a copied marker: the choice
        // refuses that shape, so reconnection must too, or the copy reconnects here
        // after failing selection (#479 review, F17).
        let other = temp.path().join("elsewhere");
        fs::create_dir_all(&other)?;
        fs::write(
            record_path(&home, &other),
            json!({"format": 1, "folder": other, "owner": "tok"}).to_string(),
        )?;
        assert_eq!(previous_location(&home, &lib), None);
        assert!(!marker_is_ours(&home, &lib));
        fs::remove_file(record_path(&home, &other))?;
        assert_eq!(
            previous_location(&home, &lib).as_deref(),
            Some(gone.as_path())
        );
        #[cfg(unix)]
        {
            // A symlinked alias of the record is damage, not a record: the choice
            // refuses the ledger, so recovery must refuse it too rather than trust a
            // path the listing itself would not read (#479 review).
            std::os::unix::fs::symlink(record_path(&home, &gone), ledger.join("alias.json"))?;
            assert_eq!(previous_location(&home, &lib), None);
            assert!(!marker_is_ours(&home, &lib));
        }
        Ok(())
    }

    #[test]
    fn a_chosen_versions_folder_beats_the_data_folder_library() -> Result<()> {
        // #478: an installed copy with a chosen library on another drive reads it back the
        // same way the folder change saved it; a blank or absent choice stays derived.
        let card = std::path::absolute("card-games")?;
        let data = std::path::absolute("the-data")?;
        let settings = json!({"dataFolder": data, "buildsFolder": card});
        assert_eq!(install_root(Path::new("/home/launcher"), &settings), card);
        let blank = json!({"dataFolder": data, "buildsFolder": "  "});
        assert_eq!(
            install_root(Path::new("/home/launcher"), &blank),
            data.join("versions")
        );
        Ok(())
    }

    #[test]
    fn cancelled_attempt_is_removed_without_touching_registered_or_private_data() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let attempt = new_build(root, &json!({}), "nightly-1")?;
        super::super::fake_version(&attempt)?;
        let output = attempt.join("builds/default");
        fs::write(output.join("partial"), b"fixture")?;
        fs::write(attempt.join(crate::game::versions::INSTALLING), [])?;
        let source = output.join("original.nup");
        fs::write(&source, b"private fixture")?;
        assert!(discard_build(root, &attempt, Some(&source)).is_err());
        assert!(source.is_file());
        fs::remove_file(source)?;

        let record = attempt.join(crate::game::registry::RECORD);
        home::write_json(&record, &json!({"format":1,"id":"a","version":"nightly-1"}))?;
        assert!(discard_build(root, &attempt, None).is_err());
        assert!(output.is_dir());
        fs::remove_file(record)?;

        discard_build(root, &attempt, None)?;
        assert!(!attempt.exists());
        Ok(())
    }

    #[test]
    fn multiple_libraries_keep_only_owned_versions() -> Result<()> {
        let home = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let base = outside.path().join("custom");
        let another = outside.path().join("new");
        let settings = json!({"buildsFolder":base});
        let data = outside.path().join("data");
        let moved = json!({"dataFolder": data, "buildsFolder": base});
        // A chosen Versions folder wins even with a chosen data folder (#478).
        assert_eq!(install_root(home.path(), &moved), base);
        let relocated = new_build(home.path(), &moved, "v4.0.0")?;
        assert_eq!(relocated.parent().unwrap(), base.canonicalize()?.as_path());
        let id = relocated.file_name().unwrap().to_str().unwrap();
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(relocated, new_build(home.path(), &moved, "v4.0.0")?);
        assert!(owned_folder(home.path(), &relocated));
        let old = destination(home.path(), &json!({}), "v3.0.0")?;
        crate::game::fake_listed_version(&old, "v3.0.0")?;
        let folder = destination(home.path(), &settings, "v3.1.0")?;
        assert_eq!(folder, base.canonicalize()?.join("v3.1.0"));
        crate::game::fake_listed_version(&folder, "v3.1.0")?;
        let neighbor = base.join("v3.2.0");
        fs::create_dir(&neighbor)?;
        fs::write(neighbor.join(executable()), "unrelated")?;
        assert!(destination(home.path(), &settings, "v3.2.0").is_err());
        assert!(!owned_folder(home.path(), &neighbor));
        let changed = json!({"buildsFolder":another});
        assert_eq!(destination(home.path(), &changed, "v3.1.0")?, folder);
        assert_eq!(destination(home.path(), &changed, "v3.0.0")?, old);
        assert_eq!(managed_folders(home.path())?.len(), 2);
        let newer = destination(home.path(), &changed, "v3.2.0")?;
        assert_eq!(newer.parent(), Some(another.canonicalize()?.as_path()));
        fs::write(folder.join("my-notes.txt"), "keep")?;
        assert!(removable(home.path(), &folder).is_err());
        assert!(folder.join("my-notes.txt").is_file());
        fs::remove_file(folder.join("my-notes.txt"))?;
        assert!(removable(home.path(), &folder).is_ok());
        // What the builder's self-update leaves is the version's own.
        for left in [
            "longshot_self_update.json".to_owned(),
            format!("{}.old", executable()),
            format!("{}.old.part", executable()),
        ] {
            fs::write(folder.join(left), [])?;
        }
        assert!(removable(home.path(), &folder).is_ok());
        fs::write(newer.join(executable()), [])?;
        assert!(
            crate::game::remove_managed(home.path(), &neighbor, crate::game::OwnProfile::Keep)
                .is_err()
        );
        let installed = crate::game::versions::installed(home.path())?
            .into_iter()
            .find(|v| v.folder == newer)
            .unwrap();
        crate::game::versions::delete_when_idle(
            home.path(),
            &installed,
            crate::game::OwnProfile::Keep,
        )?;
        assert!(!newer.exists());
        fs::remove_file(folder.join(OWNER))?;
        assert!(!owned_folder(home.path(), &folder));
        assert_eq!(managed_folders(home.path())?, vec![old]);
        assert_eq!(
            fs::read_to_string(neighbor.join(executable()))?,
            "unrelated"
        );
        Ok(())
    }
}
