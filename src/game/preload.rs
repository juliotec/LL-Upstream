//! Start downloading a release's builder while the player looks for their game dump.
//! Source builds always go through the confirmation step first.
use super::{
    jobs::SharedWork,
    listing::{self, Listing, Releases, Want},
    process::{Cancel, Context},
    refresh_catalog,
    releases::{self, Target},
};
use crate::UiMutexExt as _;
use crate::{Game, MainWindow};
use anyhow::Result;
use slint::ComponentHandle;
use std::{path::Path, thread, time::Duration};

pub struct Downloads(pub(super) SharedWork);

impl Drop for Downloads {
    fn drop(&mut self) {
        let workers = std::mem::take(&mut self.0.guard().downloads);
        for (cancel, _) in &workers {
            cancel.request();
        }
        for (_, worker) in workers {
            let _ = worker.join();
        }
    }
}

pub(super) fn spawn(work: &SharedWork, cancel: Cancel, task: impl FnOnce(Cancel) + Send + 'static) {
    let token = cancel.clone();
    let worker = thread::spawn(move || task(token));
    let mut state = work.guard();
    state.downloads.retain(|(_, worker)| !worker.is_finished());
    state.downloads.push((cancel, worker));
}

/// The version a failed download was of, for the player's retry: the page goes on with the version it shows, unless the
/// recent list no longer has it.
fn retried(failed: bool, shown: &str, channel: &str, recent: Option<&Releases>) -> Option<String> {
    (failed
        && crate::update::channel_order(shown, channel, 3).is_some()
        && recent.is_none_or(|list| list.iter().any(|release| release.tag_name == shown)))
    .then(|| shown.to_owned())
}

/// The channel's newest release. `listed`, which an older list named, stands in for it when a new list fails or takes
/// longer than `patience`; without one the request takes the time it needs. Whatever this returns is the version the page
/// shows, downloads and builds: a list that arrives later does not change it.
fn newest(
    releases: &'static Listing,
    channel: &str,
    listed: Option<String>,
    patience: Duration,
    cancel: &Cancel,
) -> Result<String> {
    let list = releases.get(Want::Recent, listed.is_some().then_some(patience), cancel);
    cancel.check()?;
    match list {
        Ok(list) => releases::newest(&list, channel),
        Err(error) => listed.ok_or(error),
    }
}

pub(super) fn start(ui: &MainWindow, home: &Path, work: &SharedWork) {
    if ui.global::<crate::Preferences>().get_changing_folder() {
        return;
    }
    let global = ui.global::<Game>();
    let generation;
    let token = Cancel::default();
    {
        let mut state = work.guard();
        state.preload.request();
        state.preload = token.clone();
        state.generation = state.generation.wrapping_add(1);
        generation = state.generation;
    }
    let track = global.get_track().to_string();
    let explicit = global.get_install_tag().to_string();
    let pinned = !explicit.is_empty();
    let channel =
        matches!(track.as_str(), "Stable" | "Nightly").then(|| track.to_ascii_lowercase());
    // What the last list named, for when a new one can't be had.
    let listed = channel
        .as_deref()
        .and_then(|channel| releases::newest(&listing::LONGSHOT.last()?, channel).ok());
    let selected = if !explicit.is_empty() {
        Some(explicit)
    } else if track == "Earlier release" {
        Some(global.get_release_choice().to_string()).filter(|tag| super::selectable_release(tag))
    } else if track == super::offline::TRACK {
        Some(global.get_offline_tag().to_string()).filter(|tag| super::selectable_release(tag))
    } else {
        channel.as_deref().and_then(|channel| {
            let recent = listing::LONGSHOT.recent();
            let shown = global.get_tools_tag();
            retried(global.get_tools_failed(), &shown, channel, recent.as_ref())
                .or_else(|| releases::newest(&recent?, channel).ok())
        })
    };
    global.set_tools_ready(false);
    global.set_tools_fraction(-1.);
    global.set_tools_failed(false);
    if !pinned {
        // (Home, Versions and the list of earlier releases catch up with the same request)
        refresh_catalog(ui, home, work);
    }
    if selected.is_none() && channel.is_none() {
        global.set_tools_busy(false);
        global.set_tools_tag("".into());
        global.set_tools_note(
            if track == super::offline::TRACK {
                crate::i18n::now("Pick the builder file you downloaded.")
            } else {
                crate::i18n::now("Review the selected version before downloading its tools.")
            }
            .into(),
        );
        return;
    }
    let dir = home.to_owned();
    let weak = ui.as_weak();
    let state = work.clone();
    global.set_tools_tag(selected.as_deref().unwrap_or(&track).into());
    global.set_tools_busy(true);
    global.set_tools_note(crate::i18n::now("Looking for this version’s builder…").into());
    spawn(work, token, move |token| {
        let work = state;
        let found = match selected {
            Some(tag) => Ok(tag),
            None => newest(
                &listing::LONGSHOT,
                &channel.unwrap_or_default(),
                listed,
                listing::PATIENCE,
                &token,
            ),
        };
        // (shown whether its download works or not: a retry is of this version)
        let chosen = found.as_ref().ok().cloned();
        let result = found.and_then(|tag| {
            let ctx = Context::load(&dir)?;
            let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
            releases::ensure_builder(
                &ctx,
                &Target::Release(tag.clone()),
                &token,
                &mut |msg, n| {
                    if last.elapsed().as_millis() < 80 {
                        return;
                    }
                    last = std::time::Instant::now();
                    let work = work.clone();
                    let msg = msg.to_owned();
                    let tag = tag.clone();
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        if work.guard().generation != generation {
                            return;
                        }
                        let g = ui.global::<Game>();
                        g.set_tools_tag(tag.into());
                        g.set_tools_note(msg.into());
                        g.set_tools_fraction(n.unwrap_or(-1.));
                    });
                },
            )?;
            Ok(tag)
        });
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if work.guard().generation != generation {
                return;
            }
            let g = ui.global::<Game>();
            g.set_tools_busy(false);
            match result {
                Ok(tag) => {
                    g.set_tools_tag(tag.into());
                    g.set_tools_ready(true);
                    g.set_tools_note(crate::i18n::now("Installed on this PC").into());
                    g.set_tools_fraction(1.);
                }
                Err(e) => {
                    if let Some(tag) = chosen {
                        g.set_tools_tag(tag.into());
                    }
                    g.set_tools_failed(true);
                    g.set_tools_note(format!("{e:#}").into());
                }
            }
        });
    });
}

/// Prepare a first build on the default channel, or the default version's next update
/// when the player has enabled early downloads. Source builds always need explicit review.
pub(super) fn likely(home: &Path, catalog: &super::catalog::Catalog, work: &SharedWork) {
    if std::env::var("LONGSHOT_LAUNCHER_NO_PREFETCH").as_deref() == Ok("1") {
        return;
    }
    let Ok(settings) = crate::home::settings(home) else {
        return;
    };
    let Ok(versions) = super::versions::listed(home) else {
        return;
    };
    let chosen = match versions.first() {
        None => match super::default_track() {
            "Stable" => catalog.stable.first().cloned(),
            "Nightly" => catalog.nightly.first().cloned(),
            _ => None,
        },
        Some(version)
            if settings["downloadUpdatesEarly"] == true
                && !super::channel::Channel::from_prefix(&version.tag).is_source() =>
        {
            catalog.update_for(&version.tag)
        }
        _ => None,
    };
    let Some(tag) = chosen else { return };
    if super::library::existing(home, &settings, &tag).is_ok_and(|folder| folder.is_some()) {
        return;
    }
    let home = home.to_owned();
    spawn(work, Cancel::default(), move |cancel| {
        if let Ok(ctx) = Context::load(&home) {
            let _ = releases::ensure_builder(&ctx, &Target::Release(tag), &cancel, &mut |_, _| {});
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_waits_until_cancelled_prefetch_has_exited() {
        let work = SharedWork::default();
        let downloads = Downloads(work.clone());
        let (done, receipt) = std::sync::mpsc::channel();
        spawn(&work, Cancel::default(), move |cancel| {
            while cancel.check().is_ok() {
                thread::sleep(std::time::Duration::from_millis(1));
            }
            done.send(()).unwrap();
        });
        drop(downloads);
        assert!(receipt.try_recv().is_ok());
    }

    #[test]
    fn a_version_listed_before_stands_in_only_for_a_list_that_does_not_come() -> anyhow::Result<()>
    {
        use super::super::listing::tests::{listing, published};
        use std::sync::Mutex;

        let (old, new) = ("nightly-1-0123abcd", "nightly-2-0123abcd");
        let pick = |list: &'static Listing, patience: u64| {
            newest(
                list,
                "nightly",
                Some(old.into()),
                Duration::from_millis(patience),
                &Cancel::default(),
            )
        };
        let both = listing(move || Ok(vec![published(old), published(new), published("v9.0.0")]));
        assert_eq!(pick(both, 5000)?, new);
        assert_eq!(
            newest(both, "stable", None, Duration::ZERO, &Cancel::default())?,
            "v9.0.0"
        );

        let offline = listing(|| anyhow::bail!("offline"));
        assert_eq!(pick(offline, 5000)?, old);
        let none = newest(offline, "nightly", None, Duration::ZERO, &Cancel::default());
        assert_eq!(none.unwrap_err().to_string(), "offline");

        // A list that hangs: the wait ends, and the late answer is for whoever asks next.
        let (answer, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let slow = listing(move || {
            wait.guard().recv()?;
            Ok(vec![published(new)])
        });
        assert_eq!(pick(slow, 50)?, old);
        answer.send(())?;
        assert_eq!(pick(slow, 5000)?, new);

        // A list that came and no longer has the version: it was withdrawn, so it does not stand in.
        let withdrawn = listing(|| Ok(vec![published("v9.0.0")]));
        assert!(pick(withdrawn, 5000).is_err());

        // The page was closed, or its channel changed.
        let cancel = Cancel::default();
        cancel.request();
        assert!(
            newest(
                offline,
                "nightly",
                Some(old.into()),
                Duration::ZERO,
                &cancel
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_retry_is_of_the_version_that_failed() {
        use super::super::listing::tests::published;

        let (old, new) = ("nightly-1-0123abcd", "nightly-2-0123abcd");
        let list = |tags: &[&str]| Releases::new(tags.iter().map(|tag| published(tag)).collect());
        let retry = |failed, shown, recent: &Releases| {
            retried(failed, shown, "nightly", Some(recent)).as_deref() == Some(old)
        };
        assert!(retry(true, old, &list(&[old, new])));
        assert!(retried(true, old, "nightly", None).is_some());
        // (nothing failed; withdrawn since; no version was found; another channel's)
        assert!(!retry(false, old, &list(&[old, new])));
        assert!(!retry(true, old, &list(&[new])));
        assert!(!retry(true, "Nightly", &list(&[old, new])));
        assert!(retried(true, old, "stable", None).is_none());
    }

    /// The launcher holds a list of releases from before, and the Build page opens on Nightly: it asks for the list again,
    /// and without a connection (a proxy here, which refuses everything and notes what it was asked) keeps the nightly it
    /// knew. In a process of its own, whose environment names the proxy.
    #[test]
    fn the_build_page_looks_for_a_newer_nightly_than_the_one_listed_before() -> anyhow::Result<()> {
        use slint::platform::{
            EventLoopProxy, Platform, WindowAdapter,
            software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        };
        use std::{
            collections::VecDeque,
            io::{BufRead as _, BufReader, Write as _},
            rc::Rc,
            sync::Mutex,
            time::{Duration, Instant},
        };

        let Some(root) = std::env::var_os("LONGSHOT_TEST_NEWER_NIGHTLY") else {
            let scratch = tempfile::tempdir()?;
            let proxy = std::net::TcpListener::bind("127.0.0.1:0")?;
            let address = format!("http://{}", proxy.local_addr()?);
            let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
            let connect = asked.clone();
            thread::spawn(move || {
                for mut stream in proxy.incoming().flatten() {
                    let head: Vec<_> = BufReader::new(&stream)
                        .lines()
                        .map_while(|line| line.ok().filter(|line| !line.is_empty()))
                        .collect();
                    connect.guard().extend(head.into_iter().next());
                    let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n");
                }
            });
            let mut child = std::process::Command::new(std::env::current_exe()?);
            for name in [
                "NO_PROXY",
                "no_proxy",
                "ALL_PROXY",
                "all_proxy",
                "LONGSHOT_LAUNCHER_NO_MIRROR",
                "LONGSHOT_LAUNCHER_FAKE_OLD_CPU",
            ] {
                child.env_remove(name);
            }
            for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
                child.env(name, &address);
            }
            for name in ["HOME", "XDG_DATA_HOME", "APPDATA", "LOCALAPPDATA"] {
                child.env(name, scratch.path());
            }
            let status = child
                .args([
                    "--exact",
                    "game::preload::tests::the_build_page_looks_for_a_newer_nightly_than_the_one_listed_before",
                    "--nocapture",
                ])
                .env("LONGSHOT_TEST_NEWER_NIGHTLY", scratch.path())
                .env("LONGSHOT_TEST_V3_CPU", "1")
                .status()?;
            anyhow::ensure!(status.success(), "The Build page's own check failed.");
            let asked = asked.guard();
            anyhow::ensure!(
                asked
                    .iter()
                    .any(|line| line.starts_with("CONNECT releases.magicbean.dev:443 ")),
                "The Build page did not ask for the list of releases: {asked:?}"
            );
            return Ok(());
        };

        type Event = Box<dyn FnOnce() + Send>;
        static EVENTS: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());
        struct Events;
        impl EventLoopProxy for Events {
            fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
                Ok(())
            }
            fn invoke_from_event_loop(&self, event: Event) -> Result<(), slint::EventLoopError> {
                EVENTS.guard().push_back(event);
                Ok(())
            }
        }
        struct Display;
        impl Platform for Display {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
            fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
                Some(Box::new(Events))
            }
        }
        slint::platform::set_platform(Box::new(Display)).unwrap();

        let home = Path::new(&root).join("launcher");
        crate::players::initialize(&home)?;
        let listed = "nightly-1842-0123abcd";
        // (its builder is on this PC already: nothing but the list has to be asked for)
        let folder = releases::download_folder(&Context::load(&home)?, listed)?;
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(super::super::process::executable()), [])?;
        listing::LONGSHOT.came(&[listed]);
        listing::LONGSHOT.age(Duration::from_secs(3600));

        let ui = MainWindow::new()?;
        let game = ui.global::<Game>();
        let work = SharedWork::default();
        let (weak, root, shared) = (ui.as_weak(), home.clone(), work.clone());
        game.on_prepare_tools(move || start(&weak.unwrap(), &root, &shared));
        let open = || {
            let nightly = super::super::wizard::Install::Channel("Nightly".into());
            super::super::wizard::open(&ui, &home, &work, nightly)
        };
        assert!(listing::LONGSHOT.due());
        open()?;
        // (the check of this PC too: a process that ends while it is in the graphics driver crashes)
        let checking = game.get_requirements();
        let settle = || {
            let limit = Instant::now() + Duration::from_secs(60);
            while game.get_tools_busy()
                || game.get_checking()
                || game.get_requirements() == checking
            {
                anyhow::ensure!(Instant::now() < limit, "The Build page still waits.");
                let event = EVENTS.guard().pop_front();
                match event {
                    Some(event) => event(),
                    None => thread::sleep(Duration::from_millis(5)),
                }
            }
            Ok(())
        };
        settle()?;
        // Without a connection the version listed before is still the one to build.
        assert!(game.get_tools_ready(), "{}", game.get_tools_note());
        assert_eq!(game.get_tools_tag(), listed);

        // The list was asked for by that opening: it is as old as before, and only a request that has just failed keeps it
        // from being due. (what the proxy saw can't say so: the downloads below ask it too)
        assert!(!listing::LONGSHOT.due());

        // Its download fails and a newer nightly is listed: the retry is of the version shown, the page opened again
        // offers the newer one, whose own failed download (no connection) leaves it on the page.
        let newer = "nightly-1843-0123abcd";
        listing::LONGSHOT.came(&[listed, newer]);
        game.set_tools_failed(true);
        game.invoke_prepare_tools();
        settle()?;
        assert_eq!(game.get_tools_tag(), listed);
        game.set_tools_failed(true);
        open()?;
        settle()?;
        assert!(game.get_tools_failed());
        assert_eq!(game.get_tools_tag(), newer);

        // An earlier release withdrawn since: the list that no longer has it changes the choice, and what is downloaded.
        game.set_track("Earlier release".into());
        game.set_release_choice("nightly-1800-0123abcd".into());
        listing::LONGSHOT.came(&[listed]);
        super::super::check_updates(&ui, &home, &work, false);
        settle()?;
        assert_eq!(game.get_release_choice(), listed);
        assert!(game.get_tools_ready(), "{}", game.get_tools_note());
        assert_eq!(game.get_tools_tag(), listed);
        Ok(())
    }
}
