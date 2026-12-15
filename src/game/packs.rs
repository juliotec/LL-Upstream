//! Invoke the builder that owns each version. Even the compatibility answers
//! come from the builder, including versions compiled from source.
use super::{
    builder_cli::{self, Invoke},
    info,
    process::{self, Cancel, Context as Builder},
    versions::{self, Version},
};
use crate::{mods, players};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The executable that answered a compatibility query. A local rebuild can
/// replace it without touching version.json, its size or even its mtime.
#[derive(Clone, Debug, PartialEq, Eq, Ord, PartialOrd)]
pub(crate) struct BuilderStamp {
    path: PathBuf,
    file: (u64, u64),
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(windows)]
    changed: i64,
}

// Restoring the last-write time after a rewrite still updates ChangeTime.
#[cfg(windows)]
fn change_time(file: &std::fs::File) -> Option<i64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_BASIC_INFO::default();
    // The open handle and the matching FileBasicInfo buffer live throughout the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    (ok != 0).then_some(info.ChangeTime)
}

impl BuilderStamp {
    pub(crate) fn in_folder(folder: &Path) -> Option<Self> {
        Self::read(&folder.join(process::executable()))
    }

    fn read(exe: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(unix)]
        let meta = std::fs::symlink_metadata(exe).ok()?;
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            };
            // Read all attributes from the same file, without following a junction or symlink.
            std::fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(exe)
                .ok()?
        };
        #[cfg(windows)]
        let meta = file.metadata().ok()?;
        if !meta.is_file() || crate::fsx::is_link(&meta) {
            return None;
        }
        #[cfg(unix)]
        let (volume, index, _) = crate::storage::file_identity(exe, &meta)?;
        #[cfg(windows)]
        let (volume, index, _) = crate::storage::handle_identity(&file)?;
        Some(Self {
            path: exe.to_owned(),
            file: (volume, index),
            size: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
            #[cfg(windows)]
            changed: change_time(&file)?,
        })
    }

    pub(super) fn remember(&self, pack: &Path, version: &Version) -> Result<()> {
        crate::modpacks::edit_record(pack, |meta| {
            self.validate(Some(&version.folder))?;
            meta.insert("version".into(), version.id.clone().into());
            Ok(())
        })
    }

    pub(super) fn validate(&self, folder: Option<&Path>) -> Result<()> {
        ensure!(
            self.current(folder),
            "The builder changed during the compatibility check."
        );
        Ok(())
    }

    pub(crate) fn current(&self, folder: Option<&Path>) -> bool {
        folder.is_none_or(|dir| self.path.parent() == Some(dir))
            && Self::read(&self.path).as_ref() == Some(self)
    }
}

// Release ordering comes from the same tag parsers as the update picker.
fn newest(v: &Version) -> (bool, (u64, u64, u64)) {
    let stable = crate::update::channel_order(&v.tag, "stable", 3);
    (
        stable.is_some(),
        stable
            .or_else(|| crate::update::channel_order(&v.tag, "nightly", 3))
            .unwrap_or_default(),
    )
}

fn pack_builder(ctx: &Builder, mut versions: Vec<Version>) -> Result<Version> {
    versions.sort_by_key(|v| std::cmp::Reverse(newest(v)));
    versions
        .into_iter()
        .find(|v| {
            let exe = v.folder.join(process::executable());
            builder_cli::can(ctx, &exe, "modpack").unwrap_or(false)
        })
        .context("Install a Longshot version with mod pack support first.")
}

pub(crate) fn add_source(home: &Path, profile: &Path, url: &str, key: &str) -> Result<()> {
    let ctx = Builder::for_profile(home, profile)?;
    let version = pack_builder(&ctx, versions::listed(home)?)?;
    let _changing = mods::changing_sources();
    mods::query(
        ctx.mod_command(&version.folder.join(process::executable()))?,
        &["source", "add", url, "--yes", "--accept-key", key],
    )?;
    Ok(())
}

pub(crate) fn command(home: &Path, profile: &Path, words: &[String]) -> Result<Value> {
    let ctx = Builder::for_profile(home, profile)?;
    let cache = ctx.mod_cache()?;
    let version = pack_builder(&ctx, versions::listed(home)?)?;
    let mut cmd = builder_cli::invoke(
        &ctx,
        &version.folder.join(process::executable()),
        Invoke::Modpack,
    )?;
    cmd.env("LONGSHOT_CACHE", cache);
    // (it reads every repository again and writes their list back, as a refresh of the Mods page's does)
    let _changing = words
        .iter()
        .any(|w| w == "--refresh")
        .then(mods::changing_sources);
    Ok(mods::query(cmd, &words.iter().map(String::as_str).collect::<Vec<_>>())?.0)
}

fn fits(home: &Path, profile: &Path, builder: &BuilderStamp) -> Result<String> {
    let exe = &builder.path;
    let ctx = Builder::for_scope(home, profile)?;
    let mut cmd = builder_cli::invoke(&ctx, exe, Invoke::Fits)?;
    cmd.env("LONGSHOT_CACHE", ctx.mod_cache()?);
    // Asking without a release tag uses this binary's API, even for source builds.
    let (doc, _) = mods::query(cmd, &[])?;
    builder.validate(None)?;
    let row = &doc["versions"][0];
    if row["fits"] == true {
        return Ok(String::new());
    }
    Ok(row["reason"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("This version cannot play the pack.")
        .into())
}

pub(super) fn require_fit(home: &Path, profile: &Path, version: &Version) -> Result<BuilderStamp> {
    require_builder_fit(home, profile, &version.folder.join(process::executable()))
}

pub(super) fn require_builder_fit(home: &Path, profile: &Path, exe: &Path) -> Result<BuilderStamp> {
    let builder = BuilderStamp::read(exe).context("The installed builder is unavailable.")?;
    let why = fits(home, profile, &builder)?;
    ensure!(why.is_empty(), "{why}");
    Ok(builder)
}

pub(crate) struct FitAnswer {
    pub builder: Option<BuilderStamp>,
    pub tag: String,
    pub reason: String,
}

pub(crate) fn reasons(home: &Path, profile: &Path) -> Result<BTreeMap<String, FitAnswer>> {
    Ok(versions::listed(home)?
        .iter()
        .map(|v| {
            let builder = BuilderStamp::in_folder(&v.folder);
            let reason = builder
                .as_ref()
                .context("The installed builder is unavailable.")
                .and_then(|builder| fits(home, profile, builder))
                .unwrap_or_else(|e| format!("Cannot check this version. {e}"));
            (
                v.id.clone(),
                FitAnswer {
                    builder,
                    tag: v.tag.clone(),
                    reason,
                },
            )
        })
        .collect())
}

fn download_info(url: &str, tag: &str) -> Result<Value> {
    let mut bytes = Vec::new();
    crate::update::open(url)?
        .into_reader()
        .take(65537)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "Version information is too large.");
    let mut info: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        info["version"]
            .as_str()
            .is_some_and(|v| v.trim_start_matches('v') == tag.trim_start_matches('v'))
            && info["api"].is_string()
            && info["features"].is_array(),
        "Wrong version information."
    );
    info["version"] = tag.into();
    Ok(info)
}

// This is advisory. A missing release asset leaves the builder with the range alone.
// Always ask the actual binary again once the version is installed.
pub(crate) fn available(home: &Path, pack: &Path) -> Result<Vec<(String, String, bool)>> {
    let Some(catalog) = super::CATALOG.read().unwrap().clone() else {
        return Ok(vec![]);
    };
    let installed = versions::listed(home)?;
    let mut tags = catalog.versions();
    tags.retain(|t| super::selectable_release(t) && !installed.iter().any(|v| v.tag == *t));
    tags.dedup();
    if tags.is_empty() {
        return Ok(vec![]);
    }
    let ctx = Builder::for_scope(home, pack)?;
    let version = pack_builder(&ctx, installed)?;
    let mut cmd = builder_cli::invoke(
        &ctx,
        &version.folder.join(process::executable()),
        Invoke::Fits,
    )?;
    cmd.env("LONGSHOT_CACHE", ctx.mod_cache()?);
    let cache = ctx.cache.join("version-info");
    std::fs::create_dir_all(&cache)?;
    players::require_dir(&cache)?;
    for tag in &tags {
        let Some(url) = catalog.version_info.get(tag) else {
            continue;
        };
        if !versions::valid_name(tag) {
            continue;
        }
        let path = cache.join(format!("{tag}.json"));
        if !players::is_file(&path) {
            let Ok(info) = download_info(url, tag) else {
                continue;
            };
            crate::home::write_json(&path, &info)?;
        }
        cmd.arg("--version-info").arg(path);
    }
    let (doc, _) = mods::query(cmd, &["--versions", &tags.join(",")])?;
    Ok(doc["versions"]
        .as_array()
        .context("Missing versions.")?
        .iter()
        .filter_map(|r| {
            let tag = r["version"].as_str()?;
            // Missing release metadata is advisory. An installed builder
            // must give a positive answer before we select it.
            let fits = &r["fits"];
            let installable = fits == true || fits.is_null();
            let reason = if fits == true {
                ""
            } else {
                r["reason"].as_str().unwrap_or("Compatibility unknown")
            };
            Some((tag.to_owned(), reason.to_owned(), installable))
        })
        .collect())
}

pub(crate) fn space_warning(home: &Path, pack: &Path) -> Result<String> {
    let version = versions::for_profile(home, pack)?;
    let ctx = Builder::for_scope(home, pack)?;
    let space = super::requirements::BuildSpace::inspect(&ctx.cache, &version.folder);
    Ok(if space.below_estimate() {
        format!("A game build can take several GiB. {}", space.available())
    } else {
        String::new()
    })
}

pub(crate) fn select_version(home: &Path, pack: &Path) -> Result<()> {
    let (parent, _) = crate::modpacks::split(pack).context("Select a pack.")?;
    let metadata = crate::modpacks::record(pack)?;
    let preferred = versions::for_profile(home, parent)?;
    let mut choices = versions::listed(home)?;
    let chosen = metadata["version"]
        .as_str()
        .and_then(|key| versions::named(&choices, key))
        .map(|v| v.id.clone());
    choices.sort_by_key(|v| {
        (
            chosen.as_ref() != Some(&v.id),
            v.id != preferred.id,
            std::cmp::Reverse(newest(v)),
        )
    });
    for version in choices {
        if let Ok(builder) = require_fit(home, pack, &version) {
            return builder.remember(pack, &version);
        }
    }
    anyhow::bail!(crate::i18n::now(
        "None of your installed versions can play this pack. Install a compatible version."
    ))
}

pub(crate) fn grants(
    home: &Path,
    pack: &Path,
    approve: Option<&[mods::trust::Grant]>,
) -> Result<Vec<mods::trust::Grant>> {
    let exe = versions::for_profile(home, pack)?
        .folder
        .join(process::executable());
    if let Some(approved) = approve {
        mods::trust::approve_all(home, &exe, pack, approved)?;
    }
    mods::trust::pending(home, &exe, pack)
}

pub(crate) fn prepare(home: &Path, pack: &Path) -> Result<()> {
    let (parent, _) = crate::modpacks::split(pack).context("Select a pack.")?;
    let old = crate::modpacks::record(pack)?;
    let version = versions::for_profile(home, pack)?;
    let builder = require_fit(home, pack, &version)?;
    let exe = version.folder.join(process::executable());
    let scope = Builder::for_scope(home, pack)?;
    players::ensure_paths_idle(&[pack, parent])?;
    let parent = Builder::for_profile(home, parent)?;
    scope.prepare_mod_store()?;
    let cancel = Cancel::default();
    let found = info::describe(&scope, &version.folder, info::PLAY_TIMEOUT, &cancel)?;
    versions::modules::prepare_play_on(&parent, &version, found.can("streamline"), cfg!(windows))?;
    let cmd = builder_cli::invoke(&scope, &exe, Invoke::PreparePack)?;
    builder.validate(None)?;
    process::run(cmd, "done", &cancel, &mut |_, _| {})?.checked_build()?;
    if old["build"] != crate::modpacks::record(pack)?["build"] {
        release_build(home, &old);
    }
    Ok(())
}

fn holds(meta: &Value, version: &Version, stamp: &str) -> bool {
    let build = &meta["build"];
    build["version"]
        .as_str()
        .is_some_and(|key| version.matches_hold(key))
        && build["stamp"] == stamp
}

fn build<'a>(versions: &'a [Version], meta: &Value) -> Option<(&'a Version, String)> {
    let tag = meta["build"]["version"].as_str()?;
    let stamp = meta["build"]["stamp"].as_str()?;
    if !valid_stamp(stamp) {
        return None;
    }
    let version = versions::named(versions, tag)?;
    Some((version, stamp.into()))
}

fn valid_stamp(s: &str) -> bool {
    s == "default" || s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Count holders once for this list, and walk only the builds shown here.
pub(crate) fn build_sizes(root: &Path, rows: &[Value]) -> Result<Vec<Option<u64>>> {
    if !rows.iter().any(|row| row["build"].is_object()) {
        return Ok(vec![None; rows.len()]);
    }
    let versions = versions::listed(root)?;
    let key = |meta: &Value| {
        let (v, stamp) = build(&versions, meta)?;
        Some(v.folder.join("builds").join(stamp))
    };
    let mut shares = BTreeMap::new();
    for profile in players::list_profiles(root)? {
        if let Some(version) = versions::current(&versions, &profile.file) {
            *shares
                .entry(version.folder.join("builds/default"))
                .or_insert(0_u64) += 1;
        }
        for pack in players::dirs(&profile.dir.join("modpacks"))? {
            if let Ok(meta) = crate::modpacks::record(&pack)
                && let Some(path) = key(&meta)
            {
                *shares.entry(path).or_default() += 1;
            }
        }
    }
    let mut measured = BTreeMap::new();
    Ok(rows
        .iter()
        .map(|row| {
            let path = key(row)?;
            *measured.entry(path.clone()).or_insert_with(|| {
                if !players::is_dir(path.parent()?) || !players::is_dir(&path) {
                    return None;
                }
                Some(crate::storage::folder_bytes(&path)? / shares.get(&path).copied().unwrap_or(1))
            })
        })
        .collect())
}

// Only a generated, matching, non-default code build can go. A profile has
// no saved stamp, so ask this installation's builder for its actual folder.
// Any failed probe, lock or ownership check leaves the files alone.
pub(crate) fn release_build(home: &Path, old: &Value) {
    if let Err(error) = reclaim(home, old) {
        eprintln!("Keeping the old pack build: {error:#}");
    }
}

fn reclaim(home: &Path, old: &Value) -> Result<()> {
    let versions = versions::listed(home)?;
    let Some((version, stamp)) = build(&versions, old) else {
        return Ok(());
    };
    if stamp == "default" || !super::owned_folder(home, &version.folder) {
        return Ok(());
    }
    let _lease = super::prune::move_lease(home)?;
    players::ensure_idle()?;
    let builds = version.folder.join("builds");
    let path = builds.join(&stamp);
    if !crate::fsx::direct(&path)
        || !players::is_file(&path.join("longshot_build.json"))
        || crate::home::read_json(&path.join("longshot_build.json"))?["stamp"]["mods"] != stamp
        || crate::storage::overlaps_private(&path, &crate::storage::protected_paths(home)?)?
    {
        return Ok(());
    }
    if version.folder.join("profile").try_exists()? {
        return Ok(());
    }
    for profile in players::list_profiles(home)? {
        ensure!(profile.problem.is_none(), "Unreadable profile");
        let parent = Builder::for_profile(home, &profile.dir)?;
        let report = info::describe(
            &parent,
            &version.folder,
            info::PLAY_TIMEOUT,
            &Cancel::default(),
        )?;
        if report.folder == path {
            return Ok(());
        }
        for pack in players::dirs(&profile.dir.join("modpacks"))? {
            if !pack.join("modpack.json").try_exists()? {
                continue;
            }
            if holds(&crate::modpacks::record(&pack)?, version, &stamp) {
                return Ok(());
            }
        }
    }
    players::ensure_idle()?;
    let guards = versions::safe_tree(&path)?;
    let stage = tempfile::Builder::new()
        .prefix(".reclaim-")
        .tempdir_in(&builds)?;
    drop(versions::stage_for_removal(
        &path,
        &stage.path().join(&stamp),
        guards,
    )?);
    stage.close()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn in_place_rewrite_with_restored_mtime_invalidates_the_builder_stamp() -> anyhow::Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("builder");
        fs::write(&path, b"first")?;
        let before = super::BuilderStamp::read(&path).unwrap();

        // Give the filesystem clock a tick before rewriting the same file.
        std::thread::sleep(std::time::Duration::from_millis(50));
        fs::write(&path, b"other")?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(before.modified)?;

        let after = super::BuilderStamp::read(&path).unwrap();
        assert_eq!(before.file, after.file);
        assert_eq!(before.size, after.size);
        assert_eq!(before.modified, after.modified);
        assert_ne!(before.changed, after.changed);
        assert!(!before.current(None));
        assert!(before.validate(None).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_builder_replaced_during_fits_cannot_approve_its_replacement() -> anyhow::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        crate::players::initialize(root)?;
        let profile = crate::players::current_dir(root)?;
        let folder = root.join("versions/local");
        crate::game::fake_listed_version(&folder, "local")?;
        let exe = folder.join(super::process::executable());
        fs::write(
            &exe,
            r#"#!/bin/sh
if test "$1" = info; then echo '{"v":1,"type":"info","protocol":2,"capabilities":{}}'; exit; fi
test "$1" = fits || exit 2
mv replacement "$0" || exit 2
echo '{"ok":true,"result":{"versions":[{"fits":true}]}}'
"#,
        )?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
        fs::write(folder.join("replacement"), b"new")?;
        let error = super::require_builder_fit(root, &profile, &exe).unwrap_err();
        assert!(error.to_string().contains("builder changed"), "{error:#}");
        assert_eq!(fs::read(&exe)?, b"new");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_build_is_kept_until_its_last_user_releases_it() -> anyhow::Result<()> {
        use serde_json::json;
        use std::{fs, os::unix::fs::PermissionsExt, path::Path};
        let Some(root) = std::env::var_os("LONGSHOT_TEST_PACK_RELEASE") else {
            let library = tempfile::tempdir()?;
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "game::packs::tests::a_shared_build_is_kept_until_its_last_user_releases_it",
                    "--nocapture",
                ])
                .env("LONGSHOT_TEST_PACK_RELEASE", library.path())
                .env("LONGSHOT_TEST_PLAYER_PROCESSES", "")
                .env("HOME", library.path())
                .env("XDG_DATA_HOME", library.path())
                .status()?;
            assert!(status.success());
            return Ok(());
        };
        let home = Path::new(&root);
        let version = home.join("versions/v3.2.0");
        crate::game::fake_listed_version(&version, "v3.2.0")?;
        let exe = version.join("Longshot.x86_64");
        fs::write(
            &exe,
            r#"#!/bin/sh
test "$1" = info || exit 2
stamp=default
if test -f "$3/uses-stamp"; then stamp=0123456789abcdef; fi
printf '{"v":1,"type":"info","protocol":2,"capabilities":{},"build":{"folder":"%s/builds/%s"}}\n' "$PWD" "$stamp"
"#,
        )?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
        let stamp = "0123456789abcdef";
        let build = version.join("builds").join(stamp);
        fs::create_dir_all(&build)?;
        crate::home::write_json(
            &build.join("longshot_build.json"),
            &json!({"stamp":{"mods":stamp}}),
        )?;
        let profile = home.join("profiles/default");
        let pack = profile.join("modpacks/other");
        fs::create_dir_all(&pack)?;
        crate::home::write_json(
            &profile.join("profile.json"),
            &json!({"v":1,"name":"Fixture","version":"v3.2.0"}),
        )?;
        let meta = json!({"v":1,"name":"Other","build":{"version":"v3.2.0","stamp":stamp}});
        crate::home::write_json(&pack.join("modpack.json"), &meta)?;
        super::reclaim(home, &meta)?;
        assert!(build.exists(), "another pack uses this build");
        fs::remove_file(pack.join("modpack.json"))?;
        fs::write(profile.join("uses-stamp"), [])?;
        super::reclaim(home, &meta)?;
        assert!(build.exists(), "an ordinary profile uses this build");
        fs::remove_file(profile.join("uses-stamp"))?;
        super::reclaim(home, &meta)?;
        assert!(!build.exists());
        assert!(version.join("builds/default").exists());
        Ok(())
    }

    #[test]
    fn only_builder_stamp_names_are_eligible_for_accounting() {
        assert!(super::valid_stamp("default"));
        assert!(super::valid_stamp("abcd0123456789ef"));
        for name in [
            "",
            ".",
            "..",
            "path",
            "../0000000000000",
            "01234/56789abcde",
            "0000_0",
            "000000000000000x",
        ] {
            assert!(!super::valid_stamp(name));
        }
    }
}
