//! Per-mod approvals scoped to the builder and profile the player reviewed: a mod's code that waits for its warning,
//! and the permissions a script mod waits for at the game's start, each granted with `mod allow --yes`.
use super::builder::{MissingTools, args, execute, field, name, names, word};
use super::local;
use super::words::Permissions;
use crate::game;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
};

/// The builder's plan for a mod's folder is not the installed mod's. Never says to remove it: Uninstall deletes a
/// manual mod's folder, which may be the player's only copy.
#[derive(Debug)]
pub(super) struct Unchecked;

impl Unchecked {
    pub(super) const TEXT: &str = "This mod's files could not be checked, so it was not allowed. Keep its folder, check the files in it, then open Mods again.";
}

impl std::fmt::Display for Unchecked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(Self::TEXT)
    }
}

impl std::error::Error for Unchecked {}

/// A permission check's failure as the window shows it, for Play and Build (the Mods page has its own words).
pub(crate) fn say(error: &anyhow::Error, language: &str) -> String {
    if error.is::<Unchecked>() {
        return crate::i18n::lookup(language, Unchecked::TEXT);
    }
    format!("{error:#}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    executable: PathBuf,
    profile: PathBuf,
    request: Request,
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Request {
    Builder(BuilderGrant),
    Local(local::Approval),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BuilderGrant {
    id: String,
    name: String,
    /// The game's warning for its code; empty for a mod with no code waiting, asked for its permissions alone.
    warning: String,
    hash: String,
    permissions: Vec<String>,
    /// Each permission's risk as the builder's table names it, in `permissions`' order ("" when it has none).
    risks: Vec<String>,
    /// What the builder's table tells of each, in `permissions`' order: the words the launcher has no translation of.
    told: Vec<Option<String>>,
}

/// What allowing a mod's permissions in the launcher saves the player.
pub(super) const ASKED_AT_START: &str = crate::i18n::key(
    "It asks for these permissions when the game starts. Allowing them here grants them now, so the game does not stop to ask. You are asked again if a later version asks for more.",
);

/// A permission's risk in the window's words (`tr`, so the catalogs carry each); `None` for none, another word as it is.
pub(super) fn risk_words(risk: &str, tr: impl Fn(&str) -> String) -> Option<String> {
    Some(match risk {
        "" => return None,
        "low" => tr("low risk"),
        "medium" => tr("medium risk"),
        "high" => tr("high risk"),
        "unsafe" => tr("unsafe"),
        other => other.to_owned(),
    })
}

impl BuilderGrant {
    fn description(&self, tr: impl Fn(&str) -> String) -> String {
        // (a grant of permissions alone says what it saves the player in place of the game's warning)
        let said = if self.warning.is_empty() {
            tr(ASKED_AT_START)
        } else {
            self.warning.clone()
        };
        let mut detail = format!("{} ({})\n\n{said}", self.name, self.id);
        if !self.permissions.is_empty() {
            // (each on its line: its name, its risk, and what it lets the mod do, as the Mods page says it)
            let listed: Vec<String> = self
                .permissions
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let mut line = p.clone();
                    if let Some(words) =
                        risk_words(self.risks.get(i).map_or("", String::as_str), &tr)
                    {
                        line.push_str(&format!(" ({words})"));
                    }
                    let told = self.told.get(i).cloned().flatten();
                    let does = super::words::permission_words(p, told, &tr);
                    if does != *p {
                        line.push_str(&format!(": {does}"));
                    }
                    line
                })
                .collect();
            detail.push_str(&format!(
                "\n\n{}\n{}",
                tr("Required permissions"),
                listed.join("\n")
            ));
        }
        detail.push_str(&format!("\n\n{}\n{}", tr("Content SHA-256"), self.hash));
        detail
    }

    /// The permissions it asks for and its content's hash.
    pub(super) fn facts(&self) -> (&[String], &str) {
        (&self.permissions, &self.hash)
    }

    pub(super) fn command(&self) -> Vec<OsString> {
        let mut command = args(&["allow", &self.id, "--yes", "--sha256", &self.hash]);
        if !self.permissions.is_empty() {
            command.extend(args(&["--permissions", &self.permissions.join(",")]));
        }
        command
    }

    /// The grant of a mod whose code waits for its warning (`trust.asks`): its code, the unsafe tier it requires, and
    /// `more`, what else the game would ask it for at its start ([`start_asks`]), so Accept asks once.
    pub(super) fn from_row(
        home: &Path,
        exe: &Path,
        profile: &Path,
        row: &Value,
        more: &[String],
        table: &Permissions,
    ) -> Result<Self> {
        ensure!(
            row["trust"]["asks"] == true,
            "The builder reports no pending permission request."
        );
        let warning = row["warning"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .context("The builder did not supply a warning for this mod.")?;
        let mut permissions: Vec<String> =
            serde_json::from_value(row["trust"]["unsafe"]["required"].clone())
                .context("The builder did not list this mod’s required permissions.")?;
        for p in more {
            if !permissions.contains(p) {
                permissions.push(p.clone());
            }
        }
        Self::new(home, exe, profile, row, warning, permissions, table)
    }

    /// The grant of a script mod with no code waiting that the game would ask, at its start, for `permissions`
    /// ([`start_asks`], not empty): no warning, the permissions with their risks.
    pub(super) fn for_permissions(
        home: &Path,
        exe: &Path,
        profile: &Path,
        row: &Value,
        mut permissions: Vec<String>,
        table: &Permissions,
    ) -> Result<Self> {
        ensure!(
            !permissions.is_empty(),
            "The builder reports no pending permission request."
        );
        // (a yes given before was for the files as they were: with no hash of its own in the row, every unsafe one the
        // mod requires is named, as an older builder's `allow` grants them all)
        if !row["sha256"].is_string() {
            for p in names(&row["trust"]["unsafe"]["required"]) {
                if !permissions.iter().any(|named| named == p)
                    && !(p == "exefs" && row["code_hash"].is_string())
                {
                    permissions.push(p.to_owned());
                }
            }
        }
        Self::new(home, exe, profile, row, "", permissions, table)
    }

    fn new(
        home: &Path,
        exe: &Path,
        profile: &Path,
        row: &Value,
        warning: &str,
        permissions: Vec<String>,
        table: &Permissions,
    ) -> Result<Self> {
        let id = word(field(row, "id"))?;
        // allow --sha256 binds the entire mod. installed.code_hash covers only its executable parts.
        let hash = if let Some(pin) = row["sha256"].as_str() {
            pin.to_owned()
        } else {
            let rel = row["path"]
                .as_str()
                .map(Path::new)
                .with_context(|| format!("Add {id} to the profile in Mods before approving it."))?;
            ensure!(
                rel.starts_with("mods")
                    && rel.components().all(|c| matches!(c, Component::Normal(_))),
                "Invalid mod path from the builder."
            );
            let command = [
                OsString::from("add"),
                profile.join(rel).into_os_string(),
                OsString::from("--plan"),
            ];
            let (plan, _) = execute(game::mod_command_for(home, exe, profile)?, &command)?;
            // (a mod the builder found copied into the folder, off and never switched since, is not one an `add` would
            // replace: its plan says so, with no `same_content` to give)
            if plan["id"] != id || (plan["same_content"] != true && plan["replaces"] != false) {
                return Err(Unchecked.into());
            }
            // (the plan read the permissions and, with newer builders, `code_hash` with the hash: they are the ones
            // the question shows, whatever the list says before and after. Not its `code`: that leaves out a mod's
            // `sites.toml`, which `code_hash` covers)
            let mut held = names(&plan["permissions"]);
            let mut shown = names(&row["manifest"]["permissions"]["required"]);
            held.sort_unstable();
            shown.sort_unstable();
            if held != shown {
                return Err(Unchecked.into());
            }
            if plan
                .get("code_hash")
                .is_some_and(|h| h != row.get("code_hash").unwrap_or(&Value::Null))
            {
                return Err(Unchecked.into());
            }
            field(&plan, "sha256").to_owned()
        };
        ensure!(
            hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
            "The builder did not identify this mod’s content hash."
        );
        let risks = permissions
            .iter()
            .map(|p| table.risk(p).unwrap_or_default().to_owned())
            .collect();
        let told = permissions.iter().map(|p| table.told(p)).collect();
        Ok(Self {
            id: id.into(),
            name: name(row).into(),
            warning: warning.into(),
            hash,
            permissions,
            risks,
            told,
        })
    }
}

/// Refuses `rows`, each just given a grant, when the builder lists one of them differently now. A row without a hash of
/// its own was read before its grant's: its files may have changed in between, and with them what it asks for, its code
/// or what was allowed, and the question must show what the grant's hash holds.
pub(super) fn unchanged(home: &Path, exe: &Path, profile: &Path, rows: &[&Value]) -> Result<()> {
    if rows.iter().all(|row| row["sha256"].is_string()) {
        return Ok(());
    }
    let command = game::mod_command_for(home, exe, profile)?;
    let (now, _) = execute(command, &args(&["installed"]))?;
    let now = now["mods"].as_array().map_or(&[][..], Vec::as_slice);
    let listed = |row: &&Value| {
        now.iter().any(|r| {
            ["id", "manifest", "code_hash", "trust", "warning"]
                .iter()
                .all(|k| r[*k] == row[*k])
        })
    };
    if !rows
        .iter()
        .filter(|row| !row["sha256"].is_string())
        .all(listed)
    {
        return Err(Unchecked.into());
    }
    Ok(())
}

/// What the game would ask a mod that is on for at its start, which the launcher may grant in its place (Longshot 4.2's
/// `perms::quiet` and `Perms::granted_for`): its required permissions but those `granted` already (the profile entry's
/// `"granted"`; of the unsafe tier those the trust file holds, all but the row's `trust.unsafe.missing`) and the `exefs`
/// of a mod with code (its code's yes). An older builder's `mod allow` grants every unsafe one the mod requires, so each
/// is said here, with whatever else is asked. The network and the Discord status too: `mod allow` keeps the yes to the
/// network where the builder of a sandboxed game reads it (a builder from before that asks again in its own window).
/// Nothing when the game asks it nothing (a quiet mod: every permission it requires of the low risk, nothing of it off
/// the PC), when the builder has no permissions table (one from before it), or when it names one of Longshot's own or
/// requires one the table does not list: those are left to the game. Optional permissions are the game's to ask, when
/// the mod does.
pub(super) fn start_asks(row: &Value, table: &Permissions, granted: &[&str]) -> Vec<String> {
    let manifest = &row["manifest"];
    let required = names(&manifest["permissions"]["required"]);
    let optional = names(&manifest["permissions"]["optional"]);
    let has = |key: &str| {
        manifest[key]
            .as_array()
            .is_some_and(|list| !list.is_empty())
            || manifest[key].as_object().is_some_and(|o| !o.is_empty())
    };
    let unsafe_tier = names(&row["trust"]["unsafe"]["required"]);
    let unsafe_missing = names(&row["trust"]["unsafe"]["missing"]);
    let is_unsafe = |p: &&str| unsafe_tier.contains(p) || table.risk(p) == Some("unsafe");
    let quiet = required.iter().all(|p| table.unasked(p))
        && !optional.iter().any(|p| table.off_pc(p))
        && !has("net")
        && !has("ipc");
    if table.is_empty()
        || quiet
        || required
            .iter()
            .chain(&optional)
            .any(|p| table.longshots_own(p))
        || required
            .iter()
            .any(|p| !is_unsafe(p) && table.risk(p).is_none())
    {
        return Vec::new();
    }
    required
        .into_iter()
        .filter(|p| {
            if is_unsafe(p) {
                unsafe_missing.contains(p) && !(*p == "exefs" && row["code_hash"].is_string())
            } else {
                !granted.contains(p)
            }
        })
        .map(str::to_owned)
        .collect()
}

/// The permissions the profile's entry of mod `id` holds (`profile.json`'s `"granted"`, which the game's prompt writes).
fn granted_in<'a>(profile_file: &'a Value, id: &str) -> Vec<&'a str> {
    profile_file["mods"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["id"] == id)
        .map(|entry| names(&entry["granted"]))
        .unwrap_or_default()
}

/// [`start_asks`] for a mod of the profile in `profile`, read from its `profile.json` (unreadable: nothing granted).
pub(super) fn start_asks_in(profile: &Path, row: &Value, table: &Permissions) -> Vec<String> {
    let file = crate::home::read_json(&profile.join("profile.json")).unwrap_or_default();
    start_asks(row, table, &granted_in(&file, field(row, "id")))
}

impl Grant {
    pub(crate) fn name(&self) -> &str {
        match &self.request {
            Request::Builder(grant) => &grant.name,
            Request::Local(a) => a.name(),
        }
    }
    /// Its id, the permissions it asks for and its content's hash, for the question's own layout.
    pub(crate) fn facts(&self) -> (&str, Vec<String>, &str) {
        match &self.request {
            Request::Builder(g) => (&g.id, g.permissions.clone(), &g.hash),
            Request::Local(a) => (a.id(), vec!["exefs".to_owned()], a.hash()),
        }
    }

    /// Whether it accepts code of the mod's own (the game's warning), not permissions alone.
    pub(crate) fn has_code(&self) -> bool {
        match &self.request {
            Request::Builder(g) => !g.warning.is_empty(),
            Request::Local(_) => true,
        }
    }

    /// A permission's risk as the builder's table names it ("" when it has none).
    pub(crate) fn risk(&self, permission: &str) -> &str {
        match &self.request {
            Request::Builder(g) => g
                .permissions
                .iter()
                .position(|p| p == permission)
                .and_then(|i| g.risks.get(i))
                .map_or("", String::as_str),
            Request::Local(_) => "",
        }
    }

    pub(crate) fn description(&self) -> String {
        match &self.request {
            Request::Builder(grant) => grant.description(crate::i18n::now),
            Request::Local(a) => a.description(),
        }
    }
    pub(crate) fn approve(&self, home: &Path, exe: &Path, profile: &Path) -> Result<()> {
        ensure!(
            self.executable == exe && self.profile == profile,
            "The builder or profile changed. Review the mod again."
        );
        ensure!(
            pending(home, exe, profile)?.contains(self),
            "This mod or its requested permissions changed. Review it again."
        );
        let grant = match &self.request {
            Request::Builder(grant) => grant,
            Request::Local(approval) => return approval.apply(profile),
        };
        let (answer, _) = execute(game::mod_command_for(home, exe, profile)?, &grant.command())?;
        ensure!(
            answer["accepted"] == true,
            "The builder did not accept the mod approval."
        );
        Ok(())
    }
}

/// A code mod an install's review showed with its warning and the permissions it asks for: that review's confirm
/// accepts it, so the install asks one question.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(super) id: String,
    /// The content the review was for (the plan's, or the release's).
    pub(super) sha256: String,
    pub(super) permissions: Vec<String>,
    /// An emulator mod the review imports: its content is the folder the confirm read again and found unchanged, so
    /// there is no hash to hold it to before the import (`local/` ids only).
    pub(super) imported: bool,
    /// The permissions besides its code the review said its confirm grants (what the game would ask at its start); a
    /// grant carrying another the builder's table lists is asked on its own.
    pub(super) grants: Vec<String>,
}

impl Grant {
    /// Whether this is what `shown` was: the same mod with the same content, asking for no permission it did not list.
    /// (a local folder's approval is never: a launcher without mod tools asks it on its own)
    pub(super) fn shown_in(&self, shown: &Shown) -> bool {
        match &self.request {
            Request::Builder(grant) => {
                grant.id == shown.id
                    && if shown.imported {
                        shown.id.starts_with("local/")
                    } else {
                        !shown.sha256.is_empty() && grant.hash.eq_ignore_ascii_case(&shown.sha256)
                    }
                    && grant
                        .permissions
                        .iter()
                        .all(|p| shown.permissions.contains(p))
                    && grant.permissions.iter().zip(&grant.risks).all(|(p, risk)| {
                        // (`exefs` is the code's own, which the review's warning is about)
                        p == "exefs"
                            || !matches!(risk.as_str(), "low" | "medium" | "high" | "unsafe")
                            || shown.grants.contains(p)
                    })
            }
            Request::Local(_) => false,
        }
    }
}

pub(crate) fn descriptions(grants: &[Grant]) -> String {
    grants
        .iter()
        .map(Grant::description)
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(crate) fn approve_all(home: &Path, exe: &Path, profile: &Path, grants: &[Grant]) -> Result<()> {
    let current = pending(home, exe, profile)?;
    ensure!(
        current.len() == grants.len() && current.iter().all(|grant| grants.contains(grant)),
        crate::i18n::now("The mod permissions changed. Review them again.")
    );
    for grant in grants {
        grant.approve(home, exe, profile)?;
    }
    ensure!(
        pending(home, exe, profile)?.is_empty(),
        crate::i18n::now("Some mod permissions still need review.")
    );
    Ok(())
}

pub(crate) fn pending(home: &Path, exe: &Path, profile: &Path) -> Result<Vec<Grant>> {
    let scoped = |request| Grant {
        executable: exe.into(),
        profile: profile.into(),
        request,
    };
    let command = game::mod_command_for(home, exe, profile)?;
    let (installed, _) = match execute(command, &args(&["installed"])) {
        Err(e) if e.is::<MissingTools>() => {
            return Ok(super::local::pending(profile)?
                .into_iter()
                .map(|approval| scoped(Request::Local(approval)))
                .collect());
        }
        result => result?,
    };
    let rows = installed["mods"]
        .as_array()
        .context("The builder returned an unreadable mod list.")?;
    // (a builder from before the table: the game's own prompt asks for every mod's permissions, as it did)
    let table = game::mod_command_for(home, exe, profile)
        .and_then(|command| execute(command, &args(&["permissions"])))
        .map(|(table, _)| Permissions::parse(&table))
        .unwrap_or_default();
    // (the profile's grants read once, for every mod)
    let file = crate::home::read_json(&profile.join("profile.json")).unwrap_or_default();
    let mut asked = Vec::new();
    // Unregistered folders cannot receive a grant until the player adds them to the profile.
    let grants = rows
        .iter()
        .filter(|row| row["in_profile"] != false && row["on"] == true)
        .filter_map(|row| {
            let more = if row["system"] == true {
                Vec::new()
            } else {
                start_asks(row, &table, &granted_in(&file, field(row, "id")))
            };
            let grant = if row["trust"]["asks"] == true {
                BuilderGrant::from_row(home, exe, profile, row, &more, &table)
            } else if !more.is_empty() {
                BuilderGrant::for_permissions(home, exe, profile, row, more, &table)
            } else {
                return None;
            };
            asked.push(row);
            Some(grant.map(|grant| scoped(Request::Builder(grant))))
        })
        .collect::<Result<Vec<_>>>()?;
    // (one more read for all of them, and none with nothing to ask)
    unchanged(home, exe, profile, &asked)?;
    Ok(grants)
}

#[cfg(test)]
mod shown_tests {
    use super::*;

    const HASH: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn grant(id: &str, hash: &str, permissions: &[&str]) -> Grant {
        Grant {
            executable: PathBuf::from("longshot"),
            profile: PathBuf::from("profiles/default"),
            request: Request::Builder(BuilderGrant {
                id: id.into(),
                name: id.into(),
                warning: "Code.".into(),
                hash: hash.into(),
                permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
                risks: vec![String::new(); permissions.len()],
                told: vec![None; permissions.len()],
            }),
        }
    }

    fn shown(id: &str, sha256: &str, permissions: &[&str], imported: bool) -> Shown {
        Shown {
            id: id.into(),
            sha256: sha256.into(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
            imported,
            grants: Vec::new(),
        }
    }

    #[test]
    fn preparation_translates_headings_and_preserves_the_builders_warning_and_facts() {
        let Request::Builder(grant) = grant("repo/code", HASH, &["exefs", "memory.read"]).request
        else {
            unreachable!()
        };
        let text = grant.description(|key| crate::i18n::lookup("fr", key));
        // (each permission with what it lets the mod do, in the window's language)
        let fr = |key| crate::i18n::lookup("fr", key);
        let exefs = fr(
            "change the game's own code. Full access to the running game: only for mods you trust",
        );
        let memory = fr(
            "read all of the running game's memory. Full access to the running game: only for mods you trust",
        );
        assert_ne!(
            exefs,
            "change the game's own code. Full access to the running game: only for mods you trust"
        );
        assert_eq!(
            text,
            format!(
                "repo/code (repo/code)\n\nCode.\n\nAutorisations requises\nexefs: {exefs}\nmemory.read: {memory}\n\nSHA-256 du contenu\n{HASH}"
            )
        );
    }

    fn table() -> Permissions {
        let row = |name: &str, risk: &str, system: bool, off_pc: bool| serde_json::json!({"name":name,"risk":risk,"told":"","system":system,"off_pc":off_pc});
        Permissions::parse(&serde_json::json!({"format":1,"permissions":[
            row("settings.read", "low", false, false),
            row("storage", "low", false, false),
            row("actors.write", "high", false, false),
            row("actors.remove", "medium", false, false),
            row("romfs.read", "high", false, false),
            row("memory.read", "unsafe", false, false),
            row("exefs", "unsafe", false, false),
            row("net:*", "high", false, true),
            row("net.lan", "high", false, true),
            row("net:<origin>", "medium", false, true),
            row("discord.status", "medium", false, true),
            row("mods.host", "high", true, false),
            row("ipc", "unsafe", true, true),
        ]}))
    }

    fn row(required: &[&str], optional: &[&str]) -> Value {
        serde_json::json!({"id":"me/script","trust":{"asks":false,"unsafe":{"required":[]}},
            "manifest":{"permissions":{"required":required,"optional":optional},"net":[],"ipc":[]}})
    }

    #[test]
    fn the_launcher_grants_what_the_game_would_ask_at_the_start_and_leaves_it_the_rest() {
        let t = table();
        let asks = |row: &Value, granted: &[&str]| start_asks(row, &t, granted);
        // (medium and high risks: asked; what the profile granted already is not)
        let way2 = row(
            &["actors.write", "storage", "romfs.read", "actors.remove"],
            &[],
        );
        assert_eq!(
            asks(&way2, &[]),
            ["actors.write", "storage", "romfs.read", "actors.remove"]
        );
        assert_eq!(
            asks(&way2, &["storage", "actors.write"]),
            ["romfs.read", "actors.remove"]
        );
        assert!(
            asks(
                &way2,
                &["actors.write", "storage", "romfs.read", "actors.remove"]
            )
            .is_empty()
        );
        // a quiet mod is given its low risks without asking (Longshot #4048)
        assert!(asks(&row(&["settings.read", "storage"], &[]), &[]).is_empty());
        assert!(asks(&row(&[], &[]), &[]).is_empty());
        // a way off the PC is asked with the rest (`mod allow` keeps the yes to the network for the builder too); an
        // optional one is the game's to ask, when the mod does, and holds up nothing else
        for off in [
            "net:*",
            "net.lan",
            "net:wss://tiles.example.org",
            "discord.status",
        ] {
            assert_eq!(
                asks(&row(&["actors.write", off], &[]), &[]),
                ["actors.write", off]
            );
            assert_eq!(asks(&row(&[off], &[]), &[]), [off]);
            assert!(asks(&row(&[off], &[]), &[off]).is_empty(), "{off}");
            assert_eq!(
                asks(&row(&["actors.write"], &[off]), &[]),
                ["actors.write"],
                "{off}"
            );
            // (a mod that may leave the PC is no quiet one: its low risks are asked too, as the game would)
            assert_eq!(asks(&row(&["storage"], &[off]), &[]), ["storage"], "{off}");
        }
        for key in ["net", "ipc"] {
            let mut lists = row(&["storage"], &[]);
            lists["manifest"][key] = serde_json::json!(["wss://example.org"]);
            assert_eq!(asks(&lists, &[]), ["storage"], "{key}");
        }
        // a mod with one of Longshot's own permissions, or one this builder does not know, is left to the game whole
        assert!(asks(&row(&["actors.write", "mods.host"], &[]), &[]).is_empty());
        assert!(asks(&row(&["actors.write"], &["mods.host"]), &[]).is_empty());
        let mut socket = row(&["actors.write", "ipc"], &[]);
        socket["trust"]["unsafe"] = serde_json::json!({"required":["ipc"],"missing":["ipc"]});
        assert!(asks(&socket, &[]).is_empty());
        assert!(asks(&row(&["actors.write", "new.thing"], &[]), &[]).is_empty());
        // one of the unsafe tier the trust file does not hold yet: `mod allow` grants each the mod requires, so it is
        // said with the rest, and alone too
        let mut reads = row(&["memory.read", "actors.write"], &[]);
        reads["trust"]["unsafe"] =
            serde_json::json!({"required":["memory.read"],"missing":["memory.read"]});
        assert_eq!(asks(&reads, &[]), ["memory.read", "actors.write"]);
        assert_eq!(asks(&reads, &["actors.write"]), ["memory.read"]);
        // (granted already: not again)
        reads["trust"]["unsafe"]["missing"] = serde_json::json!([]);
        assert_eq!(asks(&reads, &[]), ["actors.write"]);
        // (`exefs` of a mod with code: the yes to its code, which the game grants with it)
        let mut code = row(&["exefs", "actors.write"], &[]);
        code["code_hash"] = "abc".into();
        code["trust"]["unsafe"] = serde_json::json!({"required":["exefs"],"missing":["exefs"]});
        assert_eq!(asks(&code, &[]), ["actors.write"]);
        // (with no code to say yes to, it is asked as any other)
        code["code_hash"] = Value::Null;
        assert_eq!(asks(&code, &[]), ["exefs", "actors.write"]);
        // a builder with no table: the game's prompt asks, as it did
        assert!(start_asks(&way2, &Permissions::default(), &[]).is_empty());
        // what the profile's entry granted
        let file = serde_json::json!({"mods":[{"id":"me/other","granted":["romfs.read"]},
            {"id":"me/script","granted":["storage"]}]});
        assert_eq!(granted_in(&file, "me/script"), ["storage"]);
        assert!(granted_in(&serde_json::Value::Null, "me/script").is_empty());
    }

    #[test]
    fn a_grant_of_permissions_alone_says_so_with_each_risk() {
        let alone = BuilderGrant {
            id: "me/script".into(),
            name: "Script".into(),
            warning: String::new(),
            hash: HASH.into(),
            permissions: vec![
                "actors.write".into(),
                "actors.remove".into(),
                "other".into(),
            ],
            risks: vec!["high".into(), "medium".into(), String::new()],
            told: vec![None, None, Some("Can do another thing".into())],
        };
        let text = alone.description(str::to_owned);
        assert!(
            text.starts_with(
                "Script (me/script)\n\nIt asks for these permissions when the game starts."
            ),
            "{text}"
        );
        // (each permission on its line with its risk and what it lets the mod do, as the Mods page says it; one the
        // launcher has no words for, in the builder's)
        assert!(
            text.contains(
                "\nactors.write (high risk): change the characters, enemies and things around you: "
            ) && text.contains(
                "\nactors.remove (medium risk): take away characters, enemies and things that are in your game\nother: do another thing\n"
            ),
            "{text}"
        );
        let french = alone.description(|key| crate::i18n::lookup("fr", key));
        assert!(french.contains("actors.write (risque élevé)"), "{french}");
        let scoped = Grant {
            executable: PathBuf::from("longshot"),
            profile: PathBuf::from("profiles/default"),
            request: Request::Builder(alone),
        };
        assert!(!scoped.has_code());
        assert_eq!(scoped.risk("actors.remove"), "medium");
        assert_eq!(scoped.risk("other"), "");
        assert!(grant("repo/code", HASH, &["exefs"]).has_code());
        assert_eq!(
            BuilderGrant {
                id: "me/script".into(),
                name: "Script".into(),
                warning: String::new(),
                hash: HASH.into(),
                permissions: vec!["actors.write".into(), "romfs.read".into()],
                risks: vec!["high".into(), "high".into()],
                told: vec![None, None],
            }
            .command(),
            args(&[
                "allow",
                "me/script",
                "--yes",
                "--sha256",
                HASH,
                "--permissions",
                "actors.write,romfs.read"
            ])
        );
    }

    /// An install's confirm accepts a code grant carrying other permissions only when its review said it grants them.
    #[test]
    fn an_install_confirm_accepts_only_the_permissions_its_review_said_it_grants() {
        let mut code = grant("me/code", HASH, &["exefs", "actors.write"]);
        if let Request::Builder(g) = &mut code.request {
            g.risks = vec!["unsafe".into(), "high".into()];
        }
        let mut said = shown("me/code", HASH, &["exefs", "actors.write"], false);
        assert!(
            !code.shown_in(&said),
            "actors.write was not said to be granted"
        );
        said.grants = vec!["actors.write".into()];
        assert!(code.shown_in(&said));
        // (its `exefs` needs no more than the code's warning)
        assert!(grant("me/code", HASH, &["exefs"]).shown_in(&shown(
            "me/code",
            HASH,
            &["exefs"],
            false
        )));
        // (another of the unsafe tier does: listing what the mod asks for does not say this confirm grants it)
        let mut reads = grant("me/code", HASH, &["exefs", "memory.read"]);
        if let Request::Builder(g) = &mut reads.request {
            g.risks = vec!["unsafe".into(), "unsafe".into()];
        }
        let mut said = shown("me/code", HASH, &["exefs", "memory.read"], false);
        assert!(
            !reads.shown_in(&said),
            "memory.read was not said to be granted"
        );
        said.grants = vec!["memory.read".into()];
        assert!(reads.shown_in(&said));
    }

    #[test]
    fn a_failed_check_is_said_in_the_window_s_language() {
        let said = say(&Unchecked.into(), "fr");
        assert!(said.starts_with("Les fichiers de ce mod"), "{said}");
        assert_eq!(say(&Unchecked.into(), "en-US"), Unchecked::TEXT);
        assert_eq!(say(&anyhow::anyhow!("Other."), "fr"), "Other.");
    }

    #[test]
    fn only_what_the_review_showed_is_accepted_with_it() {
        let code = grant("repo/mod", HASH, &["exefs"]);
        assert!(code.shown_in(&shown("repo/mod", HASH, &["exefs"], false)));
        // (the hash is compared as the builder may case it)
        assert!(code.shown_in(&shown(
            "repo/mod",
            &HASH.to_uppercase(),
            &["exefs", "net"],
            false
        )));
        // another mod, other content, no content at all, or a permission the review did not list
        assert!(!code.shown_in(&shown("repo/other", HASH, &["exefs"], false)));
        assert!(!code.shown_in(&shown("repo/mod", &"cd".repeat(32), &["exefs"], false)));
        assert!(!code.shown_in(&shown("repo/mod", "", &["exefs"], false)));
        assert!(!grant("repo/mod", "", &["exefs"]).shown_in(&shown(
            "repo/mod",
            "",
            &["exefs"],
            false
        )));
        assert!(!grant("repo/mod", HASH, &["exefs", "net"]).shown_in(&shown(
            "repo/mod",
            HASH,
            &["exefs"],
            false
        )));
        // an import is matched by its new `local/` id, never by any other
        let import = grant("local/sprint", HASH, &["exefs"]);
        assert!(import.shown_in(&shown("local/sprint", "", &["exefs"], true)));
        assert!(!import.shown_in(&shown("local/other", "", &["exefs"], true)));
        assert!(!code.shown_in(&shown("repo/mod", "", &["exefs"], true)));
        assert!(!import.shown_in(&shown("local/sprint", "", &[], true)));
    }
}
