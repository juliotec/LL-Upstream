mod access;
mod library;
mod vdf;
use super::process::{Cancel, Context, executable, run};
use crate::home;
use anyhow::{Context as _, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime},
};

static LIBRARY_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The profile folder a tile starts, as the record keeps it.
fn profile_key(profile: &Path) -> String {
    profile
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The version folder a tile starts, as the record keeps it.
fn version_key(version: &Path) -> String {
    version.to_string_lossy().into_owned()
}

fn name(profile: &Path, data: &serde_json::Value) -> String {
    if profile.file_name().is_some_and(|n| n == "default") {
        return "Longshot".into();
    }
    let title = data["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| profile.file_name()?.to_str())
        .unwrap_or("Profile");
    format!("Longshot ({title})")
}

/// Steam includes the title in the shortcut ID. Choose it once, when adding the shortcut.
fn shortcut_title(base: &str, tag: &str) -> String {
    use super::channel::Channel;
    let label = super::version_label(tag, str::to_owned);
    match label.channel {
        Channel::PullRequest => format!("{base} · {} · {}", label.name, label.revision),
        Channel::Main if !label.revision.is_empty() => format!("{base} · {}", label.revision),
        _ => format!("{base} · {}", label.name),
    }
}

fn game_title_and_owner(
    library: &library::Shortcuts,
    base: &str,
    installed: &super::versions::Version,
    profile: &Path,
) -> (String, String) {
    let title = shortcut_title(base, &installed.tag);
    let owner = format!("{}/{}", installed.id, profile_key(profile));
    (library.available_title(&title, &owner), owner)
}

pub(super) fn installed(
    home: &Path,
    profile: &Path,
    record: &serde_json::Value,
    builder: &Path,
) -> bool {
    installed_with(home, profile, record, builder, &library::library)
}

fn installed_with(
    home: &Path,
    profile: &Path,
    record: &serde_json::Value,
    builder: &Path,
    discover: &dyn Fn() -> Option<PathBuf>,
) -> bool {
    let version = builder.parent().unwrap_or(builder);
    // (resolved before `version` becomes its key: an unknown folder abstains later instead of guessing)
    let known = super::info::known_folder(version, profile);
    let key = profile_key(profile);
    let version = version_key(version);
    if !access::may_look(home) {
        return access::recorded(home, &key, &version);
    }
    let title = name(profile, record);
    // The snapshot and the record it produces are one observation: a removal cannot land between.
    let _guard = LIBRARY_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let Some(path) = discover() else {
        // Steam cannot be found right now: keep the last answer instead of claiming it is gone.
        return access::recorded(home, &key, &version);
    };
    let Some(library) = library::Shortcuts::open(&path) else {
        return access::recorded(home, &key, &version);
    };
    let found = library
        .owned_in(home, builder, profile, &title)
        .into_iter()
        .next();
    match found {
        Some((title, app)) => {
            // (an existing tile is refreshed here as well as when it is written: a banner can appear only after
            //  a build that happened since, and the tile would otherwise keep the art it was made with)
            // (only a folder a finished probe named: guessing the default build here would hand a code-mod
            //  profile the default banner, and a copied banner looks foreign, so the correct one could never
            //  replace it afterwards. No answer yet: the refresh abstains and the next write does it)
            if let Some(game) = known {
                let _ = artwork(&path, app, Some(game.as_path()), false);
            }
            let _ = access::remember(
                home,
                &[access::Tile {
                    title,
                    app,
                    profile: key,
                    version,
                }],
            );
            true
        }
        None => {
            let _ = access::forget(home, &key, &version);
            false
        }
    }
}

pub(super) fn shortcut(
    ctx: &Context,
    version: &Path,
    remove: bool,
    cancel: &Cancel,
    notify: &mut dyn FnMut(&str, Option<f32>),
) -> Result<String> {
    // The player asked for this: remember it before anything is read. A read-only home still gets
    // its shortcut; it just cannot keep the permission.
    if let Err(error) = access::mark_used(&ctx.home) {
        eprintln!("Steam access record: {error}");
    }
    let path = library::library().context("Sign in to Steam before managing its shortcuts.")?;
    let library = library::Shortcuts::open(&path)
        .context("Could not read Steam’s shortcuts. Its library was left untouched.")?;
    let base = name(
        &ctx.profile,
        &home::read_json(&ctx.profile.join("profile.json"))?,
    );
    let existing = library
        .owned_in(&ctx.home, &version.join(executable()), &ctx.profile, &base)
        .into_iter()
        .next();
    let (title, owner) = if let Some((title, _)) = existing {
        (title, None)
    } else {
        ensure!(
            !remove,
            "This installation has no Steam shortcut for this profile."
        );
        let installed = super::versions::selected(&ctx.home, Some(version))?;
        let (title, owner) = game_title_and_owner(&library, &base, &installed, &ctx.profile);
        (title, Some(owner))
    };
    write_shortcut(
        ctx,
        version,
        &title,
        owner.as_deref(),
        remove,
        None,
        cancel,
        notify,
    )
}

/// The tile `title` of this version and profile written (or `remove`d) by the launcher itself: it starts the
/// launcher, which plays through the builder (no builder command writes Steam's library).
/// When `retarget` is `Some((id, old_builder, old_profile))`, the caller has already verified ownership
/// of that existing tile under the previous version/profile so its launch options are updated in place
/// while preserving its Steam ID (#456 F1).
#[allow(clippy::too_many_arguments)]
fn write_shortcut(
    ctx: &Context,
    version: &Path,
    title: &str,
    owner: Option<&str>,
    remove: bool,
    retarget: Option<(u32, &Path, &Path)>,
    cancel: &Cancel,
    notify: &mut dyn FnMut(&str, Option<f32>),
) -> Result<String> {
    let _guard = LIBRARY_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    cancel.check()?;
    notify("Updating Steam…", None);
    let path = library::library().context("Sign in to Steam before managing its shortcuts.")?;
    let builder = version.join(executable());
    let game = super::info::resolve_folder(ctx, version, &ctx.profile);
    let game = game.as_deref();
    let existing = if let Some((id, _, _)) = retarget {
        Some((title.to_owned(), id))
    } else {
        library::Shortcuts::open(&path)
            .context("Could not read Steam’s shortcuts. Its library was left untouched.")?
            .owned_in(&ctx.home, &builder, &ctx.profile, title)
            .into_iter()
            .find(|(name, _)| name == title)
    };
    let profile = profile_key(&ctx.profile);
    let version_name = version_key(version);
    let finish = |app| {
        let tile = access::Tile {
            title: title.to_owned(),
            app,
            profile: profile.clone(),
            version: version_name.clone(),
        };
        let _ = access::remember(&ctx.home, &[tile]);
        if let Some(game) = game {
            let _ = steam_art(ctx, &builder, game);
        }
        if let Err(error) = artwork(&path, app, game, true) {
            eprintln!("Steam game artwork: {error}");
        }
    };
    let action = match (remove, existing) {
        (true, None) => {
            let _ = access::forget(&ctx.home, &profile, &version_name);
            "absent"
        }
        (true, Some((_, id))) => {
            library::remove_tile(&path, title, id)?;
            // The record follows the write in the same breath: a crash must not leave it claiming
            // a tile Steam no longer has.
            let _ = access::forget(&ctx.home, &profile, &version_name);
            "removed"
        }
        (false, Some((_, id))) => {
            let changed = if let Some((_, old_builder, old_profile)) = retarget {
                library::retarget_tile(
                    &path,
                    title,
                    id,
                    old_builder,
                    old_profile,
                    &builder,
                    &ctx.profile,
                    &ctx.home,
                )?
            } else {
                library::use_launcher(&path, title, id, &builder, &ctx.profile, &ctx.home)?
            };
            finish(id);
            if changed { "updated" } else { "unchanged" }
        }
        (false, None) => {
            let (exe, options) = library::launcher_command(&builder, &ctx.profile, &ctx.home)?;
            let id = library::add_tile(&path, title, &exe, &options, owner)?;
            finish(id);
            "added"
        }
    };
    Ok(format!(
        "Steam shortcut {action}.{}",
        if !matches!(action, "absent" | "unchanged") && steam_running() {
            " Restart Steam to see the change."
        } else {
            ""
        }
    ))
}

/// Does this builder carry the banner command at all? Read from its file, never by running it: an older builder
/// treats the word as arguments to the game, and asking would start it.
fn knows_steam_art(builder: &Path) -> bool {
    fs::read(builder).is_ok_and(|bytes| bytes.windows(9).any(|word| word == b"steam-art"))
}

/// Ask this version's builder for a banner. A builder that predates the command, or any failure, is optional: the
/// launcher's generated art is written either way.
fn steam_art(ctx: &Context, builder: &Path, game: &Path) -> Result<()> {
    if !knows_steam_art(builder) {
        return Ok(());
    }
    let mut command = ctx.command_for(builder, false, false)?;
    command.args(["steam-art", "--game"]).arg(game);
    let cancel = Cancel::default();
    run(command, "done", &cancel, &mut |_, _| {}).map(|_| ())
}

/// The one tile that opens the launcher itself (Settings' "Add Longshot Launcher to Steam"): no `--play`.
const LAUNCHER_TILE: &str = "Longshot Launcher";

/// The launcher shortcut has no profile. Use the build recorded for the default version.
fn launcher_banner(home: &Path) -> Option<Vec<u8>> {
    let default = super::registry::default_id(home)?;
    let game = super::registry::described(home)
        .ok()?
        .into_iter()
        .find(|version| version.id() == default)?
        .build();
    game_banner(&game)
}

fn write_launcher_banner(home: &Path, grid: &Path, app: u32, adding: bool) -> Result<()> {
    let heroes = slot_paths(grid, app, "_hero");
    let present = heroes.each_ref().map(|path| path.is_file());
    if !adding && present == [false, false] {
        return Ok(());
    }
    let logos = slot_paths(grid, app, "_logo");
    let upgrade_only =
        !adding && present == [true, true] && logos[0].is_file() == logos[1].is_file();
    if upgrade_only
        && !heroes.iter().any(|path| matches_art(path, &BUNDLED_HEROES))
        && !logos.iter().any(|path| matches_art(path, &BUNDLED_LOGOS))
    {
        return Ok(());
    }
    let banner = launcher_banner(home);
    if upgrade_only && banner.is_none() {
        return Ok(());
    }
    let hero = banner.as_deref().unwrap_or(BUNDLED_HEROES[0]);
    if !has_custom_hero(grid, app, hero)? {
        write_banner(grid, app, hero, adding)?;
    }
    Ok(())
}

/// Whether the signed-in Steam account has the launcher's own tile.
pub(crate) fn launcher_tile_present(home: &Path) -> bool {
    launcher_tile_present_with(home, &library::library)
}

fn launcher_tile_present_with(home: &Path, discover: &dyn Fn() -> Option<PathBuf>) -> bool {
    if !access::may_look(home) {
        return access::recorded(home, "", "");
    }
    // As in `installed_with`: the look and the record it produces are one observation.
    let _guard = LIBRARY_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let Some(path) = discover() else {
        return access::recorded(home, "", "");
    };
    let Some(shortcuts) = library::Shortcuts::open(&path) else {
        return access::recorded(home, "", "");
    };
    match shortcuts.claimed(LAUNCHER_TILE) {
        Some((tile_exe, app)) => {
            if super::process::launcher_executable()
                .and_then(|path| library::argument(&path))
                .is_ok_and(|exe| exe == tile_exe)
                && let Err(error) =
                    write_launcher_banner(home, &path.with_file_name("grid"), app, false)
            {
                eprintln!("Steam launcher artwork: {error}");
            }
            let _ = access::remember(
                home,
                &[access::Tile {
                    title: LAUNCHER_TILE.into(),
                    app,
                    profile: String::new(),
                    version: String::new(),
                }],
            );
            true
        }
        None => {
            let _ = access::forget(home, "", "");
            false
        }
    }
}

/// The launcher's own tile, removed by the uninstaller when it starts `program`: another copy's tile stays, and no
/// Steam (or an unreadable library) leaves nothing to do.
pub(crate) fn remove_launcher_tile(programs: &[std::path::PathBuf]) -> Result<()> {
    let _guard = LIBRARY_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let Some(path) = library::library() else {
        return Ok(());
    };
    let Some(shortcuts) = library::Shortcuts::open(&path) else {
        return Ok(());
    };
    // (the tile names the program as Settings saw it, which a symlink or a moved AppImage can spell differently)
    let mut ours = programs
        .iter()
        .map(|program| library::argument(program))
        .collect::<Result<Vec<_>>>()?;
    ours.extend(
        super::process::launcher_executable()
            .ok()
            .and_then(|exe| library::argument(&exe).ok()),
    );
    if let Some((tile_exe, id)) = shortcuts.claimed(LAUNCHER_TILE)
        && ours.contains(&tile_exe)
    {
        library::remove_tile(&path, LAUNCHER_TILE, id)?;
    }
    Ok(())
}

/// The launcher's own tile added (with its artwork) or removed: what to tell the player.
pub(crate) fn set_launcher_tile(home: &Path, enabled: bool) -> Result<String> {
    set_launcher_tile_with(home, enabled, &library::library)
}

fn set_launcher_tile_with(
    home: &Path,
    enabled: bool,
    discover: &dyn Fn() -> Option<PathBuf>,
) -> Result<String> {
    if let Err(error) = access::mark_used(home) {
        eprintln!("Steam access record: {error}");
    }
    let _guard = LIBRARY_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    let path = discover().context("Sign in to Steam before managing its shortcuts.")?;
    let shortcuts = library::Shortcuts::open(&path)
        .context("Could not read Steam’s shortcuts. Its library was left untouched.")?;
    let exe = library::argument(&super::process::launcher_executable()?)?;
    let existing = shortcuts.claimed(LAUNCHER_TILE);
    let (action, tile) = match (enabled, existing) {
        (false, None) => ("absent", None),
        (false, Some((_, id))) => {
            library::remove_tile(&path, LAUNCHER_TILE, id)?;
            ("removed", None)
        }
        (true, Some((tile_exe, id))) if tile_exe == exe => ("unchanged", Some(id)),
        (true, existing) => {
            // The launcher moved: its tile follows (a new id, as Steam's own dialog would give it).
            if let Some((_, id)) = existing {
                library::remove_tile(&path, LAUNCHER_TILE, id)?;
            }
            let id = library::add_tile(&path, LAUNCHER_TILE, &exe, "", None)?;
            ("added", Some(id))
        }
    };
    match tile {
        Some(app) => {
            if let Err(error) = write_covers(&path, app)
                .and_then(|grid| write_launcher_banner(home, &grid, app, true))
            {
                eprintln!("Steam launcher artwork: {error}");
            }
            let _ = access::remember(
                home,
                &[access::Tile {
                    title: LAUNCHER_TILE.into(),
                    app,
                    profile: String::new(),
                    version: String::new(),
                }],
            );
        }
        None => {
            let _ = access::forget(home, "", "");
        }
    }
    Ok(format!(
        "Steam shortcut {action}.{}",
        if !matches!(action, "absent" | "unchanged") && steam_running() {
            " Restart Steam to see the change."
        } else {
            ""
        }
    ))
}

/// Whether Steam runs now: it holds its library in memory and shows a change at its next start.
fn steam_running() -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system.processes().values().any(|process| {
        let name = process.name().to_string_lossy().to_ascii_lowercase();
        matches!(
            name.as_str(),
            "steam" | "steam.exe" | "steamwebhelper" | "steamwebhelper.exe"
        )
    })
}

/// Upgrade the signed-in user's previously registered shortcuts in place: each of ours, a builder's tile an earlier
/// launcher wrote among them, now starts the launcher for its version and profile. Unknown targets stay intact.
pub(crate) fn migrate_shortcuts(home: &Path) -> Result<()> {
    migrate_shortcuts_with(home, &library::library)
}

/// The same pass, with discovery injected: a home that never asked for a tile is not looked at, and a home that
/// predates this rule is looked at once. A missing Steam leaves the look owed for a later start.
pub(crate) fn migrate_shortcuts_with(
    home: &Path,
    discover: &dyn Fn() -> Option<PathBuf>,
) -> Result<()> {
    if !access::may_look(home) {
        return Ok(());
    }
    let Some(path) = discover() else {
        // No Steam here yet: leave the one look owed for a later start.
        return Ok(());
    };
    // The look and the record of what it did are one operation: a queued Add or Remove cannot
    // slip between them.
    let _guard = LIBRARY_WRITE.lock().unwrap_or_else(|err| err.into_inner());
    // An account that has never saved a shortcut file has an empty library, not an unknown one.
    // A file we cannot even ask about is a different thing: that is no answer, and the look stays
    // owed for a start where the folder can be read.
    let found = match path.try_exists() {
        Ok(true) => migrate_library(home, &path)?,
        Ok(false) => Vec::new(),
        Err(_) => return Ok(()),
    };
    access::settle_with(home, &found)?;
    Ok(())
}

/// Record this home's standing before anything can look at Steam.
pub(crate) fn initialise_steam_access(home: &Path) {
    access::initialise(home);
}

fn migrate_library(home: &Path, path: &Path) -> Result<Vec<access::Tile>> {
    let snapshot = library::Shortcuts::open(path).context("Could not read Steam’s shortcuts.")?;
    if snapshot.is_empty() {
        return Ok(Vec::new());
    }
    let versions = super::versions::listed(home)?;
    let records = super::registry::described(home)?;
    let mut found = Vec::new();
    for profile in crate::players::list_profiles(home)? {
        let base = name(&profile.dir, &profile.file);
        for version in &versions {
            let record = records
                .iter()
                .find(|entry| entry.folder == version.folder)
                .map(|entry| &entry.record);
            // A shortcut made before an earlier launcher moved this version still names its old folder.
            let historical_owner = |folder: &Path| {
                records
                    .iter()
                    .filter(|entry| library::history(&entry.record).iter().any(|p| p == folder))
                    .count()
            };
            let mut folders = record.map(library::history).unwrap_or_default();
            folders.retain(|old| {
                (!old.exists() || super::registry::record(old).is_none())
                    && historical_owner(old) == 1
                    && !records.iter().any(|entry| &entry.folder == old)
            });
            folders.push(version.folder.clone());
            let target = version.folder.join(executable());
            for folder in folders {
                let builder = folder.join(executable());
                for (name, id) in snapshot.owned_in(home, &builder, &profile.dir, &base) {
                    library::retarget_executable(
                        path,
                        &name,
                        id,
                        &builder,
                        &target,
                        &profile.dir,
                        home,
                    )?;
                    found.push(access::Tile {
                        title: name,
                        app: id,
                        profile: profile_key(&profile.dir),
                        version: version_key(&version.folder),
                    });
                }
            }
        }
    }
    Ok(found)
}

/// The two file stems a slot is written under: the app id Steam gave, and the launcher's own game id.
fn slot_stems(app: u32, suffix: &str) -> [String; 2] {
    [
        format!("{app}{suffix}"),
        format!("{}{suffix}", game_id(app)),
    ]
}

// Keep current artwork first. Older copies let us recognize and replace only artwork the launcher shipped.
const BUNDLED_HEROES: [&[u8]; 3] = [
    include_bytes!("../../assets/steam/hero_1920x620.png"),
    include_bytes!("../../assets/steam/previous/hero_1920x620.png"),
    include_bytes!("../../assets/steam/older/hero_1920x620.png"),
];

const BUNDLED_LOGOS: [&[u8]; 3] = [
    include_bytes!("../../assets/steam/logo_998x323.png"),
    include_bytes!("../../assets/steam/previous/logo_998x323.png"),
    include_bytes!("../../assets/steam/older/logo_998x323.png"),
];

fn read_art(path: &Path, follow: bool, accepts: impl FnOnce(u64) -> bool) -> Option<Vec<u8>> {
    let mut file = crate::fsx::open_small(path, follow)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !accepts(meta.len()) {
        return None;
    }
    let mut bytes = vec![0; meta.len() as usize];
    file.read_exact(&mut bytes).ok()?;
    (file.read(&mut [0]).ok()? == 0).then_some(bytes)
}

fn matches_art(path: &Path, ours: &[&[u8]]) -> bool {
    crate::players::is_file(path)
        && read_art(path, false, |len| {
            ours.iter().any(|image| image.len() as u64 == len)
        })
        .is_some_and(|bytes| ours.contains(&bytes.as_slice()))
}

fn slot_has_foreign(grid: &Path, app: u32, suffix: &str, ours: &[&[u8]]) -> Result<bool> {
    let stems = slot_stems(app, suffix);
    for entry in fs::read_dir(grid)? {
        let path = entry?.path();
        if let Some(ext) = path.extension()
            && ext != "tmp"
            && path
                .file_stem()
                .is_some_and(|name| stems.iter().any(|s| name == s.as_str()))
            && (ext != "png" || ours.is_empty() || !matches_art(&path, ours))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A whole banner the game folder carries: a PNG of exactly the hero's size, which the builder writes beside the
/// executable when the player's own dump made one. It is decoded, not sampled: a truncated or corrupt file is not a
/// banner, and must never replace the launcher's own art.
fn whole_hero(bytes: &[u8]) -> bool {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = match decoder.read_info() {
        Ok(reader) => reader,
        Err(_) => return false,
    };
    let info = reader.info();
    if (info.width, info.height) != (1920, 620) {
        return false;
    }
    let Some(size) = reader.output_buffer_size() else {
        return false;
    };
    let mut frame = vec![0; size];
    reader.next_frame(&mut frame).is_ok()
}

fn artwork(library: &Path, app: u32, game: Option<&Path>, adding: bool) -> Result<()> {
    let grid = write_covers(library, app)?;
    let banner = game.and_then(game_banner);
    let hero = banner.as_deref().unwrap_or(BUNDLED_HEROES[0]);
    if has_custom_hero(&grid, app, hero)? {
        if banner.is_some() && adding {
            write_logo(&grid, app, BUNDLED_LOGOS[0])?;
        }
        return Ok(());
    }
    write_banner(&grid, app, hero, adding)
}

fn write_covers(library: &Path, app: u32) -> Result<PathBuf> {
    ensure!(
        library.file_name().is_some_and(|n| n == "shortcuts.vdf") && library.is_file(),
        "Steam did not name its shortcuts.vdf."
    );
    let grid = library.parent().unwrap().join("grid");
    fs::create_dir_all(&grid)?;
    write_slot(
        &grid,
        app,
        "",
        include_bytes!("../../assets/steam/capsule_920x430.png"),
    )?;
    write_slot(
        &grid,
        app,
        "p",
        include_bytes!("../../assets/steam/capsulep_600x900.png"),
    )?;
    Ok(grid)
}

// Match the builder's limit in build-assets/src/hero.rs.
const MAX_HERO_BYTES: u64 = 8 << 20;

fn game_banner(game: &Path) -> Option<Vec<u8>> {
    let bytes = read_art(&game.join("longshot_hero.png"), true, |len| {
        len <= MAX_HERO_BYTES
    })?;
    whole_hero(&bytes).then_some(bytes)
}

/// Both banners include the logo. An empty logo slot makes Steam draw the shortcut title over it.
fn transparent_logo() -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[0; 4])?;
    writer.finish()?;
    Ok(bytes)
}

fn has_custom_hero(grid: &Path, app: u32, hero: &[u8]) -> Result<bool> {
    let [current, previous, older] = BUNDLED_HEROES;
    slot_has_foreign(grid, app, "_hero", &[current, previous, older, hero])
}

fn slot_paths(grid: &Path, app: u32, suffix: &str) -> [PathBuf; 2] {
    slot_stems(app, suffix).map(|stem| grid.join(format!("{stem}.png")))
}

fn write_banner(grid: &Path, app: u32, hero: &[u8], adding: bool) -> Result<()> {
    write_pngs(grid, app, "_hero", hero, &BUNDLED_HEROES, true)?;
    // A player may have cleared both logos. Only fill an empty slot on an explicit add.
    if !adding
        && !slot_paths(grid, app, "_logo")
            .iter()
            .any(|path| path.is_file())
    {
        return Ok(());
    }
    write_logo(grid, app, &transparent_logo()?)
}

fn write_logo(grid: &Path, app: u32, bytes: &[u8]) -> Result<()> {
    let [current, previous, older] = BUNDLED_LOGOS;
    // A custom logo blocks new files, but the other ID may still have a bundled logo.
    let fill_missing = !slot_has_foreign(grid, app, "_logo", &[current, previous, older, bytes])?;
    write_pngs(grid, app, "_logo", bytes, &BUNDLED_LOGOS, fill_missing)
}

fn write_slot(grid: &Path, app: u32, suffix: &str, bytes: &[u8]) -> Result<()> {
    if slot_has_foreign(grid, app, suffix, &[])? {
        return Ok(());
    }
    write_pngs(grid, app, suffix, bytes, &[], true)
}

fn replace_art(
    path: &Path,
    bundled: &[&[u8]],
    write: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    let grid = path.parent().context("Missing Steam grid folder.")?;
    let mut temp = tempfile::NamedTempFile::new_in(grid)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    ensure!(
        matches_art(path, bundled),
        "Steam artwork changed during the update."
    );
    temp.persist(path)?;
    Ok(())
}

fn write_pngs(
    grid: &Path,
    app: u32,
    suffix: &str,
    bytes: &[u8],
    bundled: &[&[u8]],
    fill_missing: bool,
) -> Result<()> {
    for path in slot_paths(grid, app, suffix) {
        if path.try_exists()? {
            if !bundled.is_empty() && !matches_art(&path, &[bytes]) && matches_art(&path, bundled) {
                replace_art(&path, bundled, |file| Ok(file.write_all(bytes)?))?;
            }
            continue;
        }
        if !fill_missing {
            continue;
        }
        let mut temp = tempfile::NamedTempFile::new_in(grid)?;
        temp.write_all(bytes)?;
        if let Err(err) = temp.persist_noclobber(path)
            && err.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(err.error.into());
        }
    }
    Ok(())
}

fn game_id(app: u32) -> u64 {
    (u64::from(app) << 32) | 0x02000000
}

pub(super) fn route(ctx: &Context, exe: &Path) -> Option<Child> {
    if !cfg!(target_os = "linux")
        || ["SteamGameId", "SteamAppId"]
            .iter()
            .any(|s| home::variable(s).is_some())
        || std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|d| d.eq_ignore_ascii_case("gamescope"))
    {
        return None;
    }
    // Only a home that asked for, or already holds, our tile is routed through Steam.
    if !access::may_look(&ctx.home) {
        return None;
    }
    let library = library::library()?;
    let meta = library.metadata().ok()?;
    if meta.len() > 16 << 20 {
        return None;
    }
    let changed = meta.modified().ok()?;
    // The file's mtime must precede a currently running Steam client's start. An update
    // to a shortcut while Steam runs is visible only after the next Steam restart.
    let boot = fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("btime ")?.parse::<u64>().ok())?;
    let mut command = Command::new("getconf");
    super::process::restore_host_environment(&mut command);
    let ticks = command.arg("CLK_TCK").output().ok()?;
    let ticks = std::str::from_utf8(&ticks.stdout)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?
        .max(1);
    let active = fs::read_dir("/proc").ok()?.flatten().any(|e| {
        if e.file_name().to_string_lossy().parse::<u32>().is_err()
            || !fs::read_to_string(e.path().join("comm")).is_ok_and(|s| s.trim() == "steam")
        {
            return false;
        }
        let stat = fs::read_to_string(e.path().join("stat")).unwrap_or_default();
        let started = stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_ascii_whitespace().nth(19))
            .and_then(|s| s.parse::<u64>().ok());
        started
            .and_then(|t| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(boot + t / ticks)))
            .is_some_and(|t| t >= changed && t <= SystemTime::now())
    });
    if !active {
        return None;
    }
    let profile = home::read_json(&ctx.profile.join("profile.json")).ok()?;
    let (_, id) = library::Shortcuts::open(&library)?
        .owned_in(&ctx.home, exe, &ctx.profile, &name(&ctx.profile, &profile))
        .into_iter()
        .next()?;
    let mut command = Command::new("xdg-open");
    super::process::restore_host_environment(&mut command);
    let mut opener = command
        .arg(format!("steam://rungameid/{}", game_id(id)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    for _ in 0..20 {
        match opener.try_wait().ok()? {
            Some(s) if s.success() => return Some(opener),
            Some(_) => return None,
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    Some(opener)
}

/// A launcher-owned shortcut in the signed-in Steam account that points at a version being moved.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ShortcutMove {
    profile: std::path::PathBuf,
    library: std::path::PathBuf,
    title: String,
    id: u32,
    from: std::path::PathBuf,
    to: std::path::PathBuf,
    new_profile: std::path::PathBuf,
}

impl ShortcutMove {
    pub(crate) fn retarget(&self, home: &Path, forward: bool) -> Result<()> {
        let target = if forward { &self.to } else { &self.from };
        let exe = target.join(executable());
        let (old_profile, new_profile) = if forward {
            (&self.profile, &self.new_profile)
        } else {
            (&self.new_profile, &self.profile)
        };
        let present = || {
            library::Shortcuts::open(&self.library).is_some_and(|s| {
                s.owned_in(home, &exe, new_profile, &self.title)
                    .contains(&(self.title.clone(), self.id))
            })
        };
        if present() {
            return Ok(());
        }
        ensure!(
            library::library().as_deref() == Some(self.library.as_path()),
            "The signed-in Steam account changed."
        );
        let original = if forward { &self.from } else { &self.to };
        let original_builder = original.join(executable());
        library::prepare_retarget(
            home,
            &self.library,
            &self.title,
            &original_builder,
            old_profile,
            self.id,
        )?;
        let mut ctx = Context::load(home)?;
        ctx.profile = new_profile.clone();
        // Pass the already-verified Steam tile ID and prior target/profile so write_shortcut updates
        // the existing tile in place instead of looking it up under the new profile and failing in
        // add_tile (#456 F1).
        write_shortcut(
            &ctx,
            target,
            &self.title,
            None,
            false,
            Some((self.id, &original_builder, old_profile)),
            &Cancel::default(),
            &mut |_, _| {},
        )?;
        ensure!(
            present(),
            "Steam did not preserve the shortcut for {}.",
            self.title
        );
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub(crate) struct LibraryGuard(Option<std::path::PathBuf>);
    impl Drop for LibraryGuard {
        fn drop(&mut self) {
            library::set_test_library(self.0.take());
        }
    }

    pub(crate) fn use_test_library(path: &Path) -> LibraryGuard {
        LibraryGuard(library::set_test_library(Some(path.to_path_buf())))
    }

    pub(crate) fn add_launcher_tile(
        library_path: &Path,
        home: &Path,
        version: &Path,
        profile: &Path,
        title: &str,
    ) -> Result<u32> {
        let builder = version.join(executable());
        let (exe, options) = library::launcher_command(&builder, profile, home)?;
        library::add_tile(library_path, title, &exe, &options, None)
    }

    pub(crate) fn add_custom_tile(
        library_path: &Path,
        title: &str,
        exe: &str,
        options: &str,
    ) -> Result<u32> {
        library::add_tile(library_path, title, exe, options, None)
    }

    pub(crate) fn tile_owned_in(
        library_path: &Path,
        home: &Path,
        version: &Path,
        profile: &Path,
        title: &str,
    ) -> Option<u32> {
        let builder = version.join(executable());
        library::Shortcuts::open(library_path)?
            .owned_in(home, &builder, profile, title)
            .into_iter()
            .find(|(name, _)| name == title)
            .map(|(_, id)| id)
    }
}

pub(crate) fn shortcuts_to_move(home: &Path, from: &Path, to: &Path) -> Result<Vec<ShortcutMove>> {
    shortcuts_to_move_data(home, from, to, &home::data_dir(home)?.join("profiles"))
}

pub(crate) fn shortcuts_to_move_data(
    home: &Path,
    from: &Path,
    to: &Path,
    new_profiles: &Path,
) -> Result<Vec<ShortcutMove>> {
    if !access::may_look(home) {
        return Ok(Vec::new());
    }
    let Some(library) = library::library() else {
        return Ok(Vec::new());
    };
    if !library.is_file() || !home::data_dir(home)?.join("profiles").is_dir() {
        return Ok(Vec::new());
    }
    let snapshot =
        library::Shortcuts::open(&library).context("Could not read Steam's shortcuts.")?;
    let mut moves = Vec::new();
    for profile in crate::players::list_profiles(home)? {
        let dir = profile.dir;
        for (title, id) in snapshot.owned_in(
            home,
            &from.join(executable()),
            &dir,
            &name(&dir, &profile.file),
        ) {
            moves.push(ShortcutMove {
                profile: dir.clone(),
                library: library.clone(),
                title,
                id,
                from: from.into(),
                to: to.into(),
                new_profile: new_profiles.join(&profile.id),
            });
        }
    }
    Ok(moves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    /// A home that never asked Steam for anything: no versions, no legacy settings.
    fn fresh() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_settled_home_never_looks_for_steam() {
        let home = fresh();
        initialise_steam_access(home.path());
        let looks = Cell::new(0);
        let discover = || {
            looks.set(looks.get() + 1);
            None
        };
        migrate_shortcuts_with(home.path(), &discover).unwrap();
        assert_eq!(looks.get(), 0, "a home that never asked must not probe");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_shortcuts_file_that_cannot_be_asked_about_leaves_the_look_owed() {
        // Where the account's config folder should be there is a file, so asking about the
        // shortcut file inside it fails. That is not the account having no shortcuts: the answer
        // is unknown, and a later start that can read the folder gets the look.
        let home = fresh();
        std::fs::write(home.path().join("settings.json"), br#"{"steamTile":true}"#).unwrap();
        initialise_steam_access(home.path());
        let account = home.path().join("userdata/123");
        std::fs::create_dir_all(&account).unwrap();
        std::fs::write(account.join("config"), b"not a folder").unwrap();
        let discover = || Some(account.join("config/shortcuts.vdf"));
        migrate_shortcuts_with(home.path(), &discover).unwrap();
        assert!(
            access::load(home.path()).import.is_none(),
            "a folder we cannot read is not an empty library"
        );
        assert!(access::may_look(home.path()), "the look stays owed");
    }

    #[test]
    fn a_home_that_asked_looks_exactly_once_per_start() {
        let home = fresh();
        initialise_steam_access(home.path());
        access::mark_used(home.path()).unwrap();
        let looks = Cell::new(0);
        let discover = || {
            looks.set(looks.get() + 1);
            None
        };
        migrate_shortcuts_with(home.path(), &discover).unwrap();
        assert_eq!(looks.get(), 1);
        assert!(
            access::load(home.path()).used,
            "the click is the permission"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn an_account_without_a_shortcuts_file_spends_the_look() {
        let home = fresh();
        std::fs::write(home.path().join("settings.json"), br#"{"steamTile":true}"#).unwrap();
        initialise_steam_access(home.path());
        assert!(access::may_look(home.path()), "the home may hold a tile");
        let missing = home.path().join("userdata/123/config/shortcuts.vdf");
        let discover = || Some(missing.clone());
        migrate_shortcuts_with(home.path(), &discover).unwrap();
        assert!(
            access::load(home.path()).import.is_some(),
            "an account with no shortcut file has an empty library"
        );
        assert!(!access::may_look(home.path()));
    }

    #[cfg(not(windows))]
    #[test]
    fn a_look_that_finds_no_steam_is_not_spent() {
        let home = fresh();
        std::fs::write(home.path().join("settings.json"), br#"{"steamTile":true}"#).unwrap();
        initialise_steam_access(home.path());
        assert!(access::may_look(home.path()), "the home may hold a tile");
        let looks = Cell::new(0);
        let discover = || {
            looks.set(looks.get() + 1);
            None
        };
        migrate_shortcuts_with(home.path(), &discover).unwrap();
        assert_eq!(looks.get(), 1);
        assert!(access::load(home.path()).import.is_none());
        assert!(access::may_look(home.path()), "a later start tries again");
    }

    #[test]
    fn the_label_answers_from_the_record_without_steam() {
        let home = fresh();
        initialise_steam_access(home.path());
        let profile = home.path().join("profiles/default");
        std::fs::create_dir_all(&profile).unwrap();
        let record = json!({"name": "Angela"});
        let version = home.path().join("versions/v1");
        let builder = version.join(executable());
        let absent = || None;
        assert!(!installed_with(
            home.path(),
            &profile,
            &record,
            &builder,
            &absent
        ));
        access::remember(
            home.path(),
            &[access::Tile {
                title: "Longshot".into(),
                app: 42,
                profile: "default".into(),
                version: version_key(&version),
            }],
        )
        .unwrap();
        // Steam cannot be read here at all: the last known answer stands.
        assert!(installed_with(
            home.path(),
            &profile,
            &record,
            &builder,
            &absent
        ));
    }

    #[test]
    fn shortcut_titles_prefer_the_version_over_the_commit() {
        for (tag, expected) in [
            ("v4.1.0", "v4.1.0"),
            ("v4.2.0-rc.1", "v4.2.0-rc.1"),
            ("nightly-320-01234567", "Nightly 320"),
            ("nightly-320-01234567-dirty", "Nightly 320"),
            ("nightly-x-01234567", "nightly-x-01234567"),
            ("pr-2822-1234abcd", "Pull request #2822 · 1234abcd"),
            ("main-1234abcd", "1234abcd"),
        ] {
            assert_eq!(
                shortcut_title("Longshot", tag),
                format!("Longshot · {expected}")
            );
        }
        assert_eq!(
            shortcut_title("Longshot (Link)", "v4.1.0"),
            "Longshot (Link) · v4.1.0"
        );
    }

    #[test]
    fn different_pull_request_revisions_keep_distinct_ids_after_removal() -> Result<()> {
        let steam = fresh();
        let path = steam.path().join("shortcuts.vdf");
        let add = |tag| -> Result<_> {
            let title = library::Shortcuts::open(&path)
                .unwrap()
                .available_title(&shortcut_title("Longshot", tag), "game");
            let id = library::add_tile(&path, &title, "launcher", "--play game", Some("game"))?;
            Ok((title, id))
        };
        let (title, first) = add("pr-2822-1234abcd")?;
        library::remove_tile(&path, &title, first)?;
        let (_, second) = add("pr-2822-7d5f9718")?;
        assert_ne!(first, second);
        assert_eq!(add("pr-2822-1234abcd")?.1, first);
        Ok(())
    }

    #[test]
    fn an_unusable_grid_does_not_prevent_adding_a_shortcut() -> Result<()> {
        let home = fresh();
        let steam = fresh();
        let path = steam.path().join("shortcuts.vdf");
        let grid = steam.path().join("grid");
        fs::write(&grid, b"leave me alone")?;
        let discover = || Some(path.clone());
        set_launcher_tile_with(home.path(), true, &discover)?;
        let mut root = vdf::parse(&fs::read(&path)?)?;
        let tile = root.map_mut("shortcuts").map_mut("0");
        assert_eq!(tile.str("AppName"), LAUNCHER_TILE);
        assert_eq!(tile.str("icon"), "");
        assert!(access::recorded(home.path(), "", ""));
        assert_eq!(fs::read(grid)?, b"leave me alone");
        Ok(())
    }

    #[test]
    fn refreshing_a_launcher_tile_leaves_a_blank_icon_alone() -> Result<()> {
        let home = fresh();
        let steam = fresh();
        let path = steam.path().join("shortcuts.vdf");
        let discover = || Some(path.clone());
        set_launcher_tile_with(home.path(), true, &discover)?;
        let mut root = vdf::parse(&fs::read(&path)?)?;
        let tile = root.map_mut("shortcuts").map_mut("0");
        let icon = PathBuf::from(tile.str("icon"));
        fs::remove_file(&icon)?;
        for (key, value) in &mut tile.0 {
            if key == "icon" {
                *value = vdf::Value::Str(String::new());
            }
        }
        let blank = vdf::dump(&root);
        fs::write(&path, &blank)?;
        assert!(launcher_tile_present_with(home.path(), &discover));
        assert_eq!(fs::read(&path)?, blank);
        assert!(!icon.exists());
        Ok(())
    }

    #[test]
    fn a_missing_steam_keeps_the_launcher_tile_record() {
        let home = fresh();
        initialise_steam_access(home.path());
        let absent = || None;
        assert!(!launcher_tile_present_with(home.path(), &absent));
        access::remember(
            home.path(),
            &[access::Tile {
                title: LAUNCHER_TILE.into(),
                app: 7,
                profile: String::new(),
                version: String::new(),
            }],
        )
        .unwrap();
        assert!(
            launcher_tile_present_with(home.path(), &absent),
            "an unreadable Steam must not erase what was verified"
        );
    }
}

#[cfg(test)]
mod hero_art {
    use super::{artwork, whole_hero};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const BUNDLED_HERO: &[u8] = include_bytes!("../../assets/steam/hero_1920x620.png");
    const PREVIOUS_HERO: &[u8] = include_bytes!("../../assets/steam/previous/hero_1920x620.png");
    const PREVIOUS_LOGO: &[u8] = include_bytes!("../../assets/steam/previous/logo_998x323.png");
    const OLDER_HERO: &[u8] = include_bytes!("../../assets/steam/older/hero_1920x620.png");
    const OLDER_LOGO: &[u8] = include_bytes!("../../assets/steam/older/logo_998x323.png");

    #[test]
    fn grid_art_must_match_the_whole_file() -> anyhow::Result<()> {
        let grid = tempfile::tempdir()?;
        let path = grid.path().join("42_hero.png");
        fs::write(&path, b"our art")?;
        assert!(super::matches_art(&path, &[b"our art"]));
        assert!(!super::matches_art(&path, &[b"our"]));
        assert!(!super::matches_art(&path, &[b"new art"]));
        #[cfg(unix)]
        {
            let link = grid.path().join("43_hero.png");
            std::os::unix::fs::symlink(&path, &link)?;
            assert!(!super::matches_art(&link, &[b"our art"]));
        }
        Ok(())
    }

    #[test]
    fn whole_hero_is_a_complete_png_of_the_heros_own_size() {
        assert!(whole_hero(BUNDLED_HERO), "the bundled hero is a whole one");
        assert!(
            whole_hero(PREVIOUS_HERO),
            "the hero the released launcher ships is a whole one too"
        );
        assert!(whole_hero(OLDER_HERO), "and the Rust port's");
        assert!(
            !whole_hero(&BUNDLED_HERO[..BUNDLED_HERO.len() / 2]),
            "a truncated file is not"
        );
        let mut wrong = BUNDLED_HERO.to_vec();
        wrong[16..20].copy_from_slice(&1920u32.to_be_bytes());
        wrong[20..24].copy_from_slice(&621u32.to_be_bytes());
        assert!(!whole_hero(&wrong), "a banner of another size is not used");
        assert!(!whole_hero(b"not a png"));
        // (a signature, an IHDR of the right size and an IEND, with no image data: a file that only looks whole)
        let mut hollow = Vec::new();
        hollow.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let mut chunk = |kind: &[u8; 4], body: &[u8]| {
            hollow.extend_from_slice(&(body.len() as u32).to_be_bytes());
            hollow.extend_from_slice(kind);
            hollow.extend_from_slice(body);
            hollow.extend_from_slice(&[0, 0, 0, 0]); // (a CRC the decoder recomputes far enough to refuse)
        };
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1920u32.to_be_bytes());
        ihdr.extend_from_slice(&620u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IEND", &[]);
        assert!(
            !whole_hero(&hollow),
            "header-shaped but no image data is not a banner"
        );
    }

    /// A library of its own, a game folder of its own, and (when asked) the art an older launcher left in the grid.
    fn stage(
        banner: Option<&[u8]>,
        grid: &[(&str, &[u8])],
    ) -> anyhow::Result<(tempfile::TempDir, std::path::PathBuf, std::path::PathBuf)> {
        let root = tempfile::tempdir()?;
        let library = root.path().join("shortcuts.vdf");
        fs::write(&library, b"shortcuts")?;
        let game = root.path().join("builds/default");
        fs::create_dir_all(&game)?;
        if let Some(bytes) = banner {
            fs::write(game.join("longshot_hero.png"), bytes)?;
        }
        let dir = root.path().join("grid");
        fs::create_dir_all(&dir)?;
        for (name, bytes) in grid {
            fs::write(dir.join(format!("{name}.png")), bytes)?;
        }
        Ok((root, library, game))
    }

    fn assert_transparent_logo(grid: &std::path::Path, id: u32) -> anyhow::Result<()> {
        for stem in super::slot_stems(id, "_logo") {
            let bytes = fs::read(grid.join(format!("{stem}.png")))?;
            let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
            let mut pixel = [255; 4];
            let frame = reader.next_frame(&mut pixel)?;
            assert_eq!(frame.color_type, png::ColorType::Rgba);
            assert_eq!(pixel[3], 0);
        }
        Ok(())
    }

    fn default_banner_path(root: &Path) -> anyhow::Result<PathBuf> {
        use crate::game::{fake_listed_version, registry};
        let version = root.join("versions/installed");
        fake_listed_version(&version, "installed")?;
        registry::set_default(root, Some("installed"))?;
        Ok(version.join("builds/default/longshot_hero.png"))
    }

    fn add_launcher(root: &Path, path: &Path) -> anyhow::Result<u32> {
        super::set_launcher_tile_with(root, true, &|| Some(path.to_owned()))?;
        let (_, id) = super::library::Shortcuts::open(path)
            .unwrap()
            .claimed(super::LAUNCHER_TILE)
            .unwrap();
        Ok(id)
    }

    #[test]
    fn only_the_current_launcher_gets_the_default_builds_banner() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let banner = a_builds_banner();
        fs::write(default_banner_path(root)?, &banner)?;
        let steam = tempfile::tempdir()?;
        let path = steam.path().join("shortcuts.vdf");
        let discover = || Some(path.clone());
        let grid = steam.path().join("grid");
        let other =
            super::library::add_tile(&path, super::LAUNCHER_TILE, "other-launcher", "", None)?;
        artwork(&path, other, None, true)?;
        super::access::mark_used(root)?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert_eq!(
            fs::read(grid.join(format!("{other}_hero.png")))?,
            BUNDLED_HERO
        );

        let id = add_launcher(root, &path)?;
        let heroes = super::slot_stems(id, "_hero").map(|stem| grid.join(format!("{stem}.png")));
        assert_transparent_logo(&grid, id)?;

        for hero in &heroes {
            assert_eq!(fs::read(hero)?, banner);
            fs::remove_file(hero)?;
        }
        assert!(super::launcher_tile_present_with(root, &discover));
        assert!(heroes.iter().all(|hero| !hero.exists()));
        Ok(())
    }

    #[test]
    fn launcher_repairs_a_single_transparent_logo_on_refresh_and_readd() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        fs::write(default_banner_path(root)?, a_builds_banner())?;
        let steam = tempfile::tempdir()?;
        let path = steam.path().join("shortcuts.vdf");
        let grid = steam.path().join("grid");
        let discover = || Some(path.clone());
        let id = add_launcher(root, &path)?;
        let [short, long] =
            super::slot_stems(id, "_logo").map(|stem| grid.join(format!("{stem}.png")));

        fs::remove_file(&short)?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert_transparent_logo(&grid, id)?;
        super::set_launcher_tile_with(root, false, &discover)?;
        fs::remove_file(&long)?;
        assert_eq!(add_launcher(root, &path)?, id);
        assert_transparent_logo(&grid, id)?;

        fs::write(&long, PREVIOUS_LOGO)?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert_transparent_logo(&grid, id)?;

        fs::remove_file(&short)?;
        fs::remove_file(&long)?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert!(!short.exists() && !long.exists());
        Ok(())
    }

    #[test]
    fn game_logo_repair_respects_custom_and_cleared_slots() -> anyhow::Result<()> {
        let (_root, library, game) = stage(None, &[])?;
        let grid = library.parent().unwrap().join("grid");
        let [short, long] =
            super::slot_stems(42, "_logo").map(|stem| grid.join(format!("{stem}.png")));
        artwork(&library, 42, Some(&game), true)?;
        fs::remove_file(&short)?;
        let jpeg = short.with_extension("jpg");
        fs::write(&jpeg, b"custom logo")?;
        artwork(&library, 42, Some(&game), false)?;
        assert!(!short.exists());
        assert_eq!(fs::read(&jpeg)?, b"custom logo");
        fs::remove_file(jpeg)?;
        artwork(&library, 42, Some(&game), false)?;
        assert_transparent_logo(&grid, 42)?;
        fs::remove_file(&short)?;
        fs::remove_file(&long)?;
        artwork(&library, 42, Some(&game), false)?;
        assert!(!short.exists() && !long.exists());
        Ok(())
    }

    #[test]
    fn the_launcher_restores_only_the_missing_copy_of_a_generated_banner() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let banner = a_builds_banner();
        fs::write(default_banner_path(root)?, &banner)?;
        let steam = tempfile::tempdir()?;
        let path = steam.path().join("shortcuts.vdf");
        let discover = || Some(path.clone());
        let id = add_launcher(root, &path)?;
        let before = fs::read(&path)?;
        let grid = steam.path().join("grid");
        let [short, long] = super::slot_stems(id, "_hero").map(|s| grid.join(format!("{s}.png")));
        let logo = grid.join(format!("{id}_logo.png"));
        fs::write(&logo, b"custom logo")?;

        fs::remove_file(&short)?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert_eq!(fs::read(&short)?, banner);
        assert_eq!(fs::read(&long)?, banner);
        assert_eq!(fs::read(&path)?, before);

        super::set_launcher_tile_with(root, false, &discover)?;
        fs::remove_file(&long)?;
        assert_eq!(add_launcher(root, &path)?, id);
        assert_eq!(fs::read(&long)?, banner);
        assert_eq!(fs::read(&logo)?, b"custom logo");

        fs::remove_file(&short)?;
        fs::write(&long, b"custom banner")?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert!(!short.exists());
        assert_eq!(fs::read(long)?, b"custom banner");
        Ok(())
    }

    #[test]
    fn a_failed_replacement_keeps_the_previous_banner() -> anyhow::Result<()> {
        use std::io::Write;
        let grid = tempfile::tempdir()?;
        let path = grid.path().join("42_hero.png");
        fs::write(&path, BUNDLED_HERO)?;
        let result = super::replace_art(&path, &super::BUNDLED_HEROES, |file| {
            file.write_all(b"incomplete")?;
            anyhow::bail!("out of space")
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path)?, BUNDLED_HERO);

        let result = super::replace_art(&path, &super::BUNDLED_HEROES, |_| {
            fs::write(&path, b"player artwork")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(path)?, b"player artwork");
        Ok(())
    }

    #[test]
    fn a_later_build_replaces_only_the_launchers_bundled_banner() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let steam = tempfile::tempdir()?;
        let path = steam.path().join("shortcuts.vdf");
        let discover = || Some(path.clone());
        let id = add_launcher(root, &path)?;
        let before = fs::read(&path)?;
        let grid = steam.path().join("grid");
        let heroes = super::slot_stems(id, "_hero").map(|stem| grid.join(format!("{stem}.png")));
        assert_eq!(fs::read(&heroes[0])?, BUNDLED_HERO);
        assert_transparent_logo(&grid, id)?;

        let generated = default_banner_path(root)?;
        fs::write(&generated, b"incomplete")?;
        assert!(super::launcher_tile_present_with(root, &discover));
        assert_eq!(fs::read(&heroes[0])?, BUNDLED_HERO);

        let banner = a_builds_banner();
        fs::write(generated, &banner)?;
        assert!(super::launcher_tile_present_with(root, &discover));
        for hero in &heroes {
            assert_eq!(fs::read(hero)?, banner);
        }
        assert_transparent_logo(&grid, id)?;
        assert_eq!(fs::read(&path)?, before);
        Ok(())
    }

    #[test]
    fn an_oversized_banner_leaves_the_bundled_art_in_place() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let steam = tempfile::tempdir()?;
        let path = steam.path().join("shortcuts.vdf");
        let id = add_launcher(root, &path)?;
        let generated = default_banner_path(root)?;
        fs::write(&generated, a_builds_banner())?;
        fs::File::options()
            .write(true)
            .open(generated)?
            .set_len(super::MAX_HERO_BYTES + 1)?;

        let discover = || Some(path.clone());
        assert!(super::launcher_tile_present_with(root, &discover));
        for stem in super::slot_stems(id, "_hero") {
            let hero = steam.path().join("grid").join(format!("{stem}.png"));
            assert_eq!(fs::read(hero)?, BUNDLED_HERO);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_banner_pipe_without_a_writer_does_not_block() -> anyhow::Result<()> {
        let game = tempfile::tempdir()?;
        let path = game.path().join("longshot_hero.png");
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

        let (send, recv) = std::sync::mpsc::channel();
        let folder = game.path().to_owned();
        std::thread::spawn(move || send.send(super::game_banner(&folder)).unwrap());
        assert!(
            recv.recv_timeout(std::time::Duration::from_secs(5))?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn the_launcher_preserves_custom_art_on_refresh_and_readd() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let root = home.path();
        let steam = tempfile::tempdir()?;
        let path = steam.path().join("shortcuts.vdf");
        let discover = || Some(path.clone());
        let id = add_launcher(root, &path)?;
        let grid = steam.path().join("grid");
        let jpg = grid.join(format!("{id}_hero.jpg"));
        fs::write(&jpg, b"custom")?;
        for stem in super::slot_stems(id, "_logo") {
            fs::remove_file(grid.join(format!("{stem}.png")))?;
        }
        fs::write(default_banner_path(root)?, a_builds_banner())?;
        assert!(super::launcher_tile_present_with(root, &discover));
        super::set_launcher_tile_with(root, false, &discover)?;
        assert_eq!(add_launcher(root, &path)?, id);
        assert_eq!(fs::read(jpg)?, b"custom");
        assert_eq!(fs::read(grid.join(format!("{id}_hero.png")))?, BUNDLED_HERO);
        for stem in super::slot_stems(id, "_logo") {
            assert!(!grid.join(format!("{stem}.png")).exists());
        }
        Ok(())
    }

    #[test]
    fn a_game_fills_the_missing_banner_only_when_the_other_copy_matches() -> anyhow::Result<()> {
        let banner = a_builds_banner();
        let (_root, library, game) = stage(Some(&banner), &[("42_hero", &banner)])?;
        let grid = library.parent().unwrap().join("grid");
        let long = grid.join(format!("{}_hero.png", super::game_id(42)));
        artwork(&library, 42, Some(&game), true)?;
        assert_eq!(fs::read(&long)?, banner);

        fs::remove_file(&long)?;
        fs::write(long.with_extension("jpg"), b"custom")?;
        artwork(&library, 42, Some(&game), true)?;
        assert!(!long.exists());
        assert_eq!(fs::read(long.with_extension("jpg"))?, b"custom");
        Ok(())
    }

    #[test]
    fn the_game_banner_gets_a_transparent_logo_in_both_slots() -> anyhow::Result<()> {
        let (_root, library, game) = stage(Some(PREVIOUS_HERO), &[])?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(
            fs::read(grid.join("42_hero.png"))?,
            PREVIOUS_HERO,
            "the game folder's banner is the hero"
        );
        assert_transparent_logo(&grid, 42)?;
        Ok(())
    }

    /// A whole 1920x620 PNG that is nobody's shipped artwork: the stand-in for what a build makes in its own folder.
    fn a_builds_banner() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1920, 620);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("header");
            writer
                .write_image_data(&vec![7u8; 1920 * 620 * 3])
                .expect("pixels");
        }
        bytes
    }

    #[test]
    fn a_custom_logo_on_one_id_allows_replacing_the_other_bundled_logo() -> anyhow::Result<()> {
        let banner = a_builds_banner();
        let (_root, library, game) = stage(Some(&banner), &[])?;
        let grid = library.parent().unwrap().join("grid");
        let [short, long] = super::slot_paths(&grid, 42, "_logo");
        for (custom, bundled) in [(&short, &long), (&long, &short)] {
            fs::write(custom, b"custom logo")?;
            fs::write(bundled, PREVIOUS_LOGO)?;
            artwork(&library, 42, Some(&game), false)?;
            assert_eq!(fs::read(custom)?, b"custom logo");
            assert!(fs::read(bundled)? == super::transparent_logo()?);
        }
        Ok(())
    }

    #[test]
    fn a_custom_logo_stays_over_the_game_banner() -> anyhow::Result<()> {
        let banner = a_builds_banner();
        let (_root, library, game) = stage(Some(&banner), &[("42_logo", b"custom logo")])?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, banner);
        assert_eq!(fs::read(grid.join("42_logo.png"))?, b"custom logo");
        assert!(
            !grid
                .join(format!("{}_logo.png", super::game_id(42)))
                .exists()
        );
        Ok(())
    }

    #[test]
    fn a_players_jpeg_logo_is_not_given_a_competing_png() -> anyhow::Result<()> {
        let banner = a_builds_banner();
        let root = tempfile::tempdir()?;
        let library = root.path().join("shortcuts.vdf");
        fs::write(&library, b"shortcuts")?;
        let game = root.path().join("builds/default");
        fs::create_dir_all(&game)?;
        fs::write(game.join("longshot_hero.png"), &banner)?;
        let dir = root.path().join("grid");
        fs::create_dir_all(&dir)?;
        let hero = b"a player's own jpeg hero".to_vec();
        let logo = b"a player's own jpeg logo".to_vec();
        fs::write(dir.join("42_hero.jpg"), &hero)?;
        fs::write(dir.join("42_logo.jpg"), &logo)?;
        artwork(&library, 42, Some(&game), true)?;
        assert_eq!(fs::read(dir.join("42_hero.jpg"))?, hero);
        assert_eq!(fs::read(dir.join("42_logo.jpg"))?, logo);
        assert!(
            !dir.join("42_logo.png").exists(),
            "the player's own logo holds the slot in its own format"
        );
        Ok(())
    }

    #[test]
    fn a_players_jpeg_hero_holds_the_slot_and_keeps_its_logo() -> anyhow::Result<()> {
        let banner = a_builds_banner();
        let root = tempfile::tempdir()?;
        let library = root.path().join("shortcuts.vdf");
        fs::write(&library, b"shortcuts")?;
        let game = root.path().join("builds/default");
        fs::create_dir_all(&game)?;
        fs::write(game.join("longshot_hero.png"), &banner)?;
        let dir = root.path().join("grid");
        fs::create_dir_all(&dir)?;
        let jpeg = b"a player's own jpeg hero".to_vec();
        fs::write(dir.join("42_hero.jpg"), &jpeg)?;
        fs::write(dir.join("42_logo.png"), PREVIOUS_LOGO)?;
        artwork(&library, 42, Some(&game), true)?;
        assert_eq!(
            fs::read(dir.join("42_hero.jpg"))?,
            jpeg,
            "the player's own hero is untouched, whatever its format"
        );
        assert_eq!(
            fs::read(dir.join("42_logo.png"))?,
            include_bytes!("../../assets/steam/logo_998x323.png").as_slice(),
            "the launcher's logo comes back, current bytes"
        );
        assert!(
            !dir.join("42_hero.png").exists(),
            "the banner cannot take a slot a player's hero holds"
        );
        Ok(())
    }

    #[test]
    fn an_upgrade_retires_the_art_the_released_launcher_shipped() -> anyhow::Result<()> {
        // (a tile as the current release wrote it: its hero and logo, the bytes main carries, byte for byte)
        let banner = a_builds_banner();
        let (_root, library, game) = stage(
            Some(&banner),
            &[("42_hero", PREVIOUS_HERO), ("42_logo", PREVIOUS_LOGO)],
        )?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(
            fs::read(grid.join("42_hero.png"))?,
            banner,
            "the release's hero gives way to the build's banner"
        );
        assert_transparent_logo(&grid, 42)?;
        Ok(())
    }

    #[test]
    fn an_upgrade_from_the_rust_port_release_is_retired_too() -> anyhow::Result<()> {
        let banner = a_builds_banner();
        let (_root, library, game) = stage(
            Some(&banner),
            &[("42_hero", OLDER_HERO), ("42_logo", OLDER_LOGO)],
        )?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, banner);
        assert_transparent_logo(&grid, 42)?;
        Ok(())
    }

    #[test]
    fn an_upgrade_retires_the_previously_shipped_art() -> anyhow::Result<()> {
        let (_root, library, game) = stage(
            Some(PREVIOUS_HERO),
            &[("42_hero", BUNDLED_HERO), ("42_logo", PREVIOUS_LOGO)],
        )?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, PREVIOUS_HERO);
        assert!(
            !fs::read(grid.join("42_logo.png")).is_ok_and(|bytes| bytes == PREVIOUS_LOGO),
            "the previously shipped logo is recognised as the launcher's own"
        );
        Ok(())
    }

    #[test]
    fn a_heros_own_art_keeps_its_slot_and_the_logo_stays() -> anyhow::Result<()> {
        let player = b"a banner the player made";
        let (_root, library, game) = stage(Some(PREVIOUS_HERO), &[("42_hero", player)])?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, player, "untouched");
        assert!(grid.join("42_logo.png").is_file(), "the logo still belongs");
        Ok(())
    }

    #[test]
    fn a_game_without_a_banner_uses_the_bundled_hero_and_transparent_logo() -> anyhow::Result<()> {
        let (_root, library, game) = stage(None, &[])?;
        artwork(&library, 42, Some(&game), true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, BUNDLED_HERO);
        assert_transparent_logo(&grid, 42)?;
        Ok(())
    }

    #[test]
    fn bundled_art_loses_the_extra_logo_when_the_shortcut_is_added_again() -> anyhow::Result<()> {
        let (_root, library, _) = stage(
            None,
            &[
                ("42_hero", BUNDLED_HERO),
                ("42_logo", super::BUNDLED_LOGOS[0]),
            ],
        )?;
        artwork(&library, 42, None, true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, BUNDLED_HERO);
        assert_transparent_logo(&grid, 42)?;
        Ok(())
    }

    #[test]
    fn readding_the_launcher_leaves_a_custom_banner_without_a_logo_alone() -> anyhow::Result<()> {
        let (_root, library, _) = stage(None, &[("42_hero", b"custom banner")])?;
        artwork(&library, 42, None, true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, b"custom banner");
        for stem in super::slot_stems(42, "_logo") {
            assert!(!grid.join(format!("{stem}.png")).exists());
        }
        for suffix in ["", "p"] {
            assert!(grid.join(format!("42{suffix}.png")).is_file());
        }
        Ok(())
    }

    #[test]
    fn the_bundled_banner_keeps_a_custom_logo() -> anyhow::Result<()> {
        let (_root, library, _) = stage(None, &[("42_logo", b"custom logo")])?;
        artwork(&library, 42, None, true)?;
        let grid = library.parent().unwrap().join("grid");
        assert_eq!(fs::read(grid.join("42_hero.png"))?, BUNDLED_HERO);
        assert_eq!(fs::read(grid.join("42_logo.png"))?, b"custom logo");
        Ok(())
    }
}
