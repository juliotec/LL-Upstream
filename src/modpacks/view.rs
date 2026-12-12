//! Adapt the builder's JSON documents to the launcher's list and one review.
use super::*;
use crate::{PackChoice, PackItem, PackRow, i18n::now as tr, storage};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::io::Read;

pub(super) fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub(super) fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
pub(super) fn names(v: &Value) -> Vec<&str> {
    items(v).iter().filter_map(Value::as_str).collect()
}

type Pixels = SharedPixelBuffer<Rgba8Pixel>;
pub(super) struct Listing {
    data: Value,
    image: Option<Pixels>,
    build: Option<u64>,
    space: String,
}

fn picture(url: &str, size: (u32, u32)) -> Option<Pixels> {
    let mut bytes = Vec::new();
    if url.starts_with("https://") {
        crate::update::open(url)
            .ok()?
            .into_reader()
            .take((4 << 20) + 1)
            .read_to_end(&mut bytes)
            .ok()?;
    } else {
        let path = Path::new(url);
        if !path.is_absolute() || !players::is_file(path) {
            return None;
        }
        std::fs::File::open(path)
            .ok()?
            .take((4 << 20) + 1)
            .read_to_end(&mut bytes)
            .ok()?;
    }
    if bytes.len() > 4 << 20 {
        return None;
    }
    mods::decode_picture(&bytes, size)
}

pub(super) fn listings(root: &Path, doc: &Value, online: bool) -> Result<Vec<Listing>> {
    let rows = doc["packs"]
        .as_array()
        .context("The builder returned an unreadable pack list.")?;
    let sizes = if online {
        None
    } else {
        game::packs::build_sizes(root, rows).ok()
    };
    Ok(rows
        .iter()
        .enumerate()
        .map(|(index, data)| {
            let icon = field(data, "icon");
            let image = if !online && Path::new(icon).is_absolute() {
                picture(icon, (112, 112))
            } else {
                None
            };
            let build = sizes.as_ref().and_then(|values| values[index]);
            let space = if online {
                String::new()
            } else {
                players::current_dir(root)
                    .and_then(|profile| folder(&profile, field(data, "folder")))
                    .and_then(|dir| game::packs::space_warning(root, &dir))
                    .unwrap_or_default()
            };
            Listing {
                data: data.clone(),
                image,
                build,
                space,
            }
        })
        .collect())
}

#[derive(Clone)]
struct Media {
    icon: String,
    screenshots: Vec<String>,
}

thread_local! {
    static MEDIA:RefCell<Vec<Media>>=const {RefCell::new(Vec::new())};
}

pub(super) fn cache_media(rows: &[Listing]) {
    MEDIA.with_borrow_mut(|list| {
        *list = rows
            .iter()
            .map(|r| Media {
                icon: field(&r.data, "icon").into(),
                screenshots: names(&r.data["screenshots"])
                    .into_iter()
                    .filter(|s| s.starts_with("https://"))
                    .take(8)
                    .map(str::to_owned)
                    .collect(),
            })
            .collect()
    });
}

// A slow host should not delay the search results. Download only the selected
// pack's screenshots, and discard late answers from an earlier search.
pub(super) fn preview_media(ui: &MainWindow) {
    let p = ui.global::<Packs>();
    let request = p.get_request();
    let index = p.get_index() as usize;
    let Some(media) = MEDIA.with_borrow(|rows| rows.get(index).cloned()) else {
        return;
    };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let icon = if media.icon.starts_with("https://") {
            picture(&media.icon, (112, 112))
        } else {
            None
        };
        let images = media
            .screenshots
            .iter()
            .filter_map(|url| picture(url, (640, 400)))
            .collect::<Vec<_>>();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let p = ui.global::<Packs>();
            if request != p.get_request() {
                return;
            }
            let model_rows = p.get_results();
            if let Some(mut row) = model_rows.row_data(index) {
                row.icon = icon.map(Image::from_rgba8).unwrap_or_default();
                row.pictures = model(images.into_iter().map(Image::from_rgba8).collect());
                model_rows.set_row_data(index, row);
            }
        });
    });
}

fn mod_detail(m: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(v) = m["version"].as_str() {
        parts.push(v.to_owned())
    }
    if m["on"] == false {
        parts.push(tr("Off"));
    }
    if m["code"] == true {
        parts.push(tr("Built into the game"));
    }
    if m["code_unknown"] == true {
        parts.push(tr("May include code and require a rebuild"));
    }
    if m["unsafe"] == true {
        parts.push(tr("Unsafe tier"));
    }
    if m["bundled"].is_string() {
        parts.push(tr("Bundled"));
    }
    for (key, label) in [
        ("permissions", tr("Required")),
        ("optional_permissions", tr("Optional")),
        ("new_permissions", tr("New")),
    ] {
        let permissions = names(&m[key]);
        if !permissions.is_empty() {
            parts.push(format!("{label} · {}", permissions.join(", ")));
        }
    }
    parts.join(" · ")
}

pub(super) fn row(listing: Listing) -> PackRow {
    let Listing {
        data,
        image,
        build,
        space,
    } = listing;
    let online = data["folder"].is_null();
    let release = if online {
        items(&data["releases"])
            .iter()
            .find(|r| r["version"] == data["version"])
            .unwrap_or(&data["releases"][0])
    } else {
        &data["origin"]
    };
    let source = if online {
        field(&data, "source")
    } else {
        field(release, "source")
    };
    let id = if online {
        field(&data, "id")
    } else {
        field(release, "id")
    };
    let members = if data["mods"].is_array() {
        items(&data["mods"])
    } else {
        items(&release["mods"])
    };
    let mods: Vec<_> = members
        .iter()
        .map(|m| {
            let key = field(m, "id");
            PackItem {
                id: key.into(),
                detail: mod_detail(m).into(),
                link: if m["path"].is_string() || m["repo"].is_string() {
                    Default::default()
                } else {
                    format!("https://longshot-mods.magicbean.dev/mods/{key}/").into()
                },
            }
        })
        .collect();
    let version = field(release, "version");
    let mut detail = vec![
        if version.is_empty() {
            tr("My pack")
        } else {
            version.into()
        },
        format!("{} · {}", tr("Mods"), mods.len()),
    ];
    if let Some(date) = data["played"].as_str().and_then(|s| s.get(..10)) {
        detail.push(tr("Played {0}").replace("{0}", date));
    }
    if online {
        detail.push(format!("Longshot {}", field(release, "longshot")));
    }
    let mut warnings = Vec::new();
    if !space.is_empty() {
        warnings.push(space);
    }
    if data["withdrawn"] == true || release["withdrawn"] == true {
        warnings.push(tr("Withdrawn release"));
    }
    for doc in [&data, release] {
        if !items(&doc["withdrawn_mods"]).is_empty() {
            warnings.push(format!(
                "{} · {}",
                tr("Withdrawn mods"),
                names(&doc["withdrawn_mods"]).join(", ")
            ));
        }
    }
    if data["fits"] == false {
        warnings.push(field(&data, "reason").to_owned());
    }
    let mut size = data["size"]
        .as_u64()
        .map(storage::format_size)
        .unwrap_or_default();
    if let Some(bytes) = build {
        size.push_str(&format!(
            " · {}",
            tr("{0} shared build").replace("{0}", &storage::format_size(bytes))
        ));
    }
    PackRow {
        folder: field(&data, "folder").into(),
        name: field(&data, "name").into(),
        id: id.into(),
        source: source.into(),
        version: version.into(),
        detail: detail.join(" · ").into(),
        summary: field(&data, "summary").into(),
        description: field(&data, "description").into(),
        longshot: field(if online { release } else { &data }, "longshot").into(),
        update: field(&data, "update").into(),
        customised: data["customised"] == true,
        warning: warnings.join("\n").into(),
        saves: data["saves"].as_i64().unwrap_or(0) as i32,
        size: size.into(),
        mods: model(mods),
        manual: members
            .iter()
            .filter(|m| m["path"].is_string())
            .map(|m| field(m, "id"))
            .collect::<Vec<_>>()
            .join(", ")
            .into(),
        icon: image.map(Image::from_rgba8).unwrap_or_default(),
        pictures: Default::default(),
    }
}

pub(super) fn resulting_list(doc: &Value) -> String {
    let mut lines = vec![tr("After installation")];
    for m in items(&doc["resulting_mods"]) {
        let id = field(m, "id");
        let state = if m["on"] == true { tr("On") } else { tr("Off") };
        let local =
            if m["path"].is_string() || !items(&doc["mods"]).iter().any(|p| field(p, "id") == id) {
                format!(" · {}", tr("Local"))
            } else {
                String::new()
            };
        let version = field(m, "version");
        lines.push(format!(
            "{state} · {id}{}{version}{local}",
            if version.is_empty() { "" } else { " " }
        ));
    }
    for id in names(&doc["missing"]) {
        lines.push(format!("{} · {id}", tr("Missing")));
    }
    lines.join("\n")
}

pub(super) fn review(ui: &MainWindow, plan: &Plan) {
    let p = ui.global::<Packs>();
    let doc = &plan.document;
    p.set_title(format!("{} · {}", field(doc, "name"), field(doc, "version")).into());
    p.set_existing(!plan.copy_only && !items(&doc["existing"]).is_empty());
    p.set_mode(
        if plan.pack.is_empty() {
            "plan"
        } else {
            "update"
        }
        .into(),
    );
    p.set_offer_backup(!plan.pack.is_empty() && !items(&doc["removed"]).is_empty());
    let mut lines = vec![];
    if !plan.pack.is_empty() {
        lines.push(tr("Updating {0}").replace("{0}", &plan.pack));
    } else if !items(&doc["existing"]).is_empty() {
        lines.push(tr("Install a separate copy with its own saves."));
    }
    if !field(doc, "description").is_empty() {
        lines.push(field(doc, "description").to_owned());
    }
    if !field(doc, "longshot").is_empty() {
        lines.push(format!("Longshot {}", field(doc, "longshot")));
    }
    for (key, label) in [
        ("added", tr("Added")),
        ("removed", tr("Removed")),
        ("moved", tr("Moved")),
        ("withdrawn_mods", tr("Withdrawn")),
        ("conflicts", tr("Conflicts")),
        ("unmet_dependencies", tr("Warning · Unmet dependencies")),
    ] {
        let names = names(&doc[key]);
        if !names.is_empty() {
            lines.push(format!("{label} · {}", names.join(", ")));
        }
    }
    if doc["rebuild"] == true {
        lines.push(tr("The game will be rebuilt."));
    }
    if p.get_offer_backup() {
        lines.push(tr("Some saves may depend on removed mods."));
    }
    if doc["withdrawn"] == true {
        lines.push(tr("This release was withdrawn."));
    }
    lines.push(resulting_list(doc));
    lines.push(tr("Mods requested by this release"));
    for m in items(&doc["mods"]) {
        let mut review = m.clone();
        if plan.pack.is_empty() {
            review["new_permissions"] = Value::Null;
        } else if m["code_changed"] == true {
            lines.push(tr("Code changed for {0}").replace("{0}", field(m, "id")));
        }
        lines.push(format!("{}\n{}", field(m, "id"), mod_detail(&review)));
    }
    lines.push(tr("No code or permissions will be trusted automatically."));
    let conflicts = names(&doc["conflicts"])
        .into_iter()
        .chain(plan.kept.iter().map(String::as_str))
        .collect::<BTreeSet<_>>();
    if !conflicts.is_empty() {
        lines.push(tr(
            "Changing a choice opens another review before the update.",
        ));
    }
    let mut choices = conflicts
        .into_iter()
        .map(|id| PackChoice {
            id: id.into(),
            label: tr("Keep my version of {0}").replace("{0}", id).into(),
            checked: plan.kept.contains(id),
        })
        .collect::<Vec<_>>();
    if plan.copy && items(&doc["existing"]).len() > 1 {
        for folder in names(&doc["existing"]) {
            choices.push(PackChoice {
                id: format!("#{folder}").into(),
                label: tr("Review an update for {0}").replace("{0}", folder).into(),
                checked: false,
            });
        }
    }
    for (url, key) in plan.sources() {
        choices.push(PackChoice {
            id: url.into(),
            label: tr("Add source {0}\nKey {1}")
                .replace("{1}", key)
                .replace("{0}", url)
                .into(),
            checked: false,
        });
    }
    if !plan.sources().is_empty() {
        lines.push(tr(
            "Adding a source opens another review. Declining it leaves its mods out.",
        ));
    }
    p.set_choices(model(choices));
    p.set_review(lines.join("\n\n").into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_code_is_flagged_even_before_a_download() {
        let pin = serde_json::json!({"version": "1.0.0", "code_unknown": true});
        assert!(mod_detail(&pin).contains(&tr("May include code and require a rebuild")));
        assert_eq!(
            mod_detail(&serde_json::json!({"version": "1.0.0"})),
            "1.0.0"
        );
    }
}
