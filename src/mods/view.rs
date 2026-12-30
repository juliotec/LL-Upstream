//! What the page shows of the builder's documents: each row, the selected mod's lines, and the list's notes. Every fact is
//! the builder's (`installed`, `resolve`, `search`, `details`, `permissions`); only the words are the launcher's.
use super::{
    CatalogSource, Dependency, Part, Reach, Screen, Section,
    builder::{args, field, name, names, word},
};
use crate::{MainWindow, ModRow, Mods, RepoCard};
use anyhow::{Context, Result};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{ffi::OsString, path::Path};

/// Its name: the manifest's, else its folder's (an owner in front, `local/FastText`, left out).
pub(super) fn shown_name(row: &Value) -> &str {
    if let Some(name) = row["manifest"]["name"].as_str().filter(|s| !s.is_empty()) {
        return name;
    }
    let all = name(row);
    all.rsplit('/').next().unwrap_or(all)
}

/// The first letters of a name's first two words, in capitals.
pub(super) fn initials(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

/// On at the next start: switched on, and its code not waiting for its warning.
pub(super) fn on(row: &Value) -> bool {
    row["on"] == true && row["trust"]["asks"] != true
}

/// A mod that asks to load last (its manifest's `order`): the builder keeps it below the others.
pub(super) fn loads_last(row: &Value) -> bool {
    field(&row["manifest"], "order") == "last"
}

/// A built-in mod: Longshot's own, accepted and granted what it lists (the builder's `native` and `build.code` of
/// `system` say how it ships, not a risk the player takes).
fn builtin(row: &Value) -> bool {
    row["system"] == true
}

/// A built-in mod the game always loads: the builder's `required`. The launcher keeps no list of its own. (A manifest's
/// `enabled = "always"` only says it is on in a game with no mods of the player's too: its switch is the player's.)
pub(super) fn always_on(row: &Value) -> bool {
    builtin(row) && row["required"] == true
}

fn native(row: &Value) -> bool {
    row["native"] == true && !builtin(row)
}

fn unsafe_tier(row: &Value) -> bool {
    !builtin(row) && !names(&row["trust"]["unsafe"]["required"]).is_empty()
        || native(row)
        || is_sites(&row["manifest"]["sites"])
}

fn is_sites(sites: &Value) -> bool {
    match sites {
        Value::Bool(b) => *b,
        Value::Object(_) | Value::Array(_) | Value::String(_) => true,
        _ => false,
    }
}

pub(super) fn has_code(row: &Value) -> bool {
    !builtin(row) && row["code_hash"].is_string()
        || row["build"]["code"].as_str().is_some_and(|c| c != "none")
}

fn count(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

fn required(dep: &Value) -> bool {
    matches!(field(dep, "kind"), "required" | "unordered")
}

impl Screen {
    /// The profile's own reading of a row's mod: the row itself on Installed, `installed`'s entry on Discover.
    pub(super) fn installed_row<'a>(&'a self, row: &'a Value) -> Option<&'a Value> {
        match self.section {
            Section::Installed if !row.is_null() => Some(row),
            Section::Discover => self
                .profile_mods
                .iter()
                .find(|m| m["id"] == row["id"] && !row["id"].is_null()),
            _ => None,
        }
    }

    pub(super) fn selected(&self) -> &Value {
        self.rows.get(self.selection).unwrap_or(&Value::Null)
    }

    /// A line saying what a mod is, for the row.
    fn describe(&self, row: &Value) -> String {
        let m = &row["manifest"];
        let c = &row["content"];
        let key = if native(row) {
            "Brings native code that the build compiles into the game."
        } else if is_sites(&m["sites"]) {
            "Hooks into the game's own code."
        } else if m["exports"].as_array().is_some_and(|e| !e.is_empty()) {
            "A library other mods build on."
        } else if m["runtime"].is_string() {
            "A script the game runs, with the permissions you give it."
        } else if count(&c["exefs_patches"]) > 0 || count(&c["modules"]) > 0 {
            "Changes the game's code. A build puts it into the game."
        } else if count(&c["romfs_files"]) > 0 || c["romfs_more"] == true {
            "Replaces or adds to the game's files."
        } else if count(&c["cheats"]) > 0 {
            "Cheats made for an emulator."
        } else {
            return String::new();
        };
        self.words.t(key)
    }

    /// Its kinds, one name each: Script, Library, Files, Code patch, Code module, Cheats, Unsafe.
    fn chips(&self, row: &Value) -> Vec<String> {
        let w = &self.words;
        let m = &row["manifest"];
        let c = &row["content"];
        let mut chips = Vec::new();
        if m["runtime"].is_string() {
            chips.push(w.t("Script"));
        }
        if m["exports"].as_array().is_some_and(|e| !e.is_empty()) {
            chips.push(w.t("Library"));
        }
        if count(&c["romfs_files"]) > 0 || c["romfs_more"] == true {
            chips.push(w.t("Files"));
        }
        if count(&c["exefs_patches"]) > 0 {
            chips.push(w.t("Code patch"));
        }
        if count(&c["modules"]) > 0 {
            chips.push(w.t("Code module"));
        }
        if count(&c["cheats"]) > 0 {
            chips.push(w.t("Cheats"));
        }
        chips
    }

    /// Whether the selected mod, one of the player's own, can take the place `to`: another of theirs, on its side of the
    /// line between the mods that load last and the others.
    pub(super) fn can_move(&self, to: Option<usize>) -> bool {
        let row = self.selected();
        !row.is_null()
            && !builtin(row)
            && to
                .and_then(|i| self.rows.get(i))
                .is_some_and(|other| !builtin(other) && loads_last(other) == loads_last(row))
    }

    /// Its safety tag: Built in (Longshot's own), Unsafe (the unsafe tier, hook sites, native code), else none.
    fn safety(&self, row: &Value) -> String {
        let w = &self.words;
        if builtin(row) {
            w.t("Built in")
        } else if unsafe_tier(row) {
            w.t("Unsafe")
        } else {
            String::new()
        }
    }

    /// What the player has to act on about an installed mod, a short line each (none: nothing to do): why it will not
    /// load or does not work, and what it waits for. The side card's status, and the row's problem.
    pub(super) fn status(&self, row: &Value) -> Vec<String> {
        let w = &self.words;
        let mut lines = Vec::new();
        let id = field(row, "id");
        let state = field(row, "state");
        if state == "missing" {
            lines.push(
                w.t("Its files are not there: install it again, or remove it from this profile."),
            );
        }
        let problem = &row["manifest_problem"];
        if let Some(bad) = problem["text"].as_str() {
            let at = field(problem, "field");
            let said = if at.is_empty() {
                bad.to_owned()
            } else {
                format!("{at}: {bad}")
            };
            lines.push(w.f(
                "Its mod.json cannot be read ({0}), so it is a local mod by its folder's name.",
                &[&said],
            ));
        }
        let asks = row["trust"]["asks"] == true;
        if asks {
            lines.push(
                w.t("It does not run until you allow it: it has full access to the running game."),
            );
        }
        let missing = names(&row["trust"]["unsafe"]["missing"]);
        // (while it asks, what is not granted yet is what allowing it grants)
        if !asks && !missing.is_empty() {
            lines.push(w.f(
                "It needs what you have not granted: {0}.",
                &[&missing.join(", ")],
            ));
        }
        let build = &row["build"];
        if count(&build["exefs"]["bad"]) > 0 {
            lines.push(
                build["exefs"]["note"]
                    .as_str()
                    .map_or_else(|| w.t("A code patch cannot be applied."), str::to_owned),
            );
        }
        if state == "broken" && problem["text"].is_null() && !field(row, "why").is_empty() {
            lines.push(field(row, "why").to_owned());
        }
        if on(row) {
            // (code that waits for a build is said as what applies it, not as the resolver's reason)
            let waits = build["needs_build"] == true || count(&build["exefs"]["waiting"]) > 0;
            if waits {
                lines.push(if self.reach == Reach::Full {
                    w.t("Press Play to build it into the game.")
                } else {
                    w.t("The next build puts it into the game.")
                });
            } else if let Some(off) = self.off_of(id) {
                lines.push(w.f("It will not load: {0}", &[field(off, "text")]));
            }
            for need in self.needs_of(id) {
                let dep = &need["dep"];
                if field(dep, "id").starts_with("system/")
                    && !required(dep)
                    && field(need, "state") != "loads"
                {
                    lines.push(w.f(
                        "It runs without {0}, which does not run: its calls to it are refused (not-running).",
                        &[field(dep, "id")],
                    ));
                }
            }
        } else if row["trust"]["asks"] != true && count(&build["exefs"]["built"]) > 0 {
            lines.push(w.t("Its code stays in the game until it is built again."));
        }
        let other = count(&build["exefs"]["other"]) as usize;
        if other > 0 {
            lines.push(w.p(
                other,
                "1 code patch is for another version of the game.",
                "{0} code patches are for another version of the game.",
                &[],
            ));
        }
        if field(build, "code") == "left" && !field(build, "held").is_empty() {
            lines.push(field(build, "held").to_owned());
        }
        if builtin(row) && !always_on(row) && row["on"] != true {
            let by: Vec<&str> = self.resolution["needs"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, needs)| {
                    needs
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|n| n["dep"]["id"] == id && required(&n["dep"]))
                })
                .map(|(k, _)| k.as_str())
                .collect();
            if !by.is_empty() {
                lines.push(w.f(
                    "Needed by {0}, which will not load while it is off.",
                    &[&by.join(", ")],
                ));
            }
        }
        lines
    }

    pub(super) fn off_of(&self, id: &str) -> Option<&Value> {
        self.resolution["off"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["id"] == id)
    }

    pub(super) fn needs_of(&self, id: &str) -> Vec<&Value> {
        self.resolution["needs"][id]
            .as_array()
            .into_iter()
            .flatten()
            .collect()
    }

    /// A row of Discover.
    pub(super) fn description(&self, row: &Value, section: Section) -> String {
        let w = &self.words;
        let mut lines: Vec<String> = Vec::new();
        let mut add = |text: String| {
            if !text.is_empty() {
                lines.push(text);
            }
        };
        add(field(row, "summary").to_owned());
        if section == Section::Discover {
            {
                let url = field(row, "source");
                let source = self
                    .source_names
                    .iter()
                    .find(|(u, _)| u == url)
                    .map_or(url, |(_, n)| n.as_str());
                add(if row["from_repo"] == false {
                    w.f("From {0}, not from a repo", &[source])
                } else if !source.is_empty() {
                    w.f("From {0}", &[source])
                } else {
                    String::new()
                });
                let others = names(&row["clash"]);
                if !others.is_empty() {
                    add(w.f(
                        "Also offered by {0}: your source order takes this one.",
                        &[&others.join(", ")],
                    ));
                }
                if row["replaces_game_files"] == true {
                    add(w.t("Replaces game files"));
                }
                if let Some(v) = row["installed"].as_str() {
                    add(w.f("Installed: {0}", &[v]));
                }
                if let Some(why) = row["held"]["why"].as_str() {
                    add(w.f("Held back: {0}", &[why]));
                }
                add(row["licence"]
                    .as_str()
                    .map_or_else(|| w.t("no licence stated"), str::to_owned));
            }
        }
        lines.join("\n\n")
    }

    /// A release's sections: a large download's warning, what it asks for in the permissions' words, what it needs,
    /// its size, its licence.
    pub(super) fn release_parts(&self, release: &Value) -> Vec<Part> {
        let w = &self.words;
        let mut parts = Vec::new();
        let size = release["size"].as_u64();
        if let Some(size) = size.filter(|&s| s > LARGE_DOWNLOAD) {
            parts.push(Part::new(
                w.t("LARGE DOWNLOAD"),
                "text",
                vec![w.f(
                    "This download is {0}. Confirm only if you have the space and the time for it.",
                    &[&mod_size(size)],
                )],
            ));
        }
        let permissions = names(&release["permissions"]);
        parts.push(if permissions.is_empty() {
            Part::new(
                w.t("IT ASKS FOR"),
                "text",
                vec![w.t("Asks for no permission.")],
            )
        } else {
            let mut all = permissions.clone();
            all.sort_by_key(|p| !p.starts_with("net"));
            Part::new(
                w.t("IT ASKS FOR"),
                "list",
                all.iter()
                    .map(|p| upper_first(&w.permission(p, &self.permissions)))
                    .collect(),
            )
        });
        let needs = names(&release["dependencies"]);
        if !needs.is_empty() {
            parts.push(Part::new(
                w.t("IT NEEDS"),
                "list",
                needs.iter().map(|d| (*d).to_owned()).collect(),
            ));
        }
        let mut notes = Vec::new();
        if release["prerelease"] == true {
            notes.push(w.t("Beta: offered only when Get beta versions is on for this mod."));
        }
        // (a release that does not load here is never reviewed: the card's list of versions says why instead)
        if release["fits"] == false {
            notes.push(w.t("Does not run on this version of the game."));
        }
        if release["withdrawn"] == true {
            notes.push(w.t("Withdrawn: never installed, updated to or taken as a dependency."));
        }
        if !notes.is_empty() {
            parts.push(Part::new(w.t("NOTE"), "text", notes));
        }
        if let Some(size) = size {
            parts.push(Part::new(w.t("SIZE"), "text", vec![mod_size(size)]));
        }
        if let Some(licence) = release["licence"].as_str() {
            parts.push(Part::new(w.t("LICENCE"), "chips", vec![licence.to_owned()]));
        }
        parts
    }

    /// The selected mod's versions as its card lists them, newest first: betas only with its betas on (or the one
    /// installed), each with its marks and why it can't be chosen.
    pub(super) fn version_rows(&self) -> Vec<crate::ModVersionRow> {
        let w = &self.words;
        let row = self.selected();
        let installed = if self.section == Section::Installed {
            row["version"].as_str()
        } else {
            row["installed"].as_str()
        };
        // (what Install or Update takes: the builder's pick)
        let pick = match installed {
            Some(v) => row["update"]["version"].as_str().unwrap_or(v),
            None => field(&row["latest"], "version"),
        };
        let beta = row["beta"] == true;
        let key = |r: &Value| version_order(field(r, "version"));
        let mut shown: Vec<&Value> = self
            .versions
            .iter()
            .filter(|r| beta || r["prerelease"] != true || installed == r["version"].as_str())
            .collect();
        shown.sort_by_key(|r| std::cmp::Reverse(key(r)));
        shown
            .into_iter()
            .map(|r| {
                let version = field(r, "version");
                let current = installed == Some(version);
                let tags: Vec<String> = [
                    (r["prerelease"] == true).then(|| w.t("beta")),
                    current.then(|| w.t("installed")),
                    (version == pick && !current).then(|| w.t("recommended")),
                ]
                .into_iter()
                .flatten()
                .collect();
                let (withdrawn, loads) = (r["withdrawn"] == true, r["loads"] != false);
                let note = if withdrawn {
                    w.t("Withdrawn")
                } else if !loads {
                    Some(field(r, "why"))
                        .filter(|why| !why.is_empty())
                        .map_or_else(
                            || w.t("Does not run on this version of the game."),
                            str::to_owned,
                        )
                } else {
                    String::new()
                };
                crate::ModVersionRow {
                    version: version.into(),
                    tags: tags.join(" · ").into(),
                    note: note.clone().into(),
                    current,
                    enabled: !current && loads && !withdrawn,
                }
            })
            .collect()
    }

    /// A Discover row's sections for the side panel.
    pub(super) fn discover_parts(&self, row: &Value) -> Vec<Part> {
        let w = &self.words;
        let mut parts = Vec::new();
        if let Some(about) = about(&[row]) {
            parts.push(Part::new(w.t("ABOUT"), "text", vec![about]));
        }
        let url = field(row, "source");
        if !url.is_empty() {
            let from = self
                .source_names
                .iter()
                .find(|(u, _)| u == url)
                .map_or(url, |(_, n)| n.as_str());
            let mut lines = vec![from.to_owned()];
            let clash = names(&row["clash"]);
            if !clash.is_empty() {
                lines.push(w.f(
                    "Also offered by {0}: your source order takes this one.",
                    &[&clash.join(", ")],
                ));
            }
            parts.push(Part::new(w.t("FROM"), "text", lines));
        }
        let mut notes = Vec::new();
        if row["replaces_game_files"] == true {
            notes.push(w.t("Replaces game files"));
        }
        if let Some(v) = row["installed"].as_str() {
            notes.push(w.f("Installed: {0}", &[v]));
        }
        // (a newer release that would not load on this Longshot: why, so the player knows what to wait for)
        if let Some(why) = row["held"]["why"].as_str() {
            notes.push(w.f("Held back: {0}", &[why]));
        }
        if !notes.is_empty() {
            parts.push(Part::new(w.t("NOTE"), "text", notes));
        }
        parts.extend(self.source_link(source_code(row)));
        if let Some(size) = row["latest"]["size"].as_u64() {
            parts.push(Part::new(w.t("SIZE"), "text", vec![mod_size(size)]));
        }
        if let Some(licence) = row["licence"].as_str() {
            parts.push(Part::new(w.t("LICENCE"), "chips", vec![licence.to_owned()]));
        }
        parts
    }

    /// An installed mod's side card under its name: what to act on (a short status), what it is (its own description, else
    /// its GameBanana page's), what it asks for, then a muted note of the rest, where its source is and its licence.
    pub(super) fn installed_parts(&self, row: &Value) -> Vec<Part> {
        let w = &self.words;
        let mut parts = Vec::new();
        let status = self.status(row);
        if !status.is_empty() {
            parts.push(Part::new(String::new(), "status", status));
        }
        let origin = self.origin_of(row);
        if let Some(about) = about(&[&row["manifest"], row]) {
            parts.push(Part::new(w.t("ABOUT"), "text", vec![about]));
        } else if let Some(page) = origin
            .as_ref()
            .and_then(|o| self.gamebanana_page(o))
            .filter(|p| !p.description().is_empty())
        {
            parts.push(Part::document(w.t("ABOUT"), page.description()));
        }
        let mut asks = names(&row["manifest"]["permissions"]["required"]);
        // (not beside a laid-out settings page: the card stays short there)
        if !asks.is_empty() && !(self.showing_settings && self.settings_laid_out()) {
            asks.sort_by_key(|p| !p.starts_with("net"));
            // (each as a chip: its first sentence; a risk it states is the Unsafe tag's)
            let chips = asks
                .iter()
                .map(|p| {
                    let said = w.permission(p, &self.permissions);
                    upper_first(said.split(". ").next().unwrap_or(&said))
                })
                .collect();
            parts.push(Part::new(w.t("IT ASKS FOR"), "tags", chips));
        }
        let mut notes = Vec::new();
        if always_on(row) {
            notes.push(w.t("Required: always on."));
        } else if builtin(row) && field(row, "state") != "broken" && !field(row, "why").is_empty() {
            notes.push(field(row, "why").to_owned());
        }
        let reads = names(&row["manifest"]["reads"]);
        if !reads.is_empty() {
            let reads: Vec<String> = reads.iter().map(|r| r.replace(':', " › ")).collect();
            notes.push(w.f(
                "Reads, never changes, these settings of other mods: {0}.",
                &[&reads.join(", ")],
            ));
        }
        if let Some(pinned) = row["pinned"].as_str() {
            notes.push(w.f("Pinned to {0} in this profile.", &[pinned]));
        }
        if !notes.is_empty() {
            parts.push(Part::new(String::new(), "note", notes));
        }
        if origin.is_none() {
            parts.extend(self.source_link(source_code(row)));
        }
        if let Some(licence) = row["manifest"]["licence"]
            .as_str()
            .or(row["licence"].as_str())
        {
            parts.push(Part::new(w.t("LICENCE"), "chips", vec![licence.to_owned()]));
        }
        parts
    }

    /// Where an installed mod came from, when the builder installed it from GameBanana (Installed's rows only).
    pub(super) fn origin_of(&self, row: &Value) -> Option<super::online::Origin> {
        if self.section != Section::Installed {
            return None;
        }
        super::online::Origin::of(row)
    }

    /// The pictures the cache keeps of the GameBanana mods the profile's mods came from (read once the rows are in).
    fn load_origin_pictures(&mut self, root: &Path) {
        let ids: Vec<u64> = self
            .rows
            .iter()
            .chain(&self.profile_mods)
            .filter_map(super::online::Origin::of)
            .map(|o| o.gamebanana)
            .collect();
        for id in ids {
            if !self.origin_pictures.contains_key(&id)
                && let Some(pixels) = super::online::picture(root, id)
            {
                self.origin_pictures.insert(id, pixels);
            }
        }
    }

    /// Where the side card says a mod is from: GameBanana, its repository, or a file (a built-in mod says nothing).
    fn source_name(&self, row: &Value) -> String {
        if builtin(row) {
            String::new()
        } else if self.origin_of(row).is_some() {
            "GameBanana".to_owned()
        } else if !field(row, "source").is_empty() {
            self.source_label(field(row, "source"))
        } else {
            self.words.t("Added from a file")
        }
    }

    /// The SOURCE CODE section: a link the player opens in the browser, when the mod gives an https:// address.
    pub(super) fn source_link(&self, url: Option<&str>) -> Option<Part> {
        let url = url.filter(|u| link_ok(u))?;
        Some(Part::new(
            self.words.t("SOURCE CODE"),
            "link",
            vec![url.to_owned(), shown_link(url)],
        ))
    }

    /// Under the list: what will not load, and whether the build must run again.
    pub(super) fn page_notes(&self) -> String {
        let w = &self.words;
        if self.section != Section::Installed {
            return String::new();
        }
        // (only what the player acts on: a mod that will not load says why on its own row)
        let mut notes = Vec::new();
        // (one only waiting for a build is not counted: the rebuild line below says it)
        let off = self.resolution["off"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| {
                !self
                    .rows
                    .iter()
                    .any(|r| r["id"] == o["id"] && r["build"]["needs_build"] == true)
            })
            .count();
        if off > 0 {
            notes.push(w.p(
                off,
                "1 mod that is on will not load.",
                "{0} mods that are on will not load.",
                &[],
            ));
        }
        // (the profile's own list does not say which mods still ask)
        let asks = |m: &Value| m["on"] == true && m["trust"]["asks"] == true;
        if matches!(self.reach, Reach::OwnList { .. }) && !self.rows.is_empty()
            || self.reach == Reach::Switches && self.rows.iter().any(asks)
        {
            notes.push(
                w.t("Before the next build, the launcher asks for your approval of mods with their own code."),
            );
        }
        // (with no version there is no game to rebuild: each such mod says the next build puts it in)
        if self.reach == Reach::Full
            && (self.code_changed
                || self
                    .rows
                    .iter()
                    .any(|m| m["on"] == true && m["build"]["needs_build"] == true))
        {
            notes.push(
                w.t("Code mods changed: the next Play rebuilds the game to apply your mods."),
            );
        }
        notes.join("\n")
    }

    pub(super) fn select(&mut self, index: usize) {
        self.selection = index;
        self.review = None;
        self.pending_permissions.clear();
        self.showing_settings = false;
        self.settings.clear();
        self.showing_versions = false;
        self.versions.clear();
        let id = field(self.selected(), "id").to_owned();
        self.dependency = self
            .switch_on
            .iter()
            .find(|(m, _)| *m == id)
            .map(|(_, ids)| Dependency::Enable(ids.clone()))
            .or_else(|| self.to_get(&id).map(Dependency::Find));
    }

    /// A required dependency of a mod that will not load that no installed mod gives (missing, or at a version that does
    /// not fit), and no built-in one: got from the sources.
    fn to_get(&self, id: &str) -> Option<String> {
        if self.section != Section::Installed || self.off_of(id).is_none() {
            return None;
        }
        self.needs_of(id)
            .into_iter()
            .find(|n| {
                required(&n["dep"])
                    && matches!(field(n, "state"), "missing" | "wrong-version")
                    && !field(&n["dep"], "id").starts_with("system/")
            })
            .map(|n| field(&n["dep"], "id").to_owned())
    }

    /// The section read again, and the mod that was selected selected again (by its id and path).
    pub(super) fn reload_keeping_selection(&mut self, root: &Path, section: Section) -> Result<()> {
        let selected = self.selected_key();
        self.load(root, section)?;
        self.reselect(selected);
        Ok(())
    }

    /// The selected row's id and path, to find it again after a reload.
    pub(super) fn selected_key(&self) -> Option<(Value, Value)> {
        self.rows
            .get(self.selection)
            .map(|r| (r["id"].clone(), r["path"].clone()))
    }

    pub(super) fn reselect(&mut self, key: Option<(Value, Value)>) {
        let Some((id, path)) = key else { return };
        let at =
            |same: &dyn Fn(&Value) -> bool| self.rows.iter().position(|r| r["id"] == id && same(r));
        // (the launcher's own list can write a mod down without its path, or have none where a builder gave one)
        let own = matches!(self.reach, Reach::OwnList { .. });
        if let Some(i) = at(&|r| r["path"] == path).or_else(|| own.then(|| at(&|_| true)).flatten())
        {
            self.select(i);
        }
    }

    pub(super) fn category(&mut self, index: usize) {
        let Some(category) = self.categories.get(index) else {
            return;
        };
        self.category = index;
        self.rows = self
            .catalog
            .iter()
            .filter(|r| {
                index == 0
                    || names(&r["categories"])
                        .iter()
                        .chain(names(&r["tags"]).iter())
                        .any(|c| c.eq_ignore_ascii_case(category))
            })
            .cloned()
            .collect();
        self.select(0);
    }

    /// Discover's `search`: only what fits this game, a hundred a page, its words after `--` so one that starts with a
    /// dash is text to the builder, not an option.
    fn search_command(&self, page: usize) -> Vec<OsString> {
        let mut cmd = args(&["search", "--fits", "--per-page", "100", "--page"]);
        cmd.push(page.to_string().into());
        if let CatalogSource::Repository(url) = &self.catalog_source {
            cmd.extend(args(&["--source", url]));
        }
        let words: Vec<&str> = self
            .query
            .split_whitespace()
            .filter(|w| !w.contains('\0'))
            .collect();
        if !words.is_empty() {
            cmd.push("--".into());
            cmd.extend(words.into_iter().map(OsString::from));
        }
        cmd
    }

    /// What reads the next page of Discover's results, when there are more.
    pub(super) fn more_request(&self) -> Option<MoreRequest> {
        let page = self.page + 1;
        if self.section != Section::Discover || self.catalog.len() >= self.total {
            return None;
        }
        Some(MoreRequest {
            page,
            all: self.catalog_pages(page),
            revision: self.revision.clone(),
            shown: self.icons_shown(),
        })
    }

    /// The next page of Discover's results, read here (the page waits for it).
    #[cfg(all(test, unix))]
    pub(super) fn load_more(&mut self, root: &Path) -> Result<()> {
        let request = self
            .more_request()
            .context("There are no more mods to show.")?;
        let read = request.read(|command| self.run(root, command).map(|(data, _)| data));
        anyhow::ensure!(!self.more_read(&request, read), "{}", self.message);
        Ok(())
    }

    /// A next page read in the background ([`Screen::more_request`]): added, or its failure said. Whether it failed.
    pub(super) fn more_read(&mut self, request: &MoreRequest, read: Result<MoreRead>) -> bool {
        // (the catalog was read again meanwhile)
        if self.section != Section::Discover || self.page + 1 != request.page {
            return false;
        }
        let taken = read.and_then(|read| match read {
            MoreRead::Next(data) => self.take_more(request.page, &data),
            MoreRead::All(read) => {
                self.catalog_read(&request.all, read);
                Ok(())
            }
        });
        match taken {
            Ok(()) => false,
            Err(error) => {
                self.message = self.say(&error);
                self.failed = true;
                true
            }
        }
    }

    /// Discover's next page, added to the results shown (the category and the selection kept).
    fn take_more(&mut self, next: usize, data: &Value) -> Result<()> {
        let more = data["mods"]
            .as_array()
            .context("The builder returned an unreadable mod list.")?;
        if more.is_empty() {
            // (the builder's count was too high: nothing more to ask for)
            self.total = self.catalog.len();
            return Ok(());
        }
        self.page = next;
        self.total = data["total"].as_u64().map_or(self.total, |t| t as usize);
        self.catalog.extend(more.iter().cloned());
        self.load_catalog_icons();
        let (selection, category) = (self.selection, self.category);
        self.category(category);
        self.select(selection.min(self.rows.len().saturating_sub(1)));
        Ok(())
    }

    /// What reads Discover's results again once the repositories were: every page it shows, so that none is left from
    /// the list before. None on another page.
    pub(super) fn catalog_request(&self) -> Option<CatalogRequest> {
        (self.section == Section::Discover
            && self.catalog_source != CatalogSource::GameBanana
            && !self.basic)
            .then(|| self.catalog_pages(self.page))
    }

    /// What reads Discover's results up to `last`.
    fn catalog_pages(&self, last: usize) -> CatalogRequest {
        CatalogRequest {
            pages: (0..=last).map(|p| self.search_command(p)).collect(),
            tags: self.tags_command(),
            linked: self.linked.clone(),
        }
    }

    /// The icons [`CatalogRequest::read`] need not read again.
    pub(super) fn icons_shown(&self) -> std::collections::HashSet<String> {
        self.catalog_icons.keys().cloned().collect()
    }

    /// Discover's results read again by `request`: shown in place of those before, the category and the selected mod
    /// kept. Whether anything changed; none when the page shows something else since `request`.
    pub(super) fn catalog_read(
        &mut self,
        request: &CatalogRequest,
        read: CatalogRead,
    ) -> Option<bool> {
        // (`request` may ask for a page more than is shown)
        if !self
            .catalog_request()
            .is_some_and(|shown| request.extends(&shown))
        {
            return None;
        }
        self.revision = read.revision;
        let categories = read
            .tags
            .map_or_else(|| self.categories.clone(), |tags| self.categories_of(&tags));
        if read.rows == self.catalog && read.total == self.total && categories == self.categories {
            return Some(false);
        }
        let selected = self.selected_key();
        let category = match self.category {
            0 => 0,
            i => categories
                .iter()
                .skip(1)
                .position(|c| Some(c) == self.categories.get(i))
                .map_or(0, |at| at + 1),
        };
        // (the link's mod came out meanwhile)
        if let Some(id) = &self.linked
            && !read.rows.is_empty()
            && self.message == super::actions::no_release(id)
        {
            self.message.clear();
        }
        self.page = read.page;
        self.total = read.total;
        self.catalog = read.rows;
        self.catalog_icons.extend(read.icons);
        self.categories = categories;
        self.category(category);
        self.reselect(selected);
        Some(true)
    }

    /// The builder's `tags` of the source Discover shows.
    fn tags_command(&self) -> Vec<OsString> {
        let mut command = args(&["tags"]);
        if let CatalogSource::Repository(url) = &self.catalog_source {
            command.extend(args(&["--source", url]));
        }
        command
    }

    /// Discover's categories, from the builder's `tags`.
    fn categories_of(&self, tags: &Value) -> Vec<String> {
        let available: std::collections::BTreeSet<&str> = ["categories", "tags"]
            .into_iter()
            .flat_map(|key| tags[key].as_array().into_iter().flatten())
            .map(|t| field(t, "name"))
            .filter(|name| !name.is_empty())
            .collect();
        std::iter::once(self.words.t("All categories"))
            .chain(available.into_iter().map(str::to_owned))
            .collect()
    }

    pub(super) fn load(&mut self, root: &Path, section: Section) -> Result<()> {
        // (Longshot Mods is built in: back in the list before it is shown or searched. Its failure is said beside the
        // repositories that do load, never in their place)
        let setup = if section == Section::Installed {
            None
        } else {
            self.ensure_longshot_mods(root).err()
        };
        self.load_list(root, section)?;
        if let Some(e) = setup
            && !self.basic
        {
            // (after what the list said of its own repositories, never in its place)
            let said = format!("{e:#}");
            self.message = if self.message.is_empty() {
                said
            } else {
                format!("{}\n{said}", self.message)
            };
            self.failed = true;
        }
        Ok(())
    }

    fn load_list(&mut self, root: &Path, section: Section) -> Result<()> {
        self.section = section;
        self.rows.clear();
        self.catalog.clear();
        self.catalog_icons.clear();
        self.categories.clear();
        self.category = 0;
        self.switch_on.clear();
        self.select(0);
        self.page = 0;
        self.total = 0;
        self.linked = None;
        self.revision.clear();
        let builder = self.identity.as_ref().map(|(_, exe)| exe.as_os_str());
        match self.reach {
            Reach::OwnList { folders } => return self.load_own_list(root, folders),
            Reach::Switches if builder.is_none_or(|exe| exe.is_empty()) => {
                return self.load_own_list(root, false);
            }
            _ => (),
        }
        if self.permissions.is_empty()
            && let Ok((table, _)) = self.run(root, &args(&["permissions"]))
        {
            self.permissions = super::words::Permissions::parse(&table);
        }
        // (whether the builder has GameBanana, and whether it is on: Add mods and the repositories' sheet both say)
        if self.reach == Reach::Full {
            self.read_gamebanana(root);
        }
        let cmd = match section {
            Section::Installed => args(&["installed"]),
            Section::Discover => self.search_command(0),
            Section::Sources => args(&["source", "list"]),
        };
        let response =
            if section == Section::Discover && self.catalog_source == CatalogSource::GameBanana {
                Ok((serde_json::json!({"mods": []}), String::new()))
            } else {
                self.run(root, &cmd)
            };
        let response = response.and_then(|reply| {
            anyhow::ensure!(
                self.reach == Reach::Full || reply.0["mods"].is_array(),
                "The builder returned an unreadable mod list."
            );
            Ok(reply)
        });
        let (data, notes) = match response {
            // (a build that failed can leave a builder that lists nothing: its mods are still switched off)
            Err(e) if self.reach == Reach::Switches => {
                eprintln!("the builder a failed build left could not list the mods: {e:#}");
                return self.load_own_list(root, e.is::<super::builder::MissingTools>());
            }
            Ok(reply) => {
                self.basic = false;
                reply
            }
            Err(e) if e.is::<super::builder::MissingTools>() => {
                self.basic = true;
                if section == Section::Sources {
                    self.section = Section::Installed;
                }
                if self.section == Section::Installed {
                    self.rows = super::local::installed_rows(&crate::modpacks::editing(root)?)?;
                }
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let rows = if section == Section::Sources {
            &data
        } else {
            &data["mods"]
        };
        self.rows = rows
            .as_array()
            .context("The builder returned an unreadable mod list.")?
            .clone();
        if self.reach == Reach::Full
            && matches!(section, Section::Installed | Section::Discover)
            && let Ok((list, _)) = self.run(root, &args(&["source", "list"]))
        {
            self.old_sources = super::sources::old(&list, chrono::Utc::now());
            self.revision = super::sources::revision(&list);
            self.source_names = list
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| (field(s, "url").to_owned(), field(s, "name").to_owned()))
                .collect();
        }
        // (the builder's notes repeat its rows as text: the page shows the rows)
        let _ = notes;
        match section {
            Section::Installed => {
                self.profile_mods = self.rows.clone();
                // (once the builder says what needs a build, the page says no more than it does)
                if self
                    .rows
                    .iter()
                    .any(|r| r["build"]["needs_build"].is_boolean())
                    && !self.rows.iter().any(|r| r["build"]["needs_build"] == true)
                {
                    self.code_changed = false;
                }
                // (the player's own mods in load order, then the built-in ones as a group of their own)
                self.rows.sort_by_key(builtin);
                self.resolution = match self.run(root, &args(&["resolve"])) {
                    Ok((r, _)) => r,
                    Err(error) => {
                        self.message = self.say(&error);
                        self.failed = true;
                        Value::Null
                    }
                };
                if self.reach == Reach::Full {
                    self.preview_needs(root);
                }
            }
            Section::Discover => {
                self.total = data["total"]
                    .as_u64()
                    .map_or(self.rows.len(), |t| t as usize);
                if let Ok((own, _)) = self.run(root, &args(&["installed"])) {
                    self.profile_mods = own["mods"].as_array().cloned().unwrap_or_default();
                }
                self.catalog = self.rows.clone();
                self.load_catalog_icons();
                self.categories = if self.catalog_source != CatalogSource::GameBanana
                    && let Ok((tags, _)) = self.run(root, &self.tags_command())
                {
                    self.categories_of(&tags)
                } else {
                    let listed: std::collections::BTreeSet<&str> = self
                        .rows
                        .iter()
                        .flat_map(|r| names(&r["categories"]))
                        .filter(|name| !name.is_empty())
                        .collect();
                    std::iter::once(self.words.t("All categories"))
                        .chain(listed.into_iter().map(str::to_owned))
                        .collect()
                };
            }
            Section::Sources => {
                let bad: Vec<String> = self
                    .rows
                    .iter()
                    .filter_map(|s| {
                        s["error"]
                            .as_str()
                            .map(|e| self.words.f("{0} could not be read: {1}", &[name(s), e]))
                    })
                    .collect();
                if !bad.is_empty() {
                    self.failed = true;
                    self.message = bad.join(" ");
                }
            }
        }
        self.select(0);
        if section != Section::Sources {
            self.load_origin_pictures(root);
        }
        Ok(())
    }

    /// Whether the mod's switch shows on: it runs at the next start ([`on`]). With no version nothing runs, and a mod
    /// that is on but still asks can only be turned off here (the next build asks), so the switch is the list's own.
    pub(super) fn shown_on(&self, row: &Value) -> bool {
        on(row) || self.reach != Reach::Full && row["on"] == true
    }

    /// Whether the mod has a switch. One whose files are gone has none, but with no version (nor Uninstall then) it is
    /// still turned off.
    fn switchable(&self, row: &Value) -> bool {
        if builtin(row) {
            !always_on(row) && field(row, "state") != "broken"
        } else {
            field(row, "state") != "missing" || self.reach != Reach::Full && row["on"] == true
        }
    }

    pub(super) fn load_own_list(&mut self, root: &Path, folders: bool) -> Result<()> {
        self.reach = Reach::OwnList { folders };
        self.basic = false;
        self.resolution = Value::Null;
        self.rows = super::local::listed(&crate::modpacks::editing(root)?, folders)?;
        self.profile_mods = self.rows.clone();
        self.select(0);
        Ok(())
    }

    /// "Switch on what it needs", worked out by the game's resolver: `resolve --on` its required dependencies that are
    /// off, then theirs the preview says are off too (three rounds at most), offered only when the preview has it load.
    fn preview_needs(&mut self, root: &Path) {
        let mut found = Vec::new();
        for row in &self.rows {
            let id = field(row, "id");
            if !on(row) || self.off_of(id).is_none() {
                continue;
            }
            let mut ids: Vec<String> = self
                .needs_of(id)
                .into_iter()
                .filter(|n| required(&n["dep"]) && field(n, "state") == "off")
                .map(|n| field(&n["dep"], "id").to_owned())
                .collect();
            if ids.is_empty() {
                continue;
            }
            for _ in 0..3 {
                let Ok(cmd) = preview_args(&ids) else { break };
                let Ok((r, _)) = self.run(root, &cmd) else {
                    break;
                };
                if names(&r["order"]).contains(&id) {
                    found.push((id.to_owned(), ids));
                    break;
                }
                let more: std::collections::BTreeSet<String> = ids
                    .iter()
                    .map(String::as_str)
                    .chain([id])
                    .flat_map(|m| r["needs"][m].as_array().into_iter().flatten())
                    .filter(|n| required(&n["dep"]) && field(n, "state") == "off")
                    .map(|n| field(&n["dep"], "id").to_owned())
                    .filter(|d| !ids.contains(d))
                    .collect();
                if more.is_empty() {
                    break;
                }
                ids.extend(more);
            }
        }
        self.switch_on = found;
    }

    pub(super) fn paint(&self, ui: &MainWindow) {
        let w = &self.words;
        let m = ui.global::<Mods>();
        self.paint_online(ui);
        m.set_choosing_default_sources(self.choosing_default_sources);
        m.set_basic(self.basic);
        m.set_switches_only(self.reach != Reach::Full);
        // (the repositories are a sheet over Discover: the page under it keeps what it showed)
        m.set_sheet_open(self.section == Section::Sources);
        if self.section == Section::Sources {
            let rows = self.rows.iter().map(|r| self.row(r)).collect::<Vec<_>>();
            m.set_sheet_rows(ModelRc::from(rows.as_slice()));
            m.set_sheet_card(self.repository_card());
            m.set_sheet_index(if self.rows.is_empty() {
                -1
            } else {
                self.selection as i32
            });
            // (Longshot's own is built in: no Remove for it)
            m.set_sheet_built_in(super::actions::is_longshot_mods(field(
                self.selected(),
                "url",
            )));
            self.paint_review(ui);
            m.set_status(self.message.as_str().into());
            m.set_status_error(self.failed && !self.message.is_empty());
            return;
        }
        m.set_section(self.section.name().into());
        m.set_has_sources(!self.source_names.is_empty());
        let sources = self.catalog_sources();
        let index = sources
            .iter()
            .position(|(source, _)| source == &self.catalog_source)
            .unwrap_or_default();
        m.set_source_options(ModelRc::from(
            sources
                .into_iter()
                .map(|(_, label)| slint::SharedString::from(label))
                .collect::<Vec<_>>()
                .as_slice(),
        ));
        m.set_source_index(index as i32);
        let searching = self.sort_searching();
        m.set_sort_searching(searching);
        m.set_sort_index(
            super::online::Sort::options(searching)
                .iter()
                .position(|sort| *sort == self.sort.fitted(searching))
                .unwrap_or_default() as i32,
        );
        m.set_can_load_more(self.section == Section::Discover && self.catalog.len() < self.total);
        m.set_categories(ModelRc::from(
            self.categories
                .iter()
                .map(slint::SharedString::from)
                .collect::<Vec<_>>()
                .as_slice(),
        ));
        m.set_category_index(self.category as i32);
        m.set_active_profile(
            self.identity
                .as_ref()
                .map_or_else(slint::SharedString::default, |(profile, _)| {
                    profile.to_string_lossy().as_ref().into()
                }),
        );
        m.set_index(if self.rows.is_empty() {
            -1
        } else {
            self.selection as i32
        });
        let rows = self.rows.iter().map(|r| self.row(r)).collect::<Vec<_>>();
        m.set_rows(ModelRc::from(rows.as_slice()));
        let (own, system): (Vec<ModRow>, Vec<ModRow>) =
            rows.iter().cloned().partition(|r| !r.system);
        m.set_own_rows(ModelRc::from(own.as_slice()));
        m.set_system_rows(ModelRc::from(system.as_slice()));
        let row = self.selected();
        m.set_selected_name(
            if self.section == Section::Installed {
                shown_name(row)
            } else {
                name(row)
            }
            .into(),
        );
        let origin = self.origin_of(row);
        let page = origin.as_ref().and_then(|o| self.gamebanana_page(o));
        let author = Some(field(&row["manifest"], "author"))
            .filter(|a| !a.is_empty())
            .or(page.as_ref().map(|p| p.author()))
            .unwrap_or("");
        let version = origin
            .as_ref()
            .map(|o| o.version.as_str())
            .filter(|v| !v.is_empty())
            .or(row["version"].as_str())
            .or(row["latest"]["version"].as_str())
            .unwrap_or("");
        // (the profile's list does not say where a mod is from)
        let source = if self.section == Section::Installed
            && !row.is_null()
            && !matches!(self.reach, Reach::OwnList { .. })
        {
            self.source_name(row)
        } else {
            String::new()
        };
        // (a mod a source offers: its version is a link to its list of versions)
        let sourced = self.reach == Reach::Full
            && origin.is_none()
            && !builtin(row)
            && !field(row, "source").is_empty()
            && (self.section == Section::Discover || row["sha256"].is_string());
        // (with no version to show, the link says what it opens: a beta-only listing's betas are reached there)
        if sourced {
            m.set_selected_byline(byline(w, author, "", "").into());
            m.set_selected_version_link(
                if version.is_empty() {
                    w.t("Versions")
                } else {
                    shown_version(version)
                }
                .into(),
            );
            m.set_selected_byline_after(source.into());
        } else {
            m.set_selected_byline(byline(w, author, version, &source).into());
            m.set_selected_version_link("".into());
            m.set_selected_byline_after("".into());
        }
        m.set_selected_system(row["system"] == true);
        m.set_selected_tags(ModelRc::from(
            match self.section {
                Section::Installed => self.chips(row),
                Section::Discover => names(&row["categories"])
                    .into_iter()
                    .chain(names(&row["tags"]))
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            }
            .into_iter()
            .map(slint::SharedString::from)
            .collect::<Vec<_>>()
            .as_slice(),
        ));
        m.set_selected_safety(
            if self.section == Section::Installed {
                self.safety(row)
            } else {
                String::new()
            }
            .into(),
        );
        let mine = self.installed_row(row);
        m.set_selected_installed(mine.is_some());
        m.set_selected_on(mine.is_some_and(|r| self.shown_on(r)));
        m.set_selected_switchable(mine.is_some_and(|r| self.switchable(r)));
        let own = self.rows.iter().filter(|r| !builtin(r)).count();
        m.set_own_count(own as i32);
        m.set_own_split(
            self.rows
                .iter()
                .take(own)
                .position(loads_last)
                .unwrap_or(own) as i32,
        );
        m.set_own_place(if builtin(row) {
            0
        } else {
            self.selection as i32 + 1
        });
        m.set_can_earlier(self.can_move(self.selection.checked_sub(1)));
        m.set_can_later(self.can_move(self.selection.checked_add(1)));
        m.set_selected_pinned(self.reach == Reach::Full && row["pinned"].is_string());
        // (betas and what is held back: a mod a source offers, installed from it or not)
        m.set_selected_sourced(sourced);
        m.set_selected_beta(row["beta"] == true);
        m.set_selected_held(field(&row["held"], "why").into());
        // (only what it needs: a mod that needs nothing else says nothing)
        let needs: Vec<&str> = row["manifest"]["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| required(d))
            .map(|d| field(d, "id"))
            .collect();
        m.set_selected_needs(needs.join(", ").into());
        m.set_needs_import(row["loose"] == true);
        m.set_update_version(
            beta_marked(w, &shown_version(&self.update_of(row)), &row["update"]).into(),
        );
        // (an off mod that asks: its button says the warning comes first)
        m.set_asks_first(mine.is_some_and(|r| r["on"] != true && self.asks_before_on(r)));
        // (a mod that is on but whose code waits for its warning again: its side card's button says Allow)
        m.set_asks_again(
            // (the builder's own switch: `on` counts a mod that asks as off)
            mine.is_some_and(|r| {
                self.reach == Reach::Full
                    && r["on"] == true
                    && r["trust"]["asks"] == true
                    && r["warning"].is_string()
            }),
        );
        let settings = mine
            .filter(|_| self.reach == Reach::Full)
            .and_then(|r| r["manifest"]["settings"].as_array())
            .map_or(0, Vec::len);
        m.set_settings_label(
            if settings == 0 {
                String::new()
            } else {
                w.p(settings, "1 setting", "{0} settings", &[])
            }
            .into(),
        );
        m.set_dependency_action(
            match self
                .dependency
                .as_ref()
                .filter(|_| self.reach == Reach::Full)
            {
                Some(Dependency::Enable(ids)) => {
                    w.f("Switch on what it needs ({0})", &[&ids.join(", ")])
                }
                Some(Dependency::Find(_)) => w.t("Get what it needs…"),
                None => String::new(),
            }
            .into(),
        );
        m.set_showing_settings(self.showing_settings);
        // (a settings page opens with the test settings hidden)
        if !self.showing_settings {
            m.set_settings_show_tests(false);
        }
        m.set_showing_versions(self.showing_versions);
        m.set_version_rows(ModelRc::from(self.version_rows().as_slice()));
        super::settings::show(&self.settings);
        show_settings(&m, self.setting_rows(), self.relist_settings.take());
        let (tabs, first_tab) = self.setting_tabs();
        let laid_out = self.settings_laid_out();
        m.set_settings_laid_out(laid_out);
        m.set_settings_tests(
            laid_out
                && self.page_features.layout
                && self.settings.iter().any(|s| s["developer"] == true),
        );
        // (put there anew only when they changed: a tab's button keeps the keyboard focus)
        if !m.get_settings_tabs().iter().eq(tabs.iter().cloned()) {
            m.set_settings_tabs(ModelRc::from(tabs.as_slice()));
        }
        m.set_settings_first_tab(first_tab);
        let text = if row.is_null() {
            match self.section {
                Section::Installed if self.basic => w.t("Add an extracted folder containing romfs or exefs. Before building with an ExeFS patch, the launcher asks for your approval."),
                Section::Installed => w.t("Discover mods from the repositories you follow, or add a .zip, .rar, .7z, .lsmod or mod folder from your computer."),
                Section::Sources => {
                    w.t("Add the address of a mod repository to inspect its contents and signing key.")
                }
                _ => w.t("Choose a mod to see its details."),
            }
        } else if self.section == Section::Installed {
            String::new()
        } else {
            self.description(row, self.section)
        };
        m.set_selected_detail(text.into());
        m.set_selected_parts(parts_model(&if row.is_null() {
            Vec::new()
        } else if self.section == Section::Discover {
            self.discover_parts(row)
        } else if self.section == Section::Installed {
            self.installed_parts(row)
        } else {
            Vec::new()
        }));
        self.paint_online_selection(ui);
        m.set_notes(self.page_notes().into());
        self.paint_review(ui);
        m.set_status(self.message.as_str().into());
        m.set_status_error(self.failed && !self.message.is_empty());
    }

    pub(super) fn catalog_sources(&self) -> Vec<(CatalogSource, String)> {
        let mut sources = vec![(CatalogSource::All, self.words.t("All repositories"))];
        sources.extend(self.source_names.iter().map(|(url, _)| {
            (
                CatalogSource::Repository(url.clone()),
                self.source_label(url),
            )
        }));
        if self.gamebanana_enabled {
            sources.push((CatalogSource::GameBanana, "GameBanana".to_owned()));
        }
        sources
    }

    /// The permission question's parts: each mod, what it is, one plain sentence, its permissions as a list (a line each,
    /// wrapped, so a long one keeps its risk in sight as in Play's dialog), its content's hash small at the end.
    pub(super) fn permission_parts(&self) -> Vec<Part> {
        let w = &self.words;
        // (what Allow does, said for the mods with code and for those asking for permissions alone)
        let code = self
            .pending_permissions
            .iter()
            .filter(|g| g.has_code())
            .count();
        let alone = self.pending_permissions.len() - code;
        let mut said = Vec::new();
        if code > 0 {
            said.push(w.p(
                code,
                "This mod brings its own code, with full access to the running game. Allow it only if you trust where it came from: you are asked again whenever its code changes.",
                "These mods bring their own code, with full access to the running game. Allow them only if you trust where they came from: you are asked again whenever their code changes.",
                &[],
            ));
        }
        if alone > 0 {
            said.push(w.p(
                alone,
                "This mod asks for these permissions when the game starts. Allowing them here grants them now, so the game does not stop to ask. You are asked again if a later version asks for more.",
                "These mods ask for these permissions when the game starts. Allowing them here grants them now, so the game does not stop to ask. You are asked again if a later version asks for more.",
                &[],
            ));
        }
        let mut parts = vec![Part::new(String::new(), "text", said)];
        for grant in &self.pending_permissions {
            let (id, permissions, hash) = grant.facts();
            let label = format!("{}   ·   {}", super::words::clean(grant.name()), id);
            parts.push(Part::new(
                label,
                "list",
                permissions
                    .iter()
                    .map(|p| w.with_risk(w.permission(p, &self.permissions), grant.risk(p)))
                    .collect(),
            ));
            let short: String = hash.chars().take(16).collect();
            parts.push(Part::new(
                String::new(),
                "note",
                vec![format!("SHA-256 {short}…")],
            ));
        }
        parts
    }

    fn paint_review(&self, ui: &MainWindow) {
        let w = &self.words;
        let m = ui.global::<Mods>();
        let review = self.review.as_ref();
        let permissions = !self.pending_permissions.is_empty();
        m.set_review_open(permissions || review.is_some());
        let review = review.filter(|_| !permissions);
        m.set_review_title(if permissions {
            w.t("Allow mod permissions?").into()
        } else {
            review.map_or("", |r| r.title.as_str()).into()
        });
        let parts: Vec<Part> = match review {
            Some(super::Review {
                source: Some(found),
                ..
            }) => {
                let mut parts = vec![Part::new(
                    format!(
                        "{}   ·   {}",
                        w.t("MODS IT LISTS"),
                        w.p(found.mods.len(), "1 mod", "{0} mods", &[])
                    ),
                    "chips",
                    found.mods.iter().map(|m| super::words::clean(m)).collect(),
                )];
                if !found.key.is_empty() {
                    parts.push(Part::new(
                        w.t("REPOSITORY KEY"),
                        "mono",
                        vec![super::words::clean(&found.key)],
                    ));
                    parts.push(Part::new(String::new(), "note", vec![w.t("Check this key with the repository's author: the builder accepts every later update only when it is signed with it.")]));
                } else {
                    parts.push(Part::new(
                        String::new(),
                        "note",
                        vec![w.t("This repository is unsigned. Its publisher cannot be verified.")],
                    ));
                }
                parts
            }
            Some(r) => r.parts.clone(),
            None => self.permission_parts(),
        };
        m.set_review_parts(parts_model(&parts));
        m.set_review_subtitle(
            review
                .map(|r| {
                    r.source
                        .as_ref()
                        .map_or_else(|| r.subtitle.clone(), |f| super::words::clean(&f.host))
                })
                .unwrap_or_default()
                .into(),
        );
        m.set_review_initials(initials(review.map_or("", |r| r.subject.as_str())).into());
        let label = |pick: fn(&super::Review) -> &str, default: &str| -> slint::SharedString {
            review
                .map(pick)
                .filter(|k| !k.is_empty())
                .map_or_else(|| w.t(default), str::to_owned)
                .into()
        };
        m.set_review_keep(label(|r| r.keep.as_str(), "Cancel"));
        m.set_review_go(if permissions {
            w.t("Allow").into()
        } else {
            label(|r| r.go.as_str(), "Confirm")
        });
    }

    /// A repository as the page names it: Longshot's own always "Longshot Mods", another by the name `source list`
    /// gave it, else by its host.
    pub(super) fn source_label(&self, url: &str) -> String {
        if super::actions::is_longshot_mods(url) {
            return LONGSHOT_MODS_NAME.to_owned();
        }
        self.source_names
            .iter()
            .find(|(u, name)| u == url && !name.is_empty())
            .map_or_else(
                || host(url).to_owned(),
                |(_, name)| super::words::clean(name),
            )
    }

    /// A row's small line above its name: its version and where it comes from.
    fn meta(&self, r: &Value) -> String {
        let w = &self.words;
        let source_name = |url: &str| self.source_label(url);
        let version = |v: &str| {
            if v.is_empty() {
                String::new()
            } else {
                format!("v{v}")
            }
        };
        let origin = self.origin_of(r);
        let parts: Vec<String> = match self.section {
            // (a GameBanana download as GameBanana's rows say it: from where, by whom, its version there)
            Section::Installed if origin.is_some() => origin.map_or_else(Vec::new, |o| {
                vec![
                    "GameBanana".to_owned(),
                    self.gamebanana_page(&o)
                        .map(|p| p.author().to_owned())
                        .unwrap_or_default(),
                    shown_version(&o.version),
                ]
            }),
            // (its version and the repository it came from; a mod added from a file needs no more)
            Section::Installed => vec![
                version(field(r, "version")),
                if builtin(r) || field(r, "source").is_empty() {
                    String::new()
                } else {
                    source_name(field(r, "source"))
                },
            ],
            // (where it comes from, who made it, then its version: as GameBanana's rows)
            Section::Discover => vec![
                source_name(field(r, "source")),
                [
                    &r["author"],
                    &r["latest"]["author"],
                    &r["latest"]["manifest"]["author"],
                ]
                .into_iter()
                .find_map(|a| a.as_str().filter(|a| !a.is_empty()))
                .or_else(|| field(r, "id").split_once('/').map(|(owner, _)| owner))
                .unwrap_or("")
                .to_owned(),
                beta_marked(w, &version(field(&r["latest"], "version")), &r["latest"]),
                r["latest"]["size"]
                    .as_u64()
                    .map_or_else(String::new, mod_size),
            ],
            Section::Sources => vec![
                field(r, "url")
                    .strip_prefix("https://")
                    .map_or("", host)
                    .to_owned(),
                r["mods"]
                    .as_u64()
                    .map_or_else(String::new, |n| w.p(n as usize, "1 mod", "{0} mods", &[])),
            ],
        };
        parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The selected repository as its card: the builder's own fields (name, URL, count), and the key it showed.
    fn repository_card(&self) -> RepoCard {
        let Some(r) = self.rows.get(self.selection) else {
            return RepoCard::default();
        };
        let url = field(r, "url");
        let key = Some(field(r, "key"))
            .filter(|k| !k.is_empty())
            .or_else(|| self.source_keys.get(url).map(String::as_str))
            .unwrap_or("");
        let mut place = url.strip_prefix("https://").unwrap_or(url).split('/');
        let host = place.next().unwrap_or("");
        let owner = place.next().filter(|o| !o.contains('.')).unwrap_or("");
        let chars: Vec<char> = key.chars().collect();
        let short = if chars.len() > 24 {
            let head: String = chars[..14].iter().collect();
            let tail: String = chars[chars.len() - 6..].iter().collect();
            format!("{head}…{tail}")
        } else {
            key.to_owned()
        };
        RepoCard {
            name: repository_name(r).into(),
            host: if owner.is_empty() {
                host.into()
            } else {
                format!("{host}/{owner}").into()
            },
            url: url.into(),
            mods: r["mods"]
                .as_u64()
                .map_or_else(String::new, |n| {
                    self.words.p(n as usize, "1 mod", "{0} mods", &[])
                })
                .into(),
            key: key.into(),
            key_short: short.into(),
            added: !url.is_empty() && url == self.added_source,
        }
    }

    pub(super) fn row(&self, r: &Value) -> ModRow {
        let w = &self.words;
        let installed = self.section == Section::Installed;
        let title = if installed {
            shown_name(r)
        } else if self.section == Section::Sources {
            repository_name(r)
        } else {
            name(r)
        };
        let initials = initials(title);
        let detail = if installed {
            self.describe(r)
        } else {
            ["summary", "emulator"]
                .iter()
                .find_map(|k| r[k].as_str().filter(|s| !s.is_empty()))
                .unwrap_or("")
                .to_owned()
        };
        let badge = match self.section {
            Section::Installed if r["loose"] == true => w.t("Needs import"),
            Section::Installed if always_on(r) => w.t("Always on"),
            Section::Installed if r["trust"]["asks"] == true => w.t("Needs your OK"),
            Section::Installed if on(r) => w.t("On"),
            Section::Installed => w.t("Off"),
            Section::Discover if r["installed"].is_string() => w.t("Installed"),
            _ => String::new(),
        };
        let id = field(r, "id");
        let problem = if installed {
            self.status(r).into_iter().next().unwrap_or_default()
        } else {
            String::new()
        };
        let origin = self.origin_of(r);
        ModRow {
            preview: origin
                .as_ref()
                .and_then(|o| self.origin_pictures.get(&o.gamebanana))
                .or_else(|| self.catalog_icons.get(field(r, "icon")))
                .cloned()
                .map_or_else(slint::Image::default, slint::Image::from_rgba8),
            // (its page on the web: GameBanana's for a download from there, else where its source is)
            browser_url: if let Some(origin) = &origin {
                origin.page().into()
            } else if self.section != Section::Sources {
                source_code(r)
                    .filter(|url| link_ok(url))
                    .unwrap_or_default()
                    .into()
            } else {
                slint::SharedString::default()
            },
            installed: self.section == Section::Discover && r["installed"].is_string(),
            name: title.into(),
            detail: detail.into(),
            badge: badge.into(),
            initials: initials.into(),
            active: self.shown_on(r),
            tone: id
                .bytes()
                .fold(0u32, |acc, byte| {
                    acc.wrapping_mul(31).wrapping_add(u32::from(byte))
                })
                .rem_euclid(5) as i32,
            update: if installed {
                beta_marked(w, &shown_version(&self.update_of(r)), &r["update"])
            } else {
                field(&r["update"], "version").to_owned()
            }
            .into(),
            kind: if installed {
                self.chips(r).join(" · ")
            } else {
                String::new()
            }
            .into(),
            problem: problem.into(),
            system: r["system"] == true,
            last: installed && loads_last(r),
            meta: self.meta(r).into(),
            safety: if installed {
                self.safety(r)
            } else {
                String::new()
            }
            .into(),
            switchable: self.switchable(r),
        }
    }

    /// The version an installed mod can update to: its repository's, else GameBanana's (empty: none).
    fn update_of(&self, row: &Value) -> String {
        if self.reach != Reach::Full {
            return String::new();
        }
        let update = field(&row["update"], "version");
        if !update.is_empty() {
            return update.to_owned();
        }
        self.origin_of(row)
            .and_then(|o| self.gamebanana_update(&o))
            .unwrap_or_default()
    }

    fn load_catalog_icons(&mut self) {
        for path in self.catalog.iter().filter_map(|row| row["icon"].as_str()) {
            if !self.catalog_icons.contains_key(path)
                && let Some(pixels) = super::online::cached_icon(Path::new(path))
            {
                self.catalog_icons.insert(path.to_owned(), pixels);
            }
        }
    }
}

/// What reads Discover's results again ([`Screen::catalog_request`]).
#[derive(Clone, PartialEq)]
pub(super) struct CatalogRequest {
    pages: Vec<Vec<OsString>>,
    tags: Vec<OsString>,
    /// Only the mod of this id: the page shows a link's.
    linked: Option<String>,
}

/// Discover's results read again.
pub(super) struct CatalogRead {
    rows: Vec<Value>,
    page: usize,
    total: usize,
    /// None when the builder did not say: the categories before it stay.
    tags: Option<Value>,
    /// The repositories' lists it was read from.
    revision: Vec<String>,
    icons: Vec<(String, slint::SharedPixelBuffer<slint::Rgba8Pixel>)>,
}

/// What reads Discover's next page ([`Screen::more_request`]).
pub(super) struct MoreRequest {
    pub(super) page: usize,
    /// Every page up to it, for when the repositories have changed since those shown were read.
    all: CatalogRequest,
    revision: Vec<String>,
    shown: std::collections::HashSet<String>,
}

pub(super) enum MoreRead {
    Next(Value),
    All(CatalogRead),
}

/// The repositories' lists as they are now ([`super::sources::revision`]).
fn revision(run: &impl Fn(&[OsString]) -> Result<Value>) -> Result<Vec<String>> {
    run(&args(&["source", "list"])).map(|list| super::sources::revision(&list))
}

impl MoreRequest {
    /// The next page alone while the repositories are as they were for the pages shown, else every page again: one from
    /// another list would repeat a mod or leave one out.
    pub(super) fn read(&self, run: impl Fn(&[OsString]) -> Result<Value>) -> Result<MoreRead> {
        if revision(&run)? == self.revision
            && let Some(next) = self.all.pages.last()
        {
            let data = run(next)?;
            if revision(&run)? == self.revision {
                return Ok(MoreRead::Next(data));
            }
        }
        self.all.read(&self.shown, run).map(MoreRead::All)
    }
}

impl CatalogRequest {
    /// Whether it asks for what `shown` does, its pages and maybe more.
    fn extends(&self, shown: &Self) -> bool {
        self.pages.starts_with(&shown.pages)
            && self.tags == shown.tags
            && self.linked == shown.linked
    }

    /// Asks the builder, and reads the icons that are not among `shown`: off the window's thread. Every page is from the
    /// same repositories' lists: read again when one changed meanwhile.
    pub(super) fn read(
        &self,
        shown: &std::collections::HashSet<String>,
        run: impl Fn(&[OsString]) -> Result<Value>,
    ) -> Result<CatalogRead> {
        let mut before = revision(&run)?;
        for _ in 0..3 {
            let mut read = self.read_pages(&run)?;
            let after = revision(&run)?;
            if before == after {
                read.revision = after;
                read.icons = read.icons_but(shown);
                return Ok(read);
            }
            before = after;
        }
        anyhow::bail!("The repositories kept changing while their mods were read. Try again.")
    }

    fn read_pages(&self, run: &impl Fn(&[OsString]) -> Result<Value>) -> Result<CatalogRead> {
        let mut read = CatalogRead {
            rows: Vec::new(),
            page: 0,
            total: 0,
            tags: None,
            revision: Vec::new(),
            icons: Vec::new(),
        };
        for (page, command) in self.pages.iter().enumerate() {
            let data = run(command)?;
            let rows = data["mods"]
                .as_array()
                .context("The builder returned an unreadable mod list.")?;
            if page > 0 && rows.is_empty() {
                // (fewer than before)
                read.total = read.rows.len();
                break;
            }
            read.page = page;
            read.rows.extend(rows.iter().cloned());
            read.total = data["total"]
                .as_u64()
                .map_or(read.rows.len(), |t| t as usize);
            if read.rows.len() >= read.total {
                break;
            }
        }
        if let Some(id) = &self.linked {
            read.rows.retain(|row| field(row, "id") == id);
            read.total = read.rows.len();
        }
        read.tags = run(&self.tags).ok();
        Ok(read)
    }
}

impl CatalogRead {
    /// Its mods' icons that are not among `shown`.
    fn icons_but(
        &self,
        shown: &std::collections::HashSet<String>,
    ) -> Vec<(String, slint::SharedPixelBuffer<slint::Rgba8Pixel>)> {
        let icons: std::collections::BTreeSet<&str> = self
            .rows
            .iter()
            .filter_map(|row| row["icon"].as_str())
            .filter(|path| !shown.contains(*path))
            .collect();
        icons
            .into_iter()
            .filter_map(|path| {
                Some((
                    path.to_owned(),
                    super::online::cached_icon(Path::new(path))?,
                ))
            })
            .collect()
    }
}

/// A version's place in the order, newest last: by its numbers, a prerelease (`1.3.2-beta.1`) before the release of
/// the same numbers, prereleases by their parts (numbers by value, below words), as the builder orders versions.
pub(super) fn version_order(version: &str) -> (Vec<u64>, bool, Vec<(bool, u64, String)>) {
    let version = version.split('+').next().unwrap_or(version);
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(c, p)| (c, Some(p)));
    let numbers = core.split('.').map(|n| n.parse().unwrap_or(0)).collect();
    let parts = pre
        .into_iter()
        .flat_map(|p| p.split('.'))
        .map(|p| {
            p.parse::<u64>()
                .map_or((true, 0, p.to_owned()), |n| (false, n, String::new()))
        })
        .collect();
    (numbers, pre.is_none(), parts)
}

/// `version` marked a beta when `release` (the builder's `latest` or `update`) is one.
fn beta_marked(w: &super::words::Words, version: &str, release: &Value) -> String {
    if release["prerelease"] == true && !version.is_empty() {
        format!("{version} ({})", w.t("beta"))
    } else {
        version.to_owned()
    }
}

/// A version as the page writes it: `v1.2` (one that does not start with a digit, as it is).
pub(super) fn shown_version(version: &str) -> String {
    if version.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v{version}")
    } else {
        version.to_owned()
    }
}

/// The side card's line under a mod's name: who made it, its version, where it is from.
pub(super) fn byline(w: &super::words::Words, author: &str, version: &str, source: &str) -> String {
    let by = (!author.is_empty()).then(|| format!("{} {author}", w.t("by")));
    by.into_iter()
        .chain([shown_version(version), source.to_owned()])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ")
}

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Sections as the page's model: chips packed into lines.
pub(super) fn parts_model(parts: &[Part]) -> ModelRc<crate::ReviewPart> {
    let strings = |items: &[String]| {
        ModelRc::from(
            items
                .iter()
                .map(slint::SharedString::from)
                .collect::<Vec<_>>()
                .as_slice(),
        )
    };
    ModelRc::from(
        parts
            .iter()
            .map(|p| {
                let (label, chips) = if p.style == "tags" {
                    (p.label.clone(), pack(&p.lines))
                } else if p.style == "chips" {
                    let (prefix, lines) = chip_lines(&p.lines);
                    let label = if prefix.is_empty() {
                        p.label.clone()
                    } else {
                        format!("{}   ·   {prefix}/…", p.label)
                    };
                    (label, lines)
                } else {
                    (p.label.clone(), Vec::new())
                };
                crate::ReviewPart {
                    label: label.into(),
                    style: p.style.into(),
                    lines: strings(&p.lines),
                    chip_lines: ModelRc::from(
                        chips
                            .iter()
                            .map(|l| crate::ChipLine { items: strings(l) })
                            .collect::<Vec<_>>()
                            .as_slice(),
                    ),
                }
            })
            .collect::<Vec<_>>()
            .as_slice(),
    )
}

/// Mod ids as chip lines, in reading order: the owner every id shares said once (`longshotmods`), each line filled to
/// about the dialog's width.
pub(super) fn chip_lines(ids: &[String]) -> (String, Vec<Vec<String>>) {
    let owner = |id: &str| id.split_once('/').map(|(o, _)| o.to_owned());
    let prefix = match ids.first().and_then(|id| owner(id)) {
        Some(o)
            if ids
                .iter()
                .all(|id| owner(id).as_deref() == Some(o.as_str())) =>
        {
            o
        }
        _ => String::new(),
    };
    let shown: Vec<String> = ids
        .iter()
        .map(|id| {
            if prefix.is_empty() {
                id.clone()
            } else {
                id[prefix.len() + 1..].to_owned()
            }
        })
        .collect();
    let lines = pack(&shown);
    (prefix, lines)
}

/// Chips in lines, in reading order, each line filled to about the dialog's width.
fn pack(items: &[String]) -> Vec<Vec<String>> {
    let mut lines: Vec<Vec<String>> = Vec::new();
    let mut used = 0usize;
    const LINE: usize = 70;
    for item in items {
        let cost = item.chars().count() + 4;
        if lines.is_empty() || used + cost > LINE {
            lines.push(Vec::new());
            used = 0;
        }
        used += cost;
        lines.last_mut().unwrap().push(item.clone());
    }
    lines
}

/// `resolve --on ID...`: as if those mods were switched on (a preview: nothing is written).
pub(super) fn preview_args(ids: &[String]) -> Result<Vec<std::ffi::OsString>> {
    let mut cmd = args(&["resolve"]);
    for id in ids {
        cmd.extend(args(&["--on", word(id)?]));
    }
    Ok(cmd)
}

/// What a mod does, from the first of `docs` that says it: its `description` (a sentence or two), else its `summary`.
pub(super) fn about(docs: &[&Value]) -> Option<String> {
    ["description", "summary"]
        .iter()
        .flat_map(|key| docs.iter().map(move |d| field(d, key)))
        .find(|t| !t.trim().is_empty())
        .map(str::to_owned)
}

/// Where a mod's source can be read: the repository's `source_code`, else its manifest's `sourceCode`.
pub(super) fn source_code(row: &Value) -> Option<&str> {
    [
        row["source_code"].as_str(),
        row["manifest"]["sourceCode"].as_str(),
    ]
    .into_iter()
    .flatten()
    .find(|u| !u.is_empty())
}

/// Where a link goes, as the side card shows it: the address without `https://`; a long one as its host, `…` and its
/// last two parts (`git.example.org/…/mods/heart-log`), so the host and the mod's own folder both show.
pub(super) fn shown_link(url: &str) -> String {
    let bare = url
        .strip_prefix("https://")
        .unwrap_or(url)
        .trim_end_matches('/');
    let parts: Vec<&str> = bare.split('/').collect();
    if bare.chars().count() <= 48 || parts.len() <= 3 {
        return bare.to_owned();
    }
    format!("{}/…/{}", parts[0], parts[parts.len() - 2..].join("/"))
}

/// Whether `url` may be opened in the browser: `https://`, a host, no space or control character.
pub(crate) fn link_ok(url: &str) -> bool {
    url.len() <= 1024
        && url.strip_prefix("https://").is_some_and(|rest| {
            !rest.is_empty()
                && !rest.starts_with('/')
                && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        })
}

/// Longshot's own repository as the page names it, whatever its file says.
pub(super) const LONGSHOT_MODS_NAME: &str = "Longshot Mods";

/// A repository's name as the launcher shows it: Longshot's own always as "Longshot Mods", whatever its file says.
fn repository_name(r: &Value) -> &str {
    if super::actions::is_longshot_mods(field(r, "url")) {
        LONGSHOT_MODS_NAME
    } else {
        name(r)
    }
}

/// An address's host: `https://git.example/a/b` is `git.example` (a bare host is itself).
pub(super) fn host(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    rest.split('/').next().unwrap_or(rest)
}

/// A download over this many bytes (1 GB, as the mods site counts) is said to be large in its review, which is the
/// confirmation it asks.
pub(super) const LARGE_DOWNLOAD: u64 = 1 << 30;

/// A mod's size as the mods site writes it, 1024 a step: KB (rounded, at least 1) under 1 MB, MB to one decimal, GB
/// to two.
pub(super) fn mod_size(bytes: u64) -> String {
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    if bytes < MB {
        format!("{} KB", ((bytes as f64 / 1024.).round() as u64).max(1))
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    }
}

/// Put a mod's settings on the page. A row that changed changes in place, so the page keeps its place and a slider its
/// keyboard focus (the next arrow key moves it on) and a drag or a change it holds while another setting is saved:
/// rows taken out and put back (every row after each change, a preset's, or one row at a page's end) scrolled the page.
/// The row of a box's or a list's save (`relist`) is renewed in place, even unchanged (its `renewed` counts on), as is any
/// other that changed (a preset's fill-in): a box or a list the player typed in or picked from keeps that value until
/// told to show the row's again. Rows of another mod, or another set, are listed anew.
fn show_settings(m: &Mods<'_>, rows: Vec<crate::ModSetting>, relist: Option<usize>) {
    let model = m.get_settings();
    if let Some(list) = model.as_any().downcast_ref::<VecModel<crate::ModSetting>>()
        && list.row_count() == rows.len()
        && list
            .iter()
            .zip(&rows)
            .all(|(old, new)| old.label == new.label && old.kind == new.kind)
    {
        for (index, mut row) in rows.into_iter().enumerate() {
            let old = list.row_data(index);
            row.renewed = old.as_ref().map_or(0, |old| old.renewed);
            // (a slider shows the row's value, nothing of its own)
            let slider = row.kind == "slider";
            if (relist == Some(index) && !slider) || old.is_none_or(|old| !same_setting(&old, &row))
            {
                if !slider {
                    row.renewed = row.renewed.wrapping_add(1);
                }
                list.set_row_data(index, row);
            }
        }
    } else {
        m.set_settings(ModelRc::new(VecModel::from(rows)));
    }
}

/// The same row: every field, a choice's options by their labels (a model compares by identity).
pub(super) fn same_setting(a: &crate::ModSetting, b: &crate::ModSetting) -> bool {
    let mut a_like_b = a.clone();
    a_like_b.options = b.options.clone();
    a_like_b == *b && a.options.iter().eq(b.options.iter())
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn sizes_are_written_as_the_mods_site_writes_them() {
        assert_eq!(mod_size(0), "1 KB");
        assert_eq!(mod_size(1_500), "1 KB");
        assert_eq!(mod_size(1_536), "2 KB");
        assert_eq!(mod_size(999_999), "977 KB");
        assert_eq!(mod_size(1 << 20), "1.0 MB");
        assert_eq!(mod_size(12_345_678), "11.8 MB");
        assert_eq!(mod_size(1_234_567_890), "1.15 GB");
        assert_eq!(LARGE_DOWNLOAD, 1024 * 1024 * 1024);
    }

    /// A release's size is in its review and its side card; over 1 GB the review says first that it is large.
    #[test]
    fn a_release_shows_its_size_and_a_large_one_is_said_first() {
        let screen = Screen::default();
        let small = screen.release_parts(&serde_json::json!({"size": 12_345_678}));
        assert!(
            small
                .iter()
                .any(|p| p.label == "SIZE" && p.lines == ["11.8 MB"])
        );
        // (1 GB exactly is not over it)
        let edge = screen.release_parts(&serde_json::json!({ "size": LARGE_DOWNLOAD }));
        assert!(edge.iter().all(|p| p.label != "LARGE DOWNLOAD"));
        assert!(small.iter().all(|p| p.label != "LARGE DOWNLOAD"));
        let large = screen.release_parts(&serde_json::json!({"size": 4_200_000_000u64}));
        assert_eq!(large[0].label, "LARGE DOWNLOAD");
        assert!(
            large[0].lines[0].contains("3.91 GB"),
            "{:?}",
            large[0].lines
        );
        let row = serde_json::json!({"id": "a/b", "latest": {"version": "1.0.0", "size": 2_048}});
        let card = screen.discover_parts(&row);
        assert!(
            card.iter()
                .any(|p| p.label == "SIZE" && p.lines == ["2 KB"])
        );
        let screen = Screen {
            section: Section::Discover,
            ..Default::default()
        };
        assert!(screen.meta(&row).contains("2 KB"), "{}", screen.meta(&row));
    }

    #[test]
    fn new_repositories_show_icons_and_browser_links_when_provided() -> Result<()> {
        use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};
        let home = tempfile::tempdir()?;
        let media = home.path().join("mods/media");
        std::fs::create_dir_all(&media)?;
        let icon = media.join("example.png");
        PngEncoder::new(std::fs::File::create(&icon)?).write_image(
            &[255, 0, 0, 255],
            1,
            1,
            ExtendedColorType::Rgba8,
        )?;
        let row = serde_json::json!({"id":"a/example", "name":"Example", "icon":icon, "source_code":"https://example.org/mods/example"});
        let mut screen = Screen {
            section: Section::Discover,
            catalog: vec![row.clone()],
            ..Default::default()
        };
        screen.load_catalog_icons();
        let shown = screen.row(&row);
        assert_eq!(shown.preview.size().width, 1);
        assert_eq!(shown.browser_url, "https://example.org/mods/example");
        let fallback =
            screen.row(&serde_json::json!({"name":"Example", "source_code":"file:///example"}));
        assert_eq!(fallback.preview.size().width, 0);
        assert_eq!(fallback.initials, "E");
        assert!(fallback.browser_url.is_empty());
        Ok(())
    }

    #[test]
    fn longshot_mods_is_named_the_same_at_its_former_address() {
        let screen = Screen {
            source_names: vec![
                (
                    super::super::actions::LONGSHOT_MODS_FORMER[0].to_owned(),
                    "Old name".to_owned(),
                ),
                (
                    "https://example.org/repo.json".to_owned(),
                    "Example".to_owned(),
                ),
            ],
            ..Default::default()
        };
        for url in [
            super::super::actions::LONGSHOT_MODS,
            super::super::actions::LONGSHOT_MODS_FORMER[0],
        ] {
            assert_eq!(screen.source_label(url), LONGSHOT_MODS_NAME);
            let row = serde_json::json!({"url": url, "name": "Whatever the file says"});
            assert_eq!(repository_name(&row), LONGSHOT_MODS_NAME);
        }
        assert_eq!(
            screen.source_label("https://example.org/repo.json"),
            "Example"
        );
        let other = serde_json::json!({"url": "https://example.org/repo.json", "name": "Example"});
        assert_eq!(repository_name(&other), "Example");
    }
}

#[cfg(test)]
mod settings_page_tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
    use std::{cell::Cell, rc::Rc};

    thread_local! {
        /// The window a test's page is drawn in: a new one for each page.
        static WINDOW: std::cell::RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { std::cell::RefCell::new(None) };
        /// What the page copied.
        static CLIPBOARD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }

    struct TestDisplay;

    impl Platform for TestDisplay {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            WINDOW.with(|w| w.replace(Some(window.clone())));
            Ok(window)
        }

        fn set_clipboard_text(&self, text: &str, clipboard: slint::platform::Clipboard) {
            if clipboard == slint::platform::Clipboard::DefaultClipboard {
                CLIPBOARD.with(|c| c.replace(Some(text.to_owned())));
            }
        }

        fn clipboard_text(&self, clipboard: slint::platform::Clipboard) -> Option<String> {
            (clipboard == slint::platform::Clipboard::DefaultClipboard)
                .then(|| CLIPBOARD.with(|c| c.borrow().clone()))
                .flatten()
        }
    }

    /// Setting `n`: a switch, but for the first tab's last row, a list.
    fn row(n: usize, on: bool, tabs: bool) -> crate::ModSetting {
        let list = n == 19;
        crate::ModSetting {
            label: format!("Setting {n}").into(),
            help: format!("What setting {n} does.").into(),
            tab: if tabs { (n / 20) as i32 } else { -1 },
            kind: if list { "choice" } else { "toggle" }.into(),
            value: if list {
                "0"
            } else if on {
                "true"
            } else {
                "false"
            }
            .into(),
            options: ModelRc::from([slint::SharedString::from("One"), "Two".into()].as_slice()),
            editable: true,
            is_default: true,
            ..Default::default()
        }
    }

    /// The row whose switch is under `at` (its On or Off pressed): None when no switch is there.
    fn row_at(
        window: &MinimalSoftwareWindow,
        pressed: &Cell<i32>,
        at: slint::LogicalPosition,
    ) -> Option<i32> {
        pressed.set(-1);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed {
            position: at,
            button,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: at,
            button,
        });
        slint::platform::update_timers_and_animations();
        Some(pressed.get()).filter(|i| *i >= 0)
    }

    /// A page of 60 switches (in three tabs, or one list), scrolled down; the point where a switch is, and its row.
    fn scrolled_page(
        tabs: bool,
    ) -> (
        MainWindow,
        Rc<MinimalSoftwareWindow>,
        Rc<Cell<i32>>,
        slint::LogicalPosition,
        i32,
    ) {
        let _ = slint::platform::set_platform(Box::new(TestDisplay));
        let ui = MainWindow::new().unwrap();
        let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
        window.set_size(slint::PhysicalSize::new(1280, 800));
        ui.set_page(crate::Page::Mods);
        let m = ui.global::<Mods>();
        show_settings(&m, (0..60).map(|n| row(n, false, tabs)).collect(), None);
        m.set_settings_laid_out(tabs);
        if tabs {
            let tab = |name: &str| crate::SettingTab {
                name: name.into(),
                developer: false,
            };
            m.set_settings_tabs(ModelRc::from(
                [tab("Seed"), tab("World"), tab("Items")].as_slice(),
            ));
        }
        m.set_showing_settings(true);
        let pressed = Rc::new(Cell::new(-1));
        let flag = pressed.clone();
        m.on_set_setting(move |index, _, _| flag.set(index));
        ui.show().unwrap();
        slint::platform::update_timers_and_animations();
        window.dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(300., 450.),
            delta_x: 0.,
            delta_y: -600.,
        });
        slint::platform::update_timers_and_animations();
        // (short of the scrollbar, where a click scrolls the page)
        let (at, index) = (300..760)
            .step_by(10)
            .flat_map(|y| (200..790).step_by(10).map(move |x| (x, y)))
            .map(|(x, y)| slint::LogicalPosition::new(x as f32, y as f32))
            .find_map(|at| row_at(&window, &pressed, at).map(|i| (at, i)))
            .expect("a switch on the page");
        assert!(index > 3, "the page scrolled down (row {index} at {at:?})");
        (ui, window, pressed, at, index)
    }

    #[test]
    fn the_page_keeps_its_place_when_a_setting_changes() {
        for tabs in [true, false] {
            let (ui, window, pressed, at, index) = scrolled_page(tabs);
            let m = ui.global::<Mods>();
            let i = index as usize;
            // (the switch pressed is saved: its row read again, and put there anew)
            let rows = (0..60).map(|n| row(n, n == i, tabs)).collect();
            show_settings(&m, rows, Some(i));
            slint::platform::update_timers_and_animations();
            assert_eq!(
                row_at(&window, &pressed, at),
                Some(index),
                "a switch saved (tabs: {tabs})"
            );
            // (a list's save that failed: its row, unchanged, put there anew)
            let rows = (0..60).map(|n| row(n, n == i, tabs)).collect();
            show_settings(&m, rows, Some(i));
            slint::platform::update_timers_and_animations();
            assert_eq!(
                row_at(&window, &pressed, at),
                Some(index),
                "a save tried (tabs: {tabs})"
            );
            // (a preset chosen in the first row: most rows change at once)
            let rows = (0..60).map(|n| row(n, n % 3 != 0, tabs)).collect();
            show_settings(&m, rows, Some(0));
            slint::platform::update_timers_and_animations();
            assert_eq!(
                row_at(&window, &pressed, at),
                Some(index),
                "a preset chosen (tabs: {tabs})"
            );
            // (a list's save, the first tab's last row: made anew, at the end of a page scrolled to it)
            let rows = (0..60).map(|n| row(n, n % 3 != 0, tabs)).collect();
            show_settings(&m, rows, Some(19));
            slint::platform::update_timers_and_animations();
            assert_eq!(
                row_at(&window, &pressed, at),
                Some(index),
                "a list saved (tabs: {tabs})"
            );
            ui.hide().unwrap();
        }
    }

    /// A laid-out page of `rows` in one tab ("Seed"), drawn in a software window, with what its callbacks were called
    /// with: "set <row> <value>", "reset <row>".
    fn laid_out_page(
        rows: Vec<crate::ModSetting>,
        tests: bool,
    ) -> (
        MainWindow,
        Rc<MinimalSoftwareWindow>,
        Rc<std::cell::RefCell<Vec<String>>>,
    ) {
        let _ = slint::platform::set_platform(Box::new(TestDisplay));
        let ui = MainWindow::new().unwrap();
        let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
        window.set_size(slint::PhysicalSize::new(1280, 800));
        ui.set_page(crate::Page::Mods);
        // (as `shell::bind` answers it: a list steps from the value it shows)
        ui.global::<crate::MenuValues>().on_index(|model, value| {
            model
                .iter()
                .position(|entry| entry == value)
                .map_or(-1, |i| i as i32)
        });
        let m = ui.global::<Mods>();
        show_settings(&m, rows, None);
        m.set_settings_laid_out(true);
        m.set_settings_tests(tests);
        m.set_settings_tabs(ModelRc::from(
            [crate::SettingTab {
                name: "Seed".into(),
                developer: false,
            }]
            .as_slice(),
        ));
        m.set_showing_settings(true);
        let calls = Rc::new(std::cell::RefCell::new(Vec::new()));
        let said = calls.clone();
        m.on_set_setting(move |index, value, _| {
            said.borrow_mut().push(format!("set {index} {value}"))
        });
        let said = calls.clone();
        m.on_reset_setting(move |index| said.borrow_mut().push(format!("reset {index}")));
        ui.show().unwrap();
        slint::platform::update_timers_and_animations();
        (ui, window, calls)
    }

    /// The points of the page's rows' side to try, top to bottom.
    fn points() -> impl Iterator<Item = slint::LogicalPosition> {
        (60..780)
            .step_by(8)
            .flat_map(|y| (20..1000).step_by(8).map(move |x| (x, y)))
            .map(|(x, y)| slint::LogicalPosition::new(x as f32, y as f32))
    }

    fn click(window: &MinimalSoftwareWindow, at: slint::LogicalPosition) {
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed {
            position: at,
            button,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: at,
            button,
        });
        slint::platform::update_timers_and_animations();
    }

    fn key(window: &MinimalSoftwareWindow, text: &str) {
        let text = slint::SharedString::from(text);
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        slint::platform::update_timers_and_animations();
    }

    /// Where a row's switch is drawn (37 wide, short of the three dots or, without them, of the row's padding), a click
    /// turns the mod off or on; left of it, it chooses the row.
    #[test]
    fn a_row_s_switch_is_pressed_where_it_is_drawn() {
        for switches_only in [false, true] {
            let _ = slint::platform::set_platform(Box::new(TestDisplay));
            let ui = MainWindow::new().unwrap();
            let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
            window.set_size(slint::PhysicalSize::new(1280, 800));
            ui.set_page(crate::Page::Mods);
            let m = ui.global::<Mods>();
            m.set_section("installed".into());
            m.set_switches_only(switches_only);
            m.set_own_count(1);
            m.set_own_rows(ModelRc::from(
                [crate::ModRow {
                    name: "Example".into(),
                    active: true,
                    switchable: true,
                    ..Default::default()
                }]
                .as_slice(),
            ));
            let (chosen, toggled) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
            let flag = chosen.clone();
            m.on_select(move |_| flag.set(true));
            let flag = toggled.clone();
            m.on_action(move |action| flag.set(flag.get() || action == "toggle"));
            ui.show().unwrap();
            slint::platform::update_timers_and_animations();
            let press = |x: i32, y: i32| {
                chosen.set(false);
                toggled.set(false);
                // (the three dots open their menu over the page)
                ui.global::<crate::Shell>().set_popup(crate::Popup::Closed);
                click(&window, slint::LogicalPosition::new(x as f32, y as f32));
                chosen.get().then_some(toggled.get())
            };
            // (the row's places, left to right: whether a click there, which chooses it, turned it)
            let y = (100..780)
                .step_by(8)
                .find(|y| press(300, *y).is_some())
                .expect("the mod's row")
                + 16;
            let places: Vec<_> = (300..1270)
                .filter_map(|x| Some((x, press(x, y)?)))
                .collect();
            let edge = places.last().unwrap().0 + 1;
            let end = edge - if switches_only { 16 } else { 58 };
            let turns = |from: i32, to: i32| {
                places
                    .iter()
                    .filter(|(x, _)| (from..to).contains(x))
                    .map(|(_, toggled)| *toggled)
                    .collect::<Vec<_>>()
            };
            assert_eq!(turns(end - 37, end), [true; 37], "{switches_only}");
            assert_eq!(turns(end - 97, end - 67), [false; 30], "{switches_only}");
            ui.hide().unwrap();
        }
    }

    fn laid_out_row(label: &str, kind: &str, value: &str) -> crate::ModSetting {
        crate::ModSetting {
            label: label.into(),
            help: "What it does.".into(),
            tab: 0,
            kind: kind.into(),
            value: value.into(),
            editable: true,
            is_default: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_changed_row_has_its_reset_on_the_row_and_a_switch_saves_the_other_value() {
        let mut changed = laid_out_row("Changed", "toggle", "true");
        changed.is_default = false;
        changed.marked = true;
        let rows = vec![laid_out_row("Plain", "toggle", "false"), changed];
        let (ui, window, calls) = laid_out_page(rows, false);
        for at in points() {
            click(&window, at);
        }
        let calls = calls.borrow();
        // (its Reset is on the row, no "?" to open first; a row at its default has none)
        assert!(calls.iter().any(|c| c == "reset 1"), "{calls:?}");
        assert!(calls.iter().all(|c| c != "reset 0"), "{calls:?}");
        // (each switch asks for the value it does not have)
        assert!(calls.iter().any(|c| c == "set 0 true"), "{calls:?}");
        assert!(calls.iter().any(|c| c == "set 1 false"), "{calls:?}");
        ui.hide().unwrap();
    }

    #[test]
    fn a_secret_with_a_value_has_its_reset_on_the_row() {
        // (a secret's row has no mark, its Reset it has: one with no value set, or changed only in the game, has none)
        let mut set = laid_out_row("Key", "field", "");
        set.is_default = false;
        let mut in_game = set.clone();
        in_game.editable = false;
        let rows = vec![laid_out_row("Empty", "field", ""), set, in_game];
        let (ui, window, calls) = laid_out_page(rows, false);
        for at in points() {
            click(&window, at);
        }
        let mut calls = calls.borrow().clone();
        calls.dedup();
        assert_eq!(calls, ["reset 1"]);
        ui.hide().unwrap();
    }

    #[test]
    fn a_list_saved_shows_the_value_read_again_not_the_one_picked() {
        let mut list = laid_out_row("Mode", "choice", "0");
        list.options = ModelRc::from(
            [
                slint::SharedString::from("One"),
                "Two".into(),
                "Three".into(),
            ]
            .as_slice(),
        );
        let rows = vec![list];
        let (ui, window, calls) = laid_out_page(rows.clone(), false);
        let m = ui.global::<Mods>();
        // (its list, found and closed again; Down picks the next value)
        let found = points().any(|at| {
            click(&window, at);
            key(
                &window,
                &slint::SharedString::from(slint::platform::Key::Escape),
            );
            key(
                &window,
                &slint::SharedString::from(slint::platform::Key::DownArrow),
            );
            !calls.borrow().is_empty()
        });
        assert!(found, "a list on the page");
        assert_eq!(*calls.borrow(), ["set 0 1"]);
        calls.borrow_mut().clear();
        // (the save failed: the row read again is as it was, and the list shows it again, so Down picks Two again)
        show_settings(&m, rows, Some(0));
        slint::platform::update_timers_and_animations();
        key(
            &window,
            &slint::SharedString::from(slint::platform::Key::DownArrow),
        );
        assert_eq!(*calls.borrow(), ["set 0 1"]);
        ui.hide().unwrap();
    }

    #[test]
    fn a_list_and_a_box_used_before_show_the_value_a_preset_fills_in() {
        let list = |value: &str| {
            let mut list = laid_out_row("Mode", "choice", value);
            list.options = ModelRc::from(
                [
                    slint::SharedString::from("One"),
                    "Two".into(),
                    "Three".into(),
                ]
                .as_slice(),
            );
            list
        };
        for laid_out in [true, false] {
            let (ui, window, calls) = laid_out_page(vec![list("0")], false);
            let m = ui.global::<Mods>();
            m.set_settings_laid_out(laid_out);
            slint::platform::update_timers_and_animations();
            let escape = slint::SharedString::from(slint::platform::Key::Escape);
            let down = slint::SharedString::from(slint::platform::Key::DownArrow);
            let up = slint::SharedString::from(slint::platform::Key::UpArrow);
            let found = points().any(|at| {
                click(&window, at);
                key(&window, &escape);
                key(&window, &down);
                !calls.borrow().is_empty()
            });
            assert!(found, "a list on the page (laid out: {laid_out})");
            assert_eq!(*calls.borrow(), ["set 0 1"]);
            show_settings(&m, vec![list("1")], Some(0));
            slint::platform::update_timers_and_animations();
            calls.borrow_mut().clear();
            // (then another row's save, a preset's, sets it to Three: Up from there is Two)
            show_settings(&m, vec![list("2")], None);
            slint::platform::update_timers_and_animations();
            key(&window, &up);
            assert_eq!(*calls.borrow(), ["set 0 1"], "laid out: {laid_out}");
            ui.hide().unwrap();
        }
        let (ui, window, calls) = laid_out_page(vec![laid_out_row("Name", "field", "abc")], false);
        let m = ui.global::<Mods>();
        let enter = slint::SharedString::from(slint::platform::Key::Return);
        let found = points().any(|at| {
            click(&window, at);
            key(&window, "x");
            key(&window, &enter);
            !calls.borrow().is_empty()
        });
        assert!(found, "a box on the page");
        show_settings(
            &m,
            vec![laid_out_row("Name", "field", "from the preset")],
            None,
        );
        slint::platform::update_timers_and_animations();
        calls.borrow_mut().clear();
        key(&window, &enter);
        assert_eq!(*calls.borrow(), ["set 0 from the preset"]);
        ui.hide().unwrap();
    }

    #[test]
    fn a_text_row_saves_on_enter_with_no_save_button() {
        let rows = vec![laid_out_row("Name", "field", "abc")];
        let (ui, window, calls) = laid_out_page(rows, false);
        // (no button saves it)
        for at in points() {
            click(&window, at);
        }
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());
        // (typed in its box, Enter saves what was typed)
        let saved = points().find_map(|at| {
            click(&window, at);
            key(&window, "x");
            key(
                &window,
                &slint::SharedString::from(slint::platform::Key::Return),
            );
            calls.borrow().first().cloned()
        });
        let saved = saved.expect("Enter in the box saves it");
        assert!(
            saved.starts_with("set 0 ") && saved.contains('x'),
            "{saved}"
        );
        // (read again after the save, as it was (the builder refused it): the box shows the value read, not what was
        // typed, so Enter again saves that)
        calls.borrow_mut().clear();
        let m = ui.global::<Mods>();
        show_settings(&m, vec![laid_out_row("Name", "field", "abc")], Some(0));
        slint::platform::update_timers_and_animations();
        key(
            &window,
            &slint::SharedString::from(slint::platform::Key::Return),
        );
        assert_eq!(*calls.borrow(), ["set 0 abc"]);
        ui.hide().unwrap();
    }

    #[test]
    fn a_read_only_row_copies_its_value_and_has_no_box() {
        let mut code = laid_out_row("Share code", "field", "ABCD-1234");
        code.editable = false;
        code.read_only = true;
        code.is_default = false;
        code.shown = "ABCD-1234".into();
        let (ui, window, calls) = laid_out_page(vec![code], false);
        CLIPBOARD.with(|c| c.replace(None));
        let copied = points().any(|at| {
            click(&window, at);
            key(&window, "x");
            key(
                &window,
                &slint::SharedString::from(slint::platform::Key::Return),
            );
            CLIPBOARD.with(|c| c.borrow().as_deref() == Some("ABCD-1234"))
        });
        assert!(copied, "its Copy puts its value on the clipboard");
        // (nothing to type in, nothing saved)
        for at in points() {
            click(&window, at);
            key(&window, "x");
            key(
                &window,
                &slint::SharedString::from(slint::platform::Key::Return),
            );
        }
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());
        ui.hide().unwrap();
    }

    #[test]
    fn show_test_settings_is_a_switch_that_shows_the_developer_rows() {
        let mut debug = laid_out_row("Debug", "toggle", "false");
        debug.developer = true;
        let rows = vec![laid_out_row("Plain", "toggle", "false"), debug];
        let (ui, window, calls) = laid_out_page(rows, true);
        let m = ui.global::<Mods>();
        assert!(!m.get_settings_show_tests());
        let rows_clicked = |calls: &std::cell::RefCell<Vec<String>>| {
            let mut rows: Vec<String> = calls.borrow().iter().map(|c| c[..5].to_owned()).collect();
            rows.sort();
            rows.dedup();
            calls.borrow_mut().clear();
            rows
        };
        // (hidden at first: only the first row's switch is there; one click shows them)
        let mut shown = false;
        for at in points() {
            click(&window, at);
            if m.get_settings_show_tests() {
                shown = true;
                break;
            }
        }
        assert!(shown, "a Show test settings switch");
        assert!(rows_clicked(&calls).iter().all(|r| r == "set 0"));
        for at in points().filter(|at| at.x > 200.) {
            click(&window, at);
        }
        assert_eq!(rows_clicked(&calls), ["set 0", "set 1"]);
        ui.hide().unwrap();
    }

    /// A laid-out page of `count` tabs with one switch in each, and Show test settings under them.
    fn page_of_tabs(
        count: usize,
    ) -> (
        MainWindow,
        Rc<MinimalSoftwareWindow>,
        Rc<std::cell::RefCell<Vec<String>>>,
    ) {
        let rows = (0..count)
            .map(|n| {
                let mut row = laid_out_row(&format!("Setting {n}"), "toggle", "false");
                row.tab = n as i32;
                row
            })
            .collect();
        let (ui, window, calls) = laid_out_page(rows, true);
        let tabs: Vec<_> = (0..count)
            .map(|n| crate::SettingTab {
                name: format!("Tab {n}").into(),
                developer: false,
            })
            .collect();
        ui.global::<Mods>()
            .set_settings_tabs(ModelRc::from(tabs.as_slice()));
        slint::platform::update_timers_and_animations();
        (ui, window, calls)
    }

    #[test]
    fn a_page_of_many_tabs_scrolls_them() {
        let (ui, window, calls) = page_of_tabs(40);
        let m = ui.global::<Mods>();
        // (where a tab's one switch is, the same on every tab)
        let switch = points()
            .filter(|at| at.x > 230.)
            .find(|at| {
                click(&window, *at);
                !calls.borrow().is_empty()
            })
            .expect("the first tab's switch");
        // (the tabs pressed down the column, as the row each shows)
        let pressed = || {
            calls.borrow_mut().clear();
            for y in (190..780).step_by(8) {
                click(&window, slint::LogicalPosition::new(100., y as f32));
                click(&window, switch);
            }
            calls.borrow().clone()
        };
        let first = pressed();
        assert!(first.iter().any(|c| c == "set 0 true"), "{first:?}");
        assert!(first.iter().all(|c| c != "set 39 true"), "{first:?}");
        window.dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(100., 450.),
            delta_x: 0.,
            delta_y: -5000.,
        });
        slint::platform::update_timers_and_animations();
        let shown = m.get_settings_show_tests();
        let last = pressed();
        assert!(last.iter().any(|c| c == "set 39 true"), "{last:?}");
        // (Show test settings, under them, is reached as well)
        let tests = (190..780).step_by(8).any(|y| {
            click(&window, slint::LogicalPosition::new(50., y as f32));
            m.get_settings_show_tests() != shown
        });
        assert!(tests, "Show test settings under the last tab");
        // (with the keyboard: a tab the focus comes to is brought into view)
        window.dispatch_event(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(100., 450.),
            delta_x: 0.,
            delta_y: 5000.,
        });
        slint::platform::update_timers_and_animations();
        click(&window, slint::LogicalPosition::new(100., 210.));
        for _ in 0..30 {
            key(
                &window,
                &slint::SharedString::from(slint::platform::Key::Tab),
            );
        }
        // (the scroll there is animated)
        std::thread::sleep(std::time::Duration::from_millis(600));
        slint::platform::update_timers_and_animations();
        let focused = pressed();
        assert!(focused.iter().any(|c| c == "set 30 true"), "{focused:?}");
        ui.hide().unwrap();
    }

    #[test]
    fn a_tab_s_name_stands_clear_of_its_button_s_edge() {
        let (ui, window, _) = page_of_tabs(2);
        window.request_redraw();
        let mut pixels = vec![slint::Rgb8Pixel::default(); 1280 * 800];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 1280);
        });
        // (the second tab, not chosen, has no outline: the first thing drawn in it is its name; the column starts at the
        // page's own margin)
        let (left, page) = (28, pixels[500 * 1280 + 10]);
        let name = (left..190)
            .find(|x| (242..274).any(|y| pixels[y * 1280 + x] != page))
            .expect("the second tab's name");
        assert!(name >= left + 8, "its name starts at {name}");
        ui.hide().unwrap();
    }

    #[test]
    fn a_narrow_page_shows_its_controls_without_scrolling_sideways() {
        for width in [1000, 1100, 1200, 1280] {
            let mut list = laid_out_row("Preset", "choice", "0");
            list.is_default = false;
            list.marked = true;
            list.detail = "More.".into();
            list.options = ModelRc::from([slint::SharedString::from("One")].as_slice());
            let mut switch = laid_out_row("Open doors", "toggle", "false");
            switch.badge = "Experimental".into();
            switch.detail = "More.".into();
            let (ui, window, calls) = laid_out_page(vec![list, switch], false);
            window.set_size(slint::PhysicalSize::new(width, 800));
            slint::platform::update_timers_and_animations();
            // (the switch's left end: the rows moved sideways by a hair leave it)
            let at = points()
                .filter(|at| at.x > 230.)
                .find(|at| {
                    click(&window, *at);
                    calls.borrow().iter().any(|c| c == "set 1 true")
                })
                .expect("the switch");
            calls.borrow_mut().clear();
            window.dispatch_event(WindowEvent::PointerScrolled {
                position: at,
                delta_x: -600.,
                delta_y: 0.,
            });
            slint::platform::update_timers_and_animations();
            click(&window, at);
            assert_eq!(*calls.borrow(), ["set 1 true"], "{width} wide");
            ui.hide().unwrap();
        }
    }

    /// Row 0's box on the page, found by typing in it and pressing Enter, its row then read again as `rows`: where it is.
    fn box_of(
        ui: &MainWindow,
        window: &MinimalSoftwareWindow,
        calls: &std::cell::RefCell<Vec<String>>,
        rows: Vec<crate::ModSetting>,
    ) -> slint::LogicalPosition {
        let enter = slint::SharedString::from(slint::platform::Key::Return);
        let at = points()
            .filter(|at| at.x > 230.)
            .find(|at| {
                click(window, *at);
                key(window, "x");
                key(window, &enter);
                calls.borrow().iter().any(|c| c.starts_with("set 0 "))
            })
            .expect("a box on the page");
        show_settings(&ui.global::<Mods>(), rows, Some(0));
        slint::platform::update_timers_and_animations();
        calls.borrow_mut().clear();
        at
    }

    /// Types `text` at the end of the box at `at`, and does not press Enter.
    fn type_in(window: &MinimalSoftwareWindow, at: slint::LogicalPosition, text: &str) {
        click(window, at);
        key(
            window,
            &slint::SharedString::from(slint::platform::Key::End),
        );
        for letter in text.chars() {
            key(window, &letter.to_string());
        }
    }

    #[test]
    fn text_typed_and_not_saved_yet_stays_when_the_window_is_resized() {
        let enter = slint::SharedString::from(slint::platform::Key::Return);
        let mut secret = laid_out_row("Key", "field", "");
        secret.is_default = false;
        for (row, saved) in [
            (laid_out_row("Name", "field", "abc"), "set 0 abcdef"),
            (secret, "set 0 def"),
        ] {
            let rows = vec![row, laid_out_row("Doors", "toggle", "false")];
            let (ui, window, calls) = laid_out_page(rows.clone(), false);
            let at = box_of(&ui, &window, &calls, rows.clone());
            type_in(&window, at, "de");
            // (narrow, where the box goes under its name, and wide again: it keeps the text, the keyboard and the
            // cursor; so it does when another row is read again)
            for width in [1000, 1280] {
                window.set_size(slint::PhysicalSize::new(width, 800));
                slint::platform::update_timers_and_animations();
                window.request_redraw();
                let mut pixels = vec![slint::Rgb8Pixel::default(); width as usize * 800];
                window.draw_if_needed(|renderer| {
                    renderer.render(&mut pixels, width as usize);
                });
                slint::platform::update_timers_and_animations();
            }
            let mut other = rows;
            other[1].value = "true".into();
            show_settings(&ui.global::<Mods>(), other, Some(1));
            slint::platform::update_timers_and_animations();
            key(&window, "f");
            key(&window, &enter);
            assert_eq!(*calls.borrow(), [saved]);
            ui.hide().unwrap();
        }
    }

    #[test]
    fn text_typed_and_not_saved_yet_stays_when_its_row_is_hidden_and_shown_again() {
        let enter = slint::SharedString::from(slint::platform::Key::Return);
        let tab = |name: &str| crate::SettingTab {
            name: name.into(),
            developer: false,
        };
        for tests in [false, true] {
            let mut name = laid_out_row("Name", "field", "abc");
            name.developer = tests;
            let mut other = laid_out_row("Doors", "toggle", "false");
            other.tab = 1;
            let rows = vec![name, other];
            let (ui, window, calls) = laid_out_page(rows.clone(), false);
            let m = ui.global::<Mods>();
            m.set_settings_show_tests(tests);
            m.set_settings_tabs(ModelRc::from([tab("Seed"), tab("World")].as_slice()));
            slint::platform::update_timers_and_animations();
            let at = box_of(&ui, &window, &calls, rows.clone());
            type_in(&window, at, "de");
            // (another tab and back, or Show test settings off and on)
            let hide_and_show = |between: &dyn Fn()| {
                if tests {
                    m.set_settings_show_tests(false);
                } else {
                    click(&window, slint::LogicalPosition::new(100., 258.));
                }
                slint::platform::update_timers_and_animations();
                between();
                click(&window, at);
                key(&window, &enter);
                let hidden = calls.borrow().iter().all(|c| !c.starts_with("set 0 "));
                assert!(hidden, "the box is hidden");
                calls.borrow_mut().clear();
                if tests {
                    m.set_settings_show_tests(true);
                } else {
                    click(&window, slint::LogicalPosition::new(100., 210.));
                }
                slint::platform::update_timers_and_animations();
                click(&window, at);
                key(&window, &enter);
            };
            hide_and_show(&|| {});
            assert_eq!(*calls.borrow(), ["set 0 abcde"], "test row: {tests}");
            calls.borrow_mut().clear();
            // (a preset's value filled in while it is hidden replaces it, as it does in sight)
            hide_and_show(&|| {
                let mut filled = rows.clone();
                filled[0].value = "preset".into();
                show_settings(&m, filled, None);
                slint::platform::update_timers_and_animations();
            });
            assert_eq!(*calls.borrow(), ["set 0 preset"], "test row: {tests}");
            ui.hide().unwrap();
        }
    }

    /// The rows of pixels drawn in a strip of the page, from its left `x` to its right, between y 190 and 420 (what
    /// differs from the panel's own colour), as their first and last.
    fn drawn_rows(
        pixels: &[slint::Rgb8Pixel],
        width: usize,
        x: std::ops::Range<usize>,
    ) -> (usize, usize) {
        let panel = pixels[700 * width + 400];
        let differs = |p: slint::Rgb8Pixel| {
            p.r.abs_diff(panel.r) as u32
                + p.g.abs_diff(panel.g) as u32
                + p.b.abs_diff(panel.b) as u32
                > 40
        };
        let rows: Vec<usize> = (190..420)
            .filter(|y| x.clone().any(|x| differs(pixels[y * width + x])))
            .collect();
        (
            *rows.first().expect("something drawn"),
            *rows.last().unwrap(),
        )
    }

    #[test]
    fn a_control_lines_up_with_its_name() {
        for (kind, value, more) in [
            ("toggle", "false", true),
            ("toggle", "false", false),
            ("field", "abc", false),
            ("field", "abc", true),
            ("choice", "0", false),
            ("slider", "3", false),
        ] {
            let mut row = laid_out_row("Doors", kind, value);
            row.help = "".into();
            row.options = ModelRc::from([slint::SharedString::from("One")].as_slice());
            row.steps = 19;
            if more {
                row.detail = "More.".into();
            }
            let (ui, window, _) = laid_out_page(vec![row], false);
            window.request_redraw();
            let mut pixels = vec![slint::Rgb8Pixel::default(); 1280 * 800];
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 1280);
            });
            // (its name's middle, and its control's, without the control's own room around it)
            let (top, bottom) = drawn_rows(&pixels, 1280, 240..300);
            let (c_top, c_bottom) = drawn_rows(&pixels, 1280, 530..800);
            let (name, control) = ((top + bottom) as i32, (c_top + c_bottom) as i32);
            assert!(
                (name - control).abs() <= 4,
                "{kind} (a ? beside its name: {more}): name {top}..{bottom}, control {c_top}..{c_bottom}"
            );
            ui.hide().unwrap();
        }
    }

    /// A text the page shows, and where its words are drawn (its box can be higher and wider).
    #[derive(Debug)]
    struct Shown {
        text: String,
        left: f32,
        right: f32,
        top: f32,
        bottom: f32,
        /// What shows of a scrolled page it is on, top and bottom.
        view: (f32, f32),
        /// The right edge of what cuts it off: that page, or its card or panel.
        edge: f32,
        /// How much of it its own box cuts off, with no "…" to say so.
        lost: f32,
    }

    /// Texts drawn over another, a line for each two, and texts cut off: by their own box, or past the right edge of the
    /// page they are on.
    fn out_of_place(texts: &[Shown]) -> Vec<String> {
        let mut faults = Vec::new();
        for (i, a) in texts.iter().enumerate() {
            if a.right > a.edge + 0.6 {
                faults.push(format!("{} px past its panel: {a:?}", a.right - a.edge));
            }
            if a.lost > 0.6 {
                faults.push(format!("{} px cut off by its box: {a:?}", a.lost));
            }
            for b in &texts[i + 1..] {
                let across = a.right.min(b.right) - a.left.max(b.left);
                let top = a.top.max(b.top).max(a.view.0).max(b.view.0);
                let bottom = a.bottom.min(b.bottom).min(a.view.1).min(b.view.1);
                if across > 0.6 && bottom - top > 0.6 {
                    faults.push(format!("{} px of {a:?} over {b:?}", bottom - top));
                }
            }
        }
        faults
    }

    /// The texts the page shows, each as wide as its words or, cut short, its box; and how much wider than its view
    /// the widest scrolled content is (but for the header's tabs, which scroll sideways).
    fn shown_texts(window: &Rc<MinimalSoftwareWindow>) -> (Vec<Shown>, f32) {
        use i_slint_core::item_rendering::RenderText;
        use i_slint_core::item_tree::ParentItemTraversalMode;
        use i_slint_core::items::{Clip, ComplexText, Flickable, ItemRef, SimpleText};
        use i_slint_core::items::{TextHorizontalAlignment, TextVerticalAlignment};
        use i_slint_core::items::{TextOverflow, TextWrap};
        use i_slint_core::layout::Orientation;
        let adapter: Rc<dyn WindowAdapter> = window.clone();
        let page = i_slint_core::window::WindowInner::from_pub(window.window()).component();
        let (mut texts, mut sideways) = (Vec::new(), 0f32);
        i_slint_core::item_tree::ItemRc::new_root(page).visit_descendants(|item| {
            let place = item.geometry();
            if let Some(view) = ItemRef::downcast_pin::<Flickable>(item.borrow())
                && item.map_to_window(place.origin).y >= 76.
            {
                sideways = sideways.max(view.content_width().get() - place.size.width);
            }
            macro_rules! text_of {
                ($kind:ty) => {
                    ItemRef::downcast_pin::<$kind>(item.borrow()).map(|t| {
                        (
                            t.text().to_string(),
                            t.horizontal_alignment(),
                            t.vertical_alignment(),
                            RenderText::wrap(t.as_ref()) == TextWrap::NoWrap
                                && RenderText::overflow(t.as_ref()) == TextOverflow::Clip,
                        )
                    })
                };
            }
            if let Some((text, across, down, one_line)) =
                text_of!(ComplexText).or_else(|| text_of!(SimpleText))
                && item.is_visible()
                && !text.is_empty()
            {
                let at = item.map_to_window(place.origin);
                let needs = |orientation, other| {
                    item.borrow()
                        .as_ref()
                        .layout_info(orientation, other, &adapter, item)
                        .preferred
                };
                let height = needs(Orientation::Vertical, place.size.width);
                let words = needs(Orientation::Horizontal, -1.);
                let width = words.min(place.size.width);
                // (words that wrap or end in "…" need some room too)
                let lost = if one_line || width < 1. {
                    words - width
                } else {
                    0.
                };
                let left = at.x
                    + match across {
                        TextHorizontalAlignment::Center => (place.size.width - width) / 2.,
                        TextHorizontalAlignment::Right => place.size.width - width,
                        _ => 0.,
                    };
                let top = at.y
                    + match down {
                        TextVerticalAlignment::Center => (place.size.height - height) / 2.,
                        TextVerticalAlignment::Bottom => place.size.height - height,
                        _ => 0.,
                    };
                let (mut view, mut edge) = ((f32::MIN, f32::MAX), f32::MAX);
                let mut seen = (left, left + width);
                let mut around = item.parent_item(ParentItemTraversalMode::StopAtPopups);
                while let Some(outer) = around {
                    if ItemRef::downcast_pin::<Flickable>(outer.borrow()).is_some()
                        || ItemRef::downcast_pin::<Clip>(outer.borrow()).is_some_and(|c| c.clip())
                    {
                        let shows = outer.geometry();
                        let corner = outer.map_to_window(shows.origin);
                        let (top, right) = (corner.y, corner.x + shows.size.width);
                        view = (view.0.max(top), view.1.min(top + shows.size.height));
                        if top >= 76. {
                            edge = edge.min(right);
                        } else {
                            // (the header's tabs scroll sideways)
                            seen = (seen.0.max(corner.x), seen.1.min(right));
                        }
                    }
                    around = outer.parent_item(ParentItemTraversalMode::StopAtPopups);
                }
                texts.push(Shown {
                    view,
                    edge,
                    lost,
                    text,
                    left: seen.0,
                    right: seen.1.max(seen.0),
                    top,
                    bottom: top + height,
                });
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
        (texts, sideways)
    }

    /// Help, or a value, of many lines in any column of the page.
    const MANY_LINES: &str = "How long the light goes on once you put the lantern away, before it \
        fades out, and then more words, so that it takes many lines in any column of the page.";

    /// A changed setting with everything on its row: "?", a badge and Reset.
    fn full_row(label: &str, kind: &str, help: &str) -> crate::ModSetting {
        let mut row = laid_out_row(label, kind, "0");
        row.help = help.into();
        row.detail = MANY_LINES.into();
        row.badge = "Experimental".into();
        row.is_default = false;
        row.marked = true;
        // (its control's own text, which nothing may run under)
        row.shown = "4".into();
        row.options = ModelRc::from([slint::SharedString::from("The value picked")].as_slice());
        row
    }

    /// Rows whose names, help and values take many lines, short ones between them.
    fn long_rows() -> Vec<crate::ModSetting> {
        let name = "Experimental: Turn the view back slowly when the lantern goes out";
        let mut value = laid_out_row("Oil", "field", "");
        value.editable = false;
        value.shown = MANY_LINES.into();
        value.help = MANY_LINES.into();
        let mut amount = full_row("Amount", "slider", "How much.");
        amount.shown = MANY_LINES.into();
        let mut rows = vec![
            full_row("Light", "toggle", MANY_LINES),
            laid_out_row("Lamp", "toggle", "false"),
            full_row(name, "slider", "The view turns back by itself."),
            full_row(name, "choice", MANY_LINES),
            amount,
            value,
            laid_out_row("Last", "toggle", "false"),
        ];
        rows[0].heading = "Light".into();
        rows[3].heading = "Camera".into();
        rows
    }

    /// `laid_out_page` in a window `width` wide, and high enough to show every row.
    fn high_page(
        rows: Vec<crate::ModSetting>,
        width: u32,
    ) -> (MainWindow, Rc<MinimalSoftwareWindow>) {
        let (ui, window, _) = laid_out_page(rows, false);
        window.set_size(slint::PhysicalSize::new(width, 3000));
        slint::platform::update_timers_and_animations();
        (ui, window)
    }

    #[test]
    fn no_text_of_a_laid_out_page_is_drawn_over_another() {
        let mut faults = Vec::new();
        for width in [900, 1000, 1190, 1280, 1400, 1920] {
            let (ui, window) = high_page(long_rows(), width);
            // (the first setting's "?" open: its long text under its long help)
            let (texts, _) = shown_texts(&window);
            let more = texts.iter().find(|t| t.text == "?").expect("a ?");
            let at = slint::LogicalPosition::new(
                (more.left + more.right) / 2.,
                (more.top + more.bottom) / 2.,
            );
            click(&window, at);
            let (texts, _) = shown_texts(&window);
            let long = texts.iter().filter(|t| t.text == MANY_LINES).count();
            assert_eq!(long, 6, "three helps, the open ?'s text and two values");
            for fault in out_of_place(&texts) {
                faults.push(format!("{width} wide: {fault}"));
            }
            ui.hide().unwrap();
        }
        assert!(faults.is_empty(), "{}", faults.join("\n"));
    }

    /// Pages with a side panel or a row of buttons by their title, as narrow as a page gets (Home as the window, the
    /// others 900 px), in languages with long words for them.
    #[test]
    fn no_text_of_a_narrow_page_is_drawn_over_another() {
        use crate::{Game, GameStep, Page};
        let mut faults = Vec::new();
        for (page, language, width) in [
            (Page::Home, "de", 900),
            (Page::Home, "fr", 900),
            (Page::Home, "en-US", 440),
            (Page::Home, "de", 440),
            (Page::Home, "fr", 440),
            (Page::Home, "fr", 520),
            (Page::Mods, "de", 900),
            (Page::Mods, "ru", 900),
            (Page::Mods, "pt-BR", 900),
            (Page::Versions, "de", 900),
            (Page::Versions, "fr", 900),
            (Page::Saves, "fr", 900),
            (Page::Saves, "ru", 900),
            (Page::Profiles, "es", 900),
            (Page::Build, "en-US", 900),
            (Page::Build, "pl", 900),
            (Page::Settings, "ru", 900),
        ] {
            let _ = slint::platform::set_platform(Box::new(TestDisplay));
            let ui = MainWindow::new().unwrap();
            let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
            window.set_size(slint::PhysicalSize::new(width, 800));
            let locale = ui.global::<crate::Locale>();
            locale.set_language(language.into());
            crate::i18n::bind_messages(&locale);
            ui.global::<Mods>().set_own_count(3);
            if language == "pt-BR" {
                // (Add mods, whose three buttons leave no room for its title there)
                ui.global::<Mods>().set_section("discover".into());
            }
            let game = ui.global::<Game>();
            game.set_step(GameStep::Files);
            if language == "de" {
                // (Home's "Checked: 2h ago." and its longer link)
                game.set_last_version_check("before".into());
                game.on_version_check_age(|_, _| 125);
            }
            let players = ui.global::<crate::Players>();
            let player = crate::PlayerRow {
                id: "one".into(),
                name: "One".into(),
                mod_count: 4,
                save_count: 3,
                ..Default::default()
            };
            players.set_profiles(ModelRc::from([player].as_slice()));
            let left_out = crate::LeftOutModule::default();
            let version = crate::VersionRow {
                id: "one".into(),
                title: "A pull request with a long title".into(),
                left_out: ModelRc::from([left_out].as_slice()),
                ..Default::default()
            };
            game.set_version_rows(ModelRc::from([version].as_slice()));
            game.set_selected(0);
            game.set_inspected_index(0);
            game.set_build_space(MANY_LINES.into());
            game.set_requirements(MANY_LINES.into());
            game.set_tools_note(MANY_LINES.into());
            game.set_tools_failed(true);
            ui.set_page(page);
            ui.show().unwrap();
            slint::platform::update_timers_and_animations();
            let (texts, sideways) = shown_texts(&window);
            assert!(
                texts.len() > 10,
                "{page:?}, {language}, {width} wide: {texts:?}"
            );
            for fault in out_of_place(&texts) {
                faults.push(format!("{page:?}, {language}, {width} wide: {fault}"));
            }
            // (two lines at most: beside its link it was broken letter by letter)
            if let Some(t) = texts.iter().find(|t| t.text == "Not checked yet")
                && t.bottom - t.top > 50.
            {
                faults.push(format!(
                    "{page:?}, {language}, {width} wide: broken up: {t:?}"
                ));
            }
            if sideways > 0.6 {
                faults.push(format!(
                    "{page:?}, {language}, {width} wide: {sideways} px past a panel"
                ));
            }
            ui.hide().unwrap();
        }
        assert!(faults.is_empty(), "{}", faults.join("\n"));
    }

    /// The step of a failed build: its panel's buttons are as wide as the panel.
    #[test]
    fn the_buttons_of_a_failed_build_stay_inside_their_panel() {
        use crate::{BuildReport, Game, GameStep, Page};
        for can_report in [false, true] {
            for language in ["nl", "ru"] {
                let _ = slint::platform::set_platform(Box::new(TestDisplay));
                let ui = MainWindow::new().unwrap();
                let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
                window.set_size(slint::PhysicalSize::new(900, 800));
                let locale = ui.global::<crate::Locale>();
                locale.set_language(language.into());
                crate::i18n::bind_messages(&locale);
                ui.global::<BuildReport>().set_can_report(can_report);
                ui.global::<Game>().set_step(GameStep::Problem);
                ui.set_page(Page::Build);
                ui.show().unwrap();
                slint::platform::update_timers_and_animations();
                let label = locale.invoke_t("Save local diagnostics".into());
                let (texts, _) = shown_texts(&window);
                let mut buttons = texts.iter().filter(|t| t.text == label.as_str());
                let button = buttons.next().expect("the button");
                // (the panel's edge is 16 px from the window's, and its padding as wide)
                assert!(button.right <= 900. - 32., "{language}: {button:?}");
                ui.hide().unwrap();
            }
        }
    }

    /// The NVIDIA DLSS and Streamline dialogs with the player's MFG Unlocker added (src/game/mfg_streamline.rs): the line they
    /// add wraps, so their Close and accept stay inside them in every language.
    #[test]
    fn the_dlss_dialogs_buttons_stay_inside_it_with_mfg_unlocker_added() {
        use crate::{Game, Page};
        let mut faults = Vec::new();
        for &language in crate::game::LANGS {
            let _ = slint::platform::set_platform(Box::new(TestDisplay));
            let ui = MainWindow::new().unwrap();
            let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
            window.set_size(slint::PhysicalSize::new(1280, 800));
            let locale = ui.global::<crate::Locale>();
            locale.set_language(language.into());
            crate::i18n::bind_messages(&locale);
            let g = ui.global::<Game>();
            g.set_windows(true);
            g.set_license_text(
                "The builder downloads NVIDIA's DLSS SDK v310.9.16. Its runtime files stay on this PC with your build."
                    .into(),
            );
            g.set_license_installed(true);
            g.set_streamline_support(1);
            g.set_streamline_offered(true);
            g.set_mfg_added(true);
            ui.set_page(Page::Versions);
            ui.show().unwrap();
            // DLSS's with DLSS off (opened before Streamline's), then on (with the link to Streamline's); Streamline's.
            for (key, active) in [("dlss", false), ("dlss", true), ("streamline", false)] {
                g.set_license_active(active);
                g.set_license(key.into());
                slint::platform::update_timers_and_animations();
                let (texts, _) = shown_texts(&window);
                let line = locale.invoke_t(
                    "You added MFG Unlocker. On RTX 20 and 30 cards it runs DLSS Frame Generation only through Streamline."
                        .into(),
                );
                if !texts.iter().any(|t| t.text == line.as_str()) {
                    faults.push(format!(
                        "{language}, {key}, on: {active}: no line about MFG Unlocker"
                    ));
                }
                let accept = if active { "Disable" } else { "Enable" };
                for label in ["Close", accept] {
                    let label = locale.invoke_t(label.into());
                    // (an edge only where the dialog's own view cuts it off: none found fails, never passes)
                    match texts.iter().find(|t| t.text == label.as_str()) {
                        Some(button) if button.edge < f32::MAX && button.right <= button.edge => {}
                        found => faults.push(format!(
                            "{language}, {key}, on: {active}: {label}: {found:?}"
                        )),
                    }
                }
                g.set_license("".into());
            }
            ui.hide().unwrap();
        }
        assert!(faults.is_empty(), "{faults:#?}");
    }

    #[test]
    fn a_long_word_or_heading_does_not_make_a_laid_out_page_wider_than_its_panel() {
        let word = "Laternenhelligkeitsvoreinstellungsauswahlliste";
        let mut heading = laid_out_row("Lamp", "toggle", "false");
        heading.heading = "A heading that a mod wrote as a whole sentence, "
            .repeat(3)
            .into();
        let mut faults = Vec::new();
        for (what, row) in [
            ("a word", full_row(word, "choice", "One word.")),
            (
                "a word in the help",
                full_row("Lamp", "choice", &word.repeat(3)),
            ),
            ("a heading", heading),
        ] {
            for width in [900, 1280, 1920] {
                let (ui, window) = high_page(vec![row.clone()], width);
                let (texts, sideways) = shown_texts(&window);
                if sideways > 0.6 {
                    faults.push(format!(
                        "{what}, {width} wide: {sideways} px past its panel"
                    ));
                }
                for fault in out_of_place(&texts) {
                    faults.push(format!("{what}, {width} wide: {fault}"));
                }
                ui.hide().unwrap();
            }
        }
        assert!(faults.is_empty(), "{}", faults.join("\n"));
    }

    /// The page of a mod that lays none of its settings out.
    #[test]
    fn a_long_word_or_value_does_not_make_a_plain_page_wider_than_its_panel() {
        let mut value = laid_out_row("Oil", "field", "");
        value.editable = false;
        value.shown = MANY_LINES.into();
        let word = "Laternenhelligkeitsvoreinstellungsauswahlliste".repeat(2);
        let mut amount = laid_out_row("Amount", "slider", "0");
        amount.shown = MANY_LINES.into();
        let mut help = laid_out_row("Lamp", "toggle", "false");
        help.help = word.as_str().into();
        for row in [value, amount, help, laid_out_row(&word, "toggle", "false")] {
            for width in [900, 1280] {
                let (ui, window) = high_page(vec![row.clone()], width);
                ui.global::<Mods>().set_settings_laid_out(false);
                slint::platform::update_timers_and_animations();
                let (texts, sideways) = shown_texts(&window);
                assert!(sideways <= 0.6, "{width} wide: {sideways} px, {texts:?}");
                assert_eq!(out_of_place(&texts), Vec::<String>::new());
                ui.hide().unwrap();
            }
        }
    }

    /// The status beside the title comes with the first mod switched while the game runs.
    #[test]
    fn the_mods_do_not_move_when_one_is_switched_while_the_game_runs() {
        // (with a build that waits for the player its button is there too: the header at its fullest)
        for (language, build_waits) in [
            ("en-US", false),
            ("de", false),
            ("fr", false),
            ("en-US", true),
            ("de", true),
            ("fr", true),
        ] {
            for width in [900, 1100, 1280, 1500] {
                let _ = slint::platform::set_platform(Box::new(TestDisplay));
                let ui = MainWindow::new().unwrap();
                let window = WINDOW.with(|w| w.borrow().clone()).unwrap();
                window.set_size(slint::PhysicalSize::new(width, 800));
                let locale = ui.global::<crate::Locale>();
                locale.set_language(language.into());
                crate::i18n::bind_messages(&locale);
                let m = ui.global::<Mods>();
                let mods = [crate::ModRow {
                    name: "Lantern".into(),
                    ..Default::default()
                }];
                m.set_own_count(1);
                m.set_own_rows(ModelRc::from(mods.as_slice()));
                m.set_active_profile("default".into());
                m.set_playing_profile("default".into());
                let game = ui.global::<crate::Game>();
                game.set_version_rows(ModelRc::from([crate::VersionRow::default()].as_slice()));
                game.set_playing(true);
                game.set_build_waits(build_waits);
                ui.set_page(crate::Page::Mods);
                ui.show().unwrap();
                slint::platform::update_timers_and_animations();
                let place = || {
                    let (texts, _) = shown_texts(&window);
                    let mut rows = texts.iter().filter(|t| t.text == "Lantern");
                    let top = rows.next().expect("the mod's row").top;
                    (top, texts)
                };
                let (before, texts) = place();
                let changed = [slint::SharedString::from("lantern")];
                m.set_changed_switches(ModelRc::from(changed.as_slice()));
                slint::platform::update_timers_and_animations();
                let (after, with_status) = place();
                assert_eq!(with_status.len(), texts.len() + 1, "the status is shown");
                assert_eq!(after, before, "{language}, {width} wide");
                assert!(
                    after < 350.,
                    "{language}, {width} wide: the list at {after}"
                );
                let faults = out_of_place(&with_status);
                assert!(faults.is_empty(), "{language}, {width} wide: {faults:?}");
                ui.hide().unwrap();
            }
        }
    }

    #[test]
    fn nothing_on_a_laid_out_page_moves_when_a_setting_is_changed() {
        for width in [900, 1280] {
            let mut rows = long_rows();
            for row in &mut rows {
                row.is_default = true;
                row.marked = false;
            }
            let (ui, window) = high_page(rows.clone(), width);
            // (every text but Reset, which only a changed setting has)
            let places = || {
                let (texts, _) = shown_texts(&window);
                let (resets, others): (Vec<_>, Vec<_>) =
                    texts.into_iter().partition(|t| t.text == "Reset");
                let others: Vec<_> = others
                    .into_iter()
                    .map(|t| (t.text, t.left, t.top, t.bottom))
                    .collect();
                (resets.len(), others)
            };
            let (resets, before) = places();
            assert_eq!(resets, 0, "no Reset at its default");
            rows[2].is_default = false;
            rows[2].marked = true;
            show_settings(&ui.global::<Mods>(), rows, Some(2));
            slint::platform::update_timers_and_animations();
            let (resets, after) = places();
            assert_eq!(resets, 1, "the changed setting's Reset");
            assert_eq!(after, before, "{width} wide");
            ui.hide().unwrap();
        }
    }

    #[test]
    fn an_open_list_stays_open_when_the_window_is_resized() {
        let mut list = laid_out_row("Mode", "choice", "0");
        list.options = ModelRc::from(
            [
                slint::SharedString::from("One"),
                "Two".into(),
                "Three".into(),
            ]
            .as_slice(),
        );
        let (ui, window, calls) = laid_out_page(vec![list], false);
        let escape = slint::SharedString::from(slint::platform::Key::Escape);
        let down = slint::SharedString::from(slint::platform::Key::DownArrow);
        let enter = slint::SharedString::from(slint::platform::Key::Return);
        let at = points()
            .filter(|at| at.x > 230.)
            .find(|at| {
                click(&window, *at);
                key(&window, &escape);
                key(&window, &down);
                !calls.borrow().is_empty()
            })
            .expect("a list on the page");
        calls.borrow_mut().clear();
        // (opened, the window narrow and wide again, then a choice made in it)
        click(&window, at);
        for width in [1000, 1280] {
            window.set_size(slint::PhysicalSize::new(width, 800));
            slint::platform::update_timers_and_animations();
        }
        key(&window, &down);
        key(&window, &enter);
        assert_eq!(*calls.borrow(), ["set 0 2"]);
        ui.hide().unwrap();
    }
}
