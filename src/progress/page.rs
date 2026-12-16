//! The Progress view of a save's details (Saves): that slot, read again each time the game writes it, and, game closed,
//! a line marked done in it, with what the game gives (no going back). The active version's builder reads and writes the
//! save (`super::read`, `super::mark`), off the window's thread. An empty slot follows the latest save instead.

use super::{Line, NOT_UNDERSTOOD, OLD_GAME, Report, brief, capital, conditions};
use crate::i18n;
use crate::{
    Locale, MainWindow, Progress, ProgressChapter, ProgressKind, ProgressLine, ProgressReward,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::Path,
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

#[derive(Default)]
pub(super) struct State {
    slot: String, // empty: follow the latest save
    pub(super) file: Option<PathBuf>,
    language: String, // the one the report's texts are in
    pub(super) seen: Option<(SystemTime, u64)>,
    pub(super) report: Option<Report>,
    here: Option<String>, // the area Link is in, from the slot's caption (the game's answer)
    pub(super) absent: Option<String>, // why there is no report: no save yet, a folder that cannot be read, a game too old
    hidden: Vec<String>, // the reward kinds unticked (their keys); none: every line shows
    pub(super) asked: u64, // the reading under way: another file, slot or language makes the earlier answers stale
    asking: Option<u64>,   // a read the builder has not answered yet (its `asked`)
    pub(super) marking: bool, // a mark under way
    pub(super) stale: bool, // a mark made, its save not read again yet: the report's revision is the one before
    scanning: bool,         // a scan of the saves under way (off the window's thread)
    // a report of another account's copy refused: read again by then, that copy may have gone
    pub(super) retry: Option<Instant>,
    // the builder the save shown was last read by (game::builder_identity): another one (a version chosen, or this one
    // updated in place) reads it again, as a change of the file would
    pub(super) by: Option<Builder>,
    // what the last mark did on the save shown: kept through its reads, failed or not, until another mark or save
    pub(super) said: Option<String>,
}

impl State {
    fn same_save(&self) -> bool {
        match (&self.report, &self.file) {
            (Some(r), Some(f)) => same_save(&r.file, f),
            _ => false,
        }
    }
}

/// Whether the save the builder read (`read`) is the slot's file the page shows (`file`): the same full path, a
/// Windows drive the same with or without `\\?\`. A profile holding the slot under another uid too makes the builder
/// pick the newest, and a mark would go there. Names compare case and all: a folder may tell case apart even on
/// Windows, so names that differ only by it are the same save only by [`same_file`].
pub(super) fn same_save(read: &str, file: &Path) -> bool {
    use std::path::{Component, Prefix};
    let parts = |p: &Path| {
        p.components()
            .map(|c| match c {
                Component::Prefix(p) => match p.kind() {
                    Prefix::VerbatimDisk(d) | Prefix::Disk(d) => format!("{}:", d as char).into(),
                    Prefix::VerbatimUNC(h, s) | Prefix::UNC(h, s) => {
                        let mut u = std::ffi::OsString::from(r"\\");
                        u.push(h);
                        u.push(r"\");
                        u.push(s);
                        u
                    }
                    _ => p.as_os_str().to_owned(),
                },
                c => c.as_os_str().to_owned(),
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = (parts(Path::new(read)), parts(file));
    a == b
}

/// [`same_save`], or the same file on the disk by another path (a profile reached through a junction or a link, a
/// short name, another case where the folder ignores it), as the disk resolves both; a path it cannot resolve is not
/// the same: off the window's thread, it reads the disk.
pub(super) fn same_file(read: &str, file: &Path) -> bool {
    same_save(read, file)
        || fs::canonicalize(read)
            .ok()
            .is_some_and(|a| fs::canonicalize(file).is_ok_and(|b| a == b))
}

thread_local! {
    // the window's thread alone: what the builder answers off it is brought here by the event loop
    static STATE: RefCell<State> = RefCell::default();
    // the builder's answers this session, by save file, its date and size, and language: a save opened again unchanged
    // shows at once, with no builder to start (each read starts one, the slow part)
    static CACHE: RefCell<HashMap<Answered, Report>> = RefCell::default();
}

/// The builder a save is read by: its path, date and size (game::builder_identity).
type Builder = (PathBuf, SystemTime, u64);

/// What a cached answer is of: the save's file, its date and size as read, the language of its texts, and the builder
/// that read it (another version, or this one updated in place: its catalogue may say otherwise of the same save).
type Answered = (Option<PathBuf>, (SystemTime, u64), String, Option<Builder>);

/// The most answers kept: a few profiles' slots.
const CACHE_MAX: usize = 48;

fn stamp(p: &Path) -> Option<(SystemTime, u64)> {
    let m = fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// The slot number of a slot's file (`…/slot_NN/progress.sav`).
pub(crate) fn slot_number(file: &Path) -> Option<u8> {
    file.parent()?
        .file_name()?
        .to_str()?
        .strip_prefix("slot_")?
        .parse()
        .ok()
        .filter(|&n| n <= SLOT_MAX)
}

/// The highest slot the game reads (`slot_00` to `slot_99`), as its builder.
pub(crate) const SLOT_MAX: u8 = 99;

pub(crate) fn bind(ui: &MainWindow, home: PathBuf) {
    let p = ui.global::<Progress>();
    let (weak, h) = (ui.as_weak(), home.clone());
    p.on_open(move |slot| {
        let Some(ui) = weak.upgrade() else { return };
        // (a line's index is the save's: a mark still being written for the last save shows on none of this one's)
        ui.global::<Progress>().set_pending(-1);
        STATE.with_borrow_mut(|s| {
            // (a mark still under way stays one: the builder would refuse a second while it holds the save lock)
            *s = State {
                slot: slot.to_string(),
                hidden: std::mem::take(&mut s.hidden),
                asked: s.asked + 1,
                marking: s.marking,
                scanning: s.scanning,
                ..Default::default()
            };
        });
        let p = ui.global::<Progress>();
        // nothing of the save shown before until this one is read
        p.set_available(false);
        p.set_title("".into());
        p.set_message("".into());
        p.set_old_game(false);
        // (read at once: the placeholders show until the answer)
        p.set_loading(true);
        p.set_can_edit(!slot.is_empty());
        p.set_editing(false);
        p.set_zone("".into());
        p.set_follow(false);
        reload(&ui, &h);
    });
    let (weak, h) = (ui.as_weak(), home.clone());
    p.on_tick(move || {
        if let Some(ui) = weak.upgrade() {
            reload(&ui, &h);
        }
    });
    let weak = ui.as_weak();
    p.on_changed(move || {
        if let Some(ui) = weak.upgrade() {
            STATE.with_borrow(|s| show(&ui, s));
        }
    });
    let weak = ui.as_weak();
    p.on_show_all(move || {
        if let Some(ui) = weak.upgrade() {
            STATE.with_borrow_mut(|s| {
                s.hidden.clear();
                show(&ui, s);
            });
        }
    });
    let weak = ui.as_weak();
    p.on_reward_toggled(move |n| {
        if let Some(ui) = weak.upgrade() {
            STATE.with_borrow_mut(|s| {
                let Some(key) = s.report.as_ref().and_then(|r| r.rewards.get(n as usize)) else {
                    return;
                };
                if s.hidden.contains(&key.key) {
                    s.hidden.retain(|k| *k != key.key);
                } else {
                    s.hidden.push(key.key.clone());
                }
                show(&ui, s);
            });
        }
    });
    let weak = ui.as_weak();
    p.on_toggle(move |index, done| {
        let Some(ui) = weak.upgrade() else { return };
        // a save's details only, one mark at a time; a line done cannot be undone
        let asked = STATE.with_borrow_mut(|s| {
            if !done || s.marking || s.stale || s.slot.is_empty() || !s.same_save() {
                return None;
            }
            let report = s.report.as_ref()?;
            let (id, revision) = (
                report.lines.get(index as usize)?.id.clone(),
                report.revision.clone(),
            );
            let slot = s.file.as_deref().and_then(slot_number)?;
            s.marking = true;
            Some((slot, id, revision, (s.slot.clone(), s.file.clone())))
        });
        let Some((slot, id, revision, shown)) = asked else {
            return;
        };
        // (no box to tick until the save is read again: another tick would name the revision before)
        let language = ui.global::<Locale>().get_language();
        STATE.with_borrow_mut(|s| {
            s.said = Some(i18n::lookup(&language, CHANGING));
            show(&ui, s);
        });
        let (weak, home) = (ui.as_weak(), home.clone());
        let profile = crate::modpacks::editing(&home);
        std::thread::spawn(move || {
            // (the save read, by its revision: one changed or replaced since is refused, and read again below)
            let marked =
                profile.and_then(|profile| super::mark(&home, &profile, slot, &id, &revision));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let language = ui.global::<Locale>().get_language();
                let message = match marked {
                    Ok(Some(backup)) => {
                        i18n::lookup(&language, "Save changed; the copy from before is in {0}")
                            .replace("{0}", &backup.display().to_string())
                    }
                    Ok(None) => i18n::lookup(&language, SAVED_NO_COPY),
                    Err(e) => format!(
                        "{} {}",
                        i18n::lookup(&language, "Not changed:"),
                        refusal(&e, &language)
                    ),
                };
                // said on the save it was made in (its slot and its file: another profile's slot of the same number is
                // another save); another one opened meanwhile is read again all the same
                // (its save read again at once, the boxes back once it is: an answer asked before is stale)
                STATE.with_borrow_mut(|s| {
                    mark_answered(s, &shown, message);
                    show(&ui, s);
                });
                reload(&ui, &home);
            });
        });
    });
}

/// A mark refused because the save is no longer the one read (saved again, or another uid's copy made the slot's
/// newest): the page reads it again at once.
const SAVE_CHANGED: &str =
    i18n::key("The save changed since it was read: it is read again, look before ticking.");

/// What the page says while the builder reads a save it has not shown yet.
const READING: &str = i18n::key("Reading your game's files to count what this slot has…");

/// A mark under way.
const CHANGING: &str = i18n::key("Changing the save…");

/// A mark the builder made without saying where the save's copy is (an older or odd answer): the save changed all
/// the same.
const SAVED_NO_COPY: &str =
    i18n::key("Save changed; the game did not say where the copy from before is.");

/// The builder read the slot from another account's save, newer, than the one shown: its progress is not this one's.
const OTHER_SAVE: &str = i18n::key(
    "This slot is also saved under another account, more recently: the game reads that one, so its progress is not shown here.",
);

/// A slot past the 100 the game reads (an import can bring one).
const SLOT_RANGE: &str = i18n::key("The game reads slots 1 to 100 only.");

/// The refusals a player can meet, in the launcher's language; anything else as the builder says it.
pub(super) fn refusal(e: &anyhow::Error, language: &str) -> String {
    let text = e.to_string();
    if text.starts_with("Close the game first") {
        i18n::lookup(language, "Close the game first.")
    } else if text == "this line is done already" {
        i18n::lookup(language, "this line is done already")
    } else if text == "this line is not available yet in this save" {
        i18n::lookup(language, "this line is not feasible yet in this save")
    } else if text.starts_with("The save changed since it was read") {
        i18n::lookup(language, SAVE_CHANGED)
    } else if text.starts_with("Start the game once and quit it") {
        i18n::lookup(
            language,
            "Start the game once and quit it: it has a save to finish first.",
        )
    } else if [OLD_GAME, NOT_UNDERSTOOD].contains(&text.as_str()) {
        // (the builder's own words, when it gave any, kept beside the translation for a report)
        let said = i18n::lookup(language, &text);
        e.chain()
            .nth(1)
            .map_or_else(|| said.clone(), |cause| format!("{said} ({cause})"))
    } else {
        format!("{e:#}")
    }
}

/// What a scan of the saves found for the page: the file to show, its date and size, and why there is none (no save at
/// all, or a folder that cannot be read: said; else the file's own state is).
pub(super) struct Found {
    profile: Option<PathBuf>,
    file: Option<PathBuf>,
    stamp: Option<(SystemTime, u64)>,
    absent: Option<String>,
    /// The builder that would read it (game::builder_identity), resolved here, off the window's thread.
    builder: Option<Builder>,
}

/// The saves scanned for `slot` (empty: the latest save): off the window's thread, a slow library stalls only this.
fn scan(home: &Path, slot: &str, language: &str) -> Found {
    // Progress follows the playing pack. A slot's details follow its editor.
    // Keep the exact scope for the builder even if navigation changes it.
    let scope = if slot.is_empty() {
        crate::modpacks::playing(home)
    } else {
        crate::modpacks::editing(home)
    };
    let profile = scope.as_ref().ok().cloned();
    let result = scope.and_then(|dir| {
        if slot.is_empty() {
            crate::players::latest_progress(&dir)
        } else {
            crate::players::slot_file(&dir, slot).map(Some)
        }
    });
    let (file, absent) = match result {
        Ok(Some(f)) => (Some(f), None),
        Ok(None) => (None, Some(i18n::lookup(language, "No save yet"))),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let stamp = file.as_deref().and_then(stamp);
    let builder = stamp
        .and(profile.as_deref())
        .and_then(|p| crate::game::builder_identity(home, p));
    Found {
        profile,
        file,
        stamp,
        absent,
        builder,
    }
}

/// Finds the file to show, off the window's thread (one scan at a time), and, when it changed since it was read, asks
/// the builder again (one read at a time; a newer question makes an older answer stale).
fn reload(ui: &MainWindow, home: &Path) {
    let language = ui.global::<Locale>().get_language().to_string();
    let Some(slot) = STATE.with_borrow_mut(|s| {
        (!s.scanning).then(|| {
            s.scanning = true;
            s.slot.clone()
        })
    }) else {
        return;
    };
    let (weak, home) = (ui.as_weak(), home.to_owned());
    std::thread::spawn(move || {
        // (a scan that panics still frees the next one: the page is never left without)
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scan(&home, &slot, &language)
        }))
        .unwrap_or(Found {
            profile: None,
            file: None,
            stamp: None,
            absent: None,
            builder: None,
        });
        let _ = weak.upgrade_in_event_loop(move |ui| {
            // (another slot opened meanwhile: scanned for it now)
            let other = STATE.with_borrow_mut(|s| {
                s.scanning = false;
                s.slot != slot
            });
            if other {
                reload(&ui, &home);
            } else {
                scanned(&ui, &home, found);
            }
        });
    });
}

/// What a scan found, shown: another file or language drops what was read; a file there and changed is read again.
fn scanned(ui: &MainWindow, home: &Path, found: Found) {
    let language = ui.global::<Locale>().get_language().to_string();
    STATE.with_borrow_mut(|s| {
        // another file or language: what was read before goes at once, the page saying it reads the new one
        if follow(s, found.file, &language) {
            show(ui, s);
        }
        let slot = s.file.as_deref().and_then(slot_number);
        let Some(((when, slot), profile)) = found.stamp.zip(slot).zip(found.profile) else {
            let why = if found.stamp.is_some() {
                Some(i18n::lookup(&language, SLOT_RANGE))
            } else {
                found.absent
            };
            unreadable(s, why);
            show(ui, s);
            return;
        };
        if s.seen.is_some() && s.by != found.builder {
            s.seen = None;
        }
        if !wants_read(s, when, Instant::now()) {
            return;
        }
        s.by = found.builder.clone();
        // the same save, unchanged, answered before by the same builder: shown at once (never for a mark's save, read
        // again for its boxes, nor at the retry of another account's copy, which asks the builder again)
        let exe = found.builder.as_ref().map(|b| b.0.clone());
        let key: Answered = (s.file.clone(), when, language.clone(), found.builder);
        // (no builder found, the read falls back to the profile's, by no identity: neither kept nor taken from the cache)
        let keyed = key.3.is_some();
        if !s.stale
            && s.retry.is_none()
            && keyed
            && let Some(report) = CACHE.with_borrow(|c| c.get(&key).cloned())
        {
            answered(s, Ok(report), when, &language, Instant::now());
            show(ui, s);
            return;
        }
        let (asked, home) = (s.asked, home.to_owned());
        s.asking = Some(asked);
        let (weak, file) = (ui.as_weak(), s.file.clone());
        let language = language.clone();
        std::thread::spawn(move || {
            // (the save the builder read, by the page's path when it is the same file by another)
            // (only an answer of the file shown is kept: one of another account's newer copy is asked again at its
            // retry, that copy perhaps removed by then)
            let mut own = false;
            let read =
                super::read(&home, &profile, exe.as_deref(), slot, &language).map(|mut r| {
                    if let Some(f) = file.filter(|f| same_file(&r.file, f)) {
                        r.file = f.display().to_string();
                        own = true;
                    }
                    r
                });
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if let (true, true, Ok(report)) = (own, keyed, &read) {
                    CACHE.with_borrow_mut(|c| {
                        if c.len() >= CACHE_MAX {
                            c.clear();
                        }
                        c.insert(key, report.clone());
                    });
                }
                STATE.with_borrow_mut(|s| {
                    if s.asking == Some(asked) {
                        s.asking = None;
                    }
                    if s.asked != asked {
                        return;
                    }
                    let language = ui.global::<Locale>().get_language();
                    answered(s, read, when, &language, Instant::now());
                    show(&ui, s);
                });
            });
        });
    });
}

/// A mark's answer taken, `message` what it did, `shown` the (slot, file) it was made on: said and that save read again
/// (its boxes back once it is); another save opened meanwhile has nothing of it, its reading as it was.
pub(super) fn mark_answered(s: &mut State, shown: &(String, Option<PathBuf>), message: String) {
    s.marking = false;
    if (&s.slot, &s.file) == (&shown.0, &shown.1) {
        (s.said, s.stale, s.seen) = (Some(message), true, None);
        s.asked += 1;
    }
}

/// How long a report of another account's copy stands before the slot is read again (each read starts the game's
/// builder): that copy removed, the page tells by then.
pub(super) const OTHER_RETRY: Duration = Duration::from_secs(30);

/// Whether the save shown, its date and size `when`, is to be read now: not while a mark is under way (read again once
/// it is made) or a read is; when it changed since it was read, or a report of another copy is due again.
pub(super) fn wants_read(s: &State, when: (SystemTime, u64), now: Instant) -> bool {
    !s.marking
        && s.asking != Some(s.asked)
        && (Some(when) != s.seen || s.retry.is_some_and(|t| now >= t))
}

/// No file to read (gone, none, or a slot the game does not read): what was read goes, an answer still to come with
/// it, and the file back is read again whatever its date.
pub(super) fn unreadable(s: &mut State, why: Option<String>) {
    (s.report, s.here, s.seen, s.stale, s.absent) = (None, None, None, false, why);
    s.retry = None;
    s.asked += 1;
}

/// The builder's answer to the read under way, at `now`, taken: a report of the save shown, or why there is none. A
/// report of another save (the slot newer under another account, which the builder reads) is not shown as this one's,
/// and the slot is read again after [`OTHER_RETRY`]. A mark's save read again: its boxes back; not while it cannot be read
/// (what was shown is from before the mark): read again at the next scan.
pub(super) fn answered(
    s: &mut State,
    read: anyhow::Result<Report>,
    when: (SystemTime, u64),
    language: &str,
    now: Instant,
) {
    if read.is_ok() || !s.stale {
        (s.seen, s.stale) = (Some(when), false);
    }
    match read {
        Ok(report)
            if s.file
                .as_deref()
                .is_some_and(|f| same_save(&report.file, f)) =>
        {
            (s.here, s.absent) = (report.saved_area.clone(), None);
            s.report = Some(report);
            s.retry = None;
        }
        Ok(_) => {
            (s.report, s.here) = (None, None);
            s.absent = Some(i18n::lookup(language, OTHER_SAVE));
            s.retry = Some(now + OTHER_RETRY);
        }
        // read again only once the file changes or the page opens again: a file the game was writing has a new date
        // by then. A save not readable keeps what was shown; anything else (a game too old, no version, a save this
        // game cannot read at all) is said
        Err(e) => {
            if crate::mods::refusal(&e) != Some("failed") || s.report.is_none() {
                (s.report, s.absent) = (None, Some(refusal(&e, language)));
            }
            // a retry for another account's copy that failed: tried again later, until this save is read
            if s.retry.is_some() {
                s.retry = Some(now + OTHER_RETRY);
            }
        }
    }
}

/// The page now on `file` in `language`: when either changed, what was read before goes (an answer still to come is
/// stale) and, a file there, the page says it is read. Whether it changed.
pub(super) fn follow(s: &mut State, file: Option<PathBuf>, language: &str) -> bool {
    if file == s.file && language == s.language {
        return false;
    }
    let reading = file.is_some().then(|| i18n::lookup(language, READING));
    if file != s.file {
        s.said = None;
    }
    (s.file, s.seen, s.report, s.here, s.absent) = (file, None, None, None, reading);
    s.retry = None;
    language.clone_into(&mut s.language);
    s.asked += 1;
    true
}

/// An area with all it holds, whatever the filter or the chapter: (key, done, feasible not done, total).
type Area = (String, usize, usize, usize);

/// The areas (the story belongs to none): the one Link is in first, then those with something
/// feasible, then in the order the story reaches them.
pub(super) fn areas(r: &Report, view: &View, here: Option<&str>) -> Vec<Area> {
    let mut out: Vec<Area> = vec![];
    for (k, x) in r.lines.iter().enumerate() {
        if x.place == "Story" {
            continue;
        }
        let i = out.iter().position(|a| a.0 == x.area).unwrap_or_else(|| {
            out.push((x.area.clone(), 0, 0, 0));
            out.len() - 1
        });
        out[i].1 += view.done[k] as usize;
        out[i].2 += (!view.done[k] && view.feasible[k]) as usize;
        out[i].3 += 1;
    }
    out.sort_by_key(|a| {
        (
            Some(a.0.as_str()) != here,
            a.2 == 0,
            r.areas
                .iter()
                .position(|k| k.key == a.0)
                .unwrap_or(usize::MAX),
            r.place(&a.0),
        )
    });
    out
}

/// What the page says: what the last mark did on this save, and, no report shown, why.
pub(super) fn message(s: &State, language: &str) -> String {
    let why = s.report.is_none().then(|| {
        s.absent
            .clone()
            .unwrap_or_else(|| i18n::lookup(language, "This save cannot be read yet."))
    });
    [s.said.clone(), why]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A list's rows put in its model in place when they are the same rows (`same`: a row's identity, its line or area),
/// only those that changed: the row with the focus stays and keeps it (a new model makes the view build every row
/// again, and the focus goes). Other rows (another area's lines, a search's): a new model, so no row keeps the state of
/// one it replaces (a card left open).
fn refill<T: Clone + PartialEq + 'static>(
    now: ModelRc<T>,
    rows: Vec<T>,
    same: impl Fn(&T, &T) -> bool,
    set: impl FnOnce(ModelRc<T>),
) {
    if let Some(model) = now.as_any().downcast_ref::<VecModel<T>>()
        && model.row_count() == rows.len()
        && rows
            .iter()
            .enumerate()
            .all(|(i, row)| model.row_data(i).is_some_and(|was| same(&was, row)))
    {
        for (i, row) in rows.into_iter().enumerate() {
            if model.row_data(i).as_ref() != Some(&row) {
                model.set_row_data(i, row);
            }
        }
        return;
    }
    set(ModelRc::new(VecModel::from(rows)));
}

pub(super) fn show(ui: &MainWindow, s: &State) {
    let p = ui.global::<Progress>();
    let language = ui.global::<Locale>().get_language();
    p.set_busy(s.marking || s.stale);
    if !s.marking {
        p.set_pending(-1);
    }
    let Some(report) = &s.report else {
        // (nothing of a save shown before stays: its title and its areas, which show whatever is available, go with
        // its rows)
        p.set_available(false);
        p.set_title("".into());
        p.set_chapters(ModelRc::new(VecModel::from(Vec::<ProgressChapter>::new())));
        p.set_kinds(ModelRc::new(VecModel::from(Vec::<ProgressKind>::new())));
        p.set_message(message(s, &language).into());
        p.set_old_game(s.absent.as_deref() == Some(i18n::lookup(&language, OLD_GAME).as_str()));
        // a file there and still being read: placeholders, not a message
        p.set_loading(
            s.file.is_some()
                && s.absent.as_deref() == Some(i18n::lookup(&language, READING).as_str()),
        );
        return;
    };
    p.set_message(message(s, &language).into());
    let mut view = View::new(report);
    view.hidden.clone_from(&s.hidden);
    p.set_available(true);
    p.set_loading(false);
    // each kind's lines done, out of all (a save's stats: Gold Skulltulas, Pieces of Heart, chests...)
    let kinds: Vec<ProgressKind> = report
        .kinds
        .iter()
        .filter_map(|k| {
            let lines = report.lines.iter().filter(|l| l.kind == k.key);
            let (done, total) = lines.fold((0, 0), |(d, t), l| (d + i32::from(l.done()), t + 1));
            (total > 0).then(|| ProgressKind {
                label: k.name.as_str().into(),
                done,
                total,
            })
        })
        .collect();
    p.set_kinds(ModelRc::new(VecModel::from(kinds)));
    // Edit stays off while the save the game read is not the one shown: with the slot under another uid too, the
    // builder reads and marks the newest, so a tick would land in a save the page does not show.
    let can_edit = !s.slot.is_empty() && s.same_save();
    if !can_edit {
        p.set_editing(false);
    }
    p.set_can_edit(can_edit);
    let rewards = &report.rewards;
    let ticked = rewards
        .iter()
        .filter(|r| !s.hidden.contains(&r.key))
        .count();
    p.set_reward_text(i18n::lookup(&language, "Rewards filter").into());
    p.set_reward_count(
        if ticked == rewards.len() {
            String::new()
        } else {
            format!("{ticked}/{}", rewards.len())
        }
        .into(),
    );
    refill(
        p.get_rewards(),
        rewards
            .iter()
            .map(|r| ProgressReward {
                label: r.name.as_str().into(),
                on: !s.hidden.contains(&r.key),
            })
            .collect::<Vec<_>>(),
        |a, b| a.label == b.label,
        |m| p.set_rewards(m),
    );
    let number = s.file.as_deref().and_then(slot_number);
    p.set_title(
        number
            .map(|n| i18n::lookup(&language, "Slot {0}").replace("{0}", &(n + 1).to_string()))
            .unwrap_or_default()
            .into(),
    );
    let say = |text: &str, values: &[usize]| {
        values
            .iter()
            .enumerate()
            .fold(i18n::lookup(&language, text), |t, (i, v)| {
                t.replace(&format!("{{{i}}}"), &v.to_string())
            })
    };
    let total = view.done.len();
    let (done, feasible) = (view.done_count, view.feasible_count);
    p.set_done_text(
        say(
            i18n::key("{0} done ({1} %)"),
            &[done, done * 100 / total.max(1)],
        )
        .into(),
    );
    p.set_feasible_text(say(i18n::key("{0} feasible now"), &[feasible]).into());
    p.set_not_text(
        say(
            i18n::key("{0} not yet · {1} in all"),
            &[total - done - feasible, total],
        )
        .into(),
    );
    p.set_done_share(done as f32 / total.max(1) as f32);
    p.set_feasible_share(feasible as f32 / total.max(1) as f32);
    p.set_overall(ProgressChapter {
        key: "".into(),
        title: "".into(),
        done: done as i32,
        feasible: feasible as i32,
        total: total as i32,
        current: false,
    });
    let what = Show::from_index(p.get_show());
    let here = s.here.as_deref();
    let rows = areas(report, &view, here)
        .into_iter()
        .map(|(key, done, feasible, total)| ProgressChapter {
            title: report.place(&key).into(),
            done: done as i32,
            feasible: feasible as i32,
            total: total as i32,
            current: here == Some(key.as_str()),
            key: key.into(),
        })
        .collect::<Vec<_>>();
    refill(
        p.get_chapters(),
        rows,
        |a, b| a.key == b.key,
        |m| p.set_chapters(m),
    );
    // following Link: his area; else the one picked (none: every area)
    let zone = if p.get_follow() {
        here.map(str::to_owned)
    } else {
        Some(p.get_zone().to_string()).filter(|z| !z.is_empty())
    };
    let lines = view.lines(
        report,
        what,
        zone.as_deref(),
        here,
        p.get_search().as_str(),
        &language,
    );
    refill(
        p.get_lines(),
        lines,
        |a, b| a.index == b.index && a.group == b.group && a.sub == b.sub,
        |m| p.set_lines(m),
    );
}

/// What the list shows: what can be done now, what remains (whatever its chapter, as the game's Left: a line behind a
/// magic bean not yet planted waits for it), or everything. The story shows its next two lines on the first two.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Show {
    Possible,
    Remaining,
    All,
}

impl Show {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Show::Remaining,
            2 => Show::All,
            _ => Show::Possible,
        }
    }
}

/// What the save has done and allows, line by line.
pub(super) struct View {
    pub done: Vec<bool>,
    pub feasible: Vec<bool>,
    pub done_count: usize,
    pub feasible_count: usize,
    /// The lines that wait on a magic bean not yet planted: Remaining shows them not, the bean's own line instead (none
    /// is feasible, so Possible shows them not either; All shows every line).
    waits: Vec<bool>,
    /// The reward kinds the list leaves out (their keys); the counts of the areas ignore it.
    pub hidden: Vec<String>,
}

impl View {
    pub fn new(r: &Report) -> Self {
        let done: Vec<bool> = r.lines.iter().map(Line::done).collect();
        let feasible: Vec<bool> = r.lines.iter().map(Line::feasible).collect();
        let done_count = done.iter().filter(|d| **d).count();
        let feasible_count = done
            .iter()
            .zip(&feasible)
            .filter(|(d, f)| !**d && **f)
            .count();
        View {
            waits: waits_for_bean(&r.lines, &done),
            done,
            feasible,
            done_count,
            feasible_count,
            hidden: vec![],
        }
    }

    /// The lines to show. First the story (at most its next two lines, feasible ones first), then zone by zone (the
    /// areas in the order of `areas`), each zone kind by kind with what is done or feasible first. `zone` limits the
    /// zones to one; a line opening a group carries its heading.
    pub fn lines(
        &self,
        r: &Report,
        show: Show,
        zone: Option<&str>,
        here: Option<&str>,
        search: &str,
        language: &str,
    ) -> Vec<ProgressLine> {
        let search = search.to_lowercase();
        let found = |x: &Line| {
            search.is_empty()
                || [
                    x.name.clone(),
                    x.parts(&r.words).join(" "),
                    r.place(&x.area),
                ]
                .iter()
                .any(|t| t.to_lowercase().contains(&search))
        };
        let wanted = |k: usize| match show {
            Show::All => true,
            Show::Remaining => !self.done[k] && !self.waits[k],
            Show::Possible => !self.done[k] && self.feasible[k],
        };
        // the story as the rest: what the choice keeps; all of it with All (above all the areas only: not over one
        // picked), else its next two
        let mut story: Vec<usize> = (0..r.lines.len())
            .filter(|&k| {
                let x = &r.lines[k];
                x.place == "Story"
                    && !(show == Show::All && zone.is_some())
                    && wanted(k)
                    && found(x)
            })
            .collect();
        if show != Show::All {
            story.sort_by_key(|&k| (!self.feasible[k], r.lines[k].chapter));
            story.truncate(2);
        }
        let zones = areas(r, self, here);
        let mut rest: Vec<usize> = (0..r.lines.len())
            .filter(|&k| {
                let x = &r.lines[k];
                x.place != "Story"
                    && zone.is_none_or(|z| x.area == z)
                    && r.rewards
                        .get(r.reward(x))
                        .is_none_or(|w| !self.hidden.contains(&w.key))
                    && wanted(k)
                    && found(x)
            })
            .collect();
        rest.sort_by_key(|&k| {
            let x = &r.lines[k];
            (
                zones.iter().position(|a| a.0 == x.area),
                r.kind_rank(x),
                !(self.done[k] || self.feasible[k]),
                x.chapter,
            )
        });
        let line = |k: usize, group: String, is_here: bool, count: String, sub: String| {
            let x = &r.lines[k];
            let [reward, needs, detail] = x.parts(&r.words);
            // what is missing, for a line that cannot be done yet
            let (lack, lack_short) = if !self.done[k] && !self.feasible[k] && !needs.is_empty() {
                let missing = i18n::lookup(language, "Missing:");
                (
                    format!("{missing} {}", conditions(needs, &r.words)),
                    format!("{missing} {}", brief(needs, &r.words)),
                )
            } else {
                Default::default()
            };
            // what it gives, unless the line already says it
            let gives = (!reward.is_empty() && !x.names_its_reward(r))
                .then(|| format!("{} {reward}", i18n::lookup(language, "Gives:")));
            let more = [gives, Some(capital(detail)).filter(|d| !d.is_empty())]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            ProgressLine {
                index: k as i32,
                group: group.into(),
                here: is_here,
                count: count.into(),
                sub: sub.into(),
                name: x.name.as_str().into(),
                lack: lack.into(),
                lack_short: lack_short.into(),
                more: more.into(),
                done: self.done[k],
                feasible: self.feasible[k],
                can_mark: x.can_mark,
            }
        };
        let mut out: Vec<ProgressLine> = vec![];
        for (n, &k) in story.iter().enumerate() {
            let (group, count) = if n == 0 {
                let count = if show == Show::All {
                    // (the whole story's, as an area's)
                    let story = (0..r.lines.len()).filter(|&k| r.lines[k].place == "Story");
                    let done = story.clone().filter(|&k| self.done[k]).count();
                    let feasible = story
                        .clone()
                        .filter(|&k| !self.done[k] && self.feasible[k])
                        .count();
                    let all = story.count();
                    i18n::lookup(language, "{0} feasible · {1}/{2} done")
                        .replace("{0}", &feasible.to_string())
                        .replace("{1}", &done.to_string())
                        .replace("{2}", &all.to_string())
                } else {
                    i18n::lookup(language, "next")
                };
                (r.place("Story"), count)
            } else {
                Default::default()
            };
            out.push(line(k, group, false, count, String::new()));
        }
        let (mut last_area, mut last_kind) = (None, None);
        for k in rest {
            let x = &r.lines[k];
            let opens = last_area != Some(&x.area);
            let (mut group, mut count) = (String::new(), String::new());
            if opens {
                group = r.place(&x.area);
                let (_, done, feasible, total) = zones
                    .iter()
                    .find(|a| a.0 == x.area)
                    .cloned()
                    .unwrap_or_default();
                count = i18n::lookup(language, "{0} feasible · {1}/{2} done")
                    .replace("{0}", &feasible.to_string())
                    .replace("{1}", &done.to_string())
                    .replace("{2}", &total.to_string());
            }
            let sub = if opens || last_kind != Some(r.kind_rank(x)) {
                r.kind_name(x).to_owned()
            } else {
                String::new()
            };
            out.push(line(
                k,
                group,
                opens && here == Some(x.area.as_str()),
                count,
                sub,
            ));
            (last_area, last_kind) = (Some(&x.area), Some(r.kind_rank(x)));
        }
        out
    }
}

/// The lines a magic bean must be planted for whatever their way, not done, with no way's bean planted: the game's
/// waitsForBean (game/mods/progress/src/view.ts, beanGates). A bean line's test is the requirement the lines it grows a
/// plant for name; a way needs a bean when one of its requirements is only bean tests. A way has at most one such
/// requirement (no line of the catalogue's needs two beans on one way), so the first is the way's, as in the game.
fn waits_for_bean(lines: &[Line], done: &[bool]) -> Vec<bool> {
    let bean_of: HashMap<&str, usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.kind == "bean")
        .flat_map(|(i, l)| {
            l.test
                .split('/')
                .filter(|t| !t.is_empty())
                .map(move |t| (t, i))
        })
        .collect();
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if done[i] || l.kind == "bean" || l.needs_tests.is_empty() {
                return false;
            }
            let beans = |way: &Vec<Vec<String>>| {
                way.iter()
                    .find(|req| {
                        !req.is_empty() && req.iter().all(|t| bean_of.contains_key(t.as_str()))
                    })
                    .map(|req| req.iter().map(|t| bean_of[t.as_str()]).collect::<Vec<_>>())
            };
            let ways: Option<Vec<Vec<usize>>> = l.needs_tests.iter().map(beans).collect();
            ways.is_some_and(|ways| !ways.iter().any(|b| b.iter().any(|&b| done[b])))
        })
        .collect()
}
