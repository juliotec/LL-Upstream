//! Tell players whose graphics card runs without Resizable BAR (Smart Access Memory) that turning it on in the BIOS
//! can help, where their PC supports it.
//!
//! Without it the processor reaches only a window of about 256 MB of a separate card's memory, and Longshot can run
//! much slower: a Radeon RX 6700 XT ran at 18 to 47 FPS without it, and held its 60 FPS cap with it. The rule is the
//! game's own (`gpu/vk/vk_main.cpp`, the `resizable BAR` of its `vk: policy: facts` log line), read from the same
//! Vulkan enumeration as the driver banner. A dismissal is kept for that card only.
use crate::{MainWindow, ResizableBar, home};
use ash::vk;
use serde_json::json;
use slint::{ComponentHandle, Weak};
use std::path::{Path, PathBuf};

/// The cards the player dismissed the banner for, as "vendor:device".
const DISMISSED: &str = "dismissedResizableBar";

fn dismissed(root: &Path) -> Vec<String> {
    home::settings(root).unwrap_or_default()[DISMISSED]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str().map(str::to_owned))
        .collect()
}

/// What the banner needs of one GPU the Vulkan loader lists.
#[derive(Clone, Debug, Default)]
pub(super) struct Card {
    /// A separate card. Integrated GPUs share the main memory: Resizable BAR means nothing to them.
    discrete: bool,
    /// The game can run on it: it needs Vulkan 1.3, the driver banner lists 1.2 too.
    supported: bool,
    /// The processor reaches only a small window of its memory.
    restricted: bool,
    /// "vendor:device", what a dismissal remembers.
    key: String,
}

impl Card {
    pub(super) fn new(
        kind: vk::PhysicalDeviceType,
        api_version: u32,
        vendor: u32,
        device: u32,
        heaps: &[vk::MemoryHeap],
        types: &[vk::MemoryType],
    ) -> Self {
        Self {
            discrete: kind == vk::PhysicalDeviceType::DISCRETE_GPU,
            supported: api_version >= vk::API_VERSION_1_3,
            restricted: restricted(heaps, types),
            key: format!("{vendor:04x}:{device:04x}"),
        }
    }
}

/// Whether none of a card's memory types is both on the card (DEVICE_LOCAL) and reachable by the processor
/// (HOST_VISIBLE) on its largest device-local heap: without Resizable BAR the drivers put that kind on a heap of its
/// own of about 256 MB. A card without a device-local heap is not called restricted.
fn restricted(heaps: &[vk::MemoryHeap], types: &[vk::MemoryType]) -> bool {
    let Some(vram) = heaps
        .iter()
        .enumerate()
        .filter(|(_, heap)| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
        .max_by_key(|(_, heap)| heap.size)
        .map(|(index, _)| index as u32)
    else {
        return false;
    };
    let both = vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE;
    !types
        .iter()
        .any(|t| t.heap_index == vram && t.property_flags.contains(both))
}

/// The card to warn about: a separate card the game can run on, without Resizable BAR, and only when no other such
/// card has it. The launcher can't tell which card the game will choose, so a PC with one card that has it is never
/// warned.
fn warn(cards: &[Card]) -> Option<&Card> {
    let mut discrete = cards
        .iter()
        .filter(|c| c.discrete && c.supported)
        .peekable();
    discrete.peek()?;
    let mut restricted = None;
    for card in discrete {
        if !card.restricted {
            return None;
        }
        restricted.get_or_insert(card);
    }
    restricted
}

/// Offer the banner for these cards (from the driver check's enumeration, on its thread), unless it was dismissed.
pub(super) fn offer(weak: &Weak<MainWindow>, root: &Path, cards: &[Card]) {
    #[cfg(debug_assertions)]
    let fake = std::env::var_os("LONGSHOT_FAKE_RESIZABLE_BAR_OFF").map(|_| Card {
        discrete: true,
        supported: true,
        restricted: true,
        key: "0000:0000".into(),
    });
    #[cfg(not(debug_assertions))]
    let fake: Option<Card> = None;
    let Some(card) = fake.as_ref().or_else(|| warn(cards)) else {
        return;
    };
    if dismissed(root).contains(&card.key) {
        return;
    }
    let key = card.key.clone();
    let _ = weak.upgrade_in_event_loop(move |ui| {
        let state = ui.global::<ResizableBar>();
        state.set_key(key.into());
        state.set_offered(true);
    });
}

/// Keep a dismissal, as the driver banner keeps its own.
pub(super) fn bind(ui: &MainWindow, root: PathBuf) {
    let weak = ui.as_weak();
    ui.global::<ResizableBar>().on_dismiss(move || {
        let key = weak
            .upgrade()
            .map(|ui| ui.global::<ResizableBar>().get_key().to_string())
            .unwrap_or_default();
        // A setting that cannot be saved only means the banner returns next time.
        let mut keys = dismissed(&root);
        if !keys.contains(&key) {
            keys.push(key);
        }
        let _ = home::patch_settings(&root, &json!({ DISMISSED: keys }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic layouts: sizes chosen for the tests, shaped as the drivers report them.
    const MB: u64 = 1 << 20;
    const LOCAL: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::DEVICE_LOCAL;
    const HOST: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
        vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw()
            | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw(),
    );
    const BOTH: vk::MemoryPropertyFlags =
        vk::MemoryPropertyFlags::from_raw(LOCAL.as_raw() | HOST.as_raw());

    fn heap(size: u64, device_local: bool) -> vk::MemoryHeap {
        vk::MemoryHeap {
            size,
            flags: if device_local {
                vk::MemoryHeapFlags::DEVICE_LOCAL
            } else {
                vk::MemoryHeapFlags::empty()
            },
        }
    }

    fn kind(heap_index: u32, flags: vk::MemoryPropertyFlags) -> vk::MemoryType {
        vk::MemoryType {
            property_flags: flags,
            heap_index,
        }
    }

    /// A separate card whose processor-visible memory is a small heap of its own: no Resizable BAR.
    fn windowed() -> (Vec<vk::MemoryHeap>, Vec<vk::MemoryType>) {
        let heaps = vec![
            heap(8192 * MB, true),
            heap(16384 * MB, false),
            heap(256 * MB, true),
        ];
        let types = vec![kind(0, LOCAL), kind(1, HOST), kind(2, BOTH)];
        (heaps, types)
    }

    /// A separate card whose whole memory the processor reaches: Resizable BAR on.
    fn whole() -> (Vec<vk::MemoryHeap>, Vec<vk::MemoryType>) {
        let heaps = vec![heap(8192 * MB, true), heap(16384 * MB, false)];
        let types = vec![kind(0, LOCAL), kind(1, HOST), kind(0, BOTH)];
        (heaps, types)
    }

    fn card(
        kind: vk::PhysicalDeviceType,
        device: u32,
        layout: &(Vec<vk::MemoryHeap>, Vec<vk::MemoryType>),
    ) -> Card {
        Card::new(
            kind,
            vk::API_VERSION_1_3,
            0x1234,
            device,
            &layout.0,
            &layout.1,
        )
    }

    const DISCRETE: vk::PhysicalDeviceType = vk::PhysicalDeviceType::DISCRETE_GPU;

    #[test]
    fn a_small_window_on_a_heap_of_its_own_is_restricted() {
        let (heaps, types) = windowed();
        assert!(restricted(&heaps, &types));
        // The same with the window's heap listed before the system memory.
        let heaps = [
            heap(8192 * MB, true),
            heap(224 * MB, true),
            heap(16384 * MB, false),
        ];
        let types = [kind(0, LOCAL), kind(2, HOST), kind(1, BOTH)];
        assert!(restricted(&heaps, &types));
    }

    #[test]
    fn the_whole_card_reachable_is_not_restricted() {
        let (heaps, types) = whole();
        assert!(!restricted(&heaps, &types));
    }

    #[test]
    fn no_device_local_heap_is_not_restricted() {
        assert!(!restricted(&[heap(16384 * MB, false)], &[kind(0, HOST)]));
    }

    #[test]
    fn one_separate_card_without_it_is_warned_about() {
        let cards = [card(DISCRETE, 7, &windowed())];
        assert_eq!(warn(&cards).map(|c| c.key.as_str()), Some("1234:0007"));
    }

    #[test]
    fn integrated_and_software_devices_are_never_warned_about() {
        // An APU's layout has no processor-visible type on its device-local heap either.
        let apu = (
            vec![heap(512 * MB, true), heap(16384 * MB, false)],
            vec![kind(0, LOCAL), kind(1, HOST)],
        );
        assert!(warn(&[card(vk::PhysicalDeviceType::INTEGRATED_GPU, 1, &apu)]).is_none());
        assert!(warn(&[card(vk::PhysicalDeviceType::CPU, 2, &windowed())]).is_none());
        assert!(warn(&[]).is_none());
    }

    #[test]
    fn a_separate_card_with_it_beside_one_without_is_not_warned_about() {
        // The game may run on either: the launcher can't tell which, so it stays quiet.
        let cards = [card(DISCRETE, 1, &windowed()), card(DISCRETE, 2, &whole())];
        assert!(warn(&cards).is_none());
        let cards = [card(DISCRETE, 2, &whole()), card(DISCRETE, 1, &windowed())];
        assert!(warn(&cards).is_none());
    }

    #[test]
    fn an_integrated_gpu_beside_a_restricted_card_still_warns() {
        let apu = (
            vec![heap(512 * MB, true), heap(16384 * MB, false)],
            vec![kind(0, LOCAL), kind(1, HOST)],
        );
        let cards = [
            card(vk::PhysicalDeviceType::INTEGRATED_GPU, 1, &apu),
            card(DISCRETE, 2, &windowed()),
        ];
        assert_eq!(warn(&cards).map(|c| c.key.as_str()), Some("1234:0002"));
    }

    #[test]
    fn a_card_below_vulkan_1_3_is_ignored() {
        let old = |layout: &(Vec<vk::MemoryHeap>, Vec<vk::MemoryType>)| {
            let api = vk::make_api_version(0, 1, 2, 0);
            Card::new(DISCRETE, api, 0x1234, 1, &layout.0, &layout.1)
        };
        // The game can't run on it, so its memory says nothing, with Resizable BAR or without.
        assert!(warn(&[old(&windowed())]).is_none());
        let cards = [old(&whole()), card(DISCRETE, 2, &windowed())];
        assert_eq!(warn(&cards).map(|c| c.key.as_str()), Some("1234:0002"));
    }
}
