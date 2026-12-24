//! Mod-capable builders read installed source mods from `<cache>/mods`, even though
//! profile pins need those files to play offline. Keep that name as a directory link.
use super::tree;
use crate::{players, storage};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

fn make_link(target: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link)?;
    #[cfg(windows)]
    junction::create(target, link)?;
    Ok(())
}

fn shown(path: &Path) -> String {
    crate::home::display(path)
}

/// Move `from` to the free name `to`; a failure names both.
fn publish(from: &Path, to: &Path) -> Result<()> {
    crate::fsx::rename_new(from, to)
        .with_context(|| format!("Could not move {} to {}", shown(from), shown(to)))
}

/// [`tree::exists`]; a failure names the path.
fn there(path: &Path) -> Result<bool> {
    tree::exists(path).with_context(|| unread(path))
}

fn unread(path: &Path) -> String {
    format!("Could not read {}", shown(path))
}

/// A folder of this change's own, made in `folder`.
fn stage_in(folder: &Path) -> Result<tempfile::TempDir> {
    tempfile::tempdir_in(folder).with_context(|| format!("Could not write to {}", shown(folder)))
}

fn make_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("Could not create {}", shown(path)))
}

fn points_to(link: &Path, target: &Path) -> Result<bool> {
    let raw = fs::read_link(link).with_context(|| unread(link))?;
    let path = link.parent().context("Invalid mod store path.")?.join(raw);
    Ok(crate::fsx::plain(&path) == crate::fsx::plain(target))
}

// Park the original only once the new link is ready. On success, the caller can
// verify any legacy files against the published copy before retiring them.
fn switch_link(
    alias: &Path,
    target: &Path,
    verify: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let cache = alias.parent().context("Invalid builder cache.")?;
    let stage = stage_in(cache)?;
    let next = stage.path().join("next");
    let old = stage.path().join("old");
    make_link(target, &next).with_context(|| format!(
        "The cache at {} must support directory links to keep installed mods with Longshot data.",
        cache.display()
    ))?;
    if !there(alias)? {
        return publish(&next, alias);
    }
    publish(alias, &old)?;
    if let Err(err) = verify(&old).and_then(|()| publish(&next, alias)) {
        if let Err(restore) = publish(&old, alias) {
            let backup = stage.keep().join("old");
            bail!(
                "Could not update the mod store: {err:#}. Restore {}: {restore:#}",
                backup.display()
            );
        }
        return Err(err);
    }
    stage
        .close()
        .with_context(|| format!("Could not retire {}.", old.display()))
}

fn data_store(cache: &Path, data: &Path) -> Result<PathBuf> {
    let target = tree::absolute(data)?.join("mods");
    let alias = tree::absolute(cache)?.join("mods");
    ensure!(
        !target.starts_with(&alias) && !alias.starts_with(&target),
        "Keep the mod store outside the builder cache."
    );
    if there(&target)? {
        players::require_dir(&target)?;
    }
    Ok(target)
}

/// Whether `path` holds the builder's own list of sources, in its format: `{"v": 1, "sources": [{"url", "kind",
/// "name", ...}]}`, with a source in it. A file of that name alone, or an empty list, says nothing.
fn has_builder_sources(path: &Path) -> bool {
    let file = path.join("sources.json");
    if !players::is_file(&file) {
        return false;
    }
    let list = crate::home::read_json(&file).unwrap_or_default();
    list["v"].is_u64()
        && list["sources"].as_array().is_some_and(|sources| {
            !sources.is_empty()
                && sources
                    .iter()
                    .all(|s| ["url", "kind", "name"].iter().all(|key| s[key].is_string()))
        })
}

fn validate_store(path: &Path) -> Result<()> {
    // Only the documented builder store can be adopted. Other directories named
    // mods can contain a player's own material and must stay where they are.
    // A newer builder may keep more in its store than is named here: beside its
    // list of sources, other plain files and folders are the builder's too (#512).
    let builders = has_builder_sources(path);
    for entry in fs::read_dir(path).with_context(|| unread(path))? {
        let entry = entry.with_context(|| unread(path))?;
        let item = entry.path();
        ensure!(
            match entry.file_name().to_str() {
                // defaults.json: the default repositories already added. betas.json: the mods whose betas are
                // offered. gamebanana.json: whether GameBanana is on.
                Some("sources.json" | "defaults.json" | "betas.json" | "gamebanana.json") =>
                    players::is_file(&item),
                // code/: pinned code mods. gamebanana-downloads/: downloads kept between a plan and its install.
                Some(
                    "versions"
                    | "blobs"
                    | "sources"
                    | "media"
                    | "code"
                    | "tmp"
                    | "gamebanana-downloads",
                ) => players::is_dir(&item),
                _ => builders && (players::is_file(&item) || players::is_dir(&item)),
            },
            "Unrecognised mod store: {}",
            crate::home::display(&item)
        );
    }
    Ok(())
}

/// Mod-only commands take `--cache` as the parent of their store. If a user has
/// removed the regenerable cache, they can still browse all installed mods.
pub(crate) fn read_cache(cache: &Path, data: &Path) -> Result<PathBuf> {
    if !there(&cache.join("mods"))? && players::is_dir(&data.join("mods")) {
        validate_store(&data.join("mods"))?;
        Ok(data.to_owned())
    } else {
        Ok(cache.to_owned())
    }
}

/// Call only for a confirmed folder change or an operation that installs mods.
/// Reading the library and measuring storage leave pre-existing caches untouched.
pub(crate) fn ensure(cache: &Path, data: &Path) -> Result<()> {
    let target = data_store(cache, data)?;
    let alias = cache.join("mods");
    make_dir(cache)?;
    if !there(&alias)? {
        if there(&target)? {
            validate_store(&target)?;
        }
        make_dir(&target)?;
        return switch_link(&alias, &target, |_| Ok(()));
    }
    let meta = fs::symlink_metadata(&alias).with_context(|| unread(&alias))?;
    if storage::is_link(&meta) {
        ensure!(
            points_to(&alias, &target)?,
            "The cache links to another mod store."
        );
        players::require_dir(&target)?;
        return Ok(());
    }
    players::require_dir(&alias)?;
    validate_store(&alias)?;
    let cancel = AtomicBool::new(false);
    let same = |old: &Path| -> Result<()> {
        ensure!(
            tree::same(old, &target, &alias, &target, &[], false, &cancel).with_context(
                || format!("Could not compare {} with {}", shown(old), shown(&target))
            )?,
            "Both folders contain different mod stores. Choose another folder."
        );
        Ok(())
    };
    if !there(&target)? {
        make_dir(data)?;
        let stage = stage_in(data)?;
        let copy = stage.path().join("mods");
        tree::copy(
            &alias,
            &copy,
            &target,
            &[],
            &cancel,
            &mut tree::Copies::new(&mut |_| {}),
        )
        .with_context(|| format!("Could not copy {} to {}", shown(&alias), shown(&copy)))?;
        publish(&copy, &target)?;
    }
    switch_link(&alias, &target, |parked| {
        let first = fs::read_dir(parked).and_then(|mut entries| entries.next().transpose());
        if first.with_context(|| unread(parked))?.is_none() {
            Ok(())
        } else {
            same(parked)
        }
    })
}

/// Switch only the builder's known alias. A stale or third-party link is never replaced.
pub(crate) fn repoint(cache: &Path, old_data: &Path, new_data: &Path) -> Result<()> {
    let target = data_store(cache, new_data)?;
    let alias = cache.join("mods");
    if !there(&alias)? {
        if there(&target)? {
            ensure(cache, new_data)?;
        }
        return Ok(());
    }
    // A portable drive can return with a different drive letter. Its previous
    // absolute junction target can be verified even if that volume is offline.
    let old_target = old_data
        .canonicalize()
        .unwrap_or_else(|_| old_data.to_owned())
        .join("mods");
    let check = |path: &Path| -> Result<()> {
        ensure!(
            storage::is_link(&fs::symlink_metadata(path).with_context(|| unread(path))?)
                && points_to(path, &old_target)?,
            "The cache does not link to the previous mod store."
        );
        Ok(())
    };
    if storage::is_link(&fs::symlink_metadata(&alias).with_context(|| unread(&alias))?)
        && points_to(&alias, &target)?
    {
        return Ok(());
    }
    check(&alias)?;
    if there(&target)? {
        validate_store(&target)?;
    }
    make_dir(&target)?;
    switch_link(&alias, &target, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_blobs_and_source_pins_follow_data_across_cache_changes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("data");
        let alias = cache.join("mods");
        fs::create_dir_all(alias.join("blobs/ab"))?;
        fs::write(alias.join("blobs/ab/content"), b"offline mod payload")?;
        fs::write(alias.join("sources.json"), b"synthetic source order")?;
        fs::write(alias.join("defaults.json"), b"synthetic defaults")?;
        fs::write(alias.join("betas.json"), b"synthetic betas")?;
        fs::create_dir_all(alias.join("code/synthetic"))?;
        ensure(&cache, &data)?;
        let other_cache = tmp.path().join("second-cache");
        ensure(&other_cache, &data)?;
        let erased_cache = tmp.path().join("erased-cache");
        assert_eq!(read_cache(&erased_cache, &data)?, data);
        assert!(!erased_cache.exists());
        let source = other_cache.join("mods/sources.json");
        assert_eq!(fs::read(&source)?, b"synthetic source order");
        assert_eq!(
            fs::read(other_cache.join("mods/betas.json"))?,
            b"synthetic betas"
        );
        let moved = tmp.path().join("moved-data");
        fs::rename(&data, &moved)?;
        repoint(&other_cache, &data, &moved)?;
        fs::write(&source, b"changed order")?;
        assert_eq!(fs::read(moved.join("mods/sources.json"))?, b"changed order");
        assert_eq!(
            fs::read(other_cache.join("mods/blobs/ab/content"))?,
            b"offline mod payload"
        );
        Ok(())
    }

    /// What Longshot 4.2's builder leaves in its cache once the player has answered Add mods' first question, before
    /// the launcher has linked the store (#512).
    #[test]
    fn a_store_with_the_gamebanana_choice_is_adopted() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("data");
        let alias = cache.join("mods");
        fs::create_dir_all(alias.join("tmp"))?;
        fs::create_dir_all(alias.join("gamebanana-downloads"))?;
        fs::write(alias.join("gamebanana.json"), b"synthetic choice")?;
        ensure(&cache, &data)?;
        assert!(storage::is_link(&fs::symlink_metadata(&alias)?));
        assert_eq!(
            fs::read(data.join("mods/gamebanana.json"))?,
            b"synthetic choice"
        );
        // The cache cleared: the installed mods are still read, and the next install links the store again.
        let cleared = tmp.path().join("cleared-cache");
        assert_eq!(read_cache(&cleared, &data)?, data);
        ensure(&cleared, &data)?;
        assert_eq!(
            fs::read(cleared.join("mods/gamebanana.json"))?,
            b"synthetic choice"
        );
        Ok(())
    }

    #[test]
    fn a_store_that_cannot_be_reached_is_named() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("file");
        fs::write(&file, b"in the way")?;
        let folder = tmp.path().join("folder");
        for (cache, data) in [(&file, &folder), (&folder, &file)] {
            let error = format!("{:#}", ensure(cache, data).unwrap_err());
            assert!(
                error.starts_with("Could not ") && error.contains(&shown(&file)),
                "{error}"
            );
        }
        Ok(())
    }

    /// #537: an encrypted home folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_store_is_linked_where_the_filesystem_has_no_rename_flags() -> Result<()> {
        crate::fsx::without_rename_flags(|| {
            let tmp = tempfile::tempdir()?;
            let cache = tmp.path().join("cache");
            let data = tmp.path().join("data");
            // A first install, then a store the builder made in its cache first, then the data folder moved.
            ensure(&cache, &data)?;
            assert!(points_to(&cache.join("mods"), &data.join("mods"))?);
            let (cache, data) = (tmp.path().join("cache2"), tmp.path().join("data2"));
            fs::create_dir_all(cache.join("mods/blobs"))?;
            fs::write(cache.join("mods/blobs/one"), b"synthetic mod")?;
            ensure(&cache, &data)?;
            assert_eq!(fs::read(data.join("mods/blobs/one"))?, b"synthetic mod");
            let moved = tmp.path().join("moved");
            fs::rename(&data, &moved)?;
            repoint(&cache, &data, &moved)?;
            assert_eq!(fs::read(cache.join("mods/blobs/one"))?, b"synthetic mod");
            Ok(())
        })
    }

    #[test]
    fn a_newer_builders_files_do_not_stop_its_store() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("data");
        let alias = cache.join("mods");
        fs::create_dir_all(alias.join("later-folder"))?;
        fs::write(
            alias.join("sources.json"),
            br#"{"v": 1, "sources": [{"url": "https://example.invalid/repo.json", "kind": "repo", "name": "Synthetic"}]}"#,
        )?;
        fs::write(alias.join("later.json"), b"synthetic later file")?;
        ensure(&cache, &data)?;
        assert_eq!(
            fs::read(data.join("mods/later.json"))?,
            b"synthetic later file"
        );
        assert!(players::is_dir(&data.join("mods/later-folder")));
        Ok(())
    }

    #[test]
    fn a_players_own_mods_folder_is_refused_and_left_alone() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("data");
        let own = data.join("mods/My mod/notes.txt");
        fs::create_dir_all(own.parent().unwrap())?;
        fs::write(&own, b"the player's own")?;
        let error = ensure(&cache, &data).unwrap_err().to_string();
        assert!(error.contains("My mod"), "{error}");
        assert!(read_cache(&cache, &data).is_err());
        assert!(!tree::exists(&cache.join("mods"))?);
        assert_eq!(fs::read(&own)?, b"the player's own");
        Ok(())
    }

    #[test]
    fn a_sources_file_that_is_not_the_builders_does_not_make_a_store() -> Result<()> {
        for text in [
            "",
            "my notes",
            "[]",
            "{}",
            r#"{"v": 1, "sources": []}"#,
            r#"{"sources": ["a", "b"]}"#,
            r#"{"v": 1, "sources": [{"url": "https://example.invalid"}]}"#,
        ] {
            let tmp = tempfile::tempdir()?;
            let cache = tmp.path().join("cache");
            let data = tmp.path().join("data");
            let own = cache.join("mods");
            fs::create_dir_all(own.join("My mod"))?;
            fs::write(own.join("My mod/notes.txt"), b"the player's own")?;
            fs::write(own.join("sources.json"), text)?;
            assert!(ensure(&cache, &data).is_err(), "{text}");
            assert!(players::is_dir(&own), "{text}");
            assert!(!tree::exists(&data.join("mods"))?, "{text}");
            assert_eq!(fs::read(own.join("My mod/notes.txt"))?, b"the player's own");
        }
        Ok(())
    }

    #[test]
    fn conflicting_existing_stores_remain_intact() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("data");
        for dir in [&cache, &data] {
            fs::create_dir_all(dir.join("mods/versions"))?;
            fs::write(
                dir.join("mods/versions/sample.json"),
                dir.as_os_str().as_encoded_bytes(),
            )?;
        }
        assert!(ensure(&cache, &data).is_err());
        for dir in [&cache, &data] {
            let folder = dir.join("mods");
            assert!(players::is_dir(&folder));
            assert_eq!(
                fs::read(folder.join("versions/sample.json"))?,
                dir.as_os_str().as_encoded_bytes()
            );
        }
        Ok(())
    }
}
