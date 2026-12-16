use super::*;
use std::sync::atomic::Ordering;
use tempfile::tempdir;

fn stub(file: &Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, bytes)?;
    Ok(())
}

#[test]
fn a_versions_folder_can_move_onto_a_second_drive_alone() -> Result<()> {
    // Issue #478: an installed launcher keeps its data folder on one drive; the player
    // puts the game library on another without moving profiles, saves or the cache.
    let tmp = tempdir()?;
    let data = tmp.path().join("data");
    let control = data.join("launcher");
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": data}))?;
    let card = tmp.path().join("card");
    fs::create_dir_all(&card)?;
    let real = if cfg!(windows) {
        "Longshot.exe"
    } else {
        "Longshot.x86_64"
    };
    // A folder already holding another launcher's builds is refused as a choice.
    let tag = "nightly-4-abc12345";
    let foreign = card.join("nightly-9-deadbeef");
    stub(&foreign.join(real), b"theirs")?;
    stub(&foreign.join(".longshot-launcher-owner"), b"not-our-token")?;
    let err = Change::prepare(&control, "buildsFolder", Some(&card))
        .err()
        .expect("a marked foreign library is refused");
    assert!(err.to_string().contains("another launcher owns"), "{err}");
    fs::remove_dir_all(&foreign)?;
    // An unmarked install, as another launcher's own library holds, is refused too: it
    // could be listed and removed here without that launcher owning it.
    let other = tmp.path().join("other");
    stub(
        &other.join("versions/nightly-8-ffff0000").join(real),
        b"theirs",
    )?;
    let err = Change::prepare(&control, "buildsFolder", Some(&other.join("versions")))
        .err()
        .expect("an unmarked install is refused");
    assert!(
        err.to_string().contains("already holds game installs"),
        "{err}"
    );
    let old = data.join("versions").join(tag);
    stub(&old.join(real), b"fixture builder")?;
    stub(&old.join("builds/default/game.bin"), b"game")?;
    // Folders of a moved data root are owned through their records, as a data move leaves them.
    game::record_moved_version(&control, &tree::absolute(&old)?)?;
    let change = Change::prepare(&control, "buildsFolder", Some(&card))?;
    assert_eq!(change.from, tree::absolute(&data.join("versions"))?);
    assert!(change.has_data());
    let cancel = AtomicBool::new(false);
    change.apply(true, &cancel)?;
    let settings = home::settings(&control)?;
    let card_here = tree::absolute(&card)?;
    // The setting is saved plain, never in canonicalize's verbatim spelling (#297).
    let saved = PathBuf::from(settings["buildsFolder"].as_str().unwrap_or_default());
    assert_eq!(saved, crate::fsx::plain(&card_here).into_owned());
    assert_eq!(game::install_root(&control, &settings), saved);
    let moved = card_here.join(tag);
    assert!(game::owned_folder(&control, &moved));
    assert_eq!(fs::read(moved.join("builds/default/game.bin"))?, b"game");
    assert!(!old.exists());
    // Reset: the library returns under the data folder and the setting goes away.
    Change::prepare(&control, "buildsFolder", None)?.apply(true, &cancel)?;
    assert!(home::settings(&control)?["buildsFolder"].is_null());
    assert_eq!(
        game::install_root(&control, &home::settings(&control)?),
        data.join("versions")
    );
    assert!(old.join("builds/default/game.bin").is_file());
    Ok(())
}

#[test]
fn workspace_move_is_cancellable_and_refuses_collisions_and_active_builders() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("launcher");
    let from = tmp.path().join("work");
    let to = tmp.path().join("elsewhere");
    home::patch_settings(&root, &json!({"work":from,"unrelated":3}))?;
    fs::create_dir_all(from.join("longshot-builder/store/empty"))?;
    stub(&from.join("longshot-builder/.launcher-fetch.lock"), b"")?;
    assert!(!Change::prepare(&root, "work", Some(&to))?.has_data());
    stub(
        &from.join("longshot-builder/store/progress"),
        b"build cache",
    )?;
    stub(&from.join("keep"), b"neighbor")?;
    let change = Change::prepare(&root, "work", Some(&to))?;
    let cancel = AtomicBool::new(true);
    assert!(change.has_data() && change.apply(true, &cancel).is_err());
    cancel.store(false, Ordering::Release);
    stub(&to.join("longshot-builder/unrelated"), b"other user")?;
    assert!(change.apply(true, &cancel).is_err());
    assert_eq!(
        fs::read(to.join("longshot-builder/unrelated"))?,
        b"other user"
    );
    fs::rename(to.join("longshot-builder"), to.join("unrelated"))?;
    let lock = from.join("longshot-builder/work/compile/longshot-builder.lock");
    stub(&lock, b"")?;
    let lock = fs::File::options().read(true).write(true).open(lock)?;
    lock.try_lock()?;
    assert!(change.apply(true, &cancel).is_err());
    assert!(!to.join("longshot-builder").exists());
    assert_eq!(home::settings(&root)?["work"], json!(from));
    lock.unlock()?;
    drop(lock);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("store/progress", from.join("longshot-builder/relative"))?;
        std::os::unix::fs::symlink(
            from.join("longshot-builder/store/progress"),
            from.join("longshot-builder/absolute"),
        )?;
        std::os::unix::fs::symlink("../keep", from.join("longshot-builder/external"))?;
    }
    #[cfg(windows)]
    {
        junction::create(
            from.join("longshot-builder/store"),
            from.join("longshot-builder/internal"),
        )?;
        junction::create(
            from.join("longshot-builder/store/empty"),
            from.join("longshot-builder/another"),
        )?;
    }
    let note = change.apply(true, &cancel)?;
    assert!(note.contains("Data moved"), "{note}");
    assert!(!from.join("longshot-builder").exists());
    assert_eq!(fs::read(from.join("keep"))?, b"neighbor");
    assert_eq!(
        fs::read(to.join("longshot-builder/store/progress"))?,
        b"build cache"
    );
    #[cfg(unix)]
    for (name, data) in [
        ("relative", &b"build cache"[..]),
        ("absolute", b"build cache"),
        ("external", b"neighbor"),
    ] {
        let p = to.join("longshot-builder").join(name);
        assert!(fs::symlink_metadata(&p)?.is_symlink());
        assert_eq!(fs::read(p)?, data);
    }
    #[cfg(windows)]
    {
        let link = to.join("longshot-builder/internal");
        assert!(junction::exists(&link)?);
        assert_eq!(fs::read(link.join("progress"))?, b"build cache");
    }
    let settings = home::settings(&root)?;
    // (saved in its plain spelling: no \\?\ on Windows, #297)
    assert_eq!(
        settings["work"],
        json!(crate::fsx::plain(&to.canonicalize()?))
    );
    assert_eq!(settings["unrelated"], 3);
    let future = tmp.path().join("future");
    Change::prepare(&root, "work", Some(&future))?.apply(false, &cancel)?;
    assert!(to.join("longshot-builder/store/progress").is_file());
    assert!(!future.join("longshot-builder").exists());
    Ok(())
}

#[test]
fn moves_only_the_old_library_and_preserves_stable_and_profile_data() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("launcher");
    let src = home.join("versions");
    let target = tmp.path().join("other");
    let tag = "nightly-3-abc12345";
    let old = src.join(tag);
    let real = if cfg!(windows) {
        "Longshot.exe"
    } else {
        "Longshot.x86_64"
    };
    stub(&old.join(real), b"fixture builder")?;
    stub(&old.join("builds/default/game.bin"), b"game")?;
    let previous = Path::new("versions").join("nightly-2-01234567");
    stub(&home.join(&previous).join(real), b"previous version")?;
    let stable = src.join("v3.1.0");
    stub(&stable.join(real), b"stable builder")?;
    stub(&src.join("neighbor/file"), b"personal")?;
    let stable_data = br#"{"future":"do not rewrite"}"#;
    home::write_json(
        &home.join("builds.json"),
        &json!({"format":1,"builds":[{"folder":stable,"extra":stable_data}]}),
    )?;
    let stable_bytes = fs::read(home.join("builds.json"))?;
    let record = json!({"format":1,"previousTags":["nightly-2-01234567"],"id":"keep","version":tag,"extra":true});
    home::write_json(&old.join(game::registry::RECORD), &record)?;
    home::write_json(
        &home.join(game::registry::LIBRARY),
        &json!({"format":1,"default":"keep"}),
    )?;
    home::write_json(
        &home.join("profiles/default/profile.json"),
        &json!({"v":1,"version":tag,"extra":9}),
    )?;
    let profile = fs::read(home.join("profiles/default/profile.json"))?;
    fs::create_dir_all(&target)?;
    let change = Change::prepare(&home, "buildsFolder", Some(&target))?;
    assert!(change.has_data());
    let cancel = AtomicBool::new(false);
    change.apply(true, &cancel)?;
    let moved = target.canonicalize()?.join(tag);
    assert!(!old.exists() && game::owned_folder(&home, &moved));
    assert_eq!(fs::read(moved.join("builds/default/game.bin"))?, b"game");
    // The record moved with its folder: the version keeps its id and stays the default.
    let registry = game::registry::view(&home)?;
    assert_eq!(
        registry["builds"][0]["folder"],
        json!(moved.join("builds/default"))
    );
    assert_eq!(registry["builds"][0]["id"], "keep");
    assert_eq!(registry["builds"][0]["extra"], true);
    assert_eq!(registry["builds"][0]["default"], true);
    let moved_previous = target.canonicalize()?.join("nightly-2-01234567");
    assert!(moved_previous.join(real).is_file());
    assert_eq!(fs::read(home.join("builds.json"))?, stable_bytes);
    assert!(stable.join(real).exists() && src.join("neighbor/file").exists());
    assert_eq!(
        fs::read(home.join("profiles/default/profile.json"))?,
        profile
    );
    Change::prepare(&home, "buildsFolder", None)?.apply(true, &cancel)?;
    assert_eq!(game::registry::view(&home)?["builds"][0]["id"], "keep");
    assert_eq!(home::read_json(&old.join(game::registry::RECORD))?, record);
    assert!(old.join("builds/default/game.bin").is_file());
    assert!(!moved.exists() && home::settings(&home)?["buildsFolder"].is_null());
    Ok(())
}

#[test]
fn never_moves_a_registered_original_game_with_workspace_data() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("launcher");
    let work = tmp.path().join("work");
    let dest = tmp.path().join("dest");
    let game = work.join("longshot-builder/my-file.nup");
    stub(&game, b"original")?;
    home::write_json(
        &root.join("profiles/default/profile.json"),
        &json!({"v":1,"game":game}),
    )?;
    home::patch_settings(&root, &json!({"work":work}))?;
    let plan = Change::prepare(&root, "work", Some(&dest))?;
    assert!(plan.apply(true, &AtomicBool::new(false)).is_err());
    assert_eq!(fs::read(game)?, b"original");
    assert!(!dest.exists());
    Ok(())
}

#[test]
fn publication_failure_restores_both_installations_and_all_registry_rows() -> Result<()> {
    use sha2::{Digest, Sha256};
    let tmp = tempdir()?;
    let home = tmp.path().join("launcher");
    let library = home.join("versions");
    let to = tmp.path().join("new-library");
    let a = "v3.4.0";
    let b = "v3.5.0";
    let exe = if cfg!(windows) {
        "Longshot.exe"
    } else {
        "Longshot.x86_64"
    };
    let mut rows = Vec::new();
    for tag in [a, b] {
        stub(&library.join(tag).join(exe), tag.as_bytes())?;
        let folder = library.join(tag).join("builds/default");
        stub(&folder.join("game.bin"), tag.as_bytes())?;
        let record = json!({"format":1,"id":tag,"version":tag});
        home::write_json(&library.join(tag).join(game::registry::RECORD), &record)?;
        rows.push(record);
    }
    fs::create_dir(&to)?;
    let target = to.canonicalize()?.join(b);
    let hash = Sha256::digest(target.as_os_str().as_encoded_bytes());
    let occupied = home
        .join("version-locations")
        .join(format!("{hash:x}.json"));
    stub(&occupied, b"unrelated ownership record")?;
    let plan = Change::prepare(&home, "buildsFolder", Some(&to))?;
    let result = plan.apply(true, &AtomicBool::new(false));
    assert!(result.is_err());
    assert_eq!(fs::read(&occupied)?, b"unrelated ownership record");
    assert!(home::settings(&home)?["buildsFolder"].is_null());
    for (tag, record) in [a, b].iter().zip(&rows) {
        assert_eq!(
            &home::read_json(&library.join(tag).join(game::registry::RECORD))?,
            record
        );
    }
    assert!(fs::read_dir(&to)?.next().is_none());
    for tag in [a, b] {
        assert_eq!(
            fs::read(library.join(tag).join("builds/default/game.bin"))?,
            tag.as_bytes()
        );
    }
    fs::remove_file(occupied)?;
    plan.apply(true, &AtomicBool::new(false))?;
    for tag in [a, b] {
        assert!(!library.join(tag).exists());
        assert!(to.join(tag).join(exe).is_file());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn moving_workspace_preserves_file_modes_links_and_times_across_volumes() -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let tmp = tempdir()?;
    // Package builds and temporary data often live on separate volumes. Exercise the same
    // operation in either layout, including the byte-copy fallback when hard links cannot cross.
    let binary = std::env::current_exe()?;
    let volume = tempfile::tempdir_in(binary.parent().unwrap())?;
    let home = tmp.path().join("launcher");
    let work = tmp.path().join("work");
    let folder = work.join("longshot-builder/store");
    let contents = vec![42; 700_000];
    let tool = folder.join("tool");
    stub(&tool, &contents)?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o751))?;
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(12345);
    fs::File::open(&tool)?.set_modified(time)?;
    fs::hard_link(&tool, folder.join("alias"))?;
    home::patch_settings(&home, &json!({"work":work}))?;
    Change::prepare(&home, "work", Some(volume.path()))?.apply(true, &AtomicBool::new(false))?;
    assert!(!folder.exists());
    let moved = volume.path().join("longshot-builder/store");
    let tool = moved.join("tool");
    let meta = tool.metadata()?;
    assert_eq!(fs::read(tool)?, contents);
    assert_eq!(meta.permissions().mode() & 0o777, 0o751);
    assert_eq!(meta.modified()?, time);
    assert_eq!(moved.join("alias").metadata()?.ino(), meta.ino());
    Ok(())
}

#[test]
fn moves_profiles_and_custom_installs_together_and_can_restore_the_default() -> Result<()> {
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let cache = tmp.path().join("independent-cache");
    let custom = tmp.path().join("my-games");
    let data = tmp.path().join("Longshot data");
    let tag = "nightly-12-abcdef01";
    let folder = control.join("versions").join(tag);
    let exe = if cfg!(windows) {
        "Longshot.exe"
    } else {
        "Longshot.x86_64"
    };
    stub(&folder.join(exe), b"fixture")?;
    stub(&folder.join("builds/default/game.bin"), b"version")?;
    home::write_json(
        &control.join("profiles/default/profile.json"),
        &json!({"v":1,"version":tag}),
    )?;
    stub(
        &control.join("profiles/default/saves/slot1"),
        b"fixture save",
    )?;
    stub(&control.join("profiles/default/mods/one"), b"fixture mod")?;
    stub(&control.join("logs/current"), b"fixture log")?;
    stub(
        &cache.join("longshot-builder/store/cache-file"),
        b"fixture cache",
    )?;
    stub(
        &cache.join("longshot-builder/mods/blobs/package"),
        b"shared mod",
    )?;
    home::patch_settings(&control, &json!({"work":cache}))?;
    home::write_json(
        &folder.join(game::registry::RECORD),
        &json!({"format":1,"id":tag,"version":tag}),
    )?;
    let cancel = AtomicBool::new(false);
    Change::prepare(&control, "buildsFolder", Some(&custom))?.apply(true, &cancel)?;
    let external = custom.join(tag);
    stub(&custom.join("other/file"), b"unrelated")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        control.join("profiles/default/saves"),
        external.join("active-saves"),
    )?;
    let plan = Change::prepare(&control, "dataFolder", Some(&data))?;
    assert!(plan.has_data());
    assert!(plan.apply(false, &cancel).is_err());
    assert!(plan.apply(true, &AtomicBool::new(true)).is_err());
    assert!(!data.exists());
    plan.apply(true, &cancel)?;
    let dest = data.canonicalize()?;
    let settings = home::settings(&control)?;
    assert!(settings["buildsFolder"].is_null());
    // (saved in its plain spelling: no \\?\ on Windows, #297)
    assert_eq!(
        home::data_folder(&control, &settings),
        crate::fsx::plain(&dest)
    );
    assert_eq!(home::work(&control, &settings), cache);
    assert_eq!(fs::read(dest.join("mods/blobs/package"))?, b"shared mod");
    assert_eq!(
        cache.join("longshot-builder/mods").canonicalize()?,
        dest.join("mods")
    );
    assert_eq!(
        fs::read(dest.join("profiles/default/saves/slot1"))?,
        b"fixture save"
    );
    assert_eq!(
        fs::read(dest.join("profiles/default/mods/one"))?,
        b"fixture mod"
    );
    assert!(!external.exists() && !control.join("profiles").exists());
    let moved = dest.join("versions").join(tag);
    assert_eq!(fs::read(moved.join("builds/default/game.bin"))?, b"version");
    assert_eq!(
        game::registry::view(&control)?["builds"][0]["folder"],
        json!(moved.join("builds/default"))
    );
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(moved.join("active-saves"))?,
        dest.join("profiles/default/saves")
    );
    Change::prepare(&control, "dataFolder", None)?.apply(true, &cancel)?;
    assert!(control.join("profiles/default/saves/slot1").is_file());
    assert!(folder.join("builds/default/game.bin").is_file());
    assert!(home::settings(&control)?["dataFolder"].is_null());
    assert!(!dest.join("profiles").exists());
    assert!(control.join("mods/blobs/package").is_file());
    assert_eq!(
        cache.join("longshot-builder/mods").canonicalize()?,
        control.canonicalize()?.join("mods")
    );
    assert!(custom.join("other/file").exists() && control.join("logs/current").exists());
    assert!(cache.join("longshot-builder/store/cache-file").is_file());
    Ok(())
}

#[test]
fn data_folder_rejects_existing_profiles_and_linked_destinations() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("launcher");
    let target = tmp.path().join("existing");
    stub(&target.join("profiles/player/saves/slot"), b"foreign save")?;
    assert!(Change::prepare(&root, "dataFolder", Some(&target)).is_err());
    #[cfg(unix)]
    {
        let nested = tmp.path().join("nested");
        fs::create_dir(&nested)?;
        std::os::unix::fs::symlink(target.join("profiles"), nested.join("versions"))?;
        assert!(Change::prepare(&root, "dataFolder", Some(&nested)).is_err());
    }
    assert_eq!(
        fs::read(target.join("profiles/player/saves/slot"))?,
        b"foreign save"
    );
    Ok(())
}

#[test]
fn moving_data_retargets_mods_in_previously_used_caches() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("control");
    let first = home::work(&root, &Value::Null);
    let other = tmp.path().join("second-cache");
    let dest = tmp.path().join("data");
    let pins = "longshot-builder/mods/sources.json";
    let contents = b"[]";
    stub(&first.join(pins), contents)?;
    let cancel = AtomicBool::new(false);
    Change::prepare(&root, "work", Some(&other))?.apply(false, &cancel)?;
    assert_eq!(fs::read(other.join(pins))?, contents);
    Change::prepare(&root, "dataFolder", Some(&dest))?.apply(true, &cancel)?;
    let stored = dest.join("mods/sources.json").canonicalize()?;
    assert_eq!(first.join(pins).canonicalize()?, stored);
    assert_eq!(other.join(pins).canonicalize()?, stored);
    Ok(())
}

#[test]
fn interrupted_cache_move_resumes_without_removing_the_original() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let old = root.join("old");
    let new = root.join("new");
    for dir in [&new, &old] {
        fs::create_dir(dir)?;
    }
    home::patch_settings(root, &json!({"work": old}))?;
    // A move records its destinations resolved, as `tree::absolute` gives them (verbatim on Windows).
    home::write_json(
        &root.join(MOVE_RECEIPT),
        &json!({
            "key": "work", "before": old, "after": new, "destinations": [tree::absolute(&new)?]
        }),
    )?;
    resume_move(root)?;
    assert_eq!(home::settings(root)?["work"], json!(new));
    assert!(old.is_dir());
    resume_move(root)?;
    Ok(())
}

#[test]
fn resume_publication_on_either_side_of_directory_and_link_switches() -> Result<()> {
    // Reopen the same journal at each point a process may disappear, including
    // after the shared link changes but before preferences commit.
    for completed in 0..=3 {
        let temp = tempfile::tempdir()?;
        // A move records its folders resolved, as `tree::absolute` gives them (verbatim on Windows).
        let root = &tree::absolute(temp.path())?;
        let old = root.join("old");
        let new = root.join("new");
        let cache = root.join("cache");
        stub(&old.join("mods/sources.json"), b"[]")?;
        stub(&old.join("profiles/default/test"), b"save")?;
        mod_store::ensure(&cache, &old)?;
        fs::create_dir(&new)?;
        let stage = tempfile::Builder::new()
            .prefix(".longshot-move-")
            .tempdir_in(&new)?;
        let entries = ["mods", "profiles"].map(|name| Entry {
            old: old.join(name),
            new: new.join(name),
            version: false,
        });
        stub(&stage.path().join("0/sources.json"), b"[]")?;
        stub(&stage.path().join("1/default/test"), b"save")?;
        home::patch_settings(root, &json!({"dataFolder": old}))?;
        home::write_json(
            &root.join(MOVE_RECEIPT),
            &json!({
                "key":"dataFolder","before":old,"after":new,"destinations":[new.join("mods"),new.join("profiles")],
                "publication":{"stage":stage.path(),"entries":entries,"caches":[cache],"shortcuts":[],"old_data":old,"destination":new}
            }),
        )?;
        for (i, entry) in entries.iter().take(completed).enumerate() {
            fs::rename(stage.path().join(i.to_string()), &entry.new)?;
        }
        if completed == 3 {
            mod_store::repoint(&cache, &old, &new)?;
        }
        resume_move(root)?;
        resume_move(root)?;
        assert_eq!(home::settings(root)?["dataFolder"], json!(new));
        assert_eq!(
            cache.join("mods").canonicalize()?,
            new.join("mods").canonicalize()?
        );
        assert_eq!(fs::read(new.join("profiles/default/test"))?, b"save");
        assert_eq!(fs::read(old.join("profiles/default/test"))?, b"save");
    }
    Ok(())
}

/// A changed or deleted Steam shortcut must not abort move publication and leave MOVE_RECEIPT
/// stranded on disk across restarts (#456).
#[test]
fn stale_steam_shortcut_does_not_strand_interrupted_move() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = &tree::absolute(temp.path())?;
    let old = root.join("old");
    let new = root.join("new");
    stub(&old.join("profiles/default/test"), b"save")?;
    fs::create_dir(&new)?;
    let stage = tempfile::Builder::new()
        .prefix(".longshot-move-")
        .tempdir_in(&new)?;
    let entries = [Entry {
        old: old.join("profiles"),
        new: new.join("profiles"),
        version: false,
    }];
    stub(&stage.path().join("0/default/test"), b"save")?;
    home::patch_settings(root, &json!({"dataFolder": old}))?;
    // Record a Steam shortcut pointing at a missing/changed shortcuts.vdf so ShortcutMove::retarget fails.
    let stale_shortcut = json!({
        "library": root.join("missing-steam/shortcuts.vdf"),
        "profile": old.join("profiles/default"),
        "title": "Longshot",
        "id": 12345u32,
        "from": old.join("versions/v1"),
        "to": new.join("versions/v1"),
        "new_profile": new.join("profiles/default")
    });
    home::write_json(
        &root.join(MOVE_RECEIPT),
        &json!({
            "key": "dataFolder",
            "before": old,
            "after": new,
            "destinations": [new.join("profiles")],
            "publication": {
                "stage": stage.path(),
                "entries": entries,
                "caches": [],
                "shortcuts": [stale_shortcut],
                "old_data": old,
                "destination": new
            }
        }),
    )?;
    let warnings = resume_move(root)?;
    assert!(!warnings.is_empty());
    assert!(!root.join(MOVE_RECEIPT).exists());
    assert_eq!(home::settings(root)?["dataFolder"], json!(new));
    assert_eq!(fs::read(new.join("profiles/default/test"))?, b"save");
    Ok(())
}

/// F3: When the destination directory was already published before restart and the active Steam
/// library's tile was edited, recovery consumes MOVE_RECEIPT, returns the warning, and leaves
/// the edited Steam shortcuts file untouched (#456).
#[test]
fn recovery_after_published_destination_leaves_changed_active_steam_tile_untouched() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = &tree::absolute(temp.path())?;
    let old = root.join("old");
    let new = root.join("new");
    stub(&old.join("profiles/default/test"), b"save")?;
    // Destination is already published (directory rename already happened before restart).
    stub(&new.join("profiles/default/test"), b"save")?;
    let stage = tempfile::Builder::new()
        .prefix(".longshot-move-")
        .tempdir_in(&new)?;
    let entries = [Entry {
        old: old.join("profiles"),
        new: new.join("profiles"),
        version: false,
    }];
    let steam_vdf = root.join("steam/userdata/12345/config/shortcuts.vdf");
    fs::create_dir_all(steam_vdf.parent().unwrap())?;
    let id = crate::game::steam_test_support::add_custom_tile(
        &steam_vdf,
        "Longshot",
        "\"C:\\Custom\\edited.exe\"",
        "--custom-flag",
    )?;
    let before = fs::read(&steam_vdf)?;
    let _guard = crate::game::steam_test_support::use_test_library(&steam_vdf);
    home::patch_settings(root, &json!({"dataFolder": old}))?;
    let shortcut = json!({
        "library": steam_vdf,
        "profile": old.join("profiles/default"),
        "title": "Longshot",
        "id": id,
        "from": old.join("versions/v1"),
        "to": new.join("versions/v1"),
        "new_profile": new.join("profiles/default")
    });
    home::write_json(
        &root.join(MOVE_RECEIPT),
        &json!({
            "key": "dataFolder",
            "before": old,
            "after": new,
            "destinations": [new.join("profiles")],
            "publication": {
                "stage": stage.path(),
                "entries": entries,
                "caches": [],
                "shortcuts": [shortcut],
                "old_data": old,
                "destination": new
            }
        }),
    )?;
    let warnings = resume_move(root)?;
    assert!(!warnings.is_empty());
    assert!(!root.join(MOVE_RECEIPT).exists());
    assert_eq!(home::settings(root)?["dataFolder"], json!(new));
    assert_eq!(
        fs::read(&steam_vdf)?,
        before,
        "edited Steam shortcut must be left byte-for-byte untouched"
    );
    Ok(())
}

/// F1: A valid, unchanged Steam shortcut in the active library is retargeted in place during
/// data-folder move completion, preserving its Steam ID (#456).
#[test]
fn valid_steam_tile_is_retargeted_in_place_during_data_move() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = &tree::absolute(temp.path())?;
    let old = root.join("old");
    let new = root.join("new");
    let old_version = old.join("versions/v1");
    let new_version = new.join("versions/v1");
    let old_profile = old.join("profiles/default");
    let new_profile = new.join("profiles/default");
    stub(&old_profile.join("profile.json"), br#"{"name":"Default"}"#)?;
    stub(&old_version.join("longshot-builder.exe"), b"builder")?;
    stub(&old_version.join("longshot-builder"), b"builder")?;
    fs::create_dir(&new)?;
    let stage = tempfile::Builder::new()
        .prefix(".longshot-move-")
        .tempdir_in(&new)?;
    stub(
        &stage.path().join("0/default/profile.json"),
        br#"{"name":"Default"}"#,
    )?;
    stub(&stage.path().join("1/v1/longshot-builder.exe"), b"builder")?;
    stub(&stage.path().join("1/v1/longshot-builder"), b"builder")?;
    let entries = [
        Entry {
            old: old.join("profiles"),
            new: new.join("profiles"),
            version: false,
        },
        Entry {
            old: old.join("versions"),
            new: new.join("versions"),
            version: false,
        },
    ];
    let steam_vdf = root.join("steam/userdata/12345/config/shortcuts.vdf");
    fs::create_dir_all(steam_vdf.parent().unwrap())?;
    let id = crate::game::steam_test_support::add_launcher_tile(
        &steam_vdf,
        root,
        &old_version,
        &old_profile,
        "Longshot",
    )?;
    let _guard = crate::game::steam_test_support::use_test_library(&steam_vdf);
    home::patch_settings(root, &json!({"dataFolder": old}))?;
    let shortcut = json!({
        "library": steam_vdf,
        "profile": old_profile,
        "title": "Longshot",
        "id": id,
        "from": old_version,
        "to": new_version,
        "new_profile": new_profile
    });
    home::write_json(
        &root.join(MOVE_RECEIPT),
        &json!({
            "key": "dataFolder",
            "before": old,
            "after": new,
            "destinations": [new.join("profiles"), new.join("versions")],
            "publication": {
                "stage": stage.path(),
                "entries": entries,
                "caches": [],
                "shortcuts": [shortcut],
                "old_data": old,
                "destination": new
            }
        }),
    )?;
    let warnings = resume_move(root)?;
    assert!(
        warnings.is_empty(),
        "valid unchanged Steam tile must retarget cleanly with no warnings: {warnings:?}"
    );
    assert!(!root.join(MOVE_RECEIPT).exists());
    assert_eq!(home::settings(root)?["dataFolder"], json!(new));
    assert_eq!(
        crate::game::steam_test_support::tile_owned_in(
            &steam_vdf,
            root,
            &new_version,
            &new_profile,
            "Longshot",
        ),
        Some(id),
        "retargeted Steam tile must preserve its Steam app ID and point at the moved version/profile"
    );
    Ok(())
}

/// A folder chosen in Settings is saved, and a saved one read, in its plain spelling: a verbatim one
/// (`\\?\X:\...`, as `fs::canonicalize` gives it on Windows) went to longshot-builder as its cache, and
/// clang found no header from it (#297).
#[cfg(windows)]
#[test]
fn a_chosen_folder_is_saved_and_read_without_a_verbatim_prefix() -> Result<()> {
    let verbatim = |p: &Path| p.as_os_str().to_string_lossy().starts_with(r"\\?\");
    let tmp = tempdir()?;
    let root = tmp.path().join("launcher");
    let chosen = tmp.path().join("build files");
    fs::create_dir_all(&chosen)?;
    Change::prepare(&root, "work", Some(&chosen))?.apply(true, &AtomicBool::new(false))?;
    let saved = PathBuf::from(home::settings(&root)?["work"].as_str().unwrap_or_default());
    assert!(!verbatim(&saved), "saved as {}", saved.display());
    assert_eq!(fs::canonicalize(&saved)?, fs::canonicalize(&chosen)?);
    // (a setting an earlier launcher saved verbatim: read plain)
    let old = fs::canonicalize(&chosen)?;
    assert!(verbatim(&old));
    home::patch_settings(&root, &json!({"work": old, "dataFolder": old}))?;
    let settings = home::settings(&root)?;
    for read in [
        home::work(&root, &settings),
        home::data_folder(&root, &settings),
        game::install_root(&root, &settings),
    ] {
        assert!(!verbatim(&read), "read as {}", read.display());
    }
    home::patch_settings(&root, &json!({"dataFolder": null, "buildsFolder": old}))?;
    let builds = game::install_root(&root, &home::settings(&root)?);
    assert!(!verbatim(&builds), "read as {}", builds.display());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_reset_onto_a_default_versions_folder_that_became_a_link_is_refused() -> Result<()> {
    // (#479 review) The change resolves through the link onto the current library and
    // looks like a no-op, but settings would then hold the link itself: discovery stops
    // seeing the library and new builds are refused there. The link standing in for the
    // derived default points at the very library in use, so the no-op shortcut is the
    // only way this passes: a regression test pinned to the guard that runs first. The
    // asserted words are this refusal's own: discovery answers a linked default with its
    // own sentence, so quoting them proves the guard, not a downstream stumble, refused.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    fs::create_dir_all(&control)?;
    let card = tmp.path().join("card");
    fs::create_dir_all(&card)?;
    home::patch_settings(&control, &json!({"buildsFolder": card}))?;
    std::os::unix::fs::symlink(&card, control.join("versions"))?;
    let err = Change::prepare(&control, "buildsFolder", None)
        .err()
        .expect("a reset onto a linked default library is refused");
    assert!(err.to_string().contains("Choose a real folder"), "{err}");
    Ok(())
}

#[test]
fn every_replaced_versions_root_lands_in_the_move_history() -> Result<()> {
    // (#479 review, F8) A build cache entry stays reclaimable only while the scan
    // recognizes the folder its output was recorded under. Every Versions root this
    // launcher replaces must therefore survive in the move history, whether the
    // contents moved, were left in place, or the installs were deleted later: the
    // history is the only witness once the completed move retires the records.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    fs::create_dir_all(&control)?;
    let cancel = AtomicBool::new(false);
    let card_a = tmp.path().join("card-a");
    let card_b = tmp.path().join("card-b");
    fs::create_dir_all(&card_a)?;
    fs::create_dir_all(&card_b)?;
    // Card one: a plain move from the derived default.
    Change::prepare(&control, "buildsFolder", Some(&card_a))?.apply(true, &cancel)?;
    // Card two, leaving card one's contents behind: nothing is staged, yet the
    // replaced root must not vanish from the history.
    Change::prepare(&control, "buildsFolder", Some(&card_b))?.apply(false, &cancel)?;
    // Reset: the replaced card must be remembered here too.
    Change::prepare(&control, "buildsFolder", None)?.apply(false, &cancel)?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for replaced in [&card_a, &card_b] {
        let wanted = serde_json::to_value(replaced)?;
        assert!(
            history.contains(&wanted),
            "{replaced:?} missing from {history:?}"
        );
    }
    Ok(())
}

#[test]
fn a_data_move_remembers_the_versions_base_it_carries() -> Result<()> {
    // (#479 review round 18) A data-folder change moves the derived Versions library
    // with the data folder; completion retires the records onto the new base, so the
    // old one must be in the Versions-typed history for reclaim even when no Versions
    // folder was ever chosen.
    let tmp = tempdir()?;
    let old = tmp.path().join("old-data");
    let new = tmp.path().join("new-data");
    let control = old.join("launcher");
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": old}))?;
    let real = if cfg!(windows) {
        "Longshot.exe"
    } else {
        "Longshot.x86_64"
    };
    let tag = "nightly-4-abc12345";
    let install = old.join("versions").join(tag);
    stub(&install.join(real), b"fixture builder")?;
    stub(&install.join("builds/default/game.bin"), b"game")?;
    game::record_moved_version(&control, &tree::absolute(&install)?)?;
    let cancel = AtomicBool::new(false);
    Change::prepare(&control, "dataFolder", Some(&new))?.apply(true, &cancel)?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let wanted = serde_json::to_value(crate::fsx::plain(&old.join("versions")).as_ref())?;
    assert!(history.contains(&wanted), "{history:?}");
    Ok(())
}

#[test]
fn a_data_move_with_nothing_to_carry_still_remembers_its_base() -> Result<()> {
    // (#479 review round 19) A data change with no installs never stages, so the
    // settings hook alone must record the base of the derived Versions library it
    // replaces; otherwise the first later install deletion there strands its cache
    // with no root that recognizes it.
    let tmp = tempdir()?;
    let old = tmp.path().join("old-data");
    let new = tmp.path().join("new-data");
    let control = tmp.path().join("launcher");
    fs::create_dir_all(&control)?;
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": old}))?;
    let cancel = AtomicBool::new(false);
    Change::prepare(&control, "dataFolder", Some(&new))?.apply(true, &cancel)?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let wanted = serde_json::to_value(crate::fsx::plain(&old.join("versions")).as_ref())?;
    assert!(history.contains(&wanted), "{history:?}");
    Ok(())
}

#[test]
fn history_records_the_spelling_notes_carry() -> Result<()> {
    // (#479 review round 26) A saved setting can spell the same folder with a `..`
    // segment while the install claim canonicalizes it: the history must store the
    // claimed spelling, or the note can never match it after the move retires the
    // record that named the old root.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let nest = tmp.path().join("nest");
    fs::create_dir_all(&control)?;
    fs::create_dir_all(&nest)?;
    let data = nest.join("..").join("data");
    fs::create_dir_all(&data)?;
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": data}))?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(tmp.path().join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // The entry is the claimed spelling saved plain, never canonicalize's
    // verbatim spelling on Windows (#297).
    let claimed = serde_json::to_value(
        crate::fsx::plain(data.canonicalize()?.join("versions").as_path()).as_ref(),
    )?;
    assert!(history.contains(&claimed), "{history:?}");
    Ok(())
}

#[test]
fn a_home_reached_through_a_dot_segment_spends_no_history_slot() -> Result<()> {
    // (#479 review round 28) The refusal compares the spelling this writer stores,
    // so a saved dataFolder that reaches the launcher home through a `..` segment
    // still lands on the folder the reclaim scan always holds and records nothing.
    // Start from the real folder so the fixture does not depend on TMPDIR's own
    // spelling (round 29).
    let tmp = tempdir()?;
    let base = crate::fsx::plain(fs::canonicalize(tmp.path())?.as_path()).to_path_buf();
    let control = base.join("launcher");
    let nest = base.join("nest");
    fs::create_dir_all(&control)?;
    fs::create_dir_all(&nest)?;
    let via = nest.join("..").join("launcher");
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": via}))?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(base.join("new-data").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(history.is_empty(), "{history:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_folder_linked_over_since_its_installs_keeps_both_spellings() -> Result<()> {
    // (#479 review round 30) Installs canonicalize when they run, so notes written
    // before someone symlinked an ancestor carry the setting's spelling while later
    // notes carry the claimed one. The folders tests have no install machinery;
    // this pins the two strings the writer must leave behind, which are exactly the
    // spellings those two generations of notes carry. Linux's stand-in for a
    // Windows case-only rename, where the folder itself no longer reports the
    // spelling the older notes carry.
    let tmp = tempdir()?;
    let base = crate::fsx::plain(fs::canonicalize(tmp.path())?.as_path()).to_path_buf();
    let control = base.join("launcher");
    let hub = base.join("real-hub");
    fs::create_dir_all(&control)?;
    fs::create_dir_all(hub.join("card"))?;
    let link = base.join("hub");
    std::os::unix::fs::symlink(&hub, &link)?;
    let saved = link.join("card");
    home::patch_settings(&control, &json!({"format": 2, "buildsFolder": saved}))?;
    save_selection(
        &control,
        "buildsFolder",
        &serde_json::to_value(base.join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let older = serde_json::to_value(crate::fsx::plain(&saved).as_ref())?;
    let current = serde_json::to_value(crate::fsx::plain(&fs::canonicalize(&saved)?).as_ref())?;
    assert_ne!(older, current);
    assert!(history.contains(&older), "{history:?}");
    assert!(history.contains(&current), "{history:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_full_history_makes_room_by_collapsing_aliases_before_evicting() -> Result<()> {
    // (#479 review round 33) The cap must be applied once per retirement, after
    // every spelling of the replaced folder has collapsed. Trimming after each
    // write evicts the oldest unrelated root even though the next write's alias
    // collapse frees a slot, stranding that root's install cache.
    let tmp = tempdir()?;
    let base = crate::fsx::plain(fs::canonicalize(tmp.path())?.as_path()).to_path_buf();
    let control = base.join("launcher");
    fs::create_dir_all(&control)?;
    let old_hub = base.join("hub");
    fs::create_dir_all(old_hub.join("card"))?;
    let new_hub = base.join("new-hub");
    fs::create_dir_all(new_hub.join("card"))?;
    let other = base.join("elsewhere");
    fs::create_dir_all(&other)?;
    let link = base.join("hub-link");
    std::os::unix::fs::symlink(&old_hub, &link)?;
    let mut seeded = vec![serde_json::to_value(base.join("retired-other").as_path())?];
    for n in 0..60 {
        seeded.push(serde_json::to_value(
            base.join(format!("filler-{n}")).as_path(),
        )?);
    }
    seeded.push(serde_json::to_value(old_hub.join("card").as_path())?);
    seeded.push(serde_json::to_value(link.join(".").join("card").as_path())?);
    seeded.push(serde_json::to_value(link.join("card").as_path())?);
    home::patch_settings(
        &control,
        &json!({
            "format": 2,
            "buildsFolder": link.join("card"),
            "versionsHistory": seeded,
        }),
    )?;
    // The link moves to a new target before the retirement, so the claimed
    // spelling is new while the setting still names the link.
    fs::remove_file(&link)?;
    std::os::unix::fs::symlink(&new_hub, &link)?;
    save_selection(
        &control,
        "buildsFolder",
        &serde_json::to_value(other.join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(history.len(), 64, "{history:?}");
    assert!(
        history.contains(&serde_json::to_value(base.join("retired-other").as_path())?),
        "the oldest root was evicted while aliases still held headroom"
    );
    assert!(
        history.contains(&serde_json::to_value(old_hub.join("card").as_path())?),
        "{history:?}"
    );
    assert!(
        history.contains(&serde_json::to_value(new_hub.join("card").as_path())?),
        "{history:?}"
    );
    assert!(
        history.contains(&serde_json::to_value(link.join("card").as_path())?),
        "{history:?}"
    );
    assert!(
        !history.contains(&serde_json::to_value(
            link.join(".").join("card").as_path()
        )?),
        "{history:?}"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_rewritten_alias_collapses_the_older_dotted_entry() -> Result<()> {
    // (#479 review round 32) A history written before the dot-free rebuild can hold
    // /disk/hub/./card beside the claimed spelling. Rewriting that setting must
    // collapse the alias by folder, not by exact string, or one folder spends three
    // slots and can evict an unrelated root at the cap.
    let tmp = tempdir()?;
    let base = crate::fsx::plain(fs::canonicalize(tmp.path())?.as_path()).to_path_buf();
    let control = base.join("launcher");
    fs::create_dir_all(&control)?;
    let hub = base.join("hub");
    fs::create_dir_all(hub.join("card"))?;
    let other = base.join("elsewhere");
    fs::create_dir_all(&other)?;
    let link = base.join("hub-link");
    std::os::unix::fs::symlink(&hub, &link)?;
    let dotted = link.join(".").join("card");
    home::patch_settings(
        &control,
        &json!({
            "format": 2,
            "buildsFolder": dotted,
            "versionsHistory": [
                base.join("retired-other"),
                fs::canonicalize(&dotted)?,
                dotted,
            ],
        }),
    )?;
    save_selection(
        &control,
        "buildsFolder",
        &serde_json::to_value(other.join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let dotted_spelling = serde_json::to_value(dotted.as_path())?;
    // The claimed spelling (through the link) and the rebuilt alias (through the
    // link name) each hold one slot; the dotted alias is gone; the unrelated root
    // survives.
    let claimed = fs::canonicalize(&dotted)?;
    assert!(
        history.contains(&serde_json::to_value(claimed.as_path())?),
        "{history:?}"
    );
    assert!(
        history.contains(&serde_json::to_value(link.join("card").as_path())?),
        "{history:?}"
    );
    assert!(!history.contains(&dotted_spelling), "{history:?}");
    assert!(
        history.contains(&serde_json::to_value(base.join("retired-other").as_path())?),
        "{history:?}"
    );
    assert_eq!(history.len(), 3, "{history:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_dotted_saved_card_is_remembered_without_the_dot() -> Result<()> {
    // (#479 review round 31) Install-time canonicalization never left an interior
    // `.` in a note, and components() hides those segments from the filter: a
    // saved setting spelled with an interior dot must be recorded in its rebuilt,
    // dot-free form, so one folder cannot spend two slots on one spelling.
    let tmp = tempdir()?;
    let base = crate::fsx::plain(fs::canonicalize(tmp.path())?.as_path()).to_path_buf();
    let control = base.join("launcher");
    fs::create_dir_all(&control)?;
    fs::create_dir_all(base.join("card"))?;
    let dotted = base.join(".").join("card");
    home::patch_settings(&control, &json!({"format": 2, "buildsFolder": dotted}))?;
    save_selection(
        &control,
        "buildsFolder",
        &serde_json::to_value(base.join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let plain_spelling = serde_json::to_value(base.join("card").as_path())?;
    let dotted_spelling = serde_json::to_value(dotted.as_path())?;
    assert!(history.contains(&plain_spelling), "{history:?}");
    assert!(!history.contains(&dotted_spelling), "{history:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_card_replaced_by_a_link_claims_the_folder_not_the_target() -> Result<()> {
    // (#479 review round 28) Someone replaced the saved card folder with a link.
    // The history must still name the folder the setting spelled, where the old
    // installs' notes live, and must not claim the link's current target: that
    // could make another launcher's cache under the target read as ours. Start from
    // the real folder so the fixture does not depend on TMPDIR's own spelling.
    let tmp = tempdir()?;
    let base = crate::fsx::plain(fs::canonicalize(tmp.path())?.as_path()).to_path_buf();
    let control = base.join("launcher");
    fs::create_dir_all(&control)?;
    let target = base.join("elsewhere");
    fs::create_dir_all(&target)?;
    let link = base.join("card-link");
    std::os::unix::fs::symlink(&target, &link)?;
    home::patch_settings(&control, &json!({"format": 2, "buildsFolder": link}))?;
    save_selection(&control, "buildsFolder", &Value::Null)?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let folder = serde_json::to_value(crate::fsx::plain(&link).as_ref())?;
    let resolved = serde_json::to_value(crate::fsx::plain(&fs::canonicalize(&link)?).as_ref())?;
    assert!(history.contains(&folder), "{history:?}");
    assert!(!history.contains(&resolved), "{history:?}");
    Ok(())
}

#[test]
fn respelling_a_saved_versions_folder_records_nothing() -> Result<()> {
    // (#479 review round 25) Rewriting the same card folder from its relative to
    // its absolute spelling replaces no folder: the hook must not spend a slot
    // just because the settings strings differ.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let data = tmp.path().join("data");
    fs::create_dir_all(&control)?;
    home::patch_settings(
        &control,
        &json!({"format": 2, "dataFolder": data, "buildsFolder": "card"}),
    )?;
    save_selection(
        &control,
        "buildsFolder",
        &serde_json::to_value(control.join("card").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(history.is_empty(), "{history:?}");
    Ok(())
}

#[test]
fn an_empty_saved_versions_folder_records_nothing() -> Result<()> {
    // (#479 review round 24) install_root ignores a blank buildsFolder; recording
    // one resolved against the launcher home would claim the home itself as a
    // retired Versions library and let reclaim reach the launcher's own files.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let data = tmp.path().join("data");
    fs::create_dir_all(&control)?;
    home::patch_settings(
        &control,
        &json!({"format": 2, "dataFolder": data, "buildsFolder": ""}),
    )?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(data.join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let home_entry = serde_json::to_value(crate::fsx::plain(&control).as_ref())?;
    assert!(
        !history.contains(&home_entry),
        "claimed the home: {history:?}"
    );
    // Whitespace-only settings fall the same way, at the second move.
    home::patch_settings(&control, &json!({"buildsFolder": " "}))?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(data.join("three").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let blank_entry = serde_json::to_value(control.join(" ").as_path())?;
    assert!(
        !history.contains(&blank_entry),
        "claimed a blank folder: {history:?}"
    );
    Ok(())
}

#[test]
fn a_rewritten_data_folder_spelling_records_no_dead_slot() -> Result<()> {
    // (#479 review round 23) Re-saving the same effective data folder under a new
    // spelling (or a reset to Default landing on it) replaces nothing: the derived
    // library stays scanned, so it must not spend a history slot.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let data = tmp.path().join("data");
    fs::create_dir_all(&control)?;
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": data}))?;
    let rewritten = format!("{}/", data.display());
    save_selection(
        &control,
        "dataFolder",
        &serde_json::Value::String(rewritten),
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let live = serde_json::to_value(crate::fsx::plain(&data.join("versions")).as_ref())?;
    assert!(
        !history.contains(&live),
        "recorded the live library: {history:?}"
    );
    Ok(())
}

#[test]
fn a_relative_saved_card_is_remembered_where_reclaim_reads_it() -> Result<()> {
    // (#479 review round 23) install_root resolves a relative saved card under the
    // launcher home while cache notes carry absolute paths: the history must store
    // the absolute spelling or the entry can never match a note.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let data = tmp.path().join("data");
    fs::create_dir_all(&control)?;
    home::patch_settings(
        &control,
        &json!({"format": 2, "dataFolder": data, "buildsFolder": "card"}),
    )?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(data.join("two").as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let wanted = serde_json::to_value(crate::fsx::plain(&control.join("card")).as_ref())?;
    assert!(history.contains(&wanted), "{history:?}");
    Ok(())
}

#[test]
fn absorbing_installs_keeps_the_still_active_library_out_of_history() -> Result<()> {
    // (#479 review round 22) A card explicitly pointed at the data folder's own
    // versions library is that folder's current library. Absorbing installs leaves
    // it scanned, so recording it as replaced would spend a capped slot on the
    // active library itself.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let data = tmp.path().join("data");
    fs::create_dir_all(&control)?;
    home::patch_settings(
        &control,
        &json!({"format": 2, "dataFolder": data, "buildsFolder": data.join("versions")}),
    )?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(data.as_path())?,
    )?;
    let settings = home::settings(&control)?;
    assert!(settings["buildsFolder"].is_null(), "{settings:?}");
    let history = settings["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let active = serde_json::to_value(crate::fsx::plain(&data.join("versions")).as_ref())?;
    assert!(
        !history.contains(&active),
        "recorded the active library: {history:?}"
    );
    Ok(())
}

#[test]
fn choosing_the_current_data_folder_still_remembers_the_cleared_card() -> Result<()> {
    // (#479 review round 21) The picker can absorb an external card into the current
    // data folder: the setting does not move, but the chosen Versions card is still
    // replaced, so reclaim must keep its records after the installs retire.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let data = tmp.path().join("data");
    let card = tmp.path().join("card");
    fs::create_dir_all(&control)?;
    home::patch_settings(
        &control,
        &json!({"format": 2, "dataFolder": data, "buildsFolder": card}),
    )?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(data.as_path())?,
    )?;
    let settings = home::settings(&control)?;
    assert!(settings["buildsFolder"].is_null(), "{settings:?}");
    let history = settings["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let wanted = serde_json::to_value(crate::fsx::plain(&card).as_ref())?;
    assert!(history.contains(&wanted), "{history:?}");
    Ok(())
}

#[test]
fn replaying_a_finished_data_move_records_nothing_new() -> Result<()> {
    // (#479 review round 20) A receipt replay calls the settings hook with the move
    // already in settings. Nothing is replaced a second time, and recording the
    // now-active derived base would spend a capped slot on a folder reclaim scans.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let new = tmp.path().join("new-data");
    fs::create_dir_all(&control)?;
    home::patch_settings(&control, &json!({"format": 2, "dataFolder": new}))?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(new.as_path())?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let dead = serde_json::to_value(crate::fsx::plain(&new.join("versions")).as_ref())?;
    assert!(
        !history.contains(&dead),
        "replay recorded the base: {history:?}"
    );
    Ok(())
}

#[test]
fn a_data_move_from_the_launcher_home_spends_no_history_slot() -> Result<()> {
    // (#479 review round 19) <root>/versions is always in reclaim's set, so an entry
    // for it only evicts a real one at the cap: the history hook may not record it
    // when the data folder was the launcher home itself.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    let new = tmp.path().join("new-data");
    home::patch_settings(&control, &json!({"format": 2}))?;
    let real = if cfg!(windows) {
        "Longshot.exe"
    } else {
        "Longshot.x86_64"
    };
    let tag = "nightly-4-abc12345";
    let install = control.join("versions").join(tag);
    stub(&install.join(real), b"fixture builder")?;
    stub(&install.join("builds/default/game.bin"), b"game")?;
    game::record_moved_version(&control, &tree::absolute(&install)?)?;
    let cancel = AtomicBool::new(false);
    Change::prepare(&control, "dataFolder", Some(&new))?.apply(true, &cancel)?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let home_versions =
        serde_json::to_value(crate::fsx::plain(&control.join("versions")).as_ref())?;
    assert!(
        !history.contains(&home_versions),
        "<root>/versions spent a slot: {history:?}"
    );
    Ok(())
}

#[test]
fn a_data_move_clearing_a_chosen_versions_folder_remembers_it() -> Result<()> {
    // (#479 review) A data-folder change nulls the Versions setting, which replaces
    // that root for the same reason a Versions change does: reclaim must still know
    // outputs recorded under it after its installs are gone.
    let tmp = tempdir()?;
    let control = tmp.path().join("launcher");
    fs::create_dir_all(&control)?;
    let card = tmp.path().join("card");
    home::patch_settings(&control, &json!({"buildsFolder": card}))?;
    save_selection(
        &control,
        "dataFolder",
        &serde_json::to_value(tmp.path().join("data"))?,
    )?;
    let history = home::settings(&control)?["versionsHistory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let wanted = serde_json::to_value(&card)?;
    assert!(history.contains(&wanted), "{history:?}");
    Ok(())
}
