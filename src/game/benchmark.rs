//! The play menu's Benchmark: the game's built-in benchmark for one run (the builder's `play --benchmark`, Longshot's
//! docs/user/graphics-and-controls.md "The benchmark"), its result written by the builder to a file beside the game's
//! own logs (`--benchmark-out`, [`out_file`]: the game folder's `diagnostics/benchmarks/`, which moves with the version)
//! and shown in a card once the play ends ([`Outcome`], read on the play's own thread).
//!
//! The builder ends a benchmark play with 0 once its result is written, and with 1 when there is none: the run stopped
//! (the game says why), the game ended without one, or the game never started. It says why on its standard error, a line
//! of its own ([`stopped_reason`]). A benchmark that ends with 1 is a stopped benchmark, not a crash.
use crate::{BenchmarkArea, BenchmarkDetail, Game, MainWindow};
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

thread_local! {
    // (the window's thread: the folder the card's Open folder opens)
    static FOLDER_SHOWN: RefCell<PathBuf> = RefCell::default();
}

/// The card's Open folder.
pub(super) fn bind(ui: &MainWindow) {
    ui.global::<Game>().on_benchmark_open_folder(|| {
        let folder = FOLDER_SHOWN.with_borrow(Clone::clone);
        if let Err(error) = open::that_detached(&folder) {
            eprintln!("Could not open {}: {error}", folder.display());
        }
    });
}

/// The card for a Benchmark that ended (`outcome`, finished or stopped): `file`, its result's file; `game`, the game
/// folder the run played in. Open folder: the results' folder, or for a stopped one that game folder's logs, where the
/// game says why.
pub(super) fn show(ui: &MainWindow, outcome: &Outcome, file: Option<&Path>, game: Option<&Path>) {
    let g = ui.global::<Game>();
    let results = file
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let folder = match outcome {
        Outcome::Finished(result) => {
            g.set_benchmark_areas(ModelRc::from(Rc::new(VecModel::from(
                areas(result)
                    .into_iter()
                    .map(|a| BenchmarkArea {
                        name: a.name.into(),
                        fps: a.fps.into(),
                        low1: a.low1.into(),
                        low01: a.low01.into(),
                        p99: a.p99.into(),
                        max: a.max.into(),
                        hitches: a.hitches.into(),
                    })
                    .collect::<Vec<_>>(),
            ))));
            g.set_benchmark_details(ModelRc::from(Rc::new(VecModel::from(
                details(result, &crate::i18n::now)
                    .into_iter()
                    .map(|(label, value)| BenchmarkDetail {
                        label: label.into(),
                        value: value.into(),
                    })
                    .collect::<Vec<_>>(),
            ))));
            g.set_benchmark_copy(copy_text(result).into());
            g.set_benchmark_reason("".into());
            g.set_benchmark_finished(true);
            results
        }
        Outcome::Stopped(why) => {
            g.set_benchmark_reason(
                why.clone()
                    .unwrap_or_else(|| {
                        crate::i18n::now("The benchmark did not finish. The game's log says why.")
                    })
                    .into(),
            );
            g.set_benchmark_finished(false);
            match game.map(|g| g.join("diagnostics").join("logs")) {
                Some(logs) if logs.is_dir() => logs,
                _ => results,
            }
        }
        Outcome::Other => return,
    };
    FOLDER_SHOWN.with_borrow_mut(|f| *f = folder);
    g.set_benchmark_open(true);
}

/// The folder of the results, in the game folder's `diagnostics`, beside its `logs`.
pub(super) const FOLDER: &str = "benchmarks";

/// The file in `folder` a benchmark of version `tag` started at `now` writes its result to: `<tag>-<date>-<time>.json`,
/// the tag kept to letters, digits, `.`, `-` and `_`; with `-2`, `-3`… where an earlier run's file has that name (the
/// clock turned back, or two runs in one second), so no result is written over.
pub(super) fn out_file(folder: &Path, tag: &str, now: chrono::DateTime<chrono::Local>) -> PathBuf {
    let tag: String = tag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let tag = if tag.is_empty() {
        "longshot".to_owned()
    } else {
        tag
    };
    let name = format!("{tag}-{}", now.format("%Y%m%d-%H%M%S"));
    let mut file = folder.join(format!("{name}.json"));
    for n in 2.. {
        if !file.exists() {
            break;
        }
        file = folder.join(format!("{name}-{n}.json"));
    }
    file
}

/// The builder's line on its standard error that says why a benchmark has no result, without its opening words.
pub(super) fn stopped_reason(line: &str) -> Option<&str> {
    // (the result's file not written: the line as it is, its file named)
    if line.starts_with("The result's JSON could not be written to ") {
        return Some(line.trim());
    }
    ["The benchmark stopped: ", "The benchmark did not finish: "]
        .iter()
        .find_map(|start| line.strip_prefix(start))
        .map(str::trim)
        .filter(|why| !why.is_empty())
}

/// How a benchmark play ended.
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    /// Its result, as the game wrote it (`format`, `areas`, `total`, what it ran on).
    Finished(Value),
    /// No result: why, when the builder said (else the card says to look in the game's log).
    Stopped(Option<String>),
    /// Not the benchmark's to say: the play's own end, as for any play (a build that failed, a crash of the builder).
    Other,
}

/// How a benchmark play that ended with `code` went: its result read from `file` when the builder wrote one, `why` the
/// builder's reason when it gave one. A 0 with no result to read (its file gone or not one) is said as a stopped run
/// too: the player asked for a benchmark, and there is none to show.
pub(super) fn outcome(code: Option<i32>, file: Option<&Path>, why: Option<String>) -> Outcome {
    match code {
        Some(0) => match file.and_then(read_result) {
            Some(result) => Outcome::Finished(result),
            None => Outcome::Stopped(why),
        },
        Some(1) => Outcome::Stopped(why),
        _ => Outcome::Other,
    }
}

/// The result in `file`, when it is one: an object with its `format`, `areas` and `total`.
pub(super) fn read_result(file: &Path) -> Option<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let ok = v.get("format").is_some_and(Value::is_u64)
        && v.get("areas").is_some_and(Value::is_array)
        && v.get("total").is_some_and(Value::is_object);
    ok.then_some(v)
}

/// One row of the card's table: an area, or the whole run (`All`).
#[derive(Debug, PartialEq)]
pub(super) struct Area {
    pub name: String,
    pub fps: String,
    pub low1: String,
    pub low01: String,
    pub p99: String,
    pub max: String,
    pub hitches: String,
}

fn number(v: Option<&Value>, key: &str) -> String {
    v.and_then(|v| v.get(key))
        .and_then(Value::as_f64)
        .map_or("-".to_owned(), |n| format!("{n:.1}"))
}

fn area(name: &str, v: Option<&Value>) -> Area {
    Area {
        name: name.to_owned(),
        fps: number(v, "fps"),
        low1: number(v, "low1"),
        low01: number(v, "low01"),
        p99: number(v, "p99Ms"),
        max: number(v, "maxMs"),
        hitches: v
            .and_then(|v| v.get("hitches"))
            .and_then(Value::as_u64)
            .map_or("-".to_owned(), |n| n.to_string()),
    }
}

/// The card's table: each area, then the whole run as `All` (the game's own results table's rows).
pub(super) fn areas(result: &Value) -> Vec<Area> {
    let mut rows: Vec<Area> = result
        .get("areas")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|a| {
            area(
                a.get("name").and_then(Value::as_str).unwrap_or("-"),
                Some(a),
            )
        })
        .collect();
    rows.push(area("All", result.get("total")));
    rows
}

/// What it ran on, a line each by its label (the label in English, the catalogs' key): the benchmark's version,
/// Longshot's (and the system), the GPU and its driver, the CPU, and its settings. A line with nothing to say is left out.
/// `tr` gives the values' own words in the launcher's language (its identity: the game's English, as Copy keeps them).
pub(super) fn details(result: &Value, tr: &dyn Fn(&str) -> String) -> Vec<(&'static str, String)> {
    let text = |key: &str| {
        result
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let gpu = text("gpu").map(|g| {
        text("driver").map_or(g.clone(), |d| {
            tr("{0} (driver {1})").replace("{0}", &g).replace("{1}", &d)
        })
    });
    let longshot = text("version").map(|v| {
        let v = v.strip_prefix("Longshot ").map_or(v.clone(), str::to_owned);
        text("os").map_or(v.clone(), |os| format!("{v} ({os})"))
    });
    let drawn = [
        text("render"),
        text("upscale"),
        text("frameGeneration").map(|f| tr("frame generation: {0}").replace("{0}", &f)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let settings = match text("preset") {
        Some(preset) => tr("preset {0}").replace("{0}", &preset),
        None if drawn.is_empty() => tr("your own"),
        None => tr("your own: {0}").replace("{0}", &drawn),
    };
    [
        ("Benchmark", text("benchmark").map(|b| format!("v{b}"))),
        ("Longshot", longshot),
        ("GPU", gpu),
        ("CPU", text("cpu")),
        ("Settings", Some(settings)),
    ]
    .into_iter()
    .filter_map(|(label, value)| value.map(|v| (label, v)))
    .collect()
}

/// The result as text for Copy, as the game's own results say it: what it ran on, then the table.
pub(super) fn copy_text(result: &Value) -> String {
    let mut out = String::from("Longshot benchmark results\n");
    for (label, value) in details(result, &str::to_owned) {
        out += &format!("  {label:<10} {value}\n");
    }
    out += "\n";
    let rows = areas(result);
    let width = rows
        .iter()
        .map(|r| r.name.chars().count())
        .chain([4])
        .max()
        .unwrap_or(4);
    out += &format!(
        "{:<width$}  {:>7}  {:>6}  {:>8}  {:>6}  {:>6}  {:>7}\n",
        "Area", "Avg FPS", "1% low", "0.1% low", "p99 ms", "Max ms", "Hitches"
    );
    for r in rows {
        out += &format!(
            "{:<width$}  {:>7}  {:>6}  {:>8}  {:>6}  {:>6}  {:>7}\n",
            r.name, r.fps, r.low1, r.low01, r.p99, r.max, r.hitches
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn result() -> Value {
        json!({"format":1,"benchmark":"0.1","version":"Longshot v4.2.0","os":"Linux","gpu":"NVIDIA GeForce RTX 4070",
               "driver":"595.112","cpu":"AMD Ryzen 7 7800X3D","render":"1920x1080","preset":"1080p","passes":1,
               "areas":[{"name":"Market","fps":61.24,"low1":48,"low01":40.1,"p99Ms":19.8,"maxMs":44,"hitches":0},
                        {"name":"Hyrule Field (Market side)","fps":90.0}],
               "total":{"frames":9000,"seconds":80,"fps":70.0,"low1":45.0,"low01":39.0,"p99Ms":21.0,"maxMs":44.0,
                        "hitches":2}})
    }

    #[test]
    fn a_finished_benchmark_is_read_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("r.json");
        std::fs::write(&file, result().to_string()).unwrap();
        assert_eq!(
            outcome(Some(0), Some(&file), None),
            Outcome::Finished(result())
        );
        let rows = areas(&result());
        assert_eq!(rows.len(), 3, "each area, then All");
        assert_eq!(
            rows[0],
            Area {
                name: "Market".into(),
                fps: "61.2".into(),
                low1: "48.0".into(),
                low01: "40.1".into(),
                p99: "19.8".into(),
                max: "44.0".into(),
                hitches: "0".into()
            }
        );
        assert_eq!(
            (rows[1].low1.as_str(), rows[1].hitches.as_str()),
            ("-", "-"),
            "a value it lacks"
        );
        assert_eq!(
            (rows[2].name.as_str(), rows[2].fps.as_str()),
            ("All", "70.0")
        );
        assert_eq!(
            details(&result(), &str::to_owned),
            [
                ("Benchmark", "v0.1".to_owned()),
                ("Longshot", "v4.2.0 (Linux)".to_owned()),
                ("GPU", "NVIDIA GeForce RTX 4070 (driver 595.112)".to_owned()),
                ("CPU", "AMD Ryzen 7 7800X3D".to_owned()),
                ("Settings", "preset 1080p".to_owned()),
            ]
        );
        let text = copy_text(&result());
        assert!(
            text.starts_with("Longshot benchmark results\n  Benchmark  v0.1\n"),
            "{text}"
        );
        assert!(text.contains("\nAll  ") && text.contains("70.0"), "{text}");
        // (a file that is no result: written partway, or of something else)
        std::fs::write(&file, "{\"format\":1}").unwrap();
        assert_eq!(outcome(Some(0), Some(&file), None), Outcome::Stopped(None));
        assert_eq!(read_result(&dir.path().join("none.json")), None);
    }

    #[test]
    fn a_stopped_benchmark_says_why_and_is_no_crash() {
        let why = stopped_reason(
            "The benchmark stopped: the window was in the background for over a second",
        );
        assert_eq!(
            why,
            Some("the window was in the background for over a second")
        );
        assert_eq!(
            stopped_reason("The benchmark did not finish: no result in the game's log (none)."),
            Some("no result in the game's log (none).")
        );
        assert_eq!(
            stopped_reason("[benchmark] benchmark: stopped: x"),
            None,
            "the game's own line: the builder's is read"
        );
        assert_eq!(stopped_reason("The benchmark stopped: "), None);
        let unwritten = "The result's JSON could not be written to /d/r.json (permission denied).";
        assert_eq!(stopped_reason(unwritten), Some(unwritten));
        // (1: the builder's end of a benchmark with no result, whatever the reason; not a crash)
        assert_eq!(
            outcome(Some(1), None, Some("closed".into())),
            Outcome::Stopped(Some("closed".into()))
        );
        assert_eq!(outcome(Some(1), None, None), Outcome::Stopped(None));
        // (every other end is the play's own, as for any play)
        for code in [Some(121), Some(123), Some(139), Some(2), None] {
            assert_eq!(outcome(code, None, None), Outcome::Other, "{code:?}");
        }
    }

    #[test]
    fn its_file_is_named_by_the_version_and_the_time_and_never_written_over() {
        let now =
            chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 12, 14, 9, 5, 7).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let first = out_file(folder, "nightly-1508-a7215e58", now);
        assert_eq!(
            first,
            folder.join("nightly-1508-a7215e58-20261214-090507.json")
        );
        assert_eq!(
            out_file(folder, "pr/3992 x", now),
            folder.join("pr-3992-x-20261214-090507.json")
        );
        assert_eq!(
            out_file(folder, "", now).file_name().unwrap(),
            "longshot-20261214-090507.json"
        );
        // (an earlier run's result of the same name, as after the clock turned back: a name of its own)
        std::fs::write(&first, "{}").unwrap();
        let second = out_file(folder, "nightly-1508-a7215e58", now);
        assert_eq!(
            second,
            folder.join("nightly-1508-a7215e58-20261214-090507-2.json")
        );
        std::fs::write(&second, "{}").unwrap();
        assert_eq!(
            out_file(folder, "nightly-1508-a7215e58", now),
            folder.join("nightly-1508-a7215e58-20261214-090507-3.json")
        );
    }

    #[test]
    fn its_details_are_said_in_the_launchers_words() {
        let mut own = result();
        own.as_object_mut().unwrap().remove("preset");
        own["frameGeneration"] = "2x".into();
        let tr = |text: &str| format!("<{text}>");
        let said = details(&own, &tr);
        assert_eq!(
            said.iter()
                .find(|(label, _)| *label == "GPU")
                .map(|(_, v)| v.as_str()),
            Some(
                "<{0} (driver {1})>"
                    .replace("{0}", "NVIDIA GeForce RTX 4070")
                    .replace("{1}", "595.112")
                    .as_str()
            )
        );
        assert_eq!(
            said.iter()
                .find(|(label, _)| *label == "Settings")
                .map(|(_, v)| v.as_str()),
            Some(
                "<your own: {0}>"
                    .replace("{0}", "1920x1080, <frame generation: {0}>")
                    .replace("{0}", "2x")
                    .as_str()
            )
        );
        // (Copy keeps the game's own English)
        assert!(copy_text(&own).contains("your own: 1920x1080, frame generation: 2x"));
    }
}
