//! The repositories' lists kept fresh. The builder keeps the list it last read from each repository and reads it again
//! only when asked, so a page that shows one older than [`FRESH_FOR`] asks for it again in the background: new mods and
//! updates show without a Refresh in Manage repositories.
use super::builder::{args, field, run};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// How long a repository's list is shown without asking for it again.
const FRESH_FOR: Duration = Duration::from_secs(10 * 60);

/// Held while a command writes the builder's repositories, whichever page started it (Longshot Mods' setup, Manage
/// repositories, a mod pack's, a refresh): a refresh reads them, downloads, then writes them all back, so a repository
/// added, moved or removed meanwhile would be lost.
static CHANGING: Mutex<()> = Mutex::new(());

/// A repository's address, with the profile and builder it was asked for with.
type Asked = (Option<(PathBuf, PathBuf)>, String);

/// The repositories asked for again, and when: one that can't be reached is not asked for at every visit.
static ASKED: Mutex<Vec<(Asked, Instant)>> = Mutex::new(Vec::new());

pub(crate) fn changing() -> MutexGuard<'static, ()> {
    CHANGING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The addresses in `source list`'s `list` last read [`FRESH_FOR`] or more before `now`, or never (a time ahead of the
/// clock counts as old: the clock was set back). Those that could not be read last time come last: one that hangs does
/// not hold up the others.
pub(super) fn old(list: &Value, now: DateTime<Utc>) -> Vec<String> {
    let fresh = |source: &Value| {
        DateTime::parse_from_rfc3339(field(source, "fetched")).is_ok_and(|at| {
            let age = now.signed_duration_since(at);
            age >= TimeDelta::zero() && age.to_std().is_ok_and(|age| age < FRESH_FOR)
        })
    };
    let mut old: Vec<&Value> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|source| !field(source, "url").is_empty() && !fresh(source))
        .collect();
    old.sort_by_key(|source| !field(source, "error").is_empty());
    old.into_iter()
        .map(|source| field(source, "url").to_owned())
        .collect()
}

/// What tells `source list`'s `list` from one whose repositories were changed or read again since.
pub(super) fn revision(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .map(|source| format!("{} {} {}", source["url"], source["fetched"], source["mods"]))
        .collect()
}

/// Whether `url` was not asked for in the last [`FRESH_FOR`]: it now counts as asked for.
pub(super) fn claim(identity: Option<&(PathBuf, PathBuf)>, url: &str) -> bool {
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    asked.retain(|(_, at)| at.elapsed() < FRESH_FOR);
    let key = (identity.cloned(), url.to_owned());
    let new = !asked.iter().any(|(k, _)| *k == key);
    if new {
        asked.push((key, Instant::now()));
    }
    new
}

/// Asks the builder to read `urls` again, one at a time so that a change the player makes waits for one at most, and
/// calls `read` after each that was: a failure leaves the list before it, and Manage repositories says it. It stops,
/// the rest not counted as asked for, once another profile or version is chosen.
pub(super) fn refresh(
    root: &Path,
    identity: Option<&(PathBuf, PathBuf)>,
    urls: &[String],
    mut read: impl FnMut(),
) {
    for url in urls {
        let changing = changing();
        if identity.is_some() && super::actions::identity(root).ok().as_ref() != identity {
            return;
        }
        if !claim(identity, url) {
            continue;
        }
        let answer = run(root, &args(&["source", "refresh", url]), identity, None);
        drop(changing);
        match answer {
            Ok((list, _)) => {
                if list
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|source| field(source, "url") == url && field(source, "error").is_empty())
                {
                    read();
                }
            }
            Err(error) => eprintln!("could not read the repository {url} again: {error:#}"),
        }
    }
}
