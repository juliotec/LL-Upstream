//! Longshot's published releases, asked for once for everyone who wants them: the catalogue behind Home, Versions and
//! the Build page, and the Build page's search for the newest builder. Nothing polls: a list grows old, and whoever
//! needs it next asks again.
use super::process::Cancel;
use crate::UiMutexExt as _;
use crate::update::{self, ListedRelease};
use anyhow::{Result, anyhow, bail};
use std::{
    sync::{Arc, Condvar, LazyLock, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};

pub(super) type Releases = Arc<Vec<ListedRelease>>;

/// How long a list may name the newest release. Nightlies come out about once an hour.
const FRESH: Duration = Duration::from_secs(5 * 60);
/// How long a failed request stands while there is an older list to use: without a connection, changing the channel back
/// and forth does not wait for the network each time.
const RETRY: Duration = Duration::from_secs(60);
/// How long the Build page waits for a new list when it has an older one to build from.
pub(super) const PATIENCE: Duration = Duration::from_secs(8);

/// A moment by both clocks. The steady one may stand still while the PC sleeps, and the wall clock can be set back: a
/// list is recent only when both say so.
#[derive(Clone, Copy)]
struct Moment {
    wall: SystemTime,
    steady: Instant,
}

impl Moment {
    fn now() -> Self {
        Self {
            wall: SystemTime::now(),
            steady: Instant::now(),
        }
    }

    fn within(self, limit: Duration, now: Self) -> bool {
        now.steady.saturating_duration_since(self.steady) < limit
            && now
                .wall
                .duration_since(self.wall)
                .is_ok_and(|age| age < limit)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Want {
    /// The list as it is while it is recent.
    Recent,
    /// A new list: the player asked for a check.
    New,
}

#[derive(Default)]
struct State {
    list: Option<(Moment, Releases)>,
    failed: Option<(Moment, String)>,
    asking: bool,
    /// Requests answered so far, so that a caller knows its own has been.
    answered: u64,
}

impl State {
    fn recent(&self, now: Moment) -> Option<Releases> {
        let (asked, list) = self.list.as_ref()?;
        asked.within(FRESH, now).then(|| list.clone())
    }

    /// The reason not to ask again yet.
    fn resting(&self, now: Moment) -> Option<&str> {
        let (at, error) = self.failed.as_ref()?;
        (self.list.is_some() && at.within(RETRY, now)).then_some(error.as_str())
    }
}

pub(super) struct Listing {
    state: Mutex<State>,
    done: Condvar,
    fetch: Box<dyn Fn() -> Result<Vec<ListedRelease>> + Send + Sync>,
}

pub(super) static LONGSHOT: LazyLock<Listing> =
    LazyLock::new(|| Listing::new(|| update::list_releases("Longshot")));

impl Listing {
    pub fn new(fetch: impl Fn() -> Result<Vec<ListedRelease>> + Send + Sync + 'static) -> Self {
        Self {
            state: Mutex::default(),
            done: Condvar::new(),
            fetch: Box::new(fetch),
        }
    }

    /// The list, if it may still name the newest release.
    pub fn recent(&self) -> Option<Releases> {
        self.state.guard().recent(Moment::now())
    }

    /// The last list that came, however old.
    pub fn last(&self) -> Option<Releases> {
        Some(self.state.guard().list.as_ref()?.1.clone())
    }

    /// Whether the list is old (or missing) and may be asked for now.
    pub fn due(&self) -> bool {
        let (state, now) = (self.state.guard(), Moment::now());
        state.recent(now).is_none() && state.resting(now).is_none()
    }

    /// The list, asked for when it has to be. Callers at the same time share one request. One that gives up after
    /// `patience`, or is cancelled, leaves the request running for the next.
    pub fn get(
        &'static self,
        want: Want,
        patience: Option<Duration>,
        cancel: &Cancel,
    ) -> Result<Releases> {
        let start = Instant::now();
        let mut state = self.state.guard();
        if want == Want::Recent {
            let now = Moment::now();
            if let Some(list) = state.recent(now) {
                return Ok(list);
            }
            if let Some(error) = state.resting(now) {
                bail!("{error}");
            }
        }
        let before = state.answered;
        if !state.asking {
            state.asking = true;
            thread::spawn(move || self.ask());
        }
        while state.answered == before {
            cancel.check()?;
            if patience.is_some_and(|patience| start.elapsed() >= patience) {
                bail!("The list of releases took too long to arrive.");
            }
            state = self
                .done
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        match (&state.failed, &state.list) {
            (Some((_, error)), _) => Err(anyhow!("{error}")),
            (None, Some((_, list))) => Ok(list.clone()),
            (None, None) => bail!("The list of releases did not arrive."),
        }
    }

    fn ask(&self) {
        let asked = Moment::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.fetch)()))
            .unwrap_or_else(|_| {
                Err(anyhow!(
                    "The request for the releases stopped unexpectedly."
                ))
            });
        let mut state = self.state.guard();
        match result {
            Ok(list) => {
                state.list = Some((asked, Arc::new(list)));
                state.failed = None;
            }
            Err(error) => state.failed = Some((Moment::now(), format!("{error:#}"))),
        }
        state.asking = false;
        state.answered += 1;
        self.done.notify_all();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A published release with a builder for this system.
    pub(in crate::game) fn published(tag: &str) -> ListedRelease {
        let manifest = format!(
            "longshot-builder-{tag}-{}.json",
            super::super::releases::PLATFORM
        );
        serde_json::from_value(serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": tag.starts_with("nightly-"),
            "assets": [{"name": manifest, "browser_download_url": "", "size": 1}],
        }))
        .unwrap()
    }

    pub(in crate::game) fn listing(
        fetch: impl Fn() -> Result<Vec<ListedRelease>> + Send + Sync + 'static,
    ) -> &'static Listing {
        Box::leak(Box::new(Listing::new(fetch)))
    }

    impl Listing {
        /// As if this list had just come.
        pub(in crate::game) fn came(&self, tags: &[&str]) {
            let list = tags.iter().map(|tag| published(tag)).collect();
            self.state.guard().list = Some((Moment::now(), Arc::new(list)));
        }

        /// As if `by` had passed since the last answer.
        pub(in crate::game) fn age(&self, by: Duration) {
            let mut state = self.state.guard();
            let back = |at: &mut Moment| {
                at.wall -= by;
                at.steady -= by;
            };
            if let Some((at, _)) = &mut state.list {
                back(at);
            }
            if let Some((at, _)) = &mut state.failed {
                back(at);
            }
        }
    }

    fn get(listing: &'static Listing, want: Want) -> Result<Releases> {
        listing.get(want, None, &Cancel::default())
    }

    #[test]
    fn a_list_is_recent_only_by_both_clocks() {
        let now = Moment::now();
        let after = |wall: u64, steady: u64| Moment {
            wall: now.wall + Duration::from_secs(wall),
            steady: now.steady + Duration::from_secs(steady),
        };
        assert!(now.within(FRESH, now));
        assert!(now.within(FRESH, after(299, 299)));
        assert!(!now.within(FRESH, after(300, 300)));
        // (the PC slept: only the wall clock went on)
        assert!(!now.within(FRESH, after(3600, 1)));
        // (the clock was set back, to before the request and to just after it)
        assert!(!after(60, 0).within(FRESH, after(0, 1)));
        assert!(!now.within(FRESH, after(10, 3600)));
    }

    #[test]
    fn callers_at_the_same_time_share_one_request() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let listing = listing(|| {
            ASKED.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(200));
            Ok(vec![published("nightly-2-0123abcd")])
        });
        assert!(listing.due());
        let callers: Vec<_> = [Want::Recent, Want::Recent, Want::New]
            .map(|want| thread::spawn(move || get(listing, want).unwrap().len()))
            .into();
        for caller in callers {
            assert_eq!(caller.join().unwrap(), 1);
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
        // Recent: nothing is asked, unless the player does.
        assert!(!listing.due());
        get(listing, Want::Recent).unwrap();
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
        get(listing, Want::New).unwrap();
        assert_eq!(ASKED.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn without_a_connection_an_old_list_is_not_asked_for_at_every_change() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let listing = listing(|| match ASKED.fetch_add(1, Ordering::SeqCst) {
            0 => bail!("offline"),
            1 => Ok(vec![published("nightly-1-0123abcd")]),
            _ => bail!("offline"),
        });
        // No list yet: every caller asks, there is nothing else to show.
        assert!(get(listing, Want::Recent).is_err());
        assert!(listing.due());
        assert!(get(listing, Want::Recent).is_ok());
        listing.age(FRESH);
        assert!(listing.due());
        for _ in 0..3 {
            assert_eq!(
                get(listing, Want::Recent).err().unwrap().to_string(),
                "offline"
            );
            assert!(!listing.due());
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), 3);
        assert!(get(listing, Want::New).is_err());
        assert_eq!(ASKED.load(Ordering::SeqCst), 4);
        listing.age(RETRY);
        assert!(listing.due());
    }

    #[test]
    fn a_caller_that_gives_up_leaves_the_answer_to_the_next() {
        let (answer, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let listing = listing(move || {
            wait.guard().recv()?;
            Ok(vec![published("nightly-2-0123abcd")])
        });
        let cancel = Cancel::default();
        assert!(
            listing
                .get(Want::Recent, Some(Duration::from_millis(50)), &cancel)
                .is_err()
        );
        cancel.request();
        assert!(listing.get(Want::Recent, None, &cancel).is_err());
        let next = thread::spawn(move || get(listing, Want::Recent).unwrap().len());
        answer.send(()).unwrap();
        assert_eq!(next.join().unwrap(), 1);
        assert!(listing.recent().is_some());
    }

    #[test]
    fn a_request_that_panics_does_not_block_the_next() {
        let listing = listing(|| panic!("broken"));
        assert!(get(listing, Want::Recent).is_err());
        assert!(get(listing, Want::Recent).is_err());
    }
}
