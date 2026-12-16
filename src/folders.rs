//! Change the location used for new work or move the existing launcher-owned data first.
pub(crate) mod mod_store;
pub(crate) mod relocate;
#[cfg(test)]
mod tests;
mod tree;

use crate::{game, home, players, storage};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Workspace,
    Versions,
    Data,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Workspace => "work",
            Self::Versions => "buildsFolder",
            Self::Data => "dataFolder",
        }
    }
    fn path(self, root: &Path, settings: &Value) -> PathBuf {
        match self {
            Self::Workspace => home::work(root, settings),
            Self::Versions => game::install_root(root, settings),
            Self::Data => home::data_folder(root, settings),
        }
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Entry {
    old: PathBuf,
    new: PathBuf,
    version: bool,
}

pub(crate) struct Change {
    pub(crate) from: PathBuf,
    pub(crate) to: PathBuf,
    root: PathBuf,
    kind: Kind,
    selection: Value,
    entries: Vec<Entry>,
}

const MOVE_RECEIPT: &str = "pending-folder-change.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct Publication {
    stage: PathBuf,
    entries: Vec<Entry>,
    shortcuts: Vec<game::ShortcutMove>,
    caches: Vec<PathBuf>,
    old_data: PathBuf,
    destination: PathBuf,
}

impl Publication {
    fn publish(&self, root: &Path, recovering: bool) -> Result<()> {
        ensure!(
            self.stage
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with(".longshot-move-"))
                && self.stage.parent() == Some(self.destination.as_path())
                && players::is_dir(&self.stage)
                && tree::absolute(&self.stage)? == self.stage,
            "Reconnect the staged folder move."
        );
        if recovering {
            let affected: Vec<_> = self
                .entries
                .iter()
                .flat_map(|entry| [entry.old.as_path(), entry.new.as_path()])
                .collect();
            players::ensure_paths_idle(&affected)?;
        }
        for (index, entry) in self.entries.iter().enumerate() {
            let staged = self.stage.join(index.to_string());
            let parent = entry.new.parent().context("Invalid destination folder.")?;
            ensure!(
                entry.new.starts_with(&self.destination) && tree::absolute(parent)? == parent,
                "The destination changed. Restore it before continuing."
            );
            let pending = tree::exists(&staged)?;
            let copy = if pending { &staged } else { &entry.new };
            ensure!(
                players::is_dir(copy) && tree::absolute(copy)? == *copy,
                "Reconnect the destination of the interrupted move."
            );
            if recovering {
                ensure!(
                    tree::same(
                        &entry.old,
                        copy,
                        &entry.old,
                        &entry.new,
                        &self.entries,
                        entry.version && !pending,
                        &AtomicBool::new(false)
                    )?,
                    "The original or staged data changed. Both copies have been kept."
                );
            }
            if pending {
                fs::create_dir_all(parent)?;
                crate::fsx::rename_new(&staged, &entry.new)?;
            }
            if entry.version {
                game::record_moved_version(root, &entry.new)?;
            }
        }
        for cache in &self.caches {
            mod_store::repoint(cache, &self.old_data, &self.destination)?;
        }
        Ok(())
    }
}

/// Finish the recorded publication while keeping every original directory intact.
/// Returns any non-fatal Steam shortcut warnings so startup callers can inform the player (#456 F2).
pub(crate) fn resume_move(root: &Path) -> Result<Vec<String>> {
    let receipt = root.join(MOVE_RECEIPT);
    if !tree::exists(&receipt)? {
        return Ok(Vec::new());
    }
    let _lease = game::move_lease(root)?;
    ensure!(
        fs::symlink_metadata(&receipt)?.is_file(),
        "Invalid pending folder move."
    );
    finish_move(root, &receipt, true)
}

fn finish_move(root: &Path, receipt: &Path, recovering: bool) -> Result<Vec<String>> {
    let change = home::read_json(receipt)?;
    let key = change["key"]
        .as_str()
        .context("Missing folder setting in move receipt.")?;
    ensure!(
        matches!(key, "dataFolder" | "buildsFolder" | "work"),
        "Unknown folder setting in move receipt."
    );
    let current = home::settings(root)?;
    ensure!(
        current[key] == change["before"] || current[key] == change["after"],
        "The folder setting changed after the interrupted move."
    );
    // A move an earlier launcher started rewrote its version list. Versions carry their
    // records with their folders now, so only a list not yet migrated needs it.
    let legacy = root.join(game::registry::LEGACY);
    let registry = if !change["registryAfter"].is_null()
        && !root.join(game::registry::LIBRARY).try_exists()?
    {
        let registry = game::registry::read(root, game::registry::LEGACY)?;
        ensure!(
            registry == change["registryBefore"] || registry == change["registryAfter"],
            "The version list changed after the interrupted move."
        );
        Some(registry)
    } else {
        None
    };
    let publication: Option<Publication> = serde_json::from_value(change["publication"].clone())?;
    if let Some(publication) = &publication {
        publication.publish(root, recovering)?;
    }
    for path in change["destinations"]
        .as_array()
        .context("Missing move destinations.")?
    {
        let path = Path::new(path.as_str().context("Invalid move destination.")?);
        ensure!(
            path.is_absolute() && players::is_dir(path) && tree::absolute(path)? == path,
            "Reconnect the destination of the interrupted folder move: {}",
            home::display(path)
        );
    }
    if registry
        .as_ref()
        .is_some_and(|value| value != &change["registryAfter"])
    {
        home::write_json(&legacy, &change["registryAfter"])?;
    }
    save_selection(root, key, &change["after"])?;
    // Retarget Steam shortcuts after save_selection commits the new folder so instance_id
    // resolves the moved version's real registered ID rather than creating a temporary ID under
    // the old dataFolder (#456 F1). Failures stay non-fatal so MOVE_RECEIPT is still cleared.
    let mut warnings = Vec::new();
    if let Some(publication) = &publication {
        for shortcut in &publication.shortcuts {
            if let Err(error) = shortcut.retarget(root, true) {
                warnings.push(format!("{error:#}"));
            }
        }
    }
    fs::remove_file(receipt)?;
    if let Some(publication) = publication {
        let _ = fs::remove_dir(publication.stage); // Only remove an empty stage.
    }
    Ok(warnings)
}

/// Replace any earlier entry for the same folder and append the plain-spelling path
/// to a settings history: a saved setting and the folder it resolves to can be
/// spelled differently, and both spellings must land in the same slot (#479 review).
/// "Same folder" is decided by Path equality, componentwise: entries differing only
/// in interior `.` segments or separators are aliases of one entry, and no note can
/// carry either spelling, so collapsing them can never drop a live match
/// (#479 review round 32). No cap trim here — `remember_replaced` trims once per
/// retirement, after every spelling of the folder has collapsed, so a stale alias
/// cannot have its slot taken by an unrelated root while it still holds headroom
/// (#479 review round 33).
fn remember_candidate(history: &mut Vec<Value>, path: &Path) -> Result<()> {
    let stored = crate::fsx::plain(path);
    history.retain(|old| match old.as_str() {
        Some(spread) => Path::new(spread) != stored.as_ref(),
        None => true,
    });
    history.push(serde_json::to_value(stored.as_ref())?);
    Ok(())
}

/// A spelling an install's own note can carry: `fs::canonicalize` whenever the last
/// component exists and is not a link, because install-time reservation canonicalized
/// the whole folder, on-disk case included. When the last component is a link or
/// does not exist, or when canonicalization fails, claim the folder by name instead:
/// canonicalized parent, the component spelled as the setting spelled it, never
/// followed through the link, so a folder someone replaced with a link still claims
/// the folder its setting names rather than the link's current target
/// (#479 review round 28). This is the folder's spelling as it reports itself *now*;
/// a note written before a rename can carry the older spelling the setting still
/// holds, and `remember_replaced` records that one too (round 30). History entries
/// are matched against notes lexically, so they store claimed spellings (round 26).
fn claimed_spelling(path: &Path) -> PathBuf {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_symlink() => match fs::canonicalize(path) {
            Ok(real) => real,
            Err(_) => claim_named_folder(path),
        },
        _ => claim_named_folder(path),
    }
}

fn claim_named_folder(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) => {
            let parent = match fs::canonicalize(parent) {
                Ok(real) => real,
                Err(_) => claimed_spelling(parent),
            };
            match path.file_name() {
                Some(name) => parent.join(name),
                None => parent,
            }
        }
        None => path.to_path_buf(),
    }
}

/// Whether a path is spelled the way a note could have been written: absolute, with
/// no `.` or `..` segments, since install-time canonicalization left neither in any
/// note (#479 review round 30). Interior `.` segments are invisible to
/// `components()`, so what gets stored is the rebuilt, dot-free path (round 31).
fn note_spelling_possible(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|c| {
            matches!(
                c,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
}

/// Record a Versions root this launcher replaced, refusing it only when the very
/// spelling this writer would store is the folder the reclaim scan always holds:
/// the history is matched lexically, so another spelling of that folder is a
/// needed entry and the same spelling is a dead slot (#479 review rounds 19-22).
/// Each stored candidate is refused on exactly that rule (rounds 26, 31). A folder
/// renamed (or linked over) since its installs carries notes in its older
/// spelling, which the saved setting preserves and the folder itself no longer
/// reports; when that spelling is one a note could have carried, it gets its own
/// entry alongside the claimed one, rebuilt without interior dots so the same
/// folder cannot spend two slots on the same spelling (round 30).
fn remember_replaced(history: &mut Vec<Value>, root: &Path, path: &Path) -> Result<bool> {
    let claimed = claimed_spelling(path);
    let stored = crate::fsx::plain(claimed.as_path());
    let held = root.join("versions");
    let mut recorded = false;
    if stored.as_ref() != held.as_path() {
        remember_candidate(history, stored.as_ref())?;
        recorded = true;
    }
    if note_spelling_possible(path) {
        let rebuilt = path.components().collect::<PathBuf>();
        let named = crate::fsx::plain(&rebuilt);
        if named.as_ref() != stored.as_ref() && named.as_ref() != held.as_path() {
            remember_candidate(history, named.as_ref())?;
            recorded = true;
        }
    }
    if recorded {
        history.drain(..history.len().saturating_sub(64));
    }
    Ok(recorded)
}

fn save_selection(root: &Path, key: &str, selection: &Value) -> Result<()> {
    let mut patch = json!({(key): selection});
    if key == "dataFolder" {
        patch["buildsFolder"] = Value::Null;
    }
    // Remember every Versions root this launcher replaces, moved contents or not:
    // reclaim must still recognize build outputs recorded there after the installs
    // move on or get deleted (#479 review, F8). This one hook covers every way the
    // setting can change: leaving contents in place, resetting to Default, a staged
    // move (its completion and its receipt replay both run here), and a data move
    // that clears a chosen Versions folder, which counts as replacing it too.
    // Entries store the claimed spelling, plus the setting's own spelling when a
    // note could have been written under it (rounds 26, 30). The history is
    // Versions-typed on purpose: the parents a data or cache move parks are not
    // our Versions roots, and treating them as such would let another launcher's
    // cache inside a former folder of ours read as ours.
    if key == "buildsFolder" || key == "dataFolder" {
        let settings = home::settings(root)?;
        // A receipt replay, a re-choosing of the current data folder, a reset to
        // Default that lands on the same effective folder, and a settings rewrite
        // that only respells the folder all reach this hook without replacing the
        // derived library. The scan set is computed from the settings once this
        // change lands, so "not replaced" means "the same folder is still held",
        // however it is spelled (#479 review rounds 20-23).
        let mut after = settings.clone();
        if let Some(changes) = patch.as_object() {
            for (name, value) in changes {
                after[name] = value.clone();
            }
        }
        let active = home::data_folder(root, &after).join("versions");
        let previous = settings["buildsFolder"].as_str();
        let replaced = match key {
            "buildsFolder" => previous.filter(|was| selection.as_str() != Some(was)),
            _ => previous,
        };
        let mut history = settings["versionsHistory"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut replaced_any = false;
        // install_root ignores a blank saved card, and a blank resolved against the
        // launcher home would claim the home itself as a retired Versions library
        // (#479 review round 24).
        if let Some(previous) = replaced.filter(|was| !was.trim().is_empty()) {
            // install_root resolves a relative saved card under the launcher home,
            // and cache notes carry absolute paths: the history must store the
            // absolute spelling or the entry can never match a note (#479 review
            // round 23). Refuse only cards the scan still holds after the change,
            // in the very spelling it holds them: the new selection's install root
            // is part of that set, so respelling the same folder records nothing,
            // while a plain spelling the scan lacks still lands (rounds 22, 25).
            let card = if Path::new(previous).is_absolute() {
                PathBuf::from(previous)
            } else {
                root.join(previous)
            };
            let kept = [
                root.join("versions"),
                active.clone(),
                game::install_root(root, &after),
            ];
            let stored = crate::fsx::plain(&card);
            if !kept.iter().any(|held| stored.as_ref() == held.as_path()) {
                replaced_any |= remember_replaced(&mut history, root, &card)?;
            }
        }
        if key == "dataFolder" {
            // The derived Versions library rides with the data folder, so its
            // base is replaced even when nothing was carried and only this
            // hook runs (#479 review round 19).
            let base = home::data_folder(root, &settings).join("versions");
            if base != active {
                replaced_any |= remember_replaced(&mut history, root, &base)?;
            }
        }
        if replaced_any {
            patch["versionsHistory"] = Value::Array(history);
        }
    }
    home::patch_settings(root, &patch)
}

impl Change {
    pub(crate) fn prepare(home: &Path, key: &str, selected: Option<&Path>) -> Result<Self> {
        let kind = match key {
            "work" => Kind::Workspace,
            "buildsFolder" => Kind::Versions,
            "dataFolder" => Kind::Data,
            _ => bail!("Unknown folder setting."),
        };
        let mut settings = home::settings(home)?;
        let from = tree::absolute(&kind.path(home, &settings))?;
        // (saved in its plain spelling: tree::absolute's is fs::canonicalize's, \\?\X:\... on
        // Windows, and the build files folder goes on to longshot-builder, whose clang can't
        // read a verbatim path (#297); the folders compared below are each canonicalized again)
        let selection = match selected {
            Some(path) => {
                // Settings are JSON, so a chosen name must survive it. Linux encodes folder
                // names as bytes, and the picker can return one that is not UTF-8; json!
                // would panic on that path, so it is refused with a plain notice instead
                // (#479 review). plain() can borrow, so the absolute path is a real binding.
                let absolute = tree::absolute(path)?;
                match crate::fsx::plain(&absolute).to_str() {
                    Some(text) => json!(text),
                    None => bail!(
                        "That folder's name cannot be saved. Choose a folder with a plain-text name."
                    ),
                }
            }
            None => Value::Null,
        };
        settings[key] = selection.clone();
        let to = tree::absolute(&kind.path(home, &settings))?;
        if tree::exists(&to)? {
            ensure!(players::is_dir(&to), "Choose a regular folder.");
        }
        let mut plan = Self {
            from,
            to,
            root: home.into(),
            kind,
            selection,
            entries: vec![],
        };
        plan.validate_location(&settings)?;
        plan.entries = plan.current_entries()?;
        Ok(plan)
    }

    pub(crate) fn has_data(&self) -> bool {
        !self.entries.is_empty() && (self.from != self.to || self.kind == Kind::Data)
    }

    /// The runtime spelling this change leaves in settings, before any resolution.
    fn saved_target(&self, settings: &Value) -> PathBuf {
        let mut merged = settings.clone();
        merged[self.kind.key()] = self.selection.clone();
        self.kind.path(&self.root, &merged)
    }

    fn validate_location(&self, settings: &Value) -> Result<()> {
        if self.kind == Kind::Versions {
            // Judge the destination as settings will hold it, before anything resolves,
            // and even when source and destination are the same place: resolve_path
            // canonicalizes a link away, so a reset onto a default folder that became a
            // link would pass as a no-op yet leave the runtime path a link, where
            // discovery refuses to look and new builds refuse to write (#479 review).
            if let Ok(meta) = fs::symlink_metadata(self.saved_target(settings)) {
                ensure!(
                    !storage::is_link(&meta),
                    "That folder is a link to somewhere else. Choose a real folder."
                );
            }
        }
        if self.from == self.to {
            return Ok(());
        }
        let home = tree::absolute(&self.root)?;
        if self.kind == Kind::Data {
            return self.validate_data_target(&home, settings);
        }
        // A library may contain unrelated folders. The ledger and profiles, game inputs and
        // the other folder setting must never become storage for a version or workspace.
        let spaces = storage::protected_paths(&self.root)?;
        let other = match self.kind {
            Kind::Workspace => Kind::Versions.path(&self.root, settings),
            Kind::Versions | Kind::Data => Kind::Workspace
                .path(&self.root, settings)
                .join("longshot-builder"),
        };
        let actual = if self.kind == Kind::Workspace {
            self.to.join("longshot-builder")
        } else {
            self.to.clone()
        };
        if self.kind == Kind::Versions {
            // Only folders this launcher owns may become active. Its default libraries are
            // its own by membership, but only when they are real directories: upstream
            // already refuses a default library that is a link, so a link to somewhere
            // else never earns the exemption. Any other folder must hold only installs
            // this launcher can trace to its own records; a folder holding an install it
            // cannot trace is refused, which is where another launcher's builds would
            // otherwise enter our lists and removal paths. (#479 review)
            let derived = home::data_folder(&self.root, settings).join("versions");
            let default_target = [self.root.join("versions"), derived].iter().any(|base| {
                fs::symlink_metadata(base)
                    .is_ok_and(|meta| meta.is_dir() && !storage::is_link(&meta))
                    && (*base == actual || fs::canonicalize(base).is_ok_and(|b| b == actual))
            });
            if !default_target {
                // The ledger is read once for the whole folder: a library full of installs
                // must not reread and reparse every record for every child (#479 review).
                let ledger = game::read_ledger(&self.root);
                match fs::read_dir(&actual) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("Could not look at {}.", home::display(&actual))
                        });
                    }
                    Ok(children) => {
                        for child in children {
                            let folder = child?.path();
                            match fs::symlink_metadata(&folder) {
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                    continue;
                                }
                                Err(error) => {
                                    return Err(error).with_context(|| {
                                        format!("Could not inspect {}.", home::display(&folder))
                                    });
                                }
                                Ok(meta) if storage::is_link(&meta) => continue,
                                Ok(meta) if !meta.is_dir() => continue,
                                Ok(_) => {}
                            }
                            if let Some(token) = game::marker_token(&folder)? {
                                if !ledger.owns(&token, &folder) {
                                    bail!(
                                        "This folder holds versions another launcher owns. Choose another folder."
                                    );
                                }
                            } else if game::holds_builder(&folder)? {
                                bail!(
                                    "This folder already holds game installs. Choose an empty folder, or one holding only this launcher's installs."
                                );
                            }
                        }
                    }
                }
            }
        }
        ensure!(
            actual != home && !home.starts_with(&actual),
            "Choose a folder outside the launcher’s own files."
        );
        for private in [
            "profiles",
            "save-backups",
            "version-locations",
            "logs",
            "builder-data",
        ] {
            ensure!(
                !overlap(&actual, &home.join(private)),
                "Choose a folder outside the launcher’s private data."
            );
        }
        let data = tree::absolute(&home::data_folder(&self.root, settings))?;
        for private in ["profiles", "mods"] {
            ensure!(
                !overlap(&actual, &data.join(private)),
                "Choose a folder outside installed mods and profiles."
            );
        }
        ensure!(
            !overlap(&actual, &tree::absolute(&other)?),
            "Keep installed versions and the cache in separate folders."
        );
        for path in spaces
            .iter()
            .chain(game::managed_folders(&self.root)?.iter())
        {
            if let Ok(path) = tree::absolute(path) {
                // A pre-existing library can contain managed builds. Their parent is a valid new library.
                ensure!(
                    !actual.starts_with(&path)
                        && !(self.kind == Kind::Workspace && path.starts_with(&actual)),
                    "Choose a folder outside existing versions, profiles and game inputs."
                );
            }
        }
        Ok(())
    }

    fn validate_data_target(&self, control: &Path, settings: &Value) -> Result<()> {
        // Moving back to the original home is supported. Only the owned children
        // below it are destinations; settings, locks, logs and workspace stay put.
        ensure!(
            self.to == home::data_folder(control, &Value::Null)
                || self.to == control
                || !control.starts_with(&self.to),
            "Choose a folder outside the launcher’s parent folders."
        );
        let cache = tree::absolute(&home::work(control, settings))?;
        for dest in [
            self.to.join("profiles"),
            self.to.join("versions"),
            self.to.join("mods"),
        ] {
            ensure!(
                !overlap(&dest, &cache),
                "Keep the data folder and cache in separate folders."
            );
            ensure!(
                !tree::exists(&dest)? || tree::absolute(&dest)? == dest && players::is_dir(&dest),
                "The destination contains a linked or invalid data folder."
            );
        }
        ensure!(
            !self.to.starts_with(&cache),
            "Choose a data folder outside the cache."
        );
        if self.to != control {
            for path in [
                "profiles",
                "versions",
                "logs",
                "save-backups",
                "builder-data",
                "version-locations",
            ] {
                ensure!(
                    !self.to.starts_with(control.join(path)),
                    "Choose a separate data folder."
                );
            }
        }
        let target_profiles = self.to.join("profiles");
        ensure!(
            !tree::exists(&target_profiles)? && !tree::exists(&self.to.join("mods"))?,
            "This location already contains profiles or mods. Choose another folder to keep both sets of data."
        );
        for old in [
            self.from.join("profiles"),
            self.from.join("mods"),
            self.from.join("versions"),
        ] {
            ensure!(!self.to.starts_with(old), "Choose a separate data folder.");
        }
        for protected in storage::protected_paths(&self.root)?
            .into_iter()
            .chain(game::managed_folders(&self.root)?)
        {
            if let Ok(actual) = tree::absolute(&protected) {
                ensure!(
                    !self.to.starts_with(&actual),
                    "Choose a folder outside existing game files."
                );
            }
        }
        Ok(())
    }

    fn current_entries(&self) -> Result<Vec<Entry>> {
        if self.kind == Kind::Workspace {
            let folder = self.from.join("longshot-builder");
            if !tree::exists(&folder)? {
                return Ok(vec![]);
            }
            ensure!(
                players::is_dir(&folder),
                "The builder workspace is linked or is not a directory."
            );
            if !tree::has_workspace_data(&folder)? {
                return Ok(vec![]);
            }
            return Ok(vec![Entry {
                old: folder,
                new: self.to.join("longshot-builder"),
                version: false,
            }]);
        }
        let mut result = Vec::new();
        let mut folders = game::managed_folders(&self.root)?;
        let data_versions = self.to.join("versions");
        folders.sort_by_key(|path| (path.parent() != Some(data_versions.as_path()), path.clone()));
        let mut names = HashSet::new();
        for folder in folders {
            let old = tree::absolute(&folder)?;
            if self.kind == Kind::Versions && old.parent() != Some(self.from.as_path()) {
                continue;
            }
            let name = old.file_name().context("Invalid version directory.")?;
            let parent = if self.kind == Kind::Data {
                self.to.join("versions")
            } else {
                self.to.clone()
            };
            let mut new = parent.join(name);
            for suffix in 2.. {
                if names.insert(new.clone()) {
                    break;
                }
                new = parent.join(format!("{}.instance-{suffix}", name.to_string_lossy()));
            }
            if old != new {
                result.push(Entry {
                    old,
                    new,
                    version: true,
                });
            }
        }
        if self.kind == Kind::Data && self.from != self.to {
            let mods = self.from.join("mods");
            let builder_mods =
                home::work(&self.root, &home::settings(&self.root)?).join("longshot-builder/mods");
            if tree::exists(&mods)? || tree::exists(&builder_mods)? {
                result.push(Entry {
                    old: mods,
                    new: self.to.join("mods"),
                    version: false,
                });
            }
            let old = self.from.join("profiles");
            if tree::exists(&old)? {
                ensure!(
                    players::is_dir(&old) && tree::absolute(&old)? == old,
                    "The active profiles folder is linked or invalid."
                );
                result.push(Entry {
                    old,
                    new: self.to.join("profiles"),
                    version: false,
                });
            }
        }
        Ok(result)
    }

    fn validate_entries(&self) -> Result<()> {
        let protected = storage::protected_paths(&self.root)?;
        for Entry { old, new, .. } in &self.entries {
            ensure!(
                !overlap(old, new),
                "Choose separate source and destination folders."
            );
            ensure!(
                !tree::exists(new)?,
                "{} already exists. Select another location or keep the existing data.",
                home::display(new)
            );
            for path in &protected {
                if let Ok(path) = tree::absolute(path) {
                    ensure!(
                        !overlap(old, &path) && !overlap(new, &path),
                        "A version or game source at {} must stay where it is.",
                        home::display(&path)
                    );
                }
            }
        }
        Ok(())
    }

    fn mod_caches(&self, cache: &Path, data: &Path, settings: &Value) -> Result<Vec<PathBuf>> {
        let mut mod_caches = Vec::new();
        players::ensure_paths_idle(&[cache])?;
        mod_store::ensure(cache, data)?;
        mod_caches.push(cache.to_owned());
        // A previously used cache can still be selected again. Retarget its
        // existing alias only when it actually points into this data folder.
        let store = fs::canonicalize(data.join("mods"))?;
        let default_work = home::work(&self.root, &Value::Null);
        for path in settings["earlierWork"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(Path::new)
            .chain(std::iter::once(default_work.as_path()))
        {
            let earlier = path.join("longshot-builder");
            if earlier.is_absolute()
                && !mod_caches.contains(&earlier)
                && fs::symlink_metadata(earlier.join("mods")).is_ok_and(|m| storage::is_link(&m))
                && fs::canonicalize(earlier.join("mods")).is_ok_and(|path| path == store)
            {
                players::ensure_paths_idle(&[&earlier])?;
                mod_caches.push(earlier);
            }
        }
        Ok(mod_caches)
    }

    pub(crate) fn apply(&self, move_existing: bool, cancelled: &AtomicBool) -> Result<String> {
        tree::running(cancelled)?;
        let settings = home::settings(&self.root)?;
        ensure!(
            tree::absolute(&self.kind.path(&self.root, &settings))? == self.from,
            "The configured folder changed. Review the locations again."
        );
        self.validate_location(&settings)?;
        let save = || save_selection(&self.root, self.kind.key(), &self.selection);
        let cache = home::work(&self.root, &settings).join("longshot-builder");
        let data = home::data_folder(&self.root, &settings);
        let _lease = game::move_lease(&self.root)?;
        ensure!(
            !tree::exists(&self.root.join(MOVE_RECEIPT))?,
            "Restart the launcher to finish the previous folder move."
        );
        if self.kind == Kind::Workspace
            && self.from != self.to
            && tree::exists(&cache.join("mods"))?
        {
            players::ensure_paths_idle(&[&cache])?;
            mod_store::ensure(&cache, &data)?;
        }
        if self.kind != Kind::Data && (self.from == self.to || !move_existing) {
            if self.kind == Kind::Workspace
                && self.from != self.to
                && tree::exists(&data.join("mods"))?
            {
                mod_store::ensure(&self.to.join("longshot-builder"), &data)?;
            }
            save()?;
            return Ok("Folder updated.".into());
        }
        ensure!(
            self.current_entries()? == self.entries,
            "The contents changed. Review the move again."
        );
        ensure!(
            self.kind != Kind::Data || move_existing || self.entries.is_empty(),
            "Move existing launcher data or keep the current folder."
        );
        let move_mods = self.kind == Kind::Data
            && self
                .entries
                .iter()
                .any(|entry| entry.old == self.from.join("mods"));
        if self.entries.is_empty() {
            save()?;
            return Ok("Folder updated.".into());
        }
        let affected: Vec<_> = self
            .entries
            .iter()
            .flat_map(|entry| [entry.old.as_path(), entry.new.as_path()])
            .collect();
        players::ensure_paths_idle(&affected)?;
        self.validate_entries()?;
        let mod_caches = if move_mods {
            self.mod_caches(&cache, &data, &settings)?
        } else {
            Vec::new()
        };
        fs::create_dir_all(&self.to)?;
        ensure!(
            tree::absolute(&self.to)? == self.to,
            "The destination changed. Choose it again."
        );
        // Staging happens at the destination and retirement beside each source.
        // Remember those parents before creating either kind of recovery folder.
        let parents = self
            .entries
            .iter()
            .filter_map(|entry| entry.old.parent())
            .chain(std::iter::once(self.to.as_path()));
        let mut history = settings["moveParents"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for parent in parents {
            let path = serde_json::to_value(parent)?;
            history.retain(|old| *old != path);
            history.push(path);
        }
        history.drain(..history.len().saturating_sub(64));
        // Only untyped parked-move parents are recorded here. The Versions-typed
        // history reclaim reads is written by save_selection when the selection
        // commits, which a cancelled copy never reaches: staging a history entry
        // would spend a capped slot on a folder that never changed (#479 review
        // round 25). A staged move's replaced roots still land there, because its
        // completion and its receipt replay both run that hook.
        let patch = json!({"moveParents": history});
        home::patch_settings(&self.root, &patch)?;
        let stage = tempfile::Builder::new()
            .prefix(".longshot-move-")
            .tempdir_in(&self.to)?;
        let mut quiet = |_| {};
        let mut copies = tree::Copies::new(&mut quiet);
        for (index, Entry { old, new, .. }) in self.entries.iter().enumerate() {
            let copied = stage.path().join(index.to_string());
            tree::copy(old, &copied, new, &self.entries, cancelled, &mut copies)
                .with_context(|| format!("Could not copy {}.", home::display(old)))?;
            ensure!(
                tree::same(old, &copied, old, new, &self.entries, false, cancelled)?,
                "Files changed during the move. The original folder has been kept."
            );
        }
        tree::running(cancelled)?;
        players::ensure_paths_idle(&affected)?;
        ensure!(
            self.current_entries()? == self.entries,
            "The contents changed. Try the move again."
        );
        self.validate_entries()?;
        let mut shortcuts = Vec::new();
        for entry in self.entries.iter().filter(|e| e.version) {
            game::check_move_record(&self.root, &entry.new)?;
            let moved = if self.kind == Kind::Data {
                game::shortcuts_to_move_data(
                    &self.root,
                    &entry.old,
                    &entry.new,
                    &self.to.join("profiles"),
                )?
            } else {
                game::shortcuts_to_move(&self.root, &entry.old, &entry.new)?
            };
            shortcuts.extend(moved);
        }
        tree::running(cancelled)?;
        let receipt = self.root.join(MOVE_RECEIPT);
        ensure!(
            !tree::exists(&receipt)?,
            "Restart the launcher to finish the previous folder move."
        );
        // The stage and the originals remain available until the receipt is consumed.
        // A crash on either side of any rename is distinguishable by the staged entry.
        let planned = json!({
                "key": self.kind.key(), "before": settings[self.kind.key()], "after": self.selection,
                "destinations": self.entries.iter().map(|entry| &entry.new).collect::<Vec<_>>(),
                "publication": {
                    "stage": stage.path(), "entries": self.entries, "shortcuts": shortcuts,
                    "caches": mod_caches, "old_data": data, "destination": self.to
                }
        });
        let stage_path = stage.keep();
        home::write_json(&receipt, &planned).with_context(|| {
            format!(
                "Could not record the move. Verified copies are in {}.",
                home::display(&stage_path)
            )
        })?;
        let shortcut_warnings = finish_move(&self.root, &receipt, false).context(
            "Restart the launcher to finish the pending folder move. Original data has been kept.",
        )?;
        // Windows refuses to rename a folder while a file below it is open, so the builder locks held
        // since the copy would keep every original from being parked. Settings already name the new
        // folder; a builder that opens an old lock again makes the rename fail and keeps the original.
        #[cfg(windows)]
        drop(copies);
        // Keep the completed destination even if a third party changes or locks an original
        // after publication. Never delete the previous copy before verifying its contents.
        let mut retained = Vec::new();
        for Entry { old, new, version } in &self.entries {
            match retire(old, new, *version, &self.entries) {
                Ok(()) if *version => game::forget_moved_version(&self.root, old),
                Ok(()) => (),
                Err(e) => retained.push(format!("{} ({e:#})", home::display(old))),
            }
        }
        let mut notes = Vec::new();
        if !retained.is_empty() {
            notes.push(format!("Original data was kept: {}", retained.join(", ")));
        }
        notes.extend(shortcut_warnings);
        Ok(if notes.is_empty() {
            format!("Data moved to {}.", home::display(&self.to))
        } else {
            format!("The new folder is active. {}", notes.join(" "))
        })
    }
}

use crate::fsx::overlaps as overlap;

fn retire(old: &Path, new: &Path, version: bool, entries: &[Entry]) -> Result<()> {
    let parent = old.parent().context("Missing source folder.")?;
    let hold = tempfile::Builder::new()
        .prefix(".longshot-previous-")
        .tempdir_in(parent)?;
    let parked = hold
        .path()
        .join(old.file_name().context("Invalid source folder.")?);
    crate::fsx::rename_new(old, &parked)?;
    // From now on, errors must leave the original recoverable, including an unexpected exit.
    let holding = hold.keep();
    let verified = tree::same(
        &parked,
        new,
        old,
        new,
        entries,
        version,
        &AtomicBool::new(false),
    );
    if !matches!(verified, Ok(true)) {
        crate::fsx::rename_new(&parked, old)
            .with_context(|| format!("The original was kept in {}.", home::display(&parked)))?;
        fs::remove_dir(holding)?;
        verified?;
        bail!("The source changed during the move.");
    }
    fs::remove_dir_all(&holding)
        .with_context(|| format!("The remaining original is in {}.", home::display(&holding)))
}
