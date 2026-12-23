//! Mods with no version of Longshot installed: a mod that breaks the build can still be turned off (and on again).
use super::super::Reach;
use super::*;
use serde_json::Value;
use std::path::Path;

/// A launcher home with a profile whose `mods` are `mods`, and no version.
fn home_with(mods: &Value) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profiles/default");
    std::fs::create_dir_all(profile.join("mods/quick")).unwrap();
    std::fs::write(
        profile.join("mods/quick/mod.toml"),
        "id = \"local/quick\"\nname = \"Quick Text\"\n",
    )
    .unwrap();
    write_mods(tmp.path(), mods);
    tmp
}

fn write_mods(home: &Path, mods: &Value) {
    std::fs::write(
        home.join("profiles/default/profile.json"),
        json!({"v":1,"name":"Player","mods":mods}).to_string(),
    )
    .unwrap();
}

fn mods_of(home: &Path) -> Value {
    crate::home::read_json(&home.join("profiles/default/profile.json")).unwrap()["mods"].clone()
}

#[test]
fn a_profile_s_mods_are_listed_and_switched_with_no_version() {
    let tmp = home_with(&json!([
        {"id":"system/menu","on":true},
        {"id":"a/code","version":"1.2","hash":"ab","granted":["exefs"],"later":{"kept":1}},
        {"id":"local/quick","path":"mods/quick","on":false,"copied":true},
        {"id":"a/code","version":"1.1","hash":"cd"},
        {"id":"b/theme","version":"2.0","hash":"ef","on":true},
    ]));
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();

    // The player's own mods, one row each, by name.
    let rows: Vec<_> = screen
        .rows
        .iter()
        .map(|r| (super::super::view::shown_name(r), r["on"] == true))
        .collect();
    assert_eq!(
        rows,
        [("code", true), ("Quick Text", false), ("theme", true)]
    );
    assert!(screen.message.is_empty());

    // Off: its switch alone changes, in every entry of it, so no reader of the list finds it on.
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(
        mods_of(home),
        json!([
            {"id":"system/menu","on":true},
            {"id":"a/code","version":"1.2","hash":"ab","granted":["exefs"],"later":{"kept":1},"on":false},
            {"id":"local/quick","path":"mods/quick","on":false,"copied":true},
            {"id":"a/code","version":"1.1","hash":"cd","on":false},
            {"id":"b/theme","version":"2.0","hash":"ef","on":true},
        ])
    );
    assert_eq!(screen.rows[0]["on"], false);

    // On again, the selection kept: chosen by the player now, so no longer a mod only copied in.
    screen.select(1);
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(
        mods_of(home)[2],
        json!({"id":"local/quick","path":"mods/quick","on":true})
    );
    assert_eq!(screen.selection, 1);

    // Nothing is accepted or written elsewhere for it: the next build asks about a code mod.
    for file in ["trust.json", "mods.json"] {
        assert!(!home.join("profiles/default").join(file).exists());
    }
}

#[test]
fn a_mod_gone_from_the_profile_is_not_switched() {
    let tmp = home_with(&json!([{"id":"a/code"},{"id":"b/theme"}]));
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    write_mods(home, &json!([{"id":"b/theme"}]));
    assert!(screen.act(home, "toggle", "", None).is_err());
    assert_eq!(mods_of(home), json!([{"id":"b/theme"}]));
}

#[test]
fn with_no_version_the_rest_of_the_page_says_what_it_needs() {
    let tmp = home_with(&json!([{"id":"a/code"},{"id":"b/theme"}]));
    let home = tmp.path();
    let before = mods_of(home);
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    for action in [
        "add",
        "add-source",
        "beta-on",
        "discover",
        "down",
        "install",
        "open-mod",
        "remove",
        "search",
        "settings",
        "sources",
        "unpin",
        "update",
        "versions",
    ] {
        let file = (action == "add").then(|| home.join("profiles/default/mods/quick"));
        let refused = screen.act(home, action, "a/code", file).unwrap_err();
        assert!(
            refused.to_string().contains("needs a finished version"),
            "{action}: {refused:#}"
        );
        assert!(
            screen.section == Section::Installed && screen.rows.len() == 2,
            "{action} left the list"
        );
    }
    assert_eq!(mods_of(home), before);
}

#[test]
fn the_page_offers_only_the_switches_with_no_version() {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::{ComponentHandle as _, Model as _};
    struct Display;
    impl slint::platform::Platform for Display {
        fn create_window_adapter(
            &self,
        ) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }
    slint::platform::set_platform(Box::new(Display)).unwrap();
    let ui = crate::MainWindow::new().unwrap();
    let m = ui.global::<crate::Mods>();
    let mut page = screen(
        json!([{"id":"a/code","on":true,"state":"held","pinned":"1.0","sha256":"ab","version":"1.0",
            "source":"https://example.test/repo","update":{"version":"2.0"},
            "build":{"needs_build":true},"manifest":{"settings":[{"id":"mode"}]}},
            {"id":"b/theme","on":true}]),
        json!({"off":[{"id":"a/code","text":"needs c/lib"}],
            "needs":{"a/code":[{"state":"missing","dep":{"kind":"required","id":"c/lib"}}]}}),
    );
    page.select(0);
    let offered = || {
        [
            !m.get_settings_label().is_empty(),
            !m.get_update_version().is_empty(),
            !m.get_dependency_action().is_empty(),
            !m.get_selected_version_link().is_empty(),
            m.get_selected_pinned(),
            m.get_managed(),
            !m.get_switches_only(),
        ]
    };
    page.paint(&ui);
    assert_eq!(offered(), [true; 7]);
    assert!(m.get_selected_switchable());
    for reach in [Reach::Switches, Reach::OwnList { folders: false }] {
        page.reach = reach;
        page.rows[0]["trust"] = json!({"asks":true});
        page.rows[0]["warning"] = json!("Changes the game's code.");
        page.paint(&ui);
        assert!(m.get_selected_on() && !m.get_asks_again());
        assert!(page.page_notes().contains("asks for your approval"));
        page.rows[0]["trust"] = Value::Null;
        page.paint(&ui);
        assert_eq!(offered(), [false; 7]);
        assert!(m.get_selected_switchable() && m.get_selected_on());
        // (there is no Play to press: the words name the next build)
        assert!(!page.status(&page.rows[0]).join(" ").contains("Play"));
        assert!(!page.page_notes().contains("Play"));
        assert!(page.begin_reorder(0, 1).is_none());
    }

    // A mod whose files are gone: nothing to turn on, but one that is on can stop the build, so it goes off.
    let shown = || {
        (
            m.get_selected_switchable(),
            m.get_rows().row_data(0).unwrap().switchable,
        )
    };
    for reach in [Reach::Full, Reach::Switches] {
        page.reach = reach;
        for on in [true, false] {
            page.rows[0] = json!({"id":"a/gone","on":on,"state":"missing"});
            page.paint(&ui);
            let expected = on && reach != Reach::Full;
            assert_eq!(shown(), (expected, expected));
        }
    }
}

/// A builder without mod tools reads a switch of its own too (`mods.json`), off since a build while the mod was off:
/// the mod goes on again there as well, and its code still waits for approval.
#[test]
fn a_mod_of_a_builder_without_mod_tools_goes_on_again() {
    let tmp = home_with(&json!([{"id":"local/quick","path":"mods/quick","on":false}]));
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let folder = profile.join("mods/quick");
    std::fs::write(
        folder.join("mod.json"),
        r#"{"id":"local/quick","name":"Quick Text"}"#,
    )
    .unwrap();
    let off = || {
        std::fs::write(
            profile.join("mods.json"),
            r#"{"mods":[{"id":"local/quick","enabled":false}]}"#,
        )
        .unwrap();
    };
    let on = || super::super::local::installed_rows(&profile).unwrap()[0]["on"] == true;
    off();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "toggle", "", None).unwrap();
    assert!(on());
    assert!(super::super::local::pending(&profile).unwrap().is_empty());

    screen.act(home, "toggle", "", None).unwrap();
    assert!(!on());
    off();
    std::fs::create_dir_all(folder.join("exefs")).unwrap();
    std::fs::write(folder.join("exefs/code.ips"), "PATCHEOF").unwrap();
    screen.act(home, "toggle", "", None).unwrap();
    let switch = crate::home::read_json(&profile.join("mods.json")).unwrap()["mods"][0].clone();
    assert_eq!(switch["enabled"], false);
    assert_eq!(super::super::local::pending(&profile).unwrap().len(), 1);
}

/// Mods put in the profile's folder by hand, which its list does not name yet: a build reads those of the emulators'
/// layout, so with no builder to list them the page still does, and turns them off.
#[test]
fn mods_put_in_the_folder_by_hand_are_listed_and_turned_off() {
    let tmp = home_with(&json!([{"id":"a/code","on":false}]));
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let mods = profile.join("mods");
    for folder in [
        "Big Patch/exefs",
        "Listed/romfs",
        "Old/exefs",
        "exefs_patches/set",
        "group/deep/romfs",
        "_off/romfs",
        "notes",
        "torn/romfs",
    ] {
        std::fs::create_dir_all(mods.join(folder)).unwrap();
    }
    std::fs::write(mods.join("torn/mod.toml"), "id = ").unwrap();
    std::fs::write(mods.join("Big Patch/exefs/code.ips"), "PATCHEOF").unwrap();
    std::fs::write(mods.join("exefs_patches/set/code.ips"), "PATCHEOF").unwrap();
    // (an entry of an older builder's own id: the game goes by the folder's name, and has the mod on)
    let listed = json!([
        {"id":"a/code","on":false},
        {"id":"local/Listed","path":"mods/Listed","on":false},
        {"id":"author/old","path":"mods/Old","on":false},
    ]);
    write_mods(home, &listed);
    assert!(super::super::local::any_on(&profile));

    // (`mods/quick` has a mod.toml: off in a build until the list says otherwise)
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    let on = |screen: &Screen| -> Vec<_> {
        let on = screen.rows.iter().filter(|r| r["on"] == true);
        on.map(|r| r["id"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(screen.rows.len(), 8);
    assert_eq!(
        on(&screen),
        [
            "local/Big Patch",
            "local/Old",
            "local/exefs_patches/set",
            "local/group/deep",
            "local/torn"
        ]
    );
    for row in 3..8 {
        screen.select(row);
        screen.act(home, "toggle", "", None).unwrap();
        assert_eq!(screen.selection, row);
    }
    assert!(on(&screen).is_empty() && !super::super::local::any_on(&profile));
    let mut expected = listed;
    expected.as_array_mut().unwrap().extend([
        json!({"id":"local/Big Patch","on":false,"path":"mods/Big Patch"}),
        json!({"id":"local/Old","on":false,"path":"mods/Old"}),
        json!({"id":"local/exefs_patches/set","on":false}),
        json!({"id":"local/group/deep","on":false}),
        json!({"id":"local/torn","on":false,"path":"mods/torn"}),
    ]);
    assert_eq!(mods_of(home), expected);

    // Once a builder wrote the folders down, one put there since is off.
    let recorded = json!({"v":1,"name":"Player","mods":[],"mods_recorded":true});
    std::fs::write(profile.join("profile.json"), recorded.to_string()).unwrap();
    assert!(!super::super::local::any_on(&profile));
}

/// Such a folder, turned off as any builder reads it, is off for one without mod tools too, which writes the folder down
/// under another id before it builds: Try again can use an older builder than Mods did.
#[test]
fn a_folder_put_in_by_hand_stays_off_for_a_builder_without_mod_tools() {
    use super::super::local::{listed, pending, switch_listed};
    let tmp = home_with(&json!([]));
    let profile = tmp.path().join("profiles/default");
    let folder = profile.join("mods/Big Patch/exefs");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("code.ips"), "PATCHEOF").unwrap();
    let rows = listed(&profile, true).unwrap();
    assert_eq!((rows.len(), &rows[0]["on"]), (1, &json!(true)));
    assert_eq!(rows, listed(&profile, false).unwrap());
    switch_listed(&profile, &rows[0], false).unwrap();
    assert!(pending(&profile).unwrap().is_empty());
    let rows = listed(&profile, true).unwrap();
    assert_eq!((rows.len(), &rows[0]["on"]), (1, &json!(false)));
    assert_eq!(
        mods_of(tmp.path()),
        json!([{"id":"local/big-patch","path":"mods/Big Patch","on":false}])
    );
    // On again, its code waits for approval.
    switch_listed(&profile, &rows[0], true).unwrap();
    assert_eq!(pending(&profile).unwrap().len(), 1);
}

/// [`fixture`] as a build that failed leaves it: the builder in its folder, and no record of a version.
#[cfg(unix)]
fn failed_build() -> tempfile::TempDir {
    let tmp = fixture();
    fs::remove_file(tmp.path().join("versions/v3.2.0/version.json")).unwrap();
    write_mods(tmp.path(), &json!([{"id":"demo","hash":"ab","on":true}]));
    tmp
}

#[cfg(unix)]
#[test]
fn a_failed_build_s_builder_lists_and_switches_the_mods() {
    let tmp = failed_build();
    let home = tmp.path();
    fs::write(
        home.join("profiles/default/installed.json"),
        r#"{"ok":true,"result":{"mods":[{"id":"demo","name":"Example","on":true}]}}"#,
    )
    .unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    assert_eq!(name(&screen.rows[0]), "Example");
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(
        fs::read_to_string(home.join("profiles/default/switch")).unwrap(),
        "disable"
    );

    // Only this page takes that builder: the build is still no version to anything else.
    assert!(crate::game::mod_command(home).is_err());
    assert!(!crate::game::has_versions(home));
    assert!(super::super::store_gc(home, true).is_err());
}

#[cfg(unix)]
#[test]
fn turning_a_code_mod_on_with_a_failed_build_s_builder_still_asks() {
    let tmp = failed_build();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let hash = "dc".repeat(32);
    fs::write(
        profile.join("installed.json"),
        json!({"ok":true,"result":{"mods":[{"id":"demo","name":"Code","on":false,"sha256":hash,
            "code_hash":"abc","in_profile":true,"warning":"Changes the game's code.",
            "trust":{"asks":true,"unsafe":{"required":["exefs"]}}}]}})
        .to_string(),
    )
    .unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "toggle", "", None).unwrap();
    assert!(screen.review.is_some());
    assert!(!profile.join("switch").exists() && !profile.join("granted").exists());
}

/// A code mod that is on and still asks (its approval declined at Build) is turned off, not asked for first.
#[cfg(unix)]
#[test]
fn a_mod_that_still_asks_is_turned_off_with_no_version() {
    let tmp = failed_build();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    assert!(screen.rows[0]["on"] == true && screen.rows[0]["trust"]["asks"] == true);
    screen.act(home, "toggle", "", None).unwrap();
    assert!(screen.review.is_none() && !profile.join("granted").exists());
    assert_eq!(
        fs::read_to_string(profile.join("switch")).unwrap(),
        "disable"
    );
}

#[cfg(unix)]
#[test]
fn a_builder_left_behind_that_cannot_list_the_mods_is_done_without() {
    let answers = [
        r#"{"ok":false,"error":{"text":"Profile unavailable"}}"#,
        "not an answer",
        r#"{"ok":true,"result":{}}"#,
    ];
    for answer in answers {
        let tmp = failed_build();
        let home = tmp.path();
        fs::write(home.join("profiles/default/installed.json"), answer).unwrap();
        let mut screen = Screen::default();
        screen.act(home, "installed", "", None).unwrap();
        assert_eq!(screen.rows.len(), 1);
        screen.act(home, "toggle", "", None).unwrap();
        assert_eq!(mods_of(home)[0]["on"], false);
        assert!(!home.join("profiles/default/switch").exists());
    }
    // (nor one that does not start, or has no mod tools)
    for flag in ["info", "tools"] {
        let tmp = failed_build();
        let home = tmp.path();
        if flag == "info" {
            fs::write(home.join("versions/v3.2.0/Longshot.x86_64.info-down"), []).unwrap();
        } else {
            fs::write(home.join("profiles/default/without-mod-tools"), []).unwrap();
        }
        let mut screen = Screen::default();
        screen.act(home, "installed", "", None).unwrap();
        screen.act(home, "toggle", "", None).unwrap();
        assert_eq!(mods_of(home)[0]["on"], false);
    }
}

/// The builder that was left refuses to switch the mod: the launcher turns it off itself.
#[cfg(unix)]
#[test]
fn a_mod_the_builder_left_behind_does_not_switch_is_turned_off() {
    let tmp = failed_build();
    let home = tmp.path();
    write_mods(home, &json!([{"id":"a/gone","hash":"ab","on":true}]));
    fs::write(
        home.join("profiles/default/installed.json"),
        r#"{"ok":true,"result":{"mods":[{"id":"a/gone","on":true,"state":"missing"}]}}"#,
    )
    .unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(mods_of(home)[0]["on"], false);
    assert_eq!(screen.rows[0]["on"], false);
    // (one put in the folder by hand, which the list does not name, too)
    let folder = home.join("profiles/default/mods/deep/loose/romfs");
    fs::create_dir_all(folder).unwrap();
    let on = r#"{"ok":true,"result":{"mods":[{"id":"local/deep/loose","on":true}]}}"#;
    fs::write(home.join("profiles/default/installed.json"), on).unwrap();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(
        mods_of(home)[1],
        json!({"id":"local/deep/loose","on":false})
    );
    assert_eq!(screen.rows[screen.selection]["id"], "local/deep/loose");
    // (on again is not forced: what the builder says stands)
    screen.act(home, "installed", "", None).unwrap();
    screen.rows[0]["on"] = json!(false);
    assert!(screen.act(home, "toggle", "", None).is_err());
    assert_eq!(mods_of(home)[0]["on"], false);
}

/// A folder in the profile's `mods` that its list does not name is on for a builder without mod tools.
#[cfg(unix)]
#[test]
fn a_builder_without_mod_tools_has_its_unlisted_folders_switched() {
    let tmp = failed_build();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("without-mod-tools"), []).unwrap();
    fs::create_dir_all(profile.join("mods/loose/romfs")).unwrap();
    fs::write(
        profile.join("mods/loose/mod.json"),
        r#"{"id":"local/loose","name":"Loose"}"#,
    )
    .unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    let ids = |screen: &Screen| -> Vec<_> { screen.rows.iter().map(|r| r["id"].clone()).collect() };
    assert_eq!(ids(&screen), ["demo", "local/loose"]);
    screen.select(1);
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(screen.rows[screen.selection]["id"], "local/loose");
    let on =
        |screen: &Screen| -> Vec<bool> { screen.rows.iter().map(|r| r["on"] == true).collect() };
    assert_eq!(on(&screen), [true, false]);
    assert_eq!(
        super::super::local::installed_rows(&profile).unwrap()[0]["on"],
        false
    );
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(on(&screen), [true, true]);

    // On in the list, by a newer version since removed, and off in that builder's own switches: off for it.
    write_mods(
        home,
        &json!([{"id":"local/loose","path":"mods/loose","on":true}]),
    );
    fs::write(
        profile.join("mods.json"),
        r#"{"mods":[{"id":"local/loose","enabled":false}]}"#,
    )
    .unwrap();
    screen.act(home, "installed", "", None).unwrap();
    assert_eq!(
        (ids(&screen), on(&screen)),
        (vec![json!("local/loose")], vec![false])
    );
    // (a change on disk is read into a blank page, and says the same)
    screen = screen.blank();
    screen.act(home, "disk-refresh", "", None).unwrap();
    assert_eq!(on(&screen), [false]);
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(on(&screen), [true]);
    assert_eq!(
        super::super::local::installed_rows(&profile).unwrap()[0]["on"],
        true
    );
}

/// A builder that does not answer is asked when the page opens, not again for every switch.
#[cfg(unix)]
#[test]
fn a_builder_left_behind_that_does_not_answer_is_asked_once() {
    let tmp = failed_build();
    let home = tmp.path();
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    let builder = fs::read_to_string(&exe).unwrap();
    let asked = home.join("asked");
    let silent = format!(
        r#"#!/bin/sh
echo x >> '{}'
exit 1
"#,
        asked.display()
    );
    fs::write(&exe, silent).unwrap();
    let times = || fs::read_to_string(&asked).unwrap().lines().count();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    let first = times();
    screen.act(home, "toggle", "", None).unwrap();
    screen.act(home, "disk-refresh", "", None).unwrap();
    screen.act(home, "toggle", "", None).unwrap();
    assert_eq!(times(), first);
    assert_eq!(mods_of(home)[0]["on"], true);

    // Opened again, one that answers now is used.
    fs::write(&exe, builder).unwrap();
    screen.act(home, "installed", "", None).unwrap();
    assert_eq!(screen.reach, Reach::Switches);
    assert_eq!(name(&screen.rows[0]), "Example");

    // A version finished meanwhile is taken up at the next action.
    fs::write(
        home.join("versions/v3.2.0/version.json"),
        r#"{"format":1,"id":"v3.2.0","version":"v3.2.0"}"#,
    )
    .unwrap();
    screen.act(home, "disk-refresh", "", None).unwrap();
    assert_eq!(screen.reach, Reach::Full);
}

/// Two builds that failed: a mod turned off with the newer one's builder is off for the older one's too, which is the
/// one Try again may use.
#[cfg(unix)]
#[test]
fn a_mod_turned_off_is_off_for_every_builder_left_behind() {
    let tmp = home_with(&json!([{"id":"local/quick","path":"mods/quick","on":true}]));
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("mods/quick/mod.json"),
        r#"{"id":"local/quick","name":"Quick Text"}"#,
    )
    .unwrap();
    fs::write(
        profile.join("mods.json"),
        r#"{"mods":[{"id":"local/quick","enabled":true}]}"#,
    )
    .unwrap();
    // (as the builder writes it: the profile's list alone)
    super::super::local::switch_listed(&profile, &json!({"id":"local/quick"}), false).unwrap();
    assert_eq!(mods_of(home)[0]["on"], false);
    assert!(super::super::local::pending(&profile).unwrap().is_empty());
    let older = crate::home::read_json(&profile.join("mods.json")).unwrap();
    assert_eq!(older["mods"][0]["enabled"], false);
}

#[cfg(unix)]
#[test]
fn an_installed_version_s_failure_is_still_said() {
    let tmp = fixture();
    let home = tmp.path();
    fs::write(
        home.join("profiles/default/installed.json"),
        r#"{"ok":false,"error":{"text":"Profile unavailable"}}"#,
    )
    .unwrap();
    let error = Screen::default()
        .act(home, "installed", "", None)
        .unwrap_err();
    assert!(error.to_string().contains("Profile unavailable"));
}
