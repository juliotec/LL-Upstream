//! What a path the player chose to add holds, worked out from what is inside it rather than from its name alone: a
//! Longshot mod (the builder's `mod add`), mods in the emulators' layout (`mod import`), or a refusal that says what
//! was found and what to do.
//!
//! - `mod add` takes a `.lsmod`, a folder with `mod.toml`, or a zip with `mod.toml` at its root or in its one top
//!   folder. A folder holding one such folder (a wrapper) gives the inner one.
//! - `mod import` takes a folder or zip of `romfs`/`exefs` folders (any case): at its root, under wrapper folders, in
//!   an Atmosphere layout (`atmosphere/contents/<title id>/romfs`, `<title id>/romfs`), several at once. A chosen
//!   folder named `romfs` or `exefs` is its mod's.
//! - A RAR or 7z is the builder's to unpack: `mod add` takes one with `mod.toml` at its root or in its one top folder,
//!   `mod import` one of emulator mods ([`Found::Packed`]).
//! - A file inside a mod (its `mod.toml`, an `.ips` or `.pchtxt`, anything under its `romfs` or `exefs`) is its mod's
//!   folder.
//!
//! The rules follow the builder's own (`import::find`, `import::slug`, `sources::package_files`) and its limits, so
//! a review says what the builder then writes.
use super::stable::slug;
use super::words::Words;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

/// The game's title id, as emulators name its folders (the builder's `emulators::TITLE`).
pub(super) const TITLE: &str = "0400486024DEC000";
/// One mod's limits, the builder's (Longshot's `modtool::sources` and `modtool::files`, `mod_archive`):
///
/// - a Longshot mod (`mod add`), which the builder streams from disk: no byte limit, only the room it is written to,
///   in at most [`ADD_ENTRIES`] files or zip entries (`mod_archive::MAX_ENTRIES`);
/// - mods in the emulators' layout from the player's own disk (`mod import`), copied file by file: no byte limit,
///   only room on the disk they are written to ([`room`]), in at most [`ENTRIES`] files (`files::FILES_MAX`), which
///   also bounds what the launcher reads of any path chosen;
/// - each entry of a Longshot mod's zip over [`RATIO_FLOOR`] unpacks to at most [`RATIO`] times its compressed size
///   (`mod_archive::MAX_RATIO`), and to exactly its declared size: a zip bomb is refused.
pub(super) const ADD_ENTRIES: usize = if cfg!(test) { 100 } else { ADD_ENTRIES_BUILDER };
pub(super) const ENTRIES: usize = if cfg!(test) { 300 } else { ENTRIES_BUILDER };
/// The folders the launcher reads in a chosen path, apart from the files: a bound on the scan of its own, so a path of
/// many folders and few files is still read (the builder counts files only).
const FOLDERS: usize = if cfg!(test) { 600 } else { 1_000_000 };
/// The builder's counts as they are: the tests hold the launcher to smaller ones ([`ADD_ENTRIES`], [`ENTRIES`]), so
/// that an archive over them is a few hundred entries.
const ADD_ENTRIES_BUILDER: usize = 50_000;
const ENTRIES_BUILDER: usize = 500_000;
const RATIO: u64 = 200;
const RATIO_FLOOR: u64 = 1 << 20;
/// How deep below the chosen folder mods are looked for (the builder's `import::DEPTH`).
const DEPTH: usize = 4;
const MANIFEST: &str = "mod.toml";

/// What a chosen path is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// A Longshot mod, for `mod add <path>`.
    Add { path: PathBuf, kind: Kind },
    /// Emulator-layout mods, for `mod import <path>`; `zip` when the path is a zip.
    Import {
        path: PathBuf,
        zip: bool,
        mods: Vec<Emu>,
    },
    /// A RAR or a 7z (known by its first bytes): the builder unpacks it, the launcher does not, so what it holds is
    /// the builder's to say (`mod add --plan`; an import has no plan).
    Packed { path: PathBuf },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Package,
    Folder,
    Zip,
    /// A RAR or a 7z.
    Packed,
}

/// One emulator-layout mod of an import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Emu {
    /// Its folder within the chosen folder or zip, `/`-separated; empty: the chosen one itself.
    pub(super) rel: String,
    /// The name it gets, and its slug (its id `local/<slug>`, its folder `mods/local~<slug>`).
    pub(super) name: String,
    pub(super) slug: String,
    pub(super) romfs: bool,
    pub(super) exefs: bool,
    /// It has cheats, which a Longshot mod does not run: they are left out.
    pub(super) cheats: bool,
    /// What else its folder holds, which the import leaves out (a folder's name ends in `/`).
    pub(super) left_out: Vec<String>,
}

/// A path read: what it is, and a stamp of its contents (a later reading that differs means it changed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Picked {
    pub(super) found: Found,
    pub(super) stamp: String,
    /// Its name as the player sees it.
    pub(super) shown: String,
    /// Its files' bytes together (unpacked, for a zip), shown before it is added.
    pub(super) size: u64,
}

/// Why a chosen path cannot be added, with what was found; `say` words it for the player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    OldFormat(String),
    Archive(String),
    UnreadableArchive(String),
    Empty(String),
    NoMod(String, Vec<String>),
    Several(String, Vec<String>),
    Mixed(String, Vec<String>),
    Damaged(String),
    Password(String),
    TooLarge(String),
    TooMany(String),
    TooManyFolders(String),
    NoSpace(String),
    OtherGame(String, String),
    Save(String),
    GameFile(String),
    InProfile(String),
    NoPermission(String),
    Exists(String),
    SameName(String, String),
    OnlyCheats(String),
    TooDeep(String),
    NoTools(String),
    NotMod(String),
    Unsafe(String),
    Changed,
}

impl Problem {
    pub(super) fn say(&self, w: &Words) -> String {
        use Problem::*;
        match self {
            OldFormat(n) => w.f("{0} is a mod in an older format (mod.json) that this Longshot no longer reads. Get a newer version of the mod, one with a mod.toml file.", &[n]),
            Archive(n) => w.f("Extract {0} first, then choose the extracted folder.", &[n]),
            UnreadableArchive(n) => w.f("Could not extract {0}. If another program can open it, extract it there and choose the extracted folder.", &[n]),
            Empty(n) => w.f("{0} is empty. Choose the folder or zip that holds the mod's files.", &[n]),
            NoMod(n, seen) => w.f("No mod found in {0}. A mod has a mod.toml file, or romfs or exefs folders. Found: {1}.", &[n, &seen.join(", ")]),
            Several(n, names) => w.f("{0} holds several Longshot mods: {1}. Add them one at a time: choose each mod's own folder.", &[n, &names.join(", ")]),
            Mixed(n, names) => w.f("{0} holds Longshot mods and emulator mods together: {1}. Add them one at a time: choose each mod's own folder.", &[n, &names.join(", ")]),
            Damaged(n) => w.f("{0} is damaged or is not a complete zip. Download it again, or extract it with another program and choose the extracted folder.", &[n]),
            Password(n) => w.f("{0} is protected with a password. Extract it with its password first, then choose the extracted folder.", &[n]),
            TooLarge(n) => w.f("{0} holds too many files: a Longshot mod can hold at most 50,000.", &[n]),
            TooMany(n) => w.f("{0} holds too many files: a mod can hold at most 500,000.", &[n]),
            TooManyFolders(n) => w.f("{0} holds too many folders: the launcher reads at most 1,000,000 in what is chosen.", &[n]),
            NoSpace(n) => w.f("There is not enough free disk space to add {0}. Free some space, then choose it again.", &[n]),
            OtherGame(n, id) => w.f("{0} is a mod for another game (title ID {1}). Mods for this game are in folders named {2}.", &[n, id, TITLE]),
            Save(n) => w.f("{0} is a game save, not a mod. Import saves on the Saves page.", &[n]),
            GameFile(n) => w.f("{0} is a game file, not a mod. Choose a mod: a .lsmod file, a .zip, or a folder.", &[n]),
            InProfile(n) => w.f("{0} is already inside this profile. Choose the mod where you downloaded or extracted it.", &[n]),
            NoPermission(n) => w.f("Longshot cannot read {0}. Check that it still exists and that you may open it, or copy it to your own folders and choose it again.", &[n]),
            Exists(n) => w.f("This profile already has a mod named {0}. Remove it first, or rename the folder or zip you chose.", &[n]),
            SameName(n, name) => w.f("Two mods in {0} would get the same name, {1}. Rename one of their folders, then choose it again.", &[n, name]),
            OnlyCheats(n) => w.f("{0} holds only cheats, which Longshot does not run. A mod needs romfs or exefs files.", &[n]),
            TooDeep(n) => w.f("The mod in {0} is more than one folder deep. Extract the zip, then choose the folder that holds mod.toml.", &[n]),
            NoTools(n) => w.f("This Longshot version has no mod tools, so it cannot add {0}. Update Longshot to add Longshot mods (.lsmod or mod.toml), or choose a folder or zip of romfs and exefs.", &[n]),
            NotMod(n) => w.f("{0} is not a mod. Choose a .lsmod file, a .zip, or a folder with mod.toml, romfs or exefs.", &[n]),
            Unsafe(n) => w.f("{0} holds links or paths that lead outside it, which Longshot does not copy. Extract it yourself, then choose the extracted folder.", &[n]),
            Changed => w.t("The mod changed after you reviewed it. Choose it again."),
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.say(&Words::default()))
    }
}

impl std::error::Error for Problem {}

/// A folder's or zip's name as the player sees it.
pub(super) fn shown(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// An emulator-layout part's name, any case.
fn part(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "romfs" => Some("romfs"),
        "exefs" => Some("exefs"),
        "cheats" => Some("cheats"),
        _ => None,
    }
}

fn title_id(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Files zips and file managers add that are no mod's.
fn junk(name: &str) -> bool {
    name.split('/')
        .any(|p| matches!(p, "__MACOSX" | ".DS_Store" | "Thumbs.db" | "desktop.ini"))
}

fn io_problem(path: &Path, _: &io::Error) -> Problem {
    Problem::NoPermission(shown(path))
}

/// Whether `path` lies inside `profile`.
fn inside(path: &Path, profile: &Path) -> bool {
    match (path.canonicalize(), profile.canonicalize()) {
        (Ok(p), Ok(q)) => p.starts_with(q),
        _ => path.starts_with(profile),
    }
}

/// What `path` is, for the profile at `profile`.
pub(super) fn read(path: &Path, profile: &Path) -> Result<Picked, Problem> {
    let meta = fs::metadata(path).map_err(|e| io_problem(path, &e))?;
    if inside(path, profile) {
        return Err(Problem::InProfile(shown(path)));
    }
    if meta.is_dir() {
        folder(path)
    } else {
        file(path)
    }
}

fn file(path: &Path) -> Result<Picked, Problem> {
    let shown = shown(path);
    let name = shown.to_lowercase();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "lsmod" => {
            return Ok(Picked {
                found: Found::Add {
                    path: path.to_owned(),
                    kind: Kind::Package,
                },
                stamp: file_stamp(path)?,
                shown,
                size: fs::metadata(path).map_or(0, |m| m.len()),
            });
        }
        "7z" | "rar" => return packed(path),
        "nsp" | "xci" | "nsz" | "xcz" | "nca" | "nro" | "nso" | "nup" | "nax0" | "nacp" => {
            return Err(Problem::GameFile(shown));
        }
        "sav" => return Err(Problem::Save(shown)),
        _ => (),
    }
    if name == "mod.json" {
        return Err(Problem::OldFormat(shown));
    }
    let dir = path.parent().unwrap_or(path);
    if name == MANIFEST {
        return folder(dir);
    }
    if ext == "zip" {
        return zip(path);
    }
    // (a file inside a mod's romfs or exefs: the mod is the folder holding that romfs or exefs)
    if let Some(mod_dir) = path
        .ancestors()
        .skip(1)
        .find(|a| {
            a.file_name()
                .is_some_and(|n| matches!(part(&n.to_string_lossy()), Some("romfs" | "exefs")))
        })
        .and_then(Path::parent)
    {
        return folder(mod_dir);
    }
    let mut head = [0u8; 8];
    let read = File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| io_problem(path, &e))?;
    let head = &head[..read];
    if is_packed(head) {
        return packed(path);
    }
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        return zip(path);
    }
    Err(Problem::NotMod(shown))
}

/// A RAR's or a 7z's first bytes.
fn is_packed(head: &[u8]) -> bool {
    head.starts_with(b"7z\xBC\xAF\x27\x1C") || head.starts_with(b"Rar!\x1A\x07")
}

/// A RAR or a 7z, whatever its name says: the builder's to read ([`Found::Packed`]); one of another kind named so is no
/// mod.
fn packed(path: &Path) -> Result<Picked, Problem> {
    let shown = shown(path);
    let mut head = [0u8; 8];
    let read = File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| io_problem(path, &e))?;
    if !is_packed(&head[..read]) {
        return Err(Problem::NotMod(shown));
    }
    Ok(Picked {
        found: Found::Packed {
            path: path.to_owned(),
        },
        stamp: file_stamp(path)?,
        shown,
        size: fs::metadata(path).map_or(0, |m| m.len()),
    })
}

fn folder(path: &Path) -> Result<Picked, Problem> {
    // (a mod's own romfs or exefs chosen: its mod is the folder holding it)
    if let Some(name) = path.file_name()
        && matches!(part(&name.to_string_lossy()), Some("romfs" | "exefs"))
        && let Some(parent) = path.parent()
    {
        return folder(parent);
    }
    let shown = shown(path);
    let tree = Tree::walk(path)?;
    // (a folder named by a title id is named for the player by the folder holding it)
    let root_name = if title_id(&shown) {
        path.parent().map_or_else(|| shown.clone(), self::shown)
    } else {
        shown.clone()
    };
    let found = tree.analyse(path, false, &shown, &root_name)?;
    let size = tree.taken(path, &found);
    Ok(Picked {
        found,
        stamp: tree.stamp,
        shown,
        size,
    })
}

fn zip(path: &Path) -> Result<Picked, Problem> {
    let shown = shown(path);
    let mut file = File::open(path).map_err(|e| io_problem(path, &e))?;
    // (a 7z or RAR named .zip)
    let mut head = [0u8; 8];
    let read = file.read(&mut head).map_err(|e| io_problem(path, &e))?;
    if is_packed(&head[..read]) {
        return packed(path);
    }
    let archive = zip::ZipArchive::new(file).map_err(|e| match e {
        zip::result::ZipError::Io(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            io_problem(path, &e)
        }
        _ => Problem::Damaged(shown.clone()),
    })?;
    if archive.len() > ENTRIES {
        return Err(Problem::TooMany(shown));
    }
    let mut tree = Tree::default();
    let mut bombed = false;
    for i in 0..archive.len() {
        let item = archive
            .by_index_data(i)
            .map_err(|_| Problem::Damaged(shown.clone()))?;
        if item.encrypted() {
            return Err(Problem::Password(shown));
        }
        let name = item
            .name()
            .map_err(|_| Problem::Damaged(shown.clone()))?
            .replace('\\', "/");
        if junk(&name) {
            continue;
        }
        if item.enclosed_name().is_none()
            || item.is_symlink()
            || name.split('/').any(|p| p == "..")
            || name.starts_with('/')
        {
            return Err(Problem::Unsafe(shown));
        }
        // (the package reader's rule, for a Longshot mod's zip only: an emulator mod's zip is unpacked to its
        // declared sizes, after the room for them is found)
        bombed |= bomb(item.size(), item.compressed_size());
        let rel = name.trim_end_matches('/');
        if !rel.is_empty() {
            tree.add(rel, item.is_dir(), item.size(), false);
        }
    }
    tree.stamp = file_stamp(path)?;
    tree.entries = archive.len();
    let stem = path
        .file_stem()
        .map_or_else(|| shown.clone(), |s| s.to_string_lossy().into_owned());
    let found = tree.analyse(path, true, &shown, &stem)?;
    if bombed && matches!(found, Found::Add { .. }) {
        return Err(Problem::UnreadableArchive(shown));
    }
    let size = tree.taken(path, &found);
    Ok(Picked {
        found,
        stamp: tree.stamp,
        shown,
        size,
    })
}

/// Whether the disk holding `into` has room for `bytes` (refused when the system tells it has not; written then, an
/// entry is still held to its declared size).
pub(super) fn room(path: &Path, into: &Path, bytes: u64) -> Result<(), Problem> {
    #[cfg(test)]
    let free = FREE
        .with(std::cell::Cell::get)
        .or_else(|| crate::game::available_bytes(into));
    #[cfg(not(test))]
    let free = crate::game::available_bytes(into);
    match free {
        Some(free) if free < bytes => Err(Problem::NoSpace(shown(path))),
        _ => Ok(()),
    }
}

#[cfg(test)]
thread_local! {
    /// The free bytes [`room`] sees on this test's thread, when set: a disk's room made exact.
    pub(super) static FREE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Whether a zip entry unpacks to more than [`RATIO`] times its compressed size (past [`RATIO_FLOOR`]): the archive
/// reader's rule against a zip bomb.
fn bomb(size: u64, compressed: u64) -> bool {
    size > RATIO_FLOOR && size > compressed.max(1).saturating_mul(RATIO)
}

fn file_stamp(path: &Path) -> Result<String, Problem> {
    let mut file = File::open(path).map_err(|e| io_problem(path, &e))?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(|e| io_problem(path, &e))?;
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Clone, Copy, Debug)]
struct Node {
    dir: bool,
    size: u64,
    link: bool,
}

/// A folder's or zip's entries by their `/`-separated path, and what each folder holds.
#[derive(Default)]
struct Tree {
    nodes: BTreeMap<String, Node>,
    children: BTreeMap<String, BTreeSet<String>>,
    stamp: String,
    /// A zip's entries (0 for a folder).
    entries: usize,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

fn last(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

impl Tree {
    /// An entry and the folders above it (a zip names its folders only by its files' paths).
    fn add(&mut self, rel: &str, dir: bool, size: u64, link: bool) {
        let mut parent = String::new();
        let parts: Vec<&str> = rel.split('/').collect();
        for (i, p) in parts.iter().enumerate() {
            let here = join(&parent, p);
            let is_last = i + 1 == parts.len();
            self.children
                .entry(parent.clone())
                .or_default()
                .insert((*p).to_owned());
            if is_last {
                self.nodes.insert(here.clone(), Node { dir, size, link });
            } else {
                self.nodes.entry(here.clone()).or_insert(Node {
                    dir: true,
                    size: 0,
                    link: false,
                });
            }
            parent = here;
        }
    }

    fn walk(root: &Path) -> Result<Self, Problem> {
        let mut tree = Self::default();
        let mut stamp = Vec::new();
        let mut stack = vec![(root.to_owned(), String::new())];
        let (mut files, mut folders) = (0usize, 0usize);
        while let Some((dir, rel)) = stack.pop() {
            let read = fs::read_dir(&dir).map_err(|e| io_problem(root, &e))?;
            for entry in read {
                let entry = entry.map_err(|e| io_problem(root, &e))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let here = join(&rel, &name);
                if junk(&here) {
                    continue;
                }
                let meta = fs::symlink_metadata(entry.path()).map_err(|e| io_problem(root, &e))?;
                let link = crate::fsx::is_link(&meta);
                let is_dir = meta.is_dir() && !link;
                let size = if meta.is_file() { meta.len() } else { 0 };
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                stamp.push(format!("{here}\0{size}\0{modified}\0{link}"));
                tree.add(&here, is_dir, size, link);
                // (counted as read, not from the tree: two names the tree holds as one count twice, as they are read)
                files += usize::from(!is_dir);
                folders += usize::from(is_dir);
                // (the limit is on files; folders get a bound of their own, so a scan stays bounded)
                if files > ENTRIES {
                    return Err(Problem::TooMany(shown(root)));
                }
                if folders > FOLDERS {
                    return Err(Problem::TooManyFolders(shown(root)));
                }
                if is_dir {
                    stack.push((entry.path(), here));
                }
            }
        }
        stamp.sort();
        let mut hash = Sha256::new();
        for line in stamp {
            hash.update(line.as_bytes());
            hash.update(b"\n");
        }
        tree.stamp = format!("{:x}", hash.finalize());
        Ok(tree)
    }

    fn kids<'a>(&'a self, dir: &str) -> impl Iterator<Item = (String, Node)> + 'a {
        let dir = dir.to_owned();
        self.children
            .get(&dir)
            .into_iter()
            .flatten()
            .filter_map(move |name| {
                let rel = join(&dir, name);
                self.nodes.get(&rel).map(|n| (rel, *n))
            })
    }

    fn has_file(&self, dir: &str, name: &str) -> bool {
        self.nodes
            .get(&join(dir, name))
            .is_some_and(|n| !n.dir && !n.link)
    }

    /// The builder's `is_emulator_mod`: no manifest, and a romfs, exefs or cheats folder.
    fn is_emu(&self, dir: &str) -> bool {
        !self.has_file(dir, MANIFEST)
            && self
                .kids(dir)
                .any(|(rel, n)| n.dir && part(last(&rel)).is_some())
    }

    /// The builder's `import::find`, and the folders with `mod.toml` the same walk meets.
    fn mods(&self) -> (Vec<String>, Vec<String>) {
        let (mut emus, mut manifests) = (Vec::new(), Vec::new());
        if self.has_file("", MANIFEST) {
            manifests.push(String::new());
        } else if self.is_emu("") {
            emus.push(String::new());
        } else {
            self.find("", 1, &mut emus, &mut manifests);
        }
        (emus, manifests)
    }

    fn find(&self, dir: &str, depth: usize, emus: &mut Vec<String>, manifests: &mut Vec<String>) {
        for (rel, node) in self.kids(dir) {
            if !node.dir || last(&rel).starts_with('.') {
                continue;
            }
            if self.has_file(&rel, MANIFEST) {
                manifests.push(rel);
            } else if self.is_emu(&rel) {
                emus.push(rel);
            } else if depth < DEPTH {
                self.find(&rel, depth + 1, emus, manifests);
            }
        }
    }

    /// The bytes the add or import of `found` takes: a Longshot mod's folder, or each emulator mod's romfs and exefs
    /// (what an import leaves out is not counted).
    fn taken(&self, root: &Path, found: &Found) -> u64 {
        let size = |rel: &str| {
            if rel.is_empty() {
                self.nodes.values().map(|n| n.size).sum()
            } else {
                self.under(rel).1
            }
        };
        match found {
            Found::Add { path, .. } => size(
                &path
                    .strip_prefix(root)
                    .map(|r| r.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default(),
            ),
            Found::Import { mods, .. } => mods
                .iter()
                .flat_map(|m| self.kids(&m.rel))
                .filter(|(rel, n)| n.dir && matches!(part(last(rel)), Some("romfs" | "exefs")))
                .map(|(rel, _)| self.under(&rel).1)
                .sum(),
            // (never a tree's: the archive's own size is said)
            Found::Packed { .. } => 0,
        }
    }

    /// The files under `dir`: their count, total size, and whether any is a link.
    fn under(&self, dir: &str) -> (usize, u64, bool) {
        let prefix = format!("{dir}/");
        self.nodes
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .fold((0, 0, false), |(n, size, link), (_, node)| {
                (
                    n + usize::from(!node.dir && !node.link),
                    size + node.size,
                    link || node.link,
                )
            })
    }

    fn analyse(
        &self,
        path: &Path,
        zip: bool,
        shown: &str,
        root_name: &str,
    ) -> Result<Found, Problem> {
        if !self.nodes.values().any(|n| !n.dir) {
            return Err(Problem::Empty(shown.to_owned()));
        }
        let (emus, manifests) = self.mods();
        let name_of = |rel: &str| {
            if rel.is_empty() {
                root_name.to_owned()
            } else {
                last(rel).to_owned()
            }
        };
        match (emus.len(), manifests.len()) {
            (0, 0) => {
                let any = |test: &dyn Fn(&str) -> bool| {
                    self.nodes
                        .iter()
                        .find(|(k, n)| !n.dir && test(&last(k).to_lowercase()))
                        .map(|(k, _)| last(k).to_owned())
                };
                if any(&|n| n == "mod.json").is_some() {
                    return Err(Problem::OldFormat(shown.to_owned()));
                }
                if let Some(archive) = any(&|n| {
                    n.ends_with(".7z")
                        || n.ends_with(".rar")
                        || n.ends_with(".zip")
                        || n.ends_with(".lsmod")
                }) {
                    return Err(
                        if archive.to_lowercase().ends_with(".zip")
                            || archive.to_lowercase().ends_with(".lsmod")
                        {
                            Problem::NoMod(shown.to_owned(), vec![archive])
                        } else {
                            Problem::Archive(archive)
                        },
                    );
                }
                if let Some(rom) = any(&|n| {
                    [".nsp", ".xci", ".nsz", ".xcz", ".nca", ".nup"]
                        .iter()
                        .any(|e| n.ends_with(e))
                }) {
                    return Err(Problem::GameFile(rom));
                }
                let mut seen: Vec<String> = self
                    .kids("")
                    .map(|(rel, n)| if n.dir { format!("{rel}/") } else { rel })
                    .collect();
                if seen.len() > 8 {
                    let more = seen.len() - 7;
                    seen.truncate(7);
                    seen.push(format!("… (+{more})"));
                }
                Err(Problem::NoMod(shown.to_owned(), seen))
            }
            (0, 1) => {
                let rel = &manifests[0];
                // (the builder streams a Longshot mod from disk: no byte limit, but its own, smaller file count)
                // (a zip's entries; a folder's files under the mod)
                let count = if zip {
                    self.entries
                } else if rel.is_empty() {
                    self.nodes.values().filter(|n| !n.dir && !n.link).count()
                } else {
                    self.under(rel).0
                };
                if count > ADD_ENTRIES {
                    return Err(Problem::TooLarge(shown.to_owned()));
                }
                if !zip {
                    return Ok(Found::Add {
                        path: if rel.is_empty() {
                            path.to_owned()
                        } else {
                            path.join(rel)
                        },
                        kind: Kind::Folder,
                    });
                }
                // (the builder takes a zip's mod at its root, or in its one top folder holding everything)
                let one_top = !rel.contains('/')
                    && self
                        .nodes
                        .keys()
                        .all(|k| k == rel || k.starts_with(&format!("{rel}/")));
                if rel.is_empty() || one_top {
                    Ok(Found::Add {
                        path: path.to_owned(),
                        kind: Kind::Zip,
                    })
                } else {
                    Err(Problem::TooDeep(shown.to_owned()))
                }
            }
            (0, _) => Err(Problem::Several(
                shown.to_owned(),
                manifests.iter().map(|r| name_of(r)).collect(),
            )),
            (_, 0) => {
                let mut mods = Vec::new();
                let mut slugs = BTreeSet::new();
                for rel in &emus {
                    for component in [shown, root_name].into_iter().chain(rel.split('/')) {
                        if title_id(component) && !component.eq_ignore_ascii_case(TITLE) {
                            return Err(Problem::OtherGame(
                                shown.to_owned(),
                                component.to_uppercase(),
                            ));
                        }
                    }
                    let mut emu = Emu {
                        rel: rel.clone(),
                        name: String::new(),
                        slug: String::new(),
                        romfs: false,
                        exefs: false,
                        cheats: false,
                        left_out: Vec::new(),
                    };
                    for (kid, node) in self.kids(rel) {
                        if !node.dir {
                            emu.left_out.push(last(&kid).to_owned());
                            continue;
                        }
                        let (files, _, link) = self.under(&kid);
                        if link {
                            return Err(Problem::Unsafe(shown.to_owned()));
                        }
                        match part(last(&kid)) {
                            Some("romfs") => emu.romfs |= files > 0,
                            Some("exefs") => emu.exefs |= files > 0,
                            Some("cheats") => emu.cheats = true,
                            _ => emu.left_out.push(format!("{}/", last(&kid))),
                        }
                    }
                    if !emu.romfs && !emu.exefs {
                        return Err(if emu.cheats {
                            Problem::OnlyCheats(shown.to_owned())
                        } else {
                            Problem::Empty(shown.to_owned())
                        });
                    }
                    // (one mod gets the name of what was chosen, unless its own folder names it; several keep
                    // their folders' names, as the builder gives them)
                    emu.name = if emus.len() == 1 {
                        let own = last(rel);
                        if rel.is_empty() || title_id(own) {
                            root_name.to_owned()
                        } else {
                            own.to_owned()
                        }
                    } else {
                        name_of(rel)
                    };
                    // (the builder's slug, `import::slug`)
                    emu.slug = slug(&emu.name);
                    if !slugs.insert(emu.slug.clone()) {
                        return Err(Problem::SameName(shown.to_owned(), emu.name));
                    }
                    mods.push(emu);
                }
                Ok(Found::Import {
                    path: path.to_owned(),
                    zip,
                    mods,
                })
            }
            _ => Err(Problem::Mixed(
                shown.to_owned(),
                manifests.iter().chain(&emus).map(|r| name_of(r)).collect(),
            )),
        }
    }
}

/// A zip of emulator-layout mods unpacked into `into` for a launcher without the builder's mod tools: no path out of
/// `into`, no links or special files, no password, the builder's size and count limits.
pub(super) fn unpack(path: &Path, into: &Path) -> Result<(), Problem> {
    let shown = shown(path);
    let damaged = |_| Problem::Damaged(shown.clone());
    let file = File::open(path).map_err(|e| io_problem(path, &e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(damaged)?;
    if archive.len() > ENTRIES {
        return Err(Problem::TooMany(shown));
    }
    // (what the loop below skips takes no room)
    let declared = (0..archive.len()).fold(0u64, |sum, i| {
        sum.saturating_add(archive.by_index_raw(i).map_or(0, |e| {
            // (a folder's entry writes no payload, whatever size it declares)
            let skipped = e.is_dir() || e.name().is_ok_and(|n| junk(&n.replace('\\', "/")));
            if skipped { 0 } else { e.size() }
        }))
    });
    room(path, into, declared)?;
    let mut seen = BTreeSet::new();
    for i in 0..archive.len() {
        let mut item = archive.by_index(i).map_err(|e| match e {
            zip::result::ZipError::UnsupportedArchive(t) if t.contains("assword") => {
                Problem::Password(shown.clone())
            }
            _ => Problem::Damaged(shown.clone()),
        })?;
        if item.encrypted() {
            return Err(Problem::Password(shown));
        }
        let name = item
            .name()
            .map_err(|_| Problem::Damaged(shown.clone()))?
            .replace('\\', "/");
        if junk(&name) {
            continue;
        }
        let Some(relative) = item.enclosed_name() else {
            return Err(Problem::Unsafe(shown));
        };
        if item.is_symlink()
            || name.split('/').any(|p| p == "..")
            || relative
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || !item
                .unix_mode()
                .is_none_or(|m| matches!(m & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err(Problem::Unsafe(shown));
        }
        if !seen.insert(name.trim_end_matches('/').to_lowercase()) {
            return Err(Problem::Damaged(shown));
        }
        let target = into.join(&relative);
        if item.is_dir() {
            fs::create_dir_all(&target).map_err(|e| io_problem(path, &e))?;
            continue;
        }
        let size = item.size();
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| io_problem(path, &e))?;
        }
        let mut out = File::create_new(&target).map_err(|_| Problem::Unsafe(shown.clone()))?;
        let copied = io::copy(&mut (&mut item).take(size + 1), &mut out)
            .map_err(|_| Problem::Damaged(shown.clone()))?;
        if copied != size {
            return Err(Problem::Damaged(shown));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;

    /// Game-free fixtures: a profile, and the places a player keeps downloads.
    struct Place {
        _dir: tempfile::TempDir,
        root: PathBuf,
        profile: PathBuf,
    }

    fn place() -> Place {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Downloads");
        let profile = dir.path().join("profiles/default");
        fs::create_dir_all(profile.join("mods")).unwrap();
        fs::create_dir_all(&root).unwrap();
        Place {
            _dir: dir,
            root,
            profile,
        }
    }

    impl Place {
        fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            path
        }

        fn zip(&self, rel: &str, entries: &[(&str, &[u8])]) -> PathBuf {
            let path = self.root.join(rel);
            let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
            let stored =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, bytes) in entries {
                if name.ends_with('/') {
                    zip.add_directory(*name, stored).unwrap();
                } else {
                    zip.start_file(*name, stored).unwrap();
                    zip.write_all(bytes).unwrap();
                }
            }
            zip.finish().unwrap();
            path
        }

        fn read(&self, rel: &str) -> Result<Found, Problem> {
            read(&self.root.join(rel), &self.profile).map(|p| p.found)
        }
    }

    /// Past the 512 MB a mod was once held to (a sparse file: no disk used).
    const LARGE: u64 = (512 << 20) + 1;

    /// Mods of the player's own disk past the old 512 MB add however large, emulator and Longshot mods alike (the
    /// builder streams both from disk); an emulator mod past a Longshot mod's file count (ADD_ENTRIES: 50,000, 100
    /// in tests) is an import, and a Longshot mod's zip past it is refused.
    #[test]
    fn large_mods_are_added_and_many_file_longshot_mods_refused() {
        let p = place();
        let big = p.write("Randomizer/romfs/huge.bin", b"");
        File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(LARGE)
            .unwrap();
        assert!(one(p.read("Randomizer").unwrap()).romfs);
        p.write("Heavy/mod.toml", b"id = \"a/b\"");
        let big = p.write("Heavy/data.bin", b"");
        File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(LARGE)
            .unwrap();
        assert!(matches!(
            p.read("Heavy"),
            Ok(Found::Add {
                kind: Kind::Folder,
                ..
            })
        ));
        let names: Vec<String> = (0..=ADD_ENTRIES)
            .map(|n| format!("romfs/{}/{n}.bin", n % 100))
            .collect();
        let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"r"[..])).collect();
        let zip = p.zip("OOTR.zip", &entries);
        let emu = one(p.read("OOTR.zip").unwrap());
        assert_eq!((emu.name.as_str(), emu.romfs), ("OOTR", true));
        let into = p.root.join("unpacked");
        unpack(&zip, &into).unwrap();
        assert!(into.join("romfs/0/100.bin").is_file());
        // (as a Longshot mod's zip, the builder's package reader takes 50,000 entries)
        let mut entries = entries;
        entries.push(("mod.toml", b"id = \"a/b\""));
        p.zip("Many.zip", &entries);
        assert_eq!(
            p.read("Many.zip"),
            Err(Problem::TooLarge("Many.zip".into()))
        );
    }

    /// A zip bomb of emulator mods is held to the room on the disk for its declared sizes: refused before anything is
    /// written when they do not fit (a Longshot mod's zip keeps the ratio rule: [`the_ratio_rule_holds_longshot_zips_only`]).
    /// A file that only compresses well under the floor is not one.
    #[test]
    fn zip_bombs_are_refused() {
        let p = place();
        let path = p.root.join("bomb.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let deflated =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("romfs/small.bin", deflated).unwrap();
        zip.write_all(&[0u8; 4096]).unwrap();
        zip.start_file("romfs/zeros.bin", deflated).unwrap();
        zip.write_all(&vec![0u8; 8 << 20]).unwrap();
        zip.finish().unwrap();
        let into = p.root.join("bomb");
        FREE.with(|free| free.set(Some(1 << 20)));
        let unpacked = unpack(&path, &into);
        FREE.with(|free| free.set(None));
        assert_eq!(unpacked, Err(Problem::NoSpace("bomb.zip".into())));
        assert!(!into.join("romfs/zeros.bin").exists());
        assert!(bomb(8 << 20, 8 << 10) && !bomb(4096, 10) && !bomb(8 << 20, 1 << 20));
    }

    fn import(found: Found) -> Vec<Emu> {
        match found {
            Found::Import { mods, .. } => mods,
            other => panic!("not an import: {other:?}"),
        }
    }

    fn one(found: Found) -> Emu {
        let mut mods = import(found);
        assert_eq!(mods.len(), 1, "{mods:?}");
        mods.remove(0)
    }

    #[test]
    fn longshot_mods_are_added() {
        let p = place();
        let lsmod = p.write("Faster Text.LSMOD", b"package");
        assert_eq!(
            p.read("Faster Text.LSMOD").unwrap(),
            Found::Add {
                path: lsmod,
                kind: Kind::Package
            }
        );
        p.write("Mod/mod.toml", b"id = \"a/b\"");
        assert_eq!(
            p.read("Mod").unwrap(),
            Found::Add {
                path: p.root.join("Mod"),
                kind: Kind::Folder
            }
        );
        // (a wrapper folder: the mod inside it)
        p.write("Wrapper/Inner/mod.toml", b"id = \"a/b\"");
        p.write("Wrapper/Inner/romfs/a", b"a");
        assert_eq!(
            p.read("Wrapper").unwrap(),
            Found::Add {
                path: p.root.join("Wrapper/Inner"),
                kind: Kind::Folder
            }
        );
        // (a file inside a mod: its mod's folder)
        assert_eq!(
            p.read("Wrapper/Inner/mod.toml").unwrap(),
            Found::Add {
                path: p.root.join("Wrapper/Inner"),
                kind: Kind::Folder
            }
        );
        let zip = p.zip("root.zip", &[("mod.toml", b"x"), ("romfs/a", b"a")]);
        assert_eq!(
            p.read("root.zip").unwrap(),
            Found::Add {
                path: zip,
                kind: Kind::Zip
            }
        );
        p.zip(
            "top.zip",
            &[("Top/", b""), ("Top/mod.toml", b"x"), ("Top/romfs/a", b"a")],
        );
        assert!(matches!(
            p.read("top.zip"),
            Ok(Found::Add {
                kind: Kind::Zip,
                ..
            })
        ));
        p.zip("deep.zip", &[("a/b/mod.toml", b"x")]);
        assert_eq!(p.read("deep.zip"), Err(Problem::TooDeep("deep.zip".into())));
    }

    #[test]
    fn a_name_with_punctuation_gets_the_builders_slug() {
        for (name, want) in [
            ("Fierce Deity Armor + Reskins", "fierce-deity-armor-reskins"),
            ("Armor (Red) - HD", "armor-red-hd"),
            ("_Grass_", "grass"),
            ("Grass_v1.2", "grass_v1.2"),
            ("+++", "mod"),
        ] {
            assert_eq!(slug(name), want, "{name}");
        }
    }

    #[test]
    fn emulator_mods_are_imported_from_folders() {
        let p = place();
        p.write("Green Grass/RomFS/Model/grass.bfres", b"g");
        p.write("Green Grass/ExeFS/0123.ips", b"PATCHEOF");
        let emu = one(p.read("Green Grass").unwrap());
        assert_eq!(
            emu,
            Emu {
                rel: String::new(),
                name: "Green Grass".into(),
                slug: "green-grass".into(),
                romfs: true,
                exefs: true,
                cheats: false,
                left_out: Vec::new()
            }
        );
        // (its romfs chosen, or a file in its exefs: the mod is the folder holding them)
        assert_eq!(
            one(p.read("Green Grass/RomFS").unwrap()).name,
            "Green Grass"
        );
        assert_eq!(
            one(p.read("Green Grass/ExeFS/0123.ips").unwrap()).name,
            "Green Grass"
        );
        // (non-ASCII names keep their name; their id is the builder's slug)
        p.write("Zelda Ünïcode 日本/romfs/a", b"a");
        let emu = one(p.read("Zelda Ünïcode 日本").unwrap());
        assert_eq!(
            (emu.name.as_str(), emu.slug.as_str()),
            ("Zelda Ünïcode 日本", "zelda-n-code")
        );
        // (wrapper folders: the mod inside, by its own name)
        p.write("Pack v2/Pack/Real Mod/romfs/a", b"a");
        let emu = one(p.read("Pack v2").unwrap());
        assert_eq!(
            (emu.rel.as_str(), emu.name.as_str()),
            ("Pack/Real Mod", "Real Mod")
        );
        // (Atmosphere layouts: named by what was chosen, not by the title id)
        p.write("SD/atmosphere/contents/0400486024DEC000/romfs/a", b"a");
        let emu = one(p.read("SD").unwrap());
        assert_eq!(
            (emu.rel.as_str(), emu.name.as_str()),
            ("atmosphere/contents/0400486024DEC000", "SD")
        );
        p.write("Speed/0400486024dec000/exefs/p.pchtxt", b"@nsobid");
        assert_eq!(one(p.read("Speed").unwrap()).name, "Speed");
        assert_eq!(one(p.read("Speed/0400486024dec000").unwrap()).name, "Speed");
        // (several at once: each by its folder's name)
        p.write("Many/One/romfs/a", b"a");
        p.write("Many/Two/exefs/b.ips", b"b");
        p.write("Many/Two/cheats/c.txt", b"c");
        let mods = import(p.read("Many").unwrap());
        let names: Vec<_> = mods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["One", "Two"]);
        assert!(mods[1].exefs && mods[1].cheats && !mods[1].romfs);
    }

    #[test]
    fn emulator_mods_are_imported_from_zips() {
        let p = place();
        let path = p.zip(
            "Pack.zip",
            &[("atmosphere/contents/0400486024DEC000/exefs/p.ips", b"p")],
        );
        let found = p.read("Pack.zip").unwrap();
        let Found::Import { path: got, zip, .. } = &found else {
            panic!()
        };
        assert!(*zip && *got == path);
        let emu = one(found);
        assert_eq!((emu.name.as_str(), emu.exefs), ("Pack", true));
        p.zip("Grass.zip", &[("romfs/a", b"a")]);
        assert_eq!(one(p.read("Grass.zip").unwrap()).name, "Grass");
        p.zip("w.zip", &[("Wrapped Mod/RomFS/a", b"a")]);
        assert_eq!(one(p.read("w.zip").unwrap()).name, "Wrapped Mod");
    }

    #[test]
    fn what_is_no_mod_is_said() {
        let p = place();
        let problem = |rel: &str| p.read(rel).unwrap_err();
        p.write("Old/mod.json", b"{}");
        assert_eq!(problem("Old"), Problem::OldFormat("Old".into()));
        assert_eq!(
            problem("Old/mod.json"),
            Problem::OldFormat("mod.json".into())
        );
        // (a RAR or a 7z is the builder's to unpack, known by its bytes whatever its name; one named so that is
        // neither is no mod)
        p.write("mod.7z", b"anything");
        assert_eq!(problem("mod.7z"), Problem::NotMod("mod.7z".into()));
        let rar = p.write("renamed.zip", b"Rar!\x1A\x07\x01\x00rest");
        assert_eq!(p.read("renamed.zip"), Ok(Found::Packed { path: rar }));
        let sevenz = p.write("Grass.7z", b"7z\xBC\xAF\x27\x1Crest");
        assert_eq!(p.read("Grass.7z"), Ok(Found::Packed { path: sevenz }));
        // (one inside a folder is still to extract first: the builder reads a folder's files, not its archives)
        p.write("Holder/inner.rar", b"Rar!\x1A\x07\x01\x00rest");
        assert_eq!(problem("Holder"), Problem::Archive("inner.rar".into()));
        fs::create_dir_all(p.root.join("Nothing")).unwrap();
        assert_eq!(problem("Nothing"), Problem::Empty("Nothing".into()));
        p.write("Readme/readme.txt", b"hi");
        p.write("Readme/pics/a.png", b"png");
        assert_eq!(
            problem("Readme"),
            Problem::NoMod("Readme".into(), vec!["pics/".into(), "readme.txt".into()])
        );
        p.write("Two/A/mod.toml", b"x");
        p.write("Two/B/mod.toml", b"x");
        assert_eq!(
            problem("Two"),
            Problem::Several("Two".into(), vec!["A".into(), "B".into()])
        );
        p.write("Mixed/A/mod.toml", b"x");
        p.write("Mixed/B/romfs/a", b"a");
        assert_eq!(
            problem("Mixed"),
            Problem::Mixed("Mixed".into(), vec!["A".into(), "B".into()])
        );
        p.write("broken.zip", b"PK\x03\x04 not really");
        assert_eq!(problem("broken.zip"), Problem::Damaged("broken.zip".into()));
        // (a zip whose entries say they are encrypted)
        let locked = p.zip("locked.zip", &[("romfs/a", b"a")]);
        let mut bytes = fs::read(&locked).unwrap();
        for (sig, at) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
            let i = bytes.windows(4).position(|w| w == sig).unwrap();
            bytes[i + at] |= 1;
        }
        fs::write(&locked, bytes).unwrap();
        assert_eq!(
            problem("locked.zip"),
            Problem::Password("locked.zip".into())
        );
        let big = p.write("Big/romfs/huge.bin", b"");
        File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(LARGE)
            .unwrap();
        assert!(one(p.read("Big").unwrap()).romfs, "no byte limit");
        p.write("Other/0100000000010000/romfs/a", b"a");
        assert_eq!(
            problem("Other"),
            Problem::OtherGame("Other".into(), "0100000000010000".into())
        );
        p.write("progress.sav", b"save");
        assert_eq!(
            problem("progress.sav"),
            Problem::Save("progress.sav".into())
        );
        p.write("game.nsp", b"x");
        assert_eq!(problem("game.nsp"), Problem::GameFile("game.nsp".into()));
        p.write("notes.txt", b"x");
        assert_eq!(problem("notes.txt"), Problem::NotMod("notes.txt".into()));
        p.write("Cheaty/cheats/a.txt", b"x");
        assert_eq!(problem("Cheaty"), Problem::OnlyCheats("Cheaty".into()));
        p.write("Clash/A b/romfs/a", b"a");
        p.write("Clash/a-b/romfs/a", b"a");
        assert_eq!(
            problem("Clash"),
            Problem::SameName("Clash".into(), "a-b".into())
        );
        let inside = p.profile.join("mods/Here");
        fs::create_dir_all(inside.join("romfs")).unwrap();
        assert_eq!(
            read(&inside, &p.profile).unwrap_err(),
            Problem::InProfile("Here".into())
        );
        assert_eq!(
            read(&p.root.join("gone"), &p.profile).unwrap_err(),
            Problem::NoPermission("gone".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_folders_and_links_are_refused() {
        use std::os::unix::fs::PermissionsExt;
        let p = place();
        p.write("Locked/romfs/a", b"a");
        let locked = p.root.join("Locked/romfs");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // (root reads everything: the check only means something for a player's account)
        if fs::read_dir(&locked).is_err() {
            assert_eq!(
                p.read("Locked"),
                Err(Problem::NoPermission("Locked".into()))
            );
        }
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        p.write("Linked/romfs/a", b"a");
        std::os::unix::fs::symlink("/etc", p.root.join("Linked/romfs/etc")).unwrap();
        assert_eq!(p.read("Linked"), Err(Problem::Unsafe("Linked".into())));
    }

    #[test]
    fn zips_that_lead_outside_are_refused_and_good_ones_unpack() {
        let p = place();
        p.zip("slip.zip", &[("romfs/../../evil", b"x")]);
        assert_eq!(p.read("slip.zip"), Err(Problem::Unsafe("slip.zip".into())));
        let path = p.root.join("link.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("romfs/a", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"a").unwrap();
        zip.add_symlink("romfs/b", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        zip.finish().unwrap();
        assert_eq!(p.read("link.zip"), Err(Problem::Unsafe("link.zip".into())));
        let out = tempfile::tempdir().unwrap();
        assert_eq!(
            unpack(&path, out.path()),
            Err(Problem::Unsafe("link.zip".into()))
        );
        let slip = p.root.join("slip.zip");
        let out = tempfile::tempdir().unwrap();
        assert_eq!(
            unpack(&slip, out.path()),
            Err(Problem::Unsafe("slip.zip".into()))
        );
        assert!(!out.path().parent().unwrap().join("evil").exists());
        let good = p.zip(
            "good.zip",
            &[("Mod/RomFS/a/b.bin", b"data"), ("__MACOSX/x", b"junk")],
        );
        let out = tempfile::tempdir().unwrap();
        unpack(&good, out.path()).unwrap();
        assert_eq!(
            fs::read(out.path().join("Mod/RomFS/a/b.bin")).unwrap(),
            b"data"
        );
        assert!(!out.path().join("__MACOSX").exists());
    }

    #[test]
    fn each_problem_says_what_was_found_and_what_to_do() {
        let w = Words::default();
        let n = || "Thing".to_owned();
        let all = [
            (Problem::OldFormat(n()), "older format (mod.json)"),
            (Problem::Archive(n()), "Extract Thing first"),
            (Problem::UnreadableArchive(n()), "Could not extract Thing"),
            (Problem::Empty(n()), "is empty"),
            (Problem::NoMod(n(), vec!["a.txt".into()]), "Found: a.txt."),
            (
                Problem::Several(n(), vec!["A".into(), "B".into()]),
                "several Longshot mods: A, B",
            ),
            (
                Problem::Mixed(n(), vec!["A".into()]),
                "emulator mods together: A",
            ),
            (Problem::Damaged(n()), "Download it again"),
            (Problem::Password(n()), "password"),
            (Problem::TooLarge(n()), "50,000"),
            (Problem::TooMany(n()), "500,000"),
            (Problem::TooManyFolders(n()), "1,000,000"),
            (Problem::NoSpace(n()), "free disk space"),
            (
                Problem::OtherGame(n(), "0100000000010000".into()),
                "title ID 0100000000010000",
            ),
            (Problem::Save(n()), "Saves page"),
            (Problem::GameFile(n()), "game file, not a mod"),
            (Problem::InProfile(n()), "already inside this profile"),
            (Problem::NoPermission(n()), "cannot read Thing"),
            (Problem::Exists(n()), "already has a mod named Thing"),
            (Problem::SameName(n(), "x".into()), "same name, x"),
            (Problem::OnlyCheats(n()), "only cheats"),
            (Problem::TooDeep(n()), "Extract the zip"),
            (Problem::NoTools(n()), "no mod tools"),
            (Problem::NotMod(n()), "is not a mod"),
            (Problem::Unsafe(n()), "links or paths"),
            (Problem::Changed, "changed after you reviewed it"),
        ];
        for (problem, said) in all {
            let text = problem.say(&w);
            assert!(text.contains(said), "{text}");
            assert!(
                problem == Problem::Changed || text.contains("Thing"),
                "{text}"
            );
            assert_eq!(problem.to_string(), text);
        }
    }

    /// A deflated zip of `entries` (a zip of padding packs far past the archive reader's ratio).
    fn deflated(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    /// An emulator mod's zip with a padded file past the ratio is unpacked to its declared sizes; a Longshot mod's
    /// zip, which the builder's package reader takes, is refused.
    #[test]
    fn the_ratio_rule_holds_longshot_zips_only() {
        let p = place();
        let padding = vec![0u8; 4 << 20];
        let emu = p.root.join("Padded.zip");
        deflated(&emu, &[("romfs/pad.bin", &padding)]);
        assert!(one(p.read("Padded.zip").unwrap()).romfs);
        let into = p.root.join("unpacked");
        unpack(&emu, &into).unwrap();
        assert_eq!(
            fs::metadata(into.join("romfs/pad.bin")).unwrap().len(),
            4 << 20
        );
        deflated(
            &p.root.join("Bomb.zip"),
            &[("mod.toml", b"id = \"a/b\""), ("data.bin", &padding)],
        );
        assert_eq!(
            p.read("Bomb.zip"),
            Err(Problem::UnreadableArchive("Bomb.zip".into()))
        );
    }

    /// The size shown is what the import takes: a backup beside the romfs is left out, and not counted.
    #[test]
    fn the_size_shown_is_what_is_taken() {
        let p = place();
        p.write("Skin/romfs/a.bin", &[1; 10]);
        p.write("Skin/backup.bin", &[1; 1000]);
        assert_eq!(read(&p.root.join("Skin"), &p.profile).unwrap().size, 10);
        p.write("Own/mod.toml", b"id = \"a/b\"");
        p.write("Own/data.bin", &[1; 20]);
        let own = read(&p.root.join("Own"), &p.profile).unwrap();
        assert_eq!(own.size, 20 + "id = \"a/b\"".len() as u64);
    }

    /// The file limit counts files: folders, one per file here, are not held to it, but to a bound of their own.
    #[test]
    fn folders_do_not_count_against_the_file_limit() {
        let p = place();
        for n in 0..ENTRIES - 10 {
            fs::create_dir_all(p.root.join(format!("Deep/romfs/{n}/x"))).unwrap();
            if n < 200 {
                p.write(&format!("Deep/romfs/{n}/a.bin"), b"a");
            }
        }
        assert!(one(p.read("Deep").unwrap()).romfs);
        for n in 0..FOLDERS {
            fs::create_dir_all(p.root.join(format!("Wide/romfs/{n}"))).unwrap();
        }
        p.write("Wide/romfs/a.bin", b"a");
        assert_eq!(p.read("Wide"), Err(Problem::TooManyFolders("Wide".into())));
    }

    /// Two names the tree reads as one (not UTF-8, both shown with the same replacement) are counted as read.
    #[cfg(unix)]
    #[test]
    fn names_read_as_one_are_still_counted() {
        use std::os::unix::ffi::OsStrExt as _;
        let p = place();
        let romfs = p.root.join("Odd/romfs");
        fs::create_dir_all(&romfs).unwrap();
        for name in [&b"\xff.bin"[..], &b"\xfe.bin"[..]] {
            fs::write(romfs.join(std::ffi::OsStr::from_bytes(name)), b"a").unwrap();
        }
        assert!(one(p.read("Odd").unwrap()).romfs);
        // (one folder past the bound as read, at it in the tree: two of them are read as one)
        let wide = p.root.join("Wide/romfs");
        for n in 0..FOLDERS - 2 {
            fs::create_dir_all(wide.join(n.to_string())).unwrap();
        }
        for name in [&b"\xff"[..], &b"\xfe"[..]] {
            fs::create_dir_all(wide.join(std::ffi::OsStr::from_bytes(name))).unwrap();
        }
        fs::write(wide.join("a.bin"), b"a").unwrap();
        assert_eq!(p.read("Wide"), Err(Problem::TooManyFolders("Wide".into())));
    }

    /// A Longshot mod's folder is held to the file count its zip is (ADD_ENTRIES: 50,000, 100 in tests).
    #[test]
    fn a_longshot_folder_past_the_file_count_is_refused() {
        let p = place();
        p.write("Busy/mod.toml", b"id = \"a/b\"");
        for n in 0..ADD_ENTRIES {
            p.write(&format!("Busy/data/{n}.bin"), b"a");
        }
        assert_eq!(p.read("Busy"), Err(Problem::TooLarge("Busy".into())));
    }

    /// The room a zip needs leaves out what its unpacking skips.
    #[test]
    fn skipped_entries_take_no_room() {
        let p = place();
        let big = vec![0u8; 64 << 10];
        let zip = p.zip(
            "Mac.zip",
            &[("romfs/a.bin", b"data"), ("__MACOSX/romfs/._a.bin", &big)],
        );
        FREE.with(|free| free.set(Some(1024)));
        let unpacked = unpack(&zip, &p.root.join("unpacked"));
        FREE.with(|free| free.set(None));
        unpacked.unwrap();
    }
}
