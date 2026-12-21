//! Tell players whose graphics driver is old how to update it.
//!
//! The GPUs come from the Vulkan loader itself, and only the one the game renders on is looked at
//! (`game_gpu`), so a driver that is not in use, such as the processor graphics' beside a card, is
//! never reported. Each platform decides what "old" means for its drivers and what to tell the
//! player (`linux`: Mesa and NVIDIA, `windows`: NVIDIA, AMD and Intel). A dismissal is kept for
//! that driver release only.
use crate::{DriverStep, GraphicsDriver, MainWindow, home};
use ash::{Entry, vk};
use serde_json::json;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{path::PathBuf, thread};

#[cfg(target_os = "linux")]
mod linux;
mod resizable_bar;
#[cfg(any(windows, test))]
mod windows;

/// The releases the player dismissed, newest last. (The first version kept only one, in `dismissedGraphicsDriver`.)
const DISMISSED: &str = "dismissedGraphicsDrivers";
const DISMISSED_FIRST: &str = "dismissedGraphicsDriver";

fn dismissed(root: &std::path::Path) -> Vec<String> {
    let settings = home::settings(root).unwrap_or_default();
    let mut keys: Vec<String> = settings[DISMISSED]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str().map(str::to_owned))
        .collect();
    keys.extend(settings[DISMISSED_FIRST].as_str().map(str::to_owned));
    keys
}

/// A GPU the Vulkan loader found, with what its driver says of itself.
struct Gpu {
    /// The PCI vendor: 0x10de NVIDIA, 0x1002 AMD, 0x8086 Intel. Only Windows asks.
    #[cfg_attr(not(windows), allow(dead_code))]
    vendor: u32,
    /// The PCI device, which tells one card of a vendor from another. Only Windows asks.
    #[cfg_attr(not(windows), allow(dead_code))]
    device: u32,
    /// Whether it is NVIDIA's own driver. Only Linux asks.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    nvidia_proprietary: bool,
    /// "Mesa 25.0.7-0ubuntu0.24.04.2", or "570.153.02" for NVIDIA's own driver. Only Linux asks.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    info: String,
    /// What the game's choice reads (`game_gpu`): a card, the processor's graphics or another kind.
    kind: vk::PhysicalDeviceType,
    /// The Vulkan version and the driver's own version number, also for `game_gpu`.
    api_version: u32,
    driver_version: u32,
    /// What the Resizable BAR banner reads (`resizable_bar`): a separate card, and whether the processor reaches only
    /// a small window of its memory.
    bar: resizable_bar::Card,
}

/// One part of the instructions. The text is translated by the dialog.
struct Step {
    title: &'static str,
    note: &'static str,
    command: String,
    undo: String,
}

/// What to show the player.
struct Report {
    /// "Mesa 25.0", as the player would say it.
    name: String,
    /// What a dismissal remembers.
    key: String,
    /// The player's system, "Ubuntu 24.04 LTS".
    system: String,
    steps: Vec<Step>,
}

/// A debug build's made-up driver for the driver banner (`LONGSHOT_FAKE_GRAPHICS_DRIVER`): the Resizable BAR banner
/// still reads the real cards.
#[cfg(all(debug_assertions, target_os = "linux"))]
fn fake_drivers() -> Option<Vec<Gpu>> {
    // "Mesa 24.0" or "NVIDIA 535.183.01".
    let fake = std::env::var_os("LONGSHOT_FAKE_GRAPHICS_DRIVER")?;
    let fake = fake.to_string_lossy();
    let nvidia = fake.strip_prefix("NVIDIA ");
    Some(vec![Gpu {
        vendor: 0,
        device: 0,
        nvidia_proprietary: nvidia.is_some(),
        info: nvidia.unwrap_or(&fake).to_owned(),
        kind: vk::PhysicalDeviceType::DISCRETE_GPU,
        api_version: vk::API_VERSION_1_3,
        driver_version: 0,
        bar: resizable_bar::Card::default(),
    }])
}
#[cfg(not(all(debug_assertions, target_os = "linux")))]
fn fake_drivers() -> Option<Vec<Gpu>> {
    None
}

/// Every GPU the Vulkan loader hands the game: none when there is no loader. One enumeration serves both banners.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn gpus() -> Vec<Gpu> {
    // The loader is optional. No device or window is created; the instance outlives every handle read.
    unsafe {
        let Ok(entry) = Entry::load() else {
            return Vec::new();
        };
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let config = vk::InstanceCreateInfo::default().application_info(&app);
        let Ok(instance) = entry.create_instance(&config, None) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for device in instance.enumerate_physical_devices().unwrap_or_default() {
            let mut driver = vk::PhysicalDeviceDriverProperties::default();
            let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
            instance.get_physical_device_properties2(device, &mut props);
            let props = props.properties;
            // A Vulkan 1.2 device is needed to ask for its driver; the software rasterizer is not a GPU.
            if props.api_version < vk::API_VERSION_1_2
                || props.device_type == vk::PhysicalDeviceType::CPU
            {
                continue;
            }
            let memory = instance.get_physical_device_memory_properties(device);
            found.push(Gpu {
                bar: resizable_bar::Card::new(
                    props.device_type,
                    props.api_version,
                    props.vendor_id,
                    props.device_id,
                    memory.memory_heaps_as_slice(),
                    memory.memory_types_as_slice(),
                ),
                vendor: props.vendor_id,
                device: props.device_id,
                nvidia_proprietary: driver.driver_id == vk::DriverId::NVIDIA_PROPRIETARY,
                kind: props.device_type,
                api_version: props.api_version,
                driver_version: props.driver_version,
                info: driver
                    .driver_info_as_c_str()
                    .ok()
                    .and_then(|info| info.to_str().ok())
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
        instance.destroy_instance(None);
        found
    }
}

/// The GPU the game renders on when its GPU row is on Auto, by Longshot's own rule (`pick_device` in
/// `gpu/vk/vk_main.cpp`): a Vulkan 1.3 GPU, a card over the processor's graphics, then the newer driver, the first
/// listed on a tie. On a desktop with Ryzen graphics beside an NVIDIA card that is the card, so the Radeon driver
/// beside it is nobody's concern; a PC or handheld with only processor graphics has that GPU. With no Vulkan 1.3 GPU
/// (an old driver can be why) the same order still names the likeliest one.
fn game_gpu(gpus: &[Gpu]) -> Option<&Gpu> {
    // (`max_by_key` keeps the last of equal keys; reversed, the first listed, as the game does)
    gpus.iter().rev().max_by_key(|gpu| {
        (
            gpu.api_version >= vk::API_VERSION_1_3,
            gpu.kind == vk::PhysicalDeviceType::DISCRETE_GPU,
            gpu.kind == vk::PhysicalDeviceType::INTEGRATED_GPU,
            gpu.driver_version,
        )
    })
}

/// The GPUs whose driver the banner looks at, in turn: the one the game renders on (`game_gpu`), then, when that is
/// not a card, a card the game passed over for lacking Vulkan 1.3. An old driver can be why a card lacks it, and
/// updating that driver is what puts the game on the card. The game's own GPU comes first, so a card whose driver can't
/// be updated (a Kepler card on NVIDIA's 470, which Linux never reports) never hides the old driver of the GPU in use.
fn banner_gpus(gpus: &[Gpu]) -> Vec<&Gpu> {
    let card = |gpu: &&Gpu| gpu.kind == vk::PhysicalDeviceType::DISCRETE_GPU;
    let Some(game) = game_gpu(gpus) else {
        return Vec::new();
    };
    // (Beside a game GPU that is not a card, every card lacks Vulkan 1.3: the game would have taken it otherwise.)
    let held_back = (!card(&game))
        .then(|| {
            gpus.iter()
                .rev()
                .filter(card)
                .max_by_key(|gpu| gpu.driver_version)
        })
        .flatten();
    std::iter::once(game).chain(held_back).collect()
}

#[cfg(target_os = "linux")]
fn find(gpu: &Gpu, dismissed: &[&str]) -> Option<Report> {
    linux::find(gpu, chrono::Local::now().date_naive(), dismissed)
}
#[cfg(windows)]
fn find(gpu: &Gpu, dismissed: &[&str]) -> Option<Report> {
    windows::find(gpu, chrono::Local::now().date_naive(), dismissed)
}
#[cfg(not(any(windows, target_os = "linux")))]
fn find(_: &Gpu, _: &[&str]) -> Option<Report> {
    None
}

/// Slint takes a font's name, not "monospace": the first of these this PC has.
fn mono_family() -> String {
    use slint::fontique_012::shared_collection;
    const NAMES: [&str; 9] = [
        "Cascadia Mono",
        "Consolas",
        "JetBrains Mono",
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Noto Sans Mono",
        "Menlo",
        "SF Mono",
        "Courier New",
    ];
    let mut fonts = shared_collection();
    NAMES
        .into_iter()
        .find(|name| fonts.family_by_name(name).is_some())
        .unwrap_or("monospace")
        .to_owned()
}

pub fn bind(ui: &MainWindow, root: PathBuf) {
    ui.global::<crate::Typography>()
        .set_mono_family(mono_family().into());
    let weak = ui.as_weak();
    let settings_root = root.clone();
    ui.global::<GraphicsDriver>().on_dismiss(move || {
        let key = weak
            .upgrade()
            .map(|ui| ui.global::<GraphicsDriver>().get_key())
            .unwrap_or_default();
        // A setting that cannot be saved only means the banner returns next time.
        let mut keys = dismissed(&settings_root);
        if !keys.contains(&key.to_string()) {
            keys.push(key.to_string());
        }
        let _ = home::patch_settings(&settings_root, &json!({ DISMISSED: keys }));
    });
    resizable_bar::bind(ui, root.clone());
    let weak = ui.as_weak();
    thread::spawn(move || {
        let gpus = gpus();
        resizable_bar::offer(
            &weak,
            &root,
            &gpus.iter().map(|g| g.bar.clone()).collect::<Vec<_>>(),
        );
        let dismissed = dismissed(&root);
        let dismissed: Vec<&str> = dismissed.iter().map(String::as_str).collect();
        let fake = fake_drivers();
        let Some(report) = banner_gpus(fake.as_deref().unwrap_or(&gpus))
            .into_iter()
            .find_map(|gpu| find(gpu, &dismissed))
        else {
            return;
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            let state = ui.global::<GraphicsDriver>();
            state.set_name(report.name.into());
            state.set_key(report.key.into());
            state.set_system(report.system.into());
            state.set_steps(ModelRc::new(VecModel::from(
                report
                    .steps
                    .into_iter()
                    .map(|s| DriverStep {
                        title: s.title.into(),
                        note: s.note.into(),
                        command: s.command.into(),
                        undo: s.undo.into(),
                    })
                    .collect::<Vec<_>>(),
            )));
            state.set_offered(true);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GPU of `vendor` (its PCI id) and `kind`, with Vulkan 1.3 and driver version 1.
    pub(super) fn gpu(vendor: u32, kind: vk::PhysicalDeviceType) -> Gpu {
        Gpu {
            vendor,
            device: 1,
            nvidia_proprietary: false,
            info: String::new(),
            kind,
            api_version: vk::API_VERSION_1_3,
            driver_version: 1,
            bar: Default::default(),
        }
    }
    pub(super) const CARD: vk::PhysicalDeviceType = vk::PhysicalDeviceType::DISCRETE_GPU;
    pub(super) const BUILT_IN: vk::PhysicalDeviceType = vk::PhysicalDeviceType::INTEGRATED_GPU;
    const NVIDIA: u32 = 0x10de;
    const AMD: u32 = 0x1002;

    /// A card of `vendor` whose driver gives it only Vulkan 1.2.
    pub(super) fn below_1_3(vendor: u32) -> Gpu {
        let mut card = gpu(vendor, CARD);
        card.api_version = vk::API_VERSION_1_2;
        card
    }

    #[test]
    fn the_banner_looks_at_the_game_gpu_then_a_card_held_below_vulkan_1_3() {
        let vendors = |gpus: &[Gpu]| {
            banner_gpus(gpus)
                .into_iter()
                .map(|g| g.vendor)
                .collect::<Vec<_>>()
        };
        // The game on a card: that card only, never the processor graphics beside it.
        assert_eq!(vendors(&[gpu(AMD, BUILT_IN), gpu(NVIDIA, CARD)]), [NVIDIA]);
        // Only processor graphics: that one.
        assert_eq!(vendors(&[gpu(AMD, BUILT_IN)]), [AMD]);
        // The game on processor graphics beside a card it passed over: the processor graphics first, then the card,
        // in either order.
        assert_eq!(
            vendors(&[gpu(AMD, BUILT_IN), below_1_3(NVIDIA)]),
            [AMD, NVIDIA]
        );
        assert_eq!(
            vendors(&[below_1_3(NVIDIA), gpu(AMD, BUILT_IN)]),
            [AMD, NVIDIA]
        );
        // A card with Vulkan 1.3 beside one without: the game's card only.
        assert_eq!(vendors(&[below_1_3(NVIDIA), gpu(AMD, CARD)]), [AMD]);
        assert!(vendors(&[]).is_empty());
    }

    #[test]
    fn the_game_renders_on_the_card_not_the_processor_graphics() {
        let vendor = |gpus: &[Gpu]| game_gpu(gpus).map(|g| g.vendor);
        // Ryzen graphics listed first, beside an NVIDIA card: the card, whatever the order.
        assert_eq!(
            vendor(&[gpu(AMD, BUILT_IN), gpu(NVIDIA, CARD)]),
            Some(NVIDIA)
        );
        assert_eq!(
            vendor(&[gpu(NVIDIA, CARD), gpu(AMD, BUILT_IN)]),
            Some(NVIDIA)
        );
        // Only processor graphics (a laptop or handheld): that one.
        assert_eq!(vendor(&[gpu(AMD, BUILT_IN)]), Some(AMD));
        assert_eq!(vendor(&[]), None);
        // A card below Vulkan 1.3 is not one the game takes while another GPU has it, in either order.
        assert_eq!(vendor(&[gpu(AMD, BUILT_IN), below_1_3(NVIDIA)]), Some(AMD));
        assert_eq!(vendor(&[below_1_3(NVIDIA), gpu(AMD, BUILT_IN)]), Some(AMD));
        // With no Vulkan 1.3 GPU at all, the card still comes first.
        let mut old_built_in = gpu(AMD, BUILT_IN);
        old_built_in.api_version = vk::API_VERSION_1_2;
        assert_eq!(vendor(&[old_built_in, below_1_3(NVIDIA)]), Some(NVIDIA));
        // Between two cards, the one with Vulkan 1.3, in either order.
        assert_eq!(vendor(&[below_1_3(NVIDIA), gpu(AMD, CARD)]), Some(AMD));
        assert_eq!(vendor(&[gpu(AMD, CARD), below_1_3(NVIDIA)]), Some(AMD));
        // The same card listed twice (an AMD laptop's two drivers): the newer driver, in either order.
        let newer = || {
            let mut card = gpu(AMD, CARD);
            card.driver_version = 2;
            card
        };
        let driver = |gpus: &[Gpu]| game_gpu(gpus).map(|g| g.driver_version);
        assert_eq!(driver(&[newer(), gpu(AMD, CARD)]), Some(2));
        assert_eq!(driver(&[gpu(AMD, CARD), newer()]), Some(2));
        // A full tie: the first listed, as the game takes it.
        let mut second = gpu(NVIDIA, CARD);
        second.device = 2;
        assert_eq!(
            game_gpu(&[gpu(NVIDIA, CARD), second]).map(|g| g.device),
            Some(1)
        );
    }
}
