//! Feed mapped gamepads through the same focus and activation path as the keyboard.
#[cfg(any(windows, test))]
mod switch_pad;
#[cfg(any(windows, test))]
mod switch_report;
#[cfg(target_os = "linux")]
pub(crate) mod udev;

use crate::{Game, MainWindow, Page, Popup, Shell, Updates};
use gilrs::{Axis, Button, GilrsBuilder};
use slint::{
    ComponentHandle, Timer, TimerMode,
    platform::{Key, WindowEvent, WindowEventDispatchResult},
    winit_030::WinitWindowAccessor,
};
use std::time::{Duration, Instant};

pub fn tv_mode() -> bool {
    if let Ok(force) = std::env::var("LONGSHOT_LAUNCHER_TV")
        && !force.is_empty()
    {
        return force != "0";
    }
    ["SteamGamepadUI", "SteamTenfoot"]
        .iter()
        .any(|key| std::env::var(key).as_deref() == Ok("1"))
        || std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|desktop| desktop.eq_ignore_ascii_case("gamescope"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Press {
    Accept,
    Back,
    Previous,
    Next,
    Left,
    Right,
    Up,
    Down,
    ScrollUp,
    ScrollDown,
    Version,
    Save,
}

fn key(ui: &MainWindow, key: Key) -> bool {
    let text: slint::SharedString = key.into();
    let result = ui
        .window()
        .dispatch_event_with_result(WindowEvent::KeyPressed { text: text.clone() });
    let _ = ui
        .window()
        .dispatch_event_with_result(WindowEvent::KeyReleased { text });
    matches!(result, Ok(WindowEventDispatchResult::Accepted))
}

/// The launcher's navigation, in the order it has always taken it: buttons first, then sticks.
const BUTTON_INPUTS: [(Button, Press); 10] = [
    (Button::South, Press::Accept),
    (Button::East, Press::Back),
    (Button::West, Press::Version),
    (Button::North, Press::Save),
    (Button::LeftTrigger, Press::Previous),
    (Button::RightTrigger, Press::Next),
    (Button::DPadUp, Press::Up),
    (Button::DPadDown, Press::Down),
    (Button::DPadLeft, Press::Left),
    (Button::DPadRight, Press::Right),
];
const AXIS_INPUTS: [(Axis, Press, Press); 3] = [
    (Axis::LeftStickY, Press::Up, Press::Down),
    (Axis::LeftStickX, Press::Right, Press::Left),
    (Axis::RightStickY, Press::ScrollUp, Press::ScrollDown),
];
/// How far a stick has to be pushed before the launcher moves on it.
const THRESHOLD: f32 = 0.6;

fn press_from(
    mut pressed: impl FnMut(Button) -> bool,
    mut axis: impl FnMut(Axis) -> f32,
) -> Option<Press> {
    if let Some((_, press)) = BUTTON_INPUTS
        .into_iter()
        .find(|(button, _)| pressed(*button))
    {
        return Some(press);
    }
    for (input, positive, negative) in AXIS_INPUTS {
        let value = axis(input);
        if value > THRESHOLD {
            return Some(positive);
        }
        if value < -THRESHOLD {
            return Some(negative);
        }
    }
    None
}

#[cfg(any(windows, test))]
fn windows_library_input(
    power: gilrs::PowerInfo,
    vendor: Option<u16>,
    product: Option<u16>,
    read: impl FnOnce() -> Option<Press>,
) -> Option<Press> {
    // Windows' projection of a wired Switch report is not a usable fallback. Leave that
    // collection out even before the first native sample and during reconnects. A wireless
    // same-identity pad keeps the ordinary path.
    let (native_vendor, native_product) = switch_report::NINTENDO;
    if power == gilrs::PowerInfo::Wired
        && vendor == Some(native_vendor)
        && product == Some(native_product)
    {
        None
    } else {
        read()
    }
}

#[cfg(windows)]
fn from_library(pads: &gilrs::Gilrs) -> Option<Press> {
    pads.gamepads().find_map(|(_, pad)| {
        let read = || press_from(|button| pad.is_pressed(button), |axis| pad.value(axis));
        windows_library_input(pad.power_info(), pad.vendor_id(), pad.product_id(), read)
    })
}

#[cfg(not(windows))]
fn from_library(pads: &gilrs::Gilrs) -> Option<Press> {
    pads.gamepads()
        .find_map(|(_, pad)| press_from(|button| pad.is_pressed(button), |axis| pad.value(axis)))
}

pub fn listen(ui: &MainWindow) -> Option<Timer> {
    // A Switch-mode Nintendo Pro Controller is read from its own reports on Windows, because what
    // Windows calls its gamepad for that pad is not one: the launcher was pressing keys at itself
    // (issue 326). This starts first, so a controller still works if the gamepad library cannot
    // start at all. Everywhere else the gamepad library already reads it correctly.
    #[cfg(windows)]
    let switch = switch_pad::Pads::start();
    // The launcher only reads buttons and sticks. gilrs' force-feedback server would send a
    // zero-strength rumble effect every 50 ms, which can jam a wired Switch Pro Controller
    // (hid-nintendo) on Linux until it is replugged.
    let mut pads = GilrsBuilder::new().with_force_feedback(false).build().ok();
    if pads.is_none() {
        crate::diagnostics::event("Gamepad library could not start");
    }
    let timer = Timer::default();
    let weak = ui.as_weak();
    let mut held = None;
    let mut repeat = Instant::now();
    let mut last_input = None;
    timer.start(TimerMode::Repeated, Duration::from_millis(25), move || {
        if let Some(library) = pads.as_mut() {
            while library.next_event().is_some() {}
        }
        let Some(ui) = weak.upgrade() else { return };
        let now = Instant::now();
        #[cfg(windows)]
        let native = switch.reading();
        #[cfg(windows)]
        let input = native
            .press
            .or_else(|| pads.as_ref().and_then(from_library));
        #[cfg(not(windows))]
        let input = pads.as_ref().and_then(from_library);
        if !ui
            .window()
            .with_winit_window(|w| w.has_focus())
            .unwrap_or(false)
            || ui.global::<Game>().get_playing()
        {
            held = input;
            last_input = None;
            if ui.get_controller_active() {
                ui.set_controller_active(false);
            }
            return;
        }
        if ui.get_controller_active()
            && input.is_none()
            && last_input.is_none_or(|when| now.duration_since(when) >= HINT_TIMEOUT)
        {
            ui.set_controller_active(false);
        }
        if input.is_some() && ui.get_controller_active() {
            last_input = Some(now);
        }
        if input != held {
            held = input;
            repeat = now + Duration::from_millis(450);
        } else {
            // A native direction that has not had a new report since the last poll is held, but
            // it is not a new press: do not let the repeat timer turn a stopped stream into one.
            #[cfg(windows)]
            if native.press.is_some() && !native.fresh {
                return;
            }
            if !ui.get_controller_active()
                || now < repeat
                || matches!(
                    input,
                    None | Some(
                        Press::Accept
                            | Press::Back
                            | Press::Save
                            | Press::Version
                            | Press::Previous
                            | Press::Next
                    )
                )
            {
                return;
            }
            repeat = now + Duration::from_millis(120);
        }
        let Some(input) = input else { return };
        last_input = Some(now);
        dispatch(&ui, input);
    });
    Some(timer)
}

const HINT_TIMEOUT: Duration = Duration::from_secs(8);

fn dispatch(ui: &MainWindow, input: Press) {
    ui.set_controller_active(true);
    ui.global::<crate::Ink>().set_focus_visible(true);
    let (primary, fallback) = match input {
        Press::Accept => (Key::Return, None),
        Press::Back if ui.get_asking_to_stop() => {
            ui.set_asking_to_stop(false);
            ui.set_close_after_stop(false);
            return;
        }
        Press::Back => (Key::Escape, None),
        // (on Mods, Y grabs the focused mod to move it: the row's key handler takes Menu, as it takes the keyboard's)
        Press::Save if ui.get_page() == Page::Mods && shortcuts_available(ui) => {
            key(ui, Key::Menu);
            return;
        }
        Press::Version | Press::Save => {
            if ui.get_page() == Page::Home && shortcuts_available(ui) {
                ui.global::<Shell>().set_popup(if input == Press::Version {
                    Popup::Version
                } else {
                    Popup::Save
                });
            }
            return;
        }
        Press::Next | Press::Previous => {
            if ui.get_page() != Page::ChoosePlayer
                && !ui.global::<Game>().get_first_run()
                && shortcuts_available(ui)
            {
                const TABS: [Page; 6] = [
                    Page::Home,
                    Page::Saves,
                    Page::Versions,
                    Page::Mods,
                    Page::ModPacks,
                    Page::Settings,
                ];
                let index = TABS
                    .iter()
                    .position(|page| *page == ui.get_page())
                    .unwrap_or(0);
                let step = if input == Press::Next {
                    1
                } else {
                    TABS.len() - 1
                };
                ui.invoke_navigate(TABS[(index + step) % TABS.len()]);
            }
            return;
        }
        Press::Left => (Key::LeftArrow, Some(Key::Backtab)),
        Press::Right => (Key::RightArrow, Some(Key::Tab)),
        Press::Up => (Key::UpArrow, Some(Key::Backtab)),
        Press::Down => (Key::DownArrow, Some(Key::Tab)),
        Press::ScrollUp | Press::ScrollDown
            if ui.get_page() == Page::Home && shortcuts_available(ui) =>
        {
            let shell = ui.global::<Shell>();
            let movement = if input == Press::ScrollUp { -1 } else { 1 };
            shell.set_news_scroll(shell.get_news_scroll().wrapping_add(movement));
            return;
        }
        Press::ScrollUp => (Key::PageUp, None),
        Press::ScrollDown => (Key::PageDown, None),
    };
    if !key(ui, primary)
        && let Some(other) = fallback
    {
        key(ui, other);
    }
}

fn shortcuts_available(ui: &MainWindow) -> bool {
    !ui.get_navigation_locked()
        && !ui.get_modal_open()
        && ui.global::<Shell>().get_popup() == Popup::Closed
        && !ui.global::<Game>().get_show_notes()
        && !ui.global::<Updates>().get_show_notes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    };
    use std::{cell::Cell, rc::Rc};

    struct TestDisplay(Rc<MinimalSoftwareWindow>);

    impl Platform for TestDisplay {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn mapped_pad_accepts_a_single_poll_tap() {
        let polls = [false, true, false, true, false].map(|down| {
            windows_library_input(gilrs::PowerInfo::Wired, Some(0x045e), Some(0x028e), || {
                press_from(|button| button == Button::South && down, |_| 0.0)
            })
        });
        assert_eq!(
            polls,
            [None, Some(Press::Accept), None, Some(Press::Accept), None]
        );
    }

    #[test]
    fn windows_does_not_use_switch_projection_while_native_reports_are_unavailable() {
        // Check the library boundary with no native input to mask it. The affected pad's stale or
        // misread levels must never reach the ordinary button and axis mapper.
        assert_eq!(
            windows_library_input(gilrs::PowerInfo::Wired, Some(0x057e), Some(0x2009), || {
                panic!("the projected Switch buttons and axes must not be read")
            }),
            None
        );
        assert_eq!(
            windows_library_input(
                gilrs::PowerInfo::Wired,
                Some(0x057e),
                Some(0x200a),
                || Some(Press::Left)
            ),
            Some(Press::Left)
        );
        assert_eq!(
            windows_library_input(gilrs::PowerInfo::Wired, None, None, || Some(Press::Right)),
            Some(Press::Right)
        );
        assert_eq!(
            windows_library_input(
                gilrs::PowerInfo::Discharging(100),
                Some(0x057e),
                Some(0x2009),
                || Some(Press::Left)
            ),
            Some(Press::Left)
        );
    }

    fn header_window(width: u32) -> (MainWindow, Rc<MinimalSoftwareWindow>) {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestDisplay(window.clone()))).unwrap();
        let ui = MainWindow::new().unwrap();
        window.set_size(slint::PhysicalSize::new(width, 360));
        let weak = ui.as_weak();
        ui.on_navigate(move |page| weak.unwrap().set_page(page));
        ui.show().unwrap();
        slint::platform::update_timers_and_animations();
        (ui, window)
    }

    fn click_header(window: &MinimalSoftwareWindow, x: f32) {
        let position = slint::LogicalPosition::new(x, 41.);
        let button = slint::platform::PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    #[test]
    fn narrowing_header_keeps_the_focused_tab_visible() {
        let (ui, window) = header_window(1280);
        // Focus Home, then tab to Settings without changing the selected page.
        click_header(&window, 638.);
        for _ in 0..5 {
            key(&ui, Key::Tab);
            slint::platform::update_timers_and_animations();
        }
        window.set_size(slint::PhysicalSize::new(440, 360));
        slint::platform::update_timers_and_animations();
        assert_eq!(ui.get_page(), Page::Home);
        click_header(&window, 275.);
        assert_eq!(ui.get_page(), Page::Settings);
    }

    #[test]
    fn narrow_header_scrolls_and_follows_controller_navigation() {
        let (ui, window) = header_window(440);
        // The German tabs exceed the space between the picker and controls at minimum width.
        let locale = ui.global::<crate::Locale>();
        crate::i18n::bind_messages(&locale);
        locale.set_language("de".into());
        let repeated = Rc::new(Cell::new(None));
        let flag = repeated.clone();
        ui.on_tab_again(move |page| flag.set(Some(page)));
        let closed = Rc::new(Cell::new(false));
        let flag = closed.clone();
        ui.on_request_exit(move || flag.set(true));
        slint::platform::update_timers_and_animations();

        let scroll = |delta_y| {
            window.dispatch_event(WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(220., 41.),
                delta_x: 0.,
                delta_y,
            })
        };
        scroll(-440.);
        click_header(&window, 265.);
        assert_eq!(ui.get_page(), Page::Settings);
        slint::platform::update_timers_and_animations();
        // Scroll Mod packs out of view so Previous has to reveal it.
        scroll(440.);
        dispatch(&ui, Press::Previous);
        assert_eq!(ui.get_page(), Page::ModPacks);
        slint::platform::update_timers_and_animations();
        click_header(&window, 240.);
        assert_eq!(repeated.take(), Some(Page::ModPacks));
        dispatch(&ui, Press::Next);
        dispatch(&ui, Press::Next);
        slint::platform::update_timers_and_animations();
        click_header(&window, 145.);
        assert_eq!(repeated.get(), Some(Page::Home), "Home scrolled into view");
        click_header(&window, 419.);
        assert!(closed.get(), "Close stayed at the right edge");
    }

    #[test]
    fn gamepad_operates_the_launcher_and_respects_the_build_lock() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestDisplay(window.clone()))).unwrap();
        let ui = MainWindow::new().unwrap();
        window.set_size(slint::PhysicalSize::new(1280, 800));
        let weak = ui.as_weak();
        ui.on_navigate(move |page| weak.unwrap().set_page(page));
        ui.show().unwrap();
        assert!(!ui.get_controller_active());
        dispatch(&ui, Press::Next);
        assert!(ui.get_controller_active());
        assert_eq!(ui.get_page(), Page::Saves);
        dispatch(&ui, Press::Previous);
        assert_eq!(ui.get_page(), Page::Home);
        dispatch(&ui, Press::ScrollDown);
        assert_eq!(ui.global::<Shell>().get_news_scroll(), 1);
        for (input, picker) in [(Press::Version, Popup::Version), (Press::Save, Popup::Save)] {
            dispatch(&ui, input);
            assert_eq!(ui.global::<Shell>().get_popup(), picker);
            slint::platform::update_timers_and_animations();
            dispatch(&ui, Press::Next);
            assert_eq!(ui.get_page(), Page::Home);
            dispatch(&ui, Press::Back);
            assert_eq!(ui.global::<Shell>().get_popup(), Popup::Closed);
        }
        let started = Rc::new(Cell::new(false));
        let flag = started.clone();
        ui.global::<Game>().on_begin_build(move || flag.set(true));
        ui.invoke_focus_home();
        slint::platform::update_timers_and_animations();
        dispatch(&ui, Press::Accept);
        assert!(started.get());

        let prefs = ui.global::<crate::Preferences>();
        ui.set_page(Page::Settings);
        prefs.set_section(crate::SettingsGroup::Storage);
        prefs.set_reclaim_list("Synthetic cache".into());
        slint::platform::update_timers_and_animations();
        assert!(ui.get_modal_open());
        dispatch(&ui, Press::Next);
        assert_eq!(ui.get_page(), Page::Settings);
        let confirmed = Rc::new(Cell::new(false));
        let flag = confirmed.clone();
        prefs.on_reclaim_build_files(move |confirm, _, _| flag.set(confirm));
        key(&ui, Key::Backtab);
        dispatch(&ui, Press::Accept);
        assert!(confirmed.get(), "Backtab wraps from Cancel to Clean up");
        key(&ui, Key::Tab);
        dispatch(&ui, Press::Back);
        assert!(!ui.get_modal_open());
        assert_eq!(ui.get_page(), Page::Settings);
        ui.set_page(Page::Home);

        let game = ui.global::<Game>();
        let weak = ui.as_weak();
        game.on_cancel_mod_trust(move || {
            weak.unwrap()
                .global::<Game>()
                .set_mod_trust_review("".into())
        });
        game.set_mod_trust_review("Synthetic permission request".into());
        slint::platform::update_timers_and_animations();
        assert!(ui.get_modal_open());
        dispatch(&ui, Press::Next);
        assert_eq!(ui.get_page(), Page::Home);
        dispatch(&ui, Press::Accept);
        assert!(
            !ui.get_modal_open(),
            "Cancel has initial focus on permission requests"
        );

        ui.global::<Game>().set_busy(true);
        for input in [Press::Next, Press::Version, Press::Save] {
            dispatch(&ui, input);
            assert_eq!(ui.get_page(), Page::Home);
            assert_eq!(ui.global::<Shell>().get_popup(), Popup::Closed);
        }
        ui.set_asking_to_stop(true);
        dispatch(&ui, Press::Back);
        assert!(!ui.get_asking_to_stop());
    }
}
