#[cfg(unix)]
use super::builder::{name, run};
use super::{
    Screen, Section,
    builder::{Refused, args, word},
    settings::json as setting_json,
    view::preview_args,
    words::{Permissions, Words},
};
use serde_json::json;
#[cfg(unix)]
use std::fs;

mod no_version;

/// What a review says: its sections' lines, in order.
pub(super) fn says(review: &super::Review) -> String {
    review
        .parts
        .iter()
        .flat_map(|part| part.lines.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn screen(rows: serde_json::Value, resolution: serde_json::Value) -> Screen {
    Screen {
        section: Section::Installed,
        rows: rows.as_array().unwrap().clone(),
        resolution,
        ..Default::default()
    }
}

#[test]
fn installed_lines_come_from_the_builder_documents() {
    let s = screen(
        json!([{"id":"quick", "on":true, "state":"held","why":"Needs Text Core.",
            "code_hash":"abc","trust":{"asks":true,"unsafe":{"missing":["hooks.unsafe"]}},
            "warning":"This mod changes the game's code.",
            "manifest":{"author":"Example","runtime":"ts","reads":["text-core:size"],
                "dependencies":[{"kind":"required","id":"text-core","range":">= 2.0"}],
                "permissions":{"required":["settings.read","net:wss://tiles.example.org"]}}}]),
        json!({"order":[],"off":[{"id":"quick","reason":"dependency-disabled","text":"Text Core is off."}],
               "needs":{"quick":[{"dep":{"kind":"required","id":"text-core","range":">= 2.0"},"state":"off","have":"2.1"}]}}),
    );
    // (what to act on, a short line each: never the builder's sentences about the build)
    let status = s.status(&s.rows[0]);
    assert_eq!(
        status,
        ["It does not run until you allow it: it has full access to the running game.",]
    );
    let parts = s.installed_parts(&s.rows[0]);
    let labels: Vec<&str> = parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["", "IT ASKS FOR", ""]);
    assert_eq!(
        (parts[0].style, parts[1].style, parts[2].style),
        ("status", "tags", "note")
    );
    // (the permissions as chips, the servers first)
    assert_eq!(
        parts[1].lines,
        [
            "Talk to wss://tiles.example.org",
            "See the settings of other mods it names"
        ]
    );
    assert_eq!(
        parts[2].lines,
        ["Reads, never changes, these settings of other mods: text-core › size."]
    );
    assert!(word("--yes").is_err());
}

#[test]
fn a_code_mod_waiting_for_a_build_says_only_what_applies_it() {
    let s = screen(
        json!([{"id":"local/l3-sprint-toggle","on":true,"state":"held","code_hash":"abc",
            "trust":{"asks":false,"unsafe":{"required":["exefs"]}},
            "content":{"exefs_patches":1},
            "build":{"code":"waiting","needs_build":true,"exefs":{"waiting":1}},
            "manifest":{"name":"L3 Sprint Toggle","permissions":{"required":["exefs"]}}}]),
        json!({"order":[],"off":[{"id":"local/l3-sprint-toggle","reason":"held",
            "text":"it waits for a build: its code goes into the game when the game is built again"}],"needs":{}}),
    );
    assert_eq!(
        s.status(&s.rows[0]),
        ["Press Play to build it into the game."]
    );
    let parts = s.installed_parts(&s.rows[0]);
    assert_eq!(parts[1].lines, ["Change the game's own code"]);
    assert!(!says_parts(&parts).contains("Built into the game"));
    assert!(!says_parts(&parts).contains("It will not load"));
}

fn says_parts(parts: &[super::Part]) -> String {
    parts
        .iter()
        .flat_map(|part| part.lines.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_mods_versions_are_listed_newest_first_betas_only_when_asked() {
    let row = json!({"id":"a/hud","source":"https://example.test/repo","version":"1.2.0","sha256":"a",
        "update":{"version":"1.3.0","prerelease":true},"beta":false});
    let mut s = Screen {
        section: Section::Installed,
        rows: vec![row],
        ..Default::default()
    };
    s.versions = vec![
        json!({"version":"1.10.0","loads":false,"why":"1.10.0 needs Longshot >= 9.0.0; this is 4.1.0"}),
        json!({"version":"1.2.0","loads":true}),
        json!({"version":"1.3.0","loads":true,"prerelease":true}),
        json!({"version":"1.1.0","loads":true,"withdrawn":true}),
        json!({"version":"1.9.0","loads":true}),
        json!({"version":"1.9.1-beta.1","loads":true,"prerelease":true}),
        json!({"version":"1.9.1-beta.10","loads":true,"prerelease":true}),
        json!({"version":"1.9.1-beta.2","loads":false,"prerelease":true}),
    ];
    let shown = |s: &Screen| -> Vec<(String, String, bool)> {
        s.version_rows()
            .iter()
            .map(|r| (r.version.to_string(), r.tags.to_string(), r.enabled))
            .collect()
    };
    let no_betas = shown(&s);
    assert_eq!(
        no_betas.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["1.10.0", "1.9.0", "1.2.0", "1.1.0"],
        "by number, newest first; the beta left out"
    );
    assert!(!no_betas[0].2, "one that does not load can't be chosen");
    assert_eq!(
        (no_betas[2].1.as_str(), no_betas[2].2),
        ("installed", false)
    );
    assert!(!no_betas[3].2, "a withdrawn one can't be chosen");
    s.rows[0]["beta"] = json!(true);
    let betas = shown(&s);
    assert_eq!(
        betas.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        [
            "1.10.0",
            "1.9.1-beta.10",
            "1.9.1-beta.2",
            "1.9.1-beta.1",
            "1.9.0",
            "1.3.0",
            "1.2.0",
            "1.1.0"
        ],
        "a prerelease below its release, its parts by value"
    );
    assert_eq!(
        betas[5],
        ("1.3.0".into(), "beta · recommended".into(), true)
    );
    assert!(
        !betas[2].2,
        "loads: false without a reason still can't be chosen"
    );
    assert_eq!(
        s.version_rows()[2].note.as_str(),
        "Does not run on this version of the game."
    );
    // (a stable above its betas at the same numbers; a beta above the release before it)
    let order = super::view::version_order;
    assert!(order("1.9.1") > order("1.9.1-beta.10"));
    assert!(order("1.9.1-beta.10") > order("1.9.1-beta.2"));
    assert!(order("1.9.1-beta.1") > order("1.9.0"));
    assert!(
        order("1.9.1-rc.1") > order("1.9.1-beta.1"),
        "words by their letters"
    );
}

#[test]
fn a_beta_is_marked_and_a_release_that_does_not_load_says_why() {
    let s = Screen {
        section: Section::Discover,
        ..Default::default()
    };
    // (a beta's review says what it is)
    let parts =
        s.release_parts(&json!({"version":"1.3.0","prerelease":true,"loads":true,"fits":true}));
    let note = parts.iter().find(|p| p.label == "NOTE").expect("a note");
    assert_eq!(
        note.lines,
        ["Beta: offered only when Get beta versions is on for this mod."]
    );
    let old = s.release_parts(&json!({"version":"0.1.0","fits":false}));
    assert_eq!(
        old.iter().find(|p| p.label == "NOTE").unwrap().lines,
        ["Does not run on this version of the game."],
        "an older builder's details: no loads, the fit alone"
    );
    // (Discover's row: the release an install takes, marked a beta)
    let row = json!({"id":"a/hud","source":"https://example.test/repo",
        "latest":{"version":"1.1.0","prerelease":true},"held":{"version":"1.3.0","why":"1.3.0 needs Longshot >= 4.2.0; this is 4.1.0"}});
    assert!(
        s.row(&row).meta.ends_with("v1.1.0 (beta)"),
        "{}",
        s.row(&row).meta
    );
    let parts = s.discover_parts(&row);
    assert!(
        parts.iter().any(|p| p
            .lines
            .iter()
            .any(|l| l.contains("Held back: 1.3.0 needs Longshot >= 4.2.0"))),
        "the held one said on its card"
    );
}

#[test]
fn a_mod_says_what_it_does_and_links_to_its_source_above_its_licence() {
    use super::view::{about, link_ok, source_code};
    let row = json!({"id":"a/hud","summary":"Hearts.","description":"Draws Link's hearts.",
        "source_code":"https://git.example/a/hud/","licence":"MIT","source":"https://example.test/repo"});
    let mut s = Screen {
        section: Section::Discover,
        rows: vec![row.clone()],
        ..Default::default()
    };
    let parts = s.discover_parts(&row);
    let labels: Vec<&str> = parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["ABOUT", "FROM", "SOURCE CODE", "LICENCE"]);
    assert_eq!(parts[0].lines, ["Draws Link's hearts."]);
    assert_eq!(parts[2].style, "link");
    assert_eq!(
        parts[2].lines,
        ["https://git.example/a/hud/", "git.example/a/hud"]
    );
    assert_eq!(
        super::view::shown_link(
            "https://git.magicbean.dev/HumanBean/LongshotMods/src/branch/main/mods/map-journal"
        ),
        "git.magicbean.dev/…/mods/map-journal"
    );
    // (no description: the summary; neither: no section)
    assert_eq!(
        about(&[&json!({"summary":"Hearts."})]).as_deref(),
        Some("Hearts.")
    );
    assert_eq!(about(&[&json!({})]), None);
    // (an installed mod: its manifest's)
    s.section = Section::Installed;
    let installed = json!({"id":"a/hud","on":true,"trust":{"asks":false},
        "manifest":{"description":"From the manifest.","sourceCode":"https://git.example/a/hud","licence":"GPL-3.0-or-later"}});
    let parts = s.installed_parts(&installed);
    let labels: Vec<&str> = parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["ABOUT", "SOURCE CODE", "LICENCE"]);
    assert_eq!(parts[0].lines, ["From the manifest."]);
    assert_eq!(parts[2].lines, ["GPL-3.0-or-later"]);
    // (only an https:// address is a link)
    for bad in [
        "http://git.example/a",
        "https://",
        "https:///x",
        "https://a b",
        "file:///etc/passwd",
        "javascript:x",
    ] {
        assert!(!link_ok(bad), "{bad}");
        assert!(s.source_link(Some(bad)).is_none(), "{bad}");
    }
    assert!(link_ok("https://git.example/a/hud"));
    assert_eq!(source_code(&json!({"source_code":""})), None);
}

#[test]
fn a_mod_that_will_not_load_offers_what_the_resolver_previews() {
    let mut s = screen(
        json!([{"id":"quick","on":true,"state":"not-loaded","trust":{"asks":false}},
               {"id":"text-core","on":false,"state":"off","trust":{"asks":false}}]),
        json!({"order":[],"off":[{"id":"quick","reason":"dependency-disabled","text":"Text Core is off."}],
               "needs":{"quick":[{"dep":{"kind":"required","id":"text-core","range":"*"},"state":"off"}]}}),
    );
    s.switch_on = vec![("quick".into(), vec!["text-core".into()])];
    s.select(0);
    assert!(matches!(&s.dependency, Some(super::Dependency::Enable(ids)) if ids == &["text-core"]));
    assert_eq!(
        s.status(&s.rows[0]),
        ["It will not load: Text Core is off."]
    );
    assert!(s.page_notes().contains("1 mod that is on will not load"));
    assert_eq!(
        preview_args(&["text-core".into(), "lib".into()]).unwrap(),
        args(&["resolve", "--on", "text-core", "--on", "lib"])
    );
}

#[test]
fn repository_chips_say_the_shared_owner_once_and_keep_reading_order() {
    let ids: Vec<String> = [
        "longshotmods/rupee-alarm",
        "longshotmods/map-journal",
        "longshotmods/sound-cues",
    ]
    .map(String::from)
    .to_vec();
    let (prefix, lines) = super::view::chip_lines(&ids);
    assert_eq!(prefix, "longshotmods");
    assert_eq!(lines.concat(), ["rupee-alarm", "map-journal", "sound-cues"]);
    let (prefix, _) = super::view::chip_lines(&["a/x".into(), "b/y".into()]);
    assert!(prefix.is_empty());
}

#[test]
fn refusals_and_the_not_set_up_profile_are_said_in_the_page_s_words() {
    let s = Screen::default();
    let said = s.say(
        &Refused {
            code: "no_game".into(),
            text: "the profile names no game files".into(),
            profile_op: true,
        }
        .into(),
    );
    assert!(said.starts_with("This profile has no game files yet"));
    let own = s.say(
        &Refused {
            code: "bad_args".into(),
            text: "not one of its values".into(),
            profile_op: true,
        }
        .into(),
    );
    assert_eq!(own, "not one of its values");
    // (not_found: "no longer in the profile" only for an op on the profile's mods; else the builder's words)
    let gone = |profile_op| {
        s.say(
            &Refused {
                code: "not_found".into(),
                text: "sprint.zip holds no mod Longshot reads".into(),
                profile_op,
            }
            .into(),
        )
    };
    assert!(gone(true).starts_with("This mod is no longer in the profile"));
    assert_eq!(gone(false), "sprint.zip holds no mod Longshot reads");
}

#[test]
fn settings_are_sent_as_the_builder_takes_them() {
    let choice = json!({"id":"mode","type":"choice","options":["Off","Fast"],"value":1});
    assert_eq!(setting_json(&choice, "1", ""), "1");
    assert_eq!(setting_json(&json!({"type":"toggle"}), "true", ""), "true");
    assert_eq!(setting_json(&json!({"type":"number"}), "3", ""), "3");
    assert_eq!(setting_json(&json!({"type":"slider"}), "0,5", ""), "0.5");
    assert_eq!(
        setting_json(&json!({"type":"text"}), "a \"b\"", ""),
        "\"a \\\"b\\\"\""
    );
    assert_eq!(
        setting_json(&json!({"type":"keybind"}), "F1", ""),
        "{\"key\":\"F1\",\"pad\":null}"
    );
}

#[test]
fn a_number_is_sent_unscaled_on_its_step_without_its_unit() {
    let slider = json!({"type":"slider","min":1,"max":10,"step":1,"unit":"m"});
    // (the box held the builder's text, "5m": sent as it was, the builder refused it)
    assert_eq!(setting_json(&slider, "5m", ""), "5");
    assert_eq!(setting_json(&slider, "12", ""), "10");
    let tenths = json!({"type":"slider","min":0,"max":1,"step":0.1});
    // (a dragged slider's float: 0.3 as an f32)
    assert_eq!(setting_json(&tenths, &(0.3f32).to_string(), ""), "0.3");
    assert_eq!(setting_json(&tenths, "0.30000001192092896", ""), "0.3");
    let quarters = json!({"type":"slider","min":0.5,"max":3,"step":0.25});
    assert_eq!(setting_json(&quarters, "1.1", ""), "1");
    assert_eq!(setting_json(&quarters, "1.2", ""), "1.25");
    // (a number shown times its displayScale is typed as shown)
    let rate = json!({"type":"number","min":5,"max":40,"step":1,"unit":"x","displayScale":0.1});
    assert_eq!(setting_json(&rate, "1.5x", ""), "15");
    assert_eq!(setting_json(&rate, "1,5", ""), "15");
    assert_eq!(
        setting_json(&json!({"type":"number","unit":"m"}), "abc", ""),
        "\"abc\""
    );
    // (a max off the step: the last step below it, which the builder takes, never the max itself)
    let fours = json!({"type":"slider","min":0,"max":10,"step":4});
    assert_eq!(setting_json(&fours, "10", ""), "8");
    assert_eq!(setting_json(&fours, "12", ""), "8");
    assert_eq!(setting_json(&fours, "-3", ""), "0");
    let thirds = json!({"type":"slider","min":-10,"max":10,"step":3});
    assert_eq!(setting_json(&thirds, "10", ""), "8");
    // (a fine step, and a number with none, keep their digits)
    let fine = json!({"type":"number","min":0,"max":1,"step":0.333333333});
    assert_eq!(setting_json(&fine, "0.67", ""), "0.666666666");
    assert_eq!(
        setting_json(&json!({"type":"number"}), "1.23456789", ""),
        "1.23456789"
    );
    assert_eq!(setting_json(&json!({"type":"number"}), "-2", ""), "-2");
    assert_eq!(
        setting_json(&json!({"type":"number"}), "12345678901234", ""),
        "12345678901234"
    );
    assert_eq!(
        setting_json(&json!({"type":"number","max":0.9999999999996}), "1", ""),
        "0.9999999999996"
    );
    // (a unit written with its space, " s", typed without it)
    let fuse = json!({"type":"slider","min":5,"max":40,"step":1,"unit":" s"});
    assert_eq!(setting_json(&fuse, "15s", ""), "15");
    assert_eq!(setting_json(&fuse, "15 s", ""), "15");
    let scaled = json!({"type":"number","unit":"x","displayScale":0.1});
    assert_eq!(setting_json(&scaled, "1.5x", ""), "15");
}

#[test]
fn a_number_saved_as_its_box_shows_it_keeps_its_value() {
    // (a box shows the value with the decimals it needs: 1.25 at 0.1 is 0.125, never 0.1, which saves 1)
    for (setting, value) in [
        (
            json!({"type":"number","min":0,"step":0.25,"displayScale":0.1}),
            1.25,
        ),
        (
            json!({"type":"number","min":0,"step":1,"displayScale":0.1}),
            15.0,
        ),
        (json!({"type":"number","displayScale":0.3}), 0.1),
        (
            json!({"type":"number","min":5,"max":40,"step":1,"displayScale":0.1,"unit":"x"}),
            40.0,
        ),
    ] {
        let mut s = setting.clone();
        s["id"] = json!("n");
        s["value"] = json!(value);
        s["editable"] = json!(true);
        let screen = Screen {
            settings: vec![s.clone()],
            ..Screen::default()
        };
        let shown = screen.setting_rows()[0].value.to_string();
        assert_eq!(
            setting_json(&s, &shown, "").parse::<f64>().ok(),
            Some(value),
            "{setting} at {value}: its box shows {shown:?}"
        );
    }
}

#[test]
fn an_untouched_box_saves_the_value_it_holds_whatever_its_digits() {
    // (a scaled number with every digit a double has: no shorter text saves it back, so an untouched box says its
    // own value; one typed is still a number as shown)
    for (setting, value) in [
        (
            json!({"type":"number","displayScale":0.1}),
            1.2345678901234567,
        ),
        (
            json!({"type":"number","displayScale":0.3,"min":0}),
            0.1 + 0.2,
        ),
    ] {
        let mut s = setting.clone();
        s["id"] = json!("n");
        s["value"] = json!(value);
        s["editable"] = json!(true);
        let screen = Screen {
            settings: vec![s.clone()],
            ..Screen::default()
        };
        let shown = screen.setting_rows()[0].value.to_string();
        assert_eq!(
            setting_json(&s, &shown, "").parse::<f64>().ok(),
            Some(value),
            "{setting} at {value}: its box shows {shown:?}"
        );
    }
    let typed = json!({"type":"number","displayScale":0.1,"value":1.2345678901234567});
    assert_eq!(setting_json(&typed, "1.5", ""), "15");
    // (a value the builder no longer takes, past a max narrowed by an update or off its step, is put on one)
    let narrowed = json!({"type":"number","min":0,"max":100,"step":1,"value":200});
    assert_eq!(setting_json(&narrowed, "200", ""), "100");
    let off = json!({"type":"number","min":0,"step":0.5,"value":1.3});
    assert_eq!(setting_json(&off, "1.3", ""), "1.5");
}

#[test]
fn a_slider_s_step_is_a_whole_number_past_a_float_s_reach() {
    // (step 16777217 and 16777216 are one float: the page compares steps as whole numbers)
    let screen = Screen {
        settings: vec![
            json!({"id":"far","type":"slider","min":0,"max":100_000_000,"step":1,
            "value":16_777_217,"editable":true}),
        ],
        ..Screen::default()
    };
    assert_eq!(screen.setting_rows()[0].index, 16_777_217);
    assert_eq!(
        screen.slider_value(0, 16_777_217).as_deref(),
        Some("16777217")
    );
}

#[test]
fn a_slider_reads_the_same_at_rest_and_held_at_its_step_whatever_the_builder() {
    // (a builder from before displayScale was given gives the scaled text and no scale: the page cannot scale a step
    // it is moved to, so at rest it shows the step as it does held, unscaled; one that gives the scale shows the
    // game's row's words both ways)
    for (setting, words) in [
        (
            json!({"id":"rate","type":"slider","min":5,"max":40,"step":1,"unit":"x","value":15,"text":"1.5x",
                "is_default":false,"editable":true}),
            "15x",
        ),
        (
            json!({"id":"rate","type":"slider","min":5,"max":40,"step":1,"unit":"x","displayScale":0.1,"value":15,
                "text":"1.5x","is_default":false,"editable":true}),
            "1.5x",
        ),
    ] {
        let screen = Screen {
            settings: vec![setting.clone()],
            ..Screen::default()
        };
        let row = &screen.setting_rows()[0];
        super::settings::show(&screen.settings);
        let held = super::settings::slider_text(0, row.index);
        assert_eq!(
            (row.shown.as_str(), held.as_str()),
            (words, words),
            "{setting}"
        );
    }
    // (one shown alone, read-only, never held: the builder's text, scaled)
    let shown_alone = json!({"id":"rate","type":"slider","min":5,"max":40,"step":1,"unit":"x","value":15,
        "text":"1.5x","is_default":false,"editable":false});
    let screen = Screen {
        settings: vec![shown_alone],
        ..Screen::default()
    };
    assert_eq!(screen.setting_rows()[0].shown, "1.5x");
}

#[test]
fn a_number_with_no_min_keeps_its_steps_below_naught() {
    // (futondestroyer: no `min`, a `max` of -3 on a step of 2 from 0: its last step is -4, index -2, never 0)
    let below =
        json!({"type":"number","max":-3,"step":2,"value":-4,"is_default":true,"editable":true});
    for (typed, sent) in [
        ("0", "-4"),
        ("-2", "-4"),
        ("-4", "-4"),
        ("-5", "-6"),
        ("-6", "-6"),
    ] {
        assert_eq!(setting_json(&below, typed, ""), sent, "{typed}");
    }
    // (a slider's steps run from its `min`: one without a `min` is a box)
    let screen = Screen {
        settings: vec![
            json!({"id":"s","type":"slider","max":-3,"step":2,"value":-4,"editable":true}),
        ],
        ..Screen::default()
    };
    assert_eq!(screen.setting_rows()[0].kind, "field");
}

#[test]
fn a_slider_released_where_it_is_saves_a_value_the_builder_would_put_on_a_step() {
    // (futondestroyer: a value kept off its step after a mod's update, or a preset out of its bounds, shows as the
    // step nearest it; let go there, the slider saves that step, which replaces it, so the row is not `exact`)
    let rows = |value: f64| {
        let screen = Screen {
            settings: vec![
                json!({"id":"s","type":"slider","min":0,"max":10,"step":0.5,"value":value,
                "is_default":false,"editable":true}),
            ],
            ..Screen::default()
        };
        let row = &screen.setting_rows()[0];
        (row.index, row.exact)
    };
    assert_eq!(rows(1.5), (3, true), "on its step");
    assert_eq!(rows(1.3), (3, false), "off its step");
    assert_eq!(rows(-1.0), (0, false), "a preset below its min");
    assert_eq!(rows(12.0), (20, false), "a preset past its max");
    // (BeanBot's F12: a value the builder takes on the step past the last, within a millionth of one, is shown at the
    // last; let go there, the slider saves it)
    let screen = Screen {
        settings: vec![
            json!({"id":"s","type":"slider","min":0,"max":0.99999999995,"step":0.1,
            "value":0.99999999995,"is_default":false,"editable":true}),
        ],
        ..Screen::default()
    };
    let row = &screen.setting_rows()[0];
    assert_eq!(
        (row.index, row.exact),
        (9, false),
        "just below a step past its max"
    );
}

#[test]
fn a_slider_shown_as_a_box_is_listed_anew_once_saved() {
    // (a slider without steps is a box: saved, it is listed anew, never left showing what was typed)
    let mut screen = Screen {
        settings: vec![json!({"id":"b","type":"slider","min":0,"value":3,"editable":true})],
        ..Screen::default()
    };
    let _ = screen.set_setting(
        std::path::Path::new("no-such-home"),
        0,
        Some(("99".into(), String::new())),
    );
    assert_eq!(screen.relist_settings.get(), Some(0));
}

#[test]
fn a_value_is_sent_with_every_digit_it_has_and_never_past_its_max() {
    // (the last step at or below the max, never one a hair above it)
    let below = json!({"type":"number","min":0,"max":0.99999999995,"step":0.1});
    assert_eq!(setting_json(&below, "1", ""), "0.9");
    // (a number with no step and no scale is sent as typed)
    assert_eq!(
        setting_json(&json!({"type":"number"}), "1234567890123456", ""),
        "1234567890123456"
    );
    // (a step finer than 15 decimals keeps its digits)
    let fine = json!({"type":"number","min":0,"max":1,"step":0.0000000000000001});
    let sent = setting_json(&fine, "0.0000000000000003", "");
    assert_eq!(sent.parse::<f64>().ok(), Some(0.0000000000000003), "{sent}");
}

#[test]
fn a_slider_is_a_slider_and_a_number_shows_as_the_game_shows_it() {
    let screen = Screen {
        settings: vec![
            json!({"id":"distance","type":"slider","label":"Bomb distance","min":1,"max":10,"step":1,"unit":"m",
            "value":5,"text":"5m","is_default":true,"editable":true,"store":"profile","scope":"profile"}),
            json!({"id":"rate","type":"slider","label":"Rate","min":5,"max":40,"step":1,"unit":"x","displayScale":0.1,
            "value":15,"text":"1.5x","is_default":false,"editable":true,"store":"global","scope":"global"}),
            json!({"id":"count","type":"number","label":"Count","min":5,"max":40,"step":1,"displayScale":0.1,
            "value":10,"text":"1.0","is_default":true,"editable":true,"store":"global","scope":"global"}),
            json!({"id":"go","type":"button","label":"Go","value":null,"text":"","is_default":true,"editable":true,
            "store":"global","scope":"global"}),
        ],
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    let distance = &rows[0];
    assert_eq!(distance.kind, "slider");
    // (a slider's value is its step's index: 5 m is the fifth step from 1 m)
    assert_eq!((distance.value.as_str(), distance.steps), ("4", 9));
    assert_eq!(distance.shown, "5m");
    let rate = &rows[1];
    assert_eq!(rate.kind, "slider");
    assert_eq!((rate.value.as_str(), rate.steps), ("10", 35));
    // (a step's words as the game's row writes them, worked out from the setting, never the page's floats)
    super::settings::show(&screen.settings);
    assert_eq!(super::settings::slider_text(0, 4), "5m");
    assert_eq!(super::settings::slider_text(1, 11), "1.6x");
    assert_eq!(super::settings::slider_text(2, 0), "");
    let count = &rows[2];
    assert_eq!(count.kind, "field");
    assert_eq!(count.value, "1.0");
    assert_eq!(count.placeholder, "0.5 to 4.0");
    assert!(!rows[3].editable);
    // (read again, the rows are the same: the page changes a row in place only when it changed)
    let again = screen.setting_rows();
    assert!(
        rows.iter()
            .zip(&again)
            .all(|(a, b)| super::view::same_setting(a, b))
    );
    let mut moved = again[0].clone();
    moved.value = "6".into();
    assert!(!super::view::same_setting(&rows[0], &moved));
}

#[test]
fn a_slider_moves_by_steps_and_its_value_is_worked_out_from_the_step() {
    let slider = |min: f64, max: f64, step: f64| json!({"id":"s","type":"slider","min":min,"max":max,"step":step,"value":min,"editable":true});
    let screen = Screen {
        settings: vec![
            // (a fine step far from 0, which a float cannot add to its min)
            slider(1000.0, 1001.0, 0.00001),
            // (a max a hair below a step)
            slider(0.0, 0.99999999995, 0.1),
            // (a range smaller than a float's own error, and one of a single value)
            slider(0.0, 0.0000002, 0.0000001),
            slider(3.0, 3.0, 1.0),
            // (with no step: a box)
            json!({"id":"t","type":"slider","min":0,"max":1,"value":0,"editable":true}),
        ],
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    assert_eq!(
        rows.iter().map(|r| r.steps).collect::<Vec<_>>(),
        [100_000, 9, 2, 0, 0]
    );
    assert_eq!(rows[4].kind, "field");
    assert_eq!(screen.slider_value(0, 1).as_deref(), Some("1000.00001"));
    assert_eq!(screen.slider_value(0, 100_000).as_deref(), Some("1001"));
    assert_eq!(screen.slider_value(1, 9).as_deref(), Some("0.9"));
    // (past its last step: its last)
    assert_eq!(screen.slider_value(1, 10).as_deref(), Some("0.9"));
    assert_eq!(screen.slider_value(2, 2).as_deref(), Some("2e-7"));
    assert_eq!(screen.slider_value(3, 0).as_deref(), Some("3"));
    assert_eq!(screen.slider_value(4, 0), None);
    // (its words as the game's `%g` writes them: a fine step's own digits at 0.1, not a float's)
    super::settings::show(&screen.settings);
    assert_eq!(super::settings::slider_text(0, 10_000), "1000.1");
    assert_eq!(super::settings::slider_text(1, 9), "0.9");
    assert_eq!(super::settings::slider_text(2, 1), "1e-07");
}

#[test]
fn a_slider_at_its_default_shows_its_default_text_and_one_shown_as_a_box_is_saved_unscaled() {
    let near = json!({"id":"near","type":"slider","min":-1,"max":1,"step":0.01,"displayScale":10,"value":-0.01,
        "text":"-0.10","defaultText":"Game's","is_default":true,"editable":true});
    let boxed = json!({"id":"b","type":"slider","min":0,"displayScale":0.1,"value":15,"text":"1.5",
        "is_default":true,"editable":true});
    let screen = Screen {
        settings: vec![near.clone(), boxed.clone()],
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    assert_eq!(rows[0].shown, "Game's");
    assert_eq!(
        (rows[1].kind.as_str(), rows[1].value.as_str()),
        ("field", "1.5")
    );
    assert_eq!(setting_json(&boxed, "1.5", ""), "15");
    // (more steps than the page counts: a box, saved unscaled too)
    let vast = json!({"id":"v","type":"slider","min":0,"max":1e10,"step":1,"displayScale":0.1,"value":15,
        "is_default":true,"editable":true});
    let screen = Screen {
        settings: vec![vast.clone()],
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    assert_eq!(
        (rows[0].kind.as_str(), rows[0].value.as_str()),
        ("field", "1.5")
    );
    assert_eq!(setting_json(&vast, "1.5", ""), "15");
}

/// A mod's settings as `mod settings` gives them with the layout fields (Longshot's `settings.get.layout` and
/// `settings.get.presetValues`): a preset, rows in two groups declared apart, a developer row in a tab of its own, an
/// experimental row, one with no group, a read-only text the mod writes, and headings inside the tabs (a developer row
/// starting a run of its own in World).
fn laid_out_settings() -> Vec<serde_json::Value> {
    vec![
        json!({"id":"preset","type":"choice","label":"Preset","options":["Custom","Beginner","Standard"],
            "value":0,"is_default":true,"editable":true,"group":"Seed","developer":false,"experimental":false,
            "heading":"Start","readOnly":false,
            "presetValues":null,"help":"Choose a preset. Custom keeps your own choices.","store":"profile",
            "scope":"profile"}),
        json!({"id":"doors","type":"toggle","label":"Open doors","value":true,"is_default":false,"editable":true,
            "group":"World","developer":false,"experimental":true,"store":"profile","scope":"profile",
            "heading":"Doors","readOnly":false,
            "help":"Doors start open. Closed doors need their key.",
            "presetValues":{"setting":"preset","values":{"Beginner":true,"Standard":false}}}),
        json!({"id":"seed","type":"number","label":"Seed","value":7,"is_default":false,"editable":true,
            "group":"Seed","developer":false,"experimental":false,"presetValues":null,"store":"profile",
            "heading":"Start","readOnly":false,
            "scope":"profile","restart":true,"help":"The seed number."}),
        json!({"id":"plan0","type":"number","label":"Seed part 1","value":0,"is_default":true,"editable":true,
            "group":"Tests","developer":true,"experimental":false,"presetValues":null,"store":"profile",
            "heading":null,"readOnly":false,
            "scope":"profile"}),
        json!({"id":"hearts","type":"slider","label":"Hearts","min":1,"max":20,"step":1,"value":3,
            "is_default":true,"editable":true,"group":null,"developer":false,"experimental":false,"store":"profile",
            "heading":null,"readOnly":false,
            "scope":"profile",
            "presetValues":{"setting":"preset","values":{"Standard":10}}}),
        json!({"id":"code","type":"text","label":"Share code","value":"ABCD-1234","text":"ABCD-1234",
            "is_default":false,"editable":false,"group":"Seed","developer":false,"experimental":false,
            "heading":"Sharing","readOnly":true,"presetValues":null,"store":"profile","scope":"profile",
            "help":"Give this code to a friend."}),
        json!({"id":"keys","type":"toggle","label":"Keys","value":false,"is_default":true,"editable":true,
            "group":"World","developer":false,"experimental":false,"heading":"Doors","readOnly":false,
            "presetValues":null,"store":"profile","scope":"profile"}),
        json!({"id":"debug","type":"toggle","label":"Debug doors","value":false,"is_default":true,"editable":true,
            "group":"World","developer":true,"experimental":false,"heading":"Debug","readOnly":false,
            "presetValues":null,"store":"profile","scope":"profile"}),
        json!({"id":"trace","type":"toggle","label":"Trace","value":false,"is_default":true,"editable":true,
            "group":"World","developer":false,"experimental":false,"heading":"Debug","readOnly":false,
            "presetValues":null,"store":"profile","scope":"profile"}),
    ]
}

fn laid_out(features: super::settings::PageFeatures) -> Screen {
    Screen {
        settings: laid_out_settings(),
        page_features: features,
        ..Screen::default()
    }
}

const BOTH: super::settings::PageFeatures = super::settings::PageFeatures {
    layout: true,
    preset_values: true,
};

#[test]
fn the_page_reads_the_layout_only_from_a_builder_that_gives_it() {
    use super::settings::PageFeatures;
    assert_eq!(
        PageFeatures::of(&json!([
            "settings.get",
            "settings.get.layout",
            "settings.get.presetValues"
        ])),
        BOTH
    );
    assert_eq!(
        PageFeatures::of(&json!(["settings.get.layout"])),
        PageFeatures {
            layout: true,
            preset_values: false
        }
    );
    assert_eq!(PageFeatures::of(&json!(null)), PageFeatures::default());
    // (a builder that does not say it gives them: today's page, whatever the rows hold)
    let old = laid_out(PageFeatures::default());
    assert!(!old.settings_laid_out());
    assert!(old.setting_tabs().0.is_empty());
    let rows = old.setting_rows();
    assert!(rows.iter().all(|r| r.tab == -1
        && !r.developer
        && r.badge.is_empty()
        && r.heading.is_empty()
        && r.heading_tests.is_empty()
        && !r.read_only
        && !r.marked
        && r.detail.is_empty()));
    assert_eq!(
        rows[1].help,
        "Doors start open. Closed doors need their key."
    );
    assert!(rows[1].note.contains("Changed from its default."));
}

#[test]
fn a_mod_without_the_layout_fields_looks_as_before() {
    // (a builder that gives the fields, a mod that uses none of them: rows, help and notes as before)
    let plain = vec![
        json!({"id":"a","type":"toggle","label":"A","value":true,"is_default":false,"editable":true,
            "group":null,"developer":false,"experimental":false,"presetValues":null,"store":"profile",
            "heading":null,"readOnly":false,"presetChanged":false,"scope":"profile","help":"One. Two."}),
    ];
    let new = Screen {
        settings: plain.clone(),
        page_features: BOTH,
        ..Screen::default()
    };
    let old = Screen {
        settings: plain
            .iter()
            .map(|s| {
                let mut s = s.clone();
                for key in [
                    "group",
                    "developer",
                    "experimental",
                    "presetValues",
                    "heading",
                    "readOnly",
                    "presetChanged",
                ] {
                    s.as_object_mut().unwrap().remove(key);
                }
                s
            })
            .collect(),
        ..Screen::default()
    };
    assert!(!new.settings_laid_out());
    assert!(new.setting_tabs().0.is_empty());
    let (new_rows, old_rows) = (new.setting_rows(), old.setting_rows());
    assert_eq!(new_rows.len(), old_rows.len());
    assert!(
        new_rows
            .iter()
            .zip(&old_rows)
            .all(|(a, b)| super::view::same_setting(a, b))
    );
    assert_eq!(new.setting_rows()[0].help, "One. Two.");
}

#[test]
fn a_laid_out_page_has_the_mods_tabs_in_its_order() {
    let screen = laid_out(BOTH);
    assert!(screen.settings_laid_out());
    let (tabs, first) = screen.setting_tabs();
    let tabs: Vec<_> = tabs
        .iter()
        .map(|t| (t.name.to_string(), t.developer))
        .collect();
    // (in the order of each tab's first row; rows with no group share "Other"; a tab of developer rows alone is one)
    assert_eq!(
        tabs,
        [
            ("Seed".to_owned(), false),
            ("World".to_owned(), false),
            ("Tests".to_owned(), true),
            ("Other".to_owned(), false),
        ]
    );
    assert_eq!(first, 0);
    let rows = screen.setting_rows();
    // (rows keep their declared order, each with its tab: the page shows a tab's rows in that order)
    assert_eq!(
        rows.iter().map(|r| r.tab).collect::<Vec<_>>(),
        [0, 1, 0, 2, 3, 0, 1, 1, 1]
    );
    assert!(rows[3].developer && !rows[0].developer);
    assert_eq!(rows[1].badge, "Experimental");
    assert!(rows[0].badge.is_empty());
    // (a page of developer rows first opens on the first tab with others)
    let mut dev_first = laid_out_settings();
    dev_first.rotate_left(3);
    let screen = Screen {
        settings: dev_first,
        page_features: BOTH,
        ..Screen::default()
    };
    assert_eq!(screen.setting_tabs().1, 1);
    // (groups without the layout feature: no tabs)
    let screen = laid_out(super::settings::PageFeatures {
        layout: false,
        preset_values: true,
    });
    assert!(screen.setting_tabs().0.is_empty());
    assert!(
        screen
            .setting_rows()
            .iter()
            .all(|r| r.tab == -1 && r.badge.is_empty())
    );
}

#[test]
fn a_laid_out_row_shows_its_first_sentence_a_mark_when_changed_and_keeps_its_default() {
    let screen = laid_out(BOTH);
    let rows = screen.setting_rows();
    let doors = &rows[1];
    assert_eq!(doors.help, "Doors start open.");
    assert_eq!(
        doors.detail,
        "Closed doors need their key.\n\nKept with this profile."
    );
    // (changed: marked, no note; the mark is the row's bar and its Reset, which puts it back to its default)
    assert!(doors.marked && doors.note.is_empty());
    assert!(doors.editable && !doors.is_default);
    let seed = &rows[2];
    assert_eq!(seed.help, "The seed number.");
    assert_eq!(
        seed.detail,
        "Kept with this profile. Applies at the next start."
    );
    assert!(seed.marked);
    // (at its default: no mark)
    assert!(!rows[0].marked);
    // (a secret's value is never said, changed or not)
    let mut settings = laid_out_settings();
    settings[2]["secret"] = json!(true);
    let screen = Screen {
        settings,
        page_features: BOTH,
        ..Screen::default()
    };
    assert!(!screen.setting_rows()[2].marked);
}

/// The options a row's list shows (a preset's chosen one says "(changed)" when a row it fills in differs from it).
fn options_of(row: &crate::ModSetting) -> Vec<String> {
    use slint::Model as _;
    row.options.iter().map(|o| o.to_string()).collect()
}

#[test]
fn a_preset_is_a_suggestion_every_row_stays_the_players() {
    // (Custom: every row the player's, the list as the mod names its options)
    let screen = laid_out(BOTH);
    let rows = screen.setting_rows();
    assert!(rows[1].editable && rows[4].editable);
    assert_eq!(options_of(&rows[0]), ["Custom", "Beginner", "Standard"]);
    // (Beginner, as the builder wrote it: every row it names holds Beginner's value and stays editable, never greyed,
    // and shows the value `mod settings` gives)
    let mut settings = laid_out_settings();
    settings[0]["value"] = json!(1);
    settings[0]["is_default"] = json!(false);
    let mut screen = Screen {
        settings,
        page_features: BOTH,
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    assert!(rows.iter().all(|r| r.editable || r.read_only));
    assert_eq!(rows[1].value, "true");
    assert!(rows[1].marked, "a row away from its default keeps its mark");
    assert_eq!(options_of(&rows[0]), ["Custom", "Beginner", "Standard"]);
    // (a row Beginner names changed after: the preset's list says so; a row it does not name changes nothing)
    screen.settings[1]["value"] = json!(false);
    screen.settings[4]["value"] = json!(12);
    let rows = screen.setting_rows();
    assert_eq!(
        options_of(&rows[0]),
        ["Custom", "Beginner (changed)", "Standard"]
    );
    assert!(rows[1].editable);
    assert_eq!(rows[1].value, "false");
    // (a change of a row a preset names is the builder's to take: the launcher asks it, refusing nothing)
    let _ = screen.set_setting(
        std::path::Path::new("no-such-home"),
        1,
        Some(("true".into(), String::new())),
    );
    assert_eq!(screen.relist_settings.get(), Some(1));
    // (Standard: compared as JSON values, a number written 10.0 is Standard's 10)
    let mut settings = laid_out_settings();
    settings[0]["value"] = json!(2);
    settings[1]["value"] = json!(false);
    settings[4]["value"] = json!(10.0);
    let mut screen = Screen {
        settings,
        page_features: BOTH,
        ..Screen::default()
    };
    assert_eq!(
        options_of(&screen.setting_rows()[0]),
        ["Custom", "Beginner", "Standard"]
    );
    screen.settings[4]["value"] = json!(11);
    assert_eq!(
        options_of(&screen.setting_rows()[0]),
        ["Custom", "Beginner", "Standard (changed)"]
    );
    // (the builder's own `presetChanged` is taken as it says, whatever the values)
    screen.settings[0]["presetChanged"] = json!(false);
    assert_eq!(
        options_of(&screen.setting_rows()[0]),
        ["Custom", "Beginner", "Standard"]
    );
    screen.settings[4]["value"] = json!(10);
    screen.settings[0]["presetChanged"] = json!(true);
    assert_eq!(
        options_of(&screen.setting_rows()[0]),
        ["Custom", "Beginner", "Standard (changed)"]
    );
    // (a builder without presetValues: no "(changed)", whatever the rows say)
    let mut settings = laid_out_settings();
    settings[0]["value"] = json!(1);
    settings[0]["presetChanged"] = json!(true);
    settings[1]["value"] = json!(false);
    let screen = Screen {
        settings,
        page_features: super::settings::PageFeatures {
            layout: true,
            preset_values: false,
        },
        ..Screen::default()
    };
    assert_eq!(
        options_of(&screen.setting_rows()[0]),
        ["Custom", "Beginner", "Standard"]
    );
}

#[test]
fn a_tab_s_headings_are_drawn_once_before_each_run_of_rows() {
    let screen = laid_out(BOTH);
    let rows = screen.setting_rows();
    let headings = |f: fn(&crate::ModSetting) -> &str| rows.iter().map(f).collect::<Vec<_>>();
    // (each tab's rows in order: Seed is preset, seed, code; World is doors, keys, debug (a developer's), trace)
    assert_eq!(
        headings(|r| r.heading.as_str()),
        ["Start", "Doors", "", "", "", "Sharing", "", "", "Debug"]
    );
    // (with test settings shown, the developer row starts the Debug run)
    assert_eq!(
        headings(|r| r.heading_tests.as_str()),
        ["Start", "Doors", "", "", "", "Sharing", "", "Debug", ""]
    );
    // (a builder without the layout: no headings)
    let old = laid_out(super::settings::PageFeatures::default());
    assert!(
        old.setting_rows()
            .iter()
            .all(|r| r.heading.is_empty() && r.heading_tests.is_empty())
    );
}

#[test]
fn a_read_only_row_shows_its_value_to_copy_and_no_editor() {
    let screen = laid_out(BOTH);
    let code = &screen.setting_rows()[5];
    assert!(code.read_only && !code.editable);
    assert_eq!(code.shown, "ABCD-1234");
    assert_eq!(code.kind, "field");
    // (nothing to put back: no mark, though it is not at its default)
    assert!(!code.marked);
    // (other rows are not read-only; nor is any without the layout)
    assert!(screen.setting_rows()[2].editable && !screen.setting_rows()[2].read_only);
    let old = laid_out(super::settings::PageFeatures::default());
    assert!(old.setting_rows().iter().all(|r| !r.read_only));
}

#[test]
fn a_read_only_switch_or_list_shows_its_value_to_copy_not_its_control() {
    let mut settings = laid_out_settings();
    settings[1]["readOnly"] = json!(true);
    settings[1]["text"] = json!("On");
    settings[0]["readOnly"] = json!(true);
    settings[0]["text"] = json!("Custom");
    let screen = Screen {
        settings,
        page_features: BOTH,
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    for (row, value) in [(&rows[0], "Custom"), (&rows[1], "On")] {
        assert!(row.read_only && !row.editable);
        assert_eq!((row.kind.as_str(), row.shown.as_str()), ("field", value));
    }
}

#[test]
fn a_laid_out_row_says_behind_its_help_where_it_is_kept() {
    let mut settings = laid_out_settings();
    settings[1]["scope"] = json!("save");
    settings[1]["editable"] = json!(false);
    settings[4]["store"] = json!("run");
    settings[4]["editable"] = json!(false);
    settings[2]["scope"] = json!("global");
    settings[3]["store"] = json!("options");
    let screen = Screen {
        settings,
        page_features: BOTH,
        ..Screen::default()
    };
    let rows = screen.setting_rows();
    assert_eq!(
        rows[1].detail,
        "Closed doors need their key.\n\nKept with each save: changed in the game."
    );
    assert_eq!(
        rows[4].detail,
        "For this run of the game only: changed in the game."
    );
    // (one the player changes here: for every profile, or this one's alone)
    assert_eq!(
        rows[0].detail,
        "Custom keeps your own choices.\n\nKept with this profile."
    );
    assert_eq!(
        rows[2].detail,
        "Kept once on this PC. Applies at the next start."
    );
    assert_eq!(rows[3].detail, "Kept with this profile's game settings.");
}

/// A builder that failed to answer once (too busy, stopped) is asked again: only an answer is kept, per program.
#[test]
fn a_builder_s_page_features_are_kept_once_it_answers() {
    use super::settings::{FeaturesOf, PageFeatures};
    let mut known = FeaturesOf::default();
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("Longshot");
    let write = |bytes: &str, seconds: u64| {
        std::fs::write(&program, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(&program).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
    };
    write("one", 1_000_000);
    assert_eq!(known.or_ask(&program, || None), PageFeatures::default());
    assert_eq!(known.or_ask(&program, || Some(BOTH)), BOTH);
    assert_eq!(
        known.or_ask(&program, || panic!("it answered already")),
        BOTH
    );
    // (the program replaced: asked anew)
    write("two", 2_000_000);
    assert_eq!(
        known.or_ask(&program, || Some(PageFeatures::default())),
        PageFeatures::default()
    );
    // (replaced by one of another size with the same time, as a copy that keeps its date is: asked anew too)
    write("three", 2_000_000);
    assert_eq!(known.or_ask(&program, || Some(BOTH)), BOTH);
}

#[test]
fn a_help_s_first_sentence_is_its_short_help() {
    use super::settings::short_help;
    assert_eq!(short_help("One. Two. Three."), ("One.", "Two. Three."));
    assert_eq!(short_help("Just one."), ("Just one.", ""));
    assert_eq!(
        short_help("Version 4.2 only. Then more."),
        ("Version 4.2 only.", "Then more.")
    );
    assert_eq!(short_help("Ready? Go!"), ("Ready?", "Go!"));
    assert_eq!(
        short_help("First line\nSecond line"),
        ("First line", "Second line")
    );
    assert_eq!(short_help("最初の文。次の文。"), ("最初の文。", "次の文。"));
    assert_eq!(short_help("  "), ("", ""));
}

#[test]
fn permissions_are_the_launcher_s_words_else_the_builder_s() {
    let table = Permissions::parse(&json!({"format":1,"permissions":[
        {"name":"new.thing","risk":"low","told":"Can do a new thing"},
        {"name":"relay:<origin>","risk":"medium","told":"Can relay through <origin>","pattern":true}]}));
    let w = Words::default();
    assert_eq!(w.permission("new.thing", &table), "do a new thing");
    assert_eq!(
        w.permission("relay:wss://x.example", &table),
        "relay through wss://x.example"
    );
    assert_eq!(w.permission("unknown.one", &table), "unknown.one");
    assert_eq!(
        w.permission("storage", &table),
        "keep its own data on this PC"
    );
}

#[test]
fn remove_says_what_it_does_first() {
    let mut s = screen(
        json!([{"id":"lib","on":true,"in_profile":true,"kind":"source"},
               {"id":"quick","manifest":{"dependencies":[{"kind":"required","id":"lib","range":"*"}]}},
               {"id":"extra","manifest":{"dependencies":[{"kind":"optional","id":"lib","range":"*"}]}},
               {"id":"local/stray","in_profile":false,"path":"mods/stray"},
               {"id":"system/discord","system":true}]),
        json!({}),
    );
    s.act_remove(0).unwrap();
    let review = s.review.as_ref().unwrap();
    assert_eq!(review.args, args(&["remove", "lib"]));
    for part in [
        "It is on in these profiles, which lose it: this list.",
        "These mods need it and will not load without it: quick.",
        "These mods use it when it is there and run without it: extra.",
    ] {
        assert!(says(review).contains(part), "{part}");
    }
    s.act_remove(3).unwrap();
    assert_eq!(
        s.review.as_ref().unwrap().args,
        args(&["remove", "mods/stray"])
    );
    assert!(s.act_remove(4).is_err());
}

/// A built-in mod's manifest `enabled = "always"` only says it is on with no mods of the player's too; the builder's
/// `required` alone locks its switch (Longshot's docs/modding/system-mods.md, "On, off and required").
#[test]
fn only_a_required_built_in_mod_keeps_its_switch_locked() {
    let always = json!({"switch":{"enabled":"always"}});
    let s = screen(
        json!([{"id":"system/area-names","system":true,"required":false,"on":true,"manifest":always},
               {"id":"system/menu","system":true,"required":true,"on":true,"manifest":always}]),
        json!({}),
    );
    let optional = s.row(&s.rows[0]);
    assert!(optional.switchable);
    assert_eq!(optional.badge, "On");
    let required = s.row(&s.rows[1]);
    assert!(!required.switchable);
    assert_eq!(required.badge, "Always on");
    // (what the toggle refuses with "This built-in mod is required: it stays on.")
    assert!(!super::view::always_on(&s.rows[0]));
    assert!(super::view::always_on(&s.rows[1]));
}

/// A builder from before Longshot's built-in switch (#4296) refuses a built-in's switch with `not_found` (no entry in
/// the profile yet) or `system_not_loaded` (a built-in of the program): said as the version's limit, not "refresh the
/// page". A player's own mod gone is still `not_found`'s usual case.
#[test]
fn a_built_in_switch_an_older_builder_refuses_is_said_as_the_version_s_limit() {
    use super::{actions::old_builtin_switch, refused};
    let builtin = json!({"id":"system/grass","system":true,"required":false});
    let own = json!({"id":"quick"});
    assert!(old_builtin_switch(&builtin, &refused("not_found")));
    assert!(old_builtin_switch(&builtin, &refused("system_not_loaded")));
    assert!(!old_builtin_switch(&builtin, &refused("game_running")));
    assert!(!old_builtin_switch(&own, &refused("not_found")));
    assert!(!old_builtin_switch(
        &builtin,
        &anyhow::anyhow!("not a refusal")
    ));
}

#[cfg(unix)]
fn fixture() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let version = home.join("versions/v3.2.0");
    fs::create_dir_all(version.join("builds/default")).unwrap();
    fs::create_dir_all(home.join("profiles/default")).unwrap();
    fs::create_dir_all(home.join("profiles/p-aabbccdd")).unwrap();
    let exe = version.join("Longshot.x86_64");
    fs::write(&exe,r#"#!/bin/sh
if test "$1" = info; then
  if test -f "$0.info-down"; then exit 1; fi
  if test -f "$0.info-fails"; then rm -f "$0.info-fails"; exit 1; fi
  if ! test -f "$0.old"; then
    echo '{"v":1,"type":"info","protocol":2,"capabilities":{"builder":["gamebanana"]}}'; exit 0
  fi
  echo '{"v":1,"type":"info","protocol":2,"capabilities":{}}'; exit 0
fi
test "$1" = mod && test "$2" = --profile && test "$4" = --output && test "$5" = json || exit 2
profile=$3
shift 5
case "$1" in
 installed) if test -f "$profile/without-mod-tools"; then
     echo '{"v":1,"type":"error","code":"mod_tooling_missing","text":"mod tooling not built in to this builder"}'; exit 125
   fi
   if test -f "$profile/installed.json"; then cat "$profile/installed.json"; exit 0; fi
   echo '{"ok":true,"result":{"format":1,"game":null,"list":{"state":"profile","old_lists":["mods.json"]},"skipped":[{"path":"mods/_old"}],"mods":[{"id":"demo","name":"Example","version":"1.0","on":true,"update":{"version":"2.0"},"source":"https://example.test/repo","sha256":"fixture-digest","code_hash":"abc","trust":{"asks":true,"unsafe":{"required":["unsafe.native"]}},"warning":"Review this code.","manifest":{"settings":[{"id":"mode"}]}}]}}' ;;
 resolve) echo '{"ok":true,"result":{"format":1,"game":null,"switched":[],"order":[],"off":[],"needs":{}}}' ;;
 permissions) if test -f "$profile/permissions.json"; then cat "$profile/permissions.json"; exit 0; fi
   echo '{"ok":true,"result":{"format":1,"permissions":[{"name":"settings.read","risk":"low","told":"Can see the settings of other mods it names"}]}}' ;;
 settings)
   if test "$3" = --set; then printf '%s' "$4" > "$profile/set"; fi
   echo '{"ok":true,"result":{"format":1,"id":"demo","settings":[{"id":"mode","type":"choice","label":"Mode","options":["Off","Fast"],"value":1,"text":"Fast","is_default":false,"editable":true,"store":"global","scope":"global"}],"changed":[]}}' ;;
 build-state) echo '{"ok":false,"command":"build-state","error":{"code":"no_game","text":"no game"},"result":null,"notes":[]}'; exit 1 ;;
 details) echo '{"ok":true,"result":{"versions":[{"version":"2.0","sha256":"123","permissions":["settings.read"]}]}}' ;;
 gc) echo '{"ok":true,"result":{"removed":["example"],"freed":128,"dry_run":true}}' ;;
 enable|disable) test "$2" = demo || exit 2
   # (the list as the builder reads it after the switch, when the test gives one)
   if test -f "$profile/installed.$1.json"; then cp "$profile/installed.$1.json" "$profile/installed.json"; fi
   printf '%s' "$1" > "$profile/switch"; echo '{"ok":true,"result":[]}' ;;
 noisy) head -c 200000 /dev/zero >&2; echo '{"ok":true,"result":"complete"}' ;;
 oversized) head -c 18000000 /dev/zero ;;
 update)
   case " $* " in
     # (as the builder: an update moves one pin and has no plan)
     *" --plan "*) echo '{"ok":false,"command":"update","error":{"code":"usage","text":"mod update: unknown option --plan"},"result":null,"notes":[]}'; exit 2 ;;
     *) printf '%s\n' "$@" > "$profile/updated"; echo '{"ok":true,"result":[]}' ;;
   esac ;;
 install)
   case " $* " in
     *" --plan "*) echo '{"ok":true,"result":{"plan":[{"id":"dependency","version":"1.2","needed_by":"a/new"},{"id":"a/new","version":"2.0"}],"missing":[]}}' ;;
     *) touch "$profile/installed-mod"; echo '{"ok":true,"result":{"id":"a/new"}}' ;;
   esac ;;
 import)
   name=; plan=; replace=; prev=
   for a in "$@"; do
     if test "$prev" = --replace; then replace="$replace $a"; fi
     case "$a" in --name=*) name=${a#--name=} ;; --plan) plan=1 ;; esac; prev=$a
   done
   if test -f "$profile/without-mod-tools"; then
     echo '{"v":1,"type":"error","code":"mod_tooling_missing","text":"mod tooling not built in to this builder"}'; exit 125
   fi
   if test -z "$name"; then name=$(basename "$2"); name=${name%.*}; fi
   slug=$(printf '%s' "$name" | tr 'A-Z ' 'a-z-')
   replaces=false; if test -d "$profile/mods/local~$slug"; then replaces=true; fi
   code=false; if test -f "$profile/import-code"; then code=true; fi
   if test -n "$plan"; then
     echo "{\"ok\":true,\"result\":[{\"id\":\"local/$slug\",\"kind\":\"import\",\"sha256\":\"f00d\",\"replaces\":$replaces,\"same_content\":false,\"code\":$code,\"permissions\":[],\"left_out\":[\"cheats/c.txt\"]}]}"
   elif test $replaces = true && ! case " $replace " in *" local/$slug "*) true ;; *) false ;; esac; then
     echo '{"ok":false,"error":{"code":"refused","text":"the profile has a mod of this id"}}'; exit 1
   else touch "$profile/imported"; echo '{"ok":true,"result":[]}'; fi ;;
 add)
   if test -f "$profile/reject-add"; then
     echo '{"ok":false,"error":{"code":"invalid_mod","text":"The builder rejected this mod."}}'; exit 1
   elif test -f "$profile/packed-emulator" && test "$3" = --plan; then
     echo '{"ok":false,"error":{"code":"not_found","text":"no mod.toml at its root or in its one top folder"}}'; exit 1
   elif test -f "$profile/plan.json" && test "$3" = --plan; then
     # (the mod's files change right before the plan reads them, when the test gives the list as it is after)
     if test -f "$profile/installed.plan.json"; then mv "$profile/installed.plan.json" "$profile/installed.json"; fi
     cat "$profile/plan.json"
   elif test -d "$2/romfs"; then
     echo '{"v":1,"type":"error","code":"mod_tooling_missing","text":"mod tooling not built in to this builder"}'
     exit 125
   elif test "$3" = --plan; then
     echo 'Starting the mod tools'
     echo '{"ok":true,"result":{"id":"demo","version":"1.0","replaces":true,"code":true,"permissions":["settings.read"]}}'
   elif test "$3" = --replace || test -z "$3"; then
     printf '%s' "$2" > "$profile/added"
     echo '{"ok":true,"result":{"id":"demo"},"notes":["Added demo"]}'
   else exit 2; fi ;;
 allow) printf '%s\n' "$@" > "$profile/granted"
   if test -f "$profile/installed.allow.json"; then cp "$profile/installed.allow.json" "$profile/installed.json"; fi
   # (where the builder keeps a permission it grants: the profile entry's "granted", its manifest unchanged)
   if test -f "$profile/grants-in-profile"; then
     prev=; perms=
     for a in "$@"; do if test "$prev" = --permissions; then perms=$a; fi; prev=$a; done
     printf '{"v":1,"mods":[{"id":"%s","on":true,"granted":["%s"]}]}' "$2" "$(printf '%s' "$perms" | sed 's/,/","/g')" > "$profile/profile.json"
   fi
   echo '{"ok":true,"result":{"accepted":true}}' ;;
 source)
   if test -f "$profile/sources"; then
     # (a list kept between calls: one address a line)
     case "$2" in
       list) printf '{"ok":true,"result":['; sep=
         while read -r u; do printf '%s{"url":"%s","name":"R"}' "$sep" "$u"; sep=,; done < "$profile/sources"
         echo ']}' ;;
       add) if test -f "$profile/add-fails"; then echo '{"ok":false,"error":{"text":"the index could not be read"}}'; exit 1; fi
         echo "$3" >> "$profile/sources"; echo '{"ok":true,"result":{"name":"Longshot mods","key":"K","mods":[]}}' ;;
       remove) grep -vxF "$3" "$profile/sources" > "$profile/sources.new" || true
         mv "$profile/sources.new" "$profile/sources"; echo '{"ok":true,"result":{}}' ;;
       order) shift 2; printf '%s\n' "$@" > "$profile/sources"; echo '{"ok":true,"result":[]}' ;;
       *) exit 2 ;;
     esac
     exit 0
   fi
   case "$2" in
     list) if test -f "$profile/two-sources"; then
         echo '{"ok":true,"result":[{"url":"https://example.test/repo","name":"Example repo"},{"url":"https://example.test/b","name":"B repo"}]}'
       else echo '{"ok":true,"result":[{"url":"https://example.test/repo","name":"Example repo"}]}'; fi ;;
     order) printf '%s\n' "$@" > "$profile/order"; echo '{"ok":true,"result":[]}' ;;
     refresh) printf '%s\n' "$3" >> "$profile/refreshed"
       case "$3" in
         *down*) printf '{"ok":true,"result":[{"url":"%s","error":"network: no answer"}]}\n' "$3" ;;
         *gone*) echo '{"ok":false,"error":{"code":"refused","text":"not a configured source"}}'; exit 1 ;;
         *) printf '{"ok":true,"result":[{"url":"%s","fetched":"2026-12-15T10:00:00Z","error":null}]}\n' "$3" ;;
       esac ;;
     add) echo '{"ok":true,"result":{"name":"New repo","key":"KEY123","mods":["a/one"]}}' ;;
     *) exit 2 ;;
   esac ;;
 gamebanana)
   if ! test -f "$profile/gb-on" && case "$2" in search|details|updates|adopt) true ;; *) false ;; esac; then
     echo '{"ok":false,"error":{"code":"gamebanana_off","text":"GameBanana is off on this PC"}}'; exit 1
   fi
   case "$2" in
     status) if test -f "$profile/gb-on"; then echo '{"ok":true,"result":{"on":true}}'; else echo '{"ok":true,"result":{"on":false}}'; fi ;;
     on) touch "$profile/gb-on"; echo '{"ok":true,"result":{"on":true}}' ;;
     off) rm -f "$profile/gb-on"; echo '{"ok":true,"result":{"on":false}}' ;;
     search) printf '%s\n' "$@" > "$profile/gb-search"
       echo '{"ok":true,"result":{"mods":[{"mod":7,"name":"L3 Sprint Toggle","author":"Someone","version":"1.1","page":"https://gamebanana.com/mods/7","preview":null,"install":"single","mature":false}],"page":1,"has_next":false}}' ;;
     adopt) printf '%s\n' "$3 $4 $5" >> "$profile/gb-adopted"
       if test "$4" = 97; then echo '{"ok":false,"error":{"code":"refused","text":"not a mod of the profile own mods/"}}'; exit 1; fi
       if test "$4" = 95; then echo '{"ok":false,"error":{"code":"gamebanana_off","text":"GameBanana is off on this PC"}}'; exit 1; fi
       if test "$4" = 96; then echo '{"ok":false,"error":{"code":"content_changed","text":"changed while its file downloaded"}}'; exit 1; fi
       if test "$4" = 98; then echo '{"ok":false,"error":{"code":"failed","text":"GameBanana did not answer"}}'; exit 1; fi
       if test "$4" = 7; then echo "{\"ok\":true,\"result\":{\"id\":\"$3\",\"gamebanana\":{\"mod\":7,\"file\":$5}}}"
       else echo '{"ok":false,"error":{"code":"hash_mismatch","text":"the file holds it with other files"}}'; exit 1; fi ;;
     updates) echo '{"ok":true,"result":[{"id":"local/l3-sprint-toggle","gamebanana":{"mod":7,"file":5},"files":[{"file":6,"name":"sprint.zip","size":2048,"description":"","version":"1.1","archived":false,"installable":true}],"gone":false}]}' ;;
     details) if test "$3" = 92; then echo '{"ok":false,"error":{"code":"network","text":"GameBanana did not answer"}}'; exit 1; fi
       if test "$3" = 93; then
         echo '{"ok":true,"result":{"mod":93,"name":"Unsized","files":[{"file":5,"name":"u.zip","archived":false,"installable":true}]}}'; exit 0
       fi
       if test "$3" = 94; then
         echo '{"ok":true,"result":{"mod":94,"name":"Big","files":[{"file":4,"name":"big.zip","size":3000000000,"archived":true,"installable":true}]}}'; exit 0
       fi
       echo '{"ok":true,"result":{"mod":7,"name":"L3 Sprint Toggle","author":"Someone","version":"1.1","category":"Gameplay","description":"Sprint with L3.","licence":"","page":"https://gamebanana.com/mods/7","pictures":[],"mature":false,"files":[{"file":6,"name":"sprint.zip","size":2048,"description":"","version":"1.1","archived":false,"installable":true,"url":"https://gamebanana.com/dl/6"}],"installed":[]}}' ;;
     *) exit 2 ;;
   esac ;;
 serve) read -r request; printf '%s\n' "$request" >> "$profile/served"
   case "$request" in
     *'"op":"gamebanana_adopt"'*)
       id=$(printf '%s' "$request" | sed 's/.*"id":"\([^"]*\)".*/\1/')
       mod=$(printf '%s' "$request" | sed 's/.*"mod":\([0-9]*\).*/\1/')
       file=$(printf '%s' "$request" | sed 's/.*"file":\([0-9]*\).*/\1/')
       printf '%s\n' "$id $mod $file" >> "$profile/gb-adopted"
       fail() { echo "{\"id\":1,\"ok\":false,\"code\":\"$1\",\"text\":\"$2\"}"; exit 0; }
       test -f "$profile/gb-on" || fail gamebanana_off "GameBanana is off on this PC"
       case "$mod" in
         7) echo "{\"id\":1,\"ok\":true,\"result\":{\"id\":\"$id\",\"gamebanana\":{\"mod\":7,\"file\":$file}}}" ;;
         95) fail gamebanana_off "GameBanana is off on this PC" ;;
         96) fail content_changed "changed while its file downloaded" ;;
         97) fail refused "not a mod of the profile own mods/" ;;
         98) fail failed "GameBanana did not answer" ;;
         *) fail hash_mismatch "the file holds it with other files" ;;
       esac ;;
     *'"plan":true'*)
       if test -f "$profile/serve-nomod"; then
         echo '{"id":1,"ok":false,"code":"not_found","text":"sprint.zip holds no mod Longshot reads"}'; exit 0
       fi
       echo '{"event":"progress","id":1,"text":"downloading sprint.zip","done":1024,"total":2048}'
       # (over the profile's own copy once it is installed)
       replaces=false; if test -f "$profile/installed.json"; then replaces=true; fi
       echo "{\"id\":1,\"ok\":true,\"result\":{\"mod\":7,\"name\":\"L3 Sprint Toggle\",\"file\":{\"file\":6},\"plan\":true,\"mods\":[{\"id\":\"local/l3-sprint-toggle\",\"replaces\":$replaces,\"same_content\":false,\"code\":false,\"kind\":\"import\"}]}}" ;;
     *) if test -f "$profile/serve-partial"; then
          echo '{"id":1,"ok":true,"result":{"mod":7,"name":"L3 Sprint Toggle","file":{"file":6},"plan":false,"mods":[{"id":"local/l3-sprint-toggle","kind":"import","code":false,"replaced":false}],"failed":{"id":"local/second","code":"failed","text":"disk full"}}}'; exit 0
        fi
        if test -f "$profile/serve-waits"; then
          read -r cancel; printf '%s\n' "$cancel" >> "$profile/served"
          echo '{"id":2,"ok":true,"result":{"cancelled":true}}'
          echo '{"id":1,"ok":false,"code":"cancelled","text":"cancelled"}'; exit 0
        fi
        touch "$profile/gb-installed"
        echo '{"id":1,"ok":true,"result":{"mod":7,"name":"L3 Sprint Toggle","file":{"file":6},"plan":false,"mods":[{"id":"local/l3-sprint-toggle","kind":"import","code":false,"replaced":false,"gamebanana":{"mod":7,"file":6,"file_name":"sprint.zip","version":"1.1","name":"L3 Sprint Toggle"}}]}}' ;;
   esac ;;
 search)
   printf '%s\n' "$@" > "$profile/search-args"
   page=0; prev=
   for a in "$@"; do if test "$prev" = --page; then page=$a; fi; prev=$a; done
   if test "$page" = 0; then
     echo '{"ok":true,"result":{"total":3,"page":0,"mods":[{"id":"a/one","name":"One"},{"id":"a/two","name":"Two"}]}}'
   else
     echo '{"ok":true,"result":{"total":3,"page":1,"mods":[{"id":"a/three","name":"Three"}]}}'
   fi ;;
 *) echo '{"ok":false,"error":{"text":"Unknown command"}}'; exit 1 ;;
esac
"#.replace("fixture-digest", &"ab".repeat(32))).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    crate::game::describe_fake_version(&version, "v3.2.0").unwrap();
    tmp
}

#[cfg(unix)]
#[test]
fn manual_add_requires_review_and_cannot_cross_profiles() {
    let tmp = fixture();
    let home = tmp.path();
    let file = home.join("manual mod.lsmod");
    fs::write(&file, []).unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    assert_eq!(name(&screen.rows[0]), "Example");
    // (the notes say only what the player acts on: not the old lists or skipped folders the builder read past)
    assert!(!screen.page_notes().contains("mods.json") && !screen.page_notes().contains("_old"));
    screen.act(home, "add", "", Some(file.clone())).unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Replace demo?");
    assert!(says(review).contains("see the settings of other mods it names"));
    assert!(!home.join("profiles/default/added").exists());
    crate::home::patch_settings(home, &json!({"currentProfile":"p-aabbccdd"})).unwrap();
    assert!(screen.act(home, "confirm", "", None).is_err());
    assert!(!home.join("profiles/p-aabbccdd/added").exists());
    screen.act(home, "add", "", Some(file.clone())).unwrap();
    // Exercise the same reviewed argv without depending on the workstation's running-game state.
    let (result, _) = run(
        home,
        &screen.review.as_ref().unwrap().args,
        screen.identity.as_ref(),
        None,
    )
    .unwrap();
    assert_eq!(result["id"], "demo");
    assert_eq!(
        fs::read_to_string(home.join("profiles/p-aabbccdd/added")).unwrap(),
        file.to_str().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn an_install_reaches_the_profile_only_through_confirm() {
    let tmp = fixture();
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.section = Section::Discover;
    screen.rows = vec![json!({"id":"a/new","name":"New","latest":{"version":"2.0"}})];
    screen.selection = 0;
    screen.act(home, "install", "", None).unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Install New?");
    assert!(says(review).contains("See the settings of other mods it names"));
    assert!(says(review).contains("dependency  v1.2"));
    assert!(review.preview.is_some());
    assert_eq!(
        review.args,
        args(&["install", "a/new", "--version", "2.0", "--sha256", "123"])
    );
    let installed = home.join("profiles/default/installed-mod");
    assert!(!installed.exists());
    screen.act(home, "cancel", "", None).unwrap();
    assert!(screen.review.is_none() && !installed.exists());
}

/// #537: every install from a repository failed with "Invalid argument (os error 22)" in an encrypted home folder.
#[cfg(target_os = "linux")]
#[test]
fn an_install_works_where_the_filesystem_has_no_rename_flags() {
    let tmp = fixture();
    let home = tmp.path();
    let said = crate::fsx::without_rename_flags(|| {
        let mut screen = Screen::default();
        screen.act(home, "installed", "", None).unwrap();
        screen.section = Section::Discover;
        screen.rows = vec![json!({"id":"a/new","name":"New","latest":{"version":"2.0"}})];
        screen.selection = 0;
        screen.act(home, "install", "", None).unwrap();
        let _ = screen.run_job(|screen| screen.act(home, "confirm", "", None));
        screen.message
    });
    assert_eq!(said, "");
    assert!(home.join("profiles/default/installed-mod").exists());
}

/// The log said nothing of a failed install (#537): it names the step and the file, and nothing of the player's.
#[cfg(unix)]
#[test]
fn a_failed_install_is_logged_with_its_step_and_file() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    crate::diagnostics::start(home, false);
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.section = Section::Discover;
    screen.rows = vec![json!({"id":"a/new","name":"New","latest":{"version":"2.0"}})];
    screen.selection = 0;
    screen.act(home, "install", "", None)?;
    fs::create_dir_all(home.join("work/longshot-builder/mods/Other folder"))?;
    assert!(!screen.run_job(|screen| screen.act(home, "confirm", "", None)));
    assert!(
        screen
            .message
            .starts_with("Could not prepare the mod store: Unrecognised mod store: "),
        "{}",
        screen.message
    );
    let folder = home.display().to_string();
    crate::diagnostics::failure(
        "Mods page action failed",
        "",
        &anyhow::anyhow!("Could not read https://token@example.invalid/list\nin {folder}"),
    );
    let log = fs::read_to_string(home.join("logs/launcher.log"))?;
    assert!(
        log.contains(
            "  Mods page action failed (install): Could not prepare the mod store: \
             Unrecognised mod store: <cache>/longshot-builder/mods/Other folder\n"
        ),
        "{log}"
    );
    assert!(
        log.contains("  Mods page action failed: Could not read <address> in <"),
        "{log}"
    );
    assert!(!log.contains(&folder), "{log}");
    // The diagnostic report, made to be shared, says only that it failed.
    let report = home.join("report.txt");
    crate::diagnostics::save(&report)?;
    let report = fs::read_to_string(report)?;
    assert!(report.contains("  Mods page action failed\n"), "{report}");
    assert!(!report.contains("Could not"), "{report}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_new_mod_from_a_file_is_reviewed_before_it_is_added() {
    let tmp = fixture();
    let home = tmp.path();
    let file = home.join("new.lsmod");
    fs::write(&file, []).unwrap();
    fs::write(
        home.join("profiles/default/plan.json"),
        r#"{"ok":true,"result":{"id":"a/new","version":"1.0","replaces":false,"permissions":["settings.read"]}}"#,
    )
    .unwrap();
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(file)).unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Add a/new?");
    assert!(says(review).contains("see the settings of other mods it names"));
    assert!(!review.args.contains(&"--replace".into()));
    assert!(!home.join("profiles/default/added").exists());
}

/// A code mod added from a file and confirmed: its plan (`replaces`, the permissions it lists) and what the builder then
/// asks for it (`required`). Gives back the home, the screen, and its review's section labels.
#[cfg(unix)]
fn add_code_mod(
    replaces: bool,
    required: &[&str],
) -> anyhow::Result<(tempfile::TempDir, Screen, Vec<String>)> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let hash = "cd".repeat(32);
    // (`exefs` is of the unsafe tier, the code's: a low one such as settings.read is quiet, and not the code's)
    fs::write(
        profile.join("permissions.json"),
        json!({"ok":true,"result":{"format":1,"permissions":[
            {"name":"settings.read","risk":"low","told":"Can see the settings of other mods it names"},
            {"name":"exefs","risk":"unsafe","told":"Can change the game's code"}]}})
        .to_string(),
    )?;
    fs::write(
        profile.join("plan.json"),
        json!({"ok":true,"result":{"id":"a/code","version":"1.0","sha256":hash,"replaces":replaces,
            "same_content":false,"code":true,"permissions":["exefs"]}})
        .to_string(),
    )?;
    fs::write(
        profile.join("installed.json"),
        json!({"ok":true,"result":{"format":1,"game":null,"mods":[{"id":"a/code","name":"Code","version":"1.0",
            "on":true,"in_profile":true,"sha256":hash,"code_hash":"abc","warning":"Review this code.",
            "trust":{"asks":true,"unsafe":{"required":required}}}]}})
        .to_string(),
    )?;
    let file = home.join("code.lsmod");
    fs::write(&file, [])?;
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(file))?;
    let labels = screen
        .review
        .as_ref()
        .unwrap()
        .parts
        .iter()
        .map(|part| part.label.clone())
        .collect();
    screen.act(home, "confirm", "", None)?;
    assert!(profile.join("added").exists());
    Ok((tmp, screen, labels))
}

#[cfg(unix)]
#[test]
fn an_added_code_mod_s_warning_is_accepted_with_its_review() -> anyhow::Result<()> {
    let (tmp, screen, labels) = add_code_mod(false, &["exefs"])?;
    assert!(labels.iter().any(|label| label == "THE GAME'S WARNING"));
    // (one question: the review's confirm allowed what it showed)
    assert!(screen.pending_permissions.is_empty() && screen.review.is_none());
    let granted = fs::read_to_string(tmp.path().join("profiles/default/granted"))?;
    assert_eq!(
        granted,
        format!(
            "allow\na/code\n--yes\n--sha256\n{}\n--permissions\nexefs\n",
            "cd".repeat(32)
        )
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_replaced_code_mod_is_asked_about_again() -> anyhow::Result<()> {
    let (tmp, screen, labels) = add_code_mod(true, &["exefs"])?;
    // (its review said the game asks again: it does)
    assert!(!labels.iter().any(|label| label == "THE GAME'S WARNING"));
    assert_eq!(screen.pending_permissions.len(), 1);
    assert!(!tmp.path().join("profiles/default/granted").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_permission_the_review_did_not_list_is_asked_about() -> anyhow::Result<()> {
    let (tmp, screen, _) = add_code_mod(false, &["exefs", "memory.read"])?;
    assert_eq!(screen.pending_permissions.len(), 1);
    assert!(!tmp.path().join("profiles/default/granted").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn update_pins_the_reviewed_release_and_code_grants_pin_the_reviewed_hash() {
    let tmp = fixture();
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "update", "", None).unwrap();
    let update = screen.review.as_ref().unwrap();
    assert!(says(update).contains("See the settings of other mods it names"));
    assert_eq!(update.subtitle, "v1.0 → v2.0");
    assert_eq!(
        update.args,
        args(&[
            "update",
            "demo",
            "--source",
            "https://example.test/repo",
            "--version",
            "2.0",
            "--sha256",
            "123"
        ])
    );
    // (only the confirm moves the mod, to the release reviewed)
    let updated = home.join("profiles/default/updated");
    assert!(!updated.exists());
    screen.act(home, "confirm", "", None).unwrap();
    assert!(screen.review.is_none());
    assert_eq!(
        fs::read_to_string(&updated).unwrap(),
        "update\ndemo\n--source\nhttps://example.test/repo\n--version\n2.0\n--sha256\n123\n"
    );
    // (the code its files bring is asked about on its own)
    screen.pending_permissions.clear();
    // (switching on a mod whose code waits shows the game's warning first)
    screen.act(home, "toggle", "", None).unwrap();
    let grant = screen.review.as_ref().unwrap();
    assert!(says(grant).contains("Review this code.") && says(grant).contains("unsafe.native"));
    assert_eq!(grant.go, "Allow");
    assert_eq!(
        grant.args,
        args(&[
            "allow",
            "demo",
            "--yes",
            "--sha256",
            &"ab".repeat(32),
            "--permissions",
            "unsafe.native"
        ])
    );
}

#[cfg(unix)]
#[test]
fn an_update_from_add_mods_says_the_installed_version() {
    let tmp = fixture();
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.section = Section::Discover;
    screen.rows =
        vec![json!({"id":"a/new","name":"New","installed":"1.0","latest":{"version":"2.0"}})];
    screen.act(home, "pick-version", "2.0", None).unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.args[0], "update");
    assert_eq!(review.subtitle, "v1.0 → v2.0");
}

#[cfg(unix)]
#[test]
fn settings_are_read_and_a_choice_is_set_by_its_index() {
    let tmp = fixture();
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "settings", "", None).unwrap();
    assert!(screen.showing_settings);
    let rows = screen.setting_rows();
    assert_eq!(rows[0].value, "1");
    assert_eq!(rows[0].shown, "Fast");
    // (the reviewed argv: ensure_idle may refuse on a workstation with a running game)
    let (result, _) = run(
        home,
        &args(&["settings", "demo", "--set", "mode=1"]),
        screen.identity.as_ref(),
        None,
    )
    .unwrap();
    assert_eq!(result["settings"][0]["value"], 1);
    assert_eq!(
        fs::read_to_string(home.join("profiles/default/set")).unwrap(),
        "mode=1"
    );
    let error = run(home, &args(&["build-state"]), None, None).unwrap_err();
    assert!(
        screen
            .say(&error)
            .starts_with("This profile has no game files yet")
    );
}

#[cfg(unix)]
#[test]
fn read_errors_and_large_responses_without_blocking_the_builder() {
    let tmp = fixture();
    let home = tmp.path();
    assert_eq!(
        run(home, &args(&["noisy"]), None, None).unwrap().0,
        "complete"
    );
    assert!(
        run(home, &args(&["oversized"]), None, None)
            .unwrap_err()
            .to_string()
            .contains("16 MiB")
    );
    assert_eq!(super::store_gc(home, true).unwrap()["freed"], 128);
}

#[cfg(unix)]
#[test]
fn builder_without_mod_tools_adds_romfs_once_confirmed() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("profile.json"), r#"{"v":1,"mods":[]}"#)?;
    fs::write(profile.join("without-mod-tools"), [])?;
    let folder = home.join("loose-mod");
    fs::create_dir_all(folder.join("romfs"))?;
    fs::write(folder.join("romfs/example"), b"example")?;
    let installed = profile.join("mods/local~loose-mod");
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(folder.clone()))?;
    assert!(screen.basic && screen.review.is_some() && !installed.exists());
    screen.act(home, "cancel", "", None)?;
    assert!(screen.review.is_none() && !installed.exists());
    screen.act(home, "add", "", Some(folder.clone()))?;
    screen.act(home, "confirm", "", None)?;
    assert!(screen.pending_permissions.is_empty());
    assert!(screen.review.is_none());
    assert_eq!(fs::read(installed.join("romfs/example"))?, b"example");
    assert!(installed.join("mod.json").is_file());
    assert!(folder.join("romfs/example").is_file());
    Ok(())
}

#[cfg(unix)]
#[test]
fn installed_switches_can_change_while_the_game_is_running() -> anyhow::Result<()> {
    const CHILD: &str = "LONGSHOT_TEST_MOD_SWITCH_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "mods::tests::installed_switches_can_change_while_the_game_is_running",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("LONGSHOT_TEST_PLAYER_PROCESSES", "Longshot")
            .status()?;
        assert!(status.success());
        return Ok(());
    }

    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let mut screen = Screen::default();
    let busy = crate::players::ensure_idle().unwrap_err().to_string();
    // (a mod whose code waits for its warning counts as off here: start from one already accepted)
    fs::write(
        profile.join("installed.json"),
        r#"{"ok":true,"result":{"mods":[{"id":"demo","on":true}]}}"#,
    )?;
    screen.act(home, "installed", "", None)?;
    assert!(!screen.basic);
    screen.act(home, "toggle", "", None)?;
    assert_eq!(fs::read_to_string(profile.join("switch"))?, "disable");
    // (the list changes while the game runs; a mod's own folder does not)
    let allowed = |screen: &Screen, words: &[&str]| screen.while_playing(&args(words));
    for words in [
        &["order", "demo", "--up"][..],
        &["install", "a/new"],
        &["update", "a/one"],
        &["add", "/mods/new.lsmod"],
        &["import", "/mods/new.zip", "--name=New"],
    ] {
        assert!(allowed(&screen, words), "{words:?}");
    }
    for words in [
        &["add", "/mods/new.lsmod", "--replace"][..],
        &["import", "/mods/new.zip", "--replace", "local/new"],
        &["remove", "demo"],
        &["remove", "mods/stray"],
        &["import", "mods/stray"],
        &["settings", "demo", "--set", "a=1"],
    ] {
        assert!(!allowed(&screen, words), "{words:?}");
    }
    screen.rows[0]["source"] = "https://example.com/mods".into();
    assert!(allowed(&screen, &["remove", "demo"]));
    screen.basic = true;
    assert!(!allowed(&screen, &["order", "demo", "--up"]));
    screen.basic = false;
    if let Err(error) = screen.act(home, "up", "", None) {
        assert_ne!(error.to_string(), busy);
    }
    fs::write(
        profile.join("installed.json"),
        r#"{"ok":true,"result":{"mods":[{"id":"demo","on":false}]}}"#,
    )?;
    screen.act(home, "installed", "", None)?;
    screen.act(home, "toggle", "", None)?;
    assert_eq!(fs::read_to_string(profile.join("switch"))?, "enable");

    fs::write(profile.join("without-mod-tools"), [])?;
    fs::write(profile.join("profile.json"), r#"{"v":1,"mods":[]}"#)?;
    let folder = home.join("fixture-mod");
    fs::create_dir_all(folder.join("romfs"))?;
    super::local::review(&profile, &folder, None)?.apply(&profile)?;
    screen.act(home, "installed", "", None)?;
    assert!(screen.basic);
    assert_eq!(screen.rows[0]["on"], true);
    screen.act(home, "toggle", "", None)?;
    assert_eq!(screen.rows[0]["on"], false);
    screen.act(home, "toggle", "", None)?;
    assert_eq!(screen.rows[0]["on"], true);
    Ok(())
}

#[cfg(unix)]
#[test]
fn romfs_and_two_exefs_mods_produce_one_code_permissions_review() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    fs::write(profile.join("profile.json"), r#"{"v":1,"mods":[]}"#)?;
    fs::write(profile.join("without-mod-tools"), [])?;

    let mixed = home.join("Mixed Mod");
    let code = profile.join("mods/Code Mod");
    let assets = profile.join("mods/Asset Mod");
    for path in [&mixed, &code] {
        fs::create_dir_all(path.join("exefs"))?;
        fs::write(path.join("exefs/code.ips"), b"PATCHEOF")?;
    }
    for path in [&mixed, &assets] {
        fs::create_dir_all(path.join("romfs"))?;
        fs::write(path.join("romfs/asset"), b"fixture asset")?;
    }

    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(mixed))?;
    assert!(screen.review.is_some() && screen.pending_permissions.is_empty());
    screen.act(home, "confirm", "", None)?;
    assert!(screen.review.is_none());
    assert_eq!(screen.pending_permissions.len(), 2);
    let text = super::trust::descriptions(&screen.pending_permissions);
    assert!(text.contains("Code Mod") && text.contains("Mixed Mod"));
    assert!(!text.contains("Asset Mod"));

    fs::write(code.join("exefs/code.ips"), b"changed after review")?;
    assert!(screen.act(home, "confirm", "", None).is_err());
    // (a refusal leaves the question on the screen)
    assert_eq!(screen.pending_permissions.len(), 2);
    assert_eq!(super::trust::pending(home, &exe, &profile)?.len(), 2);
    screen.pending_permissions = super::trust::pending(home, &exe, &profile)?;
    screen.act(home, "confirm", "", None)?;
    assert!(screen.pending_permissions.is_empty());
    assert!(super::trust::pending(home, &exe, &profile)?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn preflight_uses_the_builders_enabled_state_and_pins_the_reviewed_content() {
    use super::trust::pending;
    let tmp = fixture();
    let home = tmp.path();
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    let profile = home.join("profiles/default");
    let hash = "dc".repeat(32);
    let code = json!({"id":"me/code","name":"Demo code","on":true,"live":false,
        "code_hash":"different", "path":"mods/code","in_profile":true,
        "trust":{"asks":true,"unsafe":{"required":["memory.read"]}},"warning":"Can read game memory."});
    let mut off = code.clone();
    off["on"] = json!(false);
    let mut trusted = code.clone();
    trusted["trust"]["asks"] = json!(false);
    let mut loose = code.clone();
    loose["in_profile"] = json!(false);
    loose["path"] = serde_json::Value::Null;
    fs::write(
        profile.join("installed.json"),
        json!({"ok":true,"result":{"mods":[off, trusted, loose, code]}}).to_string(),
    )
    .unwrap();
    let plan = |hash: &str| {
        fs::write(
            profile.join("plan.json"),
            json!({"ok":true,"result":{"id":"me/code","same_content":true,"sha256":hash}})
                .to_string(),
        )
        .unwrap()
    };
    plan(&hash);
    let grants = pending(home, &exe, &profile).unwrap();
    assert_eq!(grants.len(), 1);
    let grant = &grants[0];
    assert!(grant.description().contains("memory.read"));
    assert_eq!(grant.name(), "Demo code");
    assert!(
        grant
            .approve(home, &exe, &home.join("profiles/p-aabbccdd"))
            .is_err()
    );
    plan(&"ab".repeat(32));
    assert!(grant.approve(home, &exe, &profile).is_err());
    assert!(!profile.join("granted").exists());
    plan(&hash);
    grant.approve(home, &exe, &profile).unwrap();
    assert_eq!(
        fs::read_to_string(profile.join("granted")).unwrap(),
        format!("allow\nme/code\n--yes\n--sha256\n{hash}\n--permissions\nmemory.read\n")
    );
}

#[cfg(unix)]
#[test]
fn a_copied_in_code_mod_can_be_allowed_and_the_answer_turns_it_on() -> anyhow::Result<()> {
    const CHILD: &str = "LONGSHOT_TEST_MOD_ALLOW_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // (the child sees no running game, whatever this PC runs)
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "mods::tests::a_copied_in_code_mod_can_be_allowed_and_the_answer_turns_it_on",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("LONGSHOT_TEST_PLAYER_PROCESSES", "none")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let hash = "dc".repeat(32);
    // As the builder lists a manifest mod it found copied into the folder: off, no content hash.
    let row = json!({"id":"demo","name":"Copied","on":false,"path":"mods/copied","in_profile":true,
        "trust":{"asks":true,"unsafe":{"required":["exefs"]}},"warning":"Changes the game's code."});
    fs::write(
        profile.join("installed.json"),
        json!({"ok":true,"result":{"mods":[row]}}).to_string(),
    )?;
    // Its `add --plan` replaces nothing, so the content is never "the same".
    let plan = |replaces: bool| {
        fs::write(
            profile.join("plan.json"),
            json!({"ok":true,"result":{"id":"demo","replaces":replaces,"same_content":false,
                "sha256":hash}})
            .to_string(),
        )
    };
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;

    // One it would replace with other content is still refused.
    plan(true)?;
    let refused = screen.act(home, "toggle", "", None).unwrap_err();
    assert!(refused.to_string().contains("could not be checked"));
    assert!(screen.review.is_none());

    plan(false)?;
    screen.act(home, "toggle", "", None)?;
    assert_eq!(screen.review.as_ref().unwrap().go, "Allow and turn on");
    assert!(!profile.join("granted").exists() && !profile.join("switch").exists());
    screen.act(home, "confirm", "", None)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!("allow\ndemo\n--yes\n--sha256\n{hash}\n--permissions\nexefs\n")
    );
    assert_eq!(fs::read_to_string(profile.join("switch"))?, "enable");

    // Already on and asking again: the answer allows it and sends no switch.
    fs::remove_file(profile.join("switch"))?;
    let mut again = row.clone();
    again["on"] = json!(true);
    fs::write(
        profile.join("installed.json"),
        json!({"ok":true,"result":{"mods":[again]}}).to_string(),
    )?;
    screen.act(home, "installed", "", None)?;
    screen.act(home, "allow", "", None)?;
    assert_eq!(screen.review.as_ref().unwrap().go, "Allow");
    screen.act(home, "confirm", "", None)?;
    assert!(!profile.join("switch").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn preflight_recognizes_old_builders_and_propagates_query_errors() {
    let tmp = fixture();
    let home = tmp.path();
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("installed.json"),
        r#"{"ok":false,"error":{"text":"Profile unavailable"}}"#,
    )
    .unwrap();
    assert!(
        super::trust::pending(home, &exe, &profile)
            .unwrap_err()
            .to_string()
            .contains("Profile unavailable")
    );
    fs::write(profile.join("without-mod-tools"), []).unwrap();
    assert!(
        super::trust::pending(home, &exe, &profile)
            .unwrap()
            .is_empty()
    );
}

/// The builder's permissions table (`mod permissions`) for the script-mod tests: risks, Longshot's own, off the PC.
#[cfg(unix)]
fn permission_table() -> serde_json::Value {
    let row = |name: &str, risk: &str, system: bool, off_pc: bool| json!({"name":name,"risk":risk,"told":format!("Can {name}"),"system":system,"off_pc":off_pc});
    json!({"ok":true,"result":{"format":1,"permissions":[
        row("settings.read", "low", false, false),
        row("storage", "low", false, false),
        row("actors.write", "high", false, false),
        row("actors.remove", "medium", false, false),
        row("romfs.read", "high", false, false),
        row("net:*", "high", false, true),
        row("mods.host", "high", true, false),
    ]}})
}

/// A script mod as `mod installed` lists it: on, in the profile, no code to accept, requiring `required`.
#[cfg(unix)]
fn script_row(id: &str, on: bool, sha256: &str, required: &[&str]) -> serde_json::Value {
    json!({"id":id,"name":"Script","version":"1.0","on":on,"in_profile":true,"sha256":sha256,
        "trust":{"accepted":true,"asks":false,"unsafe":{"required":[],"granted":[],"missing":[]}},
        "manifest":{"runtime":"js","permissions":{"required":required,"optional":[]},"net":[],"ipc":[]}})
}

/// A script mod whose permissions the game would ask for at its start (its risks are medium and high) is asked once in
/// the launcher, with each permission's risk, and granted with `allow --yes --sha256 --permissions`: only what the
/// profile has not granted yet, a way off the PC too. Other content, or a version asking for more, is asked again. A
/// quiet mod (low risks only), one with one of Longshot's own permissions, and one that is off, are left to the game.
#[cfg(unix)]
#[test]
fn a_script_mod_s_permissions_are_granted_in_the_launcher_and_asked_again_when_they_change()
-> anyhow::Result<()> {
    use super::trust::pending;
    let tmp = fixture();
    let home = tmp.path();
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    let profile = home.join("profiles/default");
    let hash = "5c".repeat(32);
    fs::write(
        profile.join("permissions.json"),
        permission_table().to_string(),
    )?;
    // (the game's prompt keeps a granted permission in the profile's entry)
    fs::write(
        profile.join("profile.json"),
        json!({"v":1,"mods":[{"id":"me/script","path":"mods/script","on":true,"granted":["storage"]}]})
            .to_string(),
    )?;
    let list = |rows: Vec<serde_json::Value>| {
        fs::write(
            profile.join("installed.json"),
            json!({"ok":true,"result":{"mods":rows}}).to_string(),
        )
    };
    let others = || {
        vec![
            script_row("me/quiet", true, &hash, &["settings.read", "storage"]),
            script_row("me/host", true, &hash, &["mods.host"]),
            script_row("me/off", false, &hash, &["actors.write"]),
        ]
    };
    let mut rows = others();
    rows.push(script_row(
        "me/script",
        true,
        &hash,
        &["actors.write", "storage", "romfs.read"],
    ));
    list(rows)?;

    let grants = pending(home, &exe, &profile)?;
    assert_eq!(grants.len(), 1, "{grants:?}");
    let grant = &grants[0];
    let (id, permissions, shown) = grant.facts();
    assert_eq!(
        (id, permissions.as_slice(), shown),
        (
            "me/script",
            &["actors.write".to_owned(), "romfs.read".to_owned()][..],
            hash.as_str()
        )
    );
    let text = grant.description();
    assert!(
        text.contains("actors.write (high risk)") && text.contains("romfs.read (high risk)"),
        "{text}"
    );
    grant.approve(home, &exe, &profile)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!(
            "allow\nme/script\n--yes\n--sha256\n{hash}\n--permissions\nactors.write,romfs.read\n"
        )
    );
    fs::remove_file(profile.join("granted"))?;

    // Other content: the answer given for the old content grants nothing.
    let mut rows = others();
    rows.push(script_row(
        "me/script",
        true,
        &"6d".repeat(32),
        &["actors.write", "storage", "romfs.read"],
    ));
    list(rows)?;
    assert!(grant.approve(home, &exe, &profile).is_err());
    assert!(!profile.join("granted").exists());

    // A new version asking for more: asked again, with what it adds.
    let mut rows = others();
    rows.push(script_row(
        "me/script",
        true,
        &hash,
        &["actors.write", "storage", "romfs.read", "actors.remove"],
    ));
    list(rows)?;
    assert!(grant.approve(home, &exe, &profile).is_err());
    let again = pending(home, &exe, &profile)?;
    assert_eq!(again.len(), 1);
    assert!(again[0].facts().1.contains(&"actors.remove".to_owned()));
    assert!(
        again[0]
            .description()
            .contains("actors.remove (medium risk)")
    );

    // A way off the PC is named to the builder with the rest, which keeps the yes where a sandboxed game reads it.
    list(vec![script_row(
        "me/online",
        true,
        &hash,
        &["actors.write", "net:*"],
    )])?;
    let online = pending(home, &exe, &profile)?;
    assert_eq!(online.len(), 1, "{online:?}");
    assert!(online[0].description().contains("net:* (high risk)"));
    online[0].approve(home, &exe, &profile)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!("allow\nme/online\n--yes\n--sha256\n{hash}\n--permissions\nactors.write,net:*\n")
    );
    Ok(())
}

/// Turning such a mod on in Mods asks for its permissions there and then, in the page's review, and its Allow grants
/// them: the game no longer stops at its own prompt.
#[cfg(unix)]
#[test]
fn turning_on_a_script_mod_asks_for_its_permissions_in_the_launcher() -> anyhow::Result<()> {
    const CHILD: &str = "LONGSHOT_TEST_SCRIPT_PERMISSIONS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // (the child sees no running game, whatever this PC runs)
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "mods::tests::turning_on_a_script_mod_asks_for_its_permissions_in_the_launcher",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("LONGSHOT_TEST_PLAYER_PROCESSES", "none")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let hash = "5c".repeat(32);
    fs::write(
        profile.join("permissions.json"),
        permission_table().to_string(),
    )?;
    let required = ["actors.write", "actors.remove", "romfs.read"];
    let listed = |on: bool| {
        json!({"ok":true,"result":{"mods":[script_row("demo", on, &hash, &required)]}}).to_string()
    };
    fs::write(profile.join("installed.json"), listed(false))?;
    fs::write(profile.join("installed.enable.json"), listed(true))?;
    // (the grant is kept where the game keeps it, the profile's entry; the manifest still requires all three)
    fs::write(profile.join("grants-in-profile"), [])?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "toggle", "", None)?;
    assert_eq!(fs::read_to_string(profile.join("switch"))?, "enable");
    assert_eq!(screen.pending_permissions.len(), 1);
    // (each permission is a line of a list, which wraps, not a one-line chip that cuts a long one before its risk)
    let parts = screen.permission_parts();
    let listed = parts
        .iter()
        .find(|p| p.label.contains("demo"))
        .expect("the mod's permissions");
    assert_eq!(listed.style, "list");
    assert!(
        listed.lines[0].starts_with("change the characters, enemies and things around you")
            && listed.lines[0].ends_with("(high risk)"),
        "{:?}",
        listed.lines
    );
    assert!(
        !profile.join("granted").exists(),
        "nothing is granted before Allow"
    );
    screen.act(home, "confirm", "", None)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!(
            "allow\ndemo\n--yes\n--sha256\n{hash}\n--permissions\nactors.write,actors.remove,romfs.read\n"
        )
    );
    assert!(screen.pending_permissions.is_empty());
    // (and nothing is asked again: the profile's grants are read, with the manifest as it was)
    assert!(
        super::trust::pending(
            home,
            &home.join("versions/v3.2.0/Longshot.x86_64"),
            &profile
        )?
        .is_empty()
    );
    Ok(())
}

/// The switch of an off mod with no code that lacks an unsafe permission: asked first, then allowed and turned on. It
/// brings no code into the game, so the page announces no build.
#[cfg(unix)]
#[test]
fn an_off_mod_is_allowed_its_unsafe_permission_and_turned_on_with_no_build() -> anyhow::Result<()> {
    if in_child(
        "mods::tests::an_off_mod_is_allowed_its_unsafe_permission_and_turned_on_with_no_build",
        "none",
    )? {
        return Ok(());
    }
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let hash = "5c".repeat(32);
    fs::write(
        profile.join("permissions.json"),
        json!({"ok":true,"result":{"format":1,"permissions":[
            {"name":"memory.read","risk":"unsafe","told":""}]}})
        .to_string(),
    )?;
    let listed = |on: bool, missing: &[&str]| {
        let mut row = script_row("demo", on, &hash, &["memory.read"]);
        row["trust"]["unsafe"] = json!({"required":["memory.read"],"granted":[],"missing":missing});
        json!({"ok":true,"result":{"mods":[row]}}).to_string()
    };
    fs::write(
        profile.join("installed.json"),
        listed(false, &["memory.read"]),
    )?;
    fs::write(profile.join("installed.enable.json"), listed(true, &[]))?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "toggle", "", None)?;
    assert!(
        !profile.join("switch").exists() && !profile.join("granted").exists(),
        "asked first"
    );
    screen.act(home, "confirm", "", None)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!("allow\ndemo\n--yes\n--sha256\n{hash}\n--permissions\nmemory.read\n")
    );
    assert_eq!(fs::read_to_string(profile.join("switch"))?, "enable");
    assert!(!screen.code_changed, "no code of its own: no build");
    Ok(())
}

/// A mod copied into the folder has no hash in the list. When its files change between the list and the switch, the
/// question would show the old permissions beside the new files' hash, so it is refused until the list is read again.
#[cfg(unix)]
#[test]
fn a_copied_mod_that_changed_since_the_list_was_read_is_not_asked_about() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("permissions.json"),
        json!({"ok":true,"result":{"format":1,"permissions":[
            {"name":"memory.read","risk":"unsafe","told":""},
            {"name":"memory.write","risk":"unsafe","told":""}]}})
        .to_string(),
    )?;
    // The folder's mod as the builder lists it and as its `add --plan` reads it.
    type Mod<'a> = (&'a [&'a str], &'a [&'a str], Option<&'a str>);
    let copied = |(required, missing, code_hash): Mod, hash: &str| -> std::io::Result<()> {
        let row = json!({"id":"demo","name":"Copied","on":false,"path":"mods/copied","in_profile":true,
            "manifest":{"permissions":{"required":required,"optional":[]}},"code_hash":code_hash,
            "trust":{"asks":false,"unsafe":{"required":required,"missing":missing}}});
        fs::write(
            profile.join("installed.json"),
            json!({"ok":true,"result":{"mods":[row]}}).to_string(),
        )?;
        fs::write(
            profile.join("plan.json"),
            json!({"ok":true,"result":{"id":"demo","replaces":false,"same_content":false,"sha256":hash,
                "code":code_hash.is_some(),"permissions":required}})
            .to_string(),
        )
    };
    let (old, new) = ("5c".repeat(32), "dc".repeat(32));
    let mut screen = Screen::default();
    let both: &[&str] = &["memory.read", "memory.write"];
    let (read, write) = (&both[..1], &both[1..]);
    let cases: [(&str, Mod, Mod); 3] = [
        ("a permission more", (read, read, None), (both, both, None)),
        (
            "code of its own",
            (read, read, None),
            (read, read, Some("sha256:ab")),
        ),
        // (the yes to memory.read was for the old files)
        ("a yes less", (both, write, None), (both, both, None)),
    ];
    for (what, before, after) in cases {
        copied(before, &old)?;
        screen.act(home, "installed", "", None)?;
        copied(after, &new)?;
        let refused = screen
            .act(home, "toggle", "", None)
            .map_err(|e| e.to_string());
        assert!(
            refused.is_err_and(|e| e.contains("could not be checked")),
            "{what}: asked with the old list and the new files' hash"
        );
        assert!(screen.review.is_none());
    }
    assert!(!profile.join("granted").exists() && !profile.join("switch").exists());

    // The refusal read the list again: the next try names both.
    screen.act(home, "toggle", "", None)?;
    screen.act(home, "confirm", "", None)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!("allow\ndemo\n--yes\n--sha256\n{new}\n--permissions\nmemory.read,memory.write\n")
    );

    // On Discover the refusal reads the profile's mods again and keeps what was found.
    copied((read, read, None), &old)?;
    screen.act(home, "installed", "", None)?;
    screen.profile_mods = screen.rows.clone();
    screen.section = Section::Discover;
    screen.rows = vec![json!({"id":"other"}), json!({"id":"demo","name":"Found"})];
    screen.selection = 1;
    copied((both, both, None), &new)?;
    assert!(screen.act(home, "toggle", "", None).is_err());
    assert_eq!(
        (screen.selection, &screen.rows[1]["name"]),
        (1, &json!("Found"))
    );
    screen.act(home, "toggle", "", None)?;
    assert!(screen.review.is_some());
    Ok(())
}

/// The hash's own reading of a copied mod has the permissions the question shows, even when the list says the same
/// before and after it. Its `code` is no measure: it leaves out a mod's own hook sites, which the list counts.
#[cfg(unix)]
#[test]
fn a_copied_mod_is_asked_about_as_its_hash_was_read() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("permissions.json"),
        json!({"ok":true,"result":{"format":1,"permissions":[
            {"name":"memory.read","risk":"unsafe","told":""},
            {"name":"memory.write","risk":"unsafe","told":""}]}})
        .to_string(),
    )?;
    let both = ["memory.read", "memory.write"];
    let asked = |code_hash: Option<&str>, code: bool, permissions: &[&str]| {
        // (one of the two allowed before, for the files the list read)
        let row = json!({"id":"demo","name":"Copied","on":false,"path":"mods/copied","in_profile":true,
            "manifest":{"permissions":{"required":both,"optional":[]}},"code_hash":code_hash,
            "trust":{"asks":false,"unsafe":{"required":both,"missing":["memory.write"]}}});
        fs::write(
            profile.join("installed.json"),
            json!({"ok":true,"result":{"mods":[row]}}).to_string(),
        )?;
        fs::write(
            profile.join("plan.json"),
            json!({"ok":true,"result":{"id":"demo","replaces":false,"same_content":false,
                "sha256":"dc".repeat(32),"code":code,"permissions":permissions}})
            .to_string(),
        )?;
        let mut screen = Screen::default();
        screen.act(home, "installed", "", None)?;
        screen.act(home, "toggle", "", None)?;
        let args = &screen.review.as_ref().unwrap().args;
        Ok::<_, anyhow::Error>(args.last().unwrap().clone())
    };
    // (an older builder's `mod allow` grants every unsafe one it requires, so both are named)
    for (code_hash, code) in [(None, false), (None, true), (Some("sha256:ab"), false)] {
        let named = asked(code_hash, code, &both)?;
        assert!(
            both.iter().all(|p| named.to_string_lossy().contains(p)),
            "{named:?}"
        );
    }
    for held in [
        &["memory.read"][..],
        &["memory.read", "memory.write", "exefs"],
    ] {
        let said = asked(None, false, held).map_err(|e| e.to_string());
        assert!(
            said.as_ref()
                .is_err_and(|e| e.contains("could not be checked")),
            "{held:?}: {said:?}"
        );
    }
    Ok(())
}

/// When `add --plan` reports `code_hash` (Longshot #4627), it must match the list's `code_hash`; older builders omit the
/// field and keep the limit.
#[cfg(unix)]
#[test]
fn a_copied_mod_s_code_hash_must_match_its_plan() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("permissions.json"),
        json!({"ok":true,"result":{"format":1,"permissions":[
            {"name":"memory.read","risk":"unsafe","told":""}]}})
        .to_string(),
    )?;
    let asked = |row_code: Option<&str>, plan_code: Option<Option<&str>>| {
        let row = json!({"id":"demo","name":"Copied","on":false,"path":"mods/copied","in_profile":true,
            "manifest":{"permissions":{"required":["memory.read"],"optional":[]}},"code_hash":row_code,
            "trust":{"asks":false,"unsafe":{"required":["memory.read"],"missing":["memory.read"]}}});
        let mut plan = json!({"id":"demo","replaces":false,"same_content":false,
            "sha256":"dc".repeat(32),"code":false,"permissions":["memory.read"]});
        if let Some(code_hash) = plan_code {
            plan["code_hash"] = json!(code_hash);
        }
        fs::write(
            profile.join("installed.json"),
            json!({"ok":true,"result":{"mods":[row]}}).to_string(),
        )?;
        fs::write(
            profile.join("plan.json"),
            json!({"ok":true,"result":plan}).to_string(),
        )?;
        let mut screen = Screen::default();
        screen.act(home, "installed", "", None)?;
        screen
            .act(home, "toggle", "", None)
            .map(|()| screen.review.is_some())
    };
    for (row_code, plan_code) in [
        (Some("sha256:ab"), Some(Some("sha256:ab"))),
        (None, Some(None)),
        (Some("sha256:ab"), None),
        (None, None),
    ] {
        assert!(asked(row_code, plan_code)?, "{row_code:?} / {plan_code:?}");
    }
    for (row_code, plan_code) in [
        (Some("sha256:ab"), Some(Some("sha256:cd"))),
        (None, Some(Some("sha256:ab"))),
        (Some("sha256:ab"), Some(None)),
    ] {
        let said = asked(row_code, plan_code).map_err(|e| e.to_string());
        assert!(
            said.as_ref()
                .is_err_and(|e| e.contains("could not be checked")),
            "{row_code:?} / {plan_code:?}: {said:?}"
        );
    }
    Ok(())
}

/// The same before Play, for a mod with code: its files change between the list and its hash.
#[cfg(unix)]
#[test]
fn preflight_refuses_a_mod_that_changed_while_it_was_read() -> anyhow::Result<()> {
    use super::trust::pending;
    let tmp = fixture();
    let home = tmp.path();
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    let profile = home.join("profiles/default");
    let list = |file: &str, required: &[&str]| {
        fs::write(
            profile.join(file),
            json!({"ok":true,"result":{"mods":[{"id":"me/code","name":"Code","on":true,"path":"mods/code",
                "in_profile":true,"code_hash":"abc","warning":"Changes the game's code.",
                "trust":{"asks":true,"unsafe":{"required":required}}}]}})
            .to_string(),
        )
    };
    fs::write(
        profile.join("plan.json"),
        json!({"ok":true,"result":{"id":"me/code","same_content":true,"sha256":"dc".repeat(32)}})
            .to_string(),
    )?;
    list("installed.json", &["exefs"])?;
    list("installed.plan.json", &["exefs", "memory.read"])?;
    let refused = pending(home, &exe, &profile).map(|grants| grants.len());
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.to_string().contains("could not be checked")),
        "{refused:?}"
    );
    let grants = pending(home, &exe, &profile)?;
    assert!(grants[0].description().contains("memory.read"));
    Ok(())
}

/// Runs the test named `name` again in a child that sees `running` as the PC's games (`none`: no game runs).
#[cfg(unix)]
fn in_child(name: &str, running: &str) -> anyhow::Result<bool> {
    const CHILD: &str = "LONGSHOT_TEST_SCRIPT_PERMISSIONS_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return Ok(false);
    }
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .env("LONGSHOT_TEST_PLAYER_PROCESSES", running)
        .status()?;
    assert!(status.success());
    Ok(true)
}

/// A script mod as `mod installed` lists `demo` (`on` or off, its content `hash`), for the switch tests.
#[cfg(unix)]
fn demo_listed(on: bool, hash: &str, required: &[&str]) -> String {
    json!({"ok":true,"result":{"mods":[script_row("demo", on, hash, required)]}}).to_string()
}

/// Turned on while its profile's game runs, a script mod is not asked in Mods (Allow would be refused while the game
/// runs): the switch changes, and Play asks at the next start.
#[cfg(unix)]
#[test]
fn a_script_mod_turned_on_while_its_game_runs_is_not_asked_in_mods() -> anyhow::Result<()> {
    if in_child(
        "mods::tests::a_script_mod_turned_on_while_its_game_runs_is_not_asked_in_mods",
        "Longshot",
    )? {
        return Ok(());
    }
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let hash = "5c".repeat(32);
    fs::write(
        profile.join("permissions.json"),
        permission_table().to_string(),
    )?;
    let required = ["actors.write", "romfs.read"];
    fs::write(
        profile.join("installed.json"),
        demo_listed(false, &hash, &required),
    )?;
    fs::write(
        profile.join("installed.enable.json"),
        demo_listed(true, &hash, &required),
    )?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "toggle", "", None)?;
    assert_eq!(fs::read_to_string(profile.join("switch"))?, "enable");
    assert!(
        screen.pending_permissions.is_empty() && screen.review.is_none(),
        "no question its Allow would refuse"
    );
    assert!(!profile.join("granted").exists());
    Ok(())
}

/// A mod that changes while its question is on the screen: Allow is refused, and the question shown is the new one, so
/// the next Allow grants what the mod is now.
#[cfg(unix)]
#[test]
fn a_permission_question_refused_for_a_change_is_asked_again_as_it_is_now() -> anyhow::Result<()> {
    if in_child(
        "mods::tests::a_permission_question_refused_for_a_change_is_asked_again_as_it_is_now",
        "none",
    )? {
        return Ok(());
    }
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let (old, new) = ("5c".repeat(32), "6d".repeat(32));
    fs::write(
        profile.join("permissions.json"),
        permission_table().to_string(),
    )?;
    fs::write(
        profile.join("installed.json"),
        demo_listed(false, &old, &["actors.write"]),
    )?;
    fs::write(
        profile.join("installed.enable.json"),
        demo_listed(true, &old, &["actors.write"]),
    )?;
    // (the grant is kept in the profile's entry, as the builder keeps it)
    fs::write(profile.join("grants-in-profile"), [])?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "toggle", "", None)?;
    assert_eq!(screen.pending_permissions.len(), 1);
    // (a new version, asking for more, while the question is open)
    fs::write(
        profile.join("installed.json"),
        demo_listed(true, &new, &["actors.write", "romfs.read"]),
    )?;
    assert!(screen.act(home, "confirm", "", None).is_err());
    assert!(!profile.join("granted").exists());
    assert_eq!(screen.pending_permissions.len(), 1);
    let (_, permissions, hash) = screen.pending_permissions[0].facts();
    assert_eq!(
        (permissions.as_slice(), hash),
        (
            &["actors.write".to_owned(), "romfs.read".to_owned()][..],
            new.as_str()
        )
    );
    screen.act(home, "confirm", "", None)?;
    assert_eq!(
        fs::read_to_string(profile.join("granted"))?,
        format!("allow\ndemo\n--yes\n--sha256\n{new}\n--permissions\nactors.write,romfs.read\n")
    );
    assert!(screen.pending_permissions.is_empty());
    assert!(
        super::trust::pending(
            home,
            &home.join("versions/v3.2.0/Longshot.x86_64"),
            &profile
        )?
        .is_empty()
    );
    Ok(())
}

/// A code mod's install review whose confirm also grants what the game would ask it for at its start says so, each
/// permission with its risk, a way off the PC too, and its confirm accepts only that.
#[test]
fn an_install_review_says_the_permissions_its_confirm_grants_with_the_code() {
    let screen = Screen {
        permissions: Permissions::parse(&json!({"format":1,"permissions":[
            {"name":"exefs","risk":"unsafe","told":""},
            {"name":"storage","risk":"low","told":""},
            {"name":"actors.remove","risk":"medium","told":""},
            {"name":"romfs.read","risk":"high","told":""},
            {"name":"net:*","risk":"high","told":"","off_pc":true},
        ]})),
        ..Screen::default()
    };
    let hash = "ab".repeat(32);
    let mut review = super::Review::default();
    screen.accept_code(
        &mut review,
        "me/code",
        &hash,
        &["exefs", "storage", "actors.remove", "romfs.read"],
    );
    let labels: Vec<&str> = review.parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["THE GAME'S WARNING", "CONFIRMING ALSO GRANTS"]);
    assert_eq!(
        review.parts[1].lines,
        [
            "keep its own data on this PC (low risk)",
            "take away characters, enemies and things that are in your game (medium risk)",
            "read the game's own files on this PC (never with the network) (high risk)",
        ]
    );
    assert_eq!(
        review.accepts[0].grants,
        ["storage", "actors.remove", "romfs.read"]
    );
    let mut online = super::Review::default();
    screen.accept_code(
        &mut online,
        "me/online",
        &hash,
        &["exefs", "romfs.read", "net:*"],
    );
    let labels: Vec<&str> = online.parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["THE GAME'S WARNING", "CONFIRMING ALSO GRANTS"]);
    assert_eq!(
        online.parts[1].lines,
        [
            "read the game's own files on this PC (never with the network) (high risk)",
            "talk to any server on the internet (high risk)",
        ]
    );
    assert_eq!(online.accepts[0].grants, ["romfs.read", "net:*"]);
}

/// An install's review says the unsafe permissions its confirm grants beside the mod's code, a mod with no code of its
/// own too: the warning is about the code (its `exefs`) alone.
#[test]
fn an_install_review_says_the_unsafe_permissions_its_confirm_grants() {
    let screen = Screen {
        permissions: Permissions::parse(&json!({"format":1,"permissions":[
            {"name":"exefs","risk":"unsafe","told":""},
            {"name":"memory.read","risk":"unsafe","told":""},
            {"name":"actors.write","risk":"high","told":""},
        ]})),
        ..Screen::default()
    };
    for (asked, grants) in [
        (&["memory.read"][..], &["memory.read"][..]),
        (
            &["exefs", "memory.read", "actors.write"],
            &["memory.read", "actors.write"],
        ),
        (&["exefs"], &[]),
    ] {
        let mut review = super::Review::default();
        screen.accept_code(&mut review, "me/mod", &"ab".repeat(32), asked);
        assert_eq!(review.accepts[0].grants, grants, "{asked:?}");
        let said = review
            .parts
            .iter()
            .find(|p| p.label == "CONFIRMING ALSO GRANTS")
            .map_or(0, |p| p.lines.len());
        assert_eq!(said, grants.len(), "{asked:?}");
    }
}

/// A mod that is off and requires an unsafe permission not granted yet, with no code to accept: the builder refuses to
/// turn it on before the yes, so its switch asks for its permissions first, and the answer turns it on.
#[test]
fn an_off_mod_s_switch_asks_for_its_unsafe_permissions_first() {
    let row = json!({"id":"me/reader","name":"Reader","on":false,"in_profile":true,"sha256":"5c".repeat(32),
        "trust":{"accepted":true,"asks":false,
            "unsafe":{"required":["memory.read"],"granted":[],"missing":["memory.read"]}},
        "manifest":{"permissions":{"required":["memory.read","actors.write"],"optional":[]}}});
    let tmp = tempfile::tempdir().unwrap();
    let mut screen = Screen {
        permissions: Permissions::parse(&json!({"format":1,"permissions":[
            {"name":"memory.read","risk":"unsafe","told":""},
            {"name":"actors.write","risk":"high","told":""},
        ]})),
        identity: Some((tmp.path().to_path_buf(), tmp.path().join("longshot"))),
        section: Section::Installed,
        rows: vec![row.clone()],
        ..Screen::default()
    };
    assert!(screen.asks_before_on(&row));
    screen.review_code(tmp.path(), &row).unwrap();
    let review = screen.review.as_ref().expect("asked");
    assert_eq!(review.title, "Allow mod permissions?");
    assert_eq!(review.subtitle, "Reader   ·   me/reader");
    assert_eq!(review.go, "Allow and turn on");
    assert_eq!(review.switch_on.as_deref(), Some("me/reader"));
    let labels: Vec<&str> = review.parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["WHAT HAPPENS", "IT ASKS FOR", "CONTENT SHA-256"]);
    assert_eq!(review.parts[1].lines.len(), 2);
    let command: Vec<&str> = review.args.iter().filter_map(|a| a.to_str()).collect();
    assert_eq!(command.last(), Some(&"memory.read,actors.write"));
    // (its code accepted without its `exefs`, which only the code's own yes grants: the builder says what it needs)
    let mut code = row.clone();
    code["code_hash"] = json!("ab");
    code["trust"]["unsafe"]["missing"] = json!(["exefs"]);
    assert!(!screen.asks_before_on(&code));
    // (granted: the switch turns it on, with nothing to ask)
    let mut granted = row;
    granted["trust"]["unsafe"]["missing"] = json!([]);
    assert!(!screen.asks_before_on(&granted));
}

#[test]
fn a_panicking_worker_leaves_the_screen_available() {
    use super::Screen;
    let screen = std::sync::Mutex::new(Screen::default());
    screen.lock().unwrap().run_job(|state| {
        state.rows.push(json!({"id":"partial"}));
        panic!("synthetic worker panic");
    });
    let mut state = screen.lock().unwrap();
    assert!(state.rows.is_empty());
    assert!(state.message.contains("stopped unexpectedly"));
    state.run_job(|state| {
        state.rows.push(json!({"id":"next"}));
        Ok(())
    });
    assert_eq!(state.rows[0]["id"], "next");
}

#[cfg(unix)]
#[test]
fn hung_mod_tools_release_the_worker() {
    let mut worker = std::process::Command::new("sleep");
    let timeout = std::time::Duration::from_millis(50);
    let start = std::time::Instant::now();
    worker.arg("30");
    let err = super::builder::execute_with_timeout(worker, &[], timeout).unwrap_err();
    assert!(err.to_string().contains("took too long"));
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[cfg(unix)]
#[test]
fn mod_link_opens_only_the_matching_catalog_row_without_installing() {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let mut screen = Screen::default();
    screen.act(home, "open-mod", "a/two", None).unwrap();
    let request = fs::read_to_string(profile.join("search-args")).unwrap();
    assert!(request.contains(&format!(
        "--source\n{}\n--\na/two",
        super::actions::LONGSHOT_MODS
    )));
    assert!(request.contains("--fits"));
    assert!(screen.section == Section::Discover);
    assert_eq!(screen.rows.len(), 1);
    assert_eq!(screen.rows[0]["id"], "a/two");
    assert!(screen.review.is_none() && !profile.join("installed-mod").exists());
    screen.act(home, "open-mod", "a/absent", None).unwrap();
    assert!(screen.rows.is_empty() && screen.catalog.is_empty());
    assert!(!profile.join("installed-mod").exists());
}

#[cfg(unix)]
#[test]
fn discover_pages_on_and_a_dash_word_is_text_not_an_option() {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "search", "-foo bar", None).unwrap();
    // (the words come after `--`, so the builder takes "-foo" as a word)
    let sent = fs::read_to_string(profile.join("search-args")).unwrap();
    let sent: Vec<&str> = sent.lines().collect();
    let at = sent.iter().position(|a| *a == "--").unwrap();
    assert_eq!(&sent[at..], ["--", "-foo", "bar"]);
    assert!(sent.contains(&"--fits") && !sent.contains(&"--unsafe"));
    assert_eq!(screen.rows.len(), 2);
    assert_eq!(screen.total, 3);
    screen.load_more(home).unwrap();
    assert_eq!(screen.rows.len(), 3);
    assert_eq!(name(&screen.rows[2]), "Three");
    assert!(screen.load_more(home).is_err());
}

#[cfg(unix)]
#[test]
fn a_repository_is_added_with_the_key_the_player_saw() {
    let tmp = fixture();
    let home = tmp.path();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen
        .act(home, "add-source", "https://example.test/new", None)
        .unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Add New repo?");
    assert_eq!(review.subject, "New repo");
    assert_eq!(
        review.args,
        args(&[
            "source",
            "add",
            "https://example.test/new",
            "--yes",
            "--accept-key",
            "KEY123"
        ])
    );
    assert!(
        screen
            .act(home, "add-source", "http://insecure.test", None)
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn repositories_are_put_in_order_and_removing_one_says_what_it_does() {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("two-sources"), "").unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "sources", "", None).unwrap();
    assert_eq!(screen.rows.len(), 2);
    // (the second dragged above the first: every address, in the new order)
    screen.move_source(home, 1, 0).unwrap();
    assert_eq!(
        fs::read_to_string(profile.join("order")).unwrap(),
        "source\norder\nhttps://example.test/b\nhttps://example.test/repo\n"
    );
    assert_eq!(screen.selection, 0);
    // (put down where it was: nothing to send)
    fs::remove_file(profile.join("order")).unwrap();
    screen.move_source(home, 1, 1).unwrap();
    assert!(!profile.join("order").exists());
    // (↑ ↓ are the same move)
    screen.select(0);
    screen.act(home, "down", "", None).unwrap();
    assert!(profile.join("order").exists());

    screen.select(0);
    screen.act(home, "remove-source", "", None).unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Remove Example repo?");
    assert_eq!(review.go, "Remove repository");
    assert_eq!(review.subtitle, "example.test");
    assert_eq!(
        review.args,
        args(&["source", "remove", "https://example.test/repo"])
    );
    let labels: Vec<&str> = review.parts.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["WHAT HAPPENS", "ADDRESS", ""]);
    assert!(review.parts[0].lines[1].contains("stay installed"));
    assert_eq!(review.parts[1].lines, ["https://example.test/repo"]);
    let mut discover = Screen::default();
    assert!(
        discover.move_source(home, 0, 1).is_err(),
        "only the repositories' list"
    );
}

#[cfg(unix)]
#[test]
fn uninstall_from_discover_reviews_the_removal_of_the_profile_s_mod() {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("installed.json"),
        r#"{"ok":true,"result":{"mods":[{"id":"a/one","name":"One","on":true,"in_profile":true}]}}"#,
    )
    .unwrap();
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    screen.act(home, "search", "", None).unwrap();
    assert_eq!(field_of(&screen.rows[0]), "a/one");
    screen.act(home, "remove", "", None).unwrap();
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.args, args(&["remove", "a/one"]));
    assert_eq!(review.subject, "One");
    assert_eq!(review.go, "Remove");
}

#[cfg(unix)]
fn field_of(row: &serde_json::Value) -> &str {
    row["id"].as_str().unwrap_or_default()
}

#[test]
fn a_switch_is_a_change_only_when_it_differs_from_the_page_s_reading() {
    let mut screen = Screen {
        section: Section::Discover,
        rows: vec![json!({"id":"a/one"})],
        profile_mods: vec![
            json!({"id":"demo","on":true}),
            json!({"id":"lib","on":false}),
        ],
        ..Default::default()
    };
    // (a switch made from Discover is read from the profile's mods, not from the search rows)
    screen.note_switch("demo", false);
    screen.note_switch("demo", false);
    screen.note_switch("lib", false);
    screen.note_switch("unknown", true);
    assert_eq!(screen.changed_switch, ["demo"]);
    screen.note_switch("lib", true);
    assert_eq!(screen.changed_switch, ["demo", "lib"]);
}

#[cfg(unix)]
#[test]
fn a_manual_add_reaches_the_profile_only_through_confirm() -> anyhow::Result<()> {
    const CHILD: &str = "LONGSHOT_TEST_MOD_CONFIRM_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // (the child sees no running game, whatever this PC runs)
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "mods::tests::a_manual_add_reaches_the_profile_only_through_confirm",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("LONGSHOT_TEST_PLAYER_PROCESSES", "none")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let tmp = fixture();
    let home = tmp.path();
    let added = home.join("profiles/default/added");
    let file = home.join("manual mod.lsmod");
    fs::write(&file, [])?;
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(file.clone()))?;
    assert!(screen.review.is_some() && !added.exists());
    // (any other action drops the review: nothing was added)
    screen.act(home, "cancel", "", None)?;
    assert!(screen.review.is_none() && !added.exists());
    screen.act(home, "add", "", Some(file.clone()))?;
    screen.act(home, "confirm", "", None)?;
    assert_eq!(fs::read_to_string(&added)?, file.to_str().unwrap());
    assert!(screen.review.is_none());
    Ok(())
}

#[test]
fn clean_drops_invisible_characters_and_cuts_a_long_value() {
    use super::words::{clean, clean_text};
    assert_eq!(clean("na\u{202E}me\u{200B}\r\r\nline"), "name\nline");
    assert_eq!(clean_text("a\r\n\r\nb"), "a\n\nb");
    assert_eq!(clean(&"x".repeat(5000)).chars().count(), 2001);
}

#[cfg(unix)]
fn zip_of(path: &std::path::Path, entries: &[(&str, &[u8])]) {
    use std::io::Write as _;
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[cfg(unix)]
#[test]
fn an_emulator_mod_is_imported_only_after_its_review() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let imported = profile.join("imported");
    let downloads = home.join("Downloads");
    fs::create_dir_all(&downloads)?;
    let zip = downloads.join("Faster Text.zip");
    zip_of(
        &zip,
        &[
            (
                "atmosphere/contents/0400486024DEC000/exefs/p.ips",
                b"PATCHEOF",
            ),
            ("atmosphere/contents/0400486024DEC000/romfs/a", b"a"),
            ("atmosphere/contents/0400486024DEC000/cheats/c.txt", b"c"),
        ],
    );
    // (the builder's plan says its exefs is code)
    fs::write(profile.join("import-code"), [])?;
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(zip.clone()))?;
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Import Faster Text?");
    assert_eq!(review.ids, ["local/faster-text"]);
    // (its code accepted with the import, by the content hash the builder's plan gives it)
    assert_eq!(review.accepts.len(), 1);
    assert!(!review.waits_for_game);
    let mut expected = args(&["import"]);
    expected.push(zip.clone().into_os_string());
    expected.push("--name=Faster Text".into());
    assert_eq!(review.args, expected);
    let labels: Vec<_> = review.parts.iter().map(|p| p.label.as_str()).collect();
    // (its exefs is code: the game's warning is said, and accepted with the import)
    assert_eq!(
        labels,
        [
            "WHAT IT IS",
            "THE GAME'S WARNING",
            "IT HOLDS",
            "WHAT HAPPENS",
            "IT ASKS FOR",
            "SIZE"
        ]
    );
    // (the size found on the disk, before it is added: its files unpacked)
    assert_eq!(review.parts.last().unwrap().lines, ["1 KB"]);
    for said in [
        "An emulator mod",
        "Faster Text  ·  romfs, exefs",
        "It changes the game's code: the next start builds it.",
        "Its cheats are left out",
        "Nothing is installed until you confirm.",
    ] {
        assert!(says(review).contains(said), "{said}: {}", says(review));
    }
    assert!(!imported.exists());
    screen.act(home, "cancel", "", None)?;
    assert!(screen.review.is_none() && !imported.exists());
    // (changed after the review: refused, nothing written)
    screen.act(home, "add", "", Some(zip.clone()))?;
    zip_of(&zip, &[("romfs/other", b"b")]);
    let error = screen.act(home, "confirm", "", None).unwrap_err();
    assert!(
        error.to_string().contains("changed after you reviewed it"),
        "{error}"
    );
    assert!(!imported.exists());
    // (one the profile has: the plan says it replaces it, asked before, and only that confirm passes `--replace`)
    fs::create_dir_all(profile.join("mods/local~faster-text"))?;
    screen.act(home, "add", "", Some(zip.clone()))?;
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Replace Faster Text?");
    assert_eq!(
        review.args[review.args.len() - 2..],
        args(&["--replace", "local/faster-text"])[..]
    );
    assert!(review.waits_for_game && review.accepts.is_empty());
    assert!(
        says(review).contains("local/faster-text is installed. This one takes its place."),
        "{}",
        says(review)
    );
    screen.act(home, "confirm", "", None)?;
    assert!(imported.exists());
    fs::remove_file(&imported)?;
    // (without the player's confirm, the builder refuses it: nothing written)
    let error = super::query(
        crate::game::mod_command(home)?,
        &["import", zip.to_str().unwrap(), "--name=Faster Text"],
    )
    .unwrap_err();
    assert_eq!(super::refusal(&error), Some("refused"), "{error}");
    assert!(!imported.exists());
    Ok(())
}

/// A RAR or a 7z goes to the builder as it is, never unpacked by the launcher: a Longshot mod in it is `add`ed with the
/// builder's plan, emulator mods are `import`ed with the builder's import plan (what it holds, what it replaces), and
/// a launcher without mod tools says to extract it.
#[cfg(unix)]
#[test]
fn rar_and_7z_archives_are_the_builders_to_unpack() -> anyhow::Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    // Both fixtures contain only romfs/synthetic.txt with synthetic contents.
    let archives = [
        (
            "Synthetic Mod.rar",
            concat!(
                "UmFyIRoHAM+QcwAADQAAAAAAAAC8d3QAgDMAFQAAABUAAAADoXcq6wAAAAAUMBMApIEAAHJv",
                "bWZzL3N5bnRoZXRpYy50eHRzeW50aGV0aWMgbW9kIGNvbnRlbnQEsHsAAAcA",
            ),
        ),
        (
            "Synthetic Mod.7Z",
            concat!(
                "N3q8ryccAAP1683iIAAAAAAAAAB+AAAAAAAAAF1oiD8AOZ5KAQH8ovzUHDZvHc68ioLUIvf5/GdVAv//dxQAAAEEBgAB",
                "CSAABwsBAAEjAwEBBV0AAIAADBUACAoBoXcq6wAABQERKQByAG8AbQBmAHMALwBzAHkAbgB0AGgAZQB0AGkAYwAu",
                "AHQAeAB0AAAAFAoBANwLlC72hN0BEgoBANwLlC72hN0BEwoBANwLlC72hN0BFQYBACCAtoEAAA==",
            ),
        ),
    ];
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    for (name, contents) in archives {
        let archive = home.join(name);
        fs::write(&archive, STANDARD.decode(contents)?)?;
        // (a Longshot mod: `add`, as the builder's plan says)
        fs::remove_file(profile.join("packed-emulator")).ok();
        screen.act(home, "add", "", Some(archive.clone()))?;
        let review = screen.review.as_ref().unwrap();
        assert_eq!(review.title, "Replace demo?");
        assert_eq!(
            review.args[..2],
            args(&["add", archive.to_str().unwrap()])[..]
        );
        assert!(says(review).contains("A Longshot mod in a RAR or 7z archive"));
        assert!(review.scratch.is_none(), "nothing unpacked by the launcher");
        screen.act(home, "cancel", "", None)?;
        // (emulator mods: `import`, its review the archive's, its confirm the builder's import)
        fs::write(profile.join("packed-emulator"), [])?;
        screen.act(home, "add", "", Some(archive.clone()))?;
        let review = screen.review.as_ref().unwrap();
        assert_eq!(review.title, "Import Synthetic Mod?");
        assert_eq!(review.args, args(&["import", archive.to_str().unwrap()]));
        assert_eq!(review.ids, ["local/synthetic-mod"]);
        assert!(!review.waits_for_game && review.scratch.is_none());
        for said in ["A RAR or 7z archive of emulator mods.", "cheats/c.txt"] {
            assert!(says(review).contains(said), "{said}: {}", says(review));
        }
        screen.act(home, "confirm", "", None)?;
        assert!(profile.join("imported").exists());
        fs::remove_file(profile.join("imported"))?;
        assert!(!profile.join("mods/local~synthetic-mod").exists());
    }
    // (a launcher without the builder's mod tools reads no archive: extract it first)
    fs::write(profile.join("without-mod-tools"), [])?;
    let mut basic = Screen::default();
    basic.act(home, "installed", "", None)?;
    assert!(basic.basic);
    let error = basic
        .act(home, "add", "", Some(home.join("Synthetic Mod.rar")))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Extract Synthetic Mod.rar first"),
        "{error}"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn several_emulator_mods_are_imported_together_and_errors_are_plain() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let downloads = home.join("Downloads");
    for rel in ["Pack/One/RomFS/a", "Pack/Two/romfs/b"] {
        fs::create_dir_all(downloads.join(rel).parent().unwrap())?;
        fs::write(downloads.join(rel), b"x")?;
    }
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(downloads.join("Pack")))?;
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Import 2 mods?");
    let mut expected = args(&["import"]);
    expected.push(downloads.join("Pack").into_os_string());
    assert_eq!(review.args, expected);
    assert!(says(review).contains("Asks for no permission."));
    fs::write(downloads.join("mod.7z"), b"x")?;
    let error = screen
        .act(home, "add", "", Some(downloads.join("mod.7z")))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "mod.7z is not a mod. Choose a .lsmod file, a .zip, or a folder with mod.toml, romfs or exefs."
    );
    assert!(screen.review.is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn without_mod_tools_zips_unpack_into_the_cache_and_packages_say_why() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("profile.json"), r#"{"v":1,"mods":[]}"#)?;
    fs::write(profile.join("without-mod-tools"), [])?;
    let zip = home.join("Grass.zip");
    zip_of(&zip, &[("Grass/RomFS/model.bin", b"synthetic")]);
    let installed = profile.join("mods/local~grass");
    let mut screen = Screen::default();
    screen.act(home, "add", "", Some(zip.clone()))?;
    assert!(screen.basic);
    let scratch = screen
        .review
        .as_ref()
        .unwrap()
        .scratch
        .as_ref()
        .unwrap()
        .path()
        .to_owned();
    assert!(scratch.join("Grass/RomFS/model.bin").is_file());
    screen.act(home, "cancel", "", None)?;
    assert!(!scratch.exists() && !installed.exists());
    screen.act(home, "add", "", Some(zip.clone()))?;
    let scratch = screen
        .review
        .as_ref()
        .unwrap()
        .scratch
        .as_ref()
        .unwrap()
        .path()
        .to_owned();
    assert_eq!(screen.review.as_ref().unwrap().title, "Import Grass?");
    screen.act(home, "confirm", "", None)?;
    assert_eq!(fs::read(installed.join("romfs/model.bin"))?, b"synthetic");
    assert!(installed.join("mod.json").is_file());
    assert!(!scratch.exists());
    let package = home.join("demo.lsmod");
    fs::write(&package, b"package")?;
    let error = screen.act(home, "add", "", Some(package)).unwrap_err();
    assert!(error.to_string().contains("has no mod tools"), "{error}");
    fs::create_dir_all(home.join("Manifest"))?;
    fs::write(home.join("Manifest/mod.toml"), b"id = \"a/b\"")?;
    let error = screen
        .act(home, "add", "", Some(home.join("Manifest/mod.toml")))
        .unwrap_err();
    assert!(error.to_string().contains("has no mod tools"), "{error}");
    Ok(())
}

#[test]
fn the_repositories_sheet_uses_the_builder_list_and_a_separate_gamebanana_checkbox() {
    let ui = include_str!("../../ui/mods.slint");
    let (_, after_intro) = ui
        .split_once("export component DefaultModSourcesDialog")
        .unwrap();
    let (intro, after_sheet) = after_intro
        .split_once("export component RepositorySheet")
        .unwrap();
    let sheet = after_sheet
        .split_once("\nexport component")
        .map_or(after_sheet, |(sheet, _)| sheet);
    assert!(intro.contains("text: \"Longshot Mods\";"));
    assert!(sheet.contains("checked <=> Mods.gamebanana-enabled;"));
    assert!(sheet.contains("in Mods.sheet-rows"));
    assert!(!sheet.contains("Longshot Mods"));
    for gone in ["Suggested: Longshot example mods", "Use this one"] {
        assert!(!ui.contains(gone), "{gone} in ui/mods.slint");
    }
    let de = include_str!("../../assets/lang/de.json");
    assert!(
        !de.contains("Suggested: Longshot example mods"),
        "the suggestion's words in a catalog"
    );
}

#[test]
fn a_list_read_in_the_background_keeps_the_selection_and_what_the_page_said() {
    let row = |id: &str| serde_json::json!({"id": id, "path": id});
    let mut shown = Screen {
        rows: vec![row("a"), row("b")],
        message: "Installed.".into(),
        ..Default::default()
    };
    shown.selection = 1;
    shown.adopt(Screen {
        rows: vec![row("c"), row("a"), row("b")],
        ..Default::default()
    });
    assert_eq!((shown.selection, shown.message.as_str()), (2, "Installed."));
    assert!(shown.plain_installed());
    shown.showing_settings = true;
    assert!(!shown.plain_installed());
}

/// An older builder has no GameBanana: Add mods and Manage repositories leave it out, whatever the launcher kept.
#[cfg(unix)]
#[test]
fn an_older_builder_has_no_gamebanana() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    fs::write(format!("{}.old", exe.display()), [])?;
    crate::home::patch_settings(home, &json!({"gameBananaEnabled": true}))?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.load(home, Section::Sources)?;
    assert!(!screen.gamebanana_available && !screen.gamebanana_enabled);
    assert!(
        screen
            .catalog_sources()
            .iter()
            .all(|(_, name)| name != "GameBanana")
    );
    assert!(screen.act(home, "gamebanana-enable", "", None).is_err());
    assert!(!profile.join("gb-on").exists());
    // (the launcher's old choice waits for a builder that has GameBanana)
    assert_eq!(crate::home::settings(home)?["gameBananaEnabled"], true);
    // (its imports have no plan: a ZIP is reviewed by the launcher, as before, and imported with no `--replace`)
    let zip = home.join("Faster Text.zip");
    zip_of(&zip, &[("romfs/a", b"a")]);
    screen.load(home, Section::Installed)?;
    screen.act(home, "add", "", Some(zip.clone()))?;
    let review = screen.review.as_ref().unwrap();
    assert_eq!(review.title, "Import Faster Text?");
    assert!(review.preview.is_none());
    let mut expected = args(&["import"]);
    expected.push(zip.clone().into_os_string());
    expected.push("--name=Faster Text".into());
    assert_eq!(review.args, expected);
    screen.act(home, "confirm", "", None)?;
    assert!(profile.join("imported").exists());
    // (a mod of that name already: refused before the import, which would write over it)
    fs::create_dir_all(profile.join("mods/local~faster-text"))?;
    let error = screen.act(home, "add", "", Some(zip)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("already has a mod named Faster Text"),
        "{error}"
    );
    // (a RAR or 7z: that builder reads none)
    let rar = home.join("Mod.rar");
    fs::write(&rar, b"Rar!\x1a\x07\x01\x00rest")?;
    let error = screen.act(home, "add", "", Some(rar)).unwrap_err();
    assert!(
        error.to_string().contains("needs a newer Longshot"),
        "{error}"
    );
    Ok(())
}

/// GameBanana is the builder's: on or off for the PC in the builder (a choice the launcher kept before is handed to
/// it once), searched, read and installed by it over `mod serve`, an install cancellable while it runs (#482), and
/// where a mod came from is the builder's `installed` row. The launcher's own record of origins goes.
#[cfg(unix)]
#[test]
fn gamebanana_is_the_builders_and_its_installs_can_be_cancelled() -> anyhow::Result<()> {
    use anyhow::Context as _;
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    fs::write(format!("{}.gamebanana", exe.display()), [])?;
    crate::home::patch_settings(home, &json!({"gameBananaEnabled": true}))?;
    // (the launcher's old record of origins: each adopted by the builder, one it refuses dropped, then removed)
    fs::write(
        home.join("mod-origins.json"),
        r#"{"format": 1, "profiles": {"default": {
            "local/sprint": {"gamebanana": 7, "fileId": 6, "name": "L3 Sprint Toggle"},
            "local/other": {"gamebanana": 99, "fileId": 3},
            "local/no-file": {"gamebanana": 8}
        }, "gone": {"x/y": {"gamebanana": 7, "fileId": 6}}}}"#,
    )?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    assert!(screen.gamebanana_available && screen.gamebanana_enabled);
    assert!(profile.join("gb-on").exists());
    assert!(
        crate::home::settings(home)?
            .get("gameBananaEnabled")
            .is_none()
    );
    let started = std::time::Instant::now();
    while home.join("mod-origins.json").exists() {
        assert!(
            started.elapsed().as_secs() < 30,
            "the old origins were not moved"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut adopted: Vec<String> = fs::read_to_string(profile.join("gb-adopted"))?
        .lines()
        .map(str::to_owned)
        .collect();
    adopted.sort();
    assert_eq!(adopted, ["local/other 99 3", "local/sprint 7 6"]);

    // (Manage repositories' checkbox: the builder's switch)
    screen.load(home, Section::Sources)?;
    screen.act(home, "gamebanana-disable", "", None)?;
    assert!(!profile.join("gb-on").exists() && !screen.gamebanana_enabled);
    screen.act(home, "gamebanana-enable", "", None)?;
    assert!(profile.join("gb-on").exists() && screen.gamebanana_enabled);

    // (Add mods: the builder's search, the player's words after `--`)
    screen.act(home, "search", "-sprint", None)?;
    let asked = fs::read_to_string(profile.join("gb-search"))?;
    assert_eq!(
        asked.lines().collect::<Vec<_>>(),
        [
            "gamebanana",
            "search",
            "--sort",
            "default",
            "--page",
            "1",
            "--",
            "-sprint"
        ]
    );
    assert!(screen.online.is_some());

    // (Install: the builder's plan, reviewed, then its install; nothing written before the confirm)
    screen.act(home, "online-install", "0", None)?;
    let review = screen.review.as_ref().context("Expected a review")?;
    assert_eq!(review.title, "Install L3 Sprint Toggle?");
    assert_eq!(review.ids, ["local/l3-sprint-toggle"]);
    assert!(says(review).contains("sprint.zip, a file from GameBanana."));
    assert!(!profile.join("gb-installed").exists());
    screen.act(home, "confirm", "", None)?;
    assert!(profile.join("gb-installed").exists());
    let served = fs::read_to_string(profile.join("served"))?;
    let served: Vec<serde_json::Value> = served
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        // (the old origins' adopts, over the same `mod serve`, are the test above's)
        .filter(|request| request["op"] == "gamebanana_install")
        .collect();
    assert_eq!(
        served,
        [
            json!({"id": 1, "op": "gamebanana_install", "args": {"mod": 7, "file": 6, "plan": true}}),
            json!({"id": 1, "op": "gamebanana_install", "args": {"mod": 7, "file": 6}}),
        ]
    );

    // (Installed: where it came from is the builder's row; its update is what the builder's `gamebanana updates` lists)
    fs::write(
        profile.join("installed.json"),
        json!({"ok":true,"result":{"mods":[{"id":"local/l3-sprint-toggle","version":"1.0.0","on":true,
            "in_profile":true,"kind":"manual","manifest":{"name":"L3 Sprint Toggle"},
            "gamebanana":{"mod":7,"file":5,"file_name":"sprint.zip","version":"1.0","name":"L3 Sprint Toggle"}}]}})
        .to_string(),
    )?;
    screen.act(home, "installed", "", None)?;
    assert!(screen.row(&screen.rows[0].clone()).update.is_empty());
    let checked = screen
        .updates_to_check()
        .context("Expected the updates to read")?;
    super::online::fetch_updates(screen.asker(home), &checked)?;
    assert!(screen.updates_to_check().is_none());
    let row = screen.rows[0].clone();
    let shown = screen.row(&row);
    assert_eq!(shown.meta, "GameBanana · Someone · v1.0");
    assert_eq!(shown.browser_url, "https://gamebanana.com/mods/7");
    assert_eq!(shown.update, "v1.1");
    assert_eq!(screen.installed_parts(&row)[0].lines, ["Sprint with L3."]);

    // (its update planned, then cancelled while the builder downloads it)
    screen.act(home, "update", "", None)?;
    assert!(
        screen
            .review
            .as_ref()
            .is_some_and(|r| r.gamebanana.is_some())
    );
    fs::write(profile.join("serve-waits"), [])?;
    let asked = profile.join("served");
    // (the job's own Cancel, raised as the page's button raises it)
    let token = screen.cancel.clone();
    let canceller = std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < end
            && !fs::read_to_string(&asked).is_ok_and(|s| s.contains("\"cancel\""))
        {
            token.store(true, std::sync::atomic::Ordering::Release);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    let error = screen.act(home, "confirm", "", None).unwrap_err();
    canceller.join().unwrap();
    // (the install itself, not its download: stopped where it can stop, said so)
    assert!(
        error
            .downcast_ref::<super::builder::Cancelled>()
            .is_some_and(|c| c.installing),
        "{error:#}"
    );
    assert_eq!(
        screen.say(&error),
        "The install was stopped. The mods it had already added are kept."
    );
    let served = fs::read_to_string(profile.join("served"))?;
    let last: serde_json::Value = serde_json::from_str(served.lines().last().unwrap())?;
    assert_eq!(last, json!({"id": 2, "op": "cancel", "args": {"id": 1}}));

    // (the next job has a Cancel of its own: its install runs)
    fs::remove_file(profile.join("serve-waits"))?;
    screen.cancel = super::builder::CancelToken::default();
    screen.act(home, "update", "", None)?;
    screen.act(home, "confirm", "", None)?;
    assert!(profile.join("gb-installed").exists());
    Ok(())
}

/// Each job of the page has its own Cancel: the button reaches the job started last, never the next one.
#[test]
fn a_cancel_reaches_only_its_own_job() {
    use std::sync::atomic::Ordering;
    let first = super::builder::begin_job();
    super::builder::cancel();
    assert!(first.load(Ordering::Acquire));
    let second = super::builder::begin_job();
    assert!(!second.load(Ordering::Acquire));
}

/// A GameBanana file that holds no mod Longshot reads: the builder's words, not "no longer in the profile".
#[cfg(unix)]
#[test]
fn a_file_with_no_mod_says_so() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("gb-on"), [])?;
    fs::write(profile.join("serve-nomod"), [])?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "search", "sprint", None)?;
    let error = screen.act(home, "online-install", "0", None).unwrap_err();
    assert_eq!(screen.say(&error), "sprint.zip holds no mod Longshot reads");
    Ok(())
}

/// Whether the builder plans imports is asked again when its `info` fails once; a builder that never answers is
/// said, not taken for an older one.
#[cfg(unix)]
#[test]
fn a_builder_that_fails_to_answer_once_is_asked_again() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    fs::write(format!("{}.info-fails", exe.display()), [])?;
    let screen = Screen::default();
    assert!(screen.plans_imports(home)?);
    let down = fixture();
    let exe = down.path().join("versions/v3.2.0/Longshot.x86_64");
    fs::write(format!("{}.info-down", exe.display()), [])?;
    let error = screen.plans_imports(down.path()).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("Could not ask this Longshot version"),
        "{error:#}"
    );
    Ok(())
}

#[cfg(unix)]
fn longshot_mods_case(
    stored: &[&str],
    add_fails: bool,
) -> (tempfile::TempDir, Vec<String>, Screen) {
    let tmp = fixture();
    let home = tmp.path();
    let profile = crate::players::current_dir(home).unwrap();
    let mut list = stored.join("\n");
    if !list.is_empty() {
        list.push('\n');
    }
    fs::write(profile.join("sources"), list).unwrap();
    if add_fails {
        fs::write(profile.join("add-fails"), "").unwrap();
    }
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    let _ = screen.load(home, Section::Sources);
    let after = fs::read_to_string(profile.join("sources")).unwrap();
    (tmp, after.lines().map(str::to_owned).collect(), screen)
}

#[cfg(unix)]
#[test]
fn longshot_mods_is_added_to_a_list_without_it() {
    let (_tmp, after, screen) = longshot_mods_case(&["https://example.test/repo"], false);
    assert_eq!(
        after,
        ["https://example.test/repo", super::actions::LONGSHOT_MODS]
    );
    assert!(
        screen
            .rows
            .iter()
            .any(|r| r["url"] == super::actions::LONGSHOT_MODS)
    );
}

#[cfg(unix)]
#[test]
fn longshot_mods_moves_from_its_former_address_keeping_its_place() {
    let former = super::actions::LONGSHOT_MODS_FORMER[0];
    let (_tmp, after, _) = longshot_mods_case(&[former, "https://example.test/repo"], false);
    assert_eq!(
        after,
        [super::actions::LONGSHOT_MODS, "https://example.test/repo"]
    );
    // (both stored already: the former one goes)
    let (_tmp, after, _) = longshot_mods_case(
        &[
            "https://example.test/repo",
            super::actions::LONGSHOT_MODS,
            former,
        ],
        false,
    );
    assert_eq!(
        after,
        ["https://example.test/repo", super::actions::LONGSHOT_MODS]
    );
}

#[cfg(unix)]
#[test]
fn a_failed_add_keeps_the_former_address_and_says_why() {
    let former = super::actions::LONGSHOT_MODS_FORMER[0];
    let (_tmp, after, screen) = longshot_mods_case(&[former, "https://example.test/repo"], true);
    assert_eq!(
        after,
        [former, "https://example.test/repo"],
        "nothing removed before the new one is in"
    );
    assert_eq!(screen.rows.len(), 2, "the repositories that load are shown");
    assert!(
        screen.failed && screen.message.contains("Longshot Mods could not be added"),
        "{}",
        screen.message
    );
}

#[cfg(unix)]
#[test]
fn a_move_from_a_stale_order_is_refused() {
    let lm = super::actions::LONGSHOT_MODS;
    let (tmp, _, mut screen) = longshot_mods_case(&[lm, "https://example.test/repo"], false);
    let home = tmp.path();
    let profile = crate::players::current_dir(home).unwrap();
    // (the same addresses, another order: as Longshot Mods' setup may leave them)
    fs::write(
        profile.join("sources"),
        format!("https://example.test/repo\n{lm}\n"),
    )
    .unwrap();
    let e = screen.move_source(home, 0, 1).unwrap_err();
    assert!(
        format!("{e:#}").contains("changed while this page was open"),
        "{e:#}"
    );
    let after = fs::read_to_string(profile.join("sources")).unwrap();
    assert_eq!(
        after,
        format!("https://example.test/repo\n{lm}\n"),
        "nothing written"
    );
}

/// The old record of origins waits while GameBanana is off, and is moved once it is on.
#[cfg(unix)]
#[test]
fn old_origins_wait_for_gamebanana() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let record = r#"{"format": 1, "profiles": {"default": {"local/sprint": {"gamebanana": 7, "fileId": 6},
        "local/later": {"gamebanana": 98, "fileId": 2}}}}"#;
    fs::write(home.join("mod-origins.json"), record)?;
    // (GameBanana off: the page leaves it alone)
    let exe = home.join("versions/v3.2.0/Longshot.x86_64");
    fs::write(format!("{}.gamebanana", exe.display()), [])?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    assert!(screen.gamebanana_available && !screen.gamebanana_enabled);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(home.join("mod-origins.json").exists());
    assert!(!profile.join("gb-adopted").exists());
    // (moved once it is on)
    fs::write(profile.join("gb-on"), [])?;
    super::online::adopt_old_origins(home)?;
    // (one GameBanana could not answer for: kept for a later try, the adopted one gone from the record)
    let kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("mod-origins.json"))?)?;
    assert_eq!(
        kept,
        json!({"format": 1, "profiles": {"default": {"local/later": {"gamebanana": 98, "fileId": 2}}}})
    );
    assert_eq!(
        fs::read_to_string(profile.join("gb-adopted"))?,
        "local/later 98 2\nlocal/sprint 7 6\n"
    );
    // (GameBanana off meanwhile: nothing is tried)
    fs::remove_file(profile.join("gb-on"))?;
    super::online::adopt_old_origins(home)?;
    assert_eq!(
        fs::read_to_string(profile.join("gb-adopted"))?
            .lines()
            .count(),
        2
    );
    assert!(home.join("mod-origins.json").exists());
    Ok(())
}

/// A GameBanana install that stops part way: the mods written stay, and what stopped it is said.
#[cfg(unix)]
#[test]
fn a_gamebanana_install_stopped_part_way_says_so() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("gb-on"), [])?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "search", "sprint", None)?;
    screen.act(home, "online-install", "0", None)?;
    assert!(screen.review.is_some());
    fs::write(profile.join("serve-partial"), [])?;
    let error = screen.act(home, "confirm", "", None).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Installed 1 of this file's mods, then local/second could not be: disk full"
    );
    Ok(())
}

/// An old record the builder refuses (`refused`) is dropped at once, as `not_found` and `hash_mismatch` are; one whose
/// mod changed while its file downloaded (`content_changed`), or answered with GameBanana switched off meanwhile
/// (`gamebanana_off`), is kept for a later pass.
#[cfg(unix)]
#[test]
fn a_refused_old_origin_is_dropped_and_a_changed_one_kept() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("gb-on"), [])?;
    fs::write(
        home.join("mod-origins.json"),
        r#"{"format": 1, "profiles": {"default": {"demo": {"gamebanana": 97, "fileId": 1},
            "local/changed": {"gamebanana": 96, "fileId": 2},
            "local/off": {"gamebanana": 95, "fileId": 3},
            "local/big": {"gamebanana": 94, "fileId": 4},
            "local/unsized": {"gamebanana": 93, "fileId": 5},
            "local/unread": {"gamebanana": 92, "fileId": 6}}}}"#,
    )?;
    super::online::adopt_old_origins(home)?;
    let kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(home.join("mod-origins.json"))?)?;
    assert_eq!(
        kept,
        json!({"format": 1, "profiles": {"default": {"local/changed": {"gamebanana": 96, "fileId": 2},
            "local/off": {"gamebanana": 95, "fileId": 3}, "local/big": {"gamebanana": 94, "fileId": 4},
            "local/unsized": {"gamebanana": 93, "fileId": 5}, "local/unread": {"gamebanana": 92, "fileId": 6}}}})
    );
    // (a file over the large-download size, one of no listed size, or one whose page could not be read: not
    // downloaded in the background, never asked to adopt)
    let adopted = fs::read_to_string(profile.join("gb-adopted"))?;
    for id in ["local/big", "local/unsized", "local/unread"] {
        assert!(!adopted.contains(id), "{id}: {adopted}");
    }
    Ok(())
}

/// GameBanana switched off behind the page (the builder answers `gamebanana_off`): the page shows it off, said, not as a
/// failure.
#[cfg(unix)]
#[test]
fn gamebanana_off_behind_the_page_shows_it_off() -> anyhow::Result<()> {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(profile.join("gb-on"), [])?;
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None)?;
    screen.act(home, "search", "sprint", None)?;
    assert!(screen.gamebanana_enabled && screen.online.is_some());
    fs::remove_file(profile.join("gb-on"))?;
    // (a search: the catalog's GameBanana part goes, with no error)
    screen.act(home, "search", "other", None)?;
    assert!(
        !screen.gamebanana_enabled && screen.online.is_none() && screen.online_error.is_empty()
    );
    // (an action that needs it: said, not as a failure)
    screen.gamebanana_enabled = true;
    let error = screen
        .update_from_gamebanana(
            home,
            &json!({"id": "local/x",
        "gamebanana": {"mod": 7, "file": 5}}),
        )
        .unwrap_err();
    assert!(!screen.run_job(|_| Err(error)));
    assert!(!screen.failed && !screen.gamebanana_enabled);
    assert_eq!(
        screen.message,
        "GameBanana is off. Turn it on in Manage repositories."
    );
    // (asked again at the next read: off, as the builder says)
    screen.act(home, "installed", "", None)?;
    assert!(!screen.gamebanana_enabled);
    Ok(())
}

#[cfg(unix)]
fn shell_builder(script: &str) -> std::process::Command {
    let mut command = std::process::Command::new("sh");
    command.arg("-c").arg(script);
    command
}

/// An install (it writes the profile) is waited for to its answer however quiet it is; a download is given up after
/// the idle limit without a word.
#[cfg(unix)]
#[test]
fn a_quiet_install_is_waited_for_and_a_quiet_download_given_up() -> anyhow::Result<()> {
    let never = std::sync::atomic::AtomicBool::new(false);
    let quiet = |download| {
        super::builder::serve_with(
            shell_builder(r#"read r; sleep 1; echo '{"id":1,"ok":true,"result":"done"}'"#),
            "gamebanana_install",
            &json!({}),
            std::time::Duration::from_millis(200),
            super::builder::Stop {
                cancel: &never,
                download,
            },
            &mut |_, _| {},
        )
    };
    assert_eq!(quiet(false)?, json!("done"));
    let error = quiet(true).unwrap_err();
    assert!(error.to_string().contains("took too long"), "{error:#}");
    Ok(())
}

/// A Cancel that races a failure: the builder's own failure is kept (`gamebanana_off` here), and only its `cancelled`
/// answer is said as stopped.
#[cfg(unix)]
#[test]
fn a_failure_that_races_a_cancel_is_kept() {
    let raised = std::sync::atomic::AtomicBool::new(true);
    let answer = |code: &str, download| {
        super::builder::serve_with(
            shell_builder(&format!(
                r#"read r; read c; echo '{{"id":2,"ok":true,"result":{{"cancelled":true}}}}'; echo '{{"id":1,"ok":false,"code":"{code}","text":"{code}"}}'"#
            )),
            "gamebanana_install",
            &json!({}),
            std::time::Duration::from_secs(10),
            super::builder::Stop {
                cancel: &raised,
                download,
            },
            &mut |_, _| {},
        )
        .unwrap_err()
    };
    for download in [false, true] {
        let off = answer("gamebanana_off", download);
        assert_eq!(super::refusal(&off), Some("gamebanana_off"), "{off:#}");
        let stopped = answer("cancelled", download);
        assert!(
            stopped
                .downcast_ref::<super::builder::Cancelled>()
                .is_some_and(|c| c.installing == !download),
            "{stopped:#}"
        );
    }
}

#[test]
fn a_repository_read_ten_minutes_ago_is_old() {
    let now = "2026-12-15T12:00:00Z".parse().unwrap();
    let list = json!([
        {"url": "fresh", "fetched": "2026-12-15T11:50:01Z"},
        {"url": "failed", "fetched": "2026-12-14T12:00:00Z", "error": "network: no answer"},
        {"url": "old", "fetched": "2026-12-15T11:50:00Z"},
        {"url": "never", "fetched": null},
        {"url": "ahead", "fetched": "2026-12-15T12:05:00Z"},
        {"fetched": null},
    ]);
    // (the one that could not be read comes last: it may hang again)
    assert_eq!(
        super::sources::old(&list, now),
        ["old", "never", "ahead", "failed"]
    );
    assert!(super::sources::old(&json!(null), now).is_empty());
}

#[test]
fn an_old_repository_is_asked_for_once_per_profile() {
    let claim = |profile: &str| {
        let who = (profile.into(), "claim-test".into());
        super::sources::claim(Some(&who), "https://example.test/claim")
    };
    assert!(claim("one"));
    // (it could not be reached: not asked for again at every visit)
    assert!(!claim("one"));
    assert!(claim("two"));
}

#[cfg(unix)]
#[test]
fn old_repositories_are_found_with_the_list_and_read_again_one_by_one() {
    let tmp = fixture();
    let home = tmp.path();
    let asked = home.join("profiles/default/refreshed");
    let mut screen = Screen::default();
    screen.act(home, "installed", "", None).unwrap();
    assert_eq!(screen.old_sources, ["https://example.test/repo"]);
    let urls = ["https://up", "https://down", "https://gone", "https://up2"]
        .map(std::borrow::ToOwned::to_owned);
    // (another profile is chosen meanwhile: nothing is asked for, nor counted as asked for)
    let (_, builder) = screen.identity.clone().unwrap();
    let other = (home.join("profiles/p-aabbccdd"), builder);
    super::sources::refresh(home, Some(&other), &urls, || panic!("another profile's"));
    assert!(!asked.exists());
    assert!(super::sources::claim(Some(&other), &urls[0]));
    // (what each has is told as it comes in; one that is down or no longer in the list does not stop the others)
    let mut told = Vec::new();
    super::sources::refresh(home, screen.identity.as_ref(), &urls, || {
        told.push(fs::read_to_string(&asked).unwrap().lines().count());
        // (a change to the repositories need not wait for the page)
        drop(super::sources::changing());
    });
    assert_eq!(told, [1, 4]);
    assert_eq!(
        fs::read_to_string(&asked).unwrap(),
        "https://up\nhttps://down\nhttps://gone\nhttps://up2\n"
    );
}

/// Discover's results read again, the builder answering each page and `tags` from `pages` and `tags`.
fn read_again(
    screen: &Screen,
    pages: &[serde_json::Value],
    tags: &[&str],
) -> super::view::CatalogRead {
    let request = screen.catalog_request().unwrap();
    request
        .read(&screen.icons_shown(), |command| {
            if command[0] == "source" {
                return Ok(json!([]));
            }
            if command[0] == "tags" {
                let tags: Vec<_> = tags.iter().map(|t| json!({"name": t})).collect();
                return Ok(json!({"categories": tags, "tags": []}));
            }
            let at = command.iter().position(|w| w == "--page").unwrap();
            let page: usize = command[at + 1].to_str().unwrap().parse()?;
            Ok(pages[page].clone())
        })
        .unwrap()
}

#[test]
fn a_catalog_read_again_keeps_the_players_place() {
    let row = |id: &str, version: &str| json!({"id": id, "path": null, "categories": ["Tools"], "latest": {"version": version}});
    let mut screen = Screen {
        section: Section::Discover,
        catalog: vec![row("a/one", "1.0"), row("a/two", "1.0")],
        categories: vec!["All categories".into(), "Tools".into()],
        total: 2,
        ..Default::default()
    };
    screen.category(1);
    screen.select(1);
    let request = screen.catalog_request().unwrap();
    let pages = [
        json!({"total": 3, "mods": [row("a/new", "0.1"), row("a/one", "1.0"), row("a/two", "1.1")]}),
    ];
    let tags = ["Audio", "Tools"];
    let read = read_again(&screen, &pages, &tags);
    assert_eq!(screen.catalog_read(&request, read), Some(true));
    assert_eq!((screen.rows.len(), screen.total), (3, 3));
    // (the category is the same one, at its new place)
    assert_eq!(screen.categories[screen.category], "Tools");
    assert_eq!(screen.category, 2);
    assert_eq!(screen.selected()["id"], "a/two");
    assert_eq!(screen.selected()["latest"]["version"], "1.1");
    let read = read_again(&screen, &pages, &tags);
    assert_eq!(screen.catalog_read(&request, read), Some(false));
    // (the same first page, with more after it now)
    let mut longer = pages.clone();
    longer[0]["total"] = json!(4);
    let read = read_again(&screen, &longer, &tags);
    assert_eq!(screen.catalog_read(&request, read), Some(true));
    assert_eq!(screen.more_request().unwrap().page, 1);
    // (its category is gone: all of them)
    let read = read_again(&screen, &longer, &["Audio"]);
    assert_eq!(screen.catalog_read(&request, read), Some(true));
    assert_eq!((screen.category, screen.categories.len()), (0, 2));
    // (another search meanwhile: left alone)
    let read = read_again(&screen, &pages, &tags);
    screen.query = "other".into();
    assert_eq!(screen.catalog_read(&request, read), None);
}

#[test]
fn every_page_shown_is_read_again_together() {
    let row = |id: &str| json!({"id": id, "path": null});
    let ids = |screen: &Screen| -> Vec<String> {
        let id = |r: &serde_json::Value| r["id"].as_str().unwrap().to_owned();
        screen.rows.iter().map(id).collect()
    };
    // (a mod came out between the two pages: "a/two" is at the end of one and the start of the other)
    let mut screen = Screen {
        section: Section::Discover,
        catalog: ["a/one", "a/two", "a/two", "a/three"].map(row).to_vec(),
        categories: vec!["All categories".into()],
        page: 1,
        total: 5,
        ..Default::default()
    };
    screen.category(0);
    screen.select(3);
    let request = screen.catalog_request().unwrap();
    let pages = [
        json!({"total": 5, "mods": [row("a/new"), row("a/one")]}),
        json!({"total": 5, "mods": [row("a/two"), row("a/three")]}),
    ];
    let read = read_again(&screen, &pages, &[]);
    assert_eq!(screen.catalog_read(&request, read), Some(true));
    assert_eq!(ids(&screen), ["a/new", "a/one", "a/two", "a/three"]);
    assert_eq!(screen.selected()["id"], "a/three");
    assert_eq!(screen.more_request().unwrap().page, 2);
    // (fewer mods than before: one page holds them)
    let request = screen.catalog_request().unwrap();
    let read = read_again(&screen, &[json!({"total": 1, "mods": [row("a/one")]})], &[]);
    assert_eq!(screen.catalog_read(&request, read), Some(true));
    assert_eq!((ids(&screen).len(), screen.page), (1, 0));
    assert!(screen.more_request().is_none());
}

#[test]
fn pages_of_two_repository_lists_are_never_shown_together() {
    // (a repository of four mods, two a page; the new list has "a/new" first)
    let lists = [
        ["a/one", "a/two", "a/three", "a/four"],
        ["a/new", "a/one", "a/two", "a/three"],
    ];
    let now = std::cell::Cell::new(0);
    let searches = std::cell::Cell::new(0);
    // (the list changes just before the search numbered `at`)
    let builder = |at: usize| {
        let (now, searches) = (&now, &searches);
        searches.set(0);
        move |command: &[std::ffi::OsString]| {
            if command[0] == "source" {
                let fetched = ["2026-12-15T10:00:00Z", "2026-12-15T10:10:00Z"][now.get()];
                return Ok(json!([{"url": "r", "fetched": fetched, "mods": 4}]));
            }
            if command[0] == "tags" {
                return Ok(json!({"categories": [], "tags": []}));
            }
            searches.set(searches.get() + 1);
            if searches.get() == at {
                now.set(1);
            }
            let flag = command.iter().position(|w| w == "--page").unwrap();
            let page: usize = command[flag + 1].to_str().unwrap().parse()?;
            let mods: Vec<_> = lists[now.get()][page * 2..][..2]
                .iter()
                .map(|id| json!({"id": id, "path": null}))
                .collect();
            Ok(json!({"total": 4, "mods": mods}))
        }
    };
    let ids = |screen: &Screen| -> Vec<String> {
        let id = |r: &serde_json::Value| r["id"].as_str().unwrap().to_owned();
        screen.rows.iter().map(id).collect()
    };
    let first_page = || {
        now.set(0);
        let mut screen = Screen {
            section: Section::Discover,
            ..Default::default()
        };
        let request = screen.catalog_request().unwrap();
        let read = request.read(&screen.icons_shown(), builder(0)).unwrap();
        assert_eq!(screen.catalog_read(&request, read), Some(true));
        assert_eq!(ids(&screen), ["a/one", "a/two"]);
        screen
    };
    // (nothing changed: the next page alone; changed before it or as it is read: both pages again)
    for (change, asked) in [(0, 1), (1, 3)] {
        let mut screen = first_page();
        let request = screen.more_request().unwrap();
        let read = request.read(builder(change));
        assert_eq!(searches.get(), asked);
        assert!(!screen.more_read(&request, read));
        assert_eq!(ids(&screen), lists[now.get()]);
        assert_eq!(screen.page, 1);
        assert!(screen.more_request().is_none());
    }
    let mut screen = first_page();
    now.set(1);
    let request = screen.more_request().unwrap();
    let read = request.read(builder(0));
    assert_eq!(searches.get(), 2);
    assert!(!screen.more_read(&request, read));
    assert_eq!(ids(&screen), lists[1]);
    // (another repository comes in between the two pages of a reread: both are read again)
    now.set(0);
    let request = screen.catalog_request().unwrap();
    let read = request.read(&screen.icons_shown(), builder(2)).unwrap();
    assert_eq!(searches.get(), 4);
    assert!(screen.catalog_read(&request, read).is_some());
    assert_eq!(ids(&screen), lists[1]);
}

#[cfg(unix)]
#[test]
fn a_links_page_read_again_still_shows_only_its_mod() {
    let tmp = fixture();
    let mut screen = Screen::default();
    screen
        .act(tmp.path(), "open-mod", "a/absent", None)
        .unwrap();
    assert!(screen.message.contains("a/absent"));
    let request = screen.catalog_request().unwrap();
    let like = json!({"id": "a/like", "path": null, "description": "Like a/absent"});
    let only_like = [json!({"total": 1, "mods": [like]})];
    let read = read_again(&screen, &only_like, &[]);
    assert!(screen.catalog_read(&request, read).is_some());
    assert!(screen.rows.is_empty() && screen.message.contains("a/absent"));
    // (it came out meanwhile)
    let both = [json!({"total": 2, "mods": [like, {"id": "a/absent", "path": null}]})];
    let read = read_again(&screen, &both, &[]);
    assert_eq!(screen.catalog_read(&request, read), Some(true));
    assert_eq!(screen.rows.len(), 1);
    assert_eq!(screen.selected()["id"], "a/absent");
    assert!(screen.message.is_empty() && screen.more_request().is_none());
    // (a search of the player's own lists them all)
    screen.act(tmp.path(), "search", "a", None).unwrap();
    assert!(screen.linked.is_none() && screen.rows.len() == 2);
}

#[cfg(unix)]
#[test]
fn discover_does_not_wait_for_a_repository_being_read_again() {
    let tmp = fixture();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    fs::write(
        profile.join("sources"),
        format!("{}\n", super::LONGSHOT_MODS),
    )
    .unwrap();
    let reading = super::sources::changing();
    let (done, shown) = std::sync::mpsc::channel();
    let root = home.to_owned();
    let page = std::thread::spawn(move || {
        let mut screen = Screen::default();
        let read = screen.act(&root, "discover", "", None).is_ok();
        let _ = done.send((read, screen.rows.len()));
    });
    let got = shown.recv_timeout(std::time::Duration::from_secs(20));
    drop(reading);
    page.join().unwrap();
    assert_eq!(got, Ok((true, 2)));
}
