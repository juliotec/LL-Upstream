//! The selected game’s builder owns the mod store, load order and code grants. The launcher keeps no copy of the game's mod
//! rules: everything it shows is read from the builder's `mod` commands (`installed`, `resolve`, `settings`,
//! `permissions`, `source list`, `search`, `tags`...), each `--output json`'s format 1 document.
use crate::UiMutexExt as _;
mod actions;
pub(crate) use actions::LONGSHOT_MODS;
mod builder;
pub(crate) mod local;
mod old_format;
mod online;
pub(crate) use online::preview::decode as decode_picture;
mod pick;
mod reorder;
mod settings;
mod sources;
pub(crate) use sources::changing as changing_sources;
mod stable;
pub(crate) mod trust;
pub(crate) use old_format::upgrade_all as upgrade_old_mods;
pub(crate) use stable::migrate as migrate_stable;
#[cfg(test)]
mod tests;
mod view;
mod words;

use crate::{Locale, MainWindow, Mods, ReorderMath};
use anyhow::{Context, Result, ensure};
pub use builder::store_gc;
use serde_json::Value;
use slint::ComponentHandle;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use words::{Permissions, Words};

/// A `mod` command of the builder `command` (the profile's, from `game::mod_command`) and its JSON document.
pub(crate) fn query(command: std::process::Command, words: &[&str]) -> Result<(Value, String)> {
    builder::execute(command, &builder::args(words))
}

/// The code of a `mod` command's refusal (`refused`, `usage`, `not_found`...), `mod_tooling_missing` for a builder
/// without mod tools; none for any other failure.
pub(crate) fn refusal(e: &anyhow::Error) -> Option<&str> {
    if e.is::<builder::MissingTools>() {
        return Some("mod_tooling_missing");
    }
    e.downcast_ref::<builder::Refused>()
        .map(|r| r.code.as_str())
}

/// A refusal of code `code`, as the builder gives one (for tests elsewhere).
#[cfg(test)]
pub(crate) fn refused(code: &str) -> anyhow::Error {
    builder::Refused {
        code: code.into(),
        text: code.into(),
        profile_op: true,
    }
    .into()
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Section {
    #[default]
    Installed,
    Discover,
    Sources,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Discover => "discover",
            Self::Sources => "sources",
        }
    }
}

#[derive(Clone, Default, PartialEq)]
enum CatalogSource {
    #[default]
    All,
    Repository(String),
    GameBanana,
}

struct Screen {
    deadline: Option<std::time::Instant>,
    /// The Cancel of the job running ([`builder::begin_job`]'s): its GameBanana calls stop when it is raised.
    cancel: builder::CancelToken,
    section: Section,
    online: Option<online::Browser>,
    /// The builder has GameBanana (its `info` lists the capability): Add mods offers it, Manage repositories turns it
    /// on or off.
    gamebanana_available: bool,
    /// GameBanana is on for this PC (the builder's `mod gamebanana status`).
    gamebanana_enabled: bool,
    online_error: String,
    choosing_default_sources: bool,
    catalog_source: CatalogSource,
    /// The order GameBanana's results are listed in.
    sort: online::Sort,
    catalog_icons: std::collections::HashMap<String, slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
    /// The builder has no mod tools: local folder mods only (#284's basic mode).
    basic: bool,
    reach: Reach,
    pending_permissions: Vec<trust::Grant>,
    rows: Vec<Value>,
    catalog: Vec<Value>,
    categories: Vec<String>,
    category: usize,
    selection: usize,
    query: String,
    review: Option<Review>,
    dependency: Option<Dependency>,
    message: String,
    /// `message` is a failure (shown as an error card), not a note about what was done.
    failed: bool,
    identity: Option<(PathBuf, PathBuf)>,
    /// The mods whose switch the last action changed (the game, if running, asks a restart for them).
    changed_switch: Vec<String>,
    words: Words,
    /// `mod permissions`, read once for the game version and profile.
    permissions: Permissions,
    /// `mod installed`'s mods, kept on Discover too: an installed mod's actions are the same there.
    profile_mods: Vec<Value>,
    /// `mod resolve`: the load order at the next start, why a mod that is on will not load, its dependencies.
    resolution: Value,
    /// Per mod id, the mods `resolve --on`'s preview found it loads with.
    switch_on: Vec<(String, Vec<String>)>,
    /// `mod settings <id>`: the selected mod's declared settings with their values.
    settings: Vec<Value>,
    /// What the builder gives of a settings page's layout (its `version-info`), read with `settings`.
    page_features: settings::PageFeatures,
    showing_settings: bool,
    /// The settings' row put there anew at the next paint (a box's or a list's change saved or tried: it shows the
    /// value read again, never what was typed), not changed in place as a slider's and every other row are.
    relist_settings: std::cell::Cell<Option<usize>>,
    /// The selected mod's releases (`mod details`' `versions`), shown on its card in place of its details.
    versions: Vec<Value>,
    showing_versions: bool,
    /// Discover's pages read so far (`search --page`, from 0) and the builder's count of every match.
    page: usize,
    total: usize,
    /// The mod a link opened: Discover shows it alone.
    linked: Option<String>,
    /// The repositories' lists Discover's results were read from ([`sources::revision`]).
    revision: Vec<String>,
    /// The sources by URL, with their names (`source list`), for Discover's "From <name>".
    source_names: Vec<(String, String)>,
    /// The repositories whose list was old when the page was read ([`sources::old`]), to read again.
    old_sources: Vec<String>,
    /// A mod that changes the game's code was added, switched or moved: the next build puts it in.
    code_changed: bool,
    /// The command being run changes the game's code if it succeeds (set by the action, taken by `change`).
    code_pending: bool,
    /// The signing keys the builder showed for sources added this session, by URL (`source list` has none).
    source_keys: std::collections::HashMap<String, String>,
    /// The URL of the source the last action added (its card says "Added"), or empty.
    added_source: String,
    /// The pictures of the GameBanana mods this profile's mods came from (the builder keeps where each came from, its
    /// `installed` rows' `gamebanana`), by GameBanana number.
    origin_pictures: std::collections::HashMap<u64, slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
    /// The command being run imports over mods the profile has (an update): it waits for the game to close (set by the
    /// confirm, taken by `change`).
    overwriting: bool,
    /// The builder's change this job is at (`install`, `import`...), for the log line of its failure; or empty.
    step: String,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            cancel: builder::CancelToken::default(),
            section: Section::default(),
            online: None,
            gamebanana_available: false,
            gamebanana_enabled: false,
            online_error: String::new(),
            choosing_default_sources: false,
            catalog_source: CatalogSource::All,
            sort: online::Sort::default(),
            catalog_icons: Default::default(),
            basic: false,
            reach: Reach::default(),
            deadline: None,
            pending_permissions: Vec::new(),
            rows: Vec::new(),
            catalog: Vec::new(),
            categories: Vec::new(),
            category: 0,
            selection: 0,
            query: String::new(),
            review: None,
            dependency: None,
            message: String::new(),
            failed: false,
            identity: None,
            words: Words::default(),
            permissions: Permissions::default(),
            profile_mods: Vec::new(),
            resolution: Value::Null,
            switch_on: Vec::new(),
            settings: Vec::new(),
            page_features: settings::PageFeatures::default(),
            showing_settings: false,
            relist_settings: std::cell::Cell::new(None),
            versions: Vec::new(),
            showing_versions: false,
            page: 0,
            total: 0,
            linked: None,
            revision: Vec::new(),
            source_names: Vec::new(),
            old_sources: Vec::new(),
            code_changed: false,
            changed_switch: Vec::new(),
            code_pending: false,
            source_keys: Default::default(),
            added_source: String::new(),
            origin_pictures: Default::default(),
            overwriting: false,
            step: String::new(),
        }
    }
}

/// How far the page goes with the profile's mods.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Reach {
    /// A version is installed: its builder does all of it.
    #[default]
    Full,
    /// No version is installed: the mods are listed and switched by the builder a failed build left.
    Switches,
    /// No version is installed, and no builder that can list the mods: the launcher reads and switches the profile's
    /// own list ([`local::listed`]).
    /// `folders`: of a builder without mod tools, which has switches of its own and reads folders the list does not name.
    OwnList { folders: bool },
}

enum Dependency {
    /// Its required dependencies that are off, theirs too, switched on together (as `resolve --on` previewed).
    Enable(Vec<String>),
    /// What it needs that no installed mod gives, looked for in the sources.
    Find(String),
}

#[derive(Default)]
struct Review {
    title: String,
    args: Vec<OsString>,
    preview: Option<(Vec<OsString>, Value)>,
    /// The folders a builder without mod tools adds: copied in by the launcher itself, with no command.
    local: Vec<local::Import>,
    /// Keeps an unpacked archive alive until this review is confirmed or dismissed.
    scratch: Option<tempfile::TempDir>,
    /// The path an import reads and what it held when reviewed: a change since refuses the import.
    picked: Option<(PathBuf, pick::Picked)>,
    /// The safe answer's label (Cancel when empty) and the other one's (Confirm when empty).
    keep: String,
    go: String,
    /// What `source add <url>` found, shown as its own card rather than text.
    source: Option<SourceFound>,
    /// Under the title: a version, a host.
    subtitle: String,
    /// The mod's or repository's own name: the avatar's initials come from it, not from the translated title.
    subject: String,
    /// The review's sections, each a label and its content.
    parts: Vec<Part>,
    /// The code mods whose warning and permissions this review showed: its confirm accepts them too, so an install
    /// asks one question (never a replacement's: its review says the game asks again).
    accepts: Vec<trust::Shown>,
    /// The mod its confirm switches on after allowing it: one that was off when its warning was asked for.
    switch_on: Option<String>,
    /// The mods its confirm adds, imports or installs, by id.
    ids: Vec<String>,
    /// An import with no plan (a builder from before import plans): each mod's slug and name, which the confirm checks
    /// the profile still does not have.
    unplanned_imports: Vec<(String, String)>,
    /// A GameBanana file the builder planned: its confirm installs it.
    gamebanana: Option<online::Install>,
    /// A large GameBanana file its confirm installs: nothing is downloaded before.
    fetch: Option<online::Fetch>,
    /// Its confirm waits for the game to close: it may write over mods whose files the game has open.
    waits_for_game: bool,
}

/// One section of a review or of the side card: a label, then its lines as `text` (paragraphs), `list` (one item a line),
/// `chips` or `mono` (a hash or a key).
#[derive(Clone, Default)]
pub(super) struct Part {
    label: String,
    style: &'static str,
    lines: Vec<String>,
}

impl Part {
    /// A part whose lines come from a repository or a mod: cleaned, as every value in a review is.
    fn new(label: String, style: &'static str, lines: Vec<String>) -> Self {
        Self {
            label,
            style,
            lines: lines.iter().map(|l| words::clean(l)).collect(),
        }
    }

    /// A mod's own README, shown as the document it is: its paragraphs stay, its control characters go.
    fn document(label: String, text: &str) -> Self {
        Self {
            label,
            style: "text",
            lines: vec![words::clean_text(text)],
        }
    }
}

#[derive(Default, Clone)]
struct SourceFound {
    host: String,
    mods: Vec<String>,
    key: String,
}

impl Screen {
    /// The Installed list itself, with no review, question or page of one mod over it.
    fn plain_installed(&self) -> bool {
        self.section == Section::Installed
            && self.online.is_none()
            && self.review.is_none()
            && self.pending_permissions.is_empty()
            && !self.showing_settings
            && !self.showing_versions
    }

    /// An empty Installed page, keeping what holds for the same profile and game version (and what the page says).
    fn emptied(&self) -> Self {
        Self {
            identity: self.identity.clone(),
            words: self.words.clone(),
            permissions: self.permissions.clone(),
            source_names: self.source_names.clone(),
            source_keys: self.source_keys.clone(),
            code_changed: self.code_changed,
            reach: self.reach,
            message: self.message.clone(),
            failed: self.failed,
            ..Default::default()
        }
    }

    /// [`Screen::emptied`] with nothing said.
    fn blank(&self) -> Self {
        Self {
            message: String::new(),
            failed: false,
            ..self.emptied()
        }
    }

    /// Takes a list read in the background, keeping the mod the player has selected meanwhile.
    fn adopt(&mut self, mut read: Screen) {
        let selected = self.selected_key();
        // (a change on disk keeps what the page was saying)
        if read.message.is_empty() {
            read.message = std::mem::take(&mut self.message);
            read.failed = self.failed;
        }
        *self = read;
        self.reselect(selected);
    }

    fn run(&self, root: &Path, words: &[OsString]) -> Result<(Value, String)> {
        builder::run(root, words, self.identity.as_ref(), self.deadline)
    }

    // Catch while the caller still holds the lock. A panicking operation
    // discards its partial screen state without poisoning the UI mutex.
    /// Runs `action` as the page's job; whether it succeeded.
    fn run_job(&mut self, action: impl FnOnce(&mut Self) -> Result<()>) -> bool {
        self.deadline = Some(std::time::Instant::now() + builder::ACTION_TIMEOUT);
        self.step.clear();
        let ok = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| action(self))) {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                self.message = self.say(&error);
                // (GameBanana off: the page's state, said, not a failure)
                self.failed = !self.gamebanana_off_seen(&error);
                if self.failed && !error.is::<builder::Cancelled>() {
                    crate::diagnostics::failure("Mods page action failed", &self.step, &error);
                }
                false
            }
            Err(_) => {
                *self = Self::default();
                self.message =
                    "The mod operation stopped unexpectedly. Open Mods to try again.".into();
                self.failed = true;
                crate::diagnostics::event("Mod worker panicked");
                false
            }
        };
        self.deadline = None;
        ok
    }

    /// A failure in the page's words: the launcher's for a refusal it knows, else the builder's own.
    fn say(&self, error: &anyhow::Error) -> String {
        if let Some(refused) = error.downcast_ref::<builder::Refused>() {
            // (not_found means "no longer in the profile" only for an op on the profile's mods)
            if refused.code == "not_found" && !refused.profile_op {
                return refused.text.clone();
            }
            return self
                .words
                .refusal(&refused.code)
                .unwrap_or_else(|| refused.text.clone());
        }
        if let Some(stopped) = error.downcast_ref::<builder::Cancelled>() {
            return if stopped.installing {
                self.words
                    .t("The install was stopped. The mods it had already added are kept.")
            } else {
                self.words.t("The download was cancelled.")
            };
        }
        if error.is::<trust::Unchecked>() {
            return self.words.t(trust::Unchecked::TEXT);
        }
        format!("{error:#}")
    }
}

pub(crate) fn review_paragraphs(text: slint::SharedString) -> slint::ModelRc<slint::SharedString> {
    let sections: Vec<_> = text
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(slint::SharedString::from)
        .collect();
    slint::ModelRc::from(sections.as_slice())
}

pub fn bind(ui: &MainWindow, root: &Path) {
    ui.global::<Mods>().on_review_paragraphs(review_paragraphs);
    // (a GameBanana download stopped: the builder's call is cancelled, the page's job then ends with it, #482)
    ui.global::<Mods>().on_cancel_download(builder::cancel);
    let screen = Arc::new(Mutex::new(Screen::default()));
    let weak = ui.as_weak();
    let filtering = Arc::clone(&screen);
    ui.global::<Mods>().on_filter_category(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.global::<Mods>().get_busy() {
            return;
        }
        if let Ok(i) = usize::try_from(index) {
            let mut state = filtering.guard();
            state.category(i);
            state.paint(&ui);
        }
    });
    let weak = ui.as_weak();
    let (selection, selection_home) = (Arc::clone(&screen), root.to_owned());
    ui.global::<Mods>().on_select(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.global::<Mods>().get_busy() {
            return;
        }
        {
            let mut screen = selection.guard();
            if let Ok(i) = usize::try_from(index)
                && i < screen.rows.len()
            {
                screen.clear_online_selection();
                screen.select(i);
                screen.paint(&ui);
            }
        }
        check_gamebanana(&ui, &selection_home, &selection, true);
    });
    let root = root.to_owned();
    let (browsing, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>().on_online_select(move |action, index| {
        let Some(ui) = weak.upgrade() else { return };
        let m = ui.global::<Mods>();
        if m.get_busy() || crate::busy(&ui) {
            return;
        }
        match action.as_str() {
            // (choosing a mod shows it at once; its profile comes in behind, with no busy page)
            "online-select-mod" => {
                if let Ok(i) = usize::try_from(index) {
                    let fetch = {
                        let mut state = browsing.guard();
                        let fetch = state.online_select_now(i);
                        state.paint(&ui);
                        fetch
                    };
                    if let Some(id) = fetch {
                        online::retry_profile(id);
                    }
                    if let Some(id) = fetch.filter(|id| online::claim_profile(*id)) {
                        fetch_profile(&ui, &home, &browsing, id);
                    }
                }
                return;
            }
            "online-next" => return read_more(&ui, &home, &browsing, true),
            // (the row chosen first, without a fetch of its own: the job reads its files, and the side card follows
            // the download)
            "online-install" => {
                if let Ok(i) = usize::try_from(index) {
                    let mut state = browsing.guard();
                    state.online_select_now(i);
                    state.paint(&ui);
                }
                show_download(&ui, index);
            }
            "online-download" => show_download(&ui, m.get_online_selected_index()),
            _ => (),
        }
        start(&ui, &home, &browsing, move |state, root| {
            state.act(root, action.as_str(), &index.to_string(), None)
        });
    });
    let (choosing, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>()
        .on_default_sources(move |longshot, gamebanana| {
            let Some(ui) = weak.upgrade() else { return };
            let choices = match (longshot, gamebanana) {
                (true, true) => "both",
                (true, false) => "longshot",
                (false, true) => "gamebanana",
                (false, false) => "none",
            };
            start(&ui, &home, &choosing, move |state, root| {
                state.act(root, "default-sources", choices, None)
            });
        });
    let weak = ui.as_weak();
    let filtering = Arc::clone(&screen);
    ui.global::<Mods>().on_online_filter(move |query| {
        let Some(ui) = weak.upgrade() else { return };
        if !ui.global::<Mods>().get_busy() {
            filtering.guard().filter_online(&ui, query.as_str());
        }
    });
    let (setting, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>()
        .on_set_setting(move |index, value, pad| {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let value = (value.to_string(), pad.to_string());
            start(&ui, &home, &setting, move |state, root| {
                state.set_setting(root, index, Some(value))
            });
        });
    let (sliding, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>().on_set_slider(move |index, step| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        start(&ui, &home, &sliding, move |state, root| {
            let value = state
                .slider_value(index, step)
                .context("Choose a setting first.")?;
            state.set_setting(root, index, Some((value, String::new())))
        });
    });
    ui.global::<Mods>()
        .on_slider_text(|index, step| settings::slider_text(index as usize, step).into());
    let (resetting, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>().on_reset_setting(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        start(&ui, &home, &resetting, move |state, root| {
            state.set_setting(root, index, None)
        });
    });
    let (adding, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>().on_add_source(move |url| {
        let Some(ui) = weak.upgrade() else { return };
        let url = url.to_string();
        start(&ui, &home, &adding, move |state, root| {
            state.act(root, "add-source", &url, None)
        });
    });
    // (the drag's index math is the page's own tested code: the list widget asks for it)
    let math = ui.global::<ReorderMath>();
    math.on_target(|top, stride, count| {
        reorder::target(top, stride, usize::try_from(count).unwrap_or(0)) as i32
    });
    math.on_slot(|row, from, to| {
        let place = |n: i32| usize::try_from(n).unwrap_or(0);
        reorder::slot(place(row), place(from), place(to)) as i32
    });
    let (moving, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>().on_reorder(move |from, to| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.global::<Mods>().get_busy() || crate::busy(&ui) {
            return;
        }
        let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) else {
            return;
        };
        // (the rows move at once; a refusal puts them back and says why)
        let id = {
            let mut state = moving.guard();
            let Some(id) = state.begin_reorder(from, to) else {
                return;
            };
            state.paint(&ui);
            id
        };
        start(&ui, &home, &moving, move |state, root| {
            state.save_order(root, &id, from, to)
        });
    });
    // (a mod's source: opened only when it is an https:// address, the one the side card shows)
    ui.global::<Mods>().on_open_link(|url| {
        if view::link_ok(&url)
            && let Err(e) = open::that_detached(url.as_str())
        {
            eprintln!("could not open {url}: {e}");
        }
    });
    let (ordering, home) = (Arc::clone(&screen), root.clone());
    let weak = ui.as_weak();
    ui.global::<Mods>().on_reorder_sources(move |from, to| {
        let Some(ui) = weak.upgrade() else { return };
        if ui.global::<Mods>().get_busy() || crate::busy(&ui) {
            return;
        }
        let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) else {
            return;
        };
        start(&ui, &home, &ordering, move |state, root| {
            state.move_source(root, from, to)
        });
    });
    let weak = ui.as_weak();
    ui.global::<Mods>().on_action(move |action| {
        let Some(ui) = weak.upgrade() else { return };
        let m = ui.global::<Mods>();
        // (the header's buttons stay usable while a switch flips: the folder opens at once, Add mods waits for the
        // job and then turns the page)
        if action == "folder" {
            if let Ok(dir) = crate::modpacks::editing(&root).map(|p| p.join("mods")) {
                let _ = std::fs::create_dir_all(&dir);
                let _ = open::that_detached(dir);
            }
            return;
        }
        // (not the player's: it waits for the page itself, and a page never opened reads the list when it is)
        if action == "new-sources" {
            if m.get_busy() || screen.guard().identity.is_some() {
                NEW_SOURCES.set(true);
                show_new_sources(&ui, &root, &screen);
            }
            return;
        }
        if m.get_busy() && action == "discover" {
            *AFTER_JOB.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((action.to_string(), m.get_section().to_string()));
            return;
        }
        // (any other action is a newer choice than the one waiting: it no longer runs)
        AFTER_JOB.lock().unwrap_or_else(|e| e.into_inner()).take();
        if m.get_busy() || crate::busy(&ui) {
            return;
        }
        // (showing the installed mods, the catalog or more of it is only reading: the page stays usable meanwhile)
        if matches!(action.as_str(), "installed" | "discover") {
            m.set_entry("".into());
        }
        match action.as_str() {
            "installed" | "discover" | "disk-refresh" => {
                return read_in_background(&ui, &root, &screen, action.as_str());
            }
            "more" => return read_more(&ui, &root, &screen, false),
            _ => (),
        }
        let entry = m.get_entry().to_string();
        let selected = match action.as_str() {
            // (what was chosen is read for what it holds: a file of another kind is answered with what it is)
            "file" => {
                let lang = ui.global::<Locale>().get_language().to_string();
                rfd::FileDialog::new()
                    .add_filter(
                        crate::i18n::lookup(&lang, "Mods"),
                        &["lsmod", "zip", "toml", "ips", "pchtxt", "7z", "rar"],
                    )
                    .add_filter(crate::i18n::lookup(&lang, "All files"), &["*"])
                    .pick_file()
            }
            "directory" => rfd::FileDialog::new().pick_folder(),
            "drop" => Some(PathBuf::from(&entry)),
            _ => None,
        };
        let action = if matches!(action.as_str(), "file" | "directory" | "drop") {
            if selected.is_none() {
                return;
            }
            "add".to_owned()
        } else {
            action.to_string()
        };
        if action == "add" {
            m.set_entry("".into());
        }
        // (a GameBanana update from Installed: its plan downloads the file, followed in the side card)
        if action == "update" && screen.guard().updates_from_gamebanana() {
            follow_download(&ui, m.get_index(), false);
        }
        // (a large download's confirm: the transfer starts with it, and its progress shows in the dialog)
        if action == "confirm"
            && screen
                .guard()
                .review
                .as_ref()
                .is_some_and(|r| r.fetch.is_some() || r.gamebanana.is_some())
        {
            follow_download(&ui, -1, true);
        }
        start(&ui, &root, &screen, move |state, root| {
            state.act(root, &action, &entry, selected)
        });
    });
}

/// An action the header asked for while a job held the page, and the section the page showed then: run when the job
/// ends, unless the job failed or the page has turned meanwhile.
static AFTER_JOB: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Counts the jobs started, so that a background read overtaken by a later job is dropped.
static JOBS: AtomicU64 = AtomicU64::new(0);

/// Reads Installed (`installed`, `disk-refresh` after a change on disk, or `new-sources` after its repositories were
/// read again) or the catalog (`discover`) without holding the page: its buttons stay enabled, and whatever the player
/// does meanwhile wins over this read. A change on disk or in the repositories leaves anything but the plain list alone.
fn read_in_background(ui: &MainWindow, root: &Path, screen: &Arc<Mutex<Screen>>, action: &str) {
    let lang = ui.global::<Locale>().get_language().to_string();
    let profile = crate::modpacks::editing(root).ok();
    let discover = action == "discover";
    let new_sources = action == "new-sources";
    // (a change on disk is read as one: with no version, no builder that did not answer is asked again for it)
    let read_as = match action {
        "discover" => "discover",
        "disk-refresh" => "disk-refresh",
        _ => "installed",
    };
    let mut read = {
        let mut state = screen.guard();
        state.words = Words { lang };
        if (new_sources || action == "disk-refresh") && !state.plain_installed() {
            return;
        }
        if state
            .identity
            .as_ref()
            .is_some_and(|(shown, _)| Some(shown) != profile.as_ref())
        {
            // (another profile's mods are not left on the screen)
            *state = Screen {
                words: state.words.clone(),
                section: if discover {
                    Section::Discover
                } else {
                    Section::Installed
                },
                ..Default::default()
            };
        } else if discover {
            // (the page turns now, empty, before its catalog comes)
            let mut shown = state.blank();
            shown.section = Section::Discover;
            *state = shown;
        } else if action == "installed" {
            if !state.plain_installed() {
                *state = state.emptied();
            }
            state.message.clear();
            state.failed = false;
        }
        state.paint(ui);
        state.blank()
    };
    let job = JOBS.fetch_add(1, Ordering::AcqRel) + 1;
    let m = ui.global::<Mods>();
    m.set_loading(true);
    m.set_loading_more(false);
    m.set_more_failed(false);
    let root = root.to_owned();
    let weak = ui.as_weak();
    let screen = Arc::clone(screen);
    std::thread::spawn(move || {
        let _ = read.run_job(|state| state.act(&root, read_as, "", None));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if JOBS.load(Ordering::Acquire) != job {
                if new_sources {
                    // (the updates are shown after what the player started)
                    NEW_SOURCES.set(true);
                    show_new_sources(&ui, &root, &screen);
                }
                return;
            }
            ui.global::<Mods>().set_loading(false);
            if !discover {
                crate::game::languages::refresh(&ui, &root, false);
            }
            let current = crate::modpacks::editing(&root).ok();
            if read
                .identity
                .as_ref()
                .is_some_and(|(profile, _)| Some(profile) != current.as_ref())
            {
                return;
            }
            {
                let mut state = screen.guard();
                if discover && state.section != Section::Discover {
                    return;
                }
                state.adopt(read);
                state.paint(&ui);
            }
            check_gamebanana(&ui, &root, &screen, false);
            check_sources(&ui, &root, &screen);
        });
    });
}

/// What a read of more results asks for: the builder's next page of the catalog, or GameBanana's.
enum More {
    Catalog {
        request: view::MoreRequest,
        identity: Option<(PathBuf, PathBuf)>,
    },
    Online {
        query: online::Query,
        page: u32,
        identity: Option<(PathBuf, PathBuf)>,
    },
}

/// The next page of Add mods' results (`online`: GameBanana's), read in the background as the list nears its end: the
/// page stays usable, and anything the player starts meanwhile wins over it. A failure is said, and no more is read
/// until the player scrolls again (`more-failed`).
fn read_more(ui: &MainWindow, root: &Path, screen: &Arc<Mutex<Screen>>, online: bool) {
    let m = ui.global::<Mods>();
    if m.get_busy()
        || m.get_loading()
        || m.get_loading_more()
        || m.get_review_open()
        || crate::busy(ui)
    {
        return;
    }
    let more = {
        let state = screen.guard();
        if online {
            state.online_next_page().map(|(query, page)| More::Online {
                query,
                page,
                identity: state.identity.clone(),
            })
        } else {
            state.more_request().map(|request| More::Catalog {
                request,
                identity: state.identity.clone(),
            })
        }
    };
    let Some(more) = more else { return };
    let job = JOBS.load(Ordering::Acquire);
    m.set_loading_more(true);
    let root = root.to_owned();
    let weak = ui.as_weak();
    let screen = Arc::clone(screen);
    std::thread::spawn(move || {
        enum Read {
            Catalog(Box<view::MoreRequest>, Result<view::MoreRead>),
            Online(online::Query, u32, Result<online::Listing>),
        }
        let read = match more {
            More::Catalog { request, identity } => {
                let deadline = std::time::Instant::now() + builder::ACTION_TIMEOUT;
                let read = request.read(|command| {
                    builder::run(&root, command, identity.as_ref(), Some(deadline))
                        .map(|(data, _)| data)
                });
                Read::Catalog(Box::new(request), read)
            }
            More::Online {
                query,
                page,
                identity,
            } => {
                let asker = online::Asker {
                    root: &root,
                    identity: identity.as_ref(),
                };
                let listing = online::fetch_page(asker, &query, page);
                Read::Online(query, page, listing)
            }
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let m = ui.global::<Mods>();
            // (a job started meanwhile retired this read: it holds the page, takes its list again, and `loading-more`
            // is the next read's)
            if JOBS.load(Ordering::Acquire) != job {
                return;
            }
            m.set_loading_more(false);
            if m.get_busy() {
                return;
            }
            let mut state = screen.guard();
            let failed = match read {
                Read::Catalog(request, read) => state.more_read(&request, read),
                Read::Online(query, page, listing) => state.online_page_read(&query, page, listing),
            };
            m.set_more_failed(failed);
            state.paint(&ui);
        });
    });
}

/// A catalog mod's profile fetched off the window's thread, then shown if the page is free (a job paints it when it
/// ends, else choosing the mod again shows it).
fn fetch_profile(ui: &MainWindow, root: &Path, screen: &Arc<Mutex<Screen>>, id: u64) {
    let identity = screen.guard().identity.clone();
    let (screen, weak, root) = (Arc::clone(screen), ui.as_weak(), root.to_owned());
    std::thread::spawn(move || {
        let asker = online::Asker {
            root: &root,
            identity: identity.as_ref(),
        };
        let fetched = online::fetch_profile(asker, id);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            // (a job holds the screen's lock until it ends: the window does not wait on it)
            if ui.global::<Mods>().get_busy() {
                return;
            }
            let mut state = screen.guard();
            match fetched {
                Ok(()) => state.sync_online_profile(),
                Err(error) => state.online_profile_failed(id, &error),
            }
            state.paint(&ui);
        });
    });
}

thread_local! {
    /// The repositories have a newer list than the page shows.
    static NEW_SOURCES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// [`show_new_sources`] waits for the page to be free, or reads the catalog: one at a time.
    static SHOWING_SOURCES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The repositories whose list was old when the page was read, read again in the background; the page then shows what
/// each has now, as it comes in.
fn check_sources(ui: &MainWindow, root: &Path, screen: &Arc<Mutex<Screen>>) {
    let (identity, old) = {
        let mut state = screen.guard();
        (
            state.identity.clone(),
            std::mem::take(&mut state.old_sources),
        )
    };
    if old.is_empty() {
        return;
    }
    let (screen, weak, root) = (Arc::clone(screen), ui.as_weak(), root.to_owned());
    std::thread::spawn(move || {
        sources::refresh(&root, identity.as_ref(), &old, || {
            let (screen, root) = (Arc::clone(&screen), root.clone());
            let _ = weak.upgrade_in_event_loop(move |ui| {
                NEW_SOURCES.set(true);
                show_new_sources(&ui, &root, &screen);
            });
        });
    });
}

/// The repositories were read again elsewhere (Mod packs): the page, once opened, shows what they have now.
pub(crate) fn sources_read(ui: &MainWindow) {
    ui.global::<Mods>().invoke_action("new-sources".into());
}

/// Something is open over the list, or a read or a job holds it.
fn list_held(ui: &MainWindow) -> bool {
    let m = ui.global::<Mods>();
    m.get_busy()
        || m.get_loading()
        || m.get_loading_more()
        || m.get_review_open()
        || m.get_sheet_open()
        || m.get_showing_settings()
        || m.get_showing_versions()
        || crate::busy(ui)
}

/// The list on the page read again after its repositories were ([`NEW_SOURCES`]), once nothing holds it (asked twice a
/// second until then). The player's place in it is kept, and what the player starts or opens meanwhile wins: the list
/// is then read again after it.
fn show_new_sources(ui: &MainWindow, root: &Path, screen: &Arc<Mutex<Screen>>) {
    if SHOWING_SOURCES.get() || !NEW_SOURCES.get() {
        return;
    }
    if list_held(ui) {
        SHOWING_SOURCES.set(true);
        let (screen, weak, root) = (Arc::clone(screen), ui.as_weak(), root.to_owned());
        slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
            SHOWING_SOURCES.set(false);
            if let Some(ui) = weak.upgrade() {
                show_new_sources(&ui, &root, &screen);
            }
        });
        return;
    }
    NEW_SOURCES.set(false);
    let (request, icons, identity) = {
        let state = screen.guard();
        (
            state.catalog_request(),
            state.icons_shown(),
            state.identity.clone(),
        )
    };
    let Some(request) = request else {
        // (Installed: its mods' updates; any other page is left alone)
        return read_in_background(ui, root, screen, "new-sources");
    };
    SHOWING_SOURCES.set(true);
    let job = JOBS.load(Ordering::Acquire);
    let (screen, weak, root) = (Arc::clone(screen), ui.as_weak(), root.to_owned());
    std::thread::spawn(move || {
        let read = request.read(&icons, |command| {
            builder::run(&root, command, identity.as_ref(), None).map(|(data, _)| data)
        });
        let _ = weak.upgrade_in_event_loop(move |ui| {
            SHOWING_SOURCES.set(false);
            match read {
                Err(error) => {
                    eprintln!("could not read the mods of the repositories again: {error:#}");
                }
                Ok(_) if JOBS.load(Ordering::Acquire) != job || list_held(&ui) => {
                    NEW_SOURCES.set(true);
                }
                Ok(read) => {
                    let mut state = screen.guard();
                    match state.catalog_read(&request, read) {
                        Some(true) => state.paint(&ui),
                        Some(false) => (),
                        None => NEW_SOURCES.set(true),
                    }
                }
            }
            show_new_sources(&ui, &root, &screen);
        });
    });
}

/// The GameBanana mod the selected installed mod came from, read in the background: once it is in, the side card offers
/// its update. `chosen`: the player chose the mod just now, so a fetch that failed before is tried again (otherwise a
/// failure waits for that choice, rather than being retried after every job).
fn check_gamebanana(ui: &MainWindow, root: &Path, screen: &Arc<Mutex<Screen>>, chosen: bool) {
    let id = screen.guard().gamebanana_to_check();
    if chosen && let Some(id) = id {
        online::retry_profile(id);
    }
    if let Some(id) = id.filter(|id| online::claim_profile(*id)) {
        fetch_profile(ui, root, screen, id);
    }
    if chosen {
        online::retry_updates();
    }
    let (profile, identity) = {
        let state = screen.guard();
        (state.updates_to_check(), state.identity.clone())
    };
    if let Some(profile) = profile {
        fetch_updates(ui, root, screen, profile, identity);
    }
}

/// The builder's `gamebanana updates` of the page's profile read off the window's thread: once it is in, the installed
/// mods it lists offer their update.
fn fetch_updates(
    ui: &MainWindow,
    root: &Path,
    screen: &Arc<Mutex<Screen>>,
    profile: PathBuf,
    identity: Option<(PathBuf, PathBuf)>,
) {
    let (screen, weak, root) = (Arc::clone(screen), ui.as_weak(), root.to_owned());
    std::thread::spawn(move || {
        let asker = online::Asker {
            root: &root,
            identity: identity.as_ref(),
        };
        let read = online::fetch_updates(asker, &profile);
        if let Err(error) = &read {
            eprintln!("could not read the GameBanana mods' updates: {error:#}");
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ui.global::<Mods>().get_busy() {
                return;
            }
            let mut state = screen.guard();
            // (read with GameBanana off: shown off)
            if let Err(error) = &read
                && !state.gamebanana_off_seen(error)
            {
                return;
            }
            state.paint(&ui);
        });
    });
}

/// One of the page's actions off the window's thread, then the page painted again; its failure said on the page.
fn start(
    ui: &MainWindow,
    root: &Path,
    screen: &Arc<Mutex<Screen>>,
    work: impl FnOnce(&mut Screen, &Path) -> Result<()> + Send + 'static,
) {
    let m = ui.global::<Mods>();
    if m.get_busy() || crate::busy(ui) {
        return;
    }
    JOBS.fetch_add(1, Ordering::AcqRel);
    // (the Cancel button reaches this job from now on, its own token: one pressed before it reads it still counts)
    let cancel = builder::begin_job();
    m.set_loading(false);
    // (a read of more results still on its way is retired: its page is dropped, and the next read need not wait for it)
    m.set_loading_more(false);
    m.set_more_failed(false);
    m.set_busy(true);
    let game = ui.global::<crate::Game>();
    let during_play = game.get_playing() && game.get_launch_phase() == "running";
    let lang = ui.global::<Locale>().get_language().to_string();
    let root = root.to_owned();
    let weak = ui.as_weak();
    let screen = Arc::clone(screen);
    std::thread::spawn(move || {
        let (changed, ok) = {
            let mut state = screen.guard();
            state.words = Words { lang };
            state.cancel = cancel;
            state.changed_switch.clear();
            let ok = state.run_job(|state| work(state, &root));
            let keys = std::mem::take(&mut state.changed_switch);
            let changed = state
                .identity
                .as_ref()
                .map(|(profile, _)| (keys, profile.clone()));
            (changed, ok)
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            // (a mod installed, switched on or off, updated or removed: the Game language choices asked again when
            // the mods' tree changed)
            crate::game::languages::refresh(&ui, &root, false);
            let mods = ui.global::<Mods>();
            if during_play
                && ui.global::<crate::Game>().get_playing()
                && let Some((keys, profile)) = changed
                && mods.get_playing_profile().as_str() == profile.to_string_lossy()
            {
                // (a mod switched back to how it was when the game started is no change any more)
                use slint::Model as _;
                let model = mods.get_changed_switches();
                let mut changes: Vec<_> = model.iter().collect();
                for key in keys {
                    if let Some(index) = changes.iter().position(|name| name.as_str() == key) {
                        changes.remove(index);
                    } else {
                        changes.push(key.into());
                    }
                }
                mods.set_changed_switches(slint::ModelRc::from(changes.as_slice()));
            }
            mods.set_busy(false);
            {
                let mut state = screen.guard();
                // (a profile that came in while the job held the page)
                state.sync_online_profile();
                state.paint(&ui);
            }
            // (what the header asked for while the job ran, now that the page is free)
            let after = AFTER_JOB.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((action, section)) = after
                && ok
                && mods.get_section().as_str() == section
            {
                mods.invoke_action(action.into());
            }
            check_gamebanana(&ui, &root, &screen, false);
        });
    });
}

thread_local! {
    static DOWNLOAD_TIMER: slint::Timer = slint::Timer::default();
}

/// Follows a GameBanana download (the builder's plan or install of a file) in the side card of its mod until the page
/// is no longer busy.
fn show_download(ui: &MainWindow, row: i32) {
    follow_download(ui, row, false);
}

/// Follows a download until the page is no longer busy: in the side card of row `row`, and in the review dialog when
/// `dialog` (a confirmed large download, whose dialog stays up while it runs).
fn follow_download(ui: &MainWindow, row: i32, dialog: bool) {
    let m = ui.global::<Mods>();
    m.set_download_index(row);
    m.set_download_dialog(dialog);
    m.set_download_fraction(-1.0);
    let weak = ui.as_weak();
    DOWNLOAD_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(100),
            move || {
                let Some(ui) = weak.upgrade() else { return };
                let m = ui.global::<Mods>();
                if m.get_busy() {
                    m.set_download_fraction(online::download_fraction());
                } else {
                    m.set_download_index(-1);
                    m.set_download_dialog(false);
                    DOWNLOAD_TIMER.with(slint::Timer::stop);
                }
            },
        );
    });
}

pub(crate) fn reload_installed(ui: &MainWindow) {
    ui.global::<Mods>().invoke_action("disk-refresh".into());
}

pub fn refresh(ui: &MainWindow) {
    ui.global::<Mods>().invoke_action("installed".into());
}

pub fn back(ui: &MainWindow) -> bool {
    let mods = ui.global::<Mods>();
    let action = if mods.get_review_open() {
        "cancel"
    } else if mods.get_sheet_open() {
        "close-sheet"
    } else if mods.get_choosing_default_sources() {
        "installed"
    } else if mods.get_showing_settings() {
        "back-to-list"
    } else if mods.get_showing_versions() {
        // (the list of versions closes: the card's details again, the section as it was)
        "versions"
    } else if mods.get_section().as_str() != "installed" {
        "installed"
    } else {
        return false;
    };
    mods.invoke_action(action.into());
    true
}

/// Out of a mod's page, its versions and the sheets over the list, as Back would step out of each, the section kept:
/// the Mods tab chosen again. A question or a sheet over the list closes as Back closes it (one is open at a time); a
/// mod's settings and its versions close together, in one action ("to-top").
pub fn to_top(ui: &MainWindow) {
    let mods = ui.global::<Mods>();
    if mods.get_review_open() || mods.get_sheet_open() || mods.get_choosing_default_sources() {
        back(ui);
    } else if mods.get_showing_settings() || mods.get_showing_versions() {
        mods.invoke_action("to-top".into());
    }
}

fn mod_import_stage(root: &Path) -> Result<tempfile::TempDir> {
    let settings = crate::home::settings(root)?;
    let cache = crate::home::work(root, &settings).join("mod-import");
    std::fs::create_dir_all(&cache)?;
    Ok(tempfile::tempdir_in(cache)?)
}

pub fn dropped(ui: &MainWindow, path: &Path) -> Result<()> {
    ensure!(!crate::busy(ui), "Finish the current operation first.");
    let mods = ui.global::<Mods>();
    ensure!(
        !mods.get_review_open(),
        "Answer the question on the screen first."
    );
    mods.set_entry(
        path.to_str()
            .context("This mod's path cannot be displayed.")?
            .into(),
    );
    mods.invoke_action("drop".into());
    Ok(())
}
