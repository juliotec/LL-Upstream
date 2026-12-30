//! (Windows) Settings' MFG Unlocker ([`crate::mfg`]): one Add for the player's own `MFGUnlocker.dll`, checked and copied once
//! to the launcher's folder, and a row with what is in place and Remove. Remove takes the copies Play placed away from every
//! version's game folder first, and the launcher's own copy only once they are all gone; it stays offered while any game
//! folder's record still holds one. The work runs off the window's thread, one Add or Remove at a time. An Add may run
//! while Longshot runs or builds: it writes only the launcher's own copy, which no game holds (each game holds the copy
//! placed beside it, from the next Play). Remove waits until Longshot is closed, as it deletes those copies too. A file
//! GitHub's release lists could not be asked of is added only after the player says so in a dialog. While the copy is
//! added and the version played does not take Streamline, the section says so and opens Streamline's dialog
//! ([`crate::game::mfg_streamline`]): by itself after an Add, and from its Turn on Streamline
use crate::{
    Dlss5Note, Dlss5Row, Locale, MainWindow, Preferences,
    dlss5::Gpu,
    game::mfg_streamline::{self, Selected, Why},
    i18n,
    mfg::{self, Failure, How, Official},
};
use slint::ComponentHandle;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The file an Add stopped at, waiting for the player's answer: the file, and its SHA-256 as it was checked
type Waiting = Arc<Mutex<Option<(PathBuf, String)>>>;

pub(crate) fn bind(ui: &MainWindow) {
    let p = ui.global::<Preferences>();
    p.set_mfg_folder(mfg::shown_folder().into());
    let waiting = Waiting::default();
    let weak = ui.as_weak();
    p.on_mfg_check(move || {
        if let Some(ui) = weak.upgrade() {
            check(&ui);
        }
    });
    let (weak, held) = (ui.as_weak(), waiting.clone());
    p.on_mfg_add(move || {
        if let Some(ui) = weak.upgrade() {
            add(&ui, &held);
        }
    });
    let (weak, held) = (ui.as_weak(), waiting.clone());
    p.on_mfg_answer(move |yes| {
        if let Some(ui) = weak.upgrade() {
            answer(&ui, &held, yes);
        }
    });
    let weak = ui.as_weak();
    p.on_mfg_remove(move || {
        if let Some(ui) = weak.upgrade() {
            remove(&ui);
        }
    });
    let weak = ui.as_weak();
    p.on_mfg_streamline(move || {
        if let Some(ui) = weak.upgrade() {
            turn_on_streamline(&ui);
        }
    });
}

/// Turn on Streamline: its dialog for the version played, the one its DLSS card opens. None opened (the launcher busy,
/// or the line out of date): the section is read again
fn turn_on_streamline(ui: &MainWindow) {
    match crate::home::resolve().and_then(|home| mfg_streamline::open(ui, &home)) {
        Ok(true) => {}
        Ok(false) => check(ui),
        Err(error) => {
            eprintln!("MFG Unlocker: Streamline's dialog could not open: {error:#}");
            check(ui);
        }
    }
}

/// What is in place: the copy's version (none: its version resource can't be read) and bytes (none: none added), and
/// whether a game folder's record still holds a copy Play placed; whether Play places it for this PC's GPU, and what the
/// version played does with Streamline, without which Play places nothing
#[derive(Clone)]
struct InPlace {
    copy: Option<(Option<[u16; 4]>, u64)>,
    placed: bool,
    gpu: bool,
    selected: Selected,
}

/// The game folders where Play may have placed a copy, or why they could not be listed
fn games() -> anyhow::Result<Vec<PathBuf>> {
    crate::game::game_folders(&crate::home::resolve()?)
}

fn in_place(folder: &Path, gpus: &[Gpu]) -> InPlace {
    InPlace {
        copy: mfg::added(folder)
            .map(|(path, bytes)| (mfg::product(&path).map(|p| p.version), bytes)),
        // (a list that can't be read: Remove stays offered, and says why when it is used)
        placed: games().map_or(true, |games| !mfg::placed_in(&games).is_empty()),
        gpu: mfg::for_gpus(gpus),
        // (no version, or its record can't be read: nothing to say of Streamline)
        selected: crate::home::resolve()
            .and_then(|home| mfg_streamline::selected(&home))
            .unwrap_or(Selected::Nothing),
    }
}

fn show_row(ui: &MainWindow, found: InPlace) {
    let p = ui.global::<Preferences>();
    let (streamline, version, offer) =
        mfg_streamline::line(found.copy.is_some(), found.gpu, &found.selected).unwrap_or_default();
    p.set_mfg_streamline_line(streamline.into());
    p.set_mfg_streamline_version(version.into());
    p.set_mfg_streamline_offer(offer);
    let (line, value) = match found.copy {
        None => (i18n::key("Not added."), String::new()),
        Some((version, bytes)) => (
            i18n::key("Added ({0})."),
            match version {
                Some(version) => format!(
                    "{}, {}",
                    mfg::version_text(version),
                    crate::storage::format_size(bytes)
                ),
                None => crate::storage::format_size(bytes),
            },
        ),
    };
    p.set_mfg_row(Dlss5Row {
        title: "MFG Unlocker".into(),
        about: i18n::key(
            "A community mod (NVIDIA GPU only), made neither by NVIDIA nor by Longshot. It lets DLSS Frame Generation run on RTX 30 GPUs (on RTX 20 as an experiment) and make more than one frame on RTX 40 GPUs.",
        )
        .into(),
        line: line.into(),
        value: value.into(),
        removable: found.copy.is_some() || found.placed,
    });
}

fn note(text: &'static str, value: String, bad: bool) -> Dlss5Note {
    Dlss5Note {
        file: "".into(),
        text: text.into(),
        value: value.into(),
        bad,
    }
}

fn close_longshot_first() -> Dlss5Note {
    note(
        i18n::key("Close Longshot first: it uses these files while it runs."),
        String::new(),
        true,
    )
}

/// The section's state: whether it shows (this PC's GPUs, or a copy added or placed before) and the row
fn check(ui: &MainWindow) {
    let Some(folder) = mfg::folder() else {
        return;
    };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let gpus = crate::dlss5::gpus();
        let found = in_place(&folder, &gpus);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let p = ui.global::<Preferences>();
            // (a copy added or placed before shows on any GPU, so it can be removed)
            p.set_mfg_shown(
                mfg::offered(cfg!(windows), &gpus) || found.copy.is_some() || found.placed,
            );
            show_row(&ui, found);
        });
    });
}

/// Whether an Add can't start now: one runs, or the launcher's own folders are being cleaned or moved. A build or a game
/// of this launcher's does not stop it: it writes only the launcher's own copy
fn add_blocked(p: &Preferences<'_>) -> bool {
    p.get_mfg_busy() || p.get_cleaning() || p.get_relocating() || p.get_changing_folder()
}

/// The file the player picks, checked and copied as the launcher's copy
fn add(ui: &MainWindow, waiting: &Waiting) {
    let p = ui.global::<Preferences>();
    if mfg::folder().is_none() || add_blocked(&p) {
        return;
    }
    let language = ui.global::<Locale>().get_language();
    let Some(file) = rfd::FileDialog::new()
        .set_title(i18n::lookup(
            &language,
            "Your MFG Unlocker file (MFGUnlocker.dll)",
        ))
        .add_filter(mfg::FILE_NAME, &["dll"])
        .pick_file()
    else {
        return;
    };
    run(ui, waiting, file, None);
}

/// The player's answer about a file GitHub's release lists could not be asked of: added (as it was checked), or not
fn answer(ui: &MainWindow, waiting: &Waiting, yes: bool) {
    let p = ui.global::<Preferences>();
    let held = waiting.lock().unwrap_or_else(|e| e.into_inner()).take();
    p.set_mfg_confirm("".into());
    let Some((file, sha256)) = held else {
        return;
    };
    if yes && !add_blocked(&p) {
        run(ui, waiting, file, Some(sha256));
        return;
    }
    p.set_mfg_notes(super::model(vec![note(
        i18n::key(
            "Not added: it could not be checked with GitHub. The launcher's copy stays as it was.",
        ),
        String::new(),
        false,
    )]));
}

/// file added, with the copy's progress; unchecked_ok: the SHA-256 the player said yes to without GitHub's check
fn run(ui: &MainWindow, waiting: &Waiting, file: PathBuf, unchecked_ok: Option<String>) {
    let Some(folder) = mfg::folder() else {
        return;
    };
    let p = ui.global::<Preferences>();
    p.set_mfg_busy(true);
    p.set_mfg_percent(0);
    p.set_mfg_notes(super::model(Vec::new()));
    let language = ui.global::<Locale>().get_language().to_string();
    let (weak, waiting) = (ui.as_weak(), waiting.clone());
    std::thread::spawn(move || {
        let (said, question, worked) = {
            let _work = mfg::exclusive();
            add_one(&weak, &folder, &file, unchecked_ok.as_deref())
        };
        let question = question.map(|(sha256, why)| {
            eprintln!("MFG Unlocker: not checked with GitHub: {why}");
            *waiting.lock().unwrap_or_else(|e| e.into_inner()) = Some((file.clone(), sha256));
            format!(
                "{}\n\n{}",
                i18n::lookup(
                    &language,
                    "MFG Unlocker's releases on GitHub could not be checked just now, so this file is not confirmed as an official release. It passed the other checks. Windows loads it into the game at each Play. Add it anyway?",
                ),
                crate::home::display(&file)
            )
        });
        let found = in_place(&folder, &crate::dlss5::gpus());
        // (the copy in place, but Play would place nothing: the version played does not take Streamline)
        let opens = worked
            && mfg_streamline::opens(
                Why::Added,
                found.copy.is_some(),
                found.gpu,
                &found.selected,
                false,
            );
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let p = ui.global::<Preferences>();
            p.set_mfg_busy(false);
            p.set_mfg_notes(super::model(said));
            p.set_mfg_confirm(question.unwrap_or_default().into());
            show_row(&ui, found);
            // (once nothing is busy: Streamline's dialog for that version, over Versions)
            mfg_streamline::after_add(&ui, opens);
        });
    });
}

/// One file added: what happened, what GitHub's release lists said of it, (when they could not be asked) the file's
/// SHA-256 and why, for the question to the player, and whether the file is the launcher's copy now
fn add_one(
    weak: &slint::Weak<MainWindow>,
    folder: &Path,
    file: &Path,
    unchecked_ok: Option<&str>,
) -> (Vec<Dlss5Note>, Option<(String, String)>, bool) {
    // (the share copied, on the line once per whole percent)
    let mut shown = -1;
    let official = |sha256: &str| mfg::official(sha256, &mfg::fetch);
    let added = mfg::install(
        file,
        folder,
        mfg::product,
        official,
        unchecked_ok,
        |share| {
            let percent = (share * 100.0) as i32;
            if percent != shown {
                shown = percent;
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.global::<Preferences>().set_mfg_percent(percent);
                });
            }
        },
    );
    let worked = added.is_ok();
    let said = match added {
        Ok(added) if added.how == How::Copied => {
            let mut said = vec![note(
                i18n::key(
                    "Added. The game uses it from its next start, in a version with Frame Generation through NVIDIA Streamline on.",
                ),
                String::new(),
                false,
            )];
            match added.official {
                Some(Official::Release(tag)) => said.push(note(
                    i18n::key("Checked with GitHub: it is the official MFG Unlocker release {0}."),
                    tag,
                    false,
                )),
                Some(Official::Unchecked(why)) => {
                    eprintln!(
                        "MFG Unlocker: added without GitHub's check, as the player chose: {why}"
                    );
                    said.push(note(
                        i18n::key(
                            "It could not be checked with MFG Unlocker's releases on GitHub, so it was added on its other checks.",
                        ),
                        String::new(),
                        true,
                    ));
                }
                Some(Official::NotListed) | None => {}
            }
            said
        }
        Ok(_) => vec![note(
            i18n::key("This file is already in place."),
            String::new(),
            false,
        )],
        Err(Failure::Unchecked(file)) => return (Vec::new(), Some((file.sha256, file.why)), false),
        Err(Failure::Refused(why)) => vec![note(why.key(), why.value(), true)],
        Err(Failure::Failed(error)) => {
            eprintln!(
                "Could not copy the MFG Unlocker file {}: {error}",
                crate::home::display(file)
            );
            vec![note(
                i18n::key("The file could not be copied: {0}"),
                error.to_string(),
                true,
            )]
        }
    };
    (said, None, worked)
}

/// The copies Play placed taken away from every version's game folder, then the launcher's copy, only once they all went
fn remove(ui: &MainWindow) {
    let p = ui.global::<Preferences>();
    let Some(folder) = mfg::folder() else {
        return;
    };
    if p.get_mfg_busy() || crate::busy(ui) {
        return;
    }
    p.set_mfg_busy(true);
    // (no copy's progress to show)
    p.set_mfg_percent(-1);
    p.set_mfg_notes(super::model(Vec::new()));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let said = {
            let _work = mfg::exclusive();
            if let Err(error) = crate::players::ensure_idle() {
                eprintln!("MFG Unlocker: {error:#}");
                close_longshot_first()
            } else {
                remove_all(&folder)
            }
        };
        let found = in_place(&folder, &crate::dlss5::gpus());
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let p = ui.global::<Preferences>();
            p.set_mfg_busy(false);
            p.set_mfg_notes(super::model(vec![said]));
            show_row(&ui, found);
        });
    });
}

fn remove_all(folder: &Path) -> Dlss5Note {
    let failed = |what: String| note(i18n::key("The file could not be removed: {0}"), what, true);
    let games = match games() {
        Ok(games) => games,
        Err(error) => {
            eprintln!("MFG Unlocker: the game folders could not be listed: {error:#}");
            return failed(format!("{error:#}"));
        }
    };
    let left = mfg::take_away_from(&games);
    if let Some((game, error)) = left.first() {
        for (game, error) in &left {
            eprintln!(
                "Could not take MFG Unlocker away from {}: {error}",
                crate::home::display(game)
            );
        }
        // (the launcher's copy stays, and Remove with it, until every placed one is gone)
        return failed(format!(
            "{}: {error}",
            crate::home::display(&game.join(mfg::PROXY))
        ));
    }
    match mfg::remove(folder) {
        Ok(_) => {
            // (a later start may open Streamline's dialog by itself again, once a copy is added again)
            if let Err(error) =
                crate::home::resolve().and_then(|home| mfg_streamline::forget(&home))
            {
                eprintln!("MFG Unlocker: {error:#}");
            }
            note(
                i18n::key("Removed. The file you added it from is not touched."),
                String::new(),
                false,
            )
        }
        Err(Failure::Refused(why)) => note(why.key(), why.value(), true),
        Err(Failure::Unchecked(_)) => failed(String::new()),
        Err(Failure::Failed(error)) => {
            eprintln!("Could not remove the MFG Unlocker file: {error}");
            failed(error.to_string())
        }
    }
}
