//! Only archives attributable to this game. Never sweep a system-wide driver
//! folder or a cache override supplied by Steam or by the player.
use super::{Cache, Kind, children, direct, players};
use anyhow::{Context, Result, ensure};
#[cfg(windows)]
use std::collections::BTreeSet;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, Ord, PartialOrd, PartialEq, Eq)]
pub(in crate::storage) enum Layout {
    Nvidia,
    #[cfg(windows)]
    Amd,
    #[cfg(windows)]
    Intel,
    #[cfg(not(windows))]
    Mesa,
}

fn add(
    rows: &mut BTreeMap<PathBuf, Cache>,
    path: &Path,
    layout: Layout,
    label: &str,
) -> Result<()> {
    super::register(rows, path, Kind::Driver(layout), label)
}

pub(super) fn discover(
    root: &Path,
    work: &Path,
    builds: &[PathBuf],
    rows: &mut BTreeMap<PathBuf, Cache>,
) -> Result<()> {
    let nvidia = crate::i18n::now("NVIDIA shader cache");
    #[cfg(windows)]
    {
        let _ = (root, work);
        let Some(local) = crate::home::variable("LOCALAPPDATA").filter(|p| p.is_absolute()) else {
            return Ok(());
        };
        let amd = local.join("AMD/VkCache");
        if !builds.is_empty() && direct(&amd) && players::is_dir(&amd) {
            let prefixes: BTreeSet<_> = builds
                .iter()
                .filter_map(|dir| {
                    let game = dir.join("longshot-game.exe");
                    if !players::is_file(&game) || !direct(&game) {
                        return None;
                    }
                    amd_prefix(crate::fsx::plain(&game.canonicalize().ok()?).to_str()?)
                })
                .collect();
            for entry in children(&amd).unwrap_or_default() {
                if amd_archive(&entry, &prefixes) {
                    add(
                        rows,
                        &entry,
                        Layout::Amd,
                        &crate::i18n::now("AMD Vulkan shader cache"),
                    )?;
                }
            }
        }
        // Only the game's AppContainer. Neither GLCache/DXCache nor Intel's
        // shared Local and LocalLow caches identify which game owns an entry.
        let container = local.join("Packages/longshot.game/AC");
        let intel = crate::i18n::now("Intel shader cache");
        for (dir, layout, label) in [
            ("NVIDIA/GLCache", Layout::Nvidia, &nvidia),
            ("Intel/ShaderCache", Layout::Intel, &intel),
            ("LocalLow/Intel/ShaderCache", Layout::Intel, &intel),
        ] {
            let path = container.join(dir);
            if players::is_dir(&path) {
                add(rows, &path, layout, label)?;
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = builds;
        // Follow build-core/driver_caches.rs for installed and portable launchers.
        let base = if crate::home::is_portable(root) {
            Some(work.join("longshot-builder/driver-cache"))
        } else {
            crate::home::system_cache_folder().map(|dir| dir.join("longshot"))
        };
        if let Some(base) = base {
            let gl = base.join("nvidia/GLCache");
            if players::is_dir(&gl) {
                add(rows, &gl, Layout::Nvidia, &nvidia)?;
            }
            let mesa = base.join("mesa/mesa_shader_cache_db");
            if players::is_dir(&mesa) {
                add(
                    rows,
                    &mesa,
                    Layout::Mesa,
                    &crate::i18n::now("Mesa shader cache"),
                )?;
            }
        }
    }
    Ok(())
}

// AMD XGL pipeline_binary_cache.cpp hashes the whole zero-padded executable
// buffer, then PAL Compact64 folds the two words. Omit ambiguous encodings,
// truncated paths and short prefixes. Never guess from archive age or size.
#[cfg(windows)]
fn amd_prefix(exe: &str) -> Option<String> {
    use std::hash::Hasher;
    let mut buffer = [0u8; 257];
    if !exe.is_ascii() || exe.len() >= buffer.len() {
        return None;
    }
    buffer[..exe.len()].copy_from_slice(exe.as_bytes());
    let mut hasher = metrohash::MetroHash128::new();
    hasher.write(&buffer);
    let (a, b) = hasher.finish128();
    let prefix = format!("{:X}", (a ^ b).rotate_left(32));
    (prefix.len() == 16).then_some(prefix)
}

#[cfg(windows)]
fn amd_archive(path: &Path, prefixes: &BTreeSet<String>) -> bool {
    use std::io::Read;
    let Some(stem) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|s| s.strip_suffix(".parc"))
    else {
        return false;
    };
    let key = match stem.split_once('_') {
        Some((base, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")) => base,
        None => stem,
        _ => return false,
    };
    if key.len() != 32
        || !key.bytes().all(|c| c.is_ascii_hexdigit())
        || !prefixes.contains(&key[..16])
        || !players::is_file(path)
    {
        return false;
    }
    // PAL archive version 1.3, a 52-byte header followed by its first entry.
    let mut bytes = [0; 56];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok()
        && bytes[16..28] == [1, 0, 0, 0, 3, 0, 0, 0, 52, 0, 0, 0]
        && &bytes[52..] == b"NTRY"
}

fn hex(name: &str) -> bool {
    (2..=128).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

// Mesa's default database, used by Intel ANV and AMD RADV among others.
// Only the builder's own location is eligible, never the system or Steam cache.
#[cfg(any(not(windows), test))]
fn mesa_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for part in std::iter::once(root.to_owned()).chain(children(root)?) {
        if part != root
            && !(players::is_dir(&part)
                && part
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_prefix("part"))
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())))
        {
            continue;
        }
        for name in ["mesa_cache.db", "mesa_cache.idx"] {
            let path = part.join(name);
            if players::is_file(&path) {
                files.push(path);
            }
        }
    }
    Ok(files)
}

pub(super) fn files(path: &Path, layout: Layout) -> Result<Vec<PathBuf>> {
    #[cfg(windows)]
    if layout == Layout::Amd {
        ensure!(players::is_file(path), "The AMD shader archive changed.");
        return Ok(vec![path.to_owned()]);
    }
    #[cfg(windows)]
    if layout == Layout::Intel {
        return Ok(children(path)?
            .into_iter()
            .filter(|file| {
                file.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.len() == 64 && hex(s))
                    && players::is_file(file)
            })
            .collect());
    }
    #[cfg(not(windows))]
    if layout == Layout::Mesa {
        return mesa_files(path);
    }
    let mut found = Vec::new();
    let mut dirs = vec![(path.to_owned(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        for entry in children(&dir)? {
            let Some(name) = entry.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if depth < 2 && hex(name) && players::is_dir(&entry) {
                dirs.push((entry, depth + 1));
            } else if let Some((stem, "bin" | "toc")) = name.rsplit_once('.')
                && (hex(stem) || matches!(stem, "longshot-game" | "Longshot" | "longshot-game.exe"))
                && players::is_file(&entry)
            {
                found.push(entry);
            }
        }
    }
    Ok(found)
}

pub(super) fn hold(file: &Path, identity: (u64, u64, u64)) -> Result<fs::File> {
    ensure!(direct(file), "The driver cache location changed.");
    let mut open = fs::File::options();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE);
    }
    let handle = open
        .open(file)
        .context("Could not open the driver shader cache for cleanup.")?;
    #[cfg(windows)]
    let current = crate::storage::handle_identity(&handle);
    #[cfg(unix)]
    let current = crate::storage::file_identity(file, &handle.metadata()?);
    ensure!(
        current == Some(identity),
        "The driver shader cache changed. Refresh Storage and try again."
    );
    #[cfg(unix)]
    handle
        .try_lock()
        .context("The driver shader cache is busy.")?;
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::super::{Options, Plan};
    use super::*;

    #[test]
    fn mesa_only_includes_database_files_in_numbered_parts() -> Result<()> {
        let t = tempfile::tempdir()?;
        for dir in ["part0", "part15", "part", "part2.bak"] {
            let part = t.path().join(dir);
            fs::create_dir_all(&part)?;
            for name in ["mesa_cache.db", "mesa_cache.idx", "notes"] {
                fs::write(part.join(name), b"fixture")?;
            }
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(t.path().join("part0"), t.path().join("part1"))?;
        let files = mesa_files(t.path())?;
        assert_eq!(files.len(), 4);
        assert!(files.iter().all(
            |f| f.starts_with(t.path().join("part0")) || f.starts_with(t.path().join("part15"))
        ));
        Ok(())
    }

    #[test]
    fn nvidia_files_are_opt_in_and_limited_to_known_cache_layouts() -> Result<()> {
        let t = tempfile::tempdir()?;
        let gl = t.path().join("nvidia/GLCache");
        let sub = gl.join("0123abcd/ef");
        fs::create_dir_all(&sub)?;
        for path in [
            sub.join("deadbeef.bin"),
            sub.join("deadbeef.toc"),
            gl.join("notes.bin"),
            gl.join("deadbeef.txt"),
            t.path().join("deadbeef.bin"),
        ] {
            fs::write(path, b"fixture")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(t.path(), gl.join("abcd"))?;
        let mut rows = BTreeMap::new();
        add(&mut rows, &gl, Layout::Nvidia, "NVIDIA")?;
        let cache = rows.values().next().unwrap();
        let files = cache.files(t.path())?;
        assert_eq!(files.len(), 2);
        assert!(
            files
                .keys()
                .all(|f| f.parent() == Some(sub.canonicalize().unwrap().as_path()))
        );
        let mut plan = Plan::default();
        plan.record(cache, &files)?;
        assert_eq!(plan.available(), (false, false, true));
        assert!(plan.summary_for(Options::default()).0.is_empty());
        assert!(
            plan.summary_for(Options {
                driver: true,
                ..Default::default()
            }) == plan.summary()
        );
        let first = files.keys().next().unwrap();
        let identity = crate::storage::file_identity(first, &first.metadata()?).unwrap();
        let lock = hold(first, identity)?;
        assert!(hold(first, identity).is_err());
        fs::remove_file(first)?;
        drop(lock);
        assert!(gl.join("notes.bin").exists() && t.path().join("deadbeef.bin").exists());
        Ok(())
    }

    #[test]
    fn driver_clear_keeps_shared_and_unrelated_archives() -> Result<()> {
        // Isolate driver directories from the other tests and the player.
        const CHILD: &str = "LONGSHOT_TEST_DRIVER_CACHES";
        #[cfg(windows)]
        const GL: &str = "Packages/longshot.game/AC/NVIDIA/GLCache";
        #[cfg(not(windows))]
        const GL: &str = "longshot/nvidia/GLCache";
        let Some(local) = crate::home::variable(CHILD) else {
            let tmp = tempfile::tempdir()?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "storage::shaders::driver::tests::driver_clear_keeps_shared_and_unrelated_archives"])
                .env(CHILD, tmp.path())
                .env("LOCALAPPDATA", tmp.path())
                .env("XDG_CACHE_HOME", tmp.path())
                .env("LONGSHOT_LAUNCHER_HOME", tmp.path().join("launcher"))
                .env("LONGSHOT_SHADER_STORE", tmp.path().join(GL))
                .output()?;
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        };
        assert_eq!(crate::home::variable("LOCALAPPDATA").as_ref(), Some(&local));
        assert_eq!(
            crate::home::variable("XDG_CACHE_HOME").as_ref(),
            Some(&local)
        );
        assert!(local.read_dir()?.next().is_none());
        let root = local.join("launcher");
        fs::create_dir_all(root.join("profiles"))?;
        let work = root.join("work");
        // The last version was uninstalled. Dedicated caches remain attributable
        // even though there's no executable for an AMD archive match.
        let cache = work.join("longshot-builder/shaders/Stamp/0123456789abcdef");
        fs::create_dir_all(&cache)?;
        let program = cache.join("longshot_programs.bin");
        fs::write(&program, b"program")?;
        let store = local.join(GL);
        assert_eq!(
            crate::home::variable("LONGSHOT_SHADER_STORE").as_ref(),
            Some(&store)
        );
        super::super::tests::store_pair(&store)?;
        let gl = store.join("abc123.bin");
        let shared = local.join("NVIDIA/GLCache/abc123.bin");
        let dx = local.join("NVIDIA/DXCache/abc123.bin");
        let unrelated = local.join("AMD/VkCache/0123456789ABCDEF1234567890ABCDEF.parc");
        #[cfg(windows)]
        let intel = local
            .join("Packages/longshot.game/AC/iNTel/shaderCACHE")
            .join("fa".repeat(32));
        #[cfg(not(windows))]
        let intel = local.join("longshot/mesa/mesa_shader_cache_db/part0/mesa_cache.db");
        let other = intel.with_file_name("abc123.bin");
        #[cfg(windows)]
        let intel_shared = local.join("Intel/ShaderCache").join("fa".repeat(32));
        #[cfg(not(windows))]
        let intel_shared = local.join("mesa_shader_cache_db/part0/mesa_cache.db");
        for file in [&gl, &shared, &dx, &unrelated, &intel, &other, &intel_shared] {
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, b"fixture")?;
        }
        let alias = gl.with_file_name("abc456.bin");
        fs::hard_link(&gl, &alias)?;
        // More distinct driver files than this child can open simultaneously.
        #[cfg(target_os = "linux")]
        {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // This process runs only this test. Lower its soft limit, never the parent's.
            unsafe {
                assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
                limit.rlim_cur = limit.rlim_cur.min(64);
                assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
            }
        }
        for n in 0..96 {
            fs::write(store.join(format!("{n:08x}.bin")), b"x")?;
        }
        let measure = || -> Result<Plan> { Ok(crate::storage::measure(&root)?.shader_plan(0, "")) };
        let plan = measure()?;
        let opts = Options {
            driver: true,
            ..Default::default()
        };
        let clear = |opts| {
            super::super::clear_reviewed(
                &root,
                &work,
                Some(&store),
                &plan.clone().selected(opts),
                opts,
            )
        };
        let busy = fs::File::open(&gl)?;
        #[cfg(unix)]
        busy.try_lock()?;
        assert!(clear(opts).is_err());
        assert!(program.exists() && store.join("spirv.pack").exists());
        drop(busy);
        clear(Options::default())?;
        assert!(!store.join("spirv.pack").exists());
        assert!(!program.exists() && gl.exists() && intel.exists());
        let drivers = measure()?.selected(opts);
        assert_eq!(drivers.summary().0, "110 B");
        super::super::clear_reviewed(&root, &work, Some(&store), &drivers, opts)?;
        assert!(measure()?.selected(opts).summary().0.is_empty());
        assert!(!gl.exists() && !alias.exists() && !intel.exists());
        assert!(other.exists() && intel_shared.exists());
        assert!(shared.exists() && dx.exists() && unrelated.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn amd_needs_the_registered_executable_hash_and_a_recognised_archive() -> Result<()> {
        let t = tempfile::tempdir()?;
        let prefix = amd_prefix(r"C:\Games\Demo\builds\default\longshot-game.exe").unwrap();
        assert_eq!(prefix, "80FB051EE1FAB1BC");
        assert!(amd_prefix(&"x".repeat(257)).is_none());
        let prefixes = BTreeSet::from([prefix.clone()]);
        let mut header = [0; 56];
        header[16] = 1;
        header[20] = 3;
        header[24] = 52;
        header[52..].copy_from_slice(b"NTRY");
        for (name, expected) in [
            (format!("{prefix}1234567890ABCDEF.parc"), true),
            (format!("{prefix}1234567890ABCDEF_1.parc"), true),
            (format!("{prefix}1234567890ABCDEF_other.parc"), false),
            ("0123456789ABCDEF1234567890ABCDEF.parc".into(), false),
        ] {
            let file = t.path().join(name);
            fs::write(&file, header)?;
            assert_eq!(amd_archive(&file, &prefixes), expected);
            fs::write(&file, b"unknown contents")?;
            assert!(!amd_archive(&file, &prefixes));
        }
        Ok(())
    }
}
