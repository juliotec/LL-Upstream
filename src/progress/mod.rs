//! A save's progress (in its details on Saves): what a save slot has done and what is left, chapter by chapter, what each thing takes and whether
//! the save already allows it; and, game closed, a line ticked in the save, with what the game gives for it (there is no
//! going back).
//!
//! The game owns the catalogue (Longshot's `game/crates/progress`, the one its own `longshot/progress` reads): the
//! active version's builder reads a slot with it (`mod save-progress <slot> <language>`: each line's named id, its
//! texts from the game's string keys and its state) and marks a line done (`mod save-progress-mark <slot> <id>
//! <revision>`, the read's revision: the builder refuses a save that is no longer the one read; the save lock, the
//! backup and the write are the builder's), as Longshot's docs/dev/reference/mod-ops.md says. The
//! launcher keeps no copy of the catalogue, nor of any list or name of the game's (the areas' order, the kinds of lines
//! and of rewards, the words the needs use, the area a save was made in all come with the answer): only how the page
//! lays out what the game sends.

mod page;

pub(crate) use page::bind;
pub(crate) use page::slot_number as page_slot;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A line of the catalogue in one save, as `save-progress` gives it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Line {
    /// The game's named id (`chest.forest_temple.boss_key_chest`), what a mark names.
    pub id: String,
    pub chapter: usize,
    /// The area, or "Story" / "SideQuests" for the lists that are no area.
    pub place: String,
    /// The game's map key where it happens.
    pub area: String,
    kind: String,
    reward: String,
    pub name: String,
    gives: String,
    needs: String,
    detail: String,
    /// `done`, `available` or `locked`.
    state: String,
    /// Whether the game knows what to write for it.
    pub can_mark: bool,
    /// Its test as the catalogue writes it (a bean line's: the requirement the lines it grows a plant for name).
    test: String,
    /// What it takes as the catalogue writes it: ways (one is enough), each requirements (all), each a choice of tests.
    needs_tests: Vec<Vec<Vec<String>>>,
}

/// A kind of line or of reward as the game names it: its key (a line's `kind` or `reward`) and its name in the
/// language asked.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Named {
    pub key: String,
    pub name: String,
    /// (a kind) Its lines say what they give by their kind or name: a Piece of Heart, a token.
    #[serde(default)]
    pub reward_in_name: bool,
}

/// The words the lines' needs use in the language asked, lower case, as the game gives them: the items only an adult
/// uses and only a child, what an adult has had since the way to the Master Sword, the words a needs text ends with
/// after " · " for each age, and the word between two ways.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Words {
    pub adult_only: Vec<String>,
    pub child_only: Vec<String>,
    pub adult_has: Vec<String>,
    pub adult: Vec<String>,
    pub child: Vec<String>,
    pub or: Vec<String>,
}

/// Whether `list` has `x`, lower case.
fn has(list: &[String], x: &str) -> bool {
    let x = x.trim().to_lowercase();
    list.contains(&x)
}

/// A slot's progress: the places' names in the language asked, the kinds of lines in the order an area
/// shows them and the kinds of reward in the order the filter lists them (the last takes what no other fits), and
/// every line in the catalogue's order.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Report {
    /// The save the builder read.
    pub file: String,
    /// Which save that was (its path and bytes, hashed by the builder): a mark names it, and the builder refuses one
    /// whose save changed since, or is another uid's (none from a game before marks took it: too old).
    #[serde(default)]
    pub revision: String,
    pub places: HashMap<String, String>,
    /// (none from a game before its lists were in the answer: [`report`] tells it as too old)
    #[serde(default)]
    pub kinds: Vec<Named>,
    #[serde(default)]
    pub rewards: Vec<Named>,
    /// The areas in the order the story reaches them.
    #[serde(default)]
    pub areas: Vec<Named>,
    #[serde(default)]
    pub words: Words,
    /// The area the save was made in, from its slot's caption (none without one).
    #[serde(default)]
    pub saved_area: Option<String>,
    pub lines: Vec<Line>,
}

/// What the page says when the active version's game is older than the Progress catalogue's ops (Longshot#3612, with
/// its kinds and rewards) or has no mod tools: it never falls back on a list of its own.
pub(crate) const OLD_GAME: &str = crate::i18n::key(
    "This game version cannot read a save's progress. Update it on the Versions page, or choose a newer one.",
);
/// The builder's answer to a read that the launcher cannot make out: rare, said in the launcher's language like the
/// refusals.
pub(crate) const NOT_UNDERSTOOD: &str =
    crate::i18n::key("The game's answer about this save was not understood.");

/// The builder's answer to `words`, with a version too old for them told as [`OLD_GAME`]: the builder `exe` when given
/// (the one a cached answer is keyed by), else the profile's.
fn ask(
    home: &Path,
    profile: &Path,
    exe: Option<&Path>,
    words: &[&str],
) -> Result<serde_json::Value> {
    let command = match exe {
        Some(exe) => crate::game::mod_command_for(home, exe, profile)?,
        None => crate::game::mod_command_in(home, profile)?,
    };
    crate::mods::query(command, words)
        .map(|(result, _)| result)
        .map_err(|e| match crate::mods::refusal(&e) {
            // (an older builder: no command of that name, or no mod tools at all)
            Some("usage" | "mod_tooling_missing") => anyhow!(OLD_GAME),
            _ => e,
        })
}

/// Slot `slot` (0 to 99) of the active profile, its texts in `language`, read by the builder `exe` (else the
/// profile's).
pub(crate) fn read(
    home: &Path,
    profile: &Path,
    exe: Option<&Path>,
    slot: u8,
    language: &str,
) -> Result<Report> {
    let result = ask(
        home,
        profile,
        exe,
        &["save-progress", &slot.to_string(), language],
    )?;
    report(result)
}

/// The builder's answer read as a [`Report`]; one without the lists is from a game before they were in it, told as
/// [`OLD_GAME`].
fn report(result: serde_json::Value) -> Result<Report> {
    let r: Report = serde_json::from_value(result).context(NOT_UNDERSTOOD)?;
    if r.kinds.is_empty()
        || r.rewards.is_empty()
        || r.areas.is_empty()
        || r.words.or.is_empty()
        || r.revision.is_empty()
    {
        return Err(anyhow!(OLD_GAME));
    }
    Ok(r)
}

/// Line `id` marked done in slot `slot`, as the game would, if its save is still the one read (`revision`, the
/// read's): the save copied to the profile's `saves/progress-backups/` first. Returns that copy, `None` when the
/// builder marked it without naming one (the save changed all the same: never told as a mark refused).
pub(crate) fn mark(
    home: &Path,
    profile: &Path,
    slot: u8,
    id: &str,
    revision: &str,
) -> Result<Option<PathBuf>> {
    let result = ask(
        home,
        profile,
        None,
        &["save-progress-mark", &slot.to_string(), id, revision],
    )?;
    Ok(marked(&result))
}

/// The copy a mark's answer names.
pub(super) fn marked(result: &serde_json::Value) -> Option<PathBuf> {
    result["backup"].as_str().map(PathBuf::from)
}

/// Needs without their age when an item they need is that age's alone ("Fairy Bow · as an adult": "Fairy Bow"); an
/// item that is one way of several (in "or" or in brackets) does not tell the age. The words are the game's ([`Words`]).
pub fn ageless<'a>(needs: &'a str, w: &Words) -> &'a str {
    let Some(at) = needs.rfind(" · ") else {
        return needs;
    };
    let (items, age) = (&needs[..at], &needs[at + " · ".len()..]);
    let only = if has(&w.adult, age) {
        &w.adult_only
    } else if has(&w.child, age) {
        &w.child_only
    } else {
        return needs;
    };
    if items.split(", ").any(|x| has(only, x)) {
        items
    } else {
        needs
    }
}

/// What fits on one line next to a line's name: past it, the first items and how many more.
const BRIEF_MAX: usize = 60;

/// `needs` in one line: past [`BRIEF_MAX`] characters, the first items and "+N" for the others, the age kept.
fn fit(needs: &str) -> String {
    if needs.chars().count() <= BRIEF_MAX {
        return needs.to_string();
    }
    let (list, age) = needs
        .rfind(" · ")
        .map_or((needs, ""), |at| needs.split_at(at));
    let items: Vec<&str> = list.split(", ").collect();
    (1..items.len())
        .rev()
        .map(|n| format!("{} +{}{age}", items[..n].join(", "), items.len() - n))
        .find(|s| s.chars().count() <= BRIEF_MAX)
        .unwrap_or_else(|| needs.to_string())
}

/// A line's needs as the page says them in one line: the first way, without what is in brackets (the detail says it in
/// full) and, when it asks for an adult, without what an adult has already ("Ocarina · as an adult": "As an adult").
pub fn brief(needs: &str, w: &Words) -> String {
    let mut plain = String::new();
    let mut depth = 0;
    for c in needs.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let plain = plain.replace(" ,", ",").replace("  ", " ");
    let way =
        w.or.iter()
            .flat_map(|o| [format!(" · {o} "), format!(" {o} ")])
            .filter_map(|s| plain.find(&s))
            .min()
            .map_or(plain.as_str(), |at| &plain[..at])
            .trim();
    let Some(at) = way.rfind(" · ") else {
        return conditions(&fit(way), w);
    };
    let age = &way[at..];
    if !has(&w.adult, &age[" · ".len()..]) {
        return conditions(&fit(way), w);
    }
    let items: Vec<&str> = way[..at]
        .split(", ")
        .filter(|x| !has(&w.adult_has, x))
        .collect();
    let said = if items.is_empty() {
        age[" · ".len()..].to_string()
    } else {
        ageless(&format!("{}{age}", items.join(", ")), w).to_string()
    };
    conditions(&fit(&said), w)
}

/// Each condition of a line's needs with a capital, as the game's Progress shows them (its `conditions`): the first,
/// each after ", " or " · ", the word after the game's "or" ([`Words`]) that starts one; nothing inside brackets
/// ("bombs (or Megaton Hammer) · or adult": "Bombs (or Megaton Hammer) · or Adult").
pub(super) fn conditions(s: &str, w: &Words) -> String {
    let mut out = String::with_capacity(s.len());
    let (mut i, mut first) = (0, true);
    while i < s.len() {
        // a bracket closed later is copied as written; one never closed is text like the rest
        let closed = s[i..].starts_with('(').then(|| s[i..].find(')')).flatten();
        if let Some(f) = closed {
            out.push_str(&s[i..=i + f]);
            i += f + 1;
        } else {
            // past the first character, which may be a "(" never closed
            let d = i + s[i..].chars().next().map_or(1, char::len_utf8);
            let f = s[d..].find('(').map_or(s.len(), |f| d + f);
            out.push_str(&capitals_outside(&s[i..f], first, w));
            i = f;
        }
        first = false;
    }
    out
}

fn capitals_outside(part: &str, first: bool, w: &Words) -> String {
    let mut starts: Vec<usize> = if first { vec![0] } else { vec![] };
    for sep in [", ", " · "] {
        starts.extend(part.match_indices(sep).map(|(k, _)| k + sep.len()));
    }
    starts.sort_unstable();
    let (mut out, mut copied) = (String::with_capacity(part.len()), 0);
    for p in starts {
        let rest = &part[p..];
        let at =
            w.or.iter()
                .find(|o| {
                    rest.strip_prefix(o.as_str())
                        .and_then(|r| r.strip_prefix(' '))
                        .is_some_and(|r| r.starts_with(char::is_lowercase))
                })
                .map_or(p, |o| p + o.len() + 1);
        if let Some(c) = part[at..].chars().next().filter(|c| c.is_lowercase()) {
            out.push_str(&part[copied..at]);
            out.extend(c.to_uppercase());
            copied = at + c.len_utf8();
        }
    }
    out.push_str(&part[copied..]);
    out
}

/// `s` with its first letter in capital.
pub(super) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

impl Line {
    pub fn done(&self) -> bool {
        self.state == "done"
    }
    /// Done, or it can be done now.
    pub fn feasible(&self) -> bool {
        matches!(self.state.as_str(), "done" | "available")
    }
    /// Reward, needs (without an age its item says: [`ageless`]), detail; each may be empty. The reward and the needs
    /// are shown after a prefix ("Gives:"), the detail alone: it is for the caller to start that one with a capital
    /// ([`capital`]).
    pub fn parts<'a>(&'a self, w: &Words) -> [&'a str; 3] {
        [&self.gives, ageless(&self.needs, w), &self.detail]
    }
    /// Whether the line says what it gives in its name already, or by its kind (a heart, a token...: the game's
    /// `reward_in_name`).
    fn names_its_reward(&self, r: &Report) -> bool {
        r.kinds
            .iter()
            .any(|k| k.key == self.kind && k.reward_in_name)
            || self
                .name
                .to_lowercase()
                .contains(&self.gives.to_lowercase())
    }
}

impl Report {
    /// A place's name as the game gives it (the key when it gives none).
    pub fn place(&self, key: &str) -> String {
        self.places.get(key).map_or(key, String::as_str).into()
    }
    /// The index of line `x`'s reward in [`Report::rewards`]: the last one, which takes what no other fits, for a reward
    /// the game does not list.
    pub fn reward(&self, x: &Line) -> usize {
        self.rewards
            .iter()
            .position(|r| r.key == x.reward)
            .unwrap_or(self.rewards.len().saturating_sub(1))
    }
    /// Where line `x`'s kind comes in an area: its index in [`Report::kinds`] (after them for a kind not listed).
    pub fn kind_rank(&self, x: &Line) -> usize {
        self.kinds
            .iter()
            .position(|k| k.key == x.kind)
            .unwrap_or(self.kinds.len())
    }
    /// The name of line `x`'s kind, as the game gives it (its key for a kind not listed).
    pub fn kind_name<'a>(&'a self, x: &'a Line) -> &'a str {
        self.kinds
            .get(self.kind_rank(x))
            .map_or(x.kind.as_str(), |k| k.name.as_str())
    }
}

#[cfg(test)]
mod tests;
