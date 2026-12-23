//! The pictures of GameBanana's mods, at the addresses the builder gives (its `search`'s `preview`, its `details`'
//! `pictures`): only on GameBanana's own image host. Workers only fetch and decode images. Slint changes its model on
//! the UI thread.
use crate::{MainWindow, Mods};
use image::ImageReader;
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer};
use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::Duration,
};
use url::Url;

const IMAGE_HOST: &str = "images.gamebanana.com";
const WORKERS: usize = 3;
static NEXT_BATCH: AtomicI32 = AtomicI32::new(1);
type Pixels = SharedPixelBuffer<Rgba8Pixel>;

fn agent(timeout: Duration) -> Option<ureq::Agent> {
    let proxy = crate::proxy::current().ok()?;
    let agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .proxy(proxy)
        .timeout_global(Some(timeout))
        .build()
        .into();
    Some(agent)
}

/// A picture the launcher may fetch: on GameBanana's image host, over HTTPS, nothing else in its address.
pub(super) fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str() == Some(IMAGE_HOST)
        && url.path().starts_with("/img/")
}

fn fetch(agent: &ureq::Agent, url: &Url) -> Option<Pixels> {
    if !allowed(url) {
        return None;
    }
    let mut reply = agent.get(url.as_str()).call().ok()?;
    if reply.status() != 200 {
        return None;
    }
    let bytes = reply
        .body_mut()
        .with_config()
        .limit(2 << 20)
        .read_to_vec()
        .ok()?;
    decode(&bytes, (640, 360))
}

/// A preview fetched on its own (a mod installed before the list's picture came).
pub(super) fn picture(url: &Url) -> Option<Pixels> {
    fetch(&agent(Duration::from_secs(8))?, url)
}

pub(crate) fn decode(bytes: &[u8], (width, height): (u32, u32)) -> Option<Pixels> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 << 20);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let rgba = if decoded.width() > width || decoded.height() > height {
        decoded.thumbnail(width, height).into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    Some(Pixels::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

/// A batch shares the current results page's previews with the details panel.
pub(super) struct Batch {
    id: i32,
    targets: Vec<(usize, Url)>,
    decoded: Arc<Mutex<Vec<Option<Pixels>>>>,
    started: AtomicBool,
}

impl Batch {
    pub(super) fn new(urls: impl IntoIterator<Item = Option<Url>>) -> Self {
        let urls: Vec<_> = urls.into_iter().collect();
        Self {
            id: NEXT_BATCH.fetch_add(1, Ordering::Relaxed),
            decoded: Arc::new(Mutex::new(vec![None; urls.len()])),
            targets: urls
                .into_iter()
                .enumerate()
                .filter_map(|(i, url)| url.map(|url| (i, url)))
                .collect(),
            started: AtomicBool::new(false),
        }
    }

    /// The batch for a longer list: the rows already shown keep their pictures; the new rows' are fetched, and so are
    /// the earlier ones still missing (this batch's workers stop once it is replaced).
    pub(super) fn extended(&self, more: impl IntoIterator<Item = Option<Url>>) -> Self {
        let mut decoded = self
            .decoded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let start = decoded.len();
        let more: Vec<_> = more.into_iter().collect();
        let missing = self
            .targets
            .iter()
            .filter(|(index, _)| decoded.get(*index).is_some_and(Option::is_none))
            .cloned()
            .collect::<Vec<_>>();
        decoded.resize(start + more.len(), None);
        Self {
            id: NEXT_BATCH.fetch_add(1, Ordering::Relaxed),
            decoded: Arc::new(Mutex::new(decoded)),
            targets: missing
                .into_iter()
                .chain(
                    more.into_iter()
                        .enumerate()
                        .filter_map(|(i, url)| url.map(|url| (start + i, url))),
                )
                .collect(),
            started: AtomicBool::new(false),
        }
    }

    /// Row `index`'s picture, when it has come.
    pub(super) fn decoded(&self, index: usize) -> Option<Pixels> {
        self.decoded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(index)
            .cloned()
            .flatten()
    }

    pub(super) fn paint(&self, ui: &MainWindow) {
        let mods = ui.global::<Mods>();
        if mods.get_online_preview_batch() == self.id {
            return;
        }
        let images = self
            .decoded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|px| px.clone().map(Image::from_rgba8).unwrap_or_default())
            .collect::<Vec<_>>();
        mods.set_online_previews(ModelRc::from(images.as_slice()));
        mods.set_online_preview_batch(self.id);
        if self.started.swap(true, Ordering::Relaxed) {
            return;
        }
        let lanes = WORKERS.min(self.targets.len());
        for lane in 0..lanes {
            let targets = self
                .targets
                .iter()
                .skip(lane)
                .step_by(lanes)
                .cloned()
                .collect::<Vec<_>>();
            let weak_ui = ui.as_weak();
            let decoded = Arc::downgrade(&self.decoded);
            let id = self.id;
            std::thread::spawn(move || {
                let Some(agent) = agent(Duration::from_secs(8)) else {
                    return;
                };
                for (index, url) in targets {
                    // Paging away drops the batch and leaves the rest of these requests unstarted.
                    if decoded.strong_count() == 0 {
                        break;
                    }
                    let Some(pixels) = fetch(&agent, &url) else {
                        continue;
                    };
                    let Some(cache) = decoded.upgrade() else {
                        break;
                    };
                    cache.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(pixels.clone());
                    let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                        let mods = ui.global::<Mods>();
                        if mods.get_online_preview_batch() == id {
                            mods.get_online_previews()
                                .set_row_data(index, Image::from_rgba8(pixels));
                        }
                    });
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gamebanana_pictures_are_fetched() {
        let check = |url| allowed(&Url::parse(url).unwrap());
        assert!(check("https://images.gamebanana.com/img/ss/mods/a.jpg"));
        assert!(!check("http://images.gamebanana.com/img/ss/mods/a.jpg"));
        assert!(!check("https://images.gamebanana.com:444/img/a.jpg"));
        assert!(!check("https://images.gamebanana.com/other/a.jpg"));
        assert!(!check("https://images.gamebanana.com/img/a.jpg?x=1"));
        assert!(!check("https://example.com/img/a.jpg"));
        assert!(!check("https://me@images.gamebanana.com/img/a.jpg"));
    }

    #[test]
    fn raster_previews_decode_and_other_responses_are_ignored() -> anyhow::Result<()> {
        use image::{ExtendedColorType, ImageEncoder as _, codecs::png::PngEncoder};
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(&[255, 0, 0, 255], 1, 1, ExtendedColorType::Rgba8)?;
        let pixels = decode(&png, (640, 360)).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (1, 1));
        assert!(decode(b"<html>not a preview</html>", (640, 360)).is_none());
        Ok(())
    }
}
