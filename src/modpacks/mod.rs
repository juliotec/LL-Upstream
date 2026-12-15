//! Mod packs are sub-profiles. The builder owns their contents and all install
//! decisions. This page only remembers the selection and presents its plans.
mod scope;
mod view;
use crate::{Game, MainWindow, Packs, Page, game, home, mods, players};
use anyhow::{Context, Result, ensure};
pub(crate) use scope::*;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use view::{field, names};

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

#[derive(Default, Clone)]
struct Plan {
    document: Value,
    from: String,
    source: String,
    pack: String,
    copy: bool,
    kept: BTreeSet<String>,
    copy_only: bool,
    backup: bool,
}
impl Plan {
    fn sources(&self) -> BTreeSet<(&str, &str)> {
        view::items(&self.document["mods"])
            .iter()
            .filter(|m| names(&self.document["missing"]).contains(&field(m, "id")))
            .filter_map(|m| Some((m["repo"].as_str()?, m["key"].as_str()?)))
            .collect()
    }
    fn validate_sources(&self) -> Result<()> {
        let mut keys = BTreeMap::new();
        for (url, key) in self.sources() {
            ensure!(
                keys.insert(url, key).is_none(),
                "The pack lists conflicting keys for {url}."
            );
        }
        Ok(())
    }

    /// A single match may already be this release or newer. In that case
    /// the builder planned a separate installation, not an update.
    fn choose_target(&mut self) {
        if self.copy || !self.pack.is_empty() {
            return;
        }
        let matches = names(&self.document["existing"]);
        if let [name] = matches.as_slice() {
            if self.document["update"] == false {
                self.copy_only = true;
                self.copy = true;
            } else {
                self.pack = (*name).to_owned();
            }
        } else if !matches.is_empty() {
            self.copy = true;
        }
    }

    fn arguments(&self, preview: bool) -> Vec<String> {
        let verb = if preview {
            "plan"
        } else if self.pack.is_empty() {
            "install"
        } else {
            "update"
        };
        let mut words = vec![verb.into(), self.from.clone()];
        if !self.source.is_empty() && self.source != "file" {
            words.extend(["--source".into(), self.source.clone()]);
        }
        if self.copy {
            words.push("--copy".into());
        }
        if !self.pack.is_empty() {
            words.extend(["--pack".into(), self.pack.clone()]);
        }
        for id in &self.kept {
            words.extend(["--keep".into(), id.to_owned()]);
        }
        if !preview || self.document["sha256"].is_string() {
            words.extend(["--sha256".into(), field(&self.document, "sha256").into()]);
        }
        words
    }
}
#[derive(Default)]
struct Pending {
    profile: PathBuf,
    plan: Plan,
    grants: Vec<mods::trust::Grant>,
    pictures: Vec<String>,
    saves: usize,
}

struct FitAnswers {
    pack: PathBuf,
    reasons: BTreeMap<String, game::packs::FitAnswer>,
}

impl FitAnswers {
    fn changed(&self) -> bool {
        self.reasons
            .values()
            .filter_map(|a| a.builder.as_ref())
            .any(|builder| !builder.current(None))
    }
}

// All decisions are made on the UI thread. Reviews never survive a profile switch.
thread_local! {
    static PENDING:RefCell<Pending>=RefCell::default();
    static REASONS:RefCell<Option<FitAnswers>>=const { RefCell::new(None) };
    static FIT_REQUEST:std::cell::Cell<u64>=const { std::cell::Cell::new(0) };
}
pub(crate) fn builders_changed() -> bool {
    REASONS.with_borrow(|answers| answers.as_ref().is_some_and(FitAnswers::changed))
}

pub(crate) fn reason(scope: &Path, id: &str, tag: &str, folder: Option<&Path>) -> String {
    if split(scope).is_none() {
        return String::new();
    }
    REASONS.with_borrow(|answers| {
        answers
            .as_ref()
            .filter(|answers| answers.pack == scope)
            .and_then(|answers| answers.reasons.get(id))
            .filter(|answer| {
                answer.tag == tag
                    && match &answer.builder {
                        Some(builder) => builder.current(folder),
                        None => !answer.reason.is_empty(),
                    }
            })
            .map(|answer| answer.reason.clone())
            .unwrap_or_else(|| crate::i18n::now("Checking…"))
    })
}

pub(crate) fn remember_version(pack: &Path, id: &str, tag: &str, folder: &Path) -> Result<()> {
    edit_record(pack, |record| {
        // The builder can change before the watcher ticks or while waiting
        // for the pack's edit lock.
        let why = reason(pack, id, tag, Some(folder));
        ensure!(why.is_empty(), "{why}");
        record.insert("version".into(), id.into());
        Ok(())
    })
}

fn message(ui: &MainWindow, text: &str, failed: bool) {
    let p = ui.global::<Packs>();
    p.set_failed(failed);
    p.set_message(text.into());
    if failed && ui.get_page() != Page::ModPacks {
        ui.set_notice(text.into());
    }
}

fn worker<T: Send + 'static>(
    ui: &MainWindow,
    root: &Path,
    work: impl FnOnce(&Path, &Path) -> Result<T> + Send + 'static,
    done: impl FnOnce(&MainWindow, &Path, T) -> Result<()> + Send + 'static,
) -> Result<()> {
    let profile = players::current_dir(root)?;
    let root = root.to_owned();
    let weak = ui.as_weak();
    ui.global::<Packs>().set_busy(true);
    std::thread::spawn(move || {
        let result = work(&root, &profile);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.global::<Packs>().set_busy(false);
            if players::current_dir(&root).ok().as_ref() != Some(&profile) {
                return;
            }
            if let Err(e) = result.and_then(|r| done(&ui, &root, r)) {
                message(&ui, &format!("{e:#}"), true);
            }
        });
    });
    Ok(())
}

fn load(ui: &MainWindow, root: &Path, online: bool, refresh: bool) -> Result<()> {
    let profile = players::current_dir(root)?;
    let p = ui.global::<Packs>();
    let mut args = vec![if online { "search" } else { "list" }.to_owned()];
    if online {
        if !p.get_query().trim().is_empty() {
            ensure!(
                !p.get_query().starts_with('-'),
                "The search cannot start with a dash."
            );
            args.push(p.get_query().to_string());
        }
        if !p.get_tag().trim().is_empty() {
            args.extend(["--tag".into(), p.get_tag().to_string()]);
        }
    }
    if refresh {
        args.push("--refresh".into());
    }
    p.set_loading(true);
    let request = p.get_request().wrapping_add(1);
    p.set_request(request);
    let weak = ui.as_weak();
    let root = root.to_owned();
    std::thread::spawn(move || {
        let result = game::packs::command(&root, &profile, &args)
            .and_then(|doc| view::listings(&root, &doc, online));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if online && refresh {
                // (the search read the mods' repositories again too)
                mods::sources_read(&ui);
            }
            let p = ui.global::<Packs>();
            if request != p.get_request() {
                return;
            }
            p.set_loading(false);
            if players::current_dir(&root).ok().as_ref() != Some(&profile) {
                return;
            }
            match result {
                Err(e) => {
                    if ui.get_page() == Page::ModPacks {
                        message(&ui, &format!("{e:#}"), true);
                    }
                }
                Ok(rows) => {
                    if online {
                        view::cache_media(&rows);
                    }
                    let rows = rows.into_iter().map(view::row).collect::<Vec<_>>();
                    if !online {
                        let selected = playing(&root)
                            .ok()
                            .and_then(|dir| split(&dir).map(|(_, s)| s.to_owned()))
                            .unwrap_or_default();
                        p.set_playing_index(
                            rows.iter()
                                .position(|r| r.folder == selected)
                                .map_or(0, |n| n as i32 + 1),
                        );
                    }
                    if p.get_discover() == online {
                        let at = rows
                            .iter()
                            .position(|r| {
                                !r.folder.is_empty() && r.folder == p.get_selected_folder()
                            })
                            .unwrap_or(0);
                        p.set_index(if rows.is_empty() { -1 } else { at as i32 });
                    }
                    if online {
                        p.set_results(model(rows));
                        view::preview_media(&ui);
                    } else {
                        p.set_installed(model(rows));
                    }
                }
            }
        });
    });
    Ok(())
}

pub(crate) fn releases(ui: &MainWindow, root: &Path) {
    let p = ui.global::<Packs>();
    let request = p.get_generation().wrapping_add(1);
    p.set_generation(request);
    p.set_releases(Default::default());
    if ui.get_page() != Page::Home || p.get_playing().is_empty() {
        return;
    }
    let Ok(dir) = playing(root) else {
        return;
    };
    let weak = ui.as_weak();
    let root = root.to_owned();
    std::thread::spawn(move || {
        let Ok(rows) = game::packs::available(&root, &dir) else {
            return;
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let p = ui.global::<Packs>();
            if p.get_generation() == request && playing(&root).as_ref().ok() == Some(&dir) {
                p.set_releases(model(
                    rows.into_iter()
                        .map(|(tag, reason, installable)| crate::PackRelease {
                            tag: tag.into(),
                            reason: reason.into(),
                            installable,
                        })
                        .collect(),
                ));
            }
        });
    });
}

fn apply_fits(ui: &MainWindow, root: &Path, request: u64, answers: FitAnswers) {
    if FIT_REQUEST.get() != request || playing(root).ok().as_ref() != Some(&answers.pack) {
        return;
    }
    // The builder may have been replaced after the worker finished,
    // while its answer was waiting for the event loop.
    if answers.changed() {
        refresh(ui, root);
        return;
    }
    let pack = answers.pack.clone();
    REASONS.replace(Some(answers));
    let rows = ui.global::<Game>().get_version_rows();
    for (index, mut row) in rows.iter().enumerate() {
        row.pack_reason = reason(&pack, &row.id, &row.tag, None).into();
        rows.set_row_data(index, row);
    }
}

pub(crate) fn refresh(ui: &MainWindow, root: &Path) {
    let p = ui.global::<Packs>();
    let Ok(profile) = players::current_dir(root) else {
        return;
    };
    if PENDING.with_borrow(|s| s.profile != profile) {
        clear(ui);
        p.set_prepare("".into());
        p.set_installed(Default::default());
        p.set_results(Default::default());
        p.set_selected_folder("".into());
        p.set_discover(false);
        PENDING.with_borrow_mut(|s| s.profile = profile.clone());
    }
    let scope = playing(root);
    REASONS.take();
    let request = FIT_REQUEST.get().wrapping_add(1);
    FIT_REQUEST.set(request);
    let pack = scope.as_ref().ok().filter(|d| split(d).is_some());
    let name = pack
        .and_then(|d| record(d).ok())
        .map(|meta| field(&meta, "name").to_owned())
        .unwrap_or_else(|| {
            if scope.is_err() || pack.is_some() {
                crate::i18n::now("Missing pack")
            } else {
                String::new()
            }
        });
    p.set_playing(name.into());
    let rows = ui.global::<Game>().get_version_rows();
    for (index, mut row) in rows.iter().enumerate() {
        let why = scope.as_ref().map_or_else(
            |_| crate::i18n::now("Missing pack"),
            |dir| reason(dir, &row.id, &row.tag, None),
        );
        if row.pack_reason != why.as_str() {
            row.pack_reason = why.into();
            rows.set_row_data(index, row);
        }
    }
    releases(ui, root);
    if ui.get_page() == Page::Home
        && !p.get_prepare().is_empty()
        && pack
            .and_then(|d| split(d))
            .is_none_or(|(_, name)| name != p.get_prepare().as_str())
    {
        p.set_prepare("".into());
    }
    if !matches!(ui.get_page(), Page::Home | Page::ModPacks | Page::Versions) {
        return;
    }
    if let Some(pack) = pack {
        let pack = pack.clone();
        let weak = ui.as_weak();
        let root = root.to_owned();
        std::thread::spawn(move || {
            let result = game::packs::reasons(&root, &pack);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if let Ok(reasons) = result {
                    apply_fits(&ui, &root, request, FitAnswers { pack, reasons });
                }
            });
        });
    }
    if ui.get_page() == Page::ModPacks || profile.join("modpacks").is_dir() {
        let _ = load(
            ui,
            root,
            p.get_discover() && ui.get_page() == Page::ModPacks,
            false,
        );
    }
}
fn clear(ui: &MainWindow) {
    let p = ui.global::<Packs>();
    p.set_mode("".into());
    p.set_review("".into());
    p.set_details("".into());
    p.set_choices(Default::default());
    p.set_option(false);
    p.set_backup(false);
    p.set_offer_backup(false);
    p.set_existing(false);
    p.set_icon_file("".into());
    p.set_readme_file("".into());
    p.set_name("".into());
    p.set_picture_count(0);
    PENDING.with_borrow_mut(|pending| {
        *pending = Pending {
            profile: pending.profile.clone(),
            ..Default::default()
        }
    });
}
pub(crate) fn back(ui: &MainWindow) -> bool {
    if ui.global::<Packs>().get_mode().is_empty() {
        return false;
    }
    clear(ui);
    true
}

pub(crate) fn offer_prepare(ui: &MainWindow, scope: &Path) {
    if let Some((_, name)) = split(scope) {
        ui.global::<Packs>().set_prepare(name.into());
    }
}

fn preview(ui: &MainWindow, root: &Path, mut plan: Plan) -> Result<()> {
    ensure!(
        !plan.from.is_empty() && !plan.from.starts_with('-'),
        "Choose a mod pack."
    );
    worker(
        ui,
        root,
        move |root, profile| {
            plan.document = match game::packs::command(root, profile, &plan.arguments(true)) {
                Err(e)
                    if plan.pack.is_empty() && !plan.copy && e.to_string().contains("--copy") =>
                {
                    plan.copy = true;
                    game::packs::command(root, profile, &plan.arguments(true))?
                }
                result => result?,
            };
            ensure!(
                field(&plan.document, "sha256").len() == 64,
                "The builder gave no pack hash."
            );
            plan.choose_target();
            plan.validate_sources()?;
            Ok(plan)
        },
        |ui, _, plan| {
            show_review(ui, plan);
            Ok(())
        },
    )
}

fn show_review(ui: &MainWindow, plan: Plan) {
    clear(ui);
    view::review(ui, &plan);
    let p = ui.global::<Packs>();
    p.set_backup(p.get_offer_backup() && plan.backup);
    PENDING.with_borrow_mut(|p| p.plan = plan);
}

fn prepare(
    ui: &MainWindow,
    root: &Path,
    name: String,
    approved: Option<Vec<mods::trust::Grant>>,
) -> Result<()> {
    worker(
        ui,
        root,
        move |root, profile| {
            let dir = folder(profile, &name)?;
            let grants = game::packs::grants(root, &dir, approved.as_deref())?;
            Ok((dir, grants))
        },
        |ui, root, (dir, grants)| {
            clear(ui);
            let p = ui.global::<Packs>();
            if !grants.is_empty() {
                const TRUST: &str = "trust";
                p.set_mode(TRUST.into());
                p.set_title(crate::i18n::now("Review permissions").into());
                p.set_review(mods::trust::descriptions(&grants).into());
                PENDING.with_borrow_mut(|s| {
                    s.plan.pack = split(&dir).unwrap().1.to_owned();
                    s.grants = grants;
                });
            } else {
                p.set_prepare("".into());
                p.set_preparing(true);
                let weak = ui.as_weak();
                let root = root.to_owned();
                std::thread::spawn(move || {
                    let result = game::packs::prepare(&root, &dir);
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.global::<Packs>().set_preparing(false);
                        if players::current_dir(&root).ok().as_deref()
                            != split(&dir).map(|(p, _)| p)
                        {
                            return;
                        }
                        match result {
                            Ok(()) => message(&ui, &crate::i18n::now("Pack prepared."), false),
                            Err(e) => message(&ui, &format!("{e:#}"), true),
                        }
                        refresh(&ui, &root);
                    });
                });
            }
            Ok(())
        },
    )
}

fn pack_path(path: &Path) -> Result<&str> {
    path.to_str().context("Choose a Unicode path.")
}

fn submit(ui: &MainWindow, root: &Path) -> Result<()> {
    let p = ui.global::<Packs>();
    let mode = p.get_mode().to_string();
    let mut words = vec![mode.clone()];
    let mut sources = vec![];
    let confirmed_saves = PENDING.with_borrow(|s| s.saves);
    let mut target = PENDING.with_borrow(|s| s.plan.pack.clone());
    match mode.as_str() {
        "new" | "duplicate" => {
            if mode == "duplicate" {
                words.push(target.clone());
            }
            words.extend(["--name".into(), p.get_name().to_string()]);
            if p.get_option() {
                words.push(
                    if mode == "new" {
                        "--from-profile"
                    } else {
                        "--with-saves"
                    }
                    .into(),
                );
            }
            if !p.get_icon_file().is_empty() {
                words.extend(["--icon".into(), p.get_icon_file().to_string()]);
            }
        }
        "trust" => {
            let (folder, grants) = PENDING.with_borrow(|s| (s.plan.pack.clone(), s.grants.clone()));
            return prepare(ui, root, folder, Some(grants));
        }
        "reset" | "remove" => {
            words.push(target.clone());
            if mode == "remove" {
                words.push("--yes".into());
            }
        }
        "plan" | "update" => {
            let mut plan = PENDING.with_borrow(|s| s.plan.clone());
            target = plan.pack.clone();
            let mut kept = BTreeSet::new();
            for choice in p.get_choices().iter().filter(|choice| choice.checked) {
                ensure!(
                    !choice.id.starts_with('#'),
                    crate::i18n::now("Choose Review update to update this copy.")
                );
                if let Some((url, key)) = plan
                    .sources()
                    .iter()
                    .find(|(url, _)| *url == choice.id.as_str())
                {
                    ensure!(url.starts_with("https://"), "Use an HTTPS source.");
                    sources.push((url.to_string(), key.to_string()));
                } else {
                    kept.insert(choice.id.to_string());
                }
            }
            // Adding a source can make more mods available. A local override can
            // also change dependencies. Show the resulting list before writing.
            if kept != plan.kept || !sources.is_empty() {
                plan.kept = kept;
                plan.backup = p.get_offer_backup() && p.get_backup();
                if sources.is_empty() {
                    return preview(ui, root, plan);
                }
                return worker(
                    ui,
                    root,
                    move |root, profile| {
                        for (url, key) in sources {
                            game::packs::add_source(root, profile, &url, &key)?;
                        }
                        Ok(plan)
                    },
                    preview,
                );
            }
            words = plan.arguments(false);
        }
        "export" => {
            let file = format!(
                "{}_{}.lsmodpack",
                p.get_pack_id().replace('/', "."),
                p.get_version()
            );
            ensure!(
                file.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "Choose a valid pack ID and version."
            );
            let Some(out) = rfd::FileDialog::new()
                .add_filter("Longshot", &["lsmodpack"])
                .set_file_name(file)
                .save_file()
            else {
                return Ok(());
            };
            words.push(target.clone());
            for (key, value) in [
                ("--out", pack_path(&out)?.to_owned()),
                ("--id", p.get_pack_id().to_string()),
                ("--name", p.get_name().to_string()),
                ("--version", p.get_version().to_string()),
                ("--summary", p.get_summary().to_string()),
                ("--description", p.get_description().to_string()),
                ("--longshot", p.get_range().to_string()),
            ] {
                words.extend([key.into(), value]);
            }
            if !p.get_icon_file().is_empty() {
                words.extend(["--icon".into(), p.get_icon_file().to_string()]);
            }
            if !p.get_readme_file().is_empty() {
                words.extend(["--long-description".into(), p.get_readme_file().to_string()]);
            }
            for file in PENDING.with_borrow(|s| s.pictures.clone()) {
                words.extend(["--screenshot".into(), file]);
            }
            if p.get_option() {
                words.push("--presets".into());
            }
        }
        _ => anyhow::bail!("Choose a pack action."),
    }
    let backup = if p.get_offer_backup() && p.get_backup() {
        let Some(file) = rfd::FileDialog::new()
            .add_filter("ZIP", &["zip"])
            .set_file_name("Longshot saves.zip")
            .save_file()
        else {
            return Ok(());
        };
        Some(file)
    } else {
        None
    };
    worker(
        ui,
        root,
        move |root, profile| {
            let mut removed = None;
            if !target.is_empty() {
                let dir = folder(profile, &target)?;
                if mode == "remove" {
                    ensure!(
                        players::count_slots(&dir)? == confirmed_saves,
                        crate::i18n::now(
                            "The save count changed. Refresh the pack before deleting it."
                        )
                    );
                    removed = Some(record(&dir)?);
                }
                players::ensure_paths_idle(&[&dir])?;
                if let Some(file) = backup {
                    ensure!(
                        !file.starts_with(&dir),
                        crate::i18n::now("Choose a folder outside this pack.")
                    );
                    players::export_saves(&dir, &file)?;
                }
            }
            let result = game::packs::command(root, profile, &words)?;
            let mut status = match mode.as_str() {
                "remove" => {
                    if home::settings(root)?["modpack"][profile
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()]
                        == target
                    {
                        select(root, profile, "")?;
                    }
                    if let Some(old) = removed {
                        game::packs::release_build(root, &old);
                    }
                    crate::i18n::now("Pack removed.")
                }
                "export" => {
                    crate::i18n::now("Exported {0}.").replace("{0}", field(&result, "file"))
                }
                _ => crate::i18n::now("{0} is installed.").replace("{0}", field(&result, "name")),
            };
            let installed = field(&result, "folder");
            if matches!(
                mode.as_str(),
                "plan" | "update" | "new" | "duplicate" | "reset"
            ) && !installed.is_empty()
            {
                let dir = folder(profile, installed)?;
                if let Err(e) = game::packs::select_version(root, &dir) {
                    status.push_str(&format!(" {e}"));
                }
                let missing = names(&result["missing"]);
                if !missing.is_empty() {
                    status.push(' ');
                    status.push_str(
                        &crate::i18n::now("Incomplete pack. Missing {0}")
                            .replace("{0}", &missing.join(", ")),
                    );
                }
            }
            Ok((installed.to_owned(), status))
        },
        |ui, root, (folder, status)| {
            clear(ui);
            let p = ui.global::<Packs>();
            p.set_discover(false);
            p.set_selected_folder(folder.clone().into());
            p.set_prepare(folder.into());
            message(ui, &status, false);
            refresh(ui, root);
            Ok(())
        },
    )
}

fn action(ui: &MainWindow, root: &Path, op: &str, arg: &str) -> Result<()> {
    let p = ui.global::<Packs>();
    if p.get_busy() || p.get_preparing() {
        return Ok(());
    }
    let profile = players::current_dir(root)?;
    ensure!(
        PENDING.with_borrow(|s| s.profile == profile),
        "The profile changed. Reopen Mod packs."
    );
    let rows = if p.get_discover() {
        p.get_results()
    } else {
        p.get_installed()
    };
    let row = rows.row_data(p.get_index() as usize).unwrap_or_default();
    message(ui, "", false);
    match op {
        "details" => {
            clear(ui);
            p.set_index(arg.parse()?);
            if p.get_discover() {
                view::preview_media(ui);
            }
            if !p.get_discover()
                && let Some(row) = rows.row_data(p.get_index() as usize)
            {
                p.set_selected_folder(row.folder);
            }
        }
        "list" | "search" | "refresh" => {
            clear(ui);
            let online = op == "search" || op == "refresh" && p.get_discover();
            p.set_discover(online);
            p.set_index(-1);
            load(ui, root, online, op != "list")?;
        }
        "select" | "play" => {
            select(root, &profile, arg)?;
            p.set_discover(false);
            ui.invoke_navigate(Page::Home);
            if op == "play" {
                ui.global::<Game>().invoke_play();
            }
        }
        "mods" | "saves" => {
            folder(&profile, arg)?;
            p.set_selected_folder(arg.into());
            p.set_discover(false);
            p.set_open_editor(arg.into());
            ui.invoke_navigate(if op == "mods" {
                Page::Mods
            } else {
                Page::Saves
            });
        }
        "prepare" => {
            ui.invoke_navigate(Page::ModPacks);
            prepare(ui, root, arg.into(), None)?;
        }
        "folder" => open::that_detached(folder(&profile, arg)?)?,
        "link" => {
            ensure!(
                arg.starts_with("https://longshot-mods.magicbean.dev/mods/"),
                "Invalid link."
            );
            open::that_detached(arg)?;
        }
        "toggle" => {
            let list = p.get_choices();
            let index = arg.parse()?;
            if let Some(mut choice) = list.row_data(index) {
                choice.checked = !choice.checked;
                list.set_row_data(index, choice);
            }
        }
        "file" => {
            let Some(file) = rfd::FileDialog::new()
                .add_filter("Longshot", &["lsmodpack"])
                .pick_file()
            else {
                return Ok(());
            };
            open(ui, root, &file)?;
        }
        "icon" => {
            if let Some(file) = rfd::FileDialog::new()
                .add_filter("PNG", &["png"])
                .pick_file()
            {
                p.set_icon_file(pack_path(&file)?.into());
            }
        }
        "readme" => {
            if let Some(file) = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "markdown"])
                .pick_file()
            {
                ensure!(
                    file.metadata()?.len() <= 64 * 1024,
                    "Choose a Markdown file up to 64 KiB."
                );
                p.set_readme_file(pack_path(&file)?.into());
            }
        }
        "clear-media" => {
            p.set_readme_file("".into());
            p.set_icon_file("".into());
            p.set_picture_count(0);
            PENDING.with_borrow_mut(|s| s.pictures.clear());
        }
        "pictures" => {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("Pictures", &["png", "jpg", "jpeg"])
                .pick_files()
            {
                ensure!(files.len() <= 8, "Choose up to eight screenshots.");
                let paths = files
                    .iter()
                    .map(|path| pack_path(path).map(str::to_owned))
                    .collect::<Result<Vec<_>>>()?;
                p.set_picture_count(paths.len() as i32);
                PENDING.with_borrow_mut(|s| s.pictures = paths);
            }
        }
        "plan" | "update" => preview(
            ui,
            root,
            Plan {
                from: row.id.to_string(),
                source: row.source.to_string(),
                pack: row.folder.to_string(),
                ..Default::default()
            },
        )?,
        "alternate" => {
            let mut plan = PENDING.with_borrow(|s| s.plan.clone());
            plan.copy = !plan.pack.is_empty();
            plan.pack.clear();
            plan.kept.clear();
            plan.backup = false;
            if !plan.copy {
                let options = names(&plan.document["existing"]);
                if let [one] = options.as_slice() {
                    plan.pack = (*one).to_owned();
                } else {
                    let chosen: Vec<_> = p
                        .get_choices()
                        .iter()
                        .filter(|c| c.checked && c.id.starts_with('#'))
                        .collect();
                    ensure!(
                        chosen.len() == 1,
                        crate::i18n::now("Select one installed copy to update.")
                    );
                    plan.pack = chosen[0].id[1..].to_owned();
                }
            }
            preview(ui, root, plan)?;
        }
        "confirm" => submit(ui, root)?,
        "cancel" => clear(ui),
        "new" | "duplicate" | "export" | "reset" | "remove" => {
            clear(ui);
            p.set_mode(op.into());
            if op != "new" {
                folder(&profile, &row.folder)?;
                PENDING.with_borrow_mut(|s| s.plan.pack = row.folder.to_string());
            }
            p.set_title(
                match op {
                    "new" => crate::i18n::now("New mod pack"),
                    "duplicate" => {
                        p.set_name(format!("{} 2", row.name).into());
                        crate::i18n::now("Duplicate")
                    }
                    "export" => {
                        p.set_name(row.name);
                        p.set_pack_id(row.id);
                        p.set_summary(row.summary);
                        p.set_description(row.description);
                        p.set_version(if row.version.is_empty() {
                            "1.0.0".into()
                        } else {
                            row.version
                        });
                        p.set_range(if row.longshot.is_empty() {
                            ">= 0.0.0".into()
                        } else {
                            row.longshot
                        });
                        crate::i18n::now("Export")
                    }
                    "reset" => {
                        p.set_details(
                            crate::i18n::now(
                                "Restore original mods and presets for {0}? Saves will be kept.",
                            )
                            .replace("{0}", &row.name)
                            .into(),
                        );
                        crate::i18n::now("Reset to pack")
                    }
                    _ => {
                        PENDING.with_borrow_mut(|s| s.saves = row.saves as usize);
                        p.set_offer_backup(
                            row.saves > 0
                                || players::has_pack_state(&folder(&profile, &row.folder)?)?,
                        );
                        p.set_details(
                            crate::i18n::now(
                                "Delete {0} and all its saves? This cannot be undone.\nSaves · {1}",
                            )
                            .replace("{1}", &row.saves.to_string())
                            .replace("{0}", &row.name)
                            .into(),
                        );
                        crate::i18n::now("Delete")
                    }
                }
                .into(),
            );
        }
        _ => anyhow::bail!("Unknown pack action."),
    }
    Ok(())
}

pub(crate) fn is_content(path: &Path) -> bool {
    let value = path.as_os_str().to_string_lossy();
    value.starts_with("longshot://modpack/")
        || value.starts_with("longshot://mod/")
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lsmodpack"))
}

pub(crate) fn queued(pending: &RefCell<Option<PathBuf>>) -> bool {
    pending.borrow().as_deref().is_some_and(is_content)
}

fn target(value: &str) -> Result<String> {
    if let Some(id) = value
        .strip_prefix("longshot://modpack/")
        .or_else(|| value.strip_prefix("longshot://mod/"))
    {
        // Same two components as the builder's manifest IDs. Never URL-decode
        // separators, query arguments or a second command from the supplied link.
        let valid = |part: &str| {
            (1..=64).contains(&part.len())
                && part.split(['.', '-', '_']).all(|word| {
                    !word.is_empty()
                        && word
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                })
        };
        ensure!(
            id.split_once('/')
                .is_some_and(|(owner, name)| owner != "system" && valid(owner) && valid(name)),
            "Invalid mod or pack link."
        );
        Ok(id.to_owned())
    } else {
        let local;
        let path = if value.starts_with("file://") {
            let url = url::Url::parse(value)?;
            ensure!(url.host_str().is_none(), "Choose a local pack file.");
            local = url
                .to_file_path()
                .map_err(|_| anyhow::anyhow!("Invalid file URL."))?;
            local.as_path()
        } else {
            Path::new(value)
        };
        ensure!(
            path.is_absolute()
                && players::is_file(path)
                && value.to_ascii_lowercase().ends_with(".lsmodpack"),
            "Choose a .lsmodpack file."
        );
        Ok(path.to_str().context("Choose a Unicode path.")?.to_owned())
    }
}

pub(crate) fn open(ui: &MainWindow, root: &Path, path: &Path) -> Result<()> {
    let value = pack_path(path)?;
    let from = target(value)?;
    ensure!(
        !crate::busy(ui) && !ui.get_modal_open() && !ui.global::<Packs>().get_preparing(),
        "Finish the current action before opening a mod or pack."
    );
    if value.starts_with("longshot://mod/") {
        // An incoming link must never inherit a pack's temporary editor.
        ui.global::<Packs>().set_open_editor("".into());
        ui.invoke_navigate(Page::Mods);
        ensure!(
            ui.get_page() == Page::Mods && editing(root)? == players::current_dir(root)?,
            "Open the player's Mods page first."
        );
        let mods = ui.global::<crate::Mods>();
        mods.set_entry(from.into());
        mods.invoke_action("open-mod".into());
        return Ok(());
    }
    ui.invoke_navigate(Page::ModPacks);
    preview(
        ui,
        root,
        Plan {
            from,
            source: if value.starts_with("longshot://modpack/") {
                mods::LONGSHOT_MODS.into()
            } else {
                String::new()
            },
            ..Default::default()
        },
    )
}

pub(crate) fn bind(ui: &MainWindow, root: &Path) {
    let weak = ui.as_weak();
    let home = root.to_owned();
    ui.global::<Packs>().on_action(move |op, arg| {
        if let Some(ui) = weak.upgrade()
            && let Err(e) = action(&ui, &home, &op, &arg)
        {
            message(&ui, &format!("{e:#}"), true);
        }
    });
    refresh(ui, root);
}

#[cfg(test)]
mod tests;
