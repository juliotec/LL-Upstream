use super::page::{Show, View, answered, areas, refusal, same_save, slot_number, unreadable};
use super::*;
use serde_json::json;

/// A line as `save-progress` sends it.
fn line(chapter: usize, place: &str, name: &str, state: &str, area: &str, kind: &str) -> Line {
    serde_json::from_value(json!({
        "id": format!("{kind}.{area}.{name}").to_lowercase().replace(' ', "_"),
        "chapter": chapter, "place": place, "area": area, "kind": kind, "reward": "item",
        "name": name, "gives": "", "needs": "", "detail": "", "state": state, "can_mark": true,
    }))
    .unwrap()
}

/// The lines' parts (what it gives, needs, detail).
fn with(mut l: Line, gives: &str, needs: &str, detail: &str) -> Line {
    (l.gives, l.needs, l.detail) = (gives.into(), needs.into(), detail.into());
    l
}

/// The kinds, rewards and areas as `save-progress` sends them in English, in their order.
fn named(list: &[(&str, &str)]) -> Vec<Named> {
    list.iter()
        .map(|(key, name)| Named {
            key: (*key).into(),
            name: (*name).into(),
            reward_in_name: ["heart", "skulltula", "fairy", "bean", "poe"].contains(key),
        })
        .collect()
}
/// The areas the tests' lines are in, in story order.
fn story_areas() -> Vec<Named> {
    named(&[
        ("KokiriForest", "Kokiri Forest"),
        ("HyruleField", "Hyrule Field"),
        ("Graveyard", "Graveyard"),
        ("LakeHylia", "Lake Hylia"),
    ])
}
/// The needs' words as `save-progress` sends them for English (and for a language the game has no texts in, whose
/// texts and words are English) and for French: Longshot's game/crates/progress/strings, `needs.*`.
fn words(
    adult_only: &str,
    child_only: &str,
    adult_has: &str,
    adult: &str,
    child: &str,
    or: &str,
) -> Words {
    let w = |s: &str| s.split('|').map(str::to_owned).collect::<Vec<_>>();
    Words {
        adult_only: w(adult_only),
        child_only: w(child_only),
        adult_has: w(adult_has),
        adult: w(adult),
        child: w(child),
        or: w(or),
    }
}
fn en_words() -> Words {
    words(
        "fairy bow|hookshot|longshot|megaton hammer|iron boots|hover boots|silver gauntlets|golden gauntlets|goron tunic|zora tunic|mirror shield|fire arrows|light arrows|epona",
        "boomerang|slingshot|fairy slingshot",
        "ocarina|fairy ocarina|ocarina of time|song of time|zelda's lullaby|saria's song|kokiri sword|deku shield|goron bracelet|kokiri emerald|goron's ruby|zora's sapphire",
        "adult|as an adult",
        "child|as a child",
        "or",
    )
}
fn fr_words() -> Words {
    words(
        "arc|arc des fées|grappin|super grappin|grappin long|masse des titans|marteau|bottes de plomb|bottes des airs|gantelets d'argent|gantelets d'or|tunique goron|tunique zora|bouclier miroir|flèches de feu|flèches de lumière|épona",
        "boomerang|lance-pierre|lance-pierre des fées",
        "ocarina|ocarina des fées|ocarina du temps|chant du temps|berceuse de zelda|chant de saria|épée kokiri|bouclier mojo|bracelet goron|émeraude kokiri|rubis goron|saphir zora",
        "adulte",
        "enfant",
        "ou",
    )
}

fn kinds() -> Vec<Named> {
    named(&[
        ("story", "Story"),
        ("quest", "Side quests"),
        ("minigame", "Minigames"),
        ("trade", "Trades"),
        ("chest", "Chests"),
        ("heart", "Pieces of Heart"),
        ("fairy", "Great Fairies"),
        ("bean", "Magic beans"),
        ("poe", "Big Poes"),
        ("skulltula", "Gold Skulltulas"),
    ])
}
fn rewards() -> Vec<Named> {
    named(&[
        ("item", "One-off items"),
        ("heart", "Pieces of Heart and containers"),
        ("skulltula", "Gold Skulltulas"),
        ("fairy", "Great Fairy gifts"),
        ("rupees", "Rupees"),
        ("dungeon", "Keys and dungeon items"),
        ("upgrade", "Ammo and upgrades"),
        ("other", "Everything else"),
    ])
}

/// A save in chapter 1 (the intro is done), as the page lists it.
fn rearranged() -> (Report, View) {
    let r = Report {
        file: String::new(),
        revision: String::new(),
        kinds: kinds(),
        rewards: rewards(),
        areas: story_areas(),
        words: en_words(),
        saved_area: None,
        places: [
            ("HyruleField", "Hyrule Field"),
            ("KokiriForest", "Kokiri Forest"),
            ("LakeHylia", "Lake Hylia"),
            ("Graveyard", "Graveyard"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect(),
        lines: vec![
            line(0, "Story", "Intro", "done", "KokiriForest", "story"),
            line(1, "Story", "Temple", "locked", "KokiriForest", "story"),
            line(1, "Story", "Cross", "available", "KokiriForest", "story"),
            line(1, "Story", "Third", "available", "KokiriForest", "story"),
            with(
                line(
                    0,
                    "Field",
                    "Bomb bag chest",
                    "available",
                    "HyruleField",
                    "chest",
                ),
                "Bomb bag",
                "",
                "Under a rock",
            ),
            with(
                line(0, "Field", "Old man", "available", "HyruleField", "chest"),
                "Fairy Ocarina",
                "",
                "Says hi",
            ),
            line(
                2,
                "Field",
                "Late chest",
                "available",
                "HyruleField",
                "chest",
            ),
            with(
                line(
                    0,
                    "Forest",
                    "Forest heart",
                    "locked",
                    "KokiriForest",
                    "heart",
                ),
                "Piece of Heart",
                "Hookshot",
                "Behind a wall",
            ),
            line(1, "Forest", "Forest chest", "done", "KokiriForest", "chest"),
            line(0, "Lake", "Lake chest", "locked", "LakeHylia", "chest"),
            line(0, "Grave", "Grave chest", "locked", "Graveyard", "chest"),
        ],
    };
    let v = View::new(&r);
    (r, v)
}

#[test]
fn the_games_answer_reads_with_its_named_ids_and_texts() {
    // as Longshot's `mod save-progress 0 fr` answers (docs/dev/reference/mod-ops.md), a field more or less ignored
    let answer = json!({
        "file": "D:/p/saves/save/u/slot_00/progress.sav",
        "revision": "0123456789abcdef",
        "chapters": ["1. Le Vénérable Arbre Mojo"],
        "places": {"Story": "Histoire", "GerudoValley": "Vallée Gerudo"},
        "kinds": [{"key": "story", "name": "Histoire"}, {"key": "heart", "name": "Fragments de cœur"}],
        "rewards": [{"key": "heart", "name": "Quarts de cœur et cœurs"}, {"key": "other", "name": "Tout le reste"}],
        "areas": [{"key": "KokiriForest", "name": "Forêt Kokiri"}, {"key": "GerudoValley", "name": "Vallée Gerudo"}],
        "words": {"adult_only": ["grappin"], "child_only": ["boomerang"], "adult_has": ["ocarina"],
                  "adult": ["adulte"], "child": ["enfant"], "or": ["ou"]},
        "saved_area": "GerudoValley",
        "lines": [{"id": "heart.gerudo_valley.cliff_chest", "chapter": 0, "place": "GerudoValley",
                   "area": "GerudoValley", "kind": "heart", "reward": "heart",
                   "name": "Fragment de cœur : le coffre de la falaise", "gives": "", "needs": "grappin · adulte",
                   "detail": "", "state": "locked", "can_mark": true, "later": 1}],
    });
    let r = report(answer.clone()).unwrap();
    let l = &r.lines[0];
    assert_eq!(l.id, "heart.gerudo_valley.cliff_chest");
    assert_eq!(r.place(&l.area), "Vallée Gerudo");
    assert_eq!(
        r.place("Nowhere"),
        "Nowhere",
        "a place the game names not: its key"
    );
    assert!(!l.done() && !l.feasible() && l.can_mark);
    assert_eq!(r.rewards[r.reward(l)].key, "heart");
    assert_eq!(
        l.parts(&r.words),
        ["", "grappin", ""],
        "the age its item says already left out"
    );
    assert_eq!(r.kind_name(l), "Fragments de cœur", "the game's name");
    // a reward the game lists not: its last; a kind it lists not: its key, after the others; a line the game cannot
    // write: no box to tick
    let odd: Line = serde_json::from_value(
        json!({"id": "x", "kind": "new", "reward": "new", "state": "available"}),
    )
    .unwrap();
    assert_eq!(r.reward(&odd), r.rewards.len() - 1);
    assert_eq!((r.kind_rank(&odd), r.kind_name(&odd)), (2, "new"));
    assert!(odd.feasible() && !odd.can_mark);
    assert_eq!(r.saved_area.as_deref(), Some("GerudoValley"));
    assert_eq!(r.revision, "0123456789abcdef", "what a mark names");
    // a game from before its lists were in the answer, or before a mark took the read's revision: too old, as one
    // without the ops
    for list in ["kinds", "rewards", "areas", "words", "revision"] {
        let mut older = answer.clone();
        older.as_object_mut().unwrap().remove(list);
        assert_eq!(report(older).unwrap_err().to_string(), OLD_GAME, "{list}");
    }
}

#[test]
fn show_picks_what_is_possible_what_remains_whatever_its_chapter_or_everything() {
    let (r, v) = rearranged();
    let names = |show, zone| -> Vec<String> {
        v.lines(&r, show, zone, Some("LakeHylia"), "", "en")
            .iter()
            .map(|l| l.name.to_string())
            .collect()
    };
    // the story's next two, the feasible ones first; then the zones
    assert_eq!(
        names(Show::Possible, None),
        ["Cross", "Third", "Bomb bag chest", "Old man", "Late chest"]
    );
    assert_eq!(
        names(Show::Remaining, None),
        [
            "Cross",
            "Third",
            "Lake chest",
            "Bomb bag chest",
            "Old man",
            "Late chest",
            "Forest heart",
            "Grave chest"
        ],
        "the late chest too (chapter 2: what is left is, whatever its chapter, as in the game), not the chest done"
    );
    let all = names(Show::All, None);
    assert!(all.contains(&"Late chest".to_string()) && all.contains(&"Forest chest".to_string()));
    // All: the whole story, what is done in it too, in its order
    assert_eq!(all[..4], ["Intro", "Temple", "Cross", "Third"]);
    let first = &v.lines(&r, Show::All, None, None, "", "en")[0];
    assert_eq!(
        first.count, "2 feasible · 1/4 done",
        "the whole story counted"
    );
    // All over one area: that area's lines, the story not over them
    assert_eq!(
        names(Show::All, Some("HyruleField")),
        ["Bomb bag chest", "Old man", "Late chest"]
    );
    // Possible: no story line that is not feasible, though in the current chapter
    let mut one = View::new(&r);
    one.feasible[3] = false;
    let possible: Vec<String> = one
        .lines(&r, Show::Possible, None, Some("LakeHylia"), "", "en")
        .iter()
        .map(|l| l.name.to_string())
        .collect();
    assert_eq!(possible[..2], ["Cross", "Bomb bag chest"]);
    assert_eq!(
        names(Show::Remaining, Some("HyruleField")),
        ["Cross", "Third", "Bomb bag chest", "Old man", "Late chest"],
        "one zone, the story still on top"
    );
}

/// A line a magic bean must be planted for, whatever its way (a Gold Skulltula on the plant's platform), shows on
/// Remaining once the bean is planted, as in the game: until then the bean's own line shows, not a place the player
/// cannot reach yet. All still lists it. Read from the game's answer, as `save-progress` sends `test` and `needs_tests`.
#[test]
fn a_line_waiting_for_a_bean_not_yet_planted_shows_once_it_is() {
    let answer = |bean: &str| {
        json!({
            "file": "x", "revision": "r", "places": {"HyruleField": "Hyrule Field"},
            "kinds": [{"key": "bean", "name": "Magic beans"}, {"key": "skulltula", "name": "Gold Skulltulas"}],
            "rewards": [{"key": "other", "name": "Everything else"}],
            "areas": [{"key": "HyruleField", "name": "Hyrule Field"}],
            "words": {"adult_only": [], "child_only": [], "adult_has": [], "adult": ["adult"], "child": ["child"], "or": ["or"]},
            "lines": [
                {"id": "bean.field.patch", "chapter": 0, "place": "Field", "area": "HyruleField", "kind": "bean",
                 "reward": "other", "name": "Bean patch", "state": bean,
                 "test": "bool BeanSoil 0/bool BeanSoil_Grown 0"},
                {"id": "skulltula.field.platform", "chapter": 0, "place": "Field", "area": "HyruleField",
                 "kind": "skulltula", "reward": "other", "name": "On the platform", "state": "locked",
                 "needs_tests": [[["bool IsGet.Item_Hookshot 0"], ["bool BeanSoil_Grown 0"]]]},
                {"id": "skulltula.field.either", "chapter": 0, "place": "Field", "area": "HyruleField",
                 "kind": "skulltula", "reward": "other", "name": "Bean or Longshot", "state": "locked",
                 "needs_tests": [[["bool BeanSoil 0"]], [["bool IsGet.Item_Longshot 0"]]]},
            ],
        })
    };
    let names = |bean: &str, show| -> Vec<String> {
        let r = report(answer(bean)).unwrap();
        View::new(&r)
            .lines(&r, show, None, None, "", "en")
            .iter()
            .map(|l| l.name.to_string())
            .collect()
    };
    let left = names("available", Show::Remaining);
    assert!(left.contains(&"Bean patch".to_string()), "{left:?}");
    assert!(
        !left.contains(&"On the platform".to_string()),
        "the bean not planted: {left:?}"
    );
    assert!(
        left.contains(&"Bean or Longshot".to_string()),
        "a way without a bean: {left:?}"
    );
    assert!(
        names("available", Show::All).contains(&"On the platform".to_string()),
        "All lists every line"
    );
    assert!(
        names("done", Show::Remaining).contains(&"On the platform".to_string()),
        "planted: it shows"
    );
}

#[test]
fn the_zone_where_link_is_comes_first_then_the_zones_with_something_possible_then_the_story_order()
{
    let (r, v) = rearranged();
    let heads = |here| -> Vec<(String, bool)> {
        v.lines(&r, Show::Remaining, None, here, "", "en")
            .iter()
            .filter(|l| !l.group.is_empty())
            .map(|l| (l.group.to_string(), l.here))
            .collect()
    };
    let zone = |n: &str, here| (r.place(n), here);
    assert_eq!(
        heads(Some("LakeHylia")),
        [
            ("Story".to_string(), false),
            zone("LakeHylia", true),
            zone("HyruleField", false),
            zone("KokiriForest", false),
            zone("Graveyard", false)
        ]
    );
    // nobody anywhere: the field has something possible, so it leads
    assert_eq!(heads(None)[1], zone("HyruleField", false));
}

#[test]
fn a_zone_counts_what_it_holds_and_a_kind_has_its_own_heading() {
    let (r, v) = rearranged();
    let l = v.lines(&r, Show::Remaining, None, None, "", "en");
    let field = l.iter().find(|l| l.name == "Bomb bag chest").unwrap();
    assert_eq!(field.count, "3 feasible · 0/3 done");
    assert_eq!(field.sub, "Chests");
    let forest = l.iter().find(|l| l.name == "Forest heart").unwrap();
    assert_eq!(forest.count, "0 feasible · 1/2 done");
    assert_eq!(forest.sub, "Pieces of Heart");
    assert_eq!(l.iter().filter(|l| l.sub == "Chests").count(), 3);
    assert!(
        l.iter()
            .find(|l| l.name == "Old man")
            .unwrap()
            .sub
            .is_empty()
    );
}

#[test]
fn a_line_says_what_is_missing_and_a_reward_only_when_the_name_does_not() {
    let (r, v) = rearranged();
    let l = v.lines(&r, Show::Remaining, None, None, "", "en");
    let get = |n: &str| l.iter().find(|l| l.name == n).unwrap();
    // reward in the name: not repeated; the rest stays
    assert_eq!(get("Bomb bag chest").more, "Under a rock");
    assert_eq!(get("Old man").more, "Gives: Fairy Ocarina · Says hi");
    // a heart's name says what it gives; it cannot be done yet, so what is missing comes first
    assert_eq!(get("Forest heart").lack, "Missing: Hookshot");
    assert_eq!(get("Forest heart").more, "Behind a wall");
    // a line feasible says nothing is missing
    assert!(get("Old man").lack.is_empty());
}

#[test]
fn a_line_the_game_cannot_write_has_no_box_to_tick() {
    let (mut r, _) = rearranged();
    r.lines[5].can_mark = false;
    let v = View::new(&r);
    let l = v.lines(&r, Show::Remaining, None, None, "", "en");
    let get = |n: &str| l.iter().find(|l| l.name == n).unwrap();
    assert!(!get("Old man").can_mark && get("Old man").feasible);
    assert!(get("Bomb bag chest").can_mark);
}

#[test]
fn a_reward_kind_unticked_leaves_its_lines_out_but_not_the_zone_counts() {
    let reward = |mut l: Line, key: &str| {
        l.reward = key.into();
        l
    };
    let r = Report {
        file: String::new(),
        revision: String::new(),
        places: Default::default(),
        kinds: kinds(),
        rewards: rewards(),
        areas: story_areas(),
        words: en_words(),
        saved_area: None,
        lines: vec![
            line(0, "Story", "Intro", "done", "", "story"),
            reward(
                line(0, "Field", "Heart", "available", "HyruleField", "heart"),
                "heart",
            ),
            reward(
                line(0, "Field", "Purse", "available", "HyruleField", "chest"),
                "rupees",
            ),
            reward(
                line(0, "Field", "Misc", "available", "HyruleField", "chest"),
                "",
            ),
        ],
    };
    let at = |key: &str| r.rewards.iter().position(|w| w.key == key).unwrap();
    let rewards: Vec<usize> = r.lines[1..].iter().map(|x| r.reward(x)).collect();
    assert_eq!(rewards, [at("heart"), at("rupees"), at("other")]);
    let mut v = View::new(&r);
    let names = |v: &View| -> Vec<String> {
        v.lines(&r, Show::Remaining, None, None, "", "en")
            .iter()
            .map(|l| l.name.to_string())
            .collect()
    };
    assert_eq!(names(&v), ["Purse", "Misc", "Heart"]);
    v.hidden = vec!["rupees".into()];
    assert_eq!(
        names(&v),
        ["Misc", "Heart"],
        "the purse is gone, the others stay"
    );
    let zone = |v: &View| areas(&r, v, None);
    assert_eq!(
        zone(&v),
        [("HyruleField".to_string(), 0, 3, 3)],
        "the zone still counts all three"
    );
    v.hidden = vec!["heart".into(), "other".into()];
    assert_eq!(names(&v), ["Purse"]);
    // the first line of a zone carries its heading even when the lines before it are filtered out
    let heads = v.lines(&r, Show::Remaining, None, None, "", "en");
    assert!(!heads[0].group.is_empty());
}

#[test]
fn a_slot_is_read_by_its_number() {
    let file = |slot: &str| Path::new("p/saves/save/u").join(slot).join("progress.sav");
    assert_eq!(slot_number(&file("slot_00")), Some(0));
    assert_eq!(slot_number(&file("slot_42")), Some(42));
    assert_eq!(slot_number(&file("other")), None);
    // one an import can bring, past the 100 the game reads: none
    assert_eq!(slot_number(&file("slot_99")), Some(99));
    assert_eq!(slot_number(&file("slot_100")), None);
    assert_eq!(slot_number(&file("slot_999")), None);
}

#[test]
fn the_games_refusals_are_said_in_the_launchers_language_and_an_old_game_is_told_to_update() {
    let say = |text: &str| refusal(&anyhow!("{text}"), "fr");
    assert_eq!(
        say(
            "Close the game first: it is playing this profile, or the launcher is changing its saves."
        ),
        crate::i18n::lookup("fr", "Close the game first.")
    );
    assert_eq!(
        say("this line is done already"),
        "cette ligne est déjà faite"
    );
    assert_eq!(
        say("this line is not available yet in this save"),
        "cette ligne n'est pas encore faisable dans cette sauvegarde"
    );
    assert!(
        say(OLD_GAME).starts_with("Cette version du jeu"),
        "{}",
        say(OLD_GAME)
    );
    // a save changed since the page read it (saved again, another uid's copy now the slot's newest): read again
    let changed = say("The save changed since it was read: read it again, then mark the line.");
    assert!(
        changed.starts_with("La sauvegarde a changé depuis sa lecture"),
        "{changed}"
    );
    // after a crash, the game's own save to finish first
    assert!(
        say("Start the game once and quit it: it has a save to finish first.")
            .starts_with("Lancez")
    );
    // the two rare answers the launcher cannot use: translated, the builder's own words kept beside
    let odd = report(json!({"lines": "?"})).unwrap_err();
    let said = refusal(&odd, "fr");
    assert!(
        said.starts_with("La réponse du jeu sur cette sauvegarde n'a pas été comprise. ("),
        "{said}"
    );
    // a mark the builder made without naming its copy: made all the same, never told as refused
    assert_eq!(marked(&json!({})), None);
    assert_eq!(
        marked(&json!({"backup": "/p/b.sav"})).as_deref(),
        Some(Path::new("/p/b.sav"))
    );
    // anything else: as the game says it
    assert_eq!(
        say("the key list is cut short"),
        "the key list is cut short"
    );
}

#[test]
fn a_mark_goes_only_to_the_save_the_page_shows() {
    let shown = Path::new("D:/p/saves/save/5a3c/slot_02/progress.sav");
    assert!(same_save(
        "D:/p/saves/save/5a3c/slot_02/progress.sav",
        shown
    ));
    #[cfg(windows)]
    assert!(same_save(
        r"\\?\D:\p\saves\save\5a3c\slot_02\progress.sav",
        shown
    ));
    // the builder picked the slot under another uid, newer: the page's details stay read only
    assert!(!same_save(
        "D:/p/saves/save/other/slot_02/progress.sav",
        shown
    ));
    assert!(!same_save(
        "D:/p/saves/save/5a3c/slot_03/progress.sav",
        shown
    ));
    // another profile's (or library's) save of the same uid and slot: the full path, not its end
    assert!(!same_save(
        "D:/q/saves/save/5a3c/slot_02/progress.sav",
        shown
    ));
    // the uid folder in capitals: another save by its name alone (a folder may tell case apart, Windows too); the
    // same only as the disk resolves it
    assert!(!same_save(
        "D:/p/saves/save/5A3C/slot_02/progress.sav",
        shown
    ));
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("save/u/slot_02/progress.sav");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, b"synthetic").unwrap();
    let upper = dir.path().join("save/U/slot_02/progress.sav");
    assert_eq!(
        super::page::same_file(&upper.display().to_string(), &real),
        upper.exists(),
        "the same file where the folder ignores case, none where it has no such name"
    );
    assert!(!super::page::same_file(
        &dir.path()
            .join("save/gone/slot_02/progress.sav")
            .display()
            .to_string(),
        &real
    ));
}

/// Another file followed (the latest save moved to another slot, or the slot's newest is another uid's): what was read
/// of the one before goes at once and the page says it reads the new one, before the builder answers.
#[test]
fn another_file_followed_drops_what_was_shown_and_says_it_reads() {
    use super::page::{State, follow};
    let mut s = State::default();
    let (one, two) = (
        PathBuf::from("p/saves/save/u/slot_00/progress.sav"),
        PathBuf::from("p/saves/save/u/slot_01/progress.sav"),
    );
    assert!(follow(&mut s, Some(one.clone()), "fr"));
    // what a mark did stays through another language, not onto another file
    s.said = Some("Saved".into());
    assert!(follow(&mut s, Some(one.clone()), "en") && s.said.is_some());
    assert!(follow(&mut s, Some(one.clone()), "fr"));
    s.report = Some(Report::default());
    let asked = s.asked;
    assert!(
        !follow(&mut s, Some(one.clone()), "fr"),
        "the same file: nothing goes"
    );
    assert!(s.report.is_some());
    assert!(follow(&mut s, Some(two.clone()), "fr"));
    assert!(
        s.report.is_none() && s.asked > asked,
        "the slot before's reading gone, its answer stale"
    );
    assert_eq!(
        s.absent.as_deref(),
        Some(
            crate::i18n::lookup(
                "fr",
                "Reading your game's files to count what this slot has…"
            )
            .as_str()
        )
    );
    assert!(
        follow(&mut s, None, "fr") && s.absent.is_none(),
        "no file: no reading said"
    );
    assert!(s.said.is_none(), "another file: the mark's outcome gone");
    // a mark answering once another save is open: nothing of it on that one
    let mut s = State::default();
    s.file = Some(two.clone());
    (s.marking, s.seen) = (true, Some((std::time::SystemTime::UNIX_EPOCH, 1)));
    super::page::mark_answered(&mut s, &(String::new(), Some(one.clone())), "Saved".into());
    assert!(!s.marking && !s.stale && s.seen.is_some() && s.said.is_none());
    super::page::mark_answered(&mut s, &(String::new(), Some(two)), "Saved".into());
    assert!(s.stale && s.seen.is_none() && s.said.as_deref() == Some("Saved"));
}

/// While a save is read (or cannot be), the page shows nothing of the one before: not its title, nor its areas, the
/// list beside the rows that shows whatever is available.
#[test]
fn with_no_reading_the_page_shows_nothing_of_the_save_before() {
    use super::page::{State, show};
    use crate::{MainWindow, Progress, ProgressChapter};
    use slint::platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    };
    use slint::{ComponentHandle, Model, ModelRc, VecModel};
    // in its own process: a test process takes one platform
    if std::env::var_os("LONGSHOT_TEST_PROGRESS_WINDOW").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "progress::tests::with_no_reading_the_page_shows_nothing_of_the_save_before",
                "--nocapture",
            ])
            .env("LONGSHOT_TEST_PROGRESS_WINDOW", "1")
            .status()
            .unwrap();
        assert!(status.success(), "the isolated window test failed");
        return;
    }
    struct Display;
    impl Platform for Display {
        fn create_window_adapter(
            &self,
        ) -> Result<std::rc::Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }
    slint::platform::set_platform(Box::new(Display)).unwrap();
    let ui = MainWindow::new().unwrap();
    let p = ui.global::<Progress>();
    // slot 1 shown
    p.set_available(true);
    p.set_title(crate::i18n::key("Slot {0}").into());
    p.set_chapters(ModelRc::new(VecModel::from(vec![
        ProgressChapter::default(),
    ])));
    let mut reading = State::default();
    reading.absent = Some("Reading".into());
    show(&ui, &reading);
    assert!(!p.get_available());
    assert_eq!(p.get_title(), "");
    assert_eq!(p.get_chapters().row_count(), 0, "slot 1's areas gone");
    assert_eq!(p.get_message(), "Reading");
    // a mark under way, or its save not read again yet: no box to tick
    let mut marked = State::default();
    marked.stale = true;
    show(&ui, &marked);
    assert!(p.get_busy());
    show(&ui, &State::default());
    assert!(!p.get_busy());
    // the saves scanned off the window's thread: opening the page says nothing of them before the scan answers (a
    // home with no save: said only by then)
    let home = tempfile::tempdir().unwrap();
    super::page::bind(&ui, home.path().to_owned());
    p.invoke_open("".into());
    assert_eq!(
        p.get_message(),
        "",
        "nothing scanned on the window's thread"
    );
}

/// The builder's answer taken: a report of another save than the one shown (the slot newer under another account) is
/// not shown as this one's; a mark's save read again gives its boxes back.
#[test]
fn an_answer_about_another_save_is_not_shown_and_one_read_again_after_a_mark_frees_the_boxes() {
    use super::page::{OTHER_RETRY, State, message, same_file, wants_read};
    use std::time::Instant;
    let when = (std::time::SystemTime::UNIX_EPOCH, 1);
    let now = Instant::now();
    // a mark's save that cannot be read again yet: the boxes stay off, it is read again at the next scan
    let mut s = State::default();
    (s.stale, s.report) = (true, Some(Report::default()));
    s.said = Some("Saved, the copy in b.sav".into());
    answered(&mut s, Err(crate::mods::refused("failed")), when, "en", now);
    assert!(s.stale && s.seen.is_none() && s.report.is_some());
    assert_eq!(message(&s, "en"), "Saved, the copy in b.sav");
    // what the mark did stays said, through a read that fails and one that clears the report
    assert!(message(&s, "en").starts_with("Saved, the copy in b.sav"));
    answered(&mut s, Err(anyhow::anyhow!("too old")), when, "en", now);
    assert!(s.report.is_none());
    assert!(
        message(&s, "en").starts_with("Saved, the copy in b.sav "),
        "{}",
        message(&s, "en")
    );
    // the same file by another path (as through a junction): the same save
    let dir = tempfile::tempdir().unwrap();
    let slot = dir.path().join("save/u/slot_02");
    std::fs::create_dir_all(&slot).unwrap();
    std::fs::write(slot.join("progress.sav"), b"synthetic").unwrap();
    let other = dir.path().join("save/u/../u/slot_02/progress.sav");
    assert!(!same_save(
        &other.display().to_string(),
        &slot.join("progress.sav")
    ));
    assert!(same_file(
        &other.display().to_string(),
        &slot.join("progress.sav")
    ));
    let mut s = State::default();
    s.file = Some(PathBuf::from("D:/p/saves/save/5a3c/slot_02/progress.sav"));
    s.stale = true;
    let of = |file: &str| Report {
        file: file.into(),
        ..Report::default()
    };
    s.said = Some("Saved".into());
    answered(
        &mut s,
        Ok(of("D:/p/saves/save/5a3c/slot_02/progress.sav")),
        when,
        "en",
        now,
    );
    assert!(
        s.report.is_some() && !s.stale,
        "this save's: shown, the boxes back"
    );
    assert_eq!(message(&s, "en"), "Saved", "and the mark's outcome kept");
    assert!(
        !wants_read(&s, when, now),
        "read: not again at the same date"
    );
    answered(
        &mut s,
        Ok(of("D:/p/saves/save/other/slot_02/progress.sav")),
        when,
        "en",
        now,
    );
    assert!(s.report.is_none(), "another account's save: not shown here");
    assert!(
        s.absent
            .as_deref()
            .is_some_and(|a| a.contains("another account")),
        "{:?}",
        s.absent
    );
    // the other copy may go: read again by then, the save's date the same
    assert!(!wants_read(&s, when, now));
    assert!(wants_read(&s, when, now + OTHER_RETRY));
    // that read failing for a while (a passing `failed`): tried again later all the same, until this save is read
    let later = now + OTHER_RETRY;
    answered(
        &mut s,
        Err(crate::mods::refused("failed")),
        when,
        "en",
        later,
    );
    assert!(!wants_read(&s, when, later));
    assert!(wants_read(&s, when, later + OTHER_RETRY), "still retried");
    answered(
        &mut s,
        Ok(of("D:/p/saves/save/5a3c/slot_02/progress.sav")),
        when,
        "en",
        later + OTHER_RETRY,
    );
    assert!(
        !wants_read(&s, when, later + OTHER_RETRY * 3),
        "this save read: no more retries"
    );
}

/// The save of the details gone: what was read goes, an answer still to come is stale, and the file back (its date and
/// size the same) is read again.
#[test]
fn a_save_gone_drops_its_reading_and_the_answer_to_come() {
    use super::page::State;
    let mut s = State::default();
    s.report = Some(Report::default());
    s.seen = Some((std::time::SystemTime::UNIX_EPOCH, 1));
    let asked = s.asked;
    unreadable(&mut s, None);
    assert!(s.report.is_none() && s.seen.is_none() && s.asked > asked);
}

#[test]
fn a_line_without_a_state_is_not_feasible() {
    let l: Line = serde_json::from_value(json!({"id": "x"})).unwrap();
    assert!(!l.done() && !l.feasible());
}

/// A launcher home whose active version's builder answers the Progress ops as Longshot#3612 does; files in the profile
/// make it older (`old`: no such command; `no-tools`: no mod tools; `no-lists`: the ops without their lists)
/// or refuse a mark (`playing`).
#[cfg(unix)]
fn fake_game() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let version = home.join("versions/v3.2.0");
    std::fs::create_dir_all(version.join("builds/default")).unwrap();
    std::fs::create_dir_all(home.join("profiles/default")).unwrap();
    let exe = version.join("Longshot.x86_64");
    std::fs::write(
        &exe,
        r#"#!/bin/sh
if test "$1" = info; then
  echo '{"v":1,"type":"info","protocol":2,"capabilities":{}}'; exit 0
fi
test "$1" = mod && test "$2" = --profile || exit 2
profile=$3
shift 3
if test "$1" = --modpack; then profile="$profile/modpacks/$2"; shift 2; fi
test "$1" = --output && test "$2" = json || exit 2
shift 2
printf '%s\n' "$@" > "$profile/asked"
if test -f "$profile/no-tools"; then
  echo '{"v":1,"type":"error","code":"mod_tooling_missing","text":"mod tooling not built in to this builder"}'; exit 125
fi
if test -f "$profile/old"; then
  echo '{"ok":false,"command":"'"$1"'","error":{"code":"usage","text":"no command '"$1"' (mod help lists them)"},"result":null,"notes":[]}'; exit 2
fi
lists='"revision":"0123456789abcdef","kinds":[{"key":"story","name":"Histoire"}],"rewards":[{"key":"other","name":"Tout le reste"}],"areas":[{"key":"KokiriForest","name":"Forêt Kokiri"}],"words":{"or":["ou"]},"saved_area":"KokiriForest",'
test -f "$profile/no-lists" && lists=
case "$1" in
 save-progress) echo '{"ok":true,"command":"save-progress","result":{"file":"x","chapters":["Un"],"places":{"Story":"Histoire"},'"$lists"'"lines":[{"id":"story.kokiri_forest.intro","chapter":0,"place":"Story","area":"KokiriForest","kind":"story","reward":"other","name":"Le début","gives":"","needs":"","detail":"","state":"available","can_mark":true}]},"notes":[]}' ;;
 save-progress-mark)
   if test -f "$profile/playing"; then
     echo '{"ok":false,"command":"save-progress-mark","error":{"code":"refused","text":"Close the game first: it is playing this profile, or the launcher is changing its saves."},"result":null,"notes":[]}'; exit 1
   fi
   echo '{"ok":true,"command":"save-progress-mark","result":{"backup":"/p/saves/progress-backups/1-slot_02-progress.sav"},"notes":[]}' ;;
 *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    crate::game::describe_fake_version(&version, "v3.2.0").unwrap();
    tmp
}

#[cfg(unix)]
#[test]
fn the_page_reads_and_marks_through_the_game_and_an_older_game_says_so() {
    let tmp = fake_game();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let asked = || std::fs::read_to_string(profile.join("asked")).unwrap();
    let r = read(home, &profile, None, 3, "fr").unwrap();
    assert_eq!(asked(), "save-progress\n3\nfr\n");
    assert_eq!(
        (r.lines[0].id.as_str(), r.lines[0].name.as_str()),
        ("story.kokiri_forest.intro", "Le début")
    );
    assert_eq!(r.kind_name(&r.lines[0]), "Histoire");
    // a game from before its kinds and rewards: too old, no list of the launcher's own
    std::fs::write(profile.join("no-lists"), "").unwrap();
    assert_eq!(
        read(home, &profile, None, 3, "fr").unwrap_err().to_string(),
        OLD_GAME
    );
    std::fs::remove_file(profile.join("no-lists")).unwrap();
    let backup = mark(home, &profile, 2, "story.kokiri_forest.intro", &r.revision)
        .unwrap()
        .unwrap();
    assert_eq!(
        asked(),
        "save-progress-mark\n2\nstory.kokiri_forest.intro\n0123456789abcdef\n",
        "the read's revision sent"
    );
    assert_eq!(
        backup,
        Path::new("/p/saves/progress-backups/1-slot_02-progress.sav")
    );
    std::fs::write(profile.join("playing"), "").unwrap();
    let e = mark(home, &profile, 2, "story.kokiri_forest.intro", &r.revision).unwrap_err();
    assert_eq!(refusal(&e, "en"), "Close the game first.");
    // a game without the Progress ops, or without mod tools: said, no list of the launcher's own
    for file in ["old", "no-tools"] {
        std::fs::write(profile.join(file), "").unwrap();
        assert_eq!(
            read(home, &profile, None, 3, "fr").unwrap_err().to_string(),
            OLD_GAME,
            "{file}"
        );
        assert_eq!(
            mark(home, &profile, 2, "story.kokiri_forest.intro", &r.revision)
                .unwrap_err()
                .to_string(),
            OLD_GAME
        );
        std::fs::remove_file(profile.join(file)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_pack_read_and_mark_stay_with_the_scanned_pack() -> anyhow::Result<()> {
    let tmp = fake_game();
    let home = tmp.path();
    let profile = home.join("profiles/default");
    let pack = profile.join("modpacks/local.demo");
    std::fs::create_dir_all(&pack)?;
    crate::home::write_json(&pack.join("profile.json"), &serde_json::json!({"v":1}))?;
    crate::home::write_json(&pack.join("modpack.json"), &serde_json::json!({"v":1}))?;
    let report = read(home, &pack, None, 3, "fr")?;
    assert_eq!(
        std::fs::read_to_string(pack.join("asked"))?,
        "save-progress\n3\nfr\n"
    );
    mark(
        home,
        &pack,
        3,
        "story.kokiri_forest.intro",
        &report.revision,
    )?;
    assert!(std::fs::read_to_string(pack.join("asked"))?.starts_with("save-progress-mark\n3\n"));
    assert!(!profile.join("asked").exists());
    Ok(())
}

#[test]
fn a_line_says_its_needs_short() {
    let (en, fr) = (en_words(), fr_words());
    let b = |n: &str| brief(n, &en);
    assert_eq!(
        b("Ocarina · as an adult (to learn the Song of Storms)"),
        "As an adult"
    );
    assert_eq!(
        b("Song of Time, Iron Boots, Zora Tunic, Gerudo Pass · adult"),
        "Iron Boots, Zora Tunic, Gerudo Pass"
    );
    assert_eq!(
        b("Zelda's Lullaby (on the boat), bombs, Lenses of Truth · as an adult"),
        "Bombs, Lenses of Truth · As an adult"
    );
    assert_eq!(
        b("Goron Bracelet (or Gauntlets) · as an adult"),
        "As an adult"
    );
    assert_eq!(
        b("bombs (or Bombchus, or Megaton Hammer), Zelda's Lullaby"),
        "Bombs, Zelda's Lullaby"
    );
    assert_eq!(
        b("Boomerang (as a child) or Hookshot (as an adult)"),
        "Boomerang"
    );
    assert_eq!(
        b("Zelda's Lullaby, Saria's Song, Epona's Song, Sun's Song, Song of Time, Song of Storms"),
        "Zelda's Lullaby, Saria's Song, Epona's Song, Sun's Song +2"
    );
    // French, with the French words
    let b = |n: &str| brief(n, &fr);
    assert_eq!(
        b("ocarina · adulte (pour apprendre le chant des tempêtes)"),
        "Adulte"
    );
    assert_eq!(
        b("bombes, berceuse de zelda · adulte ou masse des titans · adulte"),
        "Bombes · Adulte"
    );
    // the words are the language's own: French ones leave an English text whole, and the other way round
    assert_eq!(
        brief("Boomerang or Hookshot · as an adult", &fr),
        "Boomerang or Hookshot · As an adult"
    );
    assert_eq!(brief("ocarina · adulte", &en), "Ocarina · Adulte");
}

#[test]
fn needs_leave_out_the_age_an_item_already_says() {
    let (en, fr) = (en_words(), fr_words());
    assert_eq!(ageless("arc des fées · adulte", &fr), "arc des fées");
    assert_eq!(
        ageless("Iron Boots, Zora Tunic · as an adult", &en),
        "Iron Boots, Zora Tunic"
    );
    assert_eq!(
        ageless("Gerudo Pass, Hookshot · as an adult", &en),
        "Gerudo Pass, Hookshot"
    );
    assert_eq!(ageless("boomerang · enfant", &fr), "boomerang");
    assert_eq!(ageless("Slingshot · as a child", &en), "Slingshot");
    // no item of one age, one way of two, the other age's item
    assert_eq!(
        ageless("lunettes de vérité · adulte", &fr),
        "lunettes de vérité · adulte"
    );
    assert_eq!(
        ageless("bombes (ou masse des titans) · adulte", &fr),
        "bombes (ou masse des titans) · adulte"
    );
    assert_eq!(
        ageless("Fairy Bow or Din's Fire · as an adult", &en),
        "Fairy Bow or Din's Fire · as an adult"
    );
    assert_eq!(ageless("grappin · enfant", &fr), "grappin · enfant");
    assert_eq!(ageless("adulte", &fr), "adulte");
    // another language's age and items are not this one's
    assert_eq!(
        ageless("arc des fées · adulte", &en),
        "arc des fées · adulte"
    );
    assert_eq!(
        ageless("Hookshot · as an adult", &fr),
        "Hookshot · as an adult"
    );
}

#[test]
fn a_detail_shown_alone_starts_with_a_capital_a_part_after_a_prefix_does_not() {
    assert_eq!(capital("ouvrir le coffre"), "Ouvrir le coffre");
    assert_eq!(capital("épée"), "Épée");
    assert_eq!(capital(""), "");
    // each condition of the needs, as the game's Progress test "each condition of a line's needs starts with a capital"
    for (raw, seen) in [
        (
            "nocturne de l'ombre, lunettes de vérité, grappin",
            "Nocturne de l'ombre, Lunettes de vérité, Grappin",
        ),
        (
            "bombes (ou masse des titans) · ou adulte",
            "Bombes (ou masse des titans) · ou Adulte",
        ),
        ("Hookshot · adult", "Hookshot · Adult"),
        ("épée (enfant), bouclier", "Épée (enfant), Bouclier"),
        ("arc (jamais fermé, ou pas", "Arc (jamais fermé, ou Pas"),
        ("", ""),
    ] {
        assert_eq!(conditions(raw, &fr_words()), seen, "{raw}");
    }
    // English, with its "or"; the other language's word is a word like the others
    assert_eq!(
        conditions("bombs (or Megaton Hammer) · or adult", &en_words()),
        "Bombs (or Megaton Hammer) · or Adult"
    );
    assert_eq!(
        conditions("bombs · or adult", &fr_words()),
        "Bombs · Or adult"
    );
    let l = with(
        line(0, "Field", "L", "available", "", "chest"),
        "arc des fées",
        "grappin",
        "ouvrir",
    );
    assert_eq!(l.parts(&fr_words()), ["arc des fées", "grappin", "ouvrir"]);
}
