//! The page's actions: each asks the builder, and each change is shown first when it needs the player's yes (an add, an
//! install, an update, a removal, a code warning).
use super::{
    CatalogSource, Dependency, Part, Reach, Review, Screen, Section,
    builder::{args, field, name, names, sourced, word},
    mod_import_stage, pick,
    view::{has_code, shown_name},
};
use crate::{
    game::{self, PageBuilder},
    players,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Longshot's own repository, built in: the newest signed index MagicBeanAdmin/Release publishes (LongshotMods'
/// `index-<N>` releases), at a fixed address on the release mirror. It is always in the list: the launcher adds it
/// when it is missing and offers no way to remove it.
pub(crate) const LONGSHOT_MODS: &str =
    "https://releases.magicbean.dev/MagicBeanDev/LongshotMods/longshot-repo.json";
/// Where it was before, same key: a stored source on one of these is Longshot's own too, and is moved to
/// [`LONGSHOT_MODS`] (the builder does it itself from Longshot's FORMER list; an older builder leaves it to us).
pub(super) const LONGSHOT_MODS_FORMER: &[&str] =
    &["https://git.magicbean.dev/MagicBeanDev/LongshotMods/raw/branch/main/longshot-repo.json"];
const LONGSHOT_MODS_KEY: &str = "/2K8LBF+S7sVughrFqXczP4V4mjrL0HWrbEm++dKliU=";

/// Whether a repository address is Longshot's own, at its address now or a former one.
pub(super) fn is_longshot_mods(url: &str) -> bool {
    url == LONGSHOT_MODS || LONGSHOT_MODS_FORMER.contains(&url)
}

/// The builder commands that put Longshot's own repository in the `source list` `sources` at its address now, in the
/// order they run (the first failure stops the rest): its add with the built-in key when it is missing; then, if it was
/// stored at a former address, the list reordered so it takes that place (the order decides a clash between
/// repositories), and each former address removed. A list that has both drops the former ones. So a failed add leaves
/// the list as it was, the former address still there.
fn longshot_mods_commands(sources: &[Value]) -> Vec<Vec<OsString>> {
    let urls: Vec<&str> = sources.iter().map(|source| field(source, "url")).collect();
    let former: Vec<&str> = urls
        .iter()
        .copied()
        .filter(|url| LONGSHOT_MODS_FORMER.contains(url))
        .collect();
    let mut commands = Vec::new();
    if !urls.contains(&LONGSHOT_MODS) {
        commands.push(args(&[
            "source",
            "add",
            LONGSHOT_MODS,
            "--yes",
            "--accept-key",
            LONGSHOT_MODS_KEY,
        ]));
    }
    if !former.is_empty() {
        // (at the first place either address holds, the former ones after the rest: on a later try too, whether the
        // reorder or the removal failed before, it never drops below a repository it was above)
        let place = urls
            .iter()
            .position(|url| *url == LONGSHOT_MODS || former.contains(url))
            .unwrap_or(0);
        let mut wanted: Vec<&str> = urls
            .iter()
            .copied()
            .filter(|url| *url != LONGSHOT_MODS && !former.contains(url))
            .collect();
        wanted.insert(place.min(wanted.len()), LONGSHOT_MODS);
        wanted.extend(former.iter().copied());
        if wanted != urls {
            let mut order = args(&["source", "order"]);
            order.extend(wanted.iter().map(|url| OsString::from(*url)));
            commands.push(order);
        }
    }
    commands.extend(former.iter().map(|url| args(&["source", "remove", url])));
    commands
}

/// Longshot Mods checked to be in the builder's list, per profile and builder, this run of the launcher (held only to
/// look or to add one: a change to the list itself takes [`super::sources::changing`]).
static LONGSHOT_MODS_ENSURED: std::sync::Mutex<Vec<(PathBuf, PathBuf)>> =
    std::sync::Mutex::new(Vec::new());

fn longshot_mods_ensured() -> std::sync::MutexGuard<'static, Vec<(PathBuf, PathBuf)>> {
    LONGSHOT_MODS_ENSURED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A built-in mod's switch refused as a builder from before Longshot's built-in switch (Longshot #4296) refuses it:
/// `not_found` for a built-in the profile has no entry for yet, `system_not_loaded` for one built into the program. The
/// row is one `mod installed` listed, so neither means the mod is gone.
pub(super) fn old_builtin_switch(row: &Value, error: &anyhow::Error) -> bool {
    row["system"] == true
        && matches!(
            super::refusal(error),
            Some("not_found" | "system_not_loaded")
        )
}

/// install's, add's, enable's or each import's `code`: the next start builds the mod's code into the game.
fn changes_code(result: &Value) -> bool {
    match result {
        Value::Array(items) => items.iter().any(|i| i["code"] == true),
        other => other["code"] == true,
    }
}

/// What the page says when a link's mod has no release that fits.
pub(super) fn no_release(id: &str) -> String {
    format!("No compatible release of {id} was found on Longshot Mods.")
}

pub(super) fn identity(root: &Path) -> Result<(PathBuf, PathBuf)> {
    page_identity(root, None).map(|(identity, _)| identity)
}

/// The profile and the builder of the page (an empty path: none), and whether no version is installed. `open`: what a
/// page opened with no version works with, kept while it holds.
fn page_identity(
    root: &Path,
    open: Option<&(PathBuf, PathBuf)>,
) -> Result<((PathBuf, PathBuf), bool)> {
    let profile = crate::modpacks::editing(root)?;
    let open = open
        .filter(|(of, _)| *of == profile)
        .map(|(_, program)| program.as_path());
    // (a library that cannot be read, or an SD card that is out, is said by the page's first command)
    let (builder, no_version) = match game::page_builder(root, &profile, open) {
        Ok(PageBuilder::Version(exe)) => (exe, false),
        Ok(PageBuilder::LeftBehind(exe)) => (exe, true),
        Ok(PageBuilder::None) => (PathBuf::new(), true),
        Err(_) => (PathBuf::new(), false),
    };
    Ok(((profile, builder), no_version))
}

/// What the page does with no version installed: show the mods, switch them, and answer the questions a switch asks.
fn needs_no_version(action: &str) -> bool {
    matches!(
        action,
        "installed" | "disk-refresh" | "toggle" | "confirm" | "cancel" | "back-to-list" | "to-top"
    )
}

impl Screen {
    fn confirm(&mut self, root: &Path) -> Result<()> {
        let grants = std::mem::take(&mut self.pending_permissions);
        if !grants.is_empty() {
            let approved = (|| {
                let (profile, exe) = self
                    .identity
                    .as_ref()
                    .context("Choose a profile and game first.")?;
                players::ensure_paths_idle(&[profile])?;
                super::trust::approve_all(root, exe, profile, &grants)
            })();
            if let Err(error) = approved {
                // (a refusal leaves the question on the screen, read again: a mod that changed is asked as it is now,
                // so Allow answers the new question, not the one refused)
                self.pending_permissions = self
                    .identity
                    .as_ref()
                    .and_then(|(profile, exe)| super::trust::pending(root, exe, profile).ok())
                    .unwrap_or(grants);
                return Err(error);
            }
            return self.after_grants(root);
        }
        let review = self
            .review
            .take()
            .context("Choose an action to review first.")?;
        if let Some(fetch) = review.fetch {
            return self.fetch(root, fetch);
        }
        if let Some(install) = review.gamebanana {
            self.install_gamebanana(root, install)?;
            self.review_pending_permissions(root)?;
            return self.accept_shown(root, &review.accepts);
        }
        if !review.local.is_empty() {
            let profile = crate::modpacks::editing(root)?;
            // (the zip's unpacked copy, when there is one, is removed with the review once the folders are in)
            return self.add_local_folders(root, &profile, review.local);
        }
        if let Some((path, picked)) = &review.picked {
            // (what the path holds is read again, and must be what was shown; the builder's plan is asked again below)
            let profile = crate::modpacks::editing(root)?;
            let again = pick::read(path, &profile).map_err(|p| anyhow!(p.say(&self.words)))?;
            ensure!(
                again == *picked,
                "{}",
                pick::Problem::Changed.say(&self.words)
            );
            // (an older builder's import, with no plan: refused again if the profile has one of its mods now)
            self.refuse_existing(&profile, &review.unplanned_imports, None)?;
        }
        if let Some((query, approved)) = &review.preview {
            ensure!(
                self.run(root, query)?.0 == *approved,
                "The mod or its dependencies changed. Review it again before continuing."
            );
        }
        self.overwriting = review.waits_for_game;
        match &review.switch_on {
            Some(id) => self.allow_and_enable(root, &review.args, id)?,
            None => self.change(root, &review.args)?,
        }
        if matches!(
            review.args.first().and_then(|arg| arg.to_str()),
            Some("add" | "install" | "update" | "import")
        ) {
            self.review_pending_permissions(root)?;
            self.accept_shown(root, &review.accepts)?;
        }
        Ok(())
    }

    /// The code warnings the confirmed review showed, accepted with it (one question per install); any other mod's
    /// stays asked. A refusal leaves every question that is still open on the screen.
    pub(super) fn accept_shown(
        &mut self,
        root: &Path,
        shown: &[super::trust::Shown],
    ) -> Result<()> {
        let (accepted, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending_permissions)
            .into_iter()
            .partition(|grant| shown.iter().any(|s| grant.shown_in(s)));
        if accepted.is_empty() {
            self.pending_permissions = rest;
            return Ok(());
        }
        let (profile, exe) = self
            .identity
            .clone()
            .context("Choose a profile and game first.")?;
        if let Err(error) = accepted
            .iter()
            .try_for_each(|grant| grant.approve(root, &exe, &profile))
        {
            // (what is still open is asked as before: the builder's own list, else every question taken)
            self.pending_permissions = super::trust::pending(root, &exe, &profile)
                .unwrap_or_else(|_| accepted.into_iter().chain(rest).collect());
            return Err(error);
        }
        self.pending_permissions = rest;
        self.after_grants(root)
    }

    /// After a grant, or one refused: Installed's rows say it (Discover keeps its catalog, with the profile's mods read
    /// again).
    fn after_grants(&mut self, root: &Path) -> Result<()> {
        if self.section == Section::Discover {
            let (own, _) = self.run(root, &args(&["installed"]))?;
            self.profile_mods = own["mods"].as_array().cloned().unwrap_or_default();
            return Ok(());
        }
        self.reload_keeping_selection(root, Section::Installed)
    }

    /// A switch the command is about to change: the mod's switch as the page last read it (Installed's rows, or the
    /// profile's mods when the page is Discover) differs from the one asked for.
    pub(super) fn note_switch(&mut self, id: &str, enabling: bool) {
        let was = self
            .rows
            .iter()
            .chain(&self.profile_mods)
            .find(|row| row["id"] == id && row["on"].is_boolean())
            .and_then(|row| row["on"].as_bool());
        if was.is_some_and(|on| on != enabling) && !self.changed_switch.iter().any(|k| k == id) {
            self.changed_switch.push(id.to_owned());
        }
    }

    /// Whether `command` may run while the game plays: what changes the profile's list and the mod store, where an
    /// installed version's files are kept, and no file the game may have open. A mod's own folder in the profile
    /// replaced or deleted waits for the game to close, as does a launcher without the builder's mod tools.
    pub(super) fn while_playing(&self, command: &[OsString]) -> bool {
        let word = |at: usize| command.get(at).and_then(|arg| arg.to_str());
        !self.basic
            && match word(0) {
                Some("install" | "update" | "order") => true,
                Some("add") => !command.iter().any(|arg| arg == "--replace"),
                // (an import from outside the profile writes only new folders: its review refused a name the profile
                // has, and the confirm checks it again)
                Some("import") => {
                    !command.iter().any(|arg| arg == "--replace")
                        && word(1).is_some_and(|path| {
                            let path = Path::new(path);
                            path.is_absolute()
                                && self
                                    .identity
                                    .as_ref()
                                    .is_none_or(|(profile, _)| !path.starts_with(profile))
                        })
                }
                Some("remove") => self.rows.iter().chain(&self.profile_mods).any(|row| {
                    Some(field(row, "id")) == word(1) && !field(row, "source").is_empty()
                }),
                _ => false,
            }
    }

    /// `allow`, then `enable`, and only then the page read again: a failed read must not leave an allowed mod off.
    fn allow_and_enable(&mut self, root: &Path, allow: &[OsString], id: &str) -> Result<()> {
        players::ensure_idle()?;
        self.run(root, allow)?;
        let enabled = self.run(root, &args(&["enable", id]));
        if let Ok((result, _)) = &enabled {
            self.note_switch(id, true);
            if changes_code(result) {
                self.code_changed = true;
            }
        }
        let read = self.reload_keeping_selection(root, Section::Installed);
        if let Err(error) = enabled {
            let said = self.say(&error);
            bail!(
                self.words
                    .f("It is allowed, but could not be turned on: {0}", &[&said])
            );
        }
        read
    }

    fn change(&mut self, root: &Path, command: &[OsString]) -> Result<()> {
        let code_pending = std::mem::take(&mut self.code_pending);
        let overwriting = std::mem::take(&mut self.overwriting);
        let action = command.first().and_then(|arg| arg.to_str());
        self.step = action.unwrap_or_default().to_owned();
        // (an import over the profile's own mods replaces folders the game may have open)
        if !overwriting && self.while_playing(command) {
            // (the builder writes the list under the profile's edit lock, the running game takes it in and loads it at
            // its next start)
        } else if matches!(
            action,
            Some("add" | "import" | "install" | "update" | "remove")
        ) {
            // (only what uses this profile stands in the way: not a builder at work somewhere else)
            let (profile, _) = self
                .identity
                .as_ref()
                .context("Choose a profile and game first.")?;
            players::ensure_paths_idle(&[profile])?;
        } else if !matches!(action, Some("enable" | "disable" | "source" | "beta")) {
            // (switches change while the game runs, #318; the sources' list and the betas wanted are the builder's
            // cache, not the game's)
            players::ensure_idle()?;
        }
        if matches!(action, Some("install" | "update" | "source")) {
            let settings = crate::home::settings(root)?;
            crate::mod_store::ensure(
                &crate::home::work(root, &settings).join("longshot-builder"),
                &crate::home::data_folder(root, &settings),
            )
            .context("Could not prepare the mod store")?;
        }
        // (a change to the repositories waits for Longshot Mods' setup, which another page may be running, and for a
        // repository being read again in the background)
        let held = (action == Some("source")).then(super::sources::changing);
        if held.is_some() && command.get(1).and_then(|w| w.to_str()) == Some("order") {
            // (the order is built from the rows shown: refused, under the same lock, if the builder's list is no
            // longer those rows in that order; Longshot Mods' setup may have moved or removed one meanwhile)
            let (now, _) = self.run(root, &args(&["source", "list"]))?;
            let have: Vec<&str> = now
                .as_array()
                .map(|all| all.iter().map(|s| field(s, "url")).collect())
                .unwrap_or_default();
            let shown: Vec<&str> = self.rows.iter().map(|r| field(r, "url")).collect();
            ensure!(
                have == shown,
                "The repositories changed while this page was open. Look at the list again and move it once more."
            );
        }
        // (the builder's own notes repeat what the review said: the page says only what the player must know)
        let (result, _) = self.run(root, command)?;
        drop(held);
        // (a repository's result is shown as its card, built from the builder's fields, not from its text)
        self.added_source.clear();
        if action == Some("source") && command.get(1).and_then(|w| w.to_str()) == Some("add") {
            let url = command.get(2).and_then(|w| w.to_str()).unwrap_or("");
            let url = if field(&result, "url").is_empty() {
                url
            } else {
                field(&result, "url")
            };
            if !field(&result, "key").is_empty() {
                self.source_keys
                    .insert(url.to_owned(), field(&result, "key").to_owned());
            }
            if result["added"] == true {
                self.added_source = url.to_owned();
            }
        }
        if matches!(action, Some("enable" | "disable"))
            && let Some(id) = command.get(1).and_then(|id| id.to_str())
        {
            self.note_switch(id, action == Some("enable"));
        }
        // (only after the builder said yes: a refused command changes no code)
        if code_pending || changes_code(&result) {
            self.code_changed = true;
        }
        let section = match self.section {
            Section::Sources | Section::Discover => self.section,
            _ => Section::Installed,
        };
        self.reload_keeping_selection(root, section)?;
        if !self.added_source.is_empty()
            && let Some(index) = self
                .rows
                .iter()
                .position(|r| field(r, "url") == self.added_source)
        {
            self.select(index);
        }
        if result["grants_dropped"] == true {
            let dropped = self.words.t(
                "What you allowed the installed one is not kept: the game asks again when you turn it on.",
            );
            // (a failure the reload found stays a failure, and this follows it)
            if self.failed && !self.message.is_empty() {
                self.message.push('\n');
                self.message.push_str(&dropped);
            } else {
                self.message = dropped;
                self.failed = false;
            }
        }
        Ok(())
    }

    /// After a mod's betas were turned on or off: what it offers read again, its card's list of versions left open.
    /// On Add mods only its own row changes (`mod details`' latest, held and beta), so the category, the pages read
    /// and the selection stay; on Installed the list is read again (an update may come or go).
    fn after_beta(&mut self, root: &Path, row: &Value) -> Result<()> {
        let listing = self.showing_versions;
        let (detail, _) = self.run(root, &sourced("details", row)?)?;
        if self.section == Section::Discover {
            let same = |r: &Value| r["id"] == row["id"] && r["source"] == row["source"];
            for r in self
                .rows
                .iter_mut()
                .chain(self.catalog.iter_mut())
                .filter(|r| same(r))
            {
                for key in ["latest", "held", "beta"] {
                    match detail.get(key) {
                        Some(v) => r[key] = v.clone(),
                        None => {
                            if let Some(o) = r.as_object_mut() {
                                o.remove(key);
                            }
                        }
                    }
                }
            }
        } else {
            self.reload_keeping_selection(root, Section::Installed)?;
        }
        self.versions = detail["versions"].as_array().cloned().unwrap_or_default();
        self.showing_versions = listing;
        Ok(())
    }

    /// The selected mod's releases, as its source lists them (`mod details`), shown on its card.
    fn load_versions(&mut self, root: &Path) -> Result<()> {
        let row = self.selected().clone();
        let (detail, _) = self.run(root, &sourced("details", &row)?)?;
        self.versions = detail["versions"].as_array().cloned().unwrap_or_default();
        self.showing_versions = true;
        Ok(())
    }

    pub(super) fn review_pending_permissions(&mut self, root: &Path) -> Result<()> {
        let (profile, exe) = self
            .identity
            .as_ref()
            .context("Choose a profile and game first.")?;
        self.pending_permissions = super::trust::pending(root, exe, profile)?;
        Ok(())
    }

    fn add_local_folders(
        &mut self,
        root: &Path,
        profile: &Path,
        imports: Vec<super::local::Import>,
    ) -> Result<()> {
        players::ensure_paths_idle(&[profile])?;
        let code = imports.iter().any(super::local::Import::has_code);
        for import in &imports {
            import.apply(profile)?;
        }
        self.load(root, Section::Installed)?;
        if code {
            self.review_pending_permissions(root)?;
        }
        Ok(())
    }

    /// The review's sections: what it is, the mods it holds and their parts, what happens, what it asks for.
    pub(super) fn add_parts(
        &self,
        what: String,
        holds: Vec<String>,
        happens: &[String],
        asks: Vec<String>,
    ) -> Vec<Part> {
        let w = &self.words;
        let mut parts = vec![Part::new(w.t("WHAT IT IS"), "text", vec![what])];
        if !holds.is_empty() {
            parts.push(Part::new(w.t("IT HOLDS"), "list", holds));
        }
        parts.push(Part::new(w.t("WHAT HAPPENS"), "list", happens.to_vec()));
        if !asks.is_empty() {
            parts.push(Part::new(w.t("IT ASKS FOR"), "list", asks));
        }
        parts
    }

    /// A mod chosen with Add: what it holds read first (a Longshot mod is `add`ed, emulator mods `import`ed, or a
    /// launcher without mod tools copies them in), then the same review before anything is written.
    fn add(&mut self, root: &Path, path: PathBuf) -> Result<()> {
        ensure!(path.is_absolute(), "Choose a local mod file or folder.");
        self.review = None;
        let profile = crate::modpacks::editing(root)?;
        self.review_mod_path(root, &profile, &path)
    }

    fn review_mod_path(&mut self, root: &Path, profile: &Path, path: &Path) -> Result<()> {
        let picked = pick::read(path, profile).map_err(|p| anyhow!(p.say(&self.words)))?;
        // (a large mod, or a large archive the builder unpacks for its plan, can take longer than a builder action: the
        // review gets its own time)
        self.deadline = Some(std::time::Instant::now() + super::builder::ACTION_TIMEOUT);
        let size = picked.size;
        self.review_pick(root, profile, picked)?;
        // (what was found on the disk, before it is added)
        let label = self.words.t("SIZE");
        if let Some(review) = &mut self.review {
            review
                .parts
                .push(Part::new(label, "text", vec![super::view::mod_size(size)]));
        }
        Ok(())
    }

    fn review_pick(&mut self, root: &Path, profile: &Path, picked: pick::Picked) -> Result<()> {
        match picked.found.clone() {
            pick::Found::Add { path, kind } => self.review_add(root, path, kind, &picked.shown),
            pick::Found::Packed { .. } => {
                // (a builder from before import plans reads no RAR or 7z)
                if !self.basic && !self.plans_imports(root)? {
                    bail!(self.words.t("A RAR or 7z archive needs a newer Longshot. Extract it, then choose the folder."));
                }
                self.review_packed(root, picked)
            }
            pick::Found::Import { .. } => {
                if !self.basic && !self.plans_imports(root)? {
                    return self.review_unplanned_import(root, profile, picked);
                }
                if !self.basic {
                    match self.review_import(root, picked.clone()) {
                        Ok(()) => return Ok(()),
                        Err(error) if error.is::<super::builder::MissingTools>() => {
                            self.basic = true;
                        }
                        Err(error) => return Err(error),
                    }
                }
                self.review_basic_import(root, profile, &picked)
            }
        }
    }

    fn review_add(
        &mut self,
        root: &Path,
        path: PathBuf,
        kind: pick::Kind,
        shown: &str,
    ) -> Result<()> {
        let w = self.words.clone();
        let no_tools = || anyhow!(pick::Problem::NoTools(shown.to_owned()).say(&w));
        if self.basic {
            return Err(no_tools());
        }
        let mut command = args(&["add"]);
        command.push(path.into_os_string());
        let mut preview = command.clone();
        preview.push("--plan".into());
        let plan = match self.run(root, &preview) {
            Ok((plan, _)) => plan,
            Err(error) if error.is::<super::builder::MissingTools>() => {
                self.basic = true;
                return Err(no_tools());
            }
            Err(error) => return Err(error),
        };
        let id = word(field(&plan, "id"))?;
        let mut review = Review {
            subject: id.to_owned(),
            ids: vec![id.to_owned()],
            ..Default::default()
        };
        let mut happens = Vec::new();
        let replaces = plan["replaces"] == true;
        if replaces {
            // (only that mod, by id, with a builder that replaces by id; an older one's `--replace` is a switch)
            command.push("--replace".into());
            if self.plans_imports(root)? {
                command.push(id.into());
            }
            review.title = w.f("Replace {0}?", &[id]);
            happens.push(if plan["same_content"] == true {
                w.f("{0} is installed with the same files.", &[id])
            } else {
                w.f(
                    "{0} is installed. Replace it with {1} from this file?",
                    &[id, field(&plan, "version")],
                )
            });
            happens.push(w.t("It is not from the mod portal. It would read what the installed one saved (its settings and its data): replace it only if you trust where it came from."));
            happens.push(w.t("What you allowed the installed one is not kept: the game asks again when you turn it on."));
            happens.push(w.t(
                "It waits for the game to close: the game may have the installed one's files open.",
            ));
            review.keep = w.t("Keep the installed one");
            review.go = w.t("Replace it");
        } else {
            review.title = w.f("Add {0}?", &[id]);
            if !field(&plan, "version").is_empty() {
                review.subtitle = super::words::clean(&format!("v{}", field(&plan, "version")));
            }
            happens.push(w.t("Nothing is installed until you confirm."));
            review.go = w.t("Add");
        }
        let code = plan["code"] == true;
        if code {
            happens.push(w.t("It changes the game's code: the next start builds it."));
        }
        let perms = names(&plan["permissions"]);
        let asks: Vec<String> = perms
            .iter()
            .map(|p| w.permission(p, &self.permissions))
            .collect();
        if perms.is_empty() && !replaces {
            happens.push(w.t("Asks for no permission."));
        }
        let what = match kind {
            pick::Kind::Package => w.t("A Longshot mod file (.lsmod)."),
            pick::Kind::Folder => w.t("A Longshot mod folder (with mod.toml)."),
            pick::Kind::Zip => w.t("A Longshot mod in a zip (with mod.toml)."),
            pick::Kind::Packed => w.t("A Longshot mod in a RAR or 7z archive (with mod.toml)."),
        };
        review.parts = self.add_parts(what, Vec::new(), &happens, asks);
        // (its code accepted with this confirm, the warning said here: never a replacement's, which asks again)
        if code && !replaces {
            self.accept_code(&mut review, id, field(&plan, "sha256"), &perms);
        }
        review.preview = Some((preview, plan));
        review.args = command;
        self.review = Some(review);
        Ok(())
    }

    /// The game's warning for a mod with code of its own in the review that installs it, whose confirm accepts that
    /// code too (one question per install).
    pub(super) fn accept_code(
        &self,
        review: &mut Review,
        id: &str,
        sha256: &str,
        permissions: &[&str],
    ) {
        let w = &self.words;
        let name = if review.subject.is_empty() {
            id
        } else {
            review.subject.as_str()
        };
        let warning = Part::new(
            w.t("THE GAME'S WARNING"),
            "text",
            vec![w.f(
                "{0} brings code of its own: it changes the game's code, with full access to the running game. Install it only if you trust where it comes from: confirming accepts its code, and the game asks again whenever that code changes.",
                &[name],
            )],
        );
        review.parts.insert(1.min(review.parts.len()), warning);
        // (what else the game would ask it for at its start, granted with its code: said here with each risk, and only
        // what is said here is accepted with this confirm. The warning is about its code, so its `exefs` alone; one the
        // table does not list is the code's too)
        let of = |tier: fn(Option<&str>) -> bool| -> Vec<&str> {
            permissions
                .iter()
                .copied()
                .filter(|p| tier(self.permissions.risk(p)))
                .collect()
        };
        let grants = super::trust::start_asks(
            &serde_json::json!({"manifest":{"permissions":{"required":permissions}}, "code_hash":"",
                "trust":{"unsafe":{"required":of(|risk| risk.is_none_or(|r| r == "unsafe")),
                    "missing":of(|risk| risk == Some("unsafe"))}}}),
            &self.permissions,
            &[],
        );
        if !grants.is_empty() {
            let listed = grants
                .iter()
                .map(|p| {
                    w.with_risk(
                        w.permission(p, &self.permissions),
                        self.permissions.risk(p).unwrap_or_default(),
                    )
                })
                .collect();
            review.parts.insert(
                2.min(review.parts.len()),
                Part::new(w.t("CONFIRMING ALSO GRANTS"), "list", listed),
            );
        }
        review.accepts.push(super::trust::Shown {
            id: id.to_owned(),
            sha256: sha256.to_owned(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
            imported: false,
            grants,
        });
    }

    /// The review of emulator-layout mods: one, or several imported together.
    fn import_review(&self, mods: &[Listed], shown: &str) -> Review {
        let w = &self.words;
        let count = mods.len().to_string();
        // (only the folders that are there: most mods have romfs alone)
        let folders = ["romfs", "exefs"]
            .into_iter()
            .filter(|f| mods.iter().any(|m| m.parts.contains(f)))
            .collect::<Vec<_>>()
            .join(", ");
        let (title, subject, what) = match mods {
            [one] => (
                w.f("Import {0}?", &[&one.name]),
                one.name.clone(),
                w.f(
                    "An emulator mod ({0}). It becomes a Longshot mod in this profile.",
                    &[&folders],
                ),
            ),
            _ => (
                w.f("Import {0} mods?", &[&count]),
                shown.to_owned(),
                w.f(
                    "{0} emulator mods ({1}). Each becomes a Longshot mod in this profile.",
                    &[&count, &folders],
                ),
            ),
        };
        let holds: Vec<String> = mods
            .iter()
            .map(|m| {
                super::words::clean(&if m.parts.is_empty() {
                    m.name.clone()
                } else {
                    format!("{}  ·  {}", m.name, m.parts.join(", "))
                })
            })
            .collect();
        let code = mods.iter().any(|m| m.parts.contains(&"exefs"));
        let mut happens = vec![w.t("Nothing is installed until you confirm.")];
        if code {
            happens.push(w.t("It changes the game's code: the next start builds it."));
        }
        if mods.iter().any(|m| m.cheats) {
            happens.push(w.t("Its cheats are left out: Longshot does not run cheats."));
        }
        let asks = if code {
            vec![w.permission("exefs", &self.permissions)]
        } else {
            happens.push(w.t("Asks for no permission."));
            Vec::new()
        };
        let mut parts = self.add_parts(what, holds, &happens, asks);
        // (the files the import does not take, said before it, not after: only romfs and exefs become the mod)
        let left: Vec<String> = mods
            .iter()
            .filter(|m| !m.left_out.is_empty())
            .map(|m| {
                const SHOWN: usize = 6;
                let mut names: Vec<String> = m.left_out.iter().take(SHOWN).cloned().collect();
                if m.left_out.len() > SHOWN {
                    names.push(w.f("and {0} more", &[&(m.left_out.len() - SHOWN).to_string()]));
                }
                let names = names.join(", ");
                super::words::clean(&if mods.len() == 1 {
                    names
                } else {
                    format!("{}  ·  {names}", m.name)
                })
            })
            .collect();
        if !left.is_empty() {
            parts.insert(2.min(parts.len()), Part::new(w.t("LEFT OUT"), "list", left));
        }
        Review {
            title,
            subject,
            parts,
            go: w.t("Import"),
            ..Default::default()
        }
    }

    /// A plan's rows (`add --plan`'s, `import --plan`'s, `gamebanana_install --plan`'s) said in its review: which mods
    /// it writes, which of the profile's it replaces (asked here, its confirm passing `--replace` only then), and the
    /// code its confirm accepts (never a replacement's, which asks again). Whether any replaces one of the profile's.
    pub(super) fn apply_plan(&self, review: &mut Review, rows: &[Value]) -> Result<bool> {
        let w = self.words.clone();
        review.ids = rows
            .iter()
            .map(|row| word(field(row, "id")).map(str::to_owned))
            .collect::<Result<_>>()?;
        let replaces = rows.iter().any(|row| row["replaces"] == true);
        let mut lines = Vec::new();
        for row in rows.iter().filter(|row| row["replaces"] == true) {
            let id = field(row, "id");
            lines.push(if row["same_content"] == true {
                w.f("{0} is installed with the same files.", &[id])
            } else if !field(row, "version").is_empty() {
                w.f(
                    "{0} is installed. Replace it with {1} from this file?",
                    &[id, field(row, "version")],
                )
            } else {
                w.f("{0} is installed. This one takes its place.", &[id])
            });
        }
        if rows
            .iter()
            .any(|row| row["replaces"] == true && row["same_content"] != true)
        {
            lines.push(w.t(
                "What you allowed the installed one is not kept: the game asks again when you turn it on.",
            ));
        }
        if replaces {
            lines.push(w.t(
                "It waits for the game to close: the game may have the installed one's files open.",
            ));
        }
        let happens = w.t("WHAT HAPPENS");
        if let Some(part) = review.parts.iter_mut().find(|p| p.label == happens) {
            let none = w.t("Asks for no permission.");
            if replaces {
                part.lines.retain(|l| *l != none);
            }
            part.lines
                .extend(lines.iter().map(|l| super::words::clean(l)));
        }
        for row in rows
            .iter()
            .filter(|row| row["code"] == true && row["replaces"] != true)
        {
            let sha256 = field(row, "sha256");
            let mut permissions = names(&row["permissions"]);
            if permissions.is_empty() && field(row, "kind") == "import" {
                permissions.push("exefs");
            }
            self.accept_code(review, field(row, "id"), sha256, &permissions);
            if let Some(shown) = review.accepts.last_mut() {
                // (no content hash to hold it to: the path read again at confirm and found as reviewed)
                shown.imported = sha256.is_empty();
            }
        }
        review.waits_for_game |= replaces;
        Ok(replaces)
    }

    /// `import <path>` reviewed by its plan (`import --plan`, asked with [`Self::ask_import_plan`]): what each mod
    /// becomes, and which of the profile's it replaces. `base` is the import's words without `--plan` or `--replace`.
    fn plan_import(
        &self,
        mut review: Review,
        base: Vec<OsString>,
        (query, plan): (Vec<OsString>, Value),
    ) -> Result<Review> {
        let rows = plan
            .as_array()
            .filter(|rows| !rows.is_empty())
            .cloned()
            .context("The builder found no mod in it.")?;
        let w = self.words.clone();
        if self.apply_plan(&mut review, &rows)? {
            review.title = w.f("Replace {0}?", &[&review.subject]);
            review.go = w.t("Replace it");
            review.keep = w.t("Keep the installed one");
        }
        // (only the mods its plan said it replaces, each by id: the builder refuses to replace any other)
        let mut command = base;
        for id in super::online::replaced_ids(&rows) {
            command.push("--replace".into());
            command.push(id.into());
        }
        review.args = command;
        review.preview = Some((query, plan));
        Ok(review)
    }

    /// `import --plan` of the import `base` (its words without `--plan` or `--replace`): the query, and its plan.
    fn ask_import_plan(
        &mut self,
        root: &Path,
        base: &[OsString],
    ) -> Result<(Vec<OsString>, Value)> {
        let mut query = base.to_vec();
        query.push("--plan".into());
        let (plan, _) = self.run(root, &query)?;
        Ok((query, plan))
    }

    /// A RAR or a 7z, which the builder unpacks (the launcher reads no such archive): a Longshot mod in it is `add`ed
    /// as any is, else its emulator mods are `import`ed; both reviewed by the builder's plan.
    fn review_packed(&mut self, root: &Path, picked: pick::Picked) -> Result<()> {
        let pick::Found::Packed { path } = &picked.found else {
            bail!("Choose a mod to add.");
        };
        let w = self.words.clone();
        if self.basic {
            return Err(anyhow!(
                pick::Problem::Archive(picked.shown.clone()).say(&w)
            ));
        }
        match self.review_add(root, path.clone(), pick::Kind::Packed, &picked.shown) {
            Ok(()) => {
                if let Some(review) = &mut self.review {
                    review.picked = Some((path.clone(), picked));
                }
                return Ok(());
            }
            // (no mod.toml at its root or in its one top folder: emulator mods, or none the builder reads)
            Err(error) if super::refusal(&error) == Some("not_found") => {}
            Err(error) => return Err(error),
        }
        let mut base = args(&["import"]);
        base.push(path.clone().into_os_string());
        // (one plan: what the review lists, and what its confirm checks again)
        let asked = self.ask_import_plan(root, &base)?;
        let rows = asked.1.as_array().cloned().unwrap_or_default();
        // (each as the import names it: `local/<name>`, the one at the archive's root after the archive)
        let listed: Vec<Listed> = rows
            .iter()
            .map(|row| Listed {
                name: field(row, "id")
                    .strip_prefix("local/")
                    .unwrap_or(field(row, "id"))
                    .to_owned(),
                parts: if row["code"] == true {
                    vec!["exefs"]
                } else {
                    Vec::new()
                },
                cheats: false,
                left_out: names(&row["left_out"])
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            })
            .collect();
        let stem = path.file_stem().map_or_else(
            || picked.shown.clone(),
            |s| s.to_string_lossy().into_owned(),
        );
        let mut review = self.import_review(&listed, &stem);
        if let [_] = listed.as_slice() {
            review.title = w.f("Import {0}?", &[&stem]);
            review.subject = stem.clone();
        }
        if let Some(part) = review.parts.first_mut() {
            part.lines = vec![w.t("A RAR or 7z archive of emulator mods.")];
        }
        let mut review = self.plan_import(review, base, asked)?;
        review.picked = Some((path.clone(), picked));
        self.review = Some(review);
        Ok(())
    }

    /// `import <path>` reviewed: the launcher's reading of the path says what each mod holds, the builder's plan
    /// what it becomes and which of the profile's mods it replaces (asked before, `--replace` only then).
    fn review_import(&mut self, root: &Path, picked: pick::Picked) -> Result<()> {
        let pick::Found::Import { path, mods, .. } = &picked.found else {
            bail!("Choose a mod to add.");
        };
        let mut base = args(&["import"]);
        base.push(path.clone().into_os_string());
        if let [one] = mods.as_slice() {
            // (the name the player sees: a zip's or the chosen folder's, not a title id's; `=` keeps it one word)
            base.push(format!("--name={}", one.name).into());
        }
        let listed: Vec<_> = mods.iter().map(Listed::of).collect();
        let review = self.import_review(&listed, &picked.shown);
        let asked = self.ask_import_plan(root, &base)?;
        let mut review = self.plan_import(review, base, asked)?;
        review.picked = Some((path.clone(), picked.clone()));
        self.review = Some(review);
        Ok(())
    }

    /// Whether the profile's builder plans imports (`import --plan`, `replace`): one that lists the `gamebanana`
    /// capability, which came with them. An older builder with mod tools imports with no plan.
    pub(super) fn plans_imports(&self, root: &Path) -> Result<bool> {
        // (asked twice before it is said: a builder that could not answer once is not taken for an older one, which
        // would import with no plan and replace with a bare `--replace`)
        crate::game::mod_builder_can(root, super::online::CAPABILITY)
            .or_else(|_| crate::game::mod_builder_can(root, super::online::CAPABILITY))
            .with_context(|| {
                self.words
                    .t("Could not ask this Longshot version what it can do. Try again.")
            })
    }

    /// `import <path>` with a builder from before import plans: the launcher's reading of the path is the plan, read
    /// again at confirm, and a mod the profile has already is refused (that import writes over it). Its code is
    /// accepted by its new id alone, as that builder's import reports no content hash.
    fn review_unplanned_import(
        &mut self,
        root: &Path,
        profile: &Path,
        picked: pick::Picked,
    ) -> Result<()> {
        let pick::Found::Import { path, mods, .. } = &picked.found else {
            bail!("Choose a mod to add.");
        };
        let (installed, _) = match self.run(root, &args(&["installed"])) {
            Ok(read) => read,
            Err(error) if error.is::<super::builder::MissingTools>() => {
                self.basic = true;
                return self.review_basic_import(root, profile, &picked);
            }
            Err(error) => return Err(error),
        };
        let targets: Vec<(String, String)> = mods
            .iter()
            .map(|m| (m.slug.clone(), m.name.clone()))
            .collect();
        self.refuse_existing(profile, &targets, Some(&installed))?;
        let mut command = args(&["import"]);
        command.push(path.clone().into_os_string());
        if let [(_, name)] = targets.as_slice() {
            command.push(format!("--name={name}").into());
        }
        let listed: Vec<_> = mods.iter().map(Listed::of).collect();
        let mut review = self.import_review(&listed, &picked.shown);
        for (_, (slug, _)) in mods.iter().zip(&targets).filter(|(m, _)| m.exefs) {
            self.accept_code(&mut review, &format!("local/{slug}"), "", &["exefs"]);
            if let Some(shown) = review.accepts.last_mut() {
                shown.imported = true;
            }
        }
        review.ids = targets
            .iter()
            .map(|(slug, _)| format!("local/{slug}"))
            .collect();
        review.unplanned_imports = targets;
        review.args = command;
        review.picked = Some((path.clone(), picked.clone()));
        self.review = Some(review);
        Ok(())
    }

    /// An unplanned import's mods (each one's slug and name) whose id or folder the profile already has, refused: that
    /// import would write over the mod.
    fn refuse_existing(
        &self,
        profile: &Path,
        mods: &[(String, String)],
        installed: Option<&Value>,
    ) -> Result<()> {
        let listed = installed
            .and_then(|doc| doc["mods"].as_array())
            .into_iter()
            .flatten();
        let known: Vec<&Value> = self
            .rows
            .iter()
            .chain(&self.profile_mods)
            .chain(listed)
            .collect();
        for (slug, name) in mods {
            let id = format!("local/{slug}");
            let folder = profile.join("mods").join(format!("local~{slug}"));
            let taken = std::fs::symlink_metadata(&folder).is_ok()
                || known.iter().any(|r| r["id"] == id.as_str());
            ensure!(
                !taken,
                "{}",
                pick::Problem::Exists(name.clone()).say(&self.words)
            );
        }
        Ok(())
    }

    /// Without the builder's mod tools: the folders copied in by the launcher (a zip unpacked into the cache first).
    fn review_basic_import(
        &mut self,
        root: &Path,
        profile: &Path,
        picked: &pick::Picked,
    ) -> Result<()> {
        let w = self.words.clone();
        let pick::Found::Import { path, zip, mods } = &picked.found else {
            bail!("Choose a mod to add.");
        };
        let scratch = if *zip {
            let dir = mod_import_stage(root)?;
            pick::unpack(path, dir.path()).map_err(|p| anyhow!(p.say(&w)))?;
            Some(dir)
        } else {
            None
        };
        let base = scratch.as_ref().map_or(path.as_path(), |d| d.path());
        let mut local = Vec::new();
        let mut folders = std::collections::BTreeSet::new();
        for emu in mods {
            let slug = super::stable::slug(&emu.name);
            let dest = profile.join("mods").join(format!("local~{slug}"));
            ensure!(
                std::fs::symlink_metadata(&dest).is_err(),
                "{}",
                pick::Problem::Exists(emu.name.clone()).say(&w)
            );
            ensure!(
                folders.insert(slug),
                "{}",
                pick::Problem::SameName(picked.shown.clone(), emu.name.clone()).say(&w)
            );
            let source = if emu.rel.is_empty() {
                base.to_owned()
            } else {
                base.join(&emu.rel)
            };
            local.push(super::local::review(profile, &source, Some(&emu.name))?);
        }
        let listed: Vec<_> = mods.iter().map(Listed::of).collect();
        let mut review = self.import_review(&listed, &picked.shown);
        review.local = local;
        review.scratch = scratch;
        self.review = Some(review);
        Ok(())
    }

    /// A loose folder of the profile's own `mods`, imported in place by a launcher without the builder's mod tools.
    fn review_loose(&mut self, root: &Path, folder: &Path) -> Result<()> {
        let profile = crate::modpacks::editing(root)?;
        let import = super::local::review(&profile, folder, None)?;
        let listed = [Listed {
            name: import.name().to_owned(),
            parts: import.parts(),
            cheats: false,
            left_out: Vec::new(),
        }];
        let mut review = self.import_review(&listed, import.name());
        review.local = vec![import];
        self.review = Some(review);
        Ok(())
    }
    /// The selected mod's release `chosen` (its card's list of versions), else the builder's pick (`latest`, or
    /// `update`), reviewed before it is installed or moved to.
    fn install(
        &mut self,
        root: &Path,
        row: &Value,
        updating: bool,
        chosen: Option<&str>,
    ) -> Result<()> {
        let w = self.words.clone();
        let version = if updating {
            &row["update"]["version"]
        } else {
            &row["latest"]["version"]
        };
        let version = word(
            chosen
                .or(version.as_str())
                .context("This mod has no release to install.")?,
        )?;
        let (detail, _) = self.run(root, &sourced("details", row)?)?;
        let release = detail["versions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["version"] == version)
            .context("The selected release has disappeared.")?;
        ensure!(
            release["withdrawn"] != true,
            "{}",
            w.t("Withdrawn: never installed, updated to or taken as a dependency.")
        );
        // (#284's review: an update is pinned to the reviewed release, like an install)
        let mut command = sourced(if updating { "update" } else { "install" }, row)?;
        command.extend(args(&["--version", version]));
        let hash = word(field(release, "sha256"))?;
        command.extend(args(&["--sha256", hash]));
        let mut parts = self.release_parts(release);
        // (an install brings what the mod needs, so its plan is reviewed too; an update moves that one mod, and the
        // builder's `mod update` has no `--plan`: its `--sha256` refuses a release changed since the review, #520)
        let preview = if updating {
            None
        } else {
            let mut query = command.clone();
            query.push("--plan".into());
            let (plan, _) = self.run(root, &query)?;
            let installs = self.planned_installs(&plan)?;
            if !installs.is_empty() {
                parts.insert(
                    1.min(parts.len()),
                    Part::new(w.t("IT INSTALLS"), "list", installs),
                );
            }
            Some((query, plan))
        };
        let mut review = Review {
            title: if updating {
                w.f("Update {0}?", &[name(row)])
            } else {
                w.f("Install {0}?", &[name(row)])
            },
            subject: name(row).to_owned(),
            subtitle: super::words::clean(&if updating {
                // (Add mods' rows are the catalog's: the installed version is theirs under `installed`)
                let from = row["installed"]
                    .as_str()
                    .unwrap_or_else(|| field(row, "version"));
                format!("v{from} → v{version}")
            } else {
                format!("v{version}")
            }),
            parts,
            preview,
            args: command,
            go: if updating {
                w.t("Update")
            } else {
                w.t("Install")
            },
            ..Default::default()
        };
        // (a release whose permissions are of the unsafe tier brings code: its warning is said here, and this confirm
        // accepts that release's code)
        if release["unsafe"] == true {
            self.accept_code(
                &mut review,
                field(row, "id"),
                hash,
                &names(&release["permissions"]),
            );
        }
        self.review = Some(review);
        Ok(())
    }

    /// The mods an `install --plan` says it installs, a line each; an error when no source has one it needs.
    fn planned_installs(&self, plan: &Value) -> Result<Vec<String>> {
        let w = &self.words;
        let missing = plan["missing"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                let what = format!("{} {}", field(d, "id"), field(d, "range"));
                match d["why"].as_str() {
                    Some(why) => format!("{}: {why}", what.trim()),
                    None => what.trim().to_owned(),
                }
            })
            .collect::<Vec<_>>();
        ensure!(
            missing.is_empty(),
            "{}",
            w.f("No source has what it needs: {0}.", &[&missing.join(", ")])
        );
        Ok(plan["plan"]
            .as_array()
            .context("The builder did not return an installation plan.")?
            .iter()
            .map(|step| {
                let mut line = super::words::clean(&format!(
                    "{}  v{}",
                    field(step, "id"),
                    field(step, "version")
                ));
                if let Some(by) = step["needed_by"].as_str() {
                    line.push_str(&format!("  ·  {}", w.f("needed by {0}", &[by])));
                }
                line
            })
            .collect())
    }

    fn add_source(&mut self, root: &Path, entry: &str) -> Result<()> {
        let w = self.words.clone();
        let url = word(entry.trim())?;
        ensure!(
            url.starts_with("https://"),
            "Enter an HTTPS repository address."
        );
        ensure!(
            !LONGSHOT_MODS_FORMER.contains(&url),
            "That is Longshot Mods' old address. Longshot Mods is built in, at its new one."
        );
        let mut command = args(&["source", "add", url]);
        let (found, _) = self.run(root, &command)?;
        let key = field(&found, "key");
        if !key.is_empty() {
            self.source_keys.insert(url.to_owned(), key.to_owned());
        }
        command.push("--yes".into());
        if !key.is_empty() {
            command.extend(args(&["--accept-key", word(key)?]));
        }
        let mods = names(&found["mods"]);
        let host = super::view::host(url);
        self.review = Some(Review {
            title: w.f("Add {0}?", &[name(&found)]),
            subject: name(&found).to_owned(),
            args: command,
            go: w.t("Add this source"),
            source: Some(super::SourceFound {
                host: host.to_owned(),
                mods: mods.iter().map(|m| (*m).to_owned()).collect(),
                key: key.to_owned(),
            }),
            ..Default::default()
        });
        Ok(())
    }

    fn discover(&mut self, root: &Path, first_visit: bool) -> Result<()> {
        let settings = crate::home::settings(root)?;
        self.load(root, Section::Discover)?;
        self.choosing_default_sources =
            first_visit && !self.basic && settings["modSourcesChosen"] != true;
        if self.choosing_default_sources {
            self.online = None;
        } else {
            self.load_online(root);
        }
        Ok(())
    }

    /// Longshot's own repository put in the builder's list at its address now, once a run per profile and builder (a
    /// player who removed it with the builder's own commands gets it back: it is built in).
    pub(super) fn ensure_longshot_mods(&mut self, root: &Path) -> Result<()> {
        let who = identity(root).ok();
        if who
            .as_ref()
            .is_some_and(|w| longshot_mods_ensured().contains(w))
        {
            return Ok(());
        }
        let missing = |screen: &Self| -> Result<Vec<Vec<OsString>>> {
            let (sources, _) = screen.run(root, &args(&["source", "list"]))?;
            let sources = sources
                .as_array()
                .context("The builder returned an unreadable repository list.")?;
            Ok(longshot_mods_commands(sources))
        };
        // (a repository being read again in the background is waited for only when there is something to change, and
        // the list is then read again: the page does not wait on the network to show what it has)
        if !missing(self)?.is_empty() {
            let _changing = super::sources::changing();
            for command in missing(self)? {
                self.run(root, &command)
                    .context("Longshot Mods could not be added to your repositories")?;
            }
        }
        if let Some(w) = who {
            longshot_mods_ensured().push(w);
        }
        Ok(())
    }

    /// The first visit's choice: GameBanana or not (Longshot Mods is built in, always on).
    fn set_default_sources(&mut self, root: &Path, gamebanana: bool) -> Result<()> {
        ensure!(
            self.choosing_default_sources,
            "Open Add mods to choose the default sources."
        );
        // (the GameBanana choice is saved whether or not Longshot Mods can be reached now: Discover's load adds it, or
        // says why it couldn't, and the next visit tries again)
        crate::home::patch_settings(root, &serde_json::json!({"modSourcesChosen": true}))?;
        // (GameBanana is the builder's, on or off for the PC: an older builder has none to turn on)
        if self.gamebanana_available {
            self.switch_gamebanana(root, gamebanana)?;
        }
        self.discover(root, false)
    }

    /// The repositories in a new order, the one at `from` moved to place `to` (the dialog's drag, its keys, or ↑ ↓):
    /// `source order` with every address. The order decides a clash: the first repository that offers a mod is used.
    pub(super) fn move_source(&mut self, root: &Path, from: usize, to: usize) -> Result<()> {
        ensure!(
            self.section == Section::Sources,
            "Open the repositories to change their order."
        );
        let mut urls = self
            .rows
            .iter()
            .map(|r| word(field(r, "url")).map(OsString::from))
            .collect::<Result<Vec<_>>>()?;
        if !super::reorder::moved(&mut urls, from, to) {
            return Ok(());
        }
        let mut command = args(&["source", "order"]);
        command.extend(urls);
        self.change(root, &command)?;
        self.select(to.min(self.rows.len().saturating_sub(1)));
        Ok(())
    }

    fn source_action(&mut self, root: &Path, action: &str, row: &Value) -> Result<()> {
        let url = word(field(row, "url"))?;
        match action {
            "up" | "down" => {
                let index = self.selection;
                let target = if action == "up" {
                    index.checked_sub(1)
                } else {
                    index.checked_add(1)
                }
                .filter(|i| *i < self.rows.len())
                .context("The repository is already at the end of the list.")?;
                self.move_source(root, index, target)?;
            }
            "refresh-source" => return self.change(root, &args(&["source", "refresh", url])),
            "remove-source" => {
                ensure!(
                    !is_longshot_mods(url),
                    "Longshot Mods is built in: it can't be removed."
                );
                self.review = Some(self.review_remove_source(row, url));
            }
            _ => bail!("Choose a repository action."),
        }
        Ok(())
    }

    /// Removing a repository, said as the builder does it (`source remove`): the list is forgotten and its mods leave
    /// Discover; mods installed from it stay and keep working, with no updates; and since a build fetches a missing mod
    /// again only from its own repository, one whose files leave the cache stops the build until it is back.
    pub(super) fn review_remove_source(&self, row: &Value, url: &str) -> Review {
        let w = &self.words;
        let host = super::view::host(url);
        Review {
            title: w.f("Remove {0}?", &[name(row)]),
            subject: name(row).to_owned(),
            subtitle: super::words::clean(host),
            args: args(&["source", "remove", url]),
            go: w.t("Remove repository"),
            parts: vec![
                Part::new(
                    w.t("WHAT HAPPENS"),
                    "list",
                    vec![
                        w.t("Its mods leave Discover, and the launcher stops reading its list."),
                        w.t("Mods you installed from it stay installed and keep working, but get no more updates."),
                        w.t("If their files are ever cleared from the cache, a build stops until you add this repository again or uninstall them."),
                    ],
                ),
                Part::new(w.t("ADDRESS"), "mono", vec![url.to_owned()]),
                Part::new(
                    String::new(),
                    "note",
                    vec![w.t("You can add it again later with this address.")],
                ),
            ],
            ..Default::default()
        }
    }

    /// Whether an off mod's switch asks first: its code waits for its warning, or it requires an unsafe permission not
    /// granted yet, which the builder refuses to turn it on without.
    pub(super) fn asks_before_on(&self, row: &Value) -> bool {
        let missing = names(&row["trust"]["unsafe"]["missing"]);
        row["trust"]["asks"] == true
            || !missing.is_empty()
                && super::trust::start_asks(row, &self.permissions, &[])
                    .iter()
                    .any(|p| missing.contains(&p.as_str()))
    }

    /// The game's warning for a mod whose code waits for the player's Accept (`installed`'s `warning`), then
    /// `allow <id> --yes --sha256 <the hash the warning was shown for>`.
    pub(super) fn review_code(&mut self, root: &Path, row: &Value) -> Result<()> {
        let asked = self.ask_code(root, row);
        if asked
            .as_ref()
            .is_err_and(|e| e.is::<super::trust::Unchecked>())
        {
            // (the mod changed since the page read it: read again, so the next try asks about what is there now)
            _ = self.after_grants(root);
        }
        asked
    }

    fn ask_code(&mut self, root: &Path, row: &Value) -> Result<()> {
        let w = self.words.clone();
        let (profile, exe) = self
            .identity
            .as_ref()
            .context("Choose a profile and game first.")?;
        // (#284's grant: allow --sha256 binds the whole mod's content, which the builder checks again; with what the
        // game would ask it for at its start, so Allow asks once)
        let more = super::trust::start_asks_in(profile, row, &self.permissions);
        // (no code of its own waits: its permissions alone)
        let code = row["trust"]["asks"] == true;
        let grant = if code {
            super::trust::BuilderGrant::from_row(root, exe, profile, row, &more, &self.permissions)?
        } else {
            super::trust::BuilderGrant::for_permissions(
                root,
                exe,
                profile,
                row,
                more,
                &self.permissions,
            )?
        };
        super::trust::unchanged(root, exe, profile, &[row])?;
        let (asked, hash) = grant.facts();
        let shown = shown_name(row);
        // (asked from an off mod's switch: the answer allows it and turns it on)
        let switch_on = (row["on"] != true).then(|| field(row, "id").to_owned());
        let go = if switch_on.is_some() {
            w.t("Allow and turn on")
        } else {
            w.t("Allow")
        };
        self.review = Some(Review {
            subject: shown.to_owned(),
            // (the title of a mod with code names it)
            subtitle: if code {
                String::new()
            } else {
                format!("{}   ·   {}", super::words::clean(shown), field(row, "id"))
            },
            title: if !code {
                w.t("Allow mod permissions?")
            } else if row["native"] == true {
                w.f("{0} brings native code", &[shown])
            } else if row["manifest"]["sites"].is_object()
                || row["manifest"]["sites"] == true
                || row["manifest"]["sites"].is_string()
                || row["manifest"]["sites"].is_array()
            {
                w.f("{0} hooks the game's code", &[shown])
            } else {
                w.f("{0} changes the game's code", &[shown])
            },
            parts: {
                let mut parts = vec![if code {
                    Part::new(
                        w.t("THE GAME'S WARNING"),
                        "text",
                        vec![field(row, "warning").to_owned()],
                    )
                } else {
                    Part::new(
                        w.t("WHAT HAPPENS"),
                        "text",
                        vec![w.t(super::trust::ASKED_AT_START)],
                    )
                }];
                if !asked.is_empty() {
                    parts.push(Part::new(
                        w.t("IT ASKS FOR"),
                        "list",
                        asked
                            .iter()
                            .map(|p| {
                                w.with_risk(
                                    w.permission(p, &self.permissions),
                                    self.permissions.risk(p).unwrap_or_default(),
                                )
                            })
                            .collect(),
                    ));
                }
                parts.push(Part::new(
                    w.t("CONTENT SHA-256"),
                    "mono",
                    vec![hash.to_owned()],
                ));
                parts
            },
            args: grant.command(),
            keep: w.t("Keep it off"),
            go,
            switch_on,
            ..Default::default()
        });
        Ok(())
    }

    /// What removing a mod would do, said first: this profile's list, and the mods of it whose manifest lists it among
    /// their dependencies. Its settings and saved data are kept. A built-in mod is never removed.
    fn review_remove(&mut self, row: &Value) -> Result<()> {
        let others = self.rows.clone();
        self.review_remove_among(row, &others)
    }

    /// Discover's Uninstall: the profile's own reading of the mod (`installed`), then Remove's review.
    fn uninstall(&mut self, root: &Path, id: &str) -> Result<()> {
        let (installed, _) = self.run(root, &args(&["installed"]))?;
        let mods = installed["mods"].as_array().cloned().unwrap_or_default();
        let row = mods
            .iter()
            .find(|m| m["id"] == id)
            .cloned()
            .context("This mod is no longer in the profile: refresh the page.")?;
        self.review_remove_among(&row, &mods)
    }

    fn review_remove_among(&mut self, row: &Value, rows: &[Value]) -> Result<()> {
        let w = self.words.clone();
        let id = field(row, "id");
        ensure!(
            row["system"] != true,
            "{}",
            w.f("{0} ships with Longshot: it cannot be removed.", &[id])
        );
        let mut said = Vec::new();
        if row["kind"] == "manual" || row["in_profile"] == false {
            said.push(w.t("Its folder is deleted from the mods folder."));
        }
        let profile = w.t("this list");
        if row["in_profile"] == true && row["on"] == true {
            said.push(w.f(
                "It is on in these profiles, which lose it: {0}.",
                &[&profile],
            ));
        } else if row["in_profile"] == true {
            said.push(w.f("These profiles list it, off: {0}.", &[&profile]));
        }
        let (mut needs, mut optional) = (Vec::new(), Vec::new());
        for other in rows {
            if other["id"] == id {
                continue;
            }
            if let Some(dep) = other["manifest"]["dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|d| d["id"] == id && d["kind"] != "incompatible")
            {
                let list = if matches!(field(dep, "kind"), "required" | "unordered") {
                    &mut needs
                } else {
                    &mut optional
                };
                list.push(field(other, "id"));
            }
        }
        if !needs.is_empty() {
            said.push(w.f(
                "These mods need it and will not load without it: {0}.",
                &[&needs.join(", ")],
            ));
        }
        if !optional.is_empty() {
            said.push(w.f(
                "These mods use it when it is there and run without it: {0}.",
                &[&optional.join(", ")],
            ));
        }
        said.push(w.t("Its settings and saved data are kept: installing it again finds them."));
        // (a mod of the profile's list by its id; a folder of mods/ the list has no entry of, by its path)
        let target = if row["in_profile"] == false {
            word(
                row["path"]
                    .as_str()
                    .or(row["folder"].as_str())
                    .filter(|p| !p.is_empty())
                    .context("This folder has no path to remove.")?,
            )?
        } else {
            word(id)?
        };
        self.review = Some(Review {
            subject: shown_name(row).to_owned(),
            title: w.f(
                "Remove {0}?",
                &[if id.is_empty() { shown_name(row) } else { id }],
            ),
            parts: vec![Part::new(w.t("WHAT HAPPENS"), "list", said)],
            ids: vec![id.to_owned()],
            args: args(&["remove", target]),
            keep: w.t("Keep it"),
            go: w.t("Remove"),
            ..Default::default()
        });
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn act_remove(&mut self, index: usize) -> Result<()> {
        let row = self.rows[index].clone();
        self.review_remove(&row)
    }

    /// Mods switched on by the builder (`enable`), one after another, then the page again.
    /// (only `enable`: switches change while the game runs, as #318 allows)
    fn switch_on(&mut self, root: &Path, ids: &[String]) -> Result<()> {
        let mut failure = None;
        for id in ids {
            let enabled = word(id).and_then(|id| self.run(root, &args(&["enable", id])));
            match enabled {
                Ok((result, _)) => {
                    self.note_switch(id, true);
                    if changes_code(&result) {
                        self.code_changed = true;
                    }
                }
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        // (the mods already switched on show, whether or not a later one was refused)
        self.reload_keeping_selection(root, Section::Installed)?;
        failure.map_or(Ok(()), Err)
    }

    pub(super) fn act(
        &mut self,
        root: &Path,
        action: &str,
        entry: &str,
        path: Option<PathBuf>,
    ) -> Result<()> {
        if action != "disk-refresh" {
            // (a change on disk does not take what the player is reading from the screen)
            self.message.clear();
            self.failed = false;
        }
        if action == "folder" {
            let dir = crate::modpacks::editing(root)?.join("mods");
            std::fs::create_dir_all(&dir)?;
            open::that_detached(dir)?;
            return Ok(());
        }
        // (opening the page asks for a builder again: one that did not answer may now)
        let open = self
            .identity
            .as_ref()
            .filter(|_| self.reach != Reach::Full && action != "installed");
        let (identity, no_version) = page_identity(root, open)?;
        let changed = self.identity.as_ref() != Some(&identity);
        if changed {
            *self = Self {
                identity: Some(identity),
                words: std::mem::take(&mut self.words),
                ..Default::default()
            };
        }
        self.reach = match (no_version, self.reach) {
            (false, _) => Reach::Full,
            (true, own @ Reach::OwnList { .. }) if action != "installed" => own,
            (true, _) => Reach::Switches,
        };
        // (whatever asks: a dropped file and a mod link come here past the page's buttons)
        if no_version && !needs_no_version(action) {
            if self.rows.is_empty() {
                self.load(root, Section::Installed)?;
            }
            bail!(self.words.t(
                "This needs a finished version of Longshot. You can turn your mods on and off here."
            ));
        }
        if changed
            && !matches!(
                action,
                "installed" | "disk-refresh" | "discover" | "open-mod" | "add" | "sources"
            )
        {
            self.load(root, Section::Installed)?;
            bail!("The active profile or game version changed. Select the mod again.")
        }
        if action == "disk-refresh" && !self.plain_installed() {
            // (a change on disk must not take a review, a page or a permission question from the player)
            return Ok(());
        }
        if action != "confirm" && action != "disk-refresh" {
            self.pending_permissions.clear();
            self.review = None;
        }
        match action {
            "disk-refresh" => return self.reload_keeping_selection(root, Section::Installed),
            "installed" => {
                self.online = None;
                self.choosing_default_sources = false;
                return self.load(root, Section::Installed);
            }
            "close-sheet" => {
                if let CatalogSource::Repository(url) = &self.catalog_source
                    && self.section == Section::Sources
                    && !self.rows.iter().any(|row| field(row, "url") == url)
                {
                    self.catalog_source = CatalogSource::All;
                }
                return self.discover(root, false);
            }
            "open-mod" => {
                ensure!(
                    crate::modpacks::editing(root)? == players::current_dir(root)?,
                    "Open the player's Mods page first."
                );
                self.query = entry.to_owned();
                self.catalog_source = CatalogSource::Repository(LONGSHOT_MODS.to_owned());
                self.discover(root, false)?;
                // Search also matches descriptions. Never select a similarly
                // named mod when the exact ID is missing or incompatible.
                self.rows.retain(|row| field(row, "id") == entry);
                self.catalog = self.rows.clone();
                self.total = self.rows.len();
                self.linked = Some(entry.to_owned());
                self.select(0);
                if self.rows.is_empty() && self.message.is_empty() && !self.basic {
                    self.message = no_release(entry);
                }
                return Ok(());
            }
            "discover" | "search" => {
                self.query = if action == "search" {
                    entry.to_owned()
                } else {
                    self.catalog_source = CatalogSource::All;
                    String::new()
                };
                return self.discover(root, action == "discover");
            }
            "default-sources" => {
                return self.set_default_sources(root, matches!(entry, "both" | "gamebanana"));
            }
            "browse-source" => {
                ensure!(self.section == Section::Discover, "Open Add mods first.");
                let index: usize = entry.parse()?;
                self.catalog_source = self
                    .catalog_sources()
                    .into_iter()
                    .nth(index)
                    .context("Choose a mod source first.")?
                    .0;
                return self.discover(root, false);
            }
            "browse-sort" => return self.sort_online(root, entry.parse()?),
            "gamebanana-enable" | "gamebanana-disable" => {
                ensure!(
                    self.section == Section::Sources,
                    "Open Manage repositories to change GameBanana."
                );
                return self.switch_gamebanana(root, action == "gamebanana-enable");
            }
            "sources" => return self.load(root, Section::Sources),
            "confirm" => {
                let downloaded = self.review.as_ref().is_some_and(|r| r.gamebanana.is_some());
                self.confirm(root)?;
                if downloaded && self.message.is_empty() {
                    self.message = self.words.t("Installed");
                }
                return Ok(());
            }
            "cancel" => return Ok(()),
            "back-to-list" => {
                self.showing_settings = false;
                return Ok(());
            }
            // (the Mods tab chosen again: out of a mod's settings and its versions at once, one action: a second would
            // find the first's busy)
            "to-top" => {
                self.showing_settings = false;
                self.showing_versions = false;
                return Ok(());
            }
            "add" => return self.add(root, path.context("Choose a mod to add.")?),
            "add-source" => return self.add_source(root, entry),
            _ if action.starts_with("online-") => return self.online_action(root, action, entry),
            _ => (),
        }
        let row = self
            .rows
            .get(self.selection)
            .context("Choose a mod first.")?
            .clone();
        if matches!(self.reach, Reach::OwnList { .. }) {
            ensure!(action == "toggle", "Choose a mod first.");
            let (profile, on) = (crate::modpacks::editing(root)?, row["on"] != true);
            match row["folder"].as_str() {
                Some(folder) => super::local::set_switch(&profile, Path::new(folder), on)?,
                None => super::local::switch_listed(&profile, &row, on)?,
            }
            let selected = self.selected_key();
            self.load(root, Section::Installed)?;
            self.reselect(selected);
            return Ok(());
        }
        if self.basic && self.section == Section::Installed {
            match action {
                "toggle" | "import" if row["loose"] == true => {
                    return self.review_loose(root, Path::new(field(&row, "folder")));
                }
                "toggle" => {
                    let folder = row["folder"]
                        .as_str()
                        .context("This mod has no profile folder.")?;
                    super::local::set_switch(
                        &crate::modpacks::editing(root)?,
                        Path::new(folder),
                        row["on"] == false,
                    )?;
                    self.changed_switch.push(field(&row, "id").to_owned());
                    let index = self.selection;
                    self.load(root, Section::Installed)?;
                    if index < self.rows.len() {
                        self.select(index);
                    }
                    return Ok(());
                }
                _ => bail!("This action needs the builder's full mod tools."),
            }
        }
        if self.section == Section::Sources {
            return self.source_action(root, action, &row);
        }
        // (on Discover, an installed mod's switch, settings and order are the profile's own reading of it)
        let row = match self.installed_row(&row) {
            Some(own)
                if self.section == Section::Discover
                    && matches!(action, "toggle" | "settings" | "allow") =>
            {
                own.clone()
            }
            _ => row,
        };
        let id = word(field(&row, "id"))?;
        match action {
            "toggle" => {
                if super::view::always_on(&row) {
                    bail!(self.words.t("This built-in mod is required: it stays on."));
                }
                if !self.shown_on(&row) && self.asks_before_on(&row) {
                    return self.review_code(root, &row);
                }
                self.code_pending = has_code(&row);
                let turns_off =
                    self.reach == Reach::Switches && row["on"] == true && row["system"] != true;
                if turns_off {
                    // (a builder that hangs must not hold the switch for an action's long limit)
                    self.deadline = Some(std::time::Instant::now() + super::builder::READ_TIMEOUT);
                }
                let switched = self.change(
                    root,
                    &args(&[
                        if row["on"] == true {
                            "disable"
                        } else {
                            "enable"
                        },
                        id,
                    ]),
                );
                // (a builder a failed build left that does not turn the mod off: the launcher does, in the list)
                if let Err(error) = &switched
                    && turns_off
                    && let Some((profile, _)) = &self.identity
                {
                    eprintln!(
                        "the builder a failed build left could not turn the mod off: {error:#}"
                    );
                    // (one the launcher does not find itself: the builder's own words say why)
                    let own = super::local::listed(profile, false)?;
                    if let Some(own) = own.iter().find(|r| r["id"] == row["id"]) {
                        super::local::switch_listed(profile, own, false)?;
                        self.load_own_list(root, false)?;
                        self.reselect(Some((row["id"].clone(), row["path"].clone())));
                        return Ok(());
                    }
                }
                if let Err(error) = &switched
                    && old_builtin_switch(&row, error)
                {
                    bail!(self.words.t(
                        "This version of Longshot cannot switch its built-in mods here. Newer versions can."
                    ));
                }
                // (turned on, a mod the game would stop at its start to ask for permissions is asked here, once, in the
                // page's review: nothing is granted until its Allow. Not while this profile's game runs: Allow would
                // be refused, so Play asks at the next start)
                if switched.is_ok()
                    && row["on"] != true
                    && self
                        .identity
                        .as_ref()
                        .is_some_and(|(profile, _)| players::ensure_paths_idle(&[profile]).is_ok())
                    && !super::trust::start_asks(&row, &self.permissions, &[]).is_empty()
                {
                    self.review_pending_permissions(root)?;
                }
                return switched;
            }
            "up" | "down" => {
                ensure!(
                    row["system"] != true,
                    "{}",
                    self.words
                        .t("Built-in mods load first and keep their place.")
                );
                self.code_pending = has_code(&row);
                return self.change(
                    root,
                    &args(&["order", id, if action == "up" { "--up" } else { "--down" }]),
                );
            }
            "remove" if self.section == Section::Discover => return self.uninstall(root, id),
            "remove" => self.review_remove(&row)?,
            // (a mod from GameBanana: its update is GameBanana's, unless a repository has one)
            "update"
                if !row["update"]["version"].is_string()
                    && super::online::Origin::of(&row).is_some() =>
            {
                return self.update_from_gamebanana(root, &row);
            }
            "install" | "update" => return self.install(root, &row, action == "update", None),
            "versions" => {
                if self.showing_versions {
                    self.showing_versions = false;
                    return Ok(());
                }
                return self.load_versions(root);
            }
            "pick-version" => {
                ensure!(!entry.is_empty(), "Choose a version.");
                // (an installed mod moves to it; one not installed is installed at it)
                let updating = self.section == Section::Installed || row["installed"].is_string();
                return self.install(root, &row, updating, Some(entry));
            }
            "unpin" => return self.change(root, &args(&["unpin", id])),
            "beta-on" | "beta-off" => {
                let on = if action == "beta-on" { "on" } else { "off" };
                self.run(root, &args(&["beta", id, on]))?;
                return self.after_beta(root, &row);
            }
            "settings" => {
                if self.showing_settings {
                    self.showing_settings = false;
                    return Ok(());
                }
                return self.load_settings(root);
            }
            "fix-dependency" => {
                match self
                    .dependency
                    .take()
                    .context("Select a mod with an unmet dependency.")?
                {
                    Dependency::Enable(ids) => return self.switch_on(root, &ids),
                    Dependency::Find(name) => {
                        self.query = word(&name)?.to_owned();
                        return self.load(root, Section::Discover);
                    }
                }
            }
            // (a mod that is on but whose code waits for its warning again)
            "allow" => return self.review_code(root, &row),
            _ => bail!("Unrecognized mod action."),
        }
        Ok(())
    }
}

/// An emulator mod as its review lists it: its name, its parts, whether it has cheats, and what it leaves out.
struct Listed {
    name: String,
    parts: Vec<&'static str>,
    cheats: bool,
    left_out: Vec<String>,
}

impl Listed {
    fn of(emu: &pick::Emu) -> Self {
        let mut parts = Vec::new();
        if emu.romfs {
            parts.push("romfs");
        }
        if emu.exefs {
            parts.push("exefs");
        }
        Self {
            name: emu.name.clone(),
            parts,
            cheats: emu.cheats,
            left_out: emu.left_out.clone(),
        }
    }
}

#[cfg(test)]
mod default_source_tests {
    use super::*;

    fn list(urls: &[&str]) -> Vec<Value> {
        urls.iter()
            .map(|url| serde_json::json!({"url": url, "name": "Some repo"}))
            .collect()
    }

    fn add() -> Vec<OsString> {
        args(&[
            "source",
            "add",
            LONGSHOT_MODS,
            "--yes",
            "--accept-key",
            LONGSHOT_MODS_KEY,
        ])
    }

    #[test]
    fn longshot_mods_is_known_at_its_address_now_and_its_former_one() {
        assert!(is_longshot_mods(LONGSHOT_MODS));
        assert!(is_longshot_mods(LONGSHOT_MODS_FORMER[0]));
        assert!(LONGSHOT_MODS.starts_with("https://releases.magicbean.dev/"));
        assert!(LONGSHOT_MODS_FORMER[0].contains("/raw/branch/main/"));
        assert!(!is_longshot_mods(
            "https://git.magicbean.dev/HumanBean/LongshotMods/raw/branch/main/longshot-repo.json"
        ));
        assert!(!is_longshot_mods(""));
    }

    #[test]
    fn longshot_mods_is_added_when_missing_and_moved_from_a_former_address() {
        assert!(longshot_mods_commands(&list(&[LONGSHOT_MODS])).is_empty());
        assert!(
            longshot_mods_commands(&list(&["https://example.org/repo.json", LONGSHOT_MODS]))
                .is_empty()
        );
        assert_eq!(
            longshot_mods_commands(&list(&["https://example.org/repo.json"])),
            vec![add()]
        );
        assert_eq!(longshot_mods_commands(&[]), vec![add()]);
        let former = LONGSHOT_MODS_FORMER[0];
        // (added first, put in the former address's place, then the former one removed: a failed add removes nothing)
        assert_eq!(
            longshot_mods_commands(&list(&[former, "https://example.org/repo.json"])),
            vec![
                add(),
                args(&[
                    "source",
                    "order",
                    LONGSHOT_MODS,
                    "https://example.org/repo.json",
                    former
                ]),
                args(&["source", "remove", former]),
            ]
        );
        assert_eq!(
            longshot_mods_commands(&list(&[
                former,
                "https://example.org/repo.json",
                LONGSHOT_MODS
            ])),
            vec![
                args(&[
                    "source",
                    "order",
                    LONGSHOT_MODS,
                    "https://example.org/repo.json",
                    former
                ]),
                args(&["source", "remove", former]),
            ],
            "both stored (an add whose reorder failed): put in the former one's place, then the former one goes"
        );
        assert_eq!(
            longshot_mods_commands(&list(&[
                LONGSHOT_MODS,
                "https://example.org/repo.json",
                former
            ])),
            vec![args(&["source", "remove", former])],
            "a removal that failed after the reorder: kept first, only the removal again"
        );
    }
}
