//! (Windows) MFG Unlocker ([`crate::mfg`]) runs DLSS Frame Generation on RTX 20 and 30 GPUs only through NVIDIA
//! Streamline, and Play places it only for a version that takes Streamline. So while the player's copy is added and the
//! version they play does not take Streamline, the launcher opens Streamline's own dialog for that version, the one its
//! DLSS card opens, with the same licence and the same accept: after each Add in Settings, once at a start ([`ASKED`]),
//! and from Settings' Turn on Streamline. Where DLSS is off for that version, DLSS's dialog opens first, and accepting it
//! leads on to Streamline's, as it does from the card. Close leaves everything as it was.
use super::{channel::Channel, licenses, versions};
use crate::{Game, MainWindow, home};
use anyhow::Result;
use serde_json::json;
use slint::ComponentHandle;
use std::path::Path;

/// The launcher's settings key: the dialog opened by itself once, so no later start opens it again. Remove in Settings
/// takes it away
pub(crate) const ASKED: &str = "mfgStreamlineAsked";

/// What the version the player plays does with Streamline
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Selected {
    /// No version is installed
    Nothing,
    /// It takes Streamline: Play places MFG Unlocker
    Takes,
    /// Offered but not taken (DLSS off, Streamline off, or its licence not accepted): the version's tag
    Off(String),
    /// Not offered for its channel (Stable) or on this platform
    NotOffered,
    /// Offered for its channel, but its builder is known not to place Streamline (an older one): Play places nothing,
    /// and Streamline's dialog can't turn it on until the version is updated. The version's tag
    TooOld(String),
}

/// What opens the dialog by itself
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// An Add in Settings: each time, as the player just acted
    Added,
    /// The launcher's start: once ([`ASKED`])
    Start,
}

/// Whether the dialog opens by itself: a copy added, a GPU MFG Unlocker is for, a version that offers Streamline and does
/// not take it; at a start only when it never opened by itself before
pub(crate) fn opens(why: Why, added: bool, gpu: bool, selected: &Selected, asked: bool) -> bool {
    added && gpu && matches!(selected, Selected::Off(_)) && (why == Why::Added || !asked)
}

/// The version the player plays (the profile's or its mod pack's), as Play finds it, and what it does with Streamline.
/// Its builder is not asked: only what this launcher already knows of it counts ([`super::builder_cli::known_can_at`])
pub(crate) fn selected(home: &Path) -> Result<Selected> {
    selected_on(home, cfg!(windows), |folder| {
        super::builder_cli::known_can_at(
            home,
            &folder.join(super::process::executable()),
            "streamline",
        )
    })
}

/// builder_can: whether the builder in a version's folder places Streamline, none when not known
fn selected_on(
    home: &Path,
    windows: bool,
    builder_can: impl Fn(&Path) -> Option<bool>,
) -> Result<Selected> {
    let Some(version) = versions::find_for_profile(home, &crate::modpacks::playing(home)?)? else {
        return Ok(Selected::Nothing);
    };
    if !licenses::streamline_offered(windows, Channel::from_prefix(&version.tag)) {
        return Ok(Selected::NotOffered);
    }
    if builder_can(&version.folder) == Some(false) {
        return Ok(Selected::TooOld(version.tag));
    }
    Ok(
        if version.takes_streamline(&home::settings(home)?, windows)? {
            Selected::Takes
        } else {
            Selected::Off(version.tag)
        },
    )
}

/// Settings' line of the MFG Unlocker block and whether its Turn on Streamline shows: a copy added that Play would place
/// on this PC's GPU, but the version played does not take Streamline; none otherwise
pub(crate) fn line(
    added: bool,
    gpu: bool,
    selected: &Selected,
) -> Option<(&'static str, String, bool)> {
    if !added || !gpu {
        return None;
    }
    match selected {
        Selected::Off(tag) => Some((
            crate::i18n::key(
                "Not used yet: Frame Generation through NVIDIA Streamline is off for the version you play ({0}).",
            ),
            tag.clone(),
            true,
        )),
        Selected::NotOffered => Some((
            crate::i18n::key(
                "Not used: Stable versions do not offer Frame Generation through NVIDIA Streamline. Choose a Nightly version to use MFG Unlocker.",
            ),
            String::new(),
            false,
        )),
        Selected::TooOld(tag) => Some((
            crate::i18n::key(
                "Not used yet: the version you play ({0}) is too old to add NVIDIA Streamline. Update it to use MFG Unlocker.",
            ),
            tag.clone(),
            false,
        )),
        Selected::Takes | Selected::Nothing => None,
    }
}

/// Streamline's dialog opened for the version the player plays, on Versions with that version shown (DLSS's dialog first
/// where DLSS is off for it). Nothing opens while the launcher is busy, another dialog is open, or the version takes
/// Streamline already. Whether it opened
pub(crate) fn open(window: &MainWindow, home: &Path) -> Result<bool> {
    let Some(version) = versions::find_for_profile(home, &crate::modpacks::playing(home)?)? else {
        return Ok(false);
    };
    let g = window.global::<Game>();
    if crate::busy(window)
        || window.get_modal_open()
        || g.get_busy()
        || g.get_playing()
        || !matches!(selected(home)?, Selected::Off(_))
    {
        return Ok(false);
    }
    g.set_inspected_version(version.id.clone().into());
    window.invoke_navigate(crate::Page::Versions);
    if window.get_page() != crate::Page::Versions
        || g.get_inspected_version().as_str() != version.id
    {
        return Ok(false);
    }
    let key = if version.modules()?.contains(&"dlss") {
        "streamline"
    } else {
        "dlss"
    };
    g.invoke_ask_license(key.into());
    Ok(g.get_license().as_str() == key)
}

/// After an Add that worked, on the window's thread: the dialog opened when [`opens`] says so (computed off it, as it
/// reads the GPUs), and remembered as asked
pub(crate) fn after_add(window: &MainWindow, opens: bool) {
    if opens {
        open_once(window);
    }
}

/// At the launcher's start: once ([`ASKED`]), when the copy is added and the version played does not take Streamline,
/// over the home page with nothing else open (else a later start asks)
pub(crate) fn at_start(window: &MainWindow, home: &Path) {
    let Some(folder) = crate::mfg::folder() else {
        return;
    };
    let (weak, home) = (window.as_weak(), home.to_owned());
    std::thread::spawn(move || {
        let added = crate::mfg::added(&folder).is_some();
        // (settings that can't be read: taken as asked, so nothing opens)
        let asked = home::settings(&home).map_or(true, |settings| settings[ASKED] == true);
        if !added || asked {
            return;
        }
        let selected = selected(&home).unwrap_or(Selected::Nothing);
        let gpu = crate::mfg::for_gpus(&crate::dlss5::gpus());
        if !opens(Why::Start, added, gpu, &selected, asked) {
            return;
        }
        let _ = weak.upgrade_in_event_loop(move |window| {
            let g = window.global::<Game>();
            if window.get_page() != crate::Page::Home
                || g.get_first_run()
                || g.get_cpu_notice()
                || window.global::<crate::Updates>().get_show_notes()
                || window.global::<crate::Shell>().get_popup() != crate::Popup::Closed
            {
                return;
            }
            open_once(&window);
        });
    });
}

/// The dialog opened by itself, and that remembered so no start opens it again
fn open_once(window: &MainWindow) {
    let Ok(home) = home::resolve() else {
        return;
    };
    match open(window, &home) {
        Ok(true) => {
            if let Err(error) = home::patch_settings(&home, &json!({ASKED: true})) {
                eprintln!(
                    "MFG Unlocker: could not remember that Streamline's dialog opened: {error:#}"
                );
            }
        }
        Ok(false) => {}
        Err(error) => eprintln!("MFG Unlocker: Streamline's dialog could not open: {error:#}"),
    }
}

/// Remove in Settings: a later Add's start asks again
pub(crate) fn forget(home: &Path) -> Result<()> {
    home::patch_settings(home, &json!({ASKED: null}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_opens_by_itself_only_when_every_condition_holds() {
        let off = Selected::Off("nightly-32-12345678".into());
        let all = [
            Selected::Nothing,
            Selected::Takes,
            off.clone(),
            Selected::NotOffered,
            Selected::TooOld("nightly-32-12345678".into()),
        ];
        let mut opened = Vec::new();
        for why in [Why::Added, Why::Start] {
            for added in [false, true] {
                for gpu in [false, true] {
                    for selected in &all {
                        for asked in [false, true] {
                            if opens(why, added, gpu, selected, asked) {
                                opened.push((why, added, gpu, selected.clone(), asked));
                            }
                        }
                    }
                }
            }
        }
        // An Add asks each time; a start only once.
        assert_eq!(
            opened,
            [
                (Why::Added, true, true, off.clone(), false),
                (Why::Added, true, true, off.clone(), true),
                (Why::Start, true, true, off, false),
            ]
        );
    }

    #[test]
    fn settings_says_why_the_copy_is_not_used() {
        let off = Selected::Off("nightly-32-12345678".into());
        let (_, tag, button) = line(true, true, &off).unwrap();
        assert_eq!((tag.as_str(), button), ("nightly-32-12345678", true));
        let (_, tag, button) = line(true, true, &Selected::NotOffered).unwrap();
        assert_eq!((tag.as_str(), button), ("", false));
        // A builder too old for Streamline: its dialog could not turn it on, so no button.
        let old = Selected::TooOld("nightly-32-12345678".into());
        let (_, tag, button) = line(true, true, &old).unwrap();
        assert_eq!((tag.as_str(), button), ("nightly-32-12345678", false));
        for selected in [Selected::Takes, Selected::Nothing] {
            assert!(line(true, true, &selected).is_none());
        }
        // Nothing added, or a GPU Play doesn't place it for: nothing to say.
        for selected in [off, Selected::NotOffered] {
            assert!(line(false, true, &selected).is_none());
            assert!(line(true, false, &selected).is_none());
        }
    }

    #[test]
    fn the_version_played_offers_and_takes_streamline_as_play_reads_it() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let home = scratch.path();
        let profile = home.join("profiles/default");
        std::fs::create_dir_all(&profile)?;
        home::write_json(
            &home.join("settings.json"),
            &json!({"format":2,"currentProfile":"default"}),
        )?;
        let nightly = "nightly-32-12345678";
        let plays = |tag: &str| {
            home::write_json(
                &profile.join("profile.json"),
                &json!({"v":1,"name":"Player","version":tag}),
            )
        };
        // (its builder not known: as Play would find out)
        let unknown = |_: &Path| None;
        plays(nightly)?;
        assert_eq!(
            selected_on(home, true, unknown)?,
            Selected::Nothing,
            "no version yet"
        );
        let folder = home.join("versions").join(nightly);
        crate::game::fake_listed_version(&folder, nightly)?;
        let stable = "v3.2.0";
        crate::game::fake_listed_version(&home.join("versions").join(stable), stable)?;
        let off = Selected::Off(nightly.into());
        assert_eq!(selected_on(home, true, unknown)?, off, "DLSS off");
        // Not on Linux, where Streamline has no runtime, and not on the Stable channel.
        assert_eq!(selected_on(home, false, unknown)?, Selected::NotOffered);
        versions::set_modules(home, &folder, &["dlss"])?;
        assert_eq!(
            selected_on(home, true, unknown)?,
            off,
            "Streamline not checked"
        );
        versions::modules::set_streamline_on(home, &folder, true, true)?;
        assert_eq!(
            selected_on(home, true, unknown)?,
            off,
            "its licence not accepted"
        );
        home::patch_settings(home, &json!({"streamlineLicense": true}))?;
        assert_eq!(selected_on(home, true, unknown)?, Selected::Takes);
        // Its builder known to place Streamline: as before; known not to: too old, whatever its record says.
        assert_eq!(selected_on(home, true, |_| Some(true))?, Selected::Takes);
        let asked = std::cell::RefCell::new(None);
        let unable = |builder: &Path| {
            *asked.borrow_mut() = Some(builder.to_owned());
            Some(false)
        };
        assert_eq!(
            selected_on(home, true, unable)?,
            Selected::TooOld(nightly.into())
        );
        assert_eq!(asked.take().as_deref(), Some(folder.as_path()));
        plays(stable)?;
        assert_eq!(selected_on(home, true, unknown)?, Selected::NotOffered);
        // (Stable: not offered, whatever its builder)
        assert_eq!(
            selected_on(home, true, |_| Some(false))?,
            Selected::NotOffered
        );
        Ok(())
    }

    #[test]
    fn remove_forgets_that_the_dialog_opened() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let home = scratch.path();
        home::write_json(&home.join("settings.json"), &json!({"format":2}))?;
        home::patch_settings(home, &json!({ASKED: true}))?;
        assert_eq!(home::settings(home)?[ASKED], true);
        forget(home)?;
        assert!(home::settings(home)?.get(ASKED).is_none());
        Ok(())
    }
}
