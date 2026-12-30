//! Bulk cleanup enumerates the launcher's own files first. A custom work folder,
//! a registered external installation, and a source dump can all share a drive.
use super::{CACHES, Protected, Protection, Removal, is_link, removal_target};
use crate::{dlss5, game, home, mfg, players};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Cache,
    Version,
    UserData,
    File,
    Preferences,
    /// (Windows) one of the DLSS 5 files the launcher copied ([`dlss5::added`]), removed only while it is still the launcher's
    Dlss5(dlss5::Kind),
    /// (Windows) the launcher's copy of MFG Unlocker ([`mfg::added`]); the copies Play placed beside builds that stay go
    /// with it
    Mfg,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    root: PathBuf,
    include_profiles: bool,
    /// The uninstaller's plan: the launcher's builds stay, as its dialog promises
    keep_versions: bool,
    dlss5: Option<PathBuf>,
    mfg: Option<PathBuf>,
    entries: BTreeMap<PathBuf, Kind>,
}

impl Plan {
    pub fn review(&self) -> String {
        self.entries
            .keys()
            .map(|p| crate::home::display(p))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn execute(self) -> Result<()> {
        players::ensure_idle()?;
        ensure!(
            self == plan_with(
                &self.root,
                self.include_profiles,
                self.keep_versions,
                self.dlss5.as_deref(),
                self.mfg.as_deref()
            )?,
            "The folders changed. Review the list again before removing anything."
        );
        // (the game folders where Play may have placed MFG Unlocker, found before anything is removed)
        let games = if self.entries.values().any(|kind| *kind == Kind::Mfg) {
            game::game_folders(&self.root)?
        } else {
            Vec::new()
        };
        let mut mfg_done = false;
        // (the launcher's settings reset: its file goes, and nothing writes it again after)
        let resets_preferences = self.entries.values().any(|kind| *kind == Kind::Preferences);
        // (a build from source holding its folder: nothing is removed until it is done)
        let mut _locks = Vec::new();
        for (path, kind) in &self.entries {
            if *kind == Kind::Cache && path.ends_with(super::FROM_SOURCE) {
                _locks.extend(super::from_source_locks(path)?);
            }
        }
        crate::diagnostics::close_file();
        // Keep settings until all directory removals succeed so a retry uses the same paths.
        for (path, kind) in &self.entries {
            match kind {
                // Saves the player chose to remove go too, those a version keeps of its own included; kept saves
                // stay, a version's own becoming a profile in the kept profiles folder.
                Kind::Version => game::remove_managed(
                    &self.root,
                    path,
                    if self.include_profiles {
                        game::OwnProfile::Remove
                    } else {
                        game::OwnProfile::Keep
                    },
                )?,
                Kind::Cache | Kind::UserData => {
                    Removal::Directory.execute(path)?;
                }
                Kind::File | Kind::Preferences | Kind::Dlss5(_) | Kind::Mfg => {}
            }
        }
        for (path, kind) in &self.entries {
            match kind {
                Kind::Preferences => home::reset_preferences(&self.root)?,
                Kind::File if path.try_exists()? => Removal::File.execute(path)?,
                Kind::Dlss5(dlss5) => {
                    if let Some(folder) = &self.dlss5 {
                        remove_dlss5(folder, *dlss5)?;
                    }
                }
                // (the copy and every placed one in one go, once, whichever of them the plan lists)
                Kind::Mfg if !mfg_done => {
                    mfg_done = true;
                    if let Some(folder) = &self.mfg {
                        remove_mfg(&games, folder)?;
                        // (a copy added again is asked about once more at a start, as after Settings' Remove; a reset of
                        // the settings takes that record with its file, which must not be written again: #382 F1)
                        if !resets_preferences
                            && let Err(error) = game::mfg_streamline::forget(&self.root)
                        {
                            eprintln!("MFG Unlocker: {error:#}");
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// kind's DLSS 5 file removed, once a full check says it is still the launcher's copy; one put there by hand since (or
/// changed) is the player's, and stays
fn remove_dlss5(folder: &Path, kind: dlss5::Kind) -> Result<()> {
    let _work = dlss5::exclusive().context("Could not lock the DLSS 5 files.")?;
    match dlss5::remove(folder, kind) {
        Ok(()) | Err(dlss5::Failure::Refused(_) | dlss5::Failure::InTheWay(_)) => Ok(()),
        Err(dlss5::Failure::Failed(error)) => Err(error).context("Could not remove a DLSS 5 file."),
    }
}

/// The launcher's copy of MFG Unlocker removed, after the copies Play placed in games (the builds that stay) are taken
/// away; a file there that is not the launcher's stays
fn remove_mfg(games: &[PathBuf], folder: &Path) -> Result<()> {
    let _work = mfg::exclusive();
    if let Some((game, error)) = mfg::take_away_from(games).into_iter().next() {
        return Err(error).with_context(|| {
            format!(
                "Could not take MFG Unlocker away from {}.",
                home::display(game.as_path())
            )
        });
    }
    mfg::remove(folder)
        .map(|_| ())
        .map_err(|error| anyhow::anyhow!("Could not remove the MFG Unlocker file: {error}"))
}

pub fn plan(root: &Path, include_profiles: bool) -> Result<Plan> {
    plan_with(
        root,
        include_profiles,
        false,
        dlss5::folder().as_deref(),
        mfg::folder().as_deref(),
    )
}

/// The uninstaller's "also remove launcher data": the caches and settings, never profiles, save backups or builds.
pub fn plan_for_uninstall(root: &Path) -> Result<Plan> {
    plan_with(
        root,
        false,
        true,
        dlss5::folder().as_deref(),
        mfg::folder().as_deref(),
    )
}

/// The plan, with the DLSS 5 files' folder and MFG Unlocker's (none: none on this system)
fn plan_with(
    root: &Path,
    include_profiles: bool,
    keep_versions: bool,
    dlss5: Option<&Path>,
    mfg: Option<&Path>,
) -> Result<Plan> {
    let anchor = root.canonicalize()?;
    ensure!(
        anchor.parent().is_some(),
        "The launcher home cannot be a drive root for cleanup."
    );
    for key in ["HOME", "USERPROFILE"] {
        if let Some(user) = home::variable(key).and_then(|path| path.canonicalize().ok()) {
            ensure!(
                !user.starts_with(&anchor),
                "The launcher home cannot contain your user folder for cleanup."
            );
        }
    }
    let (preferences_file, settings) = home::preferences_file(root)?;
    let protected = Protected::gather(root, Protection::Bulk)?;
    let mut entries = BTreeMap::new();
    let mut add = |base: &Path, name: &Path, kind: Kind| -> Result<()> {
        let path = base.join(name);
        let Some(actual) = removal_target(base, name)? else {
            return Ok(());
        };
        let player = (kind == Kind::UserData).then_some(actual.as_path());
        let version = (kind == Kind::Version).then_some(path.as_path());
        if protected.blocks(&actual, player, version) {
            return Ok(());
        }
        let meta = fs::symlink_metadata(&path)?;
        let file = matches!(kind, Kind::File | Kind::Preferences);
        if !is_link(&meta) && ((file && meta.is_file()) || (!file && meta.is_dir())) {
            entries.insert(path, kind);
        }
        Ok(())
    };
    for work in super::work_folders(root, &settings) {
        for cache in CACHES {
            add(&work, Path::new(cache.subdir), Kind::Cache)?;
        }
        for name in [
            "longshot-builder/tools",
            "longshot-builder/sources",
            "longshot-builder/runtimes",
        ] {
            add(&work, Path::new(name), Kind::Cache)?;
        }
    }
    for version in protected.versions.iter().filter(|_| !keep_versions) {
        if let (Some(library), Some(name)) = (version.parent(), version.file_name()) {
            add(library, Path::new(name), Kind::Version)?;
        }
    }
    for name in ["builder-data", "logs"] {
        add(root, Path::new(name), Kind::Cache)?;
    }
    add(root, Path::new("longshot.png"), Kind::File)?;
    let data = home::data_folder(root, &settings);
    // Profiles kept on another drive still need their configured location on the next start.
    if include_profiles || data == root {
        let name = preferences_file
            .file_name()
            .context("Missing settings file name.")?;
        add(root, Path::new(name), Kind::Preferences)?;
    }
    if include_profiles {
        add(&data, Path::new("profiles"), Kind::UserData)?;
        let backups = players::backup_root(root)?;
        add(
            backups.parent().context("Missing backup parent.")?,
            Path::new("save-backups"),
            Kind::UserData,
        )?;
        add(root, Path::new("save-backups"), Kind::UserData)?;
    }
    // (outside the launcher's home: only the copies the launcher placed, never a file the player put there by hand)
    if let Some(folder) = dlss5 {
        for (kind, path) in dlss5::added(folder) {
            entries.insert(path, Kind::Dlss5(kind));
        }
    }
    // (MFG Unlocker: the launcher's copy, and the copies Play placed beside builds, by their records: also when the copy
    // itself is gone, as after a Remove that could not take one of them away)
    if let Some(folder) = mfg {
        if let Some((path, _)) = mfg::added(folder) {
            entries.insert(path, Kind::Mfg);
        }
        for game in mfg::placed_in(&game::game_folders(root)?) {
            entries.insert(game.join(mfg::PROXY), Kind::Mfg);
        }
    }
    Ok(Plan {
        root: root.into(),
        include_profiles,
        keep_versions,
        dlss5: dlss5.map(Path::to_owned),
        mfg: mfg.map(Path::to_owned),
        entries,
    })
}

pub fn bind(ui: &crate::MainWindow, root: &Path) {
    super::mods::bind(ui, root);
    use crate::Preferences;
    use slint::ComponentHandle;
    use std::{cell::RefCell, rc::Rc};

    let reviewed = Rc::new(RefCell::new(None));
    let stored = Rc::clone(&reviewed);
    let cleanup_root = root.to_owned();
    let (weak, root) = (ui.as_weak(), root.to_owned());
    ui.global::<Preferences>()
        .on_review_removal(move |profiles| {
            let Some(ui) = weak.upgrade() else { return };
            let prefs = ui.global::<Preferences>();
            stored.borrow_mut().take();
            prefs.set_removal_list("".into());
            match plan(&root, profiles) {
                Ok(plan) => {
                    prefs.set_removal_list(plan.review().into());
                    *stored.borrow_mut() = Some(plan);
                }
                Err(error) => prefs.set_status(error.to_string().into()),
            }
        });
    let weak = ui.as_weak();
    ui.global::<Preferences>().on_remove_reviewed(move || {
        let Some(ui) = weak.upgrade() else { return };
        if crate::busy(&ui) || ui.global::<crate::Game>().get_playing() {
            return;
        }
        let Some(plan) = reviewed.borrow_mut().take() else {
            return;
        };
        let prefs = ui.global::<Preferences>();
        prefs.set_cleaning(true);
        prefs.set_status(crate::i18n::now("Removing the listed launcher data…").into());
        let weak = ui.as_weak();
        let settings_path = cleanup_root.join(crate::home::SETTINGS_FILE);
        std::thread::spawn(move || {
            let result = plan.execute();
            // Even if cleanup fails on a later item after deleting launcher-settings.json,
            // suppress geometry writes so closing the launcher never recreates deleted preferences (#382 F1).
            if result.is_ok() || !settings_path.exists() {
                crate::window_events::suppress_geometry_persistence();
            }
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let prefs = ui.global::<Preferences>();
                prefs.set_cleaning(false);
                prefs.set_removal_list("".into());
                match result {
                    Ok(()) => ui.invoke_request_exit(),
                    Err(error) => prefs.set_status(format!("{error:#}").into()),
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_excludes_originals_external_builds_and_profiles_by_default() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        let work = tmp.path().join("work");
        let source = work.join("longshot-builder/store/game.nup");
        fs::create_dir_all(source.parent().unwrap())?;
        fs::write(&source, b"fixture")?;
        crate::players::initialize(&root)?;
        fs::create_dir_all(root.join("logs"))?;
        fs::create_dir_all(work.join("longshot-builder/work"))?;
        home::write_json(
            &root.join(home::SETTINGS_FILE),
            &json!({"format":2, "work":work}),
        )?;
        home::write_json(
            &root.join("builds.json"),
            &json!({"format":1, "builds":[{"nup":source}]}),
        )?;
        let keep = plan(&root, false)?;
        assert!(!keep.entries.contains_key(source.parent().unwrap()));
        assert!(!keep.entries.contains_key(&root.join("profiles")));
        assert!(keep.entries.contains_key(&root.join("logs")));
        assert!(
            keep.entries
                .contains_key(&work.join("longshot-builder/work"))
        );
        assert!(
            plan(&root, true)?
                .entries
                .contains_key(&root.join("profiles"))
        );
        Ok(())
    }
    #[test]
    fn external_player_data_survives_cache_cleanup_and_default_bulk_removal() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("control");
        let cache = tmp.path().join("prior-cache");
        let store = cache.join("longshot-builder/store");
        let data = store.join("player-data");
        home::patch_settings(&root, &json!({"dataFolder":data,"work":cache}))?;
        players::initialize(&root)?;
        fs::create_dir_all(data.join("mods/example"))?;
        fs::write(data.join("mods/example/pinned"), b"installed mod")?;
        fs::create_dir_all(root.join("profiles/older"))?;
        fs::create_dir_all(root.join("logs"))?;
        let snapshot = super::super::measure(&root)?;
        assert!(
            snapshot
                .rows
                .iter()
                .any(|row| row.path == data.join("mods") && row.group == "Your data")
        );
        assert!(
            snapshot
                .rows
                .iter()
                .any(|row| row.path == data.join("profiles"))
        );
        let entries = plan(&root, false)?.entries;
        assert!(entries.contains_key(&root.join("logs")));
        for kept in [
            &store,
            &data.join("profiles"),
            &root.join(home::SETTINGS_FILE),
        ] {
            assert!(!entries.contains_key(kept));
        }
        assert!(super::super::clear(&root, "longshot-builder/store", &store).is_err());
        let reviewed = plan(&root, true)?.entries;
        assert!(reviewed.contains_key(&data.join("profiles")));
        assert!(!reviewed.contains_key(&root.join("profiles")));
        assert!(!reviewed.contains_key(&store));
        assert_eq!(
            fs::read(data.join("mods/example/pinned"))?,
            b"installed mod"
        );
        Ok(())
    }

    #[test]
    fn remove_everything_takes_the_launchers_dlss5_copies_and_leaves_the_players() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        crate::players::initialize(&root)?;
        let ngx = tmp.path().join("local/Longshot/ngx");
        let chosen = tmp.path().join("chosen.dll");
        let mut bytes = vec![3u8; 2 << 20];
        bytes[..2].copy_from_slice(b"MZ");
        fs::write(&chosen, &bytes)?;
        let placed = dlss5::install(
            &chosen,
            &ngx,
            |_| dlss5::NvidiaCheck::DlssModel,
            |_| {},
            dlss5::FP16_KNOWN,
            None,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        // (the FP16 place holds a file put there by hand: the player's)
        let by_hand = dlss5::place(&ngx, dlss5::Kind::Fp16);
        fs::create_dir_all(by_hand.parent().unwrap())?;
        fs::write(&by_hand, &bytes)?;

        let reviewed = plan_with(&root, false, false, Some(&ngx), None)?;
        assert_eq!(reviewed.dlss5.as_deref(), Some(ngx.as_path()));
        assert_eq!(
            reviewed.entries.get(&placed.path),
            Some(&Kind::Dlss5(dlss5::Kind::Nvidia))
        );
        assert!(!reviewed.entries.contains_key(&by_hand));
        assert!(reviewed.review().contains("nvngx_dlssnr.dll"));
        assert!(
            !plan_with(&root, false, false, None, None)?
                .entries
                .contains_key(&placed.path)
        );

        remove_dlss5(&ngx, dlss5::Kind::Nvidia)?;
        remove_dlss5(&ngx, dlss5::Kind::Fp16)?;
        assert!(!placed.path.exists() && by_hand.is_file() && chosen.is_file());
        Ok(())
    }

    #[test]
    fn remove_everything_takes_the_launchers_mfg_unlocker_copy() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        crate::players::initialize(&root)?;
        let folder = tmp.path().join("local/Longshot/mfg");
        fs::create_dir_all(&folder)?;
        let copy = folder.join(mfg::FILE_NAME);
        fs::write(&copy, b"MZ the launcher's copy")?;
        let reviewed = plan_with(&root, false, false, None, Some(&folder))?;
        assert_eq!(reviewed.mfg.as_deref(), Some(folder.as_path()));
        assert_eq!(reviewed.entries.get(&copy), Some(&Kind::Mfg));
        assert!(reviewed.review().contains(mfg::FILE_NAME));
        assert!(
            !plan_with(&root, false, false, None, None)?
                .entries
                .contains_key(&copy)
        );
        remove_mfg(&[], &folder)?;
        assert!(!copy.exists() && !folder.exists());
        Ok(())
    }

    #[test]
    fn a_version_location_record_that_cant_be_read_stops_the_mfg_unlocker_plan() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        players::initialize(&root)?;
        assert!(game::game_folders(&root)?.is_empty());
        // (a record of a version in another folder: unreadable, so that version can't be listed)
        let locations = root.join("version-locations");
        fs::create_dir_all(&locations)?;
        fs::write(locations.join("0123.json"), b"{ not a record")?;
        assert!(game::game_folders(&root).is_err());
        let folder = tmp.path().join("local/Longshot/mfg");
        assert!(plan_with(&root, false, true, None, Some(&folder)).is_err());
        // (without MFG Unlocker the plan does not list game folders, so it is not stopped)
        assert!(plan_with(&root, false, true, None, None).is_ok());
        // (a record that reads, naming a folder that can't be looked at: an error that is not "not found", as an access
        // refused is. On Windows a name it refuses; elsewhere a path through a file)
        let refused = if cfg!(windows) {
            PathBuf::from("C:\\bad<name>")
        } else {
            fs::write(tmp.path().join("a-file"), b"")?;
            tmp.path().join("a-file").join("folder")
        };
        fs::write(
            locations.join("0123.json"),
            serde_json::json!({"format": 1, "folder": refused.to_string_lossy(), "owner": "x"})
                .to_string(),
        )?;
        let error =
            game::game_folders(&root).expect_err("a folder that can't be looked at is reported");
        assert!(
            format!("{error:#}").contains(&*refused.to_string_lossy()),
            "{error:#}"
        );
        // (one that is JSON but names no folder as text: damaged, so an error that names it)
        for damaged in [
            serde_json::json!({}),
            serde_json::json!({"format": 1, "folder": 42}),
        ] {
            fs::write(locations.join("0123.json"), damaged.to_string())?;
            let error = game::game_folders(&root).expect_err("a record with no folder is reported");
            assert!(format!("{error:#}").contains("0123.json"), "{error:#}");
        }
        // (one whose folder is gone: not there, so not an error)
        fs::write(
            locations.join("0123.json"),
            serde_json::json!({"format": 1, "folder": tmp.path().join("gone").to_string_lossy(), "owner": "x"})
                .to_string(),
        )?;
        assert!(game::game_folders(&root)?.is_empty());
        Ok(())
    }

    /// A copy Play placed in game, as its record holds it
    fn placed_copy(game: &Path) -> Result<PathBuf> {
        fs::create_dir_all(game)?;
        let placed = game.join(mfg::PROXY);
        fs::write(&placed, b"MZ the copy Play placed")?;
        let entry = dlss5::Entry::of(&placed, None)?;
        fs::write(
            game.join(mfg::RECORD),
            format!("{}={}\n", mfg::PROXY, entry.line()),
        )?;
        Ok(placed)
    }

    #[test]
    fn remove_everything_also_cleans_a_version_whose_builder_cant_be_checked() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        players::initialize(&root)?;
        // (a version folder with no builder program and no record of its own: the version list leaves it out)
        let game = root
            .join("versions")
            .join("half-removed")
            .join("builds/default");
        let placed = placed_copy(&game)?;
        assert_eq!(game::game_folders(&root)?, std::slice::from_ref(&game));
        let folder = tmp.path().join("local/Longshot/mfg");
        let reviewed = plan_with(&root, false, true, None, Some(&folder))?;
        assert_eq!(reviewed.entries.get(&placed), Some(&Kind::Mfg));
        reviewed.execute()?;
        assert!(!placed.exists() && !game.join(mfg::RECORD).exists());
        Ok(())
    }

    #[test]
    fn a_recorded_version_folder_through_a_link_is_left_out() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        players::initialize(&root)?;
        let real = tmp.path().join("library/real");
        placed_copy(&real.join("builds/default"))?;
        placed_copy(&real.join("inner/builds/default"))?;
        let link = tmp.path().join("library/link");
        #[cfg(windows)]
        junction::create(&real, &link)?;
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(&real, &link)?;
        let locations = root.join("version-locations");
        fs::create_dir_all(&locations)?;
        // (a stale record whose folder is now a link: the version scan never follows it, nor does this list)
        fs::write(
            locations.join("0123.json"),
            serde_json::json!({"format": 1, "folder": link.to_string_lossy(), "owner": "x"})
                .to_string(),
        )?;
        assert!(game::game_folders(&root)?.is_empty());
        // (and one through a linked folder above it)
        fs::write(
            locations.join("0123.json"),
            serde_json::json!({"format": 1, "folder": link.join("inner").to_string_lossy(), "owner": "x"})
                .to_string(),
        )?;
        assert!(game::game_folders(&root)?.is_empty());
        Ok(())
    }

    #[test]
    fn remove_everything_takes_the_copies_play_placed_also_when_the_launchers_copy_is_gone()
    -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("launcher");
        players::initialize(&root)?;
        let version = root.join("versions").join("nightly-1-mfg");
        game::fake_listed_version(&version, "nightly-1-mfg")?;
        let game = version.join("builds/default");
        let other = version.join("builds/other");
        fs::create_dir_all(&other)?;
        // (a copy Play placed, as its record holds it; and the player's own winmm.dll in another build)
        let placed = game.join(mfg::PROXY);
        fs::write(&placed, b"MZ the copy Play placed")?;
        let entry = dlss5::Entry::of(&placed, None)?;
        fs::write(
            game.join(mfg::RECORD),
            format!("{}={}\n", mfg::PROXY, entry.line()),
        )?;
        let players_own = other.join(mfg::PROXY);
        fs::write(&players_own, b"MZ the player's own")?;
        // (the launcher's copy itself is gone, as after a Remove that could not take a placed one away)
        let folder = tmp.path().join("local/Longshot/mfg");
        // (the record that Streamline's dialog opened once: the settings' reset takes it with the file)
        crate::home::patch_settings(&root, &json!({ game::mfg_streamline::ASKED: true }))?;
        let reviewed = plan_with(&root, false, true, None, Some(&folder))?;
        assert_eq!(reviewed.entries.get(&placed), Some(&Kind::Mfg));
        assert!(!reviewed.entries.contains_key(&players_own));
        let settings = root.join(crate::home::SETTINGS_FILE);
        assert_eq!(reviewed.entries.get(&settings), Some(&Kind::Preferences));
        reviewed.execute()?;
        assert!(!placed.exists() && !game.join(mfg::RECORD).exists());
        // Removed settings stay removed: nothing writes them again after the reset (#382 F1).
        assert!(!settings.exists());
        assert!(players_own.is_file(), "the player's file stays");
        assert!(
            !plan_with(&root, false, true, None, Some(&folder))?
                .entries
                .values()
                .any(|kind| *kind == Kind::Mfg)
        );
        Ok(())
    }

    #[test]
    fn cache_cleanup_keeps_installed_versions_when_work_and_library_overlap() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        crate::players::initialize(home)?;
        let version = home.join("versions/test-release");
        let store = version.join("longshot-builder/store");
        fs::create_dir_all(&store)?;
        let builder = if cfg!(windows) {
            "Longshot.exe"
        } else {
            "Longshot.x86_64"
        };
        fs::write(version.join(builder), b"synthetic builder")?;
        let keep = store.join("fixture");
        fs::write(&keep, b"synthetic cache in installed version")?;
        crate::home::patch_settings(home, &json!({"work":version}))?;
        assert!(super::super::clear(home, "longshot-builder/store", &store).is_err());
        assert!(super::super::after_build(home, false).is_err());
        assert_eq!(fs::read(keep)?, b"synthetic cache in installed version");
        let entries = plan(home, false)?.entries;
        assert!(!entries.contains_key(&store));
        assert!(entries.contains_key(&version));
        Ok(())
    }

    #[test]
    fn the_uninstallers_cleanup_keeps_builds_profiles_and_save_backups() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        crate::players::initialize(home)?;
        let version = home.join("versions/test-release");
        fs::create_dir_all(&version)?;
        let builder = if cfg!(windows) {
            "Longshot.exe"
        } else {
            "Longshot.x86_64"
        };
        fs::write(version.join(builder), b"synthetic builder")?;
        fs::create_dir_all(home.join("logs"))?;
        assert!(plan(home, false)?.entries.contains_key(&version));
        let uninstall = plan_for_uninstall(home)?;
        assert!(!uninstall.entries.contains_key(&version));
        assert!(!uninstall.entries.contains_key(&home.join("profiles")));
        assert!(uninstall.entries.contains_key(&home.join("logs")));
        uninstall.execute()?;
        assert!(version.join(builder).is_file());
        assert!(!home.join("logs").exists());
        Ok(())
    }
}
