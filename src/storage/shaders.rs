//! Shader artifacts written by Longshot and its builder, including application-specific driver caches.
mod driver;
use super::{
    Protected, Protection, field_path,
    reclaim::{self, direct},
};
use crate::{game, players};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) const ACTION: &str = "shader-cache";

pub(super) const GAME_FILES: &[&str] = &[
    "longshot_programs.bin",
    "longshot_programs.idx",
    "longshot_programs.zst.bin",
    "longshot_programs.zst.idx",
    // The shader store the program cache was written with, and the cache a game keeps for another store
    // (Longshot's gpu/vk/vk_progcache.cpp).
    "longshot_shader_store_ref.txt",
    "longshot_programs.fallback.bin",
    "longshot_programs.fallback.idx",
    "longshot_module_ids.bin",
    "longshot_pipelines.bin",
    "longshot_pipelines.bin.predicted",
    "longshot_pipelines.bin.predicted_keys",
    "longshot_pipelines.bin.built",
    "longshot_computes.bin",
    "longshot_compute_variants.bin",
    "longshot_pipeline_states.bin",
    "longshot_pipeline_states_v1.bin",
    "longshot_prepared.bin",
    "longshot_vk_pipelines.bin",
    "longshot_vk_pipelines.stamp",
    "longshot_vk_pipelines.base",
    "longshot_textures_drawn.bin",
    "longshot_fsr4_pipelines.bin",
];

#[derive(Debug, Clone, Copy, Ord, PartialOrd, PartialEq, Eq)]
pub(super) enum Kind {
    Global { instance: bool },
    Builder,
    Instance,
    Prompts,
    Driver(driver::Layout),
}

pub(super) struct Cache {
    pub path: PathBuf,
    pub label: String,
    pub shared: bool,
    kinds: BTreeSet<Kind>,
}

/// The OS-wide default may still be shared by stable or standalone games.
pub(super) fn shared_store(path: PathBuf) -> Option<Cache> {
    (direct(&path) && players::is_dir(&path)).then(|| Cache {
        path: path.canonicalize().unwrap_or(path),
        label: "Shared shader store".into(),
        shared: true,
        kinds: BTreeSet::from([Kind::Global { instance: false }]),
    })
}

fn children(dir: &Path) -> Result<Vec<PathBuf>> {
    Ok(fs::read_dir(dir)?
        .map(|entry| Ok(entry?.path()))
        .collect::<std::io::Result<_>>()?)
}

fn register(
    rows: &mut BTreeMap<PathBuf, Cache>,
    path: &Path,
    kind: Kind,
    label: &str,
) -> Result<()> {
    if !direct(path) || (!matches!(kind, Kind::Driver(_)) && !players::is_dir(path)) {
        return Ok(());
    }
    let path = path.canonicalize()?;
    let cache = rows.entry(path.clone()).or_insert_with(|| Cache {
        path,
        label: String::new(),
        shared: false,
        kinds: BTreeSet::new(),
    });
    if cache.kinds.insert(kind) {
        if !cache.label.is_empty() {
            cache.label.push_str(" + ");
        }
        cache.label.push_str(label);
    }
    Ok(())
}

pub(super) fn locations(root: &Path, work: &Path, global: Option<&Path>) -> Result<Vec<Cache>> {
    let mut by_path = BTreeMap::<PathBuf, Cache>::new();
    if let Some(path) = global {
        register(
            &mut by_path,
            path,
            Kind::Global { instance: false },
            "Global shader store",
        )?;
    }
    register(
        &mut by_path,
        &work.join("longshot-builder/shaders"),
        Kind::Builder,
        "Builder shader cache",
    )?;
    let mut builds_with_games = Vec::new();
    let registry = game::registry::view(root)?;
    let versions = game::managed_folders(root)?;
    for row in registry["builds"].as_array().into_iter().flatten() {
        let Some(folder) = field_path(row, "folder") else {
            continue;
        };
        let Some(version) = folder.parent().and_then(Path::parent) else {
            continue;
        };
        if folder.parent() == Some(version.join("builds").as_path())
            && versions.iter().any(|path| path == version)
        {
            let name = row["name"]
                .as_str()
                .or(row["version"].as_str())
                .unwrap_or_else(|| {
                    version
                        .file_name()
                        .unwrap_or_default()
                        .to_str()
                        .unwrap_or("Game")
                });
            let builds = version.join("builds");
            if !direct(&builds) || !players::is_dir(&builds) {
                continue;
            }
            for output in children(&builds)? {
                if !players::is_dir(&output) {
                    continue;
                }
                let title = if output == folder {
                    name.to_owned()
                } else if players::is_file(&output.join("longshot_version.txt")) {
                    // Profiles with code mods have a distinct builder-produced game folder.
                    format!(
                        "{name} · {}",
                        output.file_name().unwrap_or_default().to_string_lossy()
                    )
                } else {
                    continue;
                };
                for (subdir, kind, what) in [
                    ("cache", Kind::Instance, "Game shader cache"),
                    ("cache/prompts", Kind::Prompts, "Button prompts"),
                ] {
                    let label = format!("{what} · {title}");
                    register(&mut by_path, &output.join(subdir), kind, &label)?;
                }
                builds_with_games.push(output);
            }
        }
    }
    driver::discover(root, work, &builds_with_games, &mut by_path)?;
    Ok(by_path.into_values().collect())
}

fn header(path: &Path) -> Option<[u8; 16]> {
    let mut head = [0; 16];
    if !players::is_file(path) {
        return None;
    }
    fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    Some(head)
}

// The store's formats (Longshot's gpu/vk/spirv_pack.h): each pair's names and the version in
// its headers. Format 2 keeps its blobs compressed, under names of its own, so one folder can
// hold both: builds from before it still read format 1's.
const STORE_FORMATS: [(&str, &str, u32); 2] = [
    ("spirv.pack", "spirv.idx", 1),
    ("spirv.zpack", "spirv.zidx", 2),
];

// One format's pack and index, when their headers are Longshot's and of one generation.
fn store_pair(folder: &Path, pack: &str, idx: &str, version: u32) -> Option<[PathBuf; 2]> {
    let (pack, idx) = (folder.join(pack), folder.join(idx));
    let (p, i) = (header(&pack)?, header(&idx)?);
    (&p[..4] == b"LSPK"
        && &i[..4] == b"LSPI"
        && p[4..8] == version.to_le_bytes()
        && p[8..12] != [0; 4]
        && p[4..12] == i[4..12])
        .then_some([pack, idx])
}

// LONGSHOT_SHADER_STORE can point anywhere. The embedded magic, version and
// shared generation identify Longshot's pairs even in a directory of unrelated files.
fn store_files(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = STORE_FORMATS
        .iter()
        .filter_map(|&(pack, idx, version)| store_pair(folder, pack, idx, version))
        .flatten()
        .collect();
    if files.is_empty() {
        return Ok(files);
    }
    // The prepared program caches beside a store keep format 1's names in both formats.
    for file in children(folder)? {
        let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some((kind, stamp)) = name.split_once(".programs-") else {
            continue;
        };
        if !matches!(kind, "spirv.pack" | "spirv.idx") || stamp.len() != 16 {
            continue;
        }
        let Ok(stamp) = u64::from_str_radix(stamp, 16) else {
            continue;
        };
        if let Some(h) = header(&file)
            && h[8..16] == stamp.to_le_bytes()
            && match kind {
                "spirv.pack" => matches!(&h[..4], b"HSP1" | b"HSP2"),
                _ => &h[..4] == b"HPIX",
            }
        {
            files.push(file);
        }
    }
    Ok(files)
}

// A pack is recognizable only with a matching index. Before removing the index,
// leave a zero-byte receipt in the launcher's own home for this exact pack.
// The receipt cannot supply a path or make other files in a custom store eligible.
fn retry_marker(root: &Path, pack: &Path, file: &reclaim::File, head: [u8; 16]) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(pack.as_os_str().as_encoded_bytes());
    hash.update(file.identity.0.to_le_bytes());
    hash.update(file.identity.1.to_le_bytes());
    hash.update(file.len.to_le_bytes());
    hash.update(
        file.modified
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
            .to_le_bytes(),
    );
    hash.update(head);
    Ok(root.join(format!(".shader-retry-{:x}", hash.finalize())))
}

fn retry_packs(root: &Path, folder: &Path) -> Result<Vec<PathBuf>> {
    let mut packs = Vec::new();
    for (pack, index, version) in STORE_FORMATS {
        let path = folder.join(pack);
        if !matches!(folder.join(index).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            continue;
        }
        let Some(head) = header(&path) else { continue };
        if &head[..4] != b"LSPK" || head[4..8] != version.to_le_bytes() || head[8..12] == [0; 4] {
            continue;
        }
        let path = path.canonicalize()?;
        if let Some(file) =
            reclaim::File::capture(&path, &path.symlink_metadata()?, ACTION, folder, None)?
            && players::is_file(&retry_marker(root, &path, &file, head)?)
        {
            packs.push(path);
        }
    }
    Ok(packs)
}

fn is_game_cache(name: &str) -> bool {
    let name = name.strip_suffix(".part").unwrap_or(name);
    GAME_FILES.contains(&name)
        || matches!(
            name,
            "longshot_pipelines_drawn.bin"
                | "longshot_prepared_key.txt"
                | "reshade_vulkan.bin"
                | XESS
                | ASTC
        )
        || name
            .strip_prefix("longshot_vk_pipelines_play_")
            .and_then(|n| n.strip_suffix(".bin"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

// Only well-formed receipts below the builder's exact directory. Keep unknown
// files even inside a managed cache.
fn receipt(path: &Path) -> Result<bool> {
    let Some(key) = path.file_name().and_then(|n| n.to_str()) else {
        return Ok(false);
    };
    let (key, sizes) = key.strip_suffix(".grown").map_or((key, 2), |key| (key, 4));
    // The builder appends a nonzero store revision before the optional .grown.
    let key = match key.split_once('.') {
        Some((key, revision))
            if revision
                .parse::<u32>()
                .is_ok_and(|n| n != 0 && n.to_string() == revision) =>
        {
            key
        }
        Some(_) => return Ok(false),
        None => key,
    };
    let digest = |s: &str| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit());
    if !digest(key) {
        return Ok(false);
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || crate::fsx::is_link(&meta) || meta.len() > 256 {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(257).read_to_end(&mut bytes)?;
    Ok(bytes.len() <= 256
        && std::str::from_utf8(&bytes).is_ok_and(|data| {
            let mut words = data.split_whitespace();
            words.next().is_some_and(digest)
                && (0..sizes).all(|_| words.next().is_some_and(|s| s.parse::<u64>().is_ok()))
                && words.next().is_none()
        }))
}

fn game_files(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<_> = children(folder)?
        .into_iter()
        .filter(|p| {
            players::is_file(p)
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(is_game_cache)
        })
        .collect();
    let receipts = folder.join("longshot_preparations");
    collect_receipts(&receipts, &mut files).context(ReceiptScan)?;
    Ok(files)
}

// What Longshot writes in cache/prompts (its host/prompts.c): the patched game files, their keys and what a mod's
// layouts held. By exact name, so a copy someone keeps beside them stays: a name a new build adds goes here too.
const PROMPT_FILES: [&str; 15] = [
    "Common.blarc.key",
    "Common.blarc.zs",
    "Common.bntx.zs",
    "Common.guide.blarc.key",
    "Common.guide.blarc.zs",
    "Common.guide.bntx.zs",
    "Common.guide.key",
    "Common.key",
    "Common.mod.blarc.base",
    "Common.mod.blarc.key",
    "Common.mod.blarc.zs",
    "External.bfotf.zs",
    "SystemGuide.sarc.zs",
    "rsizetable.mod.zs",
    "rsizetable.zs",
];

// Those files, and a write of one that was cut short. The next start makes the ones it needs again.
fn prompt_files(folder: &Path) -> Result<Vec<PathBuf>> {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let ours = |name: &str| match name.strip_prefix(".zs-") {
        Some(rest) => rest
            .strip_suffix(".new")
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(process, stamp)| number(process) && number(stamp)),
        None => {
            let unfinished = [".new", ".tmp"]
                .iter()
                .find_map(|end| name.strip_suffix(end))
                .filter(|name| name.ends_with(".zs"));
            PROMPT_FILES.contains(&unfinished.unwrap_or(name))
        }
    };
    Ok(children(folder)?
        .into_iter()
        .filter(|p| players::is_file(p) && p.file_name().and_then(|s| s.to_str()).is_some_and(ours))
        .collect())
}

// Keep unrelated unavailable rows local to their category. An unreadable
// preparation record, however, must stop a bulk review from omitting it.
#[derive(Debug)]
pub(super) struct ReceiptScan;

impl std::fmt::Display for ReceiptScan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Could not read shader preparation records.")
    }
}

fn collect_receipts(receipts: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    match fs::symlink_metadata(receipts) {
        Ok(meta) if meta.is_dir() && !crate::fsx::is_link(&meta) => {
            for path in children(receipts)? {
                if receipt(&path)
                    .with_context(|| format!("Could not check {}.", crate::home::display(&path)))?
                {
                    files.push(path);
                }
            }
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    Ok(())
}

// Newer builders also share XeSS pipelines by Vulkan device identity
// (vendor, device and UUID, 24 bytes). No other file below xess/ is ours.
fn xess_files(driver: &Path) -> Result<Vec<PathBuf>> {
    let root = driver.join("xess");
    let mut files = Vec::new();
    if players::is_dir(&root) {
        for dir in children(&root)? {
            if players::is_dir(&dir)
                && dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|id| id.len() == 48 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                && players::is_file(&dir.join(XESS))
            {
                files.push(dir.join(XESS));
            }
        }
    }
    Ok(files)
}

impl Cache {
    fn files(&self, root: &Path) -> Result<BTreeMap<PathBuf, Kind>> {
        let mut files = BTreeMap::new();
        for kind in &self.kinds {
            let mut add = |paths: Vec<PathBuf>| files.extend(paths.into_iter().map(|p| (p, *kind)));
            match kind {
                Kind::Driver(layout) => add(driver::files(&self.path, *layout)?),
                Kind::Global { .. } => {
                    let instance = self.kinds.contains(&Kind::Instance);
                    let mut paths = store_files(&self.path)?;
                    if !self.shared {
                        paths.extend(retry_packs(root, &self.path)?);
                    }
                    files.extend(paths.into_iter().map(|p| (p, Kind::Global { instance })));
                }
                Kind::Instance => add(game_files(&self.path)?),
                Kind::Prompts => add(prompt_files(&self.path)?),
                Kind::Builder => {
                    for stamp in children(&self.path)? {
                        if !players::is_dir(&stamp)
                            || !stamp.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                                s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric())
                            })
                        {
                            continue;
                        }
                        for driver in children(&stamp)? {
                            if players::is_dir(&driver)
                                && driver
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .is_some_and(|s| {
                                        s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
                                    })
                            {
                                add(game_files(&driver)?);
                                add(xess_files(&driver)?);
                            }
                        }
                    }
                }
            }
        }
        Ok(files)
    }
}

/// Files approved in the review. Recheck their identities and every location before
/// removing anything, including when a single drive out of several was shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    targets: BTreeMap<PathBuf, Target>,
    drive: Option<PathBuf>,
}

// A custom SPIR-V store can share a directory with a driver cache. Retain
// the kind per file so each selection uses the right policy and locks.
type Target = BTreeMap<PathBuf, (Kind, reclaim::File, PathBuf)>;

#[derive(Clone, Copy, Default)]
pub(crate) struct Options {
    pub keep_learning: bool,
    pub textures: bool,
    pub driver: bool,
}

impl Options {
    fn includes(self, file: &Path, kind: Kind) -> bool {
        if matches!(kind, Kind::Driver(_)) {
            return self.driver;
        }
        let key = name(file);
        (!self.keep_learning || !learned(key)) && (self.textures || key != ASTC)
    }
}

/// One dialog owns one snapshot of its drive and folders. A background
/// measurement can replace the Storage screen without changing this scope.
#[derive(Default)]
pub(crate) struct Review {
    scope: Plan,
    selection: Option<Options>,
}

impl Review {
    pub(crate) fn begin(&mut self, scope: Plan) -> (bool, bool, bool) {
        self.scope = scope;
        self.selection = None;
        self.scope.available()
    }

    pub(crate) fn preview(&mut self, options: Options) -> (String, String) {
        let summary = self.scope.summary_for(options);
        self.selection = (!summary.0.is_empty()).then_some(options);
        summary
    }

    pub(crate) fn finish(self) -> Option<(Plan, Options)> {
        let options = self.selection?;
        Some((self.scope.selected(options), options))
    }
}

impl Plan {
    fn record(&mut self, cache: &Cache, files: &BTreeMap<PathBuf, Kind>) -> Result<&Target> {
        let mut target = Target::new();
        for (file, kind) in files {
            let meta = fs::symlink_metadata(file)?;
            ensure!(
                meta.is_file() && !crate::fsx::is_link(&meta),
                "A shader file is linked."
            );
            let reviewed = reclaim::File::capture(file, &meta, ACTION, &cache.path, None)?
                .context("Could not identify a shader file.")?;
            // A Linux mount inside the cache can put even siblings on different volumes.
            let file = file.canonicalize()?;
            let drive = super::drives::canonical_volume(&file)
                .context("Could not identify the shader cache drive.")?;
            target.insert(file, (*kind, reviewed, drive));
        }
        let entry = self.targets.entry(cache.path.clone()).or_default();
        *entry = target;
        Ok(entry)
    }

    pub(super) fn measure(
        &mut self,
        root: &Path,
        cache: &Cache,
        measured: &mut super::Measured,
    ) -> Result<BTreeMap<PathBuf, u64>> {
        let files = cache.files(root)?;
        let target = self.record(cache, &files)?;
        let mut sizes = BTreeMap::new();
        for (file, (_, _, drive)) in target {
            let bytes = sizes.entry(drive.clone()).or_insert(0_u64);
            *bytes = bytes.saturating_add(measured.size(file)?);
        }
        if cache.shared || files.is_empty() {
            self.targets.remove(&cache.path);
        }
        Ok(sizes)
    }

    pub(super) fn scoped(&self, rows: &[super::Row], drive: Option<&Path>, folder: &str) -> Self {
        let mut scope = Self {
            drive: drive.map(Path::to_owned),
            ..Self::default()
        };
        for row in rows {
            if row.cache == Some(ACTION)
                && (folder.is_empty() || row.path.to_str() == Some(folder))
                && let Some(target) = self.targets.get(&row.path)
            {
                let files = target
                    .iter()
                    .filter(|(_, (_, _, volume))| drive.is_none_or(|d| d == volume))
                    .map(|(path, entry)| (path.clone(), entry.clone()))
                    .collect();
                scope.targets.insert(row.path.clone(), files);
            }
        }
        scope
    }

    pub(crate) fn available(&self) -> (bool, bool, bool) {
        let mut flags = (false, false, false);
        for target in self.targets.values() {
            for (path, (kind, _, _)) in target {
                flags.2 |= matches!(kind, Kind::Driver(_));
                flags.0 |= learned(name(path));
                flags.1 |= name(path) == ASTC;
            }
        }
        flags
    }

    /// Nothing but button prompts: the review says neither shader nor pipeline.
    pub(crate) fn only_prompts(&self) -> bool {
        let mut kinds = self.targets.values().flat_map(BTreeMap::values).peekable();
        kinds.peek().is_some() && kinds.all(|(kind, _, _)| *kind == Kind::Prompts)
    }

    fn selected(mut self, options: Options) -> Self {
        self.targets.retain(|_, target| {
            target.retain(|file, (kind, _, _)| options.includes(file, *kind));
            !target.is_empty()
        });
        self
    }

    #[cfg(test)]
    pub(crate) fn summary(&self) -> (String, String) {
        self.summary_for(Options {
            textures: true,
            driver: true,
            ..Default::default()
        })
    }

    fn summary_for(&self, options: Options) -> (String, String) {
        let mut links = BTreeMap::new();
        let mut bytes = 0;
        let mut lines = Vec::new();
        for (path, target) in &self.targets {
            let mut size = 0;
            let mut included = false;
            for (file, (kind, f, _)) in target {
                if !options.includes(file, *kind) {
                    continue;
                }
                included = true;
                // Removing just one of several hard links frees no space.
                if f.identity.2 > 1 {
                    let count = links.entry(f.identity).or_insert(0_u64);
                    *count += 1;
                    if *count != f.identity.2 {
                        continue;
                    }
                }
                size += f.len;
            }
            if !included {
                continue;
            }
            bytes += size;
            lines.push(format!(
                "{}  ·  {}",
                super::format_size(size),
                crate::home::display(path)
            ));
        }
        (
            if lines.is_empty() {
                String::new()
            } else {
                super::format_size(bytes)
            },
            lines.join("\n"),
        )
    }

    fn verify(
        &self,
        root: &Path,
        work: &Path,
        global: Option<&Path>,
        options: Options,
    ) -> Result<()> {
        let mut current = Self::default();
        for cache in locations(root, work, global)? {
            if self.targets.contains_key(&cache.path) && !cache.shared {
                current.record(&cache, &cache.files(root)?)?;
            }
        }
        self.verify_selection(current.selected(options))
    }

    fn verify_selection(&self, mut current: Self) -> Result<()> {
        if let Some(drive) = &self.drive {
            // Check the fresh scan before dropping other volumes. A mount at
            // longshot_preparations can separate receipts from their payload.
            // Different stamps and devices under one builder root are independent.
            for target in current.targets.values_mut() {
                let excluded: BTreeSet<_> = target
                    .iter()
                    .filter(|(path, (_, _, volume))| volume != drive && preparation(path))
                    .filter_map(|(path, _)| cache_folder(path))
                    .collect();
                if !excluded.is_empty() {
                    ensure!(
                        !target.iter().any(|(path, (_, _, volume))| {
                            volume == drive
                                && !preparation(path)
                                && cache_folder(path).is_some_and(|dir| excluded.contains(dir))
                        }),
                        "{}",
                        super::SPLIT_PREPARATION
                    );
                }
                target.retain(|_, (_, _, volume)| volume == drive);
            }
            current.drive.clone_from(&self.drive);
        }
        ensure!(
            current == *self,
            "The shader cache changed. Refresh Storage and try again."
        );
        Ok(())
    }
}

fn name(path: &Path) -> &str {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    name.strip_suffix(".part").unwrap_or(name)
}

const ASTC: &str = "longshot_astc_kinds.bin";
const XESS: &str = "longshot_xess_pipelines.bin";

fn learned(name: &str) -> bool {
    matches!(
        name,
        "longshot_pipelines.bin"
            | "longshot_pipelines_drawn.bin"
            | "longshot_pipeline_states.bin"
            | "longshot_pipeline_states_v1.bin"
            | "longshot_computes.bin"
            | "longshot_compute_variants.bin"
    )
}

type Removal<'a> = (&'a Path, &'a reclaim::File);

fn remove_pair(
    root: &Path,
    (pack, file): Removal<'_>,
    index: Option<Removal<'_>>,
    mut remove: impl FnMut(&Path, &reclaim::File) -> Result<()>,
) -> Result<()> {
    let head = header(pack).context("Could not read the shader pack.")?;
    let marker = retry_marker(root, pack, file, head)?;
    if index.is_some() {
        match fs::File::create_new(&marker) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let meta = marker.symlink_metadata()?;
    ensure!(
        direct(&marker) && meta.is_file() && meta.len() == 0,
        "Invalid shader cleanup receipt."
    );
    let proof = reclaim::File::capture(&marker, &meta, ACTION, root, None)?
        .context("Could not identify the shader cleanup receipt.")?;
    let marker = marker.canonicalize()?;
    if let Some((path, index)) = index
        && let Err(error) = remove(path, index)
    {
        // The pair is still intact, so it needs no recovery marker.
        let _ = reclaim::remove_reviewed(&marker, &proof);
        return Err(error);
    }
    // On failure, leave the receipt for the next measurement, even after restart.
    remove(pack, file)?;
    reclaim::remove_reviewed(&marker, &proof)
}

fn receipt_folder(folder: &Path) -> bool {
    folder
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("longshot_preparations"))
}

fn preparation(file: &Path) -> bool {
    file.parent().is_some_and(receipt_folder)
        || matches!(
            name(file),
            "longshot_prepared_key.txt" | "longshot_prepared.bin"
        )
}

pub(super) fn clear_reviewed(
    root: &Path,
    work: &Path,
    global: Option<&Path>,
    plan: &Plan,
    options: Options,
) -> Result<()> {
    plan.verify(root, work, global, options)?;
    let protected = Protected::gather(root, Protection::Cache)?;
    let instances = Protected::gather(root, Protection::ShaderInstance)?;
    let mut lock_paths = BTreeSet::new();
    let mut preparations = BTreeMap::new();
    let mut pairs = [(None, None); STORE_FORMATS.len()];
    let mut files = BTreeMap::new();
    let mut driver_files = BTreeMap::new();
    for (folder, target) in &plan.targets {
        for (file, (kind, reviewed, _)) in target {
            let guard = if matches!(
                kind,
                Kind::Instance | Kind::Prompts | Kind::Global { instance: true }
            ) {
                &instances
            } else {
                &protected
            };
            ensure!(
                direct(file) && !guard.blocks(file, None, None),
                "A shader file is linked or overlaps protected player data."
            );
            if matches!(kind, Kind::Driver(_)) {
                driver_files
                    .entry(reviewed.identity)
                    .or_insert_with(Vec::new)
                    .push((file, reviewed));
                continue;
            } else if matches!(kind, Kind::Global { .. }) {
                lock_paths.insert(folder.join("spirv.lock"));
                let entry = (file.as_path(), reviewed);
                if let Some(pos) = STORE_FORMATS
                    .iter()
                    .position(|(pack, _, _)| name(file).eq_ignore_ascii_case(pack))
                {
                    pairs[pos].0 = Some(entry);
                    continue;
                }
                if let Some(pos) = STORE_FORMATS
                    .iter()
                    .position(|(_, index, _)| name(file).eq_ignore_ascii_case(index))
                {
                    pairs[pos].1 = Some(entry);
                    continue;
                }
            } else if *kind == Kind::Prompts {
                // The game holds it while its System Guide comes from these files.
                lock_paths.insert(folder.join("SystemGuide.lock"));
            } else if name(file) == XESS {
                lock_paths.insert(file.with_file_name("longshot_xess_pipelines.bin.lock"));
            } else if let Some(dir) = cache_folder(file) {
                for lock in [
                    "longshot_programs.bin.lock",
                    "longshot_programs.zst.bin.lock",
                    "longshot_programs.fallback.bin.lock",
                ] {
                    lock_paths.insert(dir.join(lock));
                }
            }
            if preparation(file) {
                preparations.insert(file, reviewed);
            } else {
                files.insert(file, reviewed);
            }
        }
    }
    for ((_, index_name, _), (pack, index)) in STORE_FORMATS.iter().zip(&pairs) {
        if pack.is_some() != index.is_some() {
            ensure!(pack.is_some_and(|(path, _)| matches!(path.with_file_name(index_name).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)), "Select all drives to clear this shader store.");
        }
    }
    let mut locks = Vec::new();
    for lock in lock_paths {
        let file = match fs::File::create_new(&lock) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                ensure!(
                    direct(&lock) && players::is_file(&lock),
                    "The shader cache lock is linked."
                );
                fs::OpenOptions::new().read(true).write(true).open(lock)?
            }
            Err(error) => return Err(error.into()),
        };
        locks.push(
            crate::home::FileLease::try_acquire(file, crate::fsx::LockMode::Exclusive)
                .context("The shader cache is busy.")?,
        );
    }
    plan.verify(root, work, global, options)?;
    // Detect busy drivers before deleting anything. Reacquire one identity
    // at a time for removal, keeping all its aliases under the same lock.
    // A large driver cache must not require one open handle per entry.
    for (identity, aliases) in &driver_files {
        drop(driver::hold(aliases[0].0, *identity)?);
    }
    // No compiled data may disappear while an old completion record could
    // still certify it. Invalidate the entire reviewed set before any payload.
    for (file, reviewed) in preparations {
        reclaim::remove_reviewed(file, reviewed)?;
    }
    for (identity, aliases) in driver_files {
        let _lock = driver::hold(aliases[0].0, identity)?;
        for (file, reviewed) in aliases {
            reclaim::remove_reviewed(file, reviewed)?;
        }
    }
    for (file, reviewed) in files {
        reclaim::remove_reviewed(file, reviewed)?;
    }
    // Program sidecars require a recognizable store, so remove both pairs last.
    for (pack, index) in pairs {
        if let Some(pack) = pack {
            remove_pair(root, pack, index, reclaim::remove_reviewed)?;
        }
    }
    Ok(())
}

fn cache_folder(path: &Path) -> Option<&Path> {
    let folder = path.parent()?;
    if receipt_folder(folder) {
        folder.parent()
    } else {
        Some(folder)
    }
}

#[cfg(test)]
fn clear(root: &Path, work: &Path, global: Option<&Path>, reviewed: &Path) -> Result<()> {
    let reviewed = reviewed.canonicalize()?;
    let cache = locations(root, work, global)?
        .into_iter()
        .find(|c| c.path == reviewed)
        .context("The shader cache location changed.")?;
    let mut plan = Plan::default();
    plan.record(&cache, &cache.files(root)?)?;
    clear_reviewed(
        root,
        work,
        global,
        &plan.selected(Options::default()),
        Options::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home;
    use serde_json::json;

    pub(super) fn store_pair(folder: &Path) -> Result<()> {
        fs::create_dir_all(folder)?;
        for (name, magic) in [("spirv.pack", b"LSPK"), ("spirv.idx", b"LSPI")] {
            let mut head = vec![0; 16];
            head[..4].copy_from_slice(magic);
            head[4..8].copy_from_slice(&1_u32.to_le_bytes());
            head[8..12].copy_from_slice(&17_u32.to_le_bytes());
            fs::write(folder.join(name), head)?;
        }
        fs::write(folder.join("spirv.lock"), b"")?;
        Ok(())
    }

    #[test]
    fn previous_global_store_is_reported_but_cannot_be_cleared() -> Result<()> {
        let t = tempfile::tempdir()?;
        let previous = t.path().join("standalone");
        store_pair(&previous)?;
        let row = shared_store(previous.clone()).unwrap();
        assert!(row.shared);
        assert_eq!(row.files(t.path())?.len(), 2);
        let work = t.path().join("work");
        let active = work.join("longshot-builder/shader-store");
        assert!(clear(t.path(), &work, Some(&active), &previous).is_err());
        assert!(previous.join("spirv.pack").is_file());
        Ok(())
    }

    #[test]
    fn custom_global_store_clears_only_identified_files_and_obeys_lock() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let folder = work.join("longshot-builder/shaders");
        store_pair(&folder)?;
        let other = folder.join("spirv.pack.personal");
        fs::write(&other, b"personal")?;
        let actual = folder.canonicalize()?;
        let caches: Vec<_> = locations(t.path(), &work, Some(&folder))?
            .into_iter()
            .filter(|c| c.path == actual)
            .collect();
        assert_eq!(caches.len(), 1);
        assert_eq!(caches[0].kinds.len(), 2);
        let lock = fs::File::open(folder.join("spirv.lock"))?;
        lock.try_lock()?;
        assert!(clear(t.path(), &work, Some(&folder), &folder).is_err());
        assert!(folder.join("spirv.pack").is_file());
        lock.unlock()?;
        drop(lock);
        fs::remove_file(folder.join("spirv.lock"))?;
        clear(t.path(), &work, Some(&folder), &folder)?;
        assert!(folder.join("spirv.lock").is_file());
        assert!(!folder.join("spirv.pack").exists());
        assert_eq!(fs::read(other)?, b"personal");
        fs::write(folder.join("spirv.pack"), b"private document")?;
        clear(t.path(), &work, Some(&folder), &folder)?;
        assert_eq!(fs::read(folder.join("spirv.pack"))?, b"private document");
        Ok(())
    }

    #[test]
    fn interrupted_store_clear_recognizes_only_the_reviewed_survivor() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let store = work.join("longshot-builder/shader-store");
        store_pair(&store)?;
        let folder = store.canonicalize()?;
        let pack = folder.join("spirv.pack");
        let index = folder.join("spirv.idx");
        let capture = |path: &Path| -> Result<_> {
            reclaim::File::capture(path, &path.symlink_metadata()?, ACTION, &folder, None)?
                .context("missing file identity")
        };
        let p = capture(&pack)?;
        let i = capture(&index)?;
        let result = remove_pair(t.path(), (&pack, &p), Some((&index, &i)), |path, file| {
            ensure!(path != pack, "pack busy");
            reclaim::remove_reviewed(path, file)
        });
        assert!(result.is_err() && !index.exists());
        assert_eq!(retry_packs(t.path(), &folder)?, std::slice::from_ref(&pack));
        // A byte-identical replacement has a different identity.
        let saved = folder.join("saved");
        fs::rename(&pack, &saved)?;
        fs::copy(&saved, &pack)?;
        assert!(retry_packs(t.path(), &folder)?.is_empty());
        fs::remove_file(&pack)?;
        fs::rename(saved, &pack)?;
        clear(t.path(), &work, Some(&folder), &folder)?;
        assert!(!pack.exists());
        Ok(())
    }

    #[test]
    fn compressed_store_is_cleared_with_or_without_the_uncompressed_one() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let folder = work.join("longshot-builder/shader-store");
        fs::create_dir_all(&folder)?;
        let write = |name: &str, magic: &[u8], word: u32, rest: u64| {
            let mut head = magic.to_vec();
            head.extend(word.to_le_bytes());
            head.extend(rest.to_le_bytes());
            fs::write(folder.join(name), head)
        };
        let copy = "spirv.pack.programs-00000000000000a1";
        let compressed = || -> std::io::Result<()> {
            write("spirv.zpack", b"LSPK", 2, 17)?;
            write("spirv.zidx", b"LSPI", 2, 17)?;
            write(copy, b"HSP1", 17, 0xa1)
        };
        compressed()?;
        let files = |folder: &Path| -> Result<Vec<String>> {
            let mut names: Vec<_> = store_files(folder)?
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            names.sort();
            Ok(names)
        };
        assert_eq!(files(&folder)?, [copy, "spirv.zidx", "spirv.zpack"]);
        write("spirv.pack", b"LSPK", 1, 18)?;
        write("spirv.idx", b"LSPI", 1, 18)?;
        assert_eq!(
            files(&folder)?,
            ["spirv.idx", "spirv.pack", copy, "spirv.zidx", "spirv.zpack"]
        );
        clear(t.path(), &work, Some(&folder), &folder)?;
        assert!(files(&folder)?.is_empty());
        assert!(!folder.join("spirv.zpack").exists());
        // A version that is not the name's own is not taken for Longshot's.
        write("spirv.zpack", b"LSPK", 1, 17)?;
        write("spirv.zidx", b"LSPI", 1, 17)?;
        assert!(files(&folder)?.is_empty());
        Ok(())
    }

    #[test]
    fn registered_game_and_builder_use_scoped_file_names() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let builder = work.join("longshot-builder/shaders");
        let driver = builder.join("Stamp123/1e2f34567890abcd");
        let build = t.path().join("versions/nightly-42/builds/default");
        let cache = build.join("cache");
        for folder in [&cache, &driver] {
            fs::create_dir_all(folder)?;
            fs::write(folder.join("longshot_programs.bin"), b"generated")?;
            fs::write(folder.join("longshot_pipelines.bin"), b"learned notes")?;
            fs::write(folder.join("save.dat"), b"private")?;
        }
        let builder_exe = if cfg!(windows) {
            "Longshot.exe"
        } else {
            "Longshot.x86_64"
        };
        fs::write(
            t.path().join("versions/nightly-42").join(builder_exe),
            b"fixture",
        )?;
        let outside = t.path().join("private");
        fs::write(&outside, b"untouched")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, cache.join("longshot_prepared.bin"))?;
        let registry = t
            .path()
            .join("versions/nightly-42")
            .join(game::registry::RECORD);
        home::write_json(
            &registry,
            &json!({"format":1,"id":"n","version":"nightly-42","name":"My nightly"}),
        )?;
        assert!(
            locations(t.path(), &work, None)?
                .iter()
                .any(|c| c.label.contains("My nightly"))
        );
        let lock_path = cache.join("longshot_programs.bin.lock");
        fs::write(&lock_path, b"")?;
        let lock = fs::File::open(&lock_path)?;
        lock.try_lock()?;
        assert!(clear(t.path(), &work, None, &cache).is_err());
        lock.unlock()?;
        // A store registered exactly at the game's cache retains its own lock
        // while using the version exception for this directory only.
        store_pair(&cache)?;
        let store_lock = fs::File::open(cache.join("spirv.lock"))?;
        store_lock.try_lock()?;
        assert!(clear(t.path(), &work, Some(&cache), &cache).is_err());
        assert!(cache.join("longshot_programs.bin").exists());
        drop(store_lock);
        clear(t.path(), &work, Some(&cache), &cache)?;
        assert!(!cache.join("spirv.pack").exists());
        let data = build.join("data");
        store_pair(&data)?;
        assert!(clear(t.path(), &work, Some(&data), &data).is_err());
        assert!(data.join("spirv.idx").exists());
        clear(t.path(), &work, None, &builder)?;
        for folder in [&cache, &driver] {
            assert!(!folder.join("longshot_programs.bin").exists());
            assert!(folder.join("save.dat").exists());
            assert!(!folder.join("longshot_pipelines.bin").exists());
        }
        assert_eq!(fs::read(&outside)?, b"untouched");
        fs::write(cache.join("longshot_programs.bin"), b"generated")?;
        fs::remove_file(&registry)?;
        assert!(clear(t.path(), &work, None, &cache).is_err());
        assert!(cache.join("longshot_programs.bin").is_file());
        Ok(())
    }

    #[test]
    fn preview_only_includes_clearable_rows_on_the_selected_drive() -> Result<()> {
        use super::super::{Row, Snapshot};
        let t = tempfile::tempdir()?;
        let mut plan = Plan::default();
        let mut rows = Vec::new();
        for (drive, folder, shared) in [
            ("A", "first", false),
            ("A", "older", true),
            ("B", "second", false),
        ] {
            let path = t.path().join(folder);
            store_pair(&path)?;
            let mut store = shared_store(path).unwrap();
            store.shared = shared;
            if !shared {
                plan.record(&store, &store.files(t.path())?)?;
                for (_, _, volume) in plan.targets.get_mut(&store.path).unwrap().values_mut() {
                    *volume = drive.into();
                }
            }
            rows.push(Row {
                path: store.path,
                drive: Some(drive.into()),
                label: store.label,
                group: "Shader caches",
                bytes: Some(32),
                cache: (!shared).then_some(ACTION),
                removable_version: false,
                unfinished: false,
            });
        }
        let view = Snapshot::new(t.path(), rows, Default::default(), plan);
        let second = t.path().join("second").canonicalize()?;
        assert_eq!(view.shader_plan(0, "").targets.len(), 2);
        let first = view.shader_plan(1, "");
        assert_eq!(first.targets.len(), 1);
        assert!(first.targets.keys().next().unwrap().ends_with("first"));
        assert!(
            view.shader_plan(1, second.to_str().unwrap())
                .targets
                .is_empty()
        );
        assert_eq!(
            view.shader_plan(0, second.to_str().unwrap()).targets.len(),
            1
        );
        // A refresh replaces the displayed selection with All drives while
        // the dialog stays open. A toggle must still use the original scope.
        let mut review = Review::default();
        review.begin(first.clone());
        assert_eq!(review.preview(Options::default()).0, "32 B");
        let refreshed = view.shader_plan(0, "");
        assert_eq!(refreshed.summary().0, "64 B");
        drop(view);
        let options = Options {
            driver: true,
            ..Default::default()
        };
        assert_eq!(review.preview(options).0, "32 B");
        assert_eq!(review.finish().unwrap().0, first);
        Ok(())
    }

    #[test]
    fn one_builder_folder_can_span_two_volumes() -> Result<()> {
        use super::super::{Row, Snapshot};
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let folder = work.join("longshot-builder/shaders");
        let mut rows = Vec::new();
        let mut plan = Plan::default();
        for (drive, size) in [("A", 10), ("B", 3)] {
            let dir = folder.join(drive).join("0123456789abcdef");
            fs::create_dir_all(&dir)?;
            let file = dir.join("longshot_programs.bin");
            fs::File::create(&file)?.set_len(size)?;
            let folder = folder.canonicalize()?;
            let captured =
                reclaim::File::capture(&file, &file.metadata()?, ACTION, &folder, None)?.unwrap();
            plan.targets.entry(folder.clone()).or_default().insert(
                file.canonicalize()?,
                (Kind::Builder, captured, drive.into()),
            );
            rows.push(Row {
                path: folder,
                drive: Some(drive.into()),
                label: "Builder shader cache".into(),
                group: "Shader caches",
                bytes: Some(size),
                cache: Some(ACTION),
                removable_version: false,
                unfinished: false,
            });
        }
        let view = Snapshot::new(t.path(), rows, Default::default(), plan);
        assert_eq!(view.selected(0).len(), 1);
        assert_eq!(view.selected(0)[0].bytes, Some(13));
        assert_eq!(view.shader_plan(0, "").summary().0, "13 B");
        assert_eq!(view.shader_plan(1, "").summary().0, "10 B");
        assert_eq!(
            view.shader_plan(2, folder.canonicalize()?.to_str().unwrap())
                .summary()
                .0,
            "3 B"
        );
        assert!(view.shader_plan(99, "").summary().0.is_empty());
        Ok(())
    }

    #[test]
    fn a_split_preparation_requires_all_drives_only_for_its_own_cache() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let builder = work.join("longshot-builder/shaders");
        let dir = builder.join("Stamp/0123456789abcdef");
        let sibling = builder.join("Stamp/fedcba9876543210");
        let add_receipt = |folder: &Path| -> Result<()> {
            let receipts = folder.join("longshot_preparations");
            fs::create_dir_all(&receipts)?;
            fs::write(
                receipts.join(format!("{}.7.grown", "a".repeat(40))),
                format!("{} 1 2 3 4\n", "b".repeat(40)),
            )?;
            Ok(())
        };
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("longshot_programs.bin"), b"compiled")?;
        add_receipt(&sibling)?;
        let folder = builder.canonicalize()?;
        let cache = locations(t.path(), &work, None)?
            .into_iter()
            .find(|c| c.path == folder)
            .unwrap();
        let scan = || -> Result<Plan> {
            let mut plan = Plan::default();
            plan.record(&cache, &cache.files(t.path())?)?;
            // Simulate mounting only the receipt directories on B.
            for (file, (_, _, volume)) in plan.targets.get_mut(&folder).unwrap() {
                *volume = if preparation(file) { "B" } else { "A" }.into();
            }
            Ok(plan)
        };
        let row = super::super::Row {
            path: folder.clone(),
            drive: Some("A".into()),
            label: cache.label.clone(),
            group: "Shader caches",
            bytes: Some(8),
            cache: Some(ACTION),
            removable_version: false,
            unfinished: false,
        };
        let reviewed = scan()?.scoped(&[row], Some(Path::new("A")), "");
        reviewed.verify_selection(scan()?)?;

        // A matching receipt appeared on B after the review. The visible
        // files on A have not changed, but deleting them is no longer safe.
        add_receipt(&dir)?;
        let split = scan()?;
        let error = reviewed.verify_selection(split.clone()).unwrap_err();
        assert!(error.to_string().contains("All drives"));
        split.verify_selection(scan()?)?;
        Ok(())
    }

    #[test]
    fn xess_is_locked_per_device_and_external_hard_links_free_no_bytes() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let builder = work.join("longshot-builder/shaders");
        let dir = builder.join("Stamp/0123456789abcdef");
        let device = dir.join("xess").join("ef".repeat(24));
        let other = dir.join("xess/other");
        fs::create_dir_all(&device)?;
        fs::create_dir_all(&other)?;
        let external = t.path().join("external");
        fs::write(&external, b"keep")?;
        for folder in [&device, &dir, &other] {
            fs::hard_link(&external, folder.join(XESS))?;
        }
        let actual = builder.canonicalize()?;
        let cache = locations(t.path(), &work, None)?
            .into_iter()
            .find(|c| c.path == actual)
            .unwrap();
        let files = cache.files(t.path())?;
        assert_eq!(files.len(), 2);
        let mut plan = Plan::default();
        plan.record(&cache, &files)?;
        assert_eq!(plan.summary().0, "0 B");
        let lock = fs::File::create(device.join("longshot_xess_pipelines.bin.lock"))?;
        lock.try_lock()?;
        assert!(clear(t.path(), &work, None, &builder).is_err());
        assert!(files.keys().all(|f| f.exists()));
        drop(lock);
        clear(t.path(), &work, None, &builder)?;
        assert!(files.keys().all(|f| !f.exists()));
        assert!(other.join(XESS).is_file());
        assert_eq!(fs::read(external)?, b"keep");
        Ok(())
    }

    #[test]
    fn receipt_io_errors_are_distinct_from_unrecognized_contents() -> Result<()> {
        let t = tempfile::tempdir()?;
        let dir = t.path().join("longshot_preparations");
        fs::create_dir_all(&dir)?;
        let key = "a".repeat(40);
        let proof = "b".repeat(40);
        let receipt_path = dir.join(format!("{key}.7.grown"));
        assert!(receipt(&receipt_path).is_err());
        fs::write(&receipt_path, [0xff])?;
        assert!(!receipt(&receipt_path)?);
        fs::write(&receipt_path, format!("{proof} 1 2 3 4\n"))?;
        fs::write(
            dir.join(format!("{key}.0.grown")),
            format!("{proof} 1 2 3 4\n"),
        )?;
        fs::write(dir.join(format!("{key}.1")), format!("{proof} 1 2\n"))?;
        assert_eq!(game_files(t.path())?.len(), 2);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _exclusive = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(receipt_path)?;
            assert!(game_files(t.path()).is_err());
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_busy_pipeline_leaves_no_preparation_records() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let builder = work.join("longshot-builder/shaders");
        let dir = builder.join("Stamp/0123456789abcdef");
        let receipts = dir.join("longshot_preparations");
        fs::create_dir_all(&receipts)?;
        let receipt = receipts.join("c".repeat(40));
        fs::write(&receipt, format!("{} 1 2\n", "d".repeat(40)))?;
        let key = dir.join("longshot_prepared_key.txt");
        let completion = dir.join("longshot_prepared.bin");
        let pipeline = dir.join("longshot_pipelines.bin");
        for path in [&key, &completion, &pipeline] {
            fs::write(path, b"fixture")?;
        }
        let _busy = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&pipeline)?;
        assert!(clear(t.path(), &work, None, &builder).is_err());
        assert!(pipeline.exists());
        assert!(!receipt.exists() && !key.exists() && !completion.exists());
        Ok(())
    }

    #[test]
    fn bulk_clear_rechecks_the_whole_selection_before_removing_any_file() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let store = work.join("longshot-builder/shader-store");
        store_pair(&store)?;
        let folder = work.join("longshot-builder/shaders/Stamp/0123456789abcdef");
        let receipts = folder.join("longshot_preparations");
        fs::create_dir_all(&receipts)?;
        let vanilla = receipts.join("a".repeat(40));
        let psycho = receipts.join(format!("{}.grown", "b".repeat(40)));
        let invalid = receipts.join("c".repeat(40));
        fs::write(&vanilla, format!("{} 1 2\n", "d".repeat(40)))?;
        fs::write(&psycho, format!("{} 1 2 3 4\n", "e".repeat(40)))?;
        fs::write(&invalid, b"private")?;
        let remove = [
            "longshot_prepared_key.txt",
            "longshot_prepared.bin",
            "longshot_vk_pipelines_play_17.bin.part",
            "longshot_pipelines.bin.built",
            "reshade_vulkan.bin",
        ];
        let learning = [
            "longshot_pipelines_drawn.bin",
            "longshot_pipelines.bin",
            "longshot_pipeline_states.bin",
        ];
        let keep = [
            "longshot_pipeline_states_shipped.bin",
            "longshot_programs.bin.part.part",
            "save.dat",
        ];
        for file in remove.iter().chain(&learning).chain(&keep).chain([&ASTC]) {
            fs::write(folder.join(file), b"cache")?;
        }
        let review = || -> Result<Plan> {
            let mut plan = Plan::default();
            let actual = work.canonicalize()?;
            for cache in locations(t.path(), &work, Some(&store))? {
                if cache.path.starts_with(&actual) {
                    plan.record(&cache, &cache.files(t.path())?)?;
                }
            }
            Ok(plan)
        };
        let all = review()?;
        assert_eq!(all.available(), (true, true, false));
        let options = Options {
            keep_learning: true,
            ..Default::default()
        };
        let preview = all.summary_for(options);
        let selected = all.selected(options);
        assert_eq!(preview, selected.summary());
        assert_eq!(selected.summary().1.lines().count(), 2);
        let clear = || clear_reviewed(t.path(), &work, Some(&store), &selected, options);
        let lock = fs::File::create(folder.join("longshot_programs.zst.bin.lock"))?;
        lock.try_lock()?;
        assert!(clear().is_err());
        assert!(store.join("spirv.pack").exists() && psycho.exists());
        drop(lock);
        let extra = folder.join("longshot_programs.idx");
        fs::write(&extra, b"new")?;
        assert!(clear().is_err());
        assert!(store.join("spirv.pack").exists() && extra.exists());
        fs::remove_file(extra)?;
        clear()?;
        assert!(!store.join("spirv.pack").exists() && !vanilla.exists() && !psycho.exists());
        assert!(remove.iter().all(|n| !folder.join(n).exists()));
        assert!(learning.iter().all(|n| folder.join(n).exists()));
        assert!(folder.join(ASTC).exists());
        let options = Options {
            textures: true,
            ..Default::default()
        };
        clear_reviewed(
            t.path(),
            &work,
            Some(&store),
            &review()?.selected(options),
            options,
        )?;
        assert!(!folder.join(ASTC).exists());
        assert!(learning.iter().all(|n| !folder.join(n).exists()));
        assert!(keep.iter().all(|n| folder.join(n).exists()) && invalid.exists());
        Ok(())
    }

    // The program cache a game keeps for another shader store (Longshot's gpu/vk/vk_progcache.cpp): its record of the
    // store, and the fallback pair it writes under its own lock when that store is out of reach.
    #[test]
    fn the_fallback_program_cache_is_cleared_under_its_own_lock() -> Result<()> {
        let t = tempfile::tempdir()?;
        let work = t.path().join("work");
        let version = t.path().join("versions/nightly-42");
        let cache = version.join("builds/default/cache");
        fs::create_dir_all(&cache)?;
        let files = [
            "longshot_shader_store_ref.txt",
            "longshot_programs.fallback.bin",
            "longshot_programs.fallback.idx",
        ];
        for name in files {
            assert!(is_game_cache(name), "{name}");
            assert!(is_game_cache(&format!("{name}.part")));
            assert!(!is_game_cache(&format!("{name}.part.part")));
            fs::write(cache.join(name), b"generated")?;
        }
        let builder_exe = if cfg!(windows) {
            "Longshot.exe"
        } else {
            "Longshot.x86_64"
        };
        fs::write(version.join(builder_exe), b"fixture")?;
        home::write_json(
            &version.join(game::registry::RECORD),
            &json!({"format":1,"id":"n","version":"nightly-42"}),
        )?;
        let lock_path = cache.join("longshot_programs.fallback.bin.lock");
        fs::write(&lock_path, b"")?;
        let lock = fs::File::open(&lock_path)?;
        lock.try_lock()?;
        assert!(clear(t.path(), &work, None, &cache).is_err());
        assert!(files.iter().all(|name| cache.join(name).is_file()));
        lock.unlock()?;
        clear(t.path(), &work, None, &cache)?;
        assert!(files.iter().all(|name| !cache.join(name).exists()));
        Ok(())
    }

    // The button prompts a game makes for the player's controller (Longshot's host/prompts.c): counted apart from the
    // version, and cleared as its shader cache is.
    #[test]
    fn a_versions_button_prompts_are_counted_and_cleared() -> Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path();
        fs::create_dir_all(root.join("profiles"))?;
        let version = root.join("versions/nightly-42");
        let prompts = version.join("builds/default/cache/prompts");
        fs::create_dir_all(prompts.join("folder"))?;
        let made = [
            "Common.blarc.key",
            "Common.blarc.zs",
            "Common.bntx.zs",
            "Common.guide.blarc.key",
            "Common.guide.blarc.zs",
            "Common.guide.bntx.zs",
            "Common.guide.key",
            "Common.key",
            "Common.mod.blarc.base",
            "Common.mod.blarc.key",
            "Common.mod.blarc.zs",
            "External.bfotf.zs",
            "SystemGuide.sarc.zs",
            "rsizetable.mod.zs",
            "rsizetable.zs",
            "Common.bntx.zs.tmp",
            "External.bfotf.zs.new",
            ".zs-1234-1790000000000000000.new",
        ];
        // Files of someone's own, the game's endings on some of them too.
        let kept = [
            "notes.txt",
            "save.dat",
            ".zs-mine.new",
            "backup.key",
            "original.base",
            "Common.old.zs",
            "Common.backup.key",
            "Common.key.new",
            "Common.old.zs.new",
            "folder/Common.key",
        ];
        for name in made.iter().chain(&kept) {
            fs::write(prompts.join(name), b"12345")?;
        }
        let shader = prompts.with_file_name("longshot_programs.bin");
        fs::write(&shader, b"123")?;
        let builder_exe = if cfg!(windows) {
            "Longshot.exe"
        } else {
            "Longshot.x86_64"
        };
        fs::write(version.join(builder_exe), b"fixture")?;
        home::write_json(
            &version.join(game::registry::RECORD),
            &json!({"format":1,"id":"n","version":"nightly-42","name":"My nightly"}),
        )?;
        let folder = prompts.canonicalize()?;
        let view = super::super::measure(root)?;
        let row = view
            .rows
            .iter()
            .find(|row| row.path == folder)
            .context("no Storage row for the button prompts")?;
        assert_eq!(
            (row.label.as_str(), row.group, row.bytes, row.cache),
            (
                "Button prompts · My nightly",
                "Shader caches",
                Some(90),
                Some(ACTION)
            )
        );
        let installed = view.rows.iter().find(|row| row.path == version).unwrap();
        let rest = super::super::folder_bytes(&version).unwrap() - 93;
        assert_eq!(installed.bytes, Some(rest), "counted once");

        let plan = view.shader_plan(0, folder.to_str().unwrap());
        assert_eq!(plan.summary().0, "90 B");
        let all = view.shader_plan(0, "");
        assert_eq!(all.targets[&folder].len(), made.len(), "Clear all");
        assert!(plan.only_prompts() && !all.only_prompts());
        let options = Options::default();
        let work = root.join("work");
        let clear = || clear_reviewed(root, &work, None, &plan, options);
        // A running game holds this while its System Guide comes from the folder.
        let lock = fs::File::create(prompts.join("SystemGuide.lock"))?;
        lock.try_lock()?;
        assert!(clear().is_err());
        assert!(made.iter().all(|name| prompts.join(name).is_file()));
        drop(lock);
        clear()?;
        assert!(made.iter().all(|name| !prompts.join(name).exists()));
        assert!(shader.is_file() && kept.iter().all(|name| prompts.join(name).is_file()));
        assert!(!prompts.join("longshot_programs.bin.lock").exists());
        assert!(
            super::super::measure(root)?
                .rows
                .iter()
                .all(|row| row.path != folder)
        );
        Ok(())
    }
}
