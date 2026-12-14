//! GameBanana as the builder reads it (`mod gamebanana`, Longshot's docs/dev/reference/mod-ops.md, "GameBanana"): the
//! builder searches the site, reads a mod's page, downloads its files and installs them, and keeps where each mod came
//! from. The launcher only asks, and fetches the pictures at the addresses the builder gives
//! ([`super::preview`]).
use super::{Details, Download, Entry, Listing, OnlineInstall, words};
use crate::mods::builder::{self, args, field};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};
use url::Url;

/// The builder's capability (`info`'s `capabilities.builder`) that says it has GameBanana.
pub(crate) const CAPABILITY: &str = "gamebanana";

/// The orders GameBanana can list the game's mods in, as the sort picker shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sort {
    /// The game's feed as GameBanana orders it; for a search, the best matches first.
    #[default]
    Default,
    MostDownloaded,
    MostLiked,
    /// A search's one popularity order: it has none by downloads or likes.
    Popular,
    Newest,
    Updated,
}

impl Sort {
    /// The sort picker's options, in its order (ui/mods.slint has their words): a search's, or the browse list's.
    pub(crate) fn options(searching: bool) -> &'static [Sort] {
        if searching {
            &[Sort::Default, Sort::Popular, Sort::Newest, Sort::Updated]
        } else {
            &[
                Sort::Default,
                Sort::MostDownloaded,
                Sort::MostLiked,
                Sort::Newest,
                Sort::Updated,
            ]
        }
    }

    /// This order as one of the options when `searching` or not: downloads and likes become popularity in a search,
    /// and popularity becomes downloads when the search is cleared.
    pub(crate) fn fitted(self, searching: bool) -> Sort {
        match (self, searching) {
            (Sort::MostDownloaded | Sort::MostLiked, true) => Sort::Popular,
            (Sort::Popular, false) => Sort::MostDownloaded,
            (sort, _) => sort,
        }
    }

    /// The builder's name of this order (`mod gamebanana search --sort`).
    fn word(self) -> &'static str {
        match self {
            Sort::Default => "default",
            Sort::MostDownloaded => "most_downloaded",
            Sort::MostLiked => "most_liked",
            Sort::Popular => "popular",
            Sort::Newest => "newest",
            Sort::Updated => "updated",
        }
    }
}

/// What GameBanana is asked for: words to search for (none: every mod of the game), in an order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Query {
    pub(crate) text: String,
    pub(crate) sort: Sort,
}

impl From<&str> for Query {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            sort: Sort::Default,
        }
    }
}

/// Who asks: the launcher home, and the profile and builder the page shows (none: whichever the home has now).
#[derive(Clone, Copy)]
pub(crate) struct Asker<'a> {
    pub(crate) root: &'a Path,
    pub(crate) identity: Option<&'a (PathBuf, PathBuf)>,
}

impl Asker<'_> {
    fn run(&self, words: &[OsString]) -> Result<Value> {
        builder::run(self.root, words, self.identity, None).map(|(doc, _)| doc)
    }
}

/// `mod gamebanana search`'s words for a page of `query`'s results (its words after `--`: never read as a flag).
pub(super) fn search_words(query: &Query, page: u32) -> Vec<OsString> {
    let mut words = args(&["gamebanana", "search", "--sort", query.sort.word()]);
    words.extend([OsString::from("--page"), page.to_string().into()]);
    if !query.text.is_empty() {
        words.push("--".into());
        words.push(query.text.as_str().into());
    }
    words
}

/// A page of the browse list or of a search.
pub(super) fn browse(asker: Asker<'_>, query: &Query, page: u32) -> Result<Listing> {
    Ok(listing(&asker.run(&search_words(query, page))?))
}

/// A mod's page.
pub(super) fn details(asker: Asker<'_>, id: u64) -> Result<Details> {
    let doc = asker.run(&args(&["gamebanana", "details", &id.to_string()]))?;
    details_of(&doc)
}

/// Whether GameBanana is on for this PC (`mod gamebanana status`), turned on or off first when `on` says.
pub(crate) fn switch(asker: Asker<'_>, on: Option<bool>) -> Result<bool> {
    let word = match on {
        Some(true) => "on",
        Some(false) => "off",
        None => "status",
    };
    let doc = asker.run(&args(&["gamebanana", word]))?;
    Ok(doc["on"] == true)
}

fn text(row: &Value, key: &str) -> String {
    words::clean(field(row, key))
}

/// A picture's address as the builder gives it, when it is one of GameBanana's own ([`super::preview::allowed`]).
fn picture_url(value: &Value) -> Option<Url> {
    Url::parse(value.as_str()?)
        .ok()
        .filter(super::preview::allowed)
}

/// `search`'s result: its mods and whether more follow.
pub(super) fn listing(doc: &Value) -> Listing {
    Listing {
        has_next: doc["has_next"] == true,
        mods: doc["mods"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some(Entry {
                    id: row["mod"].as_u64()?,
                    name: text(row, "name"),
                    author: text(row, "author"),
                    version: text(row, "version"),
                    install: match field(row, "install") {
                        "single" => OnlineInstall::Single,
                        "multiple" => OnlineInstall::Multiple,
                        "none" => OnlineInstall::None,
                        "unsupported" => OnlineInstall::Unsupported,
                        _ => OnlineInstall::Unknown,
                    },
                    preview: picture_url(&row["preview"]),
                })
            })
            .collect(),
    }
}

/// `details`' result.
pub(super) fn details_of(doc: &Value) -> Result<Details> {
    doc["mod"]
        .as_u64()
        .context("The builder sent a GameBanana page without its mod.")?;
    Ok(Details {
        name: text(doc, "name"),
        author: text(doc, "author"),
        version: text(doc, "version"),
        category: text(doc, "category"),
        description: words::clean_text(field(doc, "description")),
        licence: words::clean_text(field(doc, "licence")),
        pictures: doc["pictures"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(picture_url)
            .collect(),
        files: doc["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|file| file["archived"] != true)
            .filter_map(file_of)
            .collect(),
    })
}

/// An update of one of the profile's mods, as `gamebanana updates` lists it: the files that update it, newest first,
/// and whether the file it came from is gone from GameBanana.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Update {
    pub(super) files: Vec<Download>,
    pub(super) gone: bool,
}

/// `gamebanana updates`: the profile's mods from GameBanana with an update or a file gone, by mod id (one whose page
/// could not be read is left out, as up to date).
pub(super) fn updates(asker: Asker<'_>) -> Result<BTreeMap<String, Update>> {
    Ok(updates_of(&asker.run(&args(&["gamebanana", "updates"]))?))
}

/// `updates`' result.
pub(super) fn updates_of(doc: &Value) -> BTreeMap<String, Update> {
    doc.as_array()
        .into_iter()
        .flatten()
        .filter(|row| field(row, "error").is_empty() && !field(row, "id").is_empty())
        .map(|row| {
            let files = row["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(file_of)
                .filter(|file| file.installable)
                .collect();
            (
                field(row, "id").to_owned(),
                Update {
                    files,
                    gone: row["gone"] == true,
                },
            )
        })
        .collect()
}

/// A file of a mod's page (`details`' `files`, as `install` and `updates` give them too).
pub(super) fn file_of(row: &Value) -> Option<Download> {
    let optional = |key| {
        Some(field(row, key))
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    Some(Download {
        id: row["file"].as_u64()?,
        name: field(row, "name").to_owned(),
        size: row["size"].as_u64().unwrap_or(0),
        description: optional("description"),
        version: optional("version"),
        installable: row["installable"] == true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn words(query: &Query, page: u32) -> Vec<String> {
        search_words(query, page)
            .into_iter()
            .map(|w| w.into_string().unwrap())
            .collect()
    }

    #[test]
    fn each_sort_asks_the_builder_for_its_own_order() {
        assert_eq!(
            words(&Query::default(), 1),
            ["gamebanana", "search", "--sort", "default", "--page", "1"]
        );
        let names = [
            Sort::Default,
            Sort::MostDownloaded,
            Sort::MostLiked,
            Sort::Popular,
            Sort::Newest,
            Sort::Updated,
        ]
        .map(Sort::word);
        // (the builder's own names, `mod gamebanana search --sort`)
        assert_eq!(
            names,
            [
                "default",
                "most_downloaded",
                "most_liked",
                "popular",
                "newest",
                "updated"
            ]
        );
        // (a search's words come after `--`: words that start with a dash are still words)
        let search = Query {
            text: "--replace sprint".into(),
            sort: Sort::Newest,
        };
        assert_eq!(
            words(&search, 3),
            [
                "gamebanana",
                "search",
                "--sort",
                "newest",
                "--page",
                "3",
                "--",
                "--replace sprint"
            ]
        );
    }

    #[test]
    fn an_order_moves_to_an_option_of_the_search_or_browse_list() {
        for searching in [false, true] {
            for sort in [
                Sort::Default,
                Sort::MostDownloaded,
                Sort::MostLiked,
                Sort::Popular,
                Sort::Newest,
                Sort::Updated,
            ] {
                assert!(Sort::options(searching).contains(&sort.fitted(searching)));
            }
        }
        assert_eq!(Sort::MostLiked.fitted(true), Sort::Popular);
        assert_eq!(Sort::Popular.fitted(false), Sort::MostDownloaded);
        assert_eq!(Sort::Newest.fitted(true), Sort::Newest);
    }

    #[test]
    fn a_page_of_results_is_read_from_the_builders_answer() {
        let page = listing(&json!({"mods": [
            {"mod": 7, "name": "L3 Sprint", "author": "Someone", "version": "1.2", "page": "https://gamebanana.com/mods/7",
             "preview": "https://images.gamebanana.com/img/ss/mods/a.jpg", "install": "single", "mature": false},
            {"mod": 8, "name": "Other", "author": null, "version": "", "page": "https://gamebanana.com/mods/8",
             "preview": "https://example.com/img/b.jpg", "install": "multiple", "mature": true},
            {"mod": 9, "name": "Odd", "install": "unsupported"},
            {"mod": 10, "name": "Unread", "install": "unknown"},
            {"name": "no number"}
        ], "page": 1, "has_next": true}));
        assert!(page.has_next);
        let ids: Vec<u64> = page.mods.iter().map(|e| e.id).collect();
        assert_eq!(ids, [7, 8, 9, 10]);
        let installs: Vec<OnlineInstall> = page.mods.iter().map(|e| e.install).collect();
        assert_eq!(
            installs,
            [
                OnlineInstall::Single,
                OnlineInstall::Multiple,
                OnlineInstall::Unsupported,
                OnlineInstall::Unknown
            ]
        );
        assert_eq!(
            page.mods[0].preview.as_ref().map(Url::as_str),
            Some("https://images.gamebanana.com/img/ss/mods/a.jpg")
        );
        // (a picture only from GameBanana's own image host)
        assert!(page.mods[1].preview.is_none());
        assert_eq!(page.mods[1].author, "");
        assert!(
            listing(&json!({"mods": [], "page": 1, "has_next": false}))
                .mods
                .is_empty()
        );
    }

    #[test]
    fn a_mods_page_is_read_from_the_builders_answer() -> Result<()> {
        let page = details_of(&json!({
            "mod": 7, "name": "L3 Sprint", "author": "Someone", "version": "1.2", "category": "Gameplay",
            "description": "Sprint.\n\nWith L3.", "licence": "", "page": "https://gamebanana.com/mods/7",
            "pictures": ["https://images.gamebanana.com/img/ss/mods/a.jpg", "https://example.com/b.jpg"], "mature": false,
            "files": [
                {"file": 3, "name": "sprint.zip", "size": 2048, "description": "PC", "version": "1.2",
                 "archived": false, "installable": true, "url": "https://gamebanana.com/dl/3"},
                {"file": 4, "name": "sprint.tar", "size": 0, "description": "", "version": "",
                 "archived": false, "installable": false, "url": "https://gamebanana.com/dl/4"}
            ],
            "installed": [{"id": "local/l3-sprint", "file": 3}]
        }))?;
        assert_eq!(page.name, "L3 Sprint");
        assert_eq!(page.description, "Sprint.\n\nWith L3.");
        assert_eq!(page.pictures.len(), 1);
        assert_eq!(page.files.len(), 2);
        assert!(page.files[0].installable && !page.files[1].installable);
        assert_eq!(page.files[1].version, None);
        assert!(details_of(&json!({"name": "no number"})).is_err());
        Ok(())
    }
}
