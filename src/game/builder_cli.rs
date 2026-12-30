//! The builder's command line, in one place: every builder the launcher starts is made by [`invoke`].
//!
//! The launcher speaks the builder's protocol 2 (Longshot's `docs/dev/reference/build.md`, "Protocol"): the player's
//! commands take their places from the environment alone (`LONGSHOT_CACHE`, `LONGSHOT_STORE`,
//! `LONGSHOT_SHADER_STORE`, set by `Context::command_for`, and `LONGSHOT_BUILDER_EXE`, set here), the profile as
//! `--profile <dir>`, and `--output json` (a shortcut's play alone: `--output user`, the builder's own windows). No `--cache`, `--store`, `--work`, `--root`, `--profile-id`,
//! `--no-self-update` or `--builder-exe` flag goes to a builder any more.
//!
//! A builder of another protocol is never called with these flags: [`protocol`] asks its `info` once (remembered by
//! the program's size and time) and [`invoke`] refuses it with [`OldBuilder`], which says to update the version.
use super::process::{Cancel, Context, run};
use anyhow::{Result, bail, ensure};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

/// How long a builder's first `info` may take before its protocol is given up on. A builder that has not run since
/// the PC started has taken 12 to 15 s on Windows to answer (its 175 MB file read from disk and scanned), so a
/// slow start is waited for, and only the first one: the answer is remembered ([`save_known`]).
const PROTOCOL_TIMEOUT: Duration = Duration::from_secs(90);

/// The protocols found, kept between runs of the launcher (in its home folder), by program, size and time.
const KNOWN_FILE: &str = "builder-protocols.json";

/// The builder protocol this launcher speaks (`info`'s `protocol`).
pub(super) const PROTOCOL: u64 = 2;

/// What a `build --profile` writes into the profile and then builds.
pub(super) struct Build<'a> {
    pub game: &'a Path,
    pub language: &'a str,
    pub upscalers: &'a [&'static str],
    pub prepare_shaders: bool,
    pub jobs: u32,
    /// `--streamline on|off`, the profile's choice of NVIDIA Streamline: `None` for a builder whose `info` does
    /// not list the `streamline` capability, which would refuse the flag.
    pub streamline: Option<bool>,
}

/// Start in VR's setting: the game's VR Headset row on for this run alone (the builder's `play --set`, never
/// saved), so the row stays the player's saved choice. Every builder of protocol 2 takes it.
pub(super) const HEADSET_FOR_THE_RUN: &str = "system/graphics:headset=1";
/// The game's profiling mode (docs/user/performance-report.md): `1` records the run into the game folder's
/// `diagnostics/logs/profile-<date>-<time>/`. The game reads it from its environment, which the builder passes on.
pub(super) const PROFILER_VAR: &str = "HOS_PROFILE";

/// What a play is for, beyond the game as the profile has it: Play, or an entry of the play menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Run {
    /// Play.
    #[default]
    Plain,
    /// Start in VR: the game's VR Headset row on for this run alone, `--set` [`HEADSET_FOR_THE_RUN`].
    Headset,
    /// Profiler: the game's profiling mode for this run, [`PROFILER_VAR`]`=1`.
    Profiler,
    /// Benchmark: the game's built-in benchmark for this run, `play --benchmark`.
    Benchmark,
}

impl Run {
    /// The menu's entry `name` (row-menu.slint's command) for a play started at once: Start in VR (`vr`) goes
    /// through its panel first, so it is none here.
    pub(super) fn of_menu(name: &str) -> Option<Self> {
        match name {
            "profiler" => Some(Self::Profiler),
            "benchmark" => Some(Self::Benchmark),
            _ => None,
        }
    }
}

/// One builder command of protocol 2.
pub(super) enum Invoke<'a> {
    /// `check --game <file>`: whether the player's copy is the supported one.
    Check {
        game: &'a Path,
    },
    /// `build --profile <dir>` with the settings it writes into the profile; it prepares the shaders itself.
    Build(Build<'a>),
    /// `play --profile <dir>`: built when it must be, then the game. `own_windows`: `--output user`, the builder's
    /// progress window and message boxes, for a shortcut that leaves the launcher out of sight; else `--output json`,
    /// its events for the launcher's Launch page. `run`: what the play is for ([`Run`]); `benchmark_out`: a
    /// Benchmark's result file (`--benchmark-out`).
    Play {
        own_windows: bool,
        run: Run,
        benchmark_out: Option<&'a Path>,
    },
    /// `info --profile <dir>`: what the builder, the profile and its game folder are, the protocol among it.
    Info,
    /// `fetch <tag> --out <folder> [--from <folder> ...]`: another release's builder installed into `out`.
    Fetch {
        tag: &'a str,
        out: &'a Path,
        from: &'a [PathBuf],
    },
    /// `from-source --self --archive <path> --commit <sha> --out <folder> --name <version>`: the version folder of a
    /// commit's source, made of itself by the builder compiled from that very source. `archive`: the commit's archive
    /// (the one downloaded, or a pull request stack's merge).
    FromSource {
        archive: &'a Path,
        commit: &'a str,
        out: &'a Path,
        name: &'a str,
    },
    /// `verify --out <folder>`: a game folder's files checked against its record.
    Verify {
        out: &'a Path,
    },
    /// `extract-romfs --game <file> --out <folder>`.
    ExtractRomfs {
        game: &'a Path,
        out: &'a Path,
    },
    /// `perf-report <game folder> --send`.
    PerfReport {
        folder: &'a Path,
    },
    Modpack,
    Fits,
    PreparePack,
    /// The caller adds the mod command and its words. Cache is the mod store’s cache.
    Mod {
        cache: &'a Path,
    },
    /// `runtimes import <zip>`: an upscaler's vendor files the player downloaded, checked against the builder's pins and
    /// put in the builder cache (`LONGSHOT_CACHE`, the one its builds use).
    RuntimesImport {
        from: &'a Path,
    },
}

impl Invoke<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Check { .. } => "check",
            Self::Build(_) => "build",
            Self::Play { .. } => "play",
            Self::Info => "info",
            Self::Fetch { .. } => "fetch",
            Self::FromSource { .. } => "from-source",
            Self::Verify { .. } => "verify",
            Self::ExtractRomfs { .. } => "extract-romfs",
            Self::PerfReport { .. } => "perf-report",
            Self::Mod { .. } => "mod",
            Self::Modpack => "modpack",
            Self::Fits => "fits",
            Self::PreparePack => "build",
            Self::RuntimesImport { .. } => "runtimes",
        }
    }
}

/// The command for `kind`, run by the builder `exe` for the context's profile: the environment's places, the
/// subcommand, its flags, and `--output json`. A builder of another protocol is refused ([`OldBuilder`]).
pub(super) fn invoke(ctx: &Context, exe: &Path, kind: Invoke<'_>) -> Result<Command> {
    invoke_for(ctx, exe, kind, false)
}

/// [`invoke`]; `independent`: a play that outlives the launcher (process::launch_program).
pub(super) fn invoke_for(
    ctx: &Context,
    exe: &Path,
    kind: Invoke<'_>,
    independent: bool,
) -> Result<Command> {
    if !matches!(kind, Invoke::Info) {
        require(ctx, exe)?;
    }
    let play = matches!(kind, Invoke::Play { .. });
    let mut cmd = ctx.command_for(exe, play, independent)?;
    // `longshot_version.txt` names the program that made the game folder: the launcher.
    cmd.env(
        "LONGSHOT_BUILDER_EXE",
        super::process::launcher_executable()?,
    );
    cmd.arg(kind.name());
    arguments(&mut cmd, ctx, &kind);
    Ok(cmd)
}

/// `kind`'s flags after its subcommand, `--output json` last (`--output user` for a play with its own windows).
fn arguments(cmd: &mut Command, ctx: &Context, kind: &Invoke<'_>) {
    let profile = |cmd: &mut Command| {
        if let Some((parent, name)) = crate::modpacks::split(&ctx.profile) {
            cmd.arg("--profile").arg(parent).arg("--modpack").arg(name);
        } else {
            cmd.arg("--profile").arg(ctx.profile.as_path());
        }
    };
    match kind {
        Invoke::Check { game } => {
            cmd.arg("--game").arg(game);
        }
        Invoke::Build(args) => {
            profile(cmd);
            build_settings(cmd, args);
            if ctx.statistics() {
                cmd.arg("--send-build-statistics");
            }
        }
        Invoke::Play {
            own_windows,
            run,
            benchmark_out,
        } => {
            profile(cmd);
            if ctx.statistics() {
                cmd.arg("--send-build-statistics");
            }
            match run {
                Run::Plain => {}
                Run::Headset => {
                    cmd.args(["--set", HEADSET_FOR_THE_RUN]);
                }
                Run::Profiler => {
                    // (after command_for, which takes an inherited HOS_PROFILE out of every builder command)
                    cmd.env(PROFILER_VAR, "1");
                }
                Run::Benchmark => {
                    cmd.arg("--benchmark");
                    if let Some(out) = benchmark_out {
                        cmd.arg("--benchmark-out").arg(out);
                    }
                }
            }
            if *own_windows {
                // Named, not left to the builder's guess: Steam can give it a terminal-less stderr either way.
                cmd.args(["--output", "user"]);
                return;
            }
        }
        Invoke::Info | Invoke::PreparePack | Invoke::Modpack | Invoke::Fits => {
            profile(cmd);
        }
        Invoke::Fetch { tag, out, from } => {
            cmd.arg(tag).arg("--out").arg(out);
            for folder in *from {
                cmd.arg("--from").arg(folder);
            }
        }
        Invoke::FromSource {
            archive,
            commit,
            out,
            name,
        } => {
            cmd.arg("--self")
                .arg("--archive")
                .arg(archive)
                .arg("--commit")
                .arg(commit)
                .arg("--out")
                .arg(out)
                .arg("--name")
                .arg(name);
        }
        Invoke::Verify { out } => {
            cmd.arg("--out").arg(out);
        }
        Invoke::ExtractRomfs { game, out } => {
            cmd.arg("--game").arg(game).arg("--out").arg(out);
        }
        Invoke::PerfReport { folder } => {
            cmd.arg(folder).arg("--send");
        }
        Invoke::Mod { cache } => {
            // The mod store may live apart from the build files (crate::mod_store).
            cmd.env("LONGSHOT_CACHE", cache);
            profile(cmd);
        }
        Invoke::RuntimesImport { from } => {
            cmd.arg("import").arg(from);
        }
    }
    cmd.args(["--output", "json"]);
}

/// `build --profile`'s settings: each written into the profile's profile.json by the builder.
fn build_settings(cmd: &mut Command, args: &Build<'_>) {
    cmd.arg("--game")
        .arg(args.game)
        .arg("--language")
        .arg(args.language)
        .arg("--upscaler")
        .arg(if args.upscalers.is_empty() {
            "none".to_string()
        } else {
            args.upscalers.join(",")
        });
    // The player accepted these vendors' terms before choosing their upscalers.
    let licenses: Vec<_> = args
        .upscalers
        .iter()
        .filter_map(|module| super::licenses::vendor(module))
        .collect();
    if !licenses.is_empty() {
        cmd.arg("--accept-licenses").arg(licenses.join(","));
    }
    cmd.arg("--prepare-shaders")
        .arg(if args.prepare_shaders { "on" } else { "off" })
        .arg("--jobs")
        .arg(args.jobs.to_string());
    // Always said when the builder can: the profile is shared between versions and may hold another's choice.
    if let Some(on) = args.streamline {
        cmd.arg("--streamline").arg(if on { "on" } else { "off" });
    }
}

/// A version whose builder speaks another protocol: it is updated, never called with this launcher's flags.
#[derive(Debug)]
pub(super) struct OldBuilder {
    pub protocol: Option<u64>,
}
impl std::fmt::Display for OldBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.protocol {
            Some(n) if n > PROTOCOL => write!(
                f,
                "This version is newer than this launcher (builder protocol {n}). Update the launcher to play it."
            ),
            _ => f.write_str(
                "This version was made for an older launcher. Choose Update on the Versions page to play it.",
            ),
        }
    }
}
impl std::error::Error for OldBuilder {}

/// What an `info` of a builder said that stays true for its program: its protocol and `capabilities.builder`.
#[derive(Clone)]
struct Known {
    protocol: Option<u64>,
    capabilities: Vec<String>,
}

/// The builders already asked, by program, its size and time (an update in place changes them).
pub(crate) type Key = (PathBuf, u64, Option<SystemTime>);
static PROTOCOLS: Mutex<Option<HashMap<Key, Known>>> = Mutex::new(None);
/// The home folder whose [`KNOWN_FILE`] was read into [`PROTOCOLS`].
static LOADED: Mutex<Option<PathBuf>> = Mutex::new(None);
/// One lock per builder program: a builder is asked once at a time, and the others wait for its answer.
static ASKING: Mutex<Option<HashMap<PathBuf, Arc<AtomicBool>>>> = Mutex::new(None);

/// The turn to ask one builder, given back when dropped.
struct Turn(Arc<AtomicBool>);
impl Drop for Turn {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(crate) fn key(exe: &Path) -> Option<Key> {
    let meta = std::fs::metadata(exe).ok()?;
    Some((exe.to_owned(), meta.len(), meta.modified().ok()))
}

fn nanos(time: Option<SystemTime>) -> Option<u128> {
    time?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

/// What an earlier run of the launcher learned (once per process): a builder whose size and time are the same is the
/// same builder, so a restart does not wait for a cold program to answer again. A row without `capabilities` (written
/// by a launcher that kept only the protocol) is left out: that builder is asked once more, rather than taken for one
/// that can do nothing.
fn load_known(ctx: &Context) {
    load_known_at(&ctx.home);
}

fn load_known_at(home: &Path) {
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if loaded.as_deref() == Some(home) {
        return;
    }
    *loaded = Some(home.to_owned());
    let Ok(file) = crate::home::read_json(&home.join(KNOWN_FILE)) else {
        return;
    };
    let mut known = PROTOCOLS.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_with(HashMap::new);
    for row in file["builders"].as_array().into_iter().flatten() {
        let (Some(path), Some(len), Some(time), Some(capabilities)) = (
            row["path"].as_str(),
            row["size"].as_u64(),
            row["modified"]
                .as_str()
                .and_then(|t| t.parse::<u128>().ok()),
            row["capabilities"].as_array(),
        ) else {
            continue;
        };
        let Some(key) = key(Path::new(path)) else {
            continue;
        };
        if key.1 == len && nanos(key.2) == Some(time) {
            known.entry(key).or_insert_with(|| Known {
                protocol: row["protocol"].as_u64(),
                capabilities: capabilities
                    .iter()
                    .filter_map(|name| name.as_str().map(str::to_owned))
                    .collect(),
            });
        }
    }
}

/// [`PROTOCOLS`], for the builders still there as they were, written to [`KNOWN_FILE`]. A failure to write is not one
/// to tell the player: the builder is asked again next time.
fn save_known(ctx: &Context) {
    let rows: Vec<_> = PROTOCOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .flatten()
        .filter(|(k, _)| key(&k.0).is_some_and(|now| now == **k))
        .filter_map(|((path, size, time), known)| {
            Some(serde_json::json!({
                "path": path,
                "size": size,
                "modified": nanos(*time)?.to_string(),
                "protocol": known.protocol,
                "capabilities": known.capabilities,
            }))
        })
        .collect();
    let _ = crate::home::write_json(
        &ctx.home.join(KNOWN_FILE),
        &serde_json::json!({ "builders": rows }),
    );
}

/// Wait for the turn to ask the builder `exe`, or for `cancel`. Whoever has it asks; the others then find the answer.
fn take_turn(exe: &Path, cancel: &Cancel) -> Result<Turn> {
    let taken = ASKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .entry(exe.to_owned())
        .or_default()
        .clone();
    loop {
        cancel.check()?;
        if taken
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(Turn(taken));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// The protocol the builder `exe` says in `info`; `None` for one that says none (before protocol 2). A builder asked
/// by another thread is waited for, not asked again at the same time (each ask that gave up killed the builder
/// partway through a slow start).
pub(super) fn protocol(ctx: &Context, exe: &Path) -> Result<Option<u64>> {
    Ok(known_or_asked(ctx, exe)?.protocol)
}

/// What a builder's usage (`--help`) says it takes of play's switches. No `info` capability names either, and an older
/// builder passes a switch it does not know on to the game, which then plays as usual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    /// `play --benchmark` (Longshot's nightly-1408 and later).
    pub benchmark: bool,
    /// `play --set`, Start in VR's (every release of protocol 2; not the nightlies from before it).
    pub set: bool,
}

impl Usage {
    /// What the usage text `usage` names.
    fn of(usage: &str) -> Self {
        Self {
            benchmark: usage.contains("--benchmark"),
            set: usage.contains("--set"),
        }
    }
}

/// What the builders' usage said ([`usage_known`]), kept between runs of the launcher.
const USAGE_FILE: &str = "builder-usage.json";
/// The builders whose usage was read, by program, its size and time.
static USAGE: Mutex<Option<HashMap<Key, Usage>>> = Mutex::new(None);
/// When each builder that could not be asked (it did not start, or did not answer in time) last failed: not an answer,
/// only a wait before the menus' rows ask it again ([`RETRY_AFTER`]). Never kept on disk.
static UNREADABLE: Mutex<Option<HashMap<Key, std::time::Instant>>> = Mutex::new(None);
/// How long the menus' rows wait before asking again a builder that could not be asked: a refresh of the rows does not
/// start another probe of it at once, and a builder that failed once is asked again soon after.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// The home folder whose [`USAGE_FILE`] was read into [`USAGE`].
static USAGE_LOADED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// What the builder `exe` takes, as far as is known without asking it: from this run or an earlier one
/// ([`USAGE_FILE`]); nothing, for now, for a builder that could not be asked within the last [`RETRY_AFTER`]. `None`: to
/// be asked ([`probe_usage`]).
pub(super) fn usage_known(home: &Path, exe: &Path) -> Option<Usage> {
    let key = key(exe)?;
    if let Some(usage) = answered(home, &key) {
        return Some(usage);
    }
    let mut failed = UNREADABLE.lock().unwrap_or_else(|e| e.into_inner());
    let failed = failed.get_or_insert_with(HashMap::new);
    match failed.get(&key) {
        Some(at) if at.elapsed() < RETRY_AFTER => Some(Usage::default()),
        Some(_) => {
            failed.remove(&key);
            None
        }
        None => None,
    }
}

/// How long the menus' rows still wait before asking again the builder `exe`, which could not be asked
/// ([`RETRY_AFTER`]); `None` when it is not waiting.
pub(super) fn retry_in(exe: &Path) -> Option<Duration> {
    let key = key(exe)?;
    let failed = UNREADABLE.lock().unwrap_or_else(|e| e.into_inner());
    let at = failed.as_ref()?.get(&key)?;
    Some(RETRY_AFTER.saturating_sub(at.elapsed()))
}

/// A builder's completed answer, from this run or an earlier one ([`USAGE_FILE`], read once per home).
fn answered(home: &Path, key: &Key) -> Option<Usage> {
    {
        let mut loaded = USAGE_LOADED.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.as_deref() != Some(home) {
            *loaded = Some(home.to_owned());
            let mut known = USAGE.lock().unwrap_or_else(|e| e.into_inner());
            let known = known.get_or_insert_with(HashMap::new);
            let file = crate::home::read_json(&home.join(USAGE_FILE)).unwrap_or_default();
            for row in file["builders"].as_array().into_iter().flatten() {
                // (a row from before `set` was kept is left out: that builder is asked again)
                let (Some(path), Some(size), Some(time), Some(benchmark), Some(set)) = (
                    row["path"].as_str(),
                    row["size"].as_u64(),
                    row["modified"]
                        .as_str()
                        .and_then(|t| t.parse::<u128>().ok()),
                    row["benchmark"].as_bool(),
                    row["set"].as_bool(),
                ) else {
                    continue;
                };
                if let Some(now) = self::key(Path::new(path))
                    && now.1 == size
                    && nanos(now.2) == Some(time)
                {
                    known.entry(now).or_insert(Usage { benchmark, set });
                }
            }
        }
    }
    USAGE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|known| known.get(key).copied())
}

/// What the builder `exe` takes: its usage (`--help`), asked once per program; an answer is kept in [`USAGE_FILE`]. A
/// builder that cannot be asked takes nothing this time, and is asked again at the next call (the menus' rows wait
/// [`RETRY_AFTER`] first: [`usage_known`]).
pub(super) fn probe_usage(home: &Path, exe: &Path) -> Usage {
    let Some(key) = key(exe) else {
        return Usage::default();
    };
    if let Some(usage) = answered(home, &key) {
        return usage;
    }
    let Some(text) = usage_of(home, exe, USAGE_WAIT) else {
        UNREADABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(key, std::time::Instant::now());
        return Usage::default();
    };
    UNREADABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .remove(&key);
    let usage = Usage::of(&text);
    let rows: Vec<_> = {
        let mut known = USAGE.lock().unwrap_or_else(|e| e.into_inner());
        let known = known.get_or_insert_with(HashMap::new);
        known.insert(key, usage);
        known
            .iter()
            .filter(|(k, _)| self::key(&k.0).is_some_and(|now| now == **k))
            .filter_map(|((path, size, time), usage)| {
                Some(serde_json::json!({
                    "path": path,
                    "size": size,
                    "modified": nanos(*time)?.to_string(),
                    "benchmark": usage.benchmark,
                    "set": usage.set,
                }))
            })
            .collect()
    };
    let _ = crate::home::write_json(
        &home.join(USAGE_FILE),
        &serde_json::json!({ "builders": rows }),
    );
    usage
}

/// How long a builder may take to print its usage, its output read to the end.
const USAGE_WAIT: Duration = Duration::from_secs(10);

/// The builder `exe`'s usage (`--help`, on its standard output), asked as every builder command is
/// ([`Context::command_for`]: its environment, no console window). `None` when it cannot be started, ends in failure or
/// says nothing, its output cannot be read to the end ([`whole_answer`]), or its output is not whole within `wait`
/// ([`USAGE_WAIT`]; then it, and what it started, are ended).
fn usage_of(home: &Path, exe: &Path, wait: Duration) -> Option<String> {
    let ctx = Context::load(home).ok()?;
    let mut command = ctx.command_for(exe, false, false).ok()?;
    command
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    // (whatever it starts is ended with it: on Unix a process group of its own, on Windows a job that ends all of its
    // processes when it is closed, as the play's)
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    let (job, mut child) = super::process::ChildJob::spawn(&mut command, true).ok()?;
    #[cfg(not(windows))]
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    // (read on a thread: a builder that fills the pipe still ends; the read itself is waited for no longer than the
    // rest, as a program the builder started may hold the pipe open after it ended)
    let (text, read) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = String::new();
        let whole = std::io::Read::read_to_string(&mut stdout, &mut out).map(|_| out);
        let _ = text.send(whole);
    });
    let deadline = std::time::Instant::now() + wait;
    let end = |child: &mut std::process::Child| {
        #[cfg(not(windows))]
        super::process::kill_tree(child);
        #[cfg(windows)]
        {
            let _ = job.terminate();
            let _ = child.kill();
        }
        let _ = child.wait();
    };
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            end(&mut child);
            return None;
        }
        if let Some(status) = child.try_wait().ok()? {
            return match read
                .recv_timeout(left)
                .ok()
                .and_then(|read| whole_answer(status.success(), read))
            {
                Some(text) => Some(text),
                None => {
                    end(&mut child);
                    None
                }
            };
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A usage query's output `read`, as an answer only when it is whole: the builder ended in success (`success`), its
/// output was read to the end, and it said something. A builder that started, then failed or said nothing, or whose
/// output could not be read to the end (what was read before the error is no answer), was not asked.
fn whole_answer(success: bool, read: std::io::Result<String>) -> Option<String> {
    read.ok().filter(|text| success && !text.trim().is_empty())
}

/// Whether the builder `exe` says it can do `name` (`info`'s `capabilities.builder`), asked once per program.
pub(super) fn can(ctx: &Context, exe: &Path, name: &str) -> Result<bool> {
    Ok(known_or_asked(ctx, exe)?
        .capabilities
        .iter()
        .any(|c| c == name))
}

/// What `exe`'s `info` said: from this run or an earlier one ([`load_known`]), else asked once it is this thread's
/// turn ([`take_turn`]).
fn known_or_asked(ctx: &Context, exe: &Path) -> Result<Known> {
    load_known(ctx);
    if let Some(known) = known(exe) {
        return Ok(known);
    }
    let cancel = Cancel::default();
    let _turn = take_turn(exe, &cancel)?;
    if let Some(known) = known(exe) {
        return Ok(known);
    }
    let info = ask(ctx, exe, PROTOCOL_TIMEOUT, &cancel)?;
    Ok(Known {
        protocol: info_protocol(&info),
        capabilities: builder_capabilities(&info),
    })
}

/// The protocol already known for `exe`, without asking it.
pub(super) fn known_protocol(exe: &Path) -> Option<Option<u64>> {
    known(exe).map(|k| k.protocol)
}

/// Whether `exe` can do `name`, when an earlier `info` of it said, without asking it.
pub(super) fn known_can(exe: &Path, name: &str) -> Option<bool> {
    known(exe).map(|k| k.capabilities.iter().any(|c| c == name))
}

/// [`known_can`], with what this launcher home's earlier runs learned ([`load_known`]); the builder is never asked here,
/// so none when it never was
pub(super) fn known_can_at(home: &Path, exe: &Path, name: &str) -> Option<bool> {
    load_known_at(home);
    known_can(exe, name)
}

fn known(exe: &Path) -> Option<Known> {
    let key = key(exe)?;
    PROTOCOLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .get(&key)
        .cloned()
}

/// `info`'s `protocol`.
pub(super) fn info_protocol(info: &serde_json::Value) -> Option<u64> {
    info["protocol"].as_u64()
}

/// What the launcher may ask of a builder, from its `info` answer (`capabilities.builder`).
pub(super) fn builder_capabilities(info: &serde_json::Value) -> Vec<String> {
    info["capabilities"]["builder"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect()
}

/// Remember the protocol and capabilities an `info` of `exe` said.
fn note_info(exe: &Path, info: &serde_json::Value) {
    if let Some(key) = key(exe) {
        PROTOCOLS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(
                key,
                Known {
                    protocol: info_protocol(info),
                    capabilities: builder_capabilities(info),
                },
            );
    }
}

/// Take the file `exe` for a builder of this protocol without asking it, for a test of what a command carries.
#[cfg(test)]
pub(super) fn assume_speaks(exe: &Path) {
    note_info(exe, &serde_json::json!({ "protocol": PROTOCOL }));
}

/// Take the file `exe` for a builder of this protocol that can do `capabilities`, without asking it (tests).
#[cfg(test)]
pub(super) fn assume_can(exe: &Path, capabilities: &[&str]) {
    note_info(
        exe,
        &serde_json::json!({ "protocol": PROTOCOL, "capabilities": {"builder": capabilities} }),
    );
}

/// Refuse a builder of another protocol ([`OldBuilder`]).
pub(super) fn require(ctx: &Context, exe: &Path) -> Result<()> {
    match protocol(ctx, exe)? {
        Some(PROTOCOL) => Ok(()),
        protocol => Err(OldBuilder { protocol }.into()),
    }
}

/// Whether the builder `exe` speaks this launcher's protocol (an unanswered `info`: no).
pub(super) fn speaks(ctx: &Context, exe: &Path) -> bool {
    protocol(ctx, exe).is_ok_and(|p| p == Some(PROTOCOL))
}

/// `info --profile` run, ended after `timeout` or when `cancel` is raised: its event (its protocol remembered). The
/// time counts from the builder's start, not from the wait for another ask of it to end.
pub(super) fn info(
    ctx: &Context,
    exe: &Path,
    timeout: Duration,
    cancel: &Cancel,
) -> Result<serde_json::Value> {
    let _turn = take_turn(exe, cancel)?;
    ask(ctx, exe, timeout, cancel)
}

/// `runtimes import <from>` by the builder `exe`: its answer (`{"files": n, "ready": [...]}`), or the builder's own
/// words for why it took nothing. Not in the builder's turn, which only `info` asks take: `invoke` may itself ask the
/// builder its protocol, in that turn.
pub(super) fn import_runtimes(
    ctx: &Context,
    exe: &Path,
    from: &Path,
    cancel: &Cancel,
) -> Result<serde_json::Value> {
    let cmd = invoke(ctx, exe, Invoke::RuntimesImport { from })?;
    run(cmd, "info", cancel, &mut |_, _| {})?.require("Adding the files")
}

/// [`info`] by whoever has the turn.
fn ask(ctx: &Context, exe: &Path, timeout: Duration, cancel: &Cancel) -> Result<serde_json::Value> {
    let cmd = invoke(ctx, exe, Invoke::Info)?;
    let (done, watch) = std::sync::mpsc::channel::<()>();
    let deadline = cancel.clone();
    std::thread::spawn(move || {
        if watch.recv_timeout(timeout) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            deadline.expire();
        }
    });
    let answer = run(cmd, "info", cancel, &mut |_, _| {});
    let _ = done.send(());
    if answer.is_err() && cancel.expired() {
        crate::diagnostics::event("Builder check timed out");
        bail!(
            "Longshot's builder did not answer within {} seconds. It may still be starting for the first time: try again in a moment.",
            timeout.as_secs()
        );
    }
    let info = answer?.require("Checking the builder")?;
    ensure!(info.is_object(), "The builder's info is not an object.");
    note_info(exe, &info);
    save_known(ctx);
    Ok(info)
}

/// The language a version's game was built in, so a rebuild or update keeps it.
pub(super) fn built_language(folder: &Path) -> Option<String> {
    let build = folder.join("builds/default");
    [
        build.join("config/language.txt"),
        build.join("language.txt"),
    ]
    .iter()
    .filter(|path| crate::players::is_file(path))
    .find_map(|path| std::fs::read_to_string(path).ok())
    .and_then(|text| {
        // (as the game reads it: the first line that is not blank or a comment and names a language it has)
        text.trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .find_map(crate::players::language_code)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn words(kind: Invoke<'_>, statistics: bool) -> Vec<String> {
        let ctx = Context {
            home: PathBuf::from("/home"),
            cache: PathBuf::from("/cache"),
            profile: PathBuf::from("/profiles/p1"),
            settings: serde_json::json!({"sendPerformanceStatistics": statistics}),
        };
        let mut cmd = Command::new("builder");
        cmd.arg(kind.name());
        arguments(&mut cmd, &ctx, &kind);
        cmd.get_args()
            .map(OsStr::to_string_lossy)
            .map(String::from)
            .collect()
    }

    #[test]
    fn every_pack_invocation_names_its_parent_and_one_folder() {
        let ctx = Context {
            home: PathBuf::from("/home"),
            cache: PathBuf::from("/cache"),
            profile: PathBuf::from("/profiles/p1/modpacks/local.demo"),
            settings: serde_json::json!({}),
        };
        for kind in [
            Invoke::Mod { cache: &ctx.cache },
            Invoke::Info,
            Invoke::Play {
                own_windows: false,
                run: Run::Plain,
                benchmark_out: None,
            },
            Invoke::Fits,
            Invoke::PreparePack,
        ] {
            let mut cmd = Command::new("builder");
            arguments(&mut cmd, &ctx, &kind);
            assert_eq!(
                cmd.get_args().collect::<Vec<_>>(),
                [
                    "--profile",
                    "/profiles/p1",
                    "--modpack",
                    "local.demo",
                    "--output",
                    "json"
                ]
            );
        }
    }

    #[test]
    fn every_command_says_json_and_names_no_place_as_a_flag() {
        let out = Path::new("/v");
        let game = Path::new("/g.nup");
        let all = [
            Invoke::Check { game },
            Invoke::Build(Build {
                game,
                language: "en",
                upscalers: &[],
                prepare_shaders: true,
                jobs: 4,
                streamline: Some(true),
            }),
            Invoke::Play {
                own_windows: false,
                run: Run::Plain,
                benchmark_out: None,
            },
            Invoke::Info,
            Invoke::Fetch {
                tag: "nightly",
                out,
                from: &[],
            },
            Invoke::FromSource {
                archive: out,
                commit: "abc",
                out,
                name: "pr-1",
            },
            Invoke::Verify { out },
            Invoke::ExtractRomfs { game, out },
            Invoke::PerfReport { folder: out },
            Invoke::Mod {
                cache: Path::new("/mods"),
            },
            Invoke::RuntimesImport { from: out },
        ];
        for kind in all {
            let name = kind.name();
            let args = words(kind, false);
            assert_eq!(args[0], name);
            assert!(
                args.ends_with(&["--output".into(), "json".into()]),
                "{args:?}"
            );
            for flag in [
                "--cache",
                "--store",
                "--work",
                "--root",
                "--profile-id",
                "--no-self-update",
                "--builder-exe",
                "--no-prepare-shaders",
            ] {
                assert!(!args.iter().any(|a| a == flag), "{name}: {flag}");
            }
        }
    }

    #[test]
    fn play_and_build_name_the_profile_folder_and_the_players_yes() {
        assert_eq!(
            words(
                Invoke::Play {
                    own_windows: false,
                    run: Run::Plain,
                    benchmark_out: None,
                },
                true
            ),
            [
                "play",
                "--profile",
                "/profiles/p1",
                "--send-build-statistics",
                "--output",
                "json"
            ]
        );
        let build = words(
            Invoke::Build(Build {
                game: Path::new("/g.nup"),
                language: "fr",
                upscalers: &["dlss", "fsr4"],
                prepare_shaders: false,
                jobs: 6,
                streamline: None,
            }),
            false,
        );
        assert_eq!(
            build[..9],
            [
                "build",
                "--profile",
                "/profiles/p1",
                "--game",
                "/g.nup",
                "--language",
                "fr",
                "--upscaler",
                "dlss,fsr4"
            ]
        );
        let shaders = build.iter().position(|a| a == "--prepare-shaders").unwrap();
        assert_eq!(build[shaders + 1], "off");
        assert!(!build.iter().any(|a| a == "--send-build-statistics"));
        // A builder without the capability hears nothing of Streamline.
        assert!(!build.iter().any(|a| a.contains("streamline")), "{build:?}");
    }

    #[test]
    fn a_build_says_streamline_on_or_off_only_to_a_builder_that_can() {
        for (choice, said) in [
            (Some(true), Some("on")),
            (Some(false), Some("off")),
            (None, None),
        ] {
            let build = words(
                Invoke::Build(Build {
                    game: Path::new("/g.nup"),
                    language: "fr",
                    upscalers: &["dlss"],
                    prepare_shaders: true,
                    jobs: 2,
                    streamline: choice,
                }),
                false,
            );
            let at = build.iter().position(|a| a == "--streamline");
            assert_eq!(at.map(|i| build[i + 1].as_str()), said, "{build:?}");
            // Streamline is never an --accept-licenses vendor: its receipt is the launcher's to write.
            let accept = build.iter().position(|a| a == "--accept-licenses").unwrap();
            assert_eq!(build[accept + 1], "nvidia", "{build:?}");
        }
    }

    #[test]
    fn the_builders_capabilities_are_read_from_info() {
        let new = serde_json::json!({"capabilities": {"builder": ["play", "info", "streamline"], "game": []}});
        assert_eq!(builder_capabilities(&new), ["play", "info", "streamline"]);
        for old in [
            serde_json::json!({"capabilities": {"builder": ["play", "info"]}}),
            serde_json::json!({"capabilities": {}}),
            serde_json::json!({}),
        ] {
            assert!(!builder_capabilities(&old).iter().any(|c| c == "streamline"));
        }
    }

    #[test]
    fn a_commit_s_builder_makes_the_version_of_itself() {
        let path = Path::new("/a.tar.gz");
        let args = words(
            Invoke::FromSource {
                archive: path,
                commit: "abc",
                out: Path::new("/v"),
                name: "pr-1",
            },
            false,
        );
        assert_eq!(
            args[..10],
            [
                "from-source",
                "--self",
                "--archive",
                "/a.tar.gz",
                "--commit",
                "abc",
                "--out",
                "/v",
                "--name",
                "pr-1"
            ]
        );
    }

    #[test]
    fn a_shortcuts_play_lets_the_builder_show_its_own_windows() {
        assert_eq!(
            words(
                Invoke::Play {
                    own_windows: true,
                    run: Run::Plain,
                    benchmark_out: None,
                },
                false
            ),
            ["play", "--profile", "/profiles/p1", "--output", "user"]
        );
    }

    #[test]
    fn each_play_menu_entry_starts_its_own_run_alone() {
        let ctx = Context {
            home: PathBuf::from("/home"),
            cache: PathBuf::from("/cache"),
            profile: PathBuf::from("/profiles/p1"),
            settings: serde_json::json!({}),
        };
        let play = |own_windows: bool, run: Run| {
            let mut cmd = Command::new("builder");
            let out = Path::new("/data/Benchmarks/r.json");
            let kind = Invoke::Play {
                own_windows,
                run,
                benchmark_out: (run == Run::Benchmark).then_some(out),
            };
            cmd.arg(kind.name());
            arguments(&mut cmd, &ctx, &kind);
            let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into()).collect();
            let profiler = cmd
                .get_envs()
                .find(|(k, _)| *k == OsStr::new(PROFILER_VAR))
                .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()));
            (args, profiler)
        };
        for own_windows in [false, true] {
            let output = if own_windows { "user" } else { "json" };
            let (args, profiler) = play(own_windows, Run::Plain);
            assert_eq!(args[..3], ["play", "--profile", "/profiles/p1"]);
            assert_eq!(args[3..], ["--output", output]);
            assert_eq!(profiler, None);
            // (Start in VR: the headset for the run alone)
            let (args, profiler) = play(own_windows, Run::Headset);
            assert_eq!(
                args[3..],
                ["--set", "system/graphics:headset=1", "--output", output]
            );
            assert_eq!(profiler, None);
            // (Profiler: the game's profiling mode, no argument)
            let (args, profiler) = play(own_windows, Run::Profiler);
            assert_eq!(args[3..], ["--output", output]);
            assert_eq!(profiler.as_deref(), Some("1"));
            // (Benchmark: its result to the launcher's file)
            let (args, profiler) = play(own_windows, Run::Benchmark);
            assert_eq!(
                args[3..],
                [
                    "--benchmark",
                    "--benchmark-out",
                    "/data/Benchmarks/r.json",
                    "--output",
                    output
                ]
            );
            assert_eq!(profiler, None);
        }
        assert_eq!(Run::of_menu("profiler"), Some(Run::Profiler));
        assert_eq!(Run::of_menu("benchmark"), Some(Run::Benchmark));
        assert_eq!(Run::of_menu("vr"), None, "through its panel");
        assert_eq!(Run::of_menu("update"), None);
    }

    /// A launcher home with a profile, as a builder command needs ([`Context::load`]), and a builder of `usage` in it.
    #[cfg(unix)]
    fn usage_home() -> (tempfile::TempDir, impl Fn(&str, &str) -> PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("profiles/default");
        std::fs::create_dir_all(&profile).unwrap();
        crate::home::write_json(
            &profile.join("profile.json"),
            &serde_json::json!({"v": 1, "name": "Player"}),
        )
        .unwrap();
        crate::home::write_json(
            &home.path().join("settings.json"),
            &serde_json::json!({"format": 2, "currentProfile": "default", "checkUpdates": false}),
        )
        .unwrap();
        let root = home.path().to_owned();
        let builder = move |name: &str, script: &str| {
            let exe = root.join(name);
            std::fs::write(&exe, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            exe
        };
        (home, builder)
    }

    /// A version's builder is asked once what it takes, and its answer kept for the next run; one that could not be
    /// asked is not kept, and is asked again: at once by a play, after [`RETRY_AFTER`] by the menus' rows.
    #[cfg(unix)]
    #[test]
    fn a_builders_usage_is_asked_once_and_kept() {
        let (home, builder) = usage_home();
        let home = home.path();
        let newer = builder(
            "newer",
            "echo '[--set <mod id>:<key>=<value>] [--benchmark [--passes N] [--preset P]]'",
        );
        let older = builder(
            "older",
            "echo '[--safe-start] [--set <setting>] [--] [game arguments]'",
        );
        let broken = builder("broken", "exit 3; echo");
        std::fs::write(&broken, "not a program").unwrap();
        assert_eq!(usage_known(home, &newer), None, "not asked yet");
        assert_eq!(
            probe_usage(home, &newer),
            Usage {
                benchmark: true,
                set: true
            }
        );
        assert_eq!(
            probe_usage(home, &broken),
            Usage::default(),
            "could not be asked"
        );
        assert_eq!(
            probe_usage(home, &older),
            Usage {
                benchmark: false,
                set: true
            }
        );
        assert_eq!(
            usage_known(home, &broken),
            Some(Usage::default()),
            "the rows wait before asking again"
        );
        assert!(
            retry_in(&broken).is_some_and(|wait| wait <= RETRY_AFTER),
            "and are refreshed when the wait is over"
        );
        assert_eq!(retry_in(&newer), None, "an answer is not waited for");
        // (a builder that starts, then fails or says nothing, was not asked either: nothing is kept of it)
        let failing = builder(
            "failing",
            "echo '[--set <mod id>:<key>=<value>] [--benchmark]'; exit 1",
        );
        let silent = builder("silent", "exit 0");
        for exe in [&failing, &silent] {
            assert_eq!(probe_usage(home, exe), Usage::default());
            assert_eq!(usage_known(home, exe), Some(Usage::default()));
            assert!(retry_in(exe).is_some());
        }
        // (the wait over, the rows ask it again)
        if let Some(at) =
            std::time::Instant::now().checked_sub(RETRY_AFTER + Duration::from_secs(1))
        {
            let key = key(&broken).unwrap();
            UNREADABLE
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(key, at);
            assert_eq!(
                usage_known(home, &broken),
                None,
                "asked again after the wait"
            );
        }
        // (a builder that could not be started once, then could (its program unchanged), is asked again by the play at
        // once, and its answer is the one kept: the failure is no answer)
        let flaky = builder("flaky", "echo '[--set <mod id>:<key>=<value>]'");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&flaky, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                probe_usage(home, &flaky),
                Usage::default(),
                "it does not start"
            );
            std::fs::set_permissions(&flaky, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let answer = Usage {
            benchmark: false,
            set: true,
        };
        assert_eq!(
            probe_usage(home, &flaky),
            answer,
            "asked again, not taken from the failure"
        );
        assert_eq!(usage_known(home, &flaky), Some(answer));
        assert_eq!(retry_in(&flaky), None, "the answer ends the wait");
        // (kept in the home for the next run, the builder that could not be asked left out, though answers came after)
        let kept = crate::home::read_json(&home.join(USAGE_FILE)).unwrap();
        let rows = kept["builders"].as_array().unwrap();
        let row = |exe: &Path| {
            rows.iter()
                .find(|r| r["path"] == exe.to_str().unwrap())
                .cloned()
        };
        assert_eq!(
            row(&newer).map(|r| (r["benchmark"].clone(), r["set"].clone())),
            Some((true.into(), true.into()))
        );
        assert_eq!(
            row(&older).map(|r| (r["benchmark"].clone(), r["set"].clone())),
            Some((false.into(), true.into()))
        );
        assert_eq!(row(&broken), None, "a failure is not kept");
        assert_eq!(row(&failing), None, "nor a builder that failed");
        assert_eq!(row(&silent), None, "nor one that said nothing");
        // (a builder that changed in place is asked again)
        std::fs::write(
            &newer,
            "#!/bin/sh\necho 'longer: [--safe-start] [--] [game arguments] and more'\n",
        )
        .unwrap();
        assert_eq!(usage_known(home, &newer), None);
    }

    /// A builder whose output stays open after it ended (a program it started holds it) is waited for no longer than
    /// the rest, and what it started is ended.
    #[cfg(unix)]
    #[test]
    fn a_builders_usage_is_waited_for_no_longer_than_its_deadline() {
        let (home, builder) = usage_home();
        let held = builder("held", "(sleep 30) & echo '[--benchmark]'");
        let started = std::time::Instant::now();
        assert_eq!(
            usage_of(home.path(), &held, Duration::from_millis(600)),
            None
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let quick = builder("quick", "echo '[--benchmark]'");
        assert_eq!(
            usage_of(home.path(), &quick, Duration::from_secs(10)).as_deref(),
            Some("[--benchmark]\n")
        );
    }

    /// Only a whole usage is an answer: an output whose read failed part-way is none, even from a builder that ended in
    /// success, so what was read before the error is never kept.
    #[test]
    fn a_usage_read_cut_short_is_no_answer() {
        let usage = "usage: longshot-builder [--set <mod id>:<key>=<value> ...] [--benchmark]\n";
        assert_eq!(
            whole_answer(true, Ok(usage.to_owned())).as_deref(),
            Some(usage)
        );
        let cut = std::io::Error::other("the pipe's read failed part-way");
        assert_eq!(whole_answer(true, Err(cut)), None);
        assert_eq!(whole_answer(false, Ok(usage.to_owned())), None);
        assert_eq!(whole_answer(true, Ok(" \n".to_owned())), None);
    }

    #[test]
    fn a_builders_usage_names_what_it_takes() {
        // (main's usage, since nightly-1408; v4.1.0's names --set but no --benchmark; a nightly from before --set
        // names neither)
        let newer = "longshot-builder [play] [--profile <id | dir>] [--safe-start] [--set <mod id>:<key>=<value>]\n\
                     [--benchmark [--passes N] [--preset P] [--benchmark-out FILE]] [--] [game arguments]";
        let release = "longshot-builder [play] [--profile <id | dir>] [--safe-start] [--set <mod id>:<key>=<value>] [--] [game arguments]";
        let before =
            "longshot-builder [play] [--profile <id | dir>] [--safe-start] [--] [game arguments]";
        assert_eq!(
            Usage::of(newer),
            Usage {
                benchmark: true,
                set: true
            }
        );
        assert_eq!(
            Usage::of(release),
            Usage {
                benchmark: false,
                set: true
            }
        );
        assert_eq!(Usage::of(before), Usage::default());
        assert_eq!(Usage::of(""), Usage::default());
    }

    #[test]
    fn a_builder_of_another_protocol_is_old() {
        assert_eq!(info_protocol(&serde_json::json!({"protocol": 2})), Some(2));
        assert_eq!(info_protocol(&serde_json::json!({"type": "info"})), None);
        assert!(OldBuilder { protocol: None }.to_string().contains("Update"));
        assert!(
            OldBuilder { protocol: Some(3) }
                .to_string()
                .contains("Update the launcher")
        );
    }

    #[test]
    fn a_rebuild_keeps_the_language_its_game_was_built_in() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let build = temp.path().join("builds/default");
        assert_eq!(built_language(temp.path()), None);
        std::fs::create_dir_all(build.join("config"))?;
        std::fs::write(build.join("language.txt"), "de\n")?;
        assert_eq!(built_language(temp.path()).as_deref(), Some("de"));
        std::fs::write(build.join("config/language.txt"), "fr\n")?;
        assert_eq!(built_language(temp.path()).as_deref(), Some("fr"));
        Ok(())
    }

    /// language.txt as the builder writes it (build-driver's `folder::language_text`) and the game writes it again: a
    /// comment, the code, then the codes it may be changed to.
    fn written_by_the_game(code: &str) -> String {
        let mut text = String::from(
            "# The game's language. Change the line below to one of the codes listed here, save, and start the game again.\n\n",
        );
        text.push_str(code);
        text.push_str("\n\n");
        for (code, name) in [
            ("en-US", "English (US)"),
            ("zh-Hans", "简体中文"),
            ("zh-Hant", "繁體中文"),
        ] {
            text.push_str(&format!("# {code:<8} {name}\n"));
        }
        text
    }

    #[test]
    fn an_update_keeps_the_language_the_player_chose_in_the_game() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let build = temp.path().join("builds/default");
        std::fs::create_dir_all(build.join("config"))?;
        let language = build.join("config/language.txt");
        std::fs::write(&language, written_by_the_game("zh-Hans"))?;
        assert_eq!(built_language(temp.path()).as_deref(), Some("zh-Hans"));
        // Edited by hand, as the file says it may be: Notepad's BOM and line ends, any case, a note after the code.
        std::fs::write(
            &language,
            "\u{feff}# mine\r\n\r\nzh-hant   # Traditional\r\n",
        )?;
        assert_eq!(built_language(temp.path()).as_deref(), Some("zh-Hant"));
        // A line that names no language the game has is passed over, as the game passes it over.
        std::fs::write(&language, "Chinese\nja\n")?;
        assert_eq!(built_language(temp.path()).as_deref(), Some("ja"));
        std::fs::write(&language, "# nothing\n\n")?;
        assert_eq!(built_language(temp.path()), None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_builder_that_does_not_answer_in_time_says_so_not_cancelled() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let exe = temp.path().join("builder");
        std::fs::write(&exe, "#!/bin/sh\nsleep 5\n")?;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))?;
        let ctx = Context {
            home: temp.path().into(),
            cache: temp.path().join("cache"),
            profile: temp.path().join("profile"),
            settings: serde_json::json!({}),
        };
        let error = info(&ctx, &exe, Duration::from_millis(300), &Cancel::default()).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("did not answer"), "{text}");
        assert!(!text.contains("Cancelled"), "{text}");
        Ok(())
    }

    /// A fake builder that counts its starts in `<exe>.starts` and says `info` after `pause` seconds.
    #[cfg(unix)]
    fn counting_builder(dir: &Path, pause: &str) -> Result<(Context, PathBuf)> {
        use std::os::unix::fs::PermissionsExt;
        let exe = dir.join("builder");
        std::fs::write(
            &exe,
            format!(
                "#!/bin/sh\necho x >> \"$0.starts\"\nsleep {pause}\necho '{{\"v\":1,\"type\":\"info\",\"protocol\":2}}'\n"
            ),
        )?;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))?;
        let ctx = Context {
            home: dir.join("home"),
            cache: dir.join("cache"),
            profile: dir.join("profile"),
            settings: serde_json::json!({}),
        };
        std::fs::create_dir_all(&ctx.home)?;
        Ok((ctx, exe))
    }

    /// A new run of the launcher, as far as `exe` goes: nothing in memory.
    fn restart(exe: &Path) {
        if let Some(known) = PROTOCOLS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            known.retain(|key, _| key.0 != exe);
        }
        *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(unix)]
    fn starts(exe: &Path) -> usize {
        std::fs::read_to_string(format!("{}.starts", exe.display()))
            .map_or(0, |text| text.lines().count())
    }

    #[test]
    fn runtimes_import_names_the_zip_as_one_word() {
        let zip = Path::new("/d/Téléchargements/DLSS 310.zip");
        assert_eq!(
            words(Invoke::RuntimesImport { from: zip }, false),
            [
                "runtimes",
                "import",
                "/d/Téléchargements/DLSS 310.zip",
                "--output",
                "json"
            ]
        );
    }

    /// An import from a builder whose protocol isn't known yet: asked once, then imported, never waiting on itself.
    #[cfg(unix)]
    #[test]
    fn an_import_from_a_builder_not_asked_yet_ends() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let (ctx, exe) = counting_builder(temp.path(), "0")?;
        std::fs::write(
            &exe,
            "#!/bin/sh\nif [ \"$1\" = runtimes ]; then echo '{\"v\":1,\"type\":\"info\",\"files\":30,\"ready\":[\"dlss\"]}'; exit 0; fi\necho '{\"v\":1,\"type\":\"info\",\"protocol\":2,\"capabilities\":{\"builder\":[],\"game\":[]}}'\n",
        )?;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))?;
        restart(&exe);
        let (tx, rx) = std::sync::mpsc::channel();
        let (c, e) = (ctx.clone(), exe.clone());
        std::thread::spawn(move || {
            let _ = tx.send(
                import_runtimes(&c, &e, Path::new("/d/DLSS.zip"), &Cancel::default())
                    .map(|v| v["ready"].clone()),
            );
        });
        let answer = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the import waited on its own turn");
        assert_eq!(answer?, serde_json::json!(["dlss"]));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn builders_asked_together_are_started_once() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (ctx, exe) = counting_builder(temp.path(), "1")?;
        let answers: Vec<_> = std::thread::scope(|scope| {
            let asks: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| protocol(&ctx, &exe)))
                .collect();
            asks.into_iter().map(|ask| ask.join().unwrap()).collect()
        });
        for answer in answers {
            assert_eq!(answer?, Some(PROTOCOL));
        }
        assert_eq!(starts(&exe), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_protocol_found_is_known_again_after_a_restart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (ctx, exe) = counting_builder(temp.path(), "0")?;
        assert_eq!(protocol(&ctx, &exe)?, Some(PROTOCOL));
        assert_eq!(starts(&exe), 1);
        restart(&exe);
        assert_eq!(known_protocol(&exe), None);
        assert_eq!(protocol(&ctx, &exe)?, Some(PROTOCOL));
        assert_eq!(starts(&exe), 1, "asked again");
        // (a builder updated in place is another builder)
        std::fs::write(&exe, std::fs::read_to_string(&exe)? + "# new\n")?;
        restart(&exe);
        assert_eq!(protocol(&ctx, &exe)?, Some(PROTOCOL));
        assert_eq!(starts(&exe), 2);
        Ok(())
    }

    #[test]
    fn a_builders_capabilities_are_known_again_after_a_restart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = Context {
            home: temp.path().join("home"),
            cache: temp.path().join("cache"),
            profile: temp.path().join("profile"),
            settings: serde_json::json!({}),
        };
        std::fs::create_dir_all(&ctx.home)?;
        let able = temp.path().join("able");
        let unable = temp.path().join("unable");
        std::fs::write(&able, "able")?;
        std::fs::write(&unable, "unable")?;
        assume_can(&able, &["play", "info", "streamline"]);
        assume_can(&unable, &["play", "info"]);
        save_known(&ctx);
        restart(&able);
        restart(&unable);
        assert_eq!(known_can(&able, "streamline"), None);
        load_known(&ctx);
        assert_eq!(known_protocol(&able), Some(Some(PROTOCOL)));
        assert_eq!(known_can(&able, "streamline"), Some(true));
        assert_eq!(known_can(&unable, "streamline"), Some(false));

        // A row kept by a launcher that saved only the protocol: its builder is asked again, not taken for one
        // that can do nothing.
        let (_, size, time) = key(&able).unwrap();
        crate::home::write_json(
            &ctx.home.join(KNOWN_FILE),
            &serde_json::json!({ "builders": [{
                "path": able,
                "size": size,
                "modified": nanos(time).unwrap().to_string(),
                "protocol": PROTOCOL,
            }] }),
        )?;
        restart(&able);
        load_known(&ctx);
        assert_eq!(known_protocol(&able), None);
        assert_eq!(known_can(&able, "streamline"), None);
        Ok(())
    }
}
