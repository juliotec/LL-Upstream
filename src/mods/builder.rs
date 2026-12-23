//! The builder's versioned CLI is the sole interface to the mod store.
use crate::{
    game::{self, PageBuilder},
    players,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
pub(super) fn field<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("")
}

pub(super) fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

pub(super) fn name(row: &Value) -> &str {
    ["name", "id", "url"]
        .iter()
        .find_map(|key| row[key].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("")
}

#[derive(Debug)]
pub(super) struct MissingTools;

impl std::fmt::Display for MissingTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This game version has no mod tools. Select a version with mod tools to import or manage mods.")
    }
}

impl std::error::Error for MissingTools {}

/// A failure the builder named: its code (`refused`, `not_found`, `no_game`, `needs_trust`...) and its own words.
#[derive(Debug)]
pub(super) struct Refused {
    pub(super) code: String,
    pub(super) text: String,
    /// Whether it answered an op on the profile's own mods (switch, remove, order, settings...): only there is a
    /// `not_found` "that mod is no longer in the profile". A GameBanana op, a plan, an add or an import sends it for
    /// other things (a file that holds no mod Longshot reads, a file gone from GameBanana), said in its own words.
    pub(super) profile_op: bool,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refused {}

fn answer(output: Output) -> Result<(Value, String)> {
    let raw = String::from_utf8_lossy(&output.stdout);
    for line in raw.lines().rev() {
        let Ok(doc) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if doc["type"] == "error" {
            if doc["code"] == "mod_tooling_missing" && output.status.code() == Some(125) {
                return Err(MissingTools.into());
            }
            bail!(
                "{}",
                doc["text"].as_str().unwrap_or("The mod command failed.")
            );
        }
        match doc["ok"].as_bool() {
            Some(true) if output.status.success() => {
                return Ok((doc["result"].clone(), names(&doc["notes"]).join("\n")));
            }
            Some(false) => {
                return Err(Refused {
                    profile_op: false,
                    code: field(&doc["error"], "code").to_owned(),
                    text: doc["error"]["text"]
                        .as_str()
                        .or(doc["error"]["code"].as_str())
                        .unwrap_or("The mod command failed.")
                        .to_owned(),
                }
                .into());
            }
            _ => (),
        }
    }
    let error = String::from_utf8_lossy(&output.stderr);
    bail!(
        "{}",
        if error.trim().is_empty() {
            "This game version did not return a mod result."
        } else {
            error.trim()
        }
    )
}

pub(super) fn args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

/// Bound both output streams. Drain stderr concurrently so progress messages cannot stall stdout.
pub(super) fn run(
    home: &Path,
    words: &[OsString],
    expected: Option<&(PathBuf, PathBuf)>,
    deadline: Option<std::time::Instant>,
) -> Result<(Value, String)> {
    let command = match expected {
        // (the page's own: with no version installed, one a failed build left)
        Some((profile, program)) => {
            let active = crate::modpacks::editing(home)?;
            let builder = match game::page_builder(home, &active, Some(program))? {
                PageBuilder::Version(exe) | PageBuilder::LeftBehind(exe) => exe,
                PageBuilder::None => bail!(game::NO_VERSION),
            };
            ensure!(
                &builder == program && &active == profile,
                "The active game or profile changed. Reopen Mods before continuing."
            );
            game::mod_command_for(home, &builder, &active)?
        }
        None => game::mod_command(home)?,
    };
    let remaining = deadline.map_or(ACTION_TIMEOUT, |end| {
        end.saturating_duration_since(std::time::Instant::now())
    });
    ensure!(!remaining.is_zero(), "The mod operation timed out.");
    execute_with_timeout(command, words, remaining.min(command_timeout(words)))
}

pub(super) const ACTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
pub(super) const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

fn command_timeout(words: &[OsString]) -> std::time::Duration {
    // (reads answer fast: a hung builder must not keep every button on the page disabled for the long action limit)
    let second = words.get(1).and_then(|w| w.to_str());
    match words.first().and_then(|w| w.to_str()) {
        Some(
            "installed" | "resolve" | "permissions" | "tags" | "settings" | "version-info"
            | "save-progress" | "save-progress-mark",
        ) => READ_TIMEOUT,
        Some("search" | "details") => std::time::Duration::from_secs(120),
        // (reading GameBanana's pages; an install or an adopt is the builder's download, the action's own time)
        Some("gamebanana") if !matches!(second, Some("install" | "adopt")) => {
            std::time::Duration::from_secs(120)
        }
        Some("source") if second == Some("list") => std::time::Duration::from_secs(60),
        Some("source") => std::time::Duration::from_secs(5 * 60),
        _ => ACTION_TIMEOUT,
    }
}

pub(super) fn execute(command: Command, words: &[OsString]) -> Result<(Value, String)> {
    execute_with_timeout(command, words, command_timeout(words))
}

pub(super) fn execute_with_timeout(
    command: Command,
    words: &[OsString],
    timeout: std::time::Duration,
) -> Result<(Value, String)> {
    execute_once(command, words, timeout).map_err(|mut error| {
        if let Some(refused) = error.downcast_mut::<Refused>() {
            refused.profile_op = profile_op(words);
        }
        error
    })
}

/// Whether `words` are an op on the profile's own mods: none of GameBanana's, no plan, no add or import.
fn profile_op(words: &[OsString]) -> bool {
    !matches!(
        words.first().and_then(|w| w.to_str()),
        Some("gamebanana" | "add" | "import")
    ) && !words.iter().any(|w| w == "--plan")
}

fn execute_once(
    mut command: Command,
    words: &[OsString],
    timeout: std::time::Duration,
) -> Result<(Value, String)> {
    use std::{
        io, thread,
        time::{Duration, Instant},
    };
    const MAX_RESULT: u64 = 16 * 1024 * 1024;
    command
        .args(words)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The job ends the mod tools and what they started with this call, or with a launcher that exits during it.
    #[cfg(windows)]
    let (_job, mut child) =
        game::ChildJob::spawn(&mut command, true).context("Could not start the mod tools")?;
    #[cfg(not(windows))]
    let mut child = command.spawn().context("Could not start the mod tools")?;
    let stdout = child.stdout.take().context("Missing mod result stream")?;
    let mut stderr = child.stderr.take().context("Missing mod error stream")?;
    let read_stdout = thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        stdout.take(MAX_RESULT + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    });
    let read_stderr = thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        stderr.by_ref().take(16 * 1024).read_to_end(&mut bytes)?;
        io::copy(&mut stderr, &mut io::sink())?;
        Ok(bytes)
    });

    let read = |worker: thread::JoinHandle<io::Result<Vec<u8>>>| -> Result<Vec<u8>> {
        let output = worker
            .join()
            .map_err(|_| anyhow::anyhow!("Could not read the mod tools' output."))??;
        Ok(output)
    };
    let started = Instant::now();
    let result = (|| {
        let mut reader = Some(read_stdout);
        let mut stdout = None;
        loop {
            if let Some(task) = reader.take_if(|task| task.is_finished()) {
                let bytes = read(task)?;
                ensure!(
                    bytes.len() <= MAX_RESULT as usize,
                    "The mod tools returned more than 16 MiB in one response."
                );
                stdout = Some(bytes);
            }
            if read_stderr.is_finished()
                && let Some(status) = child.try_wait()?
                && let Some(bytes) = stdout.take()
            {
                return answer(Output {
                    status,
                    stdout: bytes,
                    stderr: read(read_stderr)?,
                });
            }
            ensure!(
                started.elapsed() < timeout,
                "The mod tools took too long to respond."
            );
            thread::sleep(Duration::from_millis(20));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

/// The builder computes reachability across all profiles before removing store entries.
pub fn store_gc(home: &Path, dry_run: bool) -> Result<Value> {
    if !dry_run {
        players::ensure_idle()?;
    }
    let words = if dry_run {
        args(&["gc", "--dry-run"])
    } else {
        args(&["gc"])
    };
    run(home, &words, None, None).map(|(result, _)| result)
}

pub(super) fn word(value: &str) -> Result<&str> {
    ensure!(
        !value.trim().is_empty() && !value.starts_with('-') && !value.contains('\0'),
        "The builder needs a valid name or address."
    );
    Ok(value)
}

pub(super) fn sourced(command: &str, row: &Value) -> Result<Vec<OsString>> {
    let mut words = args(&[command, word(field(row, "id"))?]);
    if let Some(source) = row["source"].as_str().filter(|u| !u.is_empty()) {
        words.extend(args(&["--source", word(source)?]));
    }
    Ok(words)
}

/// The Cancel of one job of the page: shared by the page's Cancel button ([`cancel`] reaches the job started last,
/// [`begin_job`]) and the [`serve`] calls of that job, which send the builder's `cancel` once it is raised. Each job
/// has its own, so a Cancel pressed before its call starts (while it reads GameBanana's page first) still stops it,
/// and never reaches the next job or another page's (a test's) calls.
pub(crate) type CancelToken = std::sync::Arc<std::sync::atomic::AtomicBool>;

/// The token of the job started last: the one the Cancel button raises.
static CURRENT_JOB: std::sync::Mutex<Option<CancelToken>> = std::sync::Mutex::new(None);

/// A new job of the page: its own token, not raised, which [`cancel`] now reaches.
pub(crate) fn begin_job() -> CancelToken {
    let token = CancelToken::default();
    *CURRENT_JOB.lock().unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
    token
}

/// Stops the [`serve`] call of the job started last: its op is cancelled, as the builder's `cancel` asks (#482).
pub(crate) fn cancel() {
    if let Some(token) = &*CURRENT_JOB.lock().unwrap_or_else(|e| e.into_inner()) {
        token.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Stopped by the player ([`cancel`]): said as such, never as a failure of the builder's. `installing`: the install
/// itself was stopped (not its download), and the mods it had written stay.
#[derive(Debug)]
pub(super) struct Cancelled {
    pub(super) installing: bool,
}

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cancelled.")
    }
}

impl std::error::Error for Cancelled {}

/// How long a cancelled download (a plan, an adopt) has to answer before its builder is ended. An install is never
/// ended: it answers once it is at a point it can stop at, the profile whole.
const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a [`serve`] call may go without a word from the builder (a line: progress, or its answer) before it is
/// given up: a download that moves is never cut, however long it takes.
pub(super) const SERVE_IDLE: std::time::Duration = std::time::Duration::from_secs(120);

/// How one [`serve`] call may be stopped: by `cancel`, and whether the builder is ended when it does not answer the
/// Cancel within [`CANCEL_GRACE`] (a download's, never an install's).
pub(super) struct Stop<'a> {
    pub(super) cancel: &'a std::sync::atomic::AtomicBool,
    /// A download (a plan, an adopt): given up after the idle limit without a word, and ended when it does not answer a
    /// Cancel within [`CANCEL_GRACE`]. Anything else (an install, which writes the profile) is waited for to its
    /// answer, however quiet, and never ended.
    pub(super) download: bool,
}

/// One op of the profile's builder over `mod serve` (Longshot's docs/dev/reference/mod-ops.md, "The protocol"): the
/// request `{"id": 1, "op", "args"}` written, its events' progress passed to `progress` (done, total: 0 when not
/// known), its answer's result returned; given up after [`SERVE_IDLE`] without a word. A raised `stop.cancel` sends
/// the builder's `cancel` for it. Checked as [`run`] is: the same profile and builder as the page's.
pub(super) fn serve(
    home: &Path,
    op: &str,
    op_args: &Value,
    expected: Option<&(PathBuf, PathBuf)>,
    stop: Stop<'_>,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Value> {
    let command = game::mod_command(home)?;
    if let Some((profile, program)) = expected {
        let active = crate::modpacks::editing(home)?;
        ensure!(
            command.get_program() == program.as_os_str() && &active == profile,
            "The active game or profile changed. Reopen Mods before continuing."
        );
    }
    serve_with(command, op, op_args, SERVE_IDLE, stop, progress)
}

/// [`serve`] with a builder's `command` of the caller's (another profile's), given up after `idle` without a word.
pub(super) fn serve_with(
    mut command: Command,
    op: &str,
    op_args: &Value,
    idle: std::time::Duration,
    stop: Stop<'_>,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Value> {
    use std::{
        io::{BufRead, BufReader, Write},
        sync::mpsc,
        time::{Duration, Instant},
    };
    command
        .arg("serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    let (_job, mut child) =
        game::ChildJob::spawn(&mut command, true).context("Could not start the mod tools")?;
    #[cfg(not(windows))]
    let mut child = command.spawn().context("Could not start the mod tools")?;
    let mut input = child.stdin.take().context("Missing mod request stream")?;
    let stdout = child.stdout.take().context("Missing mod result stream")?;
    let (lines, read) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        // (bounded as a mod command's whole output is)
        let mut reader = BufReader::new(stdout.take(64 << 20));
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            if lines.send(std::mem::take(&mut line)).is_err() {
                break;
            }
        }
    });
    let request = serde_json::json!({"id": 1, "op": op, "args": op_args});
    let mut answered = false;
    let answer = (|| -> Result<Value> {
        writeln!(input, "{request}").context("Could not ask the mod tools")?;
        input.flush()?;
        let mut asked_to_stop: Option<Instant> = None;
        let mut end = Instant::now() + idle;
        let stopped = || Cancelled {
            installing: !stop.download,
        };
        loop {
            if asked_to_stop.is_none() && stop.cancel.load(std::sync::atomic::Ordering::Acquire) {
                // (answered at once by the builder; the op itself answers `cancelled` when it stops)
                let _ = writeln!(
                    input,
                    "{}",
                    serde_json::json!({"id": 2, "op": "cancel", "args": {"id": 1}})
                );
                let _ = input.flush();
                asked_to_stop = Some(Instant::now());
            }
            // (a download that does not answer its Cancel: the launcher ends it, below)
            if stop.download && asked_to_stop.is_some_and(|at| at.elapsed() > CANCEL_GRACE) {
                return Err(stopped().into());
            }
            ensure!(
                !stop.download || Instant::now() < end,
                "The mod tools took too long to respond."
            );
            let line = match read.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => {
                    // (a word from the builder: it is still at work)
                    end = Instant::now() + idle;
                    line
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // (a download that ended without its answer once cancelled: as the player asked)
                    if stop.download && asked_to_stop.is_some() {
                        return Err(stopped().into());
                    }
                    bail!("This game version did not return a mod result.");
                }
            };
            let Ok(doc) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            if doc["type"] == "error" {
                if doc["code"] == "mod_tooling_missing" {
                    return Err(MissingTools.into());
                }
                bail!(
                    "{}",
                    doc["text"].as_str().unwrap_or("The mod command failed.")
                );
            }
            if doc["event"] == "progress" && doc["id"] == 1 {
                progress(
                    doc["done"].as_u64().unwrap_or(0),
                    doc["total"].as_u64().unwrap_or(0),
                );
                continue;
            }
            if doc["id"] != 1 || doc.get("ok").is_none() {
                continue;
            }
            answered = true;
            return match doc["ok"].as_bool() {
                Some(true) => Ok(doc["result"].clone()),
                // (stopped as asked; any other failure, a Cancel pressed or not, is said as the builder says it)
                _ if doc["code"] == "cancelled" => Err(stopped().into()),
                _ => Err(Refused {
                    profile_op: false,
                    code: field(&doc, "code").to_owned(),
                    text: doc["text"]
                        .as_str()
                        .filter(|t| !t.is_empty())
                        .unwrap_or("The mod command failed.")
                        .to_owned(),
                }
                .into()),
            };
        }
    })();
    // (the end of its input ends the builder once it has answered: nothing else is pending)
    drop(input);
    let stopped = Instant::now();
    // (a download given up on, unanswered, is ended at once; a builder that answered is let end by itself first)
    let end_now = stop.download && answer.is_err() && !answered;
    while child.try_wait().ok().flatten().is_none() {
        if end_now || stopped.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    answer
}
