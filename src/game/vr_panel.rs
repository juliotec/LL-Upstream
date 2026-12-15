//! Start in VR's panel: opened by the play menu's entry (Home's, or a version's once it is selected), it shows two
//! rows, the VR runtime and the headset, looks again every 2 seconds, and starts the play in the headset once both are
//! ready. Cancel closes it and stops looking. It is for what the play starts: the playing profile (a mod pack's, when
//! one is chosen) and that profile's version, whose own loader it may look in (Windows).
//!
//! The runtime row is the active runtime's manifest ([`super::openxr::active_runtime`]) once an OpenXR loader reaches
//! it; the headset row is [`super::xr_probe::probe`]. A probe runs on a thread of its own, one at a time and at most one
//! a look (every [`EVERY`]): it opens the loader there too, so the window never waits on a library's load. Its answer
//! counts for the opening and the runtime it was asked for alone (the manifest the active runtime's path leads to, as
//! it was then). Nothing of the runtime is held: each probe destroys
//! its instance before it answers, so none of the panel's is open when the game starts. (A probe the runtime keeps
//! waiting, as WiVRn does with no headset, goes on after Cancel until the runtime answers, then destroys its instance as
//! any other.) The play starts for the version and the profile the panel was opened for, or not at all.
use super::xr_probe::{self, Headset};
use crate::{Game, MainWindow, Packs};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often the panel looks again.
const EVERY: Duration = Duration::from_secs(2);
/// How long "Starting" shows before the play starts and the panel closes.
const STARTING: Duration = Duration::from_millis(600);

/// A probe's answer: for which opening of the panel and which runtime it was asked.
#[derive(Clone)]
struct Answer {
    opening: u64,
    runtime: Runtime,
    headset: Headset,
}

/// Which runtime: the manifest the active runtime's path leads to, and that file's size and time. A runtime chosen by
/// pointing the same path (often a link, as `active_runtime.json` is) at another manifest, or one whose manifest
/// changed, is another runtime.
#[derive(Clone, Debug, PartialEq)]
struct Runtime {
    manifest: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

impl Runtime {
    fn of(path: &std::path::Path) -> Option<Self> {
        let manifest = std::fs::canonicalize(path).ok()?;
        let meta = std::fs::metadata(&manifest).ok()?;
        Some(Self {
            manifest,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// What the play is for: its version's folder and its profile, resolved as the play resolves them (the playing profile,
/// a mod pack's when one is chosen, and that profile's version), as the panel was opened.
type Target = (PathBuf, PathBuf);

#[derive(Default)]
struct State {
    open: bool,
    /// Counts the panel's openings: a "Starting" or an answer of an earlier one does nothing.
    opening: u64,
    /// The last probe's answer.
    answer: Option<Answer>,
    /// A probe is running (one at a time: a runtime may keep it waiting until a headset connects).
    probing: Arc<AtomicBool>,
    timer: Timer,
    home: PathBuf,
    target: Option<Target>,
}

thread_local! {
    // (the window's thread only: the timer, the callbacks and the probe's answer all run there)
    static PANEL: RefCell<State> = RefCell::default();
}

/// The panel's rows from what was found.
#[derive(Debug, PartialEq)]
pub(super) struct Rows {
    /// The runtime row: the active runtime's name, empty while there is none (Waiting).
    pub runtime: String,
    /// The headset row: connected, so the play starts.
    pub ready: bool,
    /// The headset row: no OpenXR loader opens, so no runtime can be asked ("No loader" in place of Waiting).
    pub no_loader: bool,
}

/// The rows: `runtime`, the active runtime's name (`None`: no manifest); `headset`, the probe's answer for it (`None`:
/// none yet). The runtime is ticked once a loader reached it (any answer but No loader).
pub(super) fn rows(runtime: Option<String>, headset: Option<Headset>) -> Rows {
    let active = runtime.is_some();
    let no_loader = active && headset == Some(Headset::NoLoader);
    let reached = active && headset.is_some() && !no_loader;
    Rows {
        runtime: runtime.filter(|_| reached).unwrap_or_default(),
        ready: reached && headset == Some(Headset::Connected),
        no_loader,
    }
}

/// The loader's other places (Windows: the version to play's own folders), looked for on the probe's thread.
fn loader_paths(version: Option<&std::path::Path>) -> Vec<PathBuf> {
    match version {
        Some(version) if cfg!(windows) && !xr_probe::loader_open() => {
            xr_probe::windows_loader_paths(version)
        }
        _ => Vec::new(),
    }
}

/// What a play started now would be for ([`Target`]): the same profile and version the play takes
/// (`mod_review`'s `Request::selected`).
fn target_now(home: &std::path::Path) -> Option<Target> {
    let profile = crate::modpacks::playing(home).ok()?;
    let version = super::versions::for_profile(home, &profile).ok()?.folder;
    Some((version, profile))
}

pub(super) fn bind(ui: &MainWindow, home: PathBuf) {
    PANEL.with_borrow_mut(|s| s.home = home);
    let game = ui.global::<Game>();
    let weak = ui.as_weak();
    game.on_close_vr_panel(move || {
        if let Some(ui) = weak.upgrade() {
            close(&ui);
        }
    });
}

/// The panel opened for the selected version, unless it is open already.
pub(super) fn open(ui: &MainWindow) {
    let game = ui.global::<Game>();
    if game.get_vr_panel_open() {
        return;
    }
    game.set_vr_runtime_name("".into());
    game.set_vr_headset_ready(false);
    game.set_vr_no_loader(false);
    game.set_vr_starting(false);
    game.set_vr_panel_open(true);
    PANEL.with_borrow_mut(|s| {
        s.open = true;
        s.opening += 1;
        s.answer = None;
        s.target = target_now(&s.home);
    });
    watch(ui);
    look(ui, true);
}

/// The look every [`EVERY`].
fn watch(ui: &MainWindow) {
    let weak = ui.as_weak();
    PANEL.with_borrow(|s| {
        s.timer.start(TimerMode::Repeated, EVERY, move || {
            if let Some(ui) = weak.upgrade() {
                look(&ui, true);
            }
        });
    });
}

/// Whether a play may start now: what the menu's entry itself asks (no other work, no game, no pack being prepared), asked
/// again since the panel may stay open a while.
fn free(ui: &MainWindow) -> bool {
    let game = ui.global::<Game>();
    !game.get_busy() && !game.get_playing() && !ui.global::<Packs>().get_preparing()
}

fn close(ui: &MainWindow) {
    PANEL.with_borrow_mut(|s| {
        s.open = false;
        s.timer.stop();
    });
    let game = ui.global::<Game>();
    game.set_vr_panel_open(false);
    game.set_vr_starting(false);
    // (focus back where the panel was opened from: the menu's button)
    let shell = ui.global::<crate::Shell>();
    shell.set_restore_focus(shell.get_restore_focus() + 1);
}

/// One look: the rows from the runtime now and the probe's answer for it, the play once both are ready, and with
/// `may_probe` (the timer's look, and the first), a probe started when none runs. A probe's answer is shown at once,
/// without another probe: the next is the timer's.
fn look(ui: &MainWindow, may_probe: bool) {
    let game = ui.global::<Game>();
    let Some((opening, answer, probing, target)) = PANEL.with_borrow(|s| {
        (s.open && !game.get_vr_starting()).then(|| {
            (
                s.opening,
                s.answer.clone(),
                s.probing.clone(),
                s.target.clone(),
            )
        })
    }) else {
        return;
    };
    let manifest = super::openxr::active_runtime();
    let runtime = manifest.as_deref().and_then(Runtime::of);
    // (an answer counts for the runtime it was asked for: another one chosen since is asked anew)
    let headset = answer
        .filter(|a| a.opening == opening && Some(&a.runtime) == runtime.as_ref())
        .map(|a| a.headset);
    let found = rows(manifest.as_deref().map(xr_probe::runtime_name), headset);
    game.set_vr_runtime_name(found.runtime.into());
    game.set_vr_headset_ready(found.ready);
    game.set_vr_no_loader(found.no_loader);
    if found.ready && free(ui) {
        start(ui);
        return;
    }
    let Some(runtime) = runtime else {
        return;
    };
    if may_probe && !probing.swap(true, Ordering::AcqRel) {
        let weak = ui.as_weak();
        let version = target.map(|(version, _)| version);
        std::thread::spawn(move || {
            // (the loader looked for and opened here, off the window's thread)
            let extra = loader_paths(version.as_deref());
            let headset = xr_probe::probe(&extra);
            probing.store(false, Ordering::Release);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                // (an answer for an earlier opening, or after Cancel, is dropped)
                let current = PANEL.with_borrow_mut(|s| {
                    let current = s.open && s.opening == opening;
                    if current {
                        s.answer = Some(Answer {
                            opening,
                            runtime,
                            headset,
                        });
                    }
                    current
                });
                if current {
                    look(&ui, false);
                }
            });
        });
    }
}

/// Both rows ready: "Starting", then the selected version's play in the headset, and the panel closed.
fn start(ui: &MainWindow) {
    let game = ui.global::<Game>();
    game.set_vr_starting(true);
    let opening = PANEL.with_borrow(|s| {
        s.timer.stop();
        s.opening
    });
    let weak = ui.as_weak();
    Timer::single_shot(STARTING, move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some((home, target)) = PANEL.with_borrow(|s| {
            (s.open && s.opening == opening).then(|| (s.home.clone(), s.target.clone()))
        }) else {
            return;
        };
        // (the version and the profile the panel was opened for, still the selected ones: else no play)
        if target.is_none() || target != target_now(&home) {
            close(&ui);
            let game = ui.global::<Game>();
            game.set_status(
                crate::i18n::now(
                    "The selected version or profile changed while Start in VR waited. Choose Start in VR again.",
                )
                .into(),
            );
            game.set_status_error(false);
            return;
        }
        if !free(&ui) {
            // (other work began meanwhile: the panel waits for it, as a click would)
            ui.global::<Game>().set_vr_starting(false);
            watch(&ui);
            return;
        }
        close(&ui);
        ui.global::<Game>().invoke_play_in_headset();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The LongshotVR setting alone shows Start in VR: at the top of Home's play menu and of a version's, and nowhere
    /// else (Home itself is the same either way). Drawn with the software renderer, the setting off and then on.
    #[test]
    fn the_longshotvr_setting_alone_shows_start_in_vr() -> anyhow::Result<()> {
        use crate::{Page, Popup, Shell, VersionRow};
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{Platform, WindowAdapter};
        use std::rc::Rc;
        struct Display(Rc<MinimalSoftwareWindow>);
        impl Platform for Display {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Display(window.clone()))).unwrap();
        let ui = MainWindow::new()?;
        let (w, h) = (1280usize, 800usize);
        window.set_size(slint::PhysicalSize::new(w as u32, h as u32));
        ui.show()?;
        let draw = || {
            let mut pixels =
                vec![slint::platform::software_renderer::Rgb565Pixel::default(); w * h];
            window.request_redraw();
            window.draw_if_needed(|r| {
                r.render(&mut pixels, w);
            });
            pixels.iter().map(|p| p.0).collect::<Vec<u16>>()
        };
        // (inside the menu's box, below and to the left of its anchor (1000, 100): at least 210 px wide, an entry 44 px
        // tall, so its entries cover x 792..998 from y 106 down)
        let menu = |pixels: &[u16], bottom: usize| -> Vec<u16> {
            (106..bottom)
                .flat_map(|y| pixels[y * w + 792..y * w + 998].to_vec())
                .collect()
        };
        let game = ui.global::<Game>();
        let row = VersionRow {
            id: "nightly".into(),
            tag: "nightly-1508-a7215e58".into(),
            title: "Nightly".into(),
            track: "Nightly".into(),
            vr: true,
            ..Default::default()
        };
        game.set_version_rows(Rc::new(slint::VecModel::from(vec![row])).into());
        game.set_selected(0);
        game.set_current_tag("nightly-1508-a7215e58".into());
        game.set_playable(true);
        let shell = ui.global::<Shell>();
        let open_menu = |kind: &str| {
            shell.set_row_kind(kind.into());
            shell.set_row_key("nightly".into());
            shell.set_anchor_x(1000.0);
            shell.set_anchor_y(100.0);
            shell.set_popup(Popup::Row);
        };
        let both = |set: &dyn Fn()| {
            game.set_longshot_vr(false);
            set();
            let off = draw();
            game.set_longshot_vr(true);
            set();
            let on = draw();
            shell.set_popup(Popup::Closed);
            (off, on)
        };
        let (off, on) = both(&|| ui.set_page(Page::Home));
        assert_eq!(off, on, "Home itself: no Start in VR button either way");
        let (off, on) = both(&|| {
            ui.set_page(Page::Home);
            open_menu("play");
        });
        assert_ne!(
            menu(&off, 300),
            menu(&on, 300),
            "Home's play menu: Start in VR with the setting on"
        );
        game.set_inspected_index(0);
        let (off, on) = both(&|| {
            ui.set_page(Page::Versions);
            open_menu("version");
        });
        assert_ne!(
            menu(&off, 300),
            menu(&on, 300),
            "a version's menu: Start in VR with the setting on"
        );
        Ok(())
    }

    #[test]
    fn the_play_starts_once_both_rows_are_ready() {
        let named = || Some("WiVRn".to_owned());
        let row = |runtime: &str, ready: bool, no_loader: bool| Rows {
            runtime: runtime.to_owned(),
            ready,
            no_loader,
        };
        assert_eq!(rows(None, None), row("", false, false), "nothing ready");
        assert_eq!(
            rows(None, Some(Headset::Connected)),
            row("", false, false),
            "no runtime: no headset"
        );
        assert_eq!(
            rows(named(), None),
            row("", false, false),
            "a runtime chosen, not reached yet: Waiting"
        );
        assert_eq!(
            rows(named(), Some(Headset::Waiting)),
            row("WiVRn", false, false),
            "reached, no headset yet"
        );
        assert_eq!(
            rows(named(), Some(Headset::Connected)),
            row("WiVRn", true, false),
            "both: it starts"
        );
        // (no loader: the headset row says so, and the runtime row stays Waiting, never ticked)
        assert_eq!(rows(named(), Some(Headset::NoLoader)), row("", false, true));
    }

    /// An answer counts for the runtime it was asked for: the active runtime's path (a link, as `active_runtime.json`
    /// often is) pointed at another runtime's manifest is another runtime, and so is a manifest changed in place.
    #[cfg(unix)]
    #[test]
    fn a_runtime_switched_through_the_same_link_is_asked_anew() {
        let dir = tempfile::tempdir().unwrap();
        let (wivrn, steamvr) = (
            dir.path().join("wivrn.json"),
            dir.path().join("steamvr.json"),
        );
        std::fs::write(&wivrn, r#"{"runtime":{"name":"WiVRn"}}"#).unwrap();
        std::fs::write(&steamvr, r#"{"runtime":{"name":"SteamVR"}}"#).unwrap();
        let active = dir.path().join("active_runtime.json");
        let point = |to: &std::path::Path| {
            let _ = std::fs::remove_file(&active);
            std::os::unix::fs::symlink(to, &active).unwrap();
            Runtime::of(&active).unwrap()
        };
        let first = point(&wivrn);
        assert_eq!(point(&wivrn), first, "the same runtime");
        assert_ne!(point(&steamvr), first, "relinked to another runtime");
        assert_eq!(point(&wivrn), first, "back to the first");
        std::fs::write(&wivrn, r#"{"runtime":{"name":"WiVRn","library_path":"x"}}"#).unwrap();
        assert_ne!(Runtime::of(&active).unwrap(), first, "its manifest changed");
        std::fs::remove_file(&wivrn).unwrap();
        assert_eq!(
            Runtime::of(&active),
            None,
            "a link to nothing is no runtime"
        );
    }

    /// The panel is for what the play would start: the playing profile (a mod pack's, when one is chosen) and that
    /// profile's version, not the player's own selection.
    #[test]
    fn the_panel_is_for_the_version_and_profile_the_play_takes() -> anyhow::Result<()> {
        // (isolated, as the play's other checks: the version scan looks at the desktop's Steam and data folders)
        let Some(root) = std::env::var_os("LONGSHOT_TEST_VR_TARGET") else {
            let scratch = tempfile::tempdir()?;
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "game::vr_panel::tests::the_panel_is_for_the_version_and_profile_the_play_takes",
                    "--nocapture",
                ])
                .env("LONGSHOT_TEST_VR_TARGET", scratch.path())
                .env("HOME", scratch.path())
                .env("XDG_DATA_HOME", scratch.path())
                .env("APPDATA", scratch.path())
                .env("LOCALAPPDATA", scratch.path())
                .status()?;
            anyhow::ensure!(status.success(), "The isolated panel target check failed.");
            return Ok(());
        };
        let home = std::path::Path::new(&root);
        let (tag, pack_tag) = ("nightly-15-abcdef12", "nightly-16-abcdef13");
        crate::game::fake_listed_version(&home.join("versions").join(tag), tag)?;
        crate::game::fake_listed_version(&home.join("versions").join(pack_tag), pack_tag)?;
        let profile = home.join("profiles/default");
        std::fs::create_dir_all(&profile)?;
        crate::home::write_json(
            &profile.join("profile.json"),
            &serde_json::json!({"v":1,"name":"Player","version":tag}),
        )?;
        crate::home::write_json(
            &home.join("settings.json"),
            &serde_json::json!({"format":2,"currentProfile":"default","checkUpdates":false}),
        )?;
        let target = || {
            target_now(home).map(|(version, profile)| {
                (
                    version.file_name().unwrap().to_string_lossy().into_owned(),
                    profile,
                )
            })
        };
        assert_eq!(
            target(),
            Some((tag.to_owned(), crate::modpacks::playing(home)?))
        );
        let pack = profile.join("modpacks/local.demo");
        std::fs::create_dir_all(&pack)?;
        crate::home::write_json(&pack.join("profile.json"), &serde_json::json!({"v":1}))?;
        crate::home::write_json(
            &pack.join("modpack.json"),
            &serde_json::json!({"v":1,"version":pack_tag}),
        )?;
        crate::modpacks::select(home, &profile, "local.demo")?;
        let playing = crate::modpacks::playing(home)?;
        assert!(
            playing.ends_with("modpacks/local.demo"),
            "{}",
            playing.display()
        );
        assert_eq!(
            target(),
            Some((pack_tag.to_owned(), playing)),
            "the pack's version, which the play starts"
        );
        assert_eq!(
            super::super::versions::selected(home, None)?.tag,
            tag,
            "(the player's own selection is the profile's version)"
        );
        Ok(())
    }
}
