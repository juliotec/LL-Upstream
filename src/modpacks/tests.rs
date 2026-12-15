use super::*;
use serde_json::json;
use std::fs;

#[test]
fn pack_choice_is_separate_from_profile_mods_and_start_slot() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    crate::home::patch_settings(home, &json!({"dataFolder": home.join("data")}))?;
    players::initialize(home)?;
    let profile = players::current_dir(home)?;
    let original = players::read_profile(&profile)?;
    let dir = profile.join("modpacks/local.demo");
    fs::create_dir_all(&dir)?;
    let list = json!({"v":1,"mods":[]});
    crate::home::write_json(&dir.join("profile.json"), &list)?;
    crate::home::write_json(
        &dir.join("modpack.json"),
        &json!({
            "v":1,"name":"Demo","build":{"version":"one","stamp":"abc"}
        }),
    )?;
    assert_eq!(playing(home)?, profile);
    select(home, &profile, "local.demo")?;
    assert_eq!(playing(home)?, dir);
    assert_eq!(editing(home)?, profile);
    assert_eq!(saves_for_page(Page::Home, home)?, dir);
    assert_eq!(saves_for_page(Page::Saves, home)?, profile);
    let hidden = dir.with_file_name("unavailable");
    fs::rename(&dir, &hidden)?;
    assert!(playing(home).is_err());
    assert_eq!(saves_for_page(Page::Saves, home)?, profile);
    select(home, &profile, "")?;
    assert_eq!(playing(home)?, profile);
    fs::rename(&hidden, &dir)?;
    select(home, &profile, "local.demo")?;
    assert_eq!(split(&dir), Some((profile.as_path(), "local.demo")));
    edit_record(&dir, |meta| {
        meta.insert("start_slot".into(), json!("slot_01"));
        Ok(())
    })?;
    assert_eq!(record(&dir)?["start_slot"], "slot_01");
    assert_eq!(crate::home::read_json(&dir.join("profile.json"))?, list);
    assert_eq!(players::read_profile(&profile)?, original);
    select(home, &profile, "")?;
    assert_eq!(playing(home)?, profile);
    assert_eq!(counts(&profile)?, (1, 0));
    // A pack in an inactive player still holds its build. The new player
    // starts on None even when a pack was selected before switching.
    select(home, &profile, "local.demo")?;
    let other = profile.with_file_name("p-aabb1122");
    fs::create_dir_all(&other)?;
    crate::home::write_json(
        &other.join("profile.json"),
        &json!({"v":1,"name":"Another player"}),
    )?;
    crate::home::patch_settings(home, &json!({"currentProfile":"p-aabb1122"}))?;
    assert_eq!(playing(home)?, other);
    assert!(check_holds(home, |key| key == "one").is_err());
    crate::home::patch_settings(home, &json!({"currentProfile":"default"}))?;
    assert_eq!(playing(home)?, dir);
    assert!(check_holds(home, |key| key == "one").is_err());
    check_holds(home, |key| key == "two")?;
    for invalid in [
        "",
        ".",
        "..",
        "../../other",
        "dir/child",
        r"dir\child",
        "missing",
    ] {
        assert!(folder(&profile, invalid).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&dir, profile.join("modpacks/linked"))?;
        assert!(folder(&profile, "linked").is_err());
    }
    Ok(())
}

#[test]
fn files_and_links_only_choose_a_pack() -> Result<()> {
    assert_eq!(target("longshot://modpack/owner/pack")?, "owner/pack");
    assert_eq!(target("longshot://mod/a-b.c/track_1")?, "a-b.c/track_1");
    assert!(target(&format!("longshot://mod/a/{}", "x".repeat(65))).is_err());
    for value in [
        "longshot://modpack/a/../b",
        "longshot://mod/a/",
        "longshot://mod/owner/a--b",
        "longshot://mod/a_/name",
        "longshot://mod/owner/Name",
        "longshot://mod/a/b/extra",
        "longshot://mod/a/b?install",
        "longshot://mod/a/%2f",
        "longshot://mod/system/menu",
        "longshot://modpack/a/b?install",
        "longshot://modpack/--out/path",
        "mod.lsmodpack",
        "file://other/pack.lsmodpack",
    ] {
        assert!(target(value).is_err(), "{value}");
    }
    let d = tempfile::tempdir()?;
    let file = d.path().join("Demo Pack.lsmodpack");
    fs::write(&file, [])?;
    assert_eq!(
        target(url::Url::from_file_path(&file).unwrap().as_str())?,
        file.to_string_lossy()
    );
    Ok(())
}

#[test]
fn review_shows_final_switches_local_and_missing_mods() {
    let doc = json!({
        "resulting_mods":[{"id":"a","on":false,"version":"1.2.0"},{"id":"mine","on":true,"path":"mine"}],
        "mods":[{"id":"a"},{"id":"missing"}],
        "missing":["missing"]
    });
    assert_eq!(
        view::resulting_list(&doc),
        "After installation\nOff · a 1.2.0\nOn · mine · Local\nMissing · missing"
    );
}

#[test]
fn same_or_older_release_makes_a_copy_and_preserves_the_existing_install() {
    let mut plan = Plan {
        document: json!({"existing":["one"], "update":false}),
        ..Default::default()
    };
    plan.choose_target();
    assert!(plan.copy && plan.copy_only && plan.pack.is_empty());
    let args = plan.arguments(false);
    assert_eq!(args[0], "install");
    assert!(args.iter().any(|arg| arg == "--copy"));
    for update in [json!(true), Value::Null] {
        let mut plan = Plan {
            document: json!({"existing":["one"],"update":update}),
            ..Default::default()
        };
        plan.choose_target();
        assert_eq!(plan.pack, "one");
        assert!(!plan.copy);
    }
}

#[test]
fn review_binds_an_update_to_a_source_folder_and_hash() {
    let mut plan = Plan {
        from: "author/id".into(),
        source: "https://example.org/index".into(),
        document: json!({"sha256":"abc"}),
        ..Default::default()
    };
    assert_eq!(
        plan.arguments(true),
        [
            "plan",
            "author/id",
            "--source",
            "https://example.org/index",
            "--sha256",
            "abc"
        ]
    );
    plan.pack = "author.id".into();
    assert_eq!(
        plan.arguments(false),
        [
            "update",
            "author/id",
            "--source",
            "https://example.org/index",
            "--pack",
            "author.id",
            "--sha256",
            "abc"
        ]
    );
    plan.pack.clear();
    plan.copy = true;
    assert_eq!(
        plan.arguments(false),
        [
            "install",
            "author/id",
            "--source",
            "https://example.org/index",
            "--copy",
            "--sha256",
            "abc"
        ]
    );
}

#[cfg(unix)]
#[test]
fn compatibility_is_each_builders_answer_and_selects_the_newest_fit() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let library = tempfile::tempdir()?;
    let home = library.path();
    let profile = home.join("profiles/default");
    let pack = profile.join("modpacks/local.example");
    fs::create_dir_all(&pack)?;
    crate::home::write_json(
        &profile.join("profile.json"),
        &json!({"v":1,"version":"v3.1.0"}),
    )?;
    crate::home::write_json(&pack.join("profile.json"), &json!({"v":1,"mods":[]}))?;
    crate::home::write_json(
        &pack.join("modpack.json"),
        &json!({"v":1,"name":"Practice","version":"v3.1.0"}),
    )?;
    for tag in ["v3.1.0", "v3.2.0", "v3.10.0"] {
        let folder = home.join("versions").join(tag);
        crate::game::fake_listed_version(&folder, tag)?;
        let exe = folder.join("Longshot.x86_64");
        fs::write(
            &exe,
            r#"#!/bin/sh
if test "$1" = info; then
    echo '{"v":1,"type":"info","protocol":2,"capabilities":{"builder":["modpack"]}}'
    exit 0
fi
test "$2" = --profile && test -d "$3/modpacks/local.example" || exit 2
if test "$1" = modpack; then
    test "$6" = list || exit 2
    echo '{"ok":true,"result":{"packs":[{"folder":"local.example","name":"Practice"}]}}'
    exit 0
fi
test "$1" = fits && test "$4" = --modpack && test "$5" = local.example || exit 2
case "$PWD" in
  */v3.1.0) echo '{"ok":true,"result":{"versions":[{"fits":false,"reason":"Requires a newer API"}]}}';;
  *) echo '{"ok":true,"result":{"versions":[{"fits":true}]}}';;
esac
"#,
        )?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
    }
    // (one that reads the repositories again waits for the Mods page's own refresh of them, no other does)
    let changing = crate::mods::changing_sources();
    let packs = game::packs::command(home, &profile, &["list".to_owned()])?;
    assert_eq!(packs["packs"][0]["folder"], "local.example");
    std::thread::scope(|scope| -> Result<()> {
        let (done, answered) = std::sync::mpsc::channel();
        let profile = &profile;
        scope.spawn(move || {
            let words = ["list".to_owned(), "--refresh".to_owned()];
            let _ = done.send(game::packs::command(home, profile, &words).is_ok());
        });
        let early = answered.recv_timeout(std::time::Duration::from_millis(500));
        drop(changing);
        assert!(early.is_err(), "did not wait");
        assert!(answered.recv_timeout(std::time::Duration::from_secs(20))?);
        Ok(())
    })?;
    let reasons = game::packs::reasons(home, &pack)?;
    assert_eq!(reasons["v3.1.0"].reason, "Requires a newer API");
    assert_eq!(reasons["v3.10.0"].reason, "");
    assert_eq!(reasons["v3.10.0"].tag, "v3.10.0");
    game::packs::select_version(home, &pack)?;
    assert_eq!(record(&pack)?["version"], "v3.10.0");
    assert_eq!(record(&profile)?["version"], "v3.1.0");
    Ok(())
}

#[test]
fn a_source_approval_cannot_refer_to_two_keys() -> Result<()> {
    let mut plan = Plan {
        document: json!({
            "mods":[{"id":"a/one","repo":"https://one","key":"key1"},
                    {"id":"a/two","repo":"https://one","key":"key2"}],
            "missing":["a/one","a/two"]
        }),
        ..Default::default()
    };
    assert!(plan.validate_sources().is_err());
    plan.document["mods"][1]["key"] = json!("key1");
    plan.validate_sources()?;
    assert_eq!(plan.sources().len(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_unrepresentable_pack_path_never_changes_its_name() {
    use std::os::unix::ffi::OsStrExt;
    let path = Path::new(std::ffi::OsStr::from_bytes(b"pack-\xff.lsmodpack"));
    assert!(pack_path(path).is_err());
    assert_eq!(
        pack_path(Path::new("Démo.lsmodpack")).unwrap(),
        "Démo.lsmodpack"
    );
}

fn test_window() -> Result<MainWindow> {
    use slint::platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    };
    use std::rc::Rc;

    struct Display;
    impl Platform for Display {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }
    slint::platform::set_platform(Box::new(Display)).unwrap();
    Ok(MainWindow::new()?)
}

#[test]
fn export_keeps_the_installed_release_fields_and_defaults_a_local_pack() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    players::initialize(home)?;
    let parent = players::current_dir(home)?;
    let pack = parent.join("modpacks/local.demo");
    fs::create_dir_all(&pack)?;
    home::write_json(&pack.join("profile.json"), &json!({"v":1}))?;
    home::write_json(&pack.join("modpack.json"), &json!({"v":1}))?;
    let ui = test_window()?;
    let p = ui.global::<Packs>();
    PENDING.with_borrow_mut(|s| s.profile = parent);
    let doc = json!({"packs":[
        {"folder":"local.demo","origin":{"version":"1.2.3"},"summary":"Summary.","description":"Details.","longshot":">= 3.0.0"},
        {"folder":"local.demo"}
    ]});
    p.set_installed(model(
        view::listings(home, &doc, false)?
            .into_iter()
            .map(view::row)
            .collect(),
    ));
    p.set_index(0);
    action(&ui, home, "export", "")?;
    assert_eq!(p.get_summary(), "Summary.");
    assert_eq!(p.get_description(), "Details.");
    assert_eq!(p.get_version(), "1.2.3");
    assert_eq!(p.get_range(), ">= 3.0.0");
    p.set_index(1);
    action(&ui, home, "export", "")?;
    assert_eq!(p.get_range(), ">= 0.0.0");
    Ok(())
}

#[test]
fn home_after_play_uses_pack_slots_and_can_recover_a_missing_pack() -> Result<()> {
    let ui = test_window()?;
    let players = ui.global::<crate::Players>();
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    players::initialize(home)?;
    let parent = players::current_dir(home)?;
    let pack = parent.join("modpacks/local.demo");
    for (dir, slot) in [(&parent, "slot_01"), (&pack, "slot_02")] {
        let slot = dir.join("saves/save").join(players::SAVE_UID).join(slot);
        fs::create_dir_all(&slot)?;
        fs::write(slot.join("progress.sav"), "synthetic")?;
    }
    home::write_json(&pack.join("profile.json"), &json!({"v":1}))?;
    home::write_json(&pack.join("modpack.json"), &json!({"v":1,"name":"Demo"}))?;
    select(home, &parent, "local.demo")?;
    ui.set_page(Page::Home);
    players::refresh_saves(&ui, home)?;
    assert_eq!(players.get_slots().row_data(0).unwrap().id, "slot_02");
    ui.set_page(Page::Saves);
    players::refresh_saves(&ui, home)?;
    assert_eq!(players.get_slots().row_data(0).unwrap().id, "slot_01");
    fs::rename(&pack, pack.with_file_name("missing"))?;
    ui.set_page(Page::ChoosePlayer);
    players::refresh(&ui, home)?;
    assert_eq!(players.get_slots().row_count(), 0);
    assert!(!ui.get_notice().is_empty());
    select(home, &parent, "")?;
    ui.set_page(Page::Home);
    players::refresh(&ui, home)?;
    assert_eq!(players.get_slots().row_data(0).unwrap().id, "slot_01");
    let packs = ui.global::<Packs>();
    packs.set_preparing(true);
    assert!(
        crate::busy(&ui),
        "Close and incoming links must wait for preparation"
    );
    packs.set_preparing(false);
    assert!(!crate::busy(&ui));
    let plan = Plan {
        document: json!({"removed":["a/mod"]}),
        pack: "local.demo".into(),
        backup: true,
        ..Default::default()
    };
    show_review(&ui, plan.clone());
    assert!(packs.get_offer_backup() && packs.get_backup());
    show_review(
        &ui,
        Plan {
            document: json!({}),
            ..plan
        },
    );
    assert!(!packs.get_offer_backup() && !packs.get_backup());
    Ok(())
}

#[test]
fn versions_rechecks_a_changed_library_without_reopening_the_page() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    players::initialize(root)?;
    let parent = players::current_dir(root)?;
    let pack = parent.join("modpacks/local.demo");
    fs::create_dir_all(&pack)?;
    home::write_json(&pack.join("profile.json"), &json!({"v":1}))?;
    home::write_json(&pack.join("modpack.json"), &json!({"v":1,"name":"Demo"}))?;
    select(root, &parent, "local.demo")?;
    let ui = test_window()?;
    ui.set_page(Page::Versions);
    let rows = || ui.global::<Game>().get_version_rows();
    let folder = root.join("versions/instance");
    game::fake_version(&folder)?;
    let answer = |request, tag: &str, why: &str| {
        apply_fits(
            &ui,
            root,
            request,
            FitAnswers {
                pack: pack.clone(),
                reasons: BTreeMap::from([(
                    "instance".into(),
                    game::packs::FitAnswer {
                        builder: game::packs::BuilderStamp::in_folder(&folder),
                        tag: tag.into(),
                        reason: why.into(),
                    },
                )]),
            },
        );
    };
    let install = |tag: &str| {
        home::write_json(
            &folder.join(game::registry::RECORD),
            &json!({"format":1,"id":"instance","version":tag,"build":"default"}),
        )
    };
    install("v3.1.0")?;
    crate::live::refresh_library(&ui, root);
    let first = FIT_REQUEST.get();
    assert!(!rows().row_data(0).unwrap().pack_reason.is_empty());
    answer(first, "v3.1.0", "");
    assert!(rows().row_data(0).unwrap().pack_reason.is_empty());

    // A live update can keep its installation ID. Its old answer cannot
    // enable Play, and a late reply cannot overwrite the new answer.
    install("v3.2.0")?;
    crate::live::refresh_library(&ui, root);
    let next = FIT_REQUEST.get();
    assert_ne!(next, first);
    assert!(!rows().row_data(0).unwrap().pack_reason.is_empty());
    answer(next, "v3.2.0", "");
    answer(first, "v3.1.0", "Too old");
    assert!(rows().row_data(0).unwrap().pack_reason.is_empty());

    // The follow-up size refresh must keep this answer. If it discovers a
    // new release first, it must start a check even before the next scan.
    game::refresh(&ui, root);
    assert_eq!(FIT_REQUEST.get(), next);
    assert!(rows().row_data(0).unwrap().pack_reason.is_empty());
    install("v3.3.0")?;
    game::refresh(&ui, root);
    assert_ne!(FIT_REQUEST.get(), next);
    assert!(!rows().row_data(0).unwrap().pack_reason.is_empty());
    answer(FIT_REQUEST.get(), "v3.3.0", "Incompatible");
    assert_eq!(rows().row_data(0).unwrap().pack_reason, "Incompatible");
    assert_eq!(ui.get_page(), Page::Versions);
    Ok(())
}

#[test]
fn a_replaced_builder_invalidates_cached_and_queued_approvals() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    players::initialize(root)?;
    let parent = players::current_dir(root)?;
    let pack = parent.join("modpacks/local.demo");
    fs::create_dir_all(&pack)?;
    home::write_json(&pack.join("profile.json"), &json!({"v":1}))?;
    home::write_json(
        &pack.join("modpack.json"),
        &json!({"v":1,"name":"Demo","version":"old"}),
    )?;
    select(root, &parent, "local.demo")?;
    let folder = root.join("versions/local");
    game::fake_listed_version(&folder, "local")?;
    let ui = test_window()?;
    ui.set_page(Page::Versions);
    crate::live::refresh_library(&ui, root);
    let reply = || FitAnswers {
        pack: pack.clone(),
        reasons: BTreeMap::from([(
            "local".into(),
            game::packs::FitAnswer {
                builder: game::packs::BuilderStamp::in_folder(&folder),
                tag: "local".into(),
                reason: String::new(),
            },
        )]),
    };
    let request = FIT_REQUEST.get();
    apply_fits(&ui, root, request, reply());
    assert!(reason(&pack, "local", "local", Some(&folder)).is_empty());
    let queued = reply();
    game::replace_fake_builder(&folder)?;
    // Activation runs before any live scan, under the same ID and tag.
    assert!(remember_version(&pack, "local", "local", &folder).is_err());
    assert_eq!(record(&pack)?["version"], "old");
    apply_fits(&ui, root, request, queued);
    assert_ne!(FIT_REQUEST.get(), request);
    assert!(
        !ui.global::<Game>()
            .get_version_rows()
            .row_data(0)
            .unwrap()
            .pack_reason
            .is_empty()
    );
    apply_fits(&ui, root, FIT_REQUEST.get(), reply());
    remember_version(&pack, "local", "local", &folder)?;
    assert_eq!(record(&pack)?["version"], "local");
    let request = FIT_REQUEST.get();
    game::replace_fake_builder(&folder)?;
    game::refresh(&ui, root);
    assert_ne!(FIT_REQUEST.get(), request);
    Ok(())
}

#[test]
fn pending_compatibility_is_not_an_approval() -> Result<()> {
    let folder = tempfile::tempdir()?;
    game::fake_version(folder.path())?;
    let pack = Path::new("profiles/default/modpacks/demo");
    assert!(!reason(pack, "copy", "v3", Some(folder.path())).is_empty());
    REASONS.replace(Some(FitAnswers {
        pack: pack.into(),
        reasons: BTreeMap::from([(
            "copy".into(),
            game::packs::FitAnswer {
                builder: game::packs::BuilderStamp::in_folder(folder.path()),
                tag: "v3".into(),
                reason: String::new(),
            },
        )]),
    }));
    assert_eq!(reason(pack, "copy", "v3", Some(folder.path())), "");
    assert!(
        !reason(pack, "copy", "v4", Some(folder.path())).is_empty(),
        "The old builder's answer cannot survive an in-place update"
    );
    assert!(!reason(&pack.with_file_name("other"), "copy", "v3", None).is_empty());
    REASONS.take();
    assert!(!reason(pack, "copy", "v3", Some(folder.path())).is_empty());
    Ok(())
}
