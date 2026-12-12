//! The Home selection is a launcher preference. An editor has its own temporary
//! target so opening the ordinary Mods or Saves tab never edits the playing pack.
use crate::{MainWindow, Packs, Page, UiMutexExt as _, home, players};
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) fn split(path: &Path) -> Option<(&Path, &str)> {
    let root = path.parent()?;
    if root.file_name()? != "modpacks" {
        return None;
    }
    Some((root.parent()?, path.file_name()?.to_str()?))
}

pub(crate) fn folder(profile: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty()
            && !name.starts_with('.')
            && !name.ends_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Invalid mod pack folder."
    );
    let root = profile.join("modpacks");
    let dir = root.join(name);
    players::require_dir(profile)?;
    players::require_dir(&root)?;
    players::require_dir(&dir)?;
    ensure!(
        players::is_file(&dir.join("modpack.json")) && players::is_file(&dir.join("profile.json")),
        "The mod pack is incomplete."
    );
    Ok(dir)
}

fn profile_key(dir: &Path) -> Result<&str> {
    dir.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| players::valid_id(n))
        .context("Invalid profile")
}

pub(crate) fn select(root: &Path, profile: &Path, name: &str) -> Result<()> {
    ensure!(
        players::current_dir(root)? == profile,
        "The profile changed. Select the pack again."
    );
    if !name.is_empty() {
        folder(profile, name)?;
    }
    let mut choices = home::settings(root)?["modpack"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let id = profile_key(profile)?;
    if name.is_empty() {
        choices.remove(id);
    } else {
        choices.insert(id.to_owned(), json!(name));
    }
    home::patch_settings(root, &json!({"modpack":choices}))
}

pub(crate) fn playing(root: &Path) -> Result<PathBuf> {
    let profile = players::current_dir(root)?;
    let settings = home::settings(root)?;
    match settings["modpack"][profile_key(&profile)?]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        Some(name) => folder(&profile, name).with_context(|| {
            crate::i18n::now("The selected pack is unavailable. Choose None under Mod pack.")
        }),
        None => Ok(profile),
    }
}

pub(crate) fn record(profile: &Path) -> Result<Value> {
    if split(profile).is_some() {
        let file = profile.join("modpack.json");
        ensure!(players::is_file(&file), "Missing mod pack metadata.");
        let record = home::read_json(&file)?;
        ensure!(
            record["v"] == 1,
            "Update the launcher to use this mod pack."
        );
        Ok(record)
    } else {
        home::read_json(&profile.join("profile.json"))
    }
}

/// Save labels and start slot are local metadata, outside the pack's mod list.
pub(crate) fn edit_record(
    profile: &Path,
    edit: impl FnOnce(&mut Map<String, Value>) -> Result<()>,
) -> Result<()> {
    if split(profile).is_none() {
        return players::edit_profile(profile, edit);
    }
    players::with_edit_lock(profile, || {
        let mut value = record(profile)?;
        edit(
            value
                .as_object_mut()
                .context("Missing mod pack metadata.")?,
        )?;
        home::write_json(&profile.join("modpack.json"), &value)
    })
}

// Only one launcher window can edit this library. Background mod jobs compare the
// entire scope against their original identity before acting.
static EDITOR: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

pub(crate) fn editing(root: &Path) -> Result<PathBuf> {
    let profile = players::current_dir(root)?;
    match &*EDITOR.guard() {
        Some((owner, name)) if owner == &profile => folder(&profile, name),
        _ => Ok(profile),
    }
}

pub(crate) fn saves(ui: &MainWindow, root: &Path) -> Result<PathBuf> {
    saves_for_page(ui.get_page(), root)
}

pub(super) fn saves_for_page(page: Page, root: &Path) -> Result<PathBuf> {
    if page == Page::Saves {
        editing(root)
    } else {
        playing(root)
    }
}

pub(crate) fn enter(ui: &MainWindow, root: &Path, page: Page) -> Result<()> {
    let packs = ui.global::<Packs>();
    let requested = packs.get_open_editor();
    packs.set_open_editor("".into());
    *EDITOR.guard() = None;
    packs.set_editing("".into());
    if !requested.is_empty() && matches!(page, Page::Mods | Page::Saves) {
        let profile = players::current_dir(root)?;
        let dir = folder(&profile, &requested)?;
        let meta = record(&dir)?;
        let name = meta["name"].as_str().unwrap_or(&requested);
        let active = if page == Page::Saves {
            players::active_profile(&dir)?
        } else {
            String::new()
        };
        packs.set_editing(if active.is_empty() {
            name.into()
        } else {
            format!("{name} · {} · {active}", crate::i18n::now("Last run")).into()
        });
        *EDITOR.guard() = Some((profile, requested.to_string()));
    }
    Ok(())
}

pub(crate) fn counts(profile: &Path) -> Result<(usize, usize)> {
    let mut packs = 0;
    let mut saves = players::count_slots(profile)?;
    for dir in players::dirs(&profile.join("modpacks"))? {
        if players::is_file(&dir.join("modpack.json")) {
            packs += 1;
            saves += players::count_slots(&dir)?;
        }
    }
    Ok((packs, saves))
}

pub(crate) fn check_holds(root: &Path, matches: impl Fn(&str) -> bool) -> Result<()> {
    if players::active_dir(root)?.is_none() {
        return Ok(());
    }
    for profile in players::list_profiles(root)? {
        for dir in players::dirs(&profile.dir.join("modpacks"))? {
            if !dir.join("modpack.json").try_exists()? {
                continue;
            }
            let meta = record(&dir)?;
            let held = &meta["build"]["version"];
            ensure!(
                !held.as_str().is_some_and(&matches),
                "{} still uses this build. Prepare the pack on another version before deleting it.",
                meta["name"].as_str().unwrap_or("A mod pack")
            );
        }
    }
    Ok(())
}
