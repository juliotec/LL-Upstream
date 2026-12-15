//! A mod's declared settings as the builder reads and writes them (`mod settings <id>`, `--set KEY=JSON`, `--reset KEY`):
//! the launcher keeps no copy of the setting format. A choice is sent by its option's index, never its label; a secret's
//! value is never shown; what the builder says is not editable (a save's, a run's, while the game plays) is shown only.
//! A slider is a slider, as in the game's menu; a slider's or a number's value is shown as the game's row shows it (times
//! its `displayScale`, with its unit) and is sent back unscaled, on a step of the setting's.
use super::{
    Screen,
    builder::{args, field, names, word},
};
use crate::ModSetting;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::Path;

impl Screen {
    /// The selected mod's settings with their values, read again.
    pub(super) fn load_settings(&mut self, root: &Path) -> Result<()> {
        let id = word(field(self.selected(), "id"))?.to_owned();
        let (result, _) = self.run(root, &args(&["settings", &id]))?;
        self.settings = result["settings"]
            .as_array()
            .context("The builder returned no settings.")?
            .clone();
        self.showing_settings = true;
        Ok(())
    }

    /// A slider's value at its step `k`, as `--set` takes it (the slider moves by steps; its value is worked out here,
    /// never in the page's floats).
    pub(super) fn slider_value(&self, index: usize, k: i32) -> Option<String> {
        slider_at(self.settings.get(index)?, k).map(number)
    }

    /// A setting saved (`--set id=<json>`), or put back to its default (`--reset id`), then read again.
    pub(super) fn set_setting(
        &mut self,
        root: &Path,
        index: usize,
        value: Option<(String, String)>,
    ) -> Result<()> {
        self.message.clear();
        self.failed = false;
        let setting = self
            .settings
            .get(index)
            .context("Choose a setting first.")?
            .clone();
        ensure!(
            setting["editable"] == true,
            "{}",
            self.words.t("This setting is changed in the game.")
        );
        // (even when it fails: a list shows its saved option again, a secret's box is emptied)
        self.relist_settings.set(!slider_row(&setting));
        let id = word(field(self.selected(), "id"))?.to_owned();
        let key = word(field(&setting, "id"))?.to_owned();
        let command = match &value {
            Some((text, pad)) => args(&[
                "settings",
                &id,
                "--set",
                &format!("{key}={}", json(&setting, text, pad)),
            ]),
            None => args(&["settings", &id, "--reset", &key]),
        };
        crate::players::ensure_idle()?;
        self.run(root, &command)?;
        let label = field(&setting, "label");
        let label = if label.is_empty() {
            key.as_str()
        } else {
            label
        };
        self.load_settings(root)?;
        self.message = if setting["restart"] == true {
            self.words
                .f("{0}: changed; it applies at the next start.", &[label])
        } else {
            self.words.f("{0}: changed.", &[label])
        };
        Ok(())
    }

    /// The settings as rows for the page.
    pub(super) fn setting_rows(&self) -> Vec<ModSetting> {
        let w = &self.words;
        self.settings
            .iter()
            .map(|s| {
                let kind = field(s, "type");
                let secret = s["secret"] == true;
                let default = s["is_default"] == true;
                let mut notes = vec![match (field(s, "store"), field(s, "scope")) {
                    ("options", _) => w.t("Kept with this profile's game settings."),
                    ("run", _) => w.t("For this run of the game only: changed in the game."),
                    (_, "global") => w.t("Kept once on this PC."),
                    (_, "profile") => w.t("Kept with this profile."),
                    _ => w.t("Kept with each save: changed in the game."),
                }];
                if s["restart"] == true {
                    notes.push(w.t("Applies at the next start."));
                }
                if !default && !secret {
                    notes.push(w.t("Changed from its default."));
                }
                if secret {
                    notes.push(if default {
                        w.t("No value set.")
                    } else {
                        w.t("A value is set (hidden).")
                    });
                }
                let value = &s["value"];
                let scale = Scale::of(s);
                // (a slider's steps, and the index of its last: a slider without them is a box)
                // (worked out once: `slider_row` is the same test, for those that need no steps)
                let steps = (kind == "slider").then(|| slider_steps(s)).flatten();
                let kind = if kind == "slider" && steps.is_none() {
                    "number"
                } else {
                    kind
                };
                let (text, pad) = match kind {
                    "keybind" => (
                        field(value, "key").to_owned(),
                        field(value, "pad").to_owned(),
                    ),
                    _ if secret => (String::new(), String::new()),
                    "toggle" => ((value == true).to_string(), String::new()),
                    "choice" => (value.as_u64().unwrap_or(0).to_string(), String::new()),
                    // (a slider's value is its step's index, from 0; a number's box holds the number as shown,
                    // without its unit, with the decimals it needs to be saved as it is)
                    "slider" => (
                        steps
                            .as_ref()
                            .map_or(0, |(st, _)| {
                                st.nearest(value.as_f64().unwrap_or(0.0)) as i64
                            })
                            .to_string(),
                        String::new(),
                    ),
                    "number" => (
                        value.as_f64().map(|n| box_text(s, n)).unwrap_or_default(),
                        String::new(),
                    ),
                    _ => (shown(s), String::new()),
                };
                let number = |key: &str| s[key].as_f64().map(|n| scale.text(n));
                let placeholder = match (kind, number("min"), number("max")) {
                    ("color", ..) => "#rrggbb".to_owned(),
                    ("slider" | "number", Some(lo), Some(hi)) => w.f("{0} to {1}", &[&lo, &hi]),
                    ("number", Some(lo), None) => w.f("at least {0}", &[&lo]),
                    ("number", None, Some(hi)) => w.f("at most {0}", &[&hi]),
                    _ if secret && !default => w.t("Type a new value to replace the one set"),
                    _ if secret => w.t("Type a value"),
                    _ => field(s, "defaultText").to_owned(),
                };
                let unit = field(s, "unit").trim();
                let label = if field(s, "label").is_empty() {
                    field(s, "id")
                } else {
                    field(s, "label")
                };
                ModSetting {
                    label: if unit.is_empty() {
                        label.into()
                    } else {
                        format!("{label} ({unit})").into()
                    },
                    help: field(s, "help").into(),
                    note: notes.join(" ").into(),
                    kind: if matches!(kind, "toggle" | "choice" | "keybind" | "slider") {
                        kind
                    } else {
                        "field"
                    }
                    .into(),
                    steps: steps.as_ref().map_or(0, |(_, last)| *last as i32),
                    index: steps.as_ref().map_or(0, |(st, _)| {
                        st.nearest(value.as_f64().unwrap_or(0.0)) as i32
                    }),
                    // (the value kept is the step the slider shows, as the builder takes it: else, off its step,
                    // out of its bounds, or on one past the last within a millionth of a step, the step shown
                    // replaces it once let go there)
                    exact: steps.as_ref().is_some_and(|(st, _)| {
                        value.as_f64().is_some_and(|v| {
                            taken(s, v) && ((v - st.at(st.nearest(v))) / st.step).abs() < 1e-6
                        })
                    }),
                    value: text.into(),
                    pad: pad.into(),
                    // (a slider the player moves reads at rest as it does held at its step, from the same words: a
                    // builder from before `displayScale` was given scales its text but not the step the slider is
                    // moved to; one shown alone, read-only, is the builder's text)
                    shown: match &steps {
                        _ if secret => String::new(),
                        Some((st, _))
                            if s["editable"] == true
                                && (field(s, "defaultText").is_empty() || !default) =>
                        {
                            row_text(s, st.at(st.nearest(value.as_f64().unwrap_or(0.0))))
                        }
                        _ => shown(s),
                    }
                    .into(),
                    placeholder: placeholder.into(),
                    options: slint::ModelRc::from(
                        names(&s["options"])
                            .into_iter()
                            .map(slint::SharedString::from)
                            .collect::<Vec<_>>()
                            .as_slice(),
                    ),
                    // (a native mod's button, the Controls page's bindings: the game's alone)
                    editable: s["editable"] == true && !matches!(kind, "button" | "binding"),
                    is_default: default,
                }
            })
            .collect()
    }
}

/// How a slider's or a number's value is shown: times its `displayScale`, with as many decimals as the scale has, else
/// as the value is (the game's row: `api::settings::value_text`).
#[derive(Clone, Copy)]
struct Scale {
    factor: f64,
    /// Decimals when scaled; -1: as the value is.
    decimals: i64,
}

impl Scale {
    fn of(setting: &Value) -> Self {
        match setting["displayScale"]
            .as_f64()
            .filter(|k| k.is_finite() && *k > 0.0)
        {
            Some(factor) => Self {
                factor,
                decimals: decimals(factor),
            },
            None => Self {
                factor: 1.0,
                decimals: -1,
            },
        }
    }

    /// A value as the row shows it, without its unit.
    fn text(self, n: f64) -> String {
        match usize::try_from(self.decimals) {
            Ok(d) => format!("{:.d$}", n * self.factor),
            Err(_) => number(n),
        }
    }
}

/// The decimals a number has as it is written (`0.25`: 2).
fn decimals(n: f64) -> i64 {
    let text = format!("{}", n.abs());
    text.split_once('.')
        .map_or(0, |(_, frac)| frac.len() as i64)
}

/// A setting's steps: from its `min` (or 0) on its `step`, the last (`last`, an index) at or below its `max`, which
/// need not be on one.
pub(super) struct Steps {
    from: f64,
    step: f64,
    /// The decimals its step and its `min` have: a value on a step is rounded to them.
    places: usize,
    last: Option<f64>,
    floor: bool,
}

impl Steps {
    pub(super) fn of(setting: &Value) -> Option<Self> {
        let (min, max) = (setting["min"].as_f64(), setting["max"].as_f64());
        let step = setting["step"]
            .as_f64()
            .filter(|s| s.is_finite() && *s > 0.0)?;
        let from = min.unwrap_or(0.0);
        let places = [Some(step), min]
            .into_iter()
            .flatten()
            .map(decimals)
            .max()
            .unwrap_or(0) as usize;
        let mut steps = Self {
            from,
            step,
            places,
            last: None,
            floor: min.is_some(),
        };
        if let Some(hi) = max {
            // (the 1e-9 forgives a max a float's error short of a step, never one truly below it; with no `min` the
            // steps run below naught, so may the last: a `max` of -3 on a step of 2 ends at -4, index -2)
            let mut k = ((hi - from) / step + 1e-9).floor();
            if steps.floor {
                k = k.max(0.0);
            }
            // (the last step, rounded, within the max; with a `min` never below it, the first: the builder refuses a
            // `max` not past the `min`)
            if (k > 0.0 || !steps.floor) && steps.at(k) > hi {
                k -= 1.0;
            }
            steps.last = Some(k);
        }
        Some(steps)
    }

    /// The value at step `k`, rounded to the step's and the `min`'s decimals.
    pub(super) fn at(&self, k: f64) -> f64 {
        let n = self.from + k * self.step;
        let rounded: f64 = format!("{n:.p$}", p = self.places).parse().unwrap_or(n);
        if rounded.is_finite() { rounded } else { n }
    }

    /// The index of the step nearest `n`, within its ends.
    pub(super) fn nearest(&self, n: f64) -> f64 {
        let mut k = ((n - self.from) / self.step).round();
        if self.floor {
            k = k.max(0.0);
        }
        if let Some(last) = self.last {
            k = k.min(last);
        }
        k
    }
}

/// `n` within the setting's bounds and, when it has a step, on the step nearest it: what the builder takes (a typed
/// number's value may lie between steps).
fn on_step(setting: &Value, n: f64) -> f64 {
    if let Some(steps) = Steps::of(setting) {
        return steps.at(steps.nearest(n));
    }
    let n = setting["max"].as_f64().map_or(n, |hi| n.min(hi));
    setting["min"].as_f64().map_or(n, |lo| n.max(lo))
}

/// A number's box: its value times its `displayScale`, with as many decimals as it needs to be saved as it is (`1.25` at
/// `0.1`: `0.125`, never `0.1`, which saves `1`), at least the scale's.
fn box_text(setting: &Value, n: f64) -> String {
    let scale = Scale::of(setting);
    let Ok(least) = usize::try_from(scale.decimals) else {
        return number(n);
    };
    let kept = number(on_step(setting, n));
    (least..=17)
        .map(|d| format!("{:.d$}", n * scale.factor))
        .find(|t| typed(setting, t) == kept)
        .unwrap_or_else(|| format!("{}", n * scale.factor))
}

/// The builder takes `v` as the setting's value: within its bounds and on a step from its `min` (or 0), within a
/// millionth of a step, as its `value_ok` checks.
fn taken(setting: &Value, v: f64) -> bool {
    let (min, max) = (setting["min"].as_f64(), setting["max"].as_f64());
    if !v.is_finite() || min.is_some_and(|lo| v < lo) || max.is_some_and(|hi| v > hi) {
        return false;
    }
    let Some(step) = setting["step"].as_f64().filter(|s| *s > 0.0) else {
        return true;
    };
    let k = (v - min.unwrap_or(0.0)) / step;
    k.abs() < 1e15 && (k - k.round()).abs() < 1e-6
}

/// The page shows the setting as a slider (else a slider is a box, as a number is).
fn slider_row(setting: &Value) -> bool {
    field(setting, "type") == "slider" && slider_steps(setting).is_some()
}

/// A slider's steps and its last step's index, when the page shows it as a slider: it has a step and a max, and no more
/// steps than the page counts (else it is a box).
fn slider_steps(setting: &Value) -> Option<(Steps, f64)> {
    let steps = Steps::of(setting)?;
    // (a slider runs from its `min`, its first step, to its last, at index 0 or past it)
    let last = steps
        .last
        .filter(|last| steps.floor && *last >= 0.0 && *last <= f64::from(i32::MAX))?;
    Some((steps, last))
}

/// A slider's value at its step `k`, within its steps (`None`: it is no slider).
fn slider_at(setting: &Value, k: i32) -> Option<f64> {
    let (steps, last) = slider_steps(setting)?;
    Some(steps.at(f64::from(k.max(0)).min(last)))
}

thread_local! {
    /// The settings the page shows, by row: a slider's step's words are worked out from them, on the page's thread.
    static SHOWN: std::cell::RefCell<Vec<Value>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The settings the page shows now (`slider_text` reads them).
pub(super) fn show(settings: &[Value]) {
    SHOWN.with(|shown| {
        if shown.borrow().as_slice() != settings {
            *shown.borrow_mut() = settings.to_vec();
        }
    });
}

/// Row `index`'s slider's value at its step `k` as the game's row shows it ("5m", "1.5 s"; empty for no slider).
pub(super) fn slider_text(index: usize, k: i32) -> String {
    SHOWN
        .with(|shown| {
            let shown = shown.borrow();
            let setting = shown.get(index).filter(|s| field(s, "type") == "slider")?;
            slider_at(setting, k).map(|n| row_text(setting, n))
        })
        .unwrap_or_default()
}

/// A slider's or a number's value as the game's row writes it: times its `displayScale` with the scale's decimals,
/// else as C's `%g` (6 significant digits), then its unit (`api::settings::value_text`).
fn row_text(setting: &Value, n: f64) -> String {
    let scale = Scale::of(setting);
    let number = match usize::try_from(scale.decimals) {
        Ok(d) => format!("{:.d$}", n * scale.factor),
        Err(_) => printf_g(n, 6),
    };
    format!("{number}{}", field(setting, "unit"))
}

/// `v` as C's `%g` writes it at `precision` significant digits (the builder's `api::json::printf_g`).
fn printf_g(v: f64, precision: usize) -> String {
    if !v.is_finite() {
        return if v.is_nan() {
            "nan".into()
        } else if v > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    let precision = precision.max(1);
    let e = format!("{v:.prec$e}", prec = precision - 1);
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let (sign, mant) = mant.strip_prefix('-').map_or(("", mant), |m| ("-", m));
    let digits: String = mant.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if exp < -4 || exp >= precision as i32 {
        let (first, rest) = digits.split_at(1);
        let dot = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let es = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{first}{dot}e{es}{:02}", exp.abs());
    }
    if exp < 0 {
        let zeros = "0".repeat((-exp - 1) as usize);
        return format!("{sign}0.{zeros}{digits}");
    }
    let point = exp as usize + 1;
    if digits.len() <= point {
        let zeros = "0".repeat(point - digits.len());
        format!("{sign}{digits}{zeros}")
    } else {
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    }
}

/// A number typed in a box as the row shows it, its unit allowed after it ("5m", "1.5x"), as `--set` takes it: unscaled,
/// on its step, within its bounds; text that is no number is sent as a string (the builder refuses it).
fn typed(setting: &Value, text: &str) -> String {
    let string = |s: &str| Value::String(s.to_owned()).to_string();
    let t = text.trim();
    let unit = field(setting, "unit").trim();
    let t = t
        .strip_suffix(unit)
        .filter(|_| !unit.is_empty())
        .unwrap_or(t)
        .trim();
    let Some(n) = t
        .parse::<f64>()
        .or_else(|_| t.replace(',', ".").parse::<f64>())
        .ok()
        .filter(|n| n.is_finite())
    else {
        return string(t);
    };
    let scale = Scale::of(setting);
    // (a number typed as shown is divided by its scale, to 15 significant digits: `1.5` at `0.1` is 15, not
    // 14.999999999999998; one with none is sent as typed; a slider's own value comes unscaled, from
    // `slider_value`)
    let n = if !slider_row(setting) && scale.factor != 1.0 {
        let n = n / scale.factor;
        format!("{n:.14e}").parse().unwrap_or(n)
    } else {
        n
    };
    number(on_step(setting, n))
}

/// A number as JSON writes it, a whole one without a fraction (`5`, never `5.0`).
fn number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        format!("{}", n as i64)
    } else {
        serde_json::json!(n).to_string()
    }
}

/// Its value as the menu shows it: its `defaultText` at its default, else the builder's read-only `text` (a choice's
/// option label), else the value's own.
fn shown(setting: &Value) -> String {
    let default_text = field(setting, "defaultText");
    if setting["is_default"] == true && !default_text.is_empty() {
        return default_text.to_owned();
    }
    if let Some(text) = setting["text"].as_str() {
        return text.to_owned();
    }
    match &setting["value"] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The value as the page holds it, as the JSON `--set` takes (the builder checks it: `bad_args` when it is not one of the
/// setting's values). A choice is its option's index.
pub(super) fn json(setting: &Value, text: &str, pad: &str) -> String {
    let string = |s: &str| Value::String(s.to_owned()).to_string();
    match field(setting, "type") {
        "toggle" => if text == "true" { "true" } else { "false" }.to_owned(),
        "choice" => text
            .trim()
            .parse::<u64>()
            .map_or_else(|_| text.trim().to_owned(), |n| n.to_string()),
        // (a box saved as it was shown, untouched: the value it holds, every digit kept, whatever text shows it, when
        // the builder takes it; one out of its bounds or off its step, as after a mod's update, is put on one)
        "slider" | "number"
            if !slider_row(setting)
                && setting["value"]
                    .as_f64()
                    .is_some_and(|v| taken(setting, v) && text.trim() == box_text(setting, v)) =>
        {
            number(setting["value"].as_f64().unwrap_or_default())
        }
        "slider" | "number" => typed(setting, text),
        "keybind" => {
            let part = |s: &str| {
                if s.trim().is_empty() {
                    Value::Null
                } else {
                    Value::String(s.trim().to_owned())
                }
            };
            serde_json::json!({"key": part(text), "pad": part(pad)}).to_string()
        }
        _ => string(text),
    }
}
