use crate::{
    Game, GameStep, MainWindow, Page, Players, Preferences, SettingsGroup, busy, game, home,
    players,
};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::json;
use slint::{
    ComponentHandle, Timer, TimerMode,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            dpi::PhysicalPosition,
            event::{ElementState, WindowEvent},
        },
    },
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

// Matches MainWindow's min-width / min-height and preferred-width / preferred-height in ui/main.slint.
const MIN_LOGICAL_WIDTH: f64 = 440.0;
const MIN_LOGICAL_HEIGHT: f64 = 360.0;
const DEFAULT_LOGICAL_WIDTH: f64 = 1280.0;
const DEFAULT_LOGICAL_HEIGHT: f64 = 800.0;

// Set when storage cleanup removes launcher data so closing does not recreate launcher-settings.json (#382 F1).
static SUPPRESS_GEOMETRY_PERSISTENCE: AtomicBool = AtomicBool::new(false);

pub(crate) fn suppress_geometry_persistence() {
    SUPPRESS_GEOMETRY_PERSISTENCE.store(true, Ordering::SeqCst);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WindowGeometry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
    // Origin of the monitor where the window was maximized (e.g. after Win+Shift+Arrow),
    // tracked separately from normal (unmaximized) bounds (#382 F5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximized_monitor_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximized_monitor_y: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
}

#[cfg(windows)]
fn windows_work_area(
    pos_x: i32,
    pos_y: i32,
    width: u32,
    height: u32,
) -> Option<(i32, i32, u32, u32)> {
    use windows_sys::Win32::Foundation::{POINT, RECT};

    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: RECT,
        rc_work: RECT,
        dw_flags: u32,
    }

    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    unsafe extern "system" {
        fn MonitorFromPoint(pt: POINT, dw_flags: u32) -> isize;
        fn GetMonitorInfoW(hmonitor: isize, lpmi: *mut MonitorInfo) -> i32;
    }

    let center = POINT {
        x: pos_x.saturating_add((width / 2) as i32),
        y: pos_y.saturating_add((height / 2) as i32),
    };
    unsafe {
        let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        if hmon == 0 {
            return None;
        }
        let mut info = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            rc_work: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dw_flags: 0,
        };
        if GetMonitorInfoW(hmon, &mut info) == 0 {
            return None;
        }
        let w = info.rc_work.right.saturating_sub(info.rc_work.left);
        let h = info.rc_work.bottom.saturating_sub(info.rc_work.top);
        if w > 0 && h > 0 {
            Some((info.rc_work.left, info.rc_work.top, w as u32, h as u32))
        } else {
            None
        }
    }
}

impl MonitorRect {
    fn from_winit(monitor: &slint::winit_030::winit::monitor::MonitorHandle) -> Self {
        let pos = monitor.position();
        let size = monitor.size();
        // Use the monitor's usable work area (excluding taskbar/panels) where available (#382 F4).
        #[cfg(windows)]
        let (x, y, width, height) = windows_work_area(pos.x, pos.y, size.width, size.height)
            .unwrap_or((pos.x, pos.y, size.width, size.height));
        #[cfg(not(windows))]
        let (x, y, width, height) = (pos.x, pos.y, size.width, size.height);
        Self {
            x,
            y,
            width,
            height,
            scale_factor: monitor.scale_factor(),
        }
    }

    fn contains_point(&self, px: i32, py: i32) -> bool {
        let x0 = i64::from(self.x);
        let y0 = i64::from(self.y);
        let x1 = x0 + i64::from(self.width);
        let y1 = y0 + i64::from(self.height);
        let px = i64::from(px);
        let py = i64::from(py);
        px >= x0 && px < x1 && py >= y0 && py < y1
    }

    fn intersection_area(&self, x: i32, y: i32, width: u32, height: u32) -> u64 {
        let ax0 = i64::from(self.x);
        let ay0 = i64::from(self.y);
        let ax1 = ax0 + i64::from(self.width);
        let ay1 = ay0 + i64::from(self.height);

        let bx0 = i64::from(x);
        let by0 = i64::from(y);
        let bx1 = bx0 + i64::from(width);
        let by1 = by0 + i64::from(height);

        let ix = (ax1.min(bx1) - ax0.max(bx0)).max(0);
        let iy = (ay1.min(by1) - ay0.max(by0)).max(0);
        (ix as u64).saturating_mul(iy as u64)
    }

    fn center_for(&self, outer_width: u32, outer_height: u32) -> (i32, i32) {
        let dx = i32::try_from(self.width.saturating_sub(outer_width) / 2).unwrap_or(0);
        let dy = i32::try_from(self.height.saturating_sub(outer_height) / 2).unwrap_or(0);
        (self.x.saturating_add(dx), self.y.saturating_add(dy))
    }
}

/// Validates and clamps a saved desktop window geometry against the connected monitor work areas.
/// - Rejects zero-sized records.
/// - Accounts for window frame `(frame_w, frame_h)` when clamping client size and outer position
///   inside the monitor work area so edges never hide behind taskbars or panels (#382 F4).
/// - When `saved.maximized` is true and `maximized_monitor_x/y` names a connected monitor, targets
///   that monitor so a window moved via Win+Shift+Arrow reopens maximized on the destination monitor (#382 F5).
/// - When a saved monitor is disconnected and `supports_position` is true, centers the clamped window
///   in the fallback work area so resizing an already-shown window never clips right/bottom (#382 F2).
/// - On backends without positioning (e.g. Wayland, `supports_position == false`), restores clamped
///   size and maximized state while preserving saved `(x, y)` coordinates for X11 sessions (#382 F9).
pub(crate) fn validate_geometry(
    saved: WindowGeometry,
    monitors: &[MonitorRect],
    fallback: Option<MonitorRect>,
    frame: (u32, u32),
    supports_position: bool,
) -> Option<(WindowGeometry, Option<MonitorRect>)> {
    if saved.width == 0 || saved.height == 0 {
        return None;
    }

    let (frame_w, frame_h) = frame;
    let saved_outer_w = saved.width.saturating_add(frame_w);
    let saved_outer_h = saved.height.saturating_add(frame_h);

    // If maximized on a specific monitor, prefer that monitor when restoring (#382 F5).
    let max_monitor = if saved.maximized {
        match (saved.maximized_monitor_x, saved.maximized_monitor_y) {
            (Some(mx), Some(my)) => monitors
                .iter()
                .copied()
                .find(|m| (m.x == mx && m.y == my) || m.contains_point(mx, my)),
            _ => None,
        }
    } else {
        None
    };

    // When positioning is unsupported (Wayland), always clamp size against the compositor-selected
    // current monitor while retaining saved X11 coordinates for a later X11 session (#382 F9/F14).
    let (target_monitor, keep_position) = if !supports_position {
        (fallback.or_else(|| monitors.first().copied()), false)
    } else if let Some(monitor) = max_monitor {
        let on_same = match (saved.x, saved.y) {
            (Some(x), Some(y)) => monitor.intersection_area(x, y, saved_outer_w, saved_outer_h) > 0,
            _ => false,
        };
        (Some(monitor), on_same)
    } else {
        match (saved.x, saved.y) {
            (Some(x), Some(y)) if !monitors.is_empty() => {
                let best = monitors
                    .iter()
                    .copied()
                    .filter_map(|m| {
                        let area = m.intersection_area(x, y, saved_outer_w, saved_outer_h);
                        (area > 0).then_some((m, area))
                    })
                    .max_by_key(|(_, area)| *area)
                    .map(|(m, _)| m);
                match best {
                    Some(monitor) => (Some(monitor), true),
                    None => (fallback.or_else(|| monitors.first().copied()), false),
                }
            }
            (Some(_), Some(_)) => (fallback, true),
            _ => (fallback.or_else(|| monitors.first().copied()), false),
        }
    };

    let (width, height) = if let Some(monitor) = target_monitor {
        let scale = if monitor.scale_factor.is_finite() && monitor.scale_factor > 0.0 {
            monitor.scale_factor
        } else {
            1.0
        };
        let avail_w = monitor.width.saturating_sub(frame_w).max(1);
        let avail_h = monitor.height.saturating_sub(frame_h).max(1);
        let min_w = ((MIN_LOGICAL_WIDTH * scale).round() as u32).min(avail_w);
        let min_h = ((MIN_LOGICAL_HEIGHT * scale).round() as u32).min(avail_h);
        (
            saved.width.clamp(min_w, avail_w.max(min_w)),
            saved.height.clamp(min_h, avail_h.max(min_h)),
        )
    } else {
        (
            saved.width.max(MIN_LOGICAL_WIDTH as u32),
            saved.height.max(MIN_LOGICAL_HEIGHT as u32),
        )
    };

    let outer_w = width.saturating_add(frame_w);
    let outer_h = height.saturating_add(frame_h);

    let (x, y) = if !supports_position {
        // Wayland: compositor chooses position; keep saved coordinates intact for X11 (#382 F9).
        (saved.x, saved.y)
    } else if keep_position {
        match (saved.x, saved.y, target_monitor) {
            (Some(sx), Some(sy), Some(monitor)) => {
                let max_x = monitor.x.saturating_add(
                    i32::try_from(monitor.width.saturating_sub(outer_w)).unwrap_or(i32::MAX),
                );
                let max_y = monitor.y.saturating_add(
                    i32::try_from(monitor.height.saturating_sub(outer_h)).unwrap_or(i32::MAX),
                );
                (
                    Some(sx.clamp(monitor.x, max_x)),
                    Some(sy.clamp(monitor.y, max_y)),
                )
            }
            (Some(sx), Some(sy), None) => (Some(sx), Some(sy)),
            _ => (None, None),
        }
    } else if let Some(monitor) = target_monitor {
        // Disconnected monitor or no saved coordinates: center inside the fallback work area
        // so enlarging an already-shown window never clips off the right/bottom edge (#382 F2).
        let (cx, cy) = monitor.center_for(outer_w, outer_h);
        (Some(cx), Some(cy))
    } else {
        (None, None)
    };

    Some((
        WindowGeometry {
            x,
            y,
            width,
            height,
            maximized: saved.maximized,
            maximized_monitor_x: if saved.maximized {
                target_monitor.map(|m| m.x).or(saved.maximized_monitor_x)
            } else {
                None
            },
            maximized_monitor_y: if saved.maximized {
                target_monitor.map(|m| m.y).or(saved.maximized_monitor_y)
            } else {
                None
            },
        },
        target_monitor,
    ))
}

/// Fallback normal bounds when the launcher starts maximized with no prior saved geometry (#382 F6).
fn fallback_normal_geometry(monitor: Option<MonitorRect>, frame: (u32, u32)) -> WindowGeometry {
    let scale = monitor
        .map(|m| m.scale_factor)
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0);
    let raw = WindowGeometry {
        x: None,
        y: None,
        width: (DEFAULT_LOGICAL_WIDTH * scale).round() as u32,
        height: (DEFAULT_LOGICAL_HEIGHT * scale).round() as u32,
        maximized: true,
        maximized_monitor_x: monitor.map(|m| m.x),
        maximized_monitor_y: monitor.map(|m| m.y),
    };
    let monitors = monitor.into_iter().collect::<Vec<_>>();
    validate_geometry(raw, &monitors, monitor, frame, true)
        .map(|(g, _)| g)
        .unwrap_or(raw)
}

/// Revalidates `saved` on a specific already-selected destination monitor after a DPI change,
/// keeping that monitor if it is still present in `monitors` so an enlarged frame on a straddling
/// window cannot flip restore onto a neighboring display (#382 F15).
pub(crate) fn revalidate_on_destination(
    saved: WindowGeometry,
    destination: Option<MonitorRect>,
    monitors: &[MonitorRect],
    fallback: Option<MonitorRect>,
    frame: (u32, u32),
    supports_position: bool,
) -> Option<WindowGeometry> {
    if let Some(dest) = destination
        && let Some(still_connected) = monitors
            .iter()
            .copied()
            .find(|m| m.x == dest.x && m.y == dest.y)
    {
        return validate_geometry(
            saved,
            &[still_connected],
            Some(still_connected),
            frame,
            supports_position,
        )
        .map(|(g, _)| g);
    }
    validate_geometry(saved, monitors, fallback, frame, supports_position).map(|(g, _)| g)
}

pub(crate) fn load_geometry(root: &Path) -> Option<WindowGeometry> {
    let settings = home::settings(root).ok()?;
    serde_json::from_value(settings.get("window")?.clone()).ok()
}

fn persist_geometry(root: &Path, geometry: WindowGeometry) -> anyhow::Result<()> {
    home::patch_settings(root, &json!({ "window": geometry }))
}

/// Tracks desktop window geometry so it can be restored on startup and flushed to
/// `launcher-settings.json` on close or update restart.
/// On Wayland, where outer window positioning is compositor-owned, size and maximized state
/// are restored while any previously saved coordinates from X11 are preserved.
#[derive(Clone)]
pub struct WindowGeometryTracker {
    home: PathBuf,
    current: Rc<RefCell<Option<WindowGeometry>>>,
    last_saved: Rc<RefCell<Option<WindowGeometry>>>,
    tracking: Rc<Cell<bool>>,
    suppressed: Rc<Cell<bool>>,
}

/// What startup restore applied to the window.
struct Restored {
    geometry: WindowGeometry,
    target_monitor: Option<MonitorRect>,
    dpi_changing: bool,
}

impl WindowGeometryTracker {
    fn new(home: PathBuf) -> Self {
        let loaded = load_geometry(&home);
        Self {
            home,
            current: Rc::new(RefCell::new(loaded)),
            last_saved: Rc::new(RefCell::new(loaded)),
            tracking: Rc::new(Cell::new(false)),
            suppressed: Rc::new(Cell::new(false)),
        }
    }

    fn is_suppressed(&self) -> bool {
        self.suppressed.get() || SUPPRESS_GEOMETRY_PERSISTENCE.load(Ordering::SeqCst)
    }

    /// Applies the saved window geometry (if any) once the native window is available,
    /// then enables live tracking. Skipped in TV/fullscreen mode so ten-foot mode never
    /// overwrites desktop bounds.
    pub fn restore(&self, ui: &MainWindow) {
        if ui.get_tv_mode() {
            return;
        }
        let saved = *self.current.borrow();
        let info = ui.window().with_winit_window(|native| {
            let monitors: Vec<MonitorRect> = native
                .available_monitors()
                .map(|m| MonitorRect::from_winit(&m))
                .collect();
            let current_monitor = native
                .current_monitor()
                .or_else(|| native.primary_monitor())
                .map(|m| MonitorRect::from_winit(&m));
            let inner = native.inner_size();
            let outer = native.outer_size();
            let frame = (
                outer.width.saturating_sub(inner.width),
                outer.height.saturating_sub(inner.height),
            );
            let supports_position = native.outer_position().is_ok();
            let initial_scale = native.scale_factor();
            (
                monitors,
                current_monitor,
                frame,
                supports_position,
                initial_scale,
            )
        });

        let Some((monitors, current_monitor, frame, supports_position, initial_scale)) = info
        else {
            // Slint's winit backend realizes the native window once the event loop starts;
            // retry on the next tick until with_winit_window is available (#382).
            let weak = ui.as_weak();
            let tracker = self.clone();
            Timer::single_shot(Duration::from_millis(16), move || {
                if let Some(ui) = weak.upgrade() {
                    tracker.restore(&ui);
                }
            });
            return;
        };

        if let Some(saved) = saved {
            if let Some(Restored {
                geometry: restored,
                target_monitor,
                dpi_changing,
            }) = self.apply_validated(
                ui,
                saved,
                &monitors,
                current_monitor,
                frame,
                supports_position,
                initial_scale,
            ) && dpi_changing
            {
                let weak = ui.as_weak();
                let tracker = self.clone();
                Timer::single_shot(Duration::from_millis(32), move || {
                    if let Some(ui) = weak.upgrade() {
                        // Re-measure the destination monitor's frame after the DPI change
                        // settles and recompute clamped size/position before maximizing (#382 F13).
                        let settled = ui
                            .window()
                            .with_winit_window(|native| {
                                let monitors: Vec<MonitorRect> = native
                                    .available_monitors()
                                    .map(|m| MonitorRect::from_winit(&m))
                                    .collect();
                                let current_monitor = native
                                    .current_monitor()
                                    .or_else(|| native.primary_monitor())
                                    .map(|m| MonitorRect::from_winit(&m));
                                let inner = native.inner_size();
                                let outer = native.outer_size();
                                let new_frame = (
                                    outer.width.saturating_sub(inner.width),
                                    outer.height.saturating_sub(inner.height),
                                );
                                revalidate_on_destination(
                                    saved,
                                    target_monitor,
                                    &monitors,
                                    current_monitor,
                                    new_frame,
                                    supports_position,
                                )
                            })
                            .flatten()
                            .unwrap_or(restored);
                        let window = ui.window();
                        window.set_size(slint::PhysicalSize::new(settled.width, settled.height));
                        if let (Some(x), Some(y)) = (settled.x, settled.y) {
                            window.set_position(slint::PhysicalPosition::new(x, y));
                        }
                        if settled.maximized {
                            window.set_maximized(true);
                        }
                        *tracker.current.borrow_mut() = Some(settled);
                        tracker.tracking.set(true);
                    }
                });
                return;
            }
        } else {
            // Seed normal bounds on fresh launch before the first maximize (#382 F6).
            self.tracking.set(true);
            self.record(ui);
            return;
        }
        self.tracking.set(true);
    }

    /// Captures the latest desktop window state and flushes it to `launcher-settings.json` if changed.
    pub fn flush(&self, ui: &MainWindow) {
        if !self.tracking.get()
            || ui.get_tv_mode()
            || ui.global::<Preferences>().get_cleaning()
            || self.is_suppressed()
        {
            return;
        }
        self.record(ui);
        self.flush_pending();
    }

    /// Flushes any already-recorded unsaved geometry to `launcher-settings.json`.
    /// Used after `ui.run()` returns when exit bypassed `on_close_requested` (e.g. updater restart) (#382 F8).
    pub fn flush_pending(&self) {
        if !self.tracking.get() || self.is_suppressed() {
            return;
        }
        let Some(geometry) = *self.current.borrow() else {
            return;
        };
        if *self.last_saved.borrow() == Some(geometry) {
            return;
        }
        // Only mark last_saved on success so a temporary filesystem error is retried on close (#382 F7).
        if persist_geometry(&self.home, geometry).is_ok() {
            *self.last_saved.borrow_mut() = Some(geometry);
        }
    }

    /// Validates `saved` and applies it to the window. When the destination monitor has another DPI,
    /// maximizing is left to the caller, once the move has settled (#382 F3).
    #[allow(clippy::too_many_arguments)]
    fn apply_validated(
        &self,
        ui: &MainWindow,
        saved: WindowGeometry,
        monitors: &[MonitorRect],
        fallback: Option<MonitorRect>,
        frame: (u32, u32),
        supports_position: bool,
        initial_scale: f64,
    ) -> Option<Restored> {
        let (geometry, target_monitor) =
            validate_geometry(saved, monitors, fallback, frame, supports_position)?;
        let dpi_changing = supports_position
            && target_monitor.is_some_and(|m| (m.scale_factor - initial_scale).abs() > 0.01);
        let window = ui.window();
        // Move to the destination monitor first so Windows does not rescale the requested
        // physical size a second time during a cross-DPI transition (#382 F3).
        if supports_position && let (Some(x), Some(y)) = (geometry.x, geometry.y) {
            window.set_position(slint::PhysicalPosition::new(x, y));
        }
        window.set_size(slint::PhysicalSize::new(geometry.width, geometry.height));
        if geometry.maximized && !dpi_changing {
            window.set_maximized(true);
        }
        *self.current.borrow_mut() = Some(geometry);
        Some(Restored {
            geometry,
            target_monitor,
            dpi_changing,
        })
    }

    fn record(&self, ui: &MainWindow) {
        if !self.tracking.get()
            || ui.get_tv_mode()
            || ui.global::<Preferences>().get_cleaning()
            || self.is_suppressed()
        {
            return;
        }
        let prev = *self.current.borrow();
        let Some(updated) = ui.window().with_winit_window(|native| {
            // Never overwrite desktop geometry while fullscreen or minimized (on Windows,
            // minimized windows report (-32000, -32000) and 0x0).
            if native.fullscreen().is_some() || native.is_minimized().unwrap_or(false) {
                return None;
            }
            let current_monitor = native
                .current_monitor()
                .or_else(|| native.primary_monitor())
                .map(|m| MonitorRect::from_winit(&m));
            let inner = native.inner_size();
            let outer = native.outer_size();
            let frame = (
                outer.width.saturating_sub(inner.width),
                outer.height.saturating_sub(inner.height),
            );
            if native.is_maximized() {
                // Keep the last known normal (unmaximized) bounds while tracking the monitor
                // where the window is maximized (e.g. Win+Shift+Arrow) (#382 F5). If the window
                // started maximized with no prior record, seed fallback normal bounds (#382 F6).
                let mut base =
                    prev.unwrap_or_else(|| fallback_normal_geometry(current_monitor, frame));
                base.maximized = true;
                if let Some(m) = current_monitor {
                    base.maximized_monitor_x = Some(m.x);
                    base.maximized_monitor_y = Some(m.y);
                }
                return Some(base);
            }
            if inner.width == 0 || inner.height == 0 {
                return None;
            }
            let pos = native.outer_position().ok();
            // On Wayland, outer_position() is unsupported; preserve previously saved X11
            // coordinates instead of clearing them (#382 F9).
            let (x, y) = match pos {
                Some(p) => (Some(p.x), Some(p.y)),
                None => (prev.and_then(|g| g.x), prev.and_then(|g| g.y)),
            };
            Some(WindowGeometry {
                x,
                y,
                width: inner.width,
                height: inner.height,
                maximized: false,
                maximized_monitor_x: None,
                maximized_monitor_y: None,
            })
        }) else {
            return;
        };
        if let Some(geometry) = updated {
            *self.current.borrow_mut() = Some(geometry);
        }
    }
}

pub fn bind(ui: &MainWindow, home: PathBuf) -> WindowGeometryTracker {
    // Winit delivers one event per file, even when a player drops a group in one gesture.
    let pending = Rc::new(RefCell::new(Vec::new()));
    let drop_timer = Timer::default();
    let scale_timer = Timer::default();
    let geometry_timer = Timer::default();
    let tracker = WindowGeometryTracker::new(home.clone());
    let event_tracker = tracker.clone();
    let last_scale = Rc::new(RefCell::new(None));
    let weak = ui.as_weak();
    let mut last_cursor = None;
    ui.window().on_winit_window_event(move |_, event| {
        if let Some(visible) = focus_visibility(event, &mut last_cursor)
            && let Some(ui) = weak.upgrade()
        {
            ui.global::<crate::Ink>().set_focus_visible(visible);
            if ui.get_controller_active() {
                ui.set_controller_active(false);
            }
        }
        if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
            if let Some(ui) = weak.upgrade() {
                event_tracker.record(&ui);
            }
            let weak = weak.clone();
            let save_tracker = event_tracker.clone();
            geometry_timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(500),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        save_tracker.flush(&ui);
                    }
                },
            );
        }
        if !scale_timer.running()
            && matches!(
                event,
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }
            )
        {
            let weak = weak.clone();
            let last_scale = last_scale.clone();
            scale_timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(32),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        scale_for_display(&ui, &last_scale);
                    }
                },
            );
        }
        let WindowEvent::DroppedFile(path) = event else {
            return EventResult::Propagate;
        };
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        let page = ui.get_page();
        if page != Page::ChoosePlayer && crate::modpacks::is_content(path) {
            if let Err(e) = crate::modpacks::open(&ui, &home, path) {
                ui.set_notice(format!("{e:#}").into());
            }
            return EventResult::PreventDefault;
        }
        if !accepts_drop(&ui, page) {
            return EventResult::Propagate;
        }
        pending.borrow_mut().push(path.clone());
        let pending = pending.clone();
        let weak = ui.as_weak();
        let home = home.clone();
        drop_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(40),
            move || {
                let files = std::mem::take(&mut *pending.borrow_mut());
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                if files.is_empty() || !accepts_drop(&ui, page) {
                    return;
                }
                let result = match page {
                    Page::Settings => players::add_tags(&ui, &home, files),
                    Page::Mods => crate::mods::dropped(&ui, &files[0]),
                    Page::Saves => review_save_drop(&ui, &files),
                    Page::Build => game::drop_file(&ui, &home, &files[0]),
                    _ => return,
                };
                if let Err(e) = result {
                    ui.set_notice(format!("{e:#}").into());
                }
            },
        );
        EventResult::PreventDefault
    });
    tracker
}

pub(crate) fn focus_visibility(
    event: &WindowEvent,
    cursor: &mut Option<PhysicalPosition<f64>>,
) -> Option<bool> {
    desktop_input(event, cursor).then_some(matches!(event, WindowEvent::KeyboardInput { .. }))
}

// Winit receives physical desktop input. Gamepad navigation dispatches directly to Slint.
fn desktop_input(event: &WindowEvent, last_cursor: &mut Option<PhysicalPosition<f64>>) -> bool {
    match event {
        WindowEvent::CursorMoved { position, .. } => {
            if last_cursor
                .is_some_and(|last| (position.x - last.x).hypot(position.y - last.y) < 2.0)
            {
                return false;
            }
            last_cursor.replace(*position).is_some()
        }
        WindowEvent::KeyboardInput {
            event,
            is_synthetic: false,
            ..
        } => event.state.is_pressed(),
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            ..
        }
        | WindowEvent::Touch(_)
        | WindowEvent::MouseWheel { .. }
        | WindowEvent::Focused(false) => true,
        _ => false,
    }
}

fn review_save_drop(ui: &MainWindow, files: &[PathBuf]) -> anyhow::Result<()> {
    let [file] = files else {
        anyhow::bail!("Drop one save ZIP at a time.");
    };
    anyhow::ensure!(
        file.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip")),
        "Drop a save ZIP, or choose Import to select a save folder."
    );
    let file = file
        .to_str()
        .context("Choose this save ZIP through Import to use its native file name.")?;
    ui.global::<Players>()
        .invoke_action("drop-zip".into(), file.into());
    Ok(())
}

fn accepts_drop(ui: &MainWindow, page: Page) -> bool {
    if ui.get_page() != page || busy(ui) || ui.get_modal_open() || !ui.get_notice().is_empty() {
        return false;
    }
    match page {
        Page::Settings => ui.global::<Preferences>().get_section() == SettingsGroup::Nfc,
        Page::Mods | Page::Saves => true,
        Page::Build => {
            let game = ui.global::<Game>();
            matches!(game.get_step(), GameStep::Files | GameStep::Settings)
                && game.get_license().is_empty()
                && !game.get_folders_open()
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayScaleKey {
    tv_mode: bool,
    fullscreen: bool,
    maximized: bool,
    native_scale_bits: u32,
    physical_size: (u32, u32),
}

pub(crate) fn target_scale_factor(
    tv_mode: bool,
    fullscreen: bool,
    _maximized: bool,
    native_scale: f32,
    physical_size: (u32, u32),
) -> f32 {
    if tv_mode || fullscreen {
        (physical_size.0 as f32 / 1280.0).min(physical_size.1 as f32 / 800.0)
    } else {
        native_scale
    }
}

// Use the available pixels for a ten-foot view in TV mode or fullscreen.
// Desktop windows (restored or maximized) keep the OS native DPI scale factor.
// Pointer coordinates, keyboard focus and the renderer all use Slint's window scale.
fn scale_for_display(ui: &MainWindow, last_applied: &RefCell<Option<DisplayScaleKey>>) {
    if std::env::var_os("SLINT_SCALE_FACTOR").is_some() {
        return;
    }
    let tv_mode = ui.get_tv_mode();
    let window = ui.window();
    let Some((key, scale)) = window.with_winit_window(|native| {
        let size = native.inner_size();
        let fullscreen = native.fullscreen().is_some();
        let maximized = native.is_maximized();
        let native_scale = native.scale_factor() as f32;
        let physical_size = (size.width, size.height);
        let key = DisplayScaleKey {
            tv_mode,
            fullscreen,
            maximized,
            native_scale_bits: native_scale.to_bits(),
            physical_size,
        };
        let scale =
            target_scale_factor(tv_mode, fullscreen, maximized, native_scale, physical_size);
        (key, scale)
    }) else {
        return;
    };
    if *last_applied.borrow() == Some(key) {
        return;
    }
    *last_applied.borrow_mut() = Some(key);
    if !scale.is_finite() || scale <= 0.0 || (window.scale_factor() - scale).abs() < 0.01 {
        return;
    }
    use slint::platform::WindowEvent;
    let _ = window.dispatch_event_with_result(WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    let size = slint::PhysicalSize::new(key.physical_size.0, key.physical_size.1).to_logical(scale);
    let _ = window.dispatch_event_with_result(WindowEvent::Resized { size });
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::winit_030::winit::{
        dpi::PhysicalPosition,
        event::{DeviceId, MouseButton},
    };

    #[test]
    fn mouse_takes_over_after_real_motion_or_a_click() {
        let mut last = None;
        let id = DeviceId::dummy();
        let at = |x| WindowEvent::CursorMoved {
            device_id: id,
            position: PhysicalPosition::new(x, 10.0),
        };
        assert!(!desktop_input(&at(24.0), &mut last));
        assert!(!desktop_input(&at(24.5), &mut last));
        assert!(desktop_input(&at(27.0), &mut last));
        assert!(desktop_input(
            &WindowEvent::MouseInput {
                device_id: id,
                state: ElementState::Pressed,
                button: MouseButton::Left,
            },
            &mut last
        ));
        assert!(desktop_input(&WindowEvent::Focused(false), &mut last));
    }

    #[test]
    fn desktop_restored_and_maximized_keep_native_dpi() {
        for native_scale in [1.0_f32, 1.5, 2.0] {
            for maximized in [false, true] {
                let scale =
                    target_scale_factor(false, false, maximized, native_scale, (2880, 1800));
                assert!((scale - native_scale).abs() < f32::EPSILON);
            }
        }
    }

    #[test]
    fn fullscreen_uses_ten_foot_scale() {
        let scale = target_scale_factor(false, true, false, 2.0, (3840, 2160));
        assert!((scale - 2.7).abs() < 1e-5);

        let scale_1080p = target_scale_factor(false, true, true, 1.5, (1920, 1080));
        assert!((scale_1080p - 1.35).abs() < 1e-5);
    }

    #[test]
    fn tv_mode_uses_ten_foot_scale_even_before_fullscreen() {
        let scale = target_scale_factor(true, false, false, 1.0, (2560, 1600));
        assert!((scale - 2.0).abs() < 1e-5);

        let scale_narrow = target_scale_factor(true, true, false, 1.0, (1280, 800));
        assert!((scale_narrow - 1.0).abs() < 1e-5);
    }

    #[test]
    fn zero_physical_size_edge_cases() {
        assert_eq!(target_scale_factor(false, true, false, 2.0, (0, 0)), 0.0);
        assert_eq!(target_scale_factor(true, false, false, 1.5, (1920, 0)), 0.0);
        assert_eq!(target_scale_factor(true, true, false, 1.0, (0, 1080)), 0.0);
        assert_eq!(target_scale_factor(false, false, true, 2.0, (0, 0)), 2.0);
        assert_eq!(target_scale_factor(false, false, false, 1.5, (0, 0)), 1.5);
    }

    #[test]
    fn validate_geometry_preserves_in_bounds_position_and_size() {
        let primary = MonitorRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1400,
            scale_factor: 1.0,
        };
        let saved = WindowGeometry {
            x: Some(200),
            y: Some(150),
            width: 1400,
            height: 900,
            maximized: false,
            maximized_monitor_x: None,
            maximized_monitor_y: None,
        };
        assert_eq!(
            validate_geometry(saved, &[primary], Some(primary), (0, 0), true),
            Some((saved, Some(primary)))
        );
    }

    #[test]
    fn validate_geometry_clamps_oversized_and_displaced_window_to_work_area_and_frame() {
        // 1080p TV at 150% display scaling with a 40px taskbar (work area 1920x1040) and a
        // 16x39 window frame (#382 F4): must clamp client size and outer position inside work area.
        let tv_work = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.5,
        };
        let saved = WindowGeometry {
            x: Some(800),
            y: Some(120),
            width: 1600,
            height: 1200,
            maximized: true,
            maximized_monitor_x: None,
            maximized_monitor_y: None,
        };
        assert_eq!(
            validate_geometry(saved, &[tv_work], Some(tv_work), (16, 39), true),
            Some((
                WindowGeometry {
                    x: Some(304),
                    y: Some(0),
                    width: 1600,
                    height: 1001,
                    maximized: true,
                    maximized_monitor_x: Some(0),
                    maximized_monitor_y: Some(0),
                },
                Some(tv_work)
            ))
        );
    }

    #[test]
    fn validate_geometry_centers_on_fallback_when_saved_monitor_is_disconnected() {
        // F2: when the saved external monitor is gone, center the clamped window inside the
        // fallback work area so resizing an already-shown window never clips right/bottom.
        let laptop_work = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.25,
        };
        let saved_on_external = WindowGeometry {
            x: Some(2560),
            y: Some(100),
            width: 1400,
            height: 900,
            maximized: false,
            maximized_monitor_x: None,
            maximized_monitor_y: None,
        };
        assert_eq!(
            validate_geometry(
                saved_on_external,
                &[laptop_work],
                Some(laptop_work),
                (0, 0),
                true
            ),
            Some((
                WindowGeometry {
                    x: Some(260),
                    y: Some(70),
                    width: 1400,
                    height: 900,
                    maximized: false,
                    maximized_monitor_x: None,
                    maximized_monitor_y: None,
                },
                Some(laptop_work)
            ))
        );
    }

    #[test]
    fn validate_geometry_tracks_maximized_destination_monitor_and_preserves_wayland_coords() {
        // F5: maximized window moved to secondary monitor reopens on secondary monitor.
        let primary = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.0,
        };
        let secondary = MonitorRect {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1400,
            scale_factor: 1.5,
        };
        let saved = WindowGeometry {
            x: Some(100),
            y: Some(100),
            width: 1280,
            height: 800,
            maximized: true,
            maximized_monitor_x: Some(1920),
            maximized_monitor_y: Some(0),
        };
        let (restored, dest) =
            validate_geometry(saved, &[primary, secondary], Some(primary), (0, 0), true).unwrap();
        assert_eq!(dest, Some(secondary));
        assert_eq!(restored.x, Some(1920 + (2560 - 1280) / 2));
        assert_eq!(restored.maximized_monitor_x, Some(1920));

        // F9 & F14: on Wayland (supports_position=false), clamp size against the compositor-selected
        // current monitor (primary, 1920x1040) rather than the saved X11 monitor (secondary, 2560x1400),
        // while preserving saved X11 coordinates intact.
        let large_saved = WindowGeometry {
            width: 2200,
            height: 1200,
            ..saved
        };
        let (wayland, wayland_dest) = validate_geometry(
            large_saved,
            &[primary, secondary],
            Some(primary),
            (0, 0),
            false,
        )
        .unwrap();
        assert_eq!(wayland_dest, Some(primary));
        assert_eq!(wayland.width, 1920);
        assert_eq!(wayland.height, 1040);
        assert_eq!(wayland.x, Some(100));
        assert_eq!(wayland.y, Some(100));
    }

    #[test]
    fn validate_geometry_enforces_minimum_size_and_rejects_zero() {
        let monitor = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.5,
        };
        assert_eq!(
            validate_geometry(
                WindowGeometry {
                    x: Some(100),
                    y: Some(100),
                    width: 0,
                    height: 800,
                    maximized: false,
                    maximized_monitor_x: None,
                    maximized_monitor_y: None,
                },
                &[monitor],
                Some(monitor),
                (0, 0),
                true,
            ),
            None
        );
        // At 1.5x scale, logical 440x360 is 660x540 physical.
        assert_eq!(
            validate_geometry(
                WindowGeometry {
                    x: None,
                    y: None,
                    width: 200,
                    height: 100,
                    maximized: false,
                    maximized_monitor_x: None,
                    maximized_monitor_y: None,
                },
                &[monitor],
                Some(monitor),
                (0, 0),
                false,
            ),
            Some((
                WindowGeometry {
                    x: None,
                    y: None,
                    width: 660,
                    height: 540,
                    maximized: false,
                    maximized_monitor_x: None,
                    maximized_monitor_y: None,
                },
                Some(monitor)
            ))
        );
    }

    #[test]
    fn fallback_normal_bounds_seed_fresh_maximized_start() {
        // F6: fresh launch starting maximized still produces valid clamped normal bounds.
        let tv = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.5,
        };
        let seeded = fallback_normal_geometry(Some(tv), (0, 0));
        assert!(seeded.maximized);
        assert!(seeded.width <= 1920 && seeded.height <= 1040);
        assert_eq!(seeded.maximized_monitor_x, Some(0));
    }

    #[test]
    fn tracker_flushes_before_debounce_retries_failed_writes_and_respects_cleanup_suppression()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let home_dir = dir.path().join("home");
        // F7: simulate a failed write (parent path is a regular file so patch_settings fails).
        std::fs::write(&home_dir, b"blocking file")?;
        let tracker = WindowGeometryTracker::new(home_dir.clone());
        tracker.tracking.set(true);
        let geom = WindowGeometry {
            x: Some(120),
            y: Some(90),
            width: 1360,
            height: 840,
            maximized: false,
            maximized_monitor_x: None,
            maximized_monitor_y: None,
        };
        *tracker.current.borrow_mut() = Some(geom);
        tracker.flush_pending();
        assert_eq!(
            *tracker.last_saved.borrow(),
            None,
            "failed write must not mark geometry as saved"
        );

        // Once the filesystem error clears, closing before the debounce fires retries and persists (F7/F8/F11).
        std::fs::remove_file(&home_dir)?;
        std::fs::create_dir_all(&home_dir)?;
        tracker.flush_pending();
        assert_eq!(*tracker.last_saved.borrow(), Some(geom));

        // Relaunching with the same home loads the persisted bounds from launcher-settings.json (F11).
        let relaunched = WindowGeometryTracker::new(home_dir.clone());
        assert_eq!(*relaunched.current.borrow(), Some(geom));

        // F1: deleting launcher-settings.json during cleanup and suppressing persistence must not recreate it.
        let settings_file = home_dir.join(home::SETTINGS_FILE);
        std::fs::remove_file(&settings_file)?;
        relaunched.suppressed.set(true);
        relaunched.tracking.set(true);
        *relaunched.current.borrow_mut() = Some(WindowGeometry {
            width: 1500,
            ..geom
        });
        relaunched.flush_pending();
        assert!(
            !settings_file.exists(),
            "suppressed close flush must not recreate removed launcher-settings.json"
        );
        Ok(())
    }

    #[test]
    fn revalidate_after_dpi_change_keeps_selected_destination_monitor_when_straddling() {
        // F15: the window opens on the 100% right display and its saved bounds straddle both, a little
        // more of it on the 150% left one. The frame grows rightwards after the DPI change, which tips the
        // larger overlap to the right display: restore must stay on the left one it already moved to.
        let left_150 = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.5,
        };
        let right_100 = MonitorRect {
            x: 1920,
            scale_factor: 1.0,
            ..left_150
        };
        let monitors = [left_150, right_100];
        let straddling = WindowGeometry {
            x: Some(1460),
            y: Some(100),
            width: 900,
            height: 700,
            maximized: false,
            maximized_monitor_x: None,
            maximized_monitor_y: None,
        };
        let destination = |frame| {
            validate_geometry(straddling, &monitors, Some(right_100), frame, true)
                .unwrap()
                .1
        };
        let settled_frame = (24, 58);
        let initial_dest = destination((16, 39));
        assert_eq!(initial_dest, Some(left_150));
        assert_eq!(
            destination(settled_frame),
            Some(right_100),
            "the fixture must make ordinary validation switch monitors"
        );

        let settled = revalidate_on_destination(
            straddling,
            initial_dest,
            &monitors,
            Some(right_100),
            settled_frame,
            true,
        )
        .unwrap();
        // Whole window, frame included, inside the left display.
        assert_eq!((settled.x, settled.y), (Some(1920 - 924), Some(100)));
        assert_eq!((settled.width, settled.height), (900, 700));
    }

    #[test]
    fn close_requested_flushes_bound_tracker_before_debounce_for_relaunch() -> anyhow::Result<()> {
        use slint::platform::{
            Platform, WindowAdapter, WindowEvent as SlintWindowEvent,
            software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        };

        struct TestDisplay(Rc<MinimalSoftwareWindow>);
        impl Platform for TestDisplay {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }

        let dir = tempfile::tempdir()?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let _ = slint::platform::set_platform(Box::new(TestDisplay(window.clone())));
        let ui = MainWindow::new()?;
        let tracker = bind(&ui, dir.path().to_path_buf());
        // Install the real production on_close_requested callback from main.rs (#382 F11).
        crate::bind_close_requested(&ui, tracker.clone());
        tracker.tracking.set(true);
        let geom = WindowGeometry {
            x: Some(360),
            y: Some(180),
            width: 960,
            height: 640,
            maximized: false,
            maximized_monitor_x: None,
            maximized_monitor_y: None,
        };
        *tracker.current.borrow_mut() = Some(geom);

        // Dispatch CloseRequested through the production close handler before the 500ms debounce fires.
        let _ = ui
            .window()
            .dispatch_event_with_result(SlintWindowEvent::CloseRequested);
        assert_eq!(load_geometry(dir.path()), Some(geom));

        // Relaunch with the same home and run startup restore clamping onto a 1920x1040 monitor.
        let ui2 = MainWindow::new()?;
        let relaunched = bind(&ui2, dir.path().to_path_buf());
        let monitor = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            scale_factor: 1.0,
        };
        let saved = relaunched
            .current
            .borrow()
            .expect("the closed window's geometry");
        let restored = relaunched
            .apply_validated(&ui2, saved, &[monitor], Some(monitor), (0, 0), true, 1.0)
            .unwrap();
        assert_eq!(restored.target_monitor, Some(monitor));
        assert_eq!(restored.geometry, geom);
        assert!(!restored.dpi_changing);
        assert_eq!(ui2.window().size(), slint::PhysicalSize::new(960, 640));
        Ok(())
    }
}
