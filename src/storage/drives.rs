use super::{Row, format_size};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(crate) fn volume(path: &Path) -> Option<PathBuf> {
    canonical_volume(&fs::canonicalize(path).ok()?)
}

pub(super) fn canonical_volume(path: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = fs::metadata(path).ok()?.dev();
        path.ancestors()
            .take_while(|p| fs::metadata(p).is_ok_and(|m| m.dev() == dev))
            .last()
            .map(Path::to_owned)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
        let input: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut out = vec![0u16; 32_768];
        // Input and output are valid, NUL-terminated Windows paths.
        if unsafe { GetVolumePathNameW(input.as_ptr(), out.as_mut_ptr(), out.len() as u32) } == 0 {
            return None;
        }
        let len = out.iter().position(|c| *c == 0)?;
        Some(std::ffi::OsString::from_wide(&out[..len]).into())
    }
}

pub struct Drive {
    root: PathBuf,
    name: String,
    used: u64,
    free: Option<u64>,
}

pub struct Snapshot {
    pub(super) previous: super::reclaim::Plan,
    pub(super) rows: Vec<Row>,
    drives: Vec<Drive>,
    shaders: super::ShaderPlan,
}
impl Snapshot {
    pub(super) fn new(
        home: &Path,
        rows: Vec<Row>,
        previous: super::reclaim::Plan,
        shaders: super::ShaderPlan,
    ) -> Self {
        let mut paths: BTreeSet<_> = rows.iter().filter_map(|r| r.drive.clone()).collect();
        if let Some(system) = volume(home) {
            paths.insert(system);
        }
        let mut drives: Vec<_> = paths
            .into_iter()
            .map(|root| {
                let used = rows
                    .iter()
                    .filter(|r| r.drive.as_ref() == Some(&root))
                    .filter_map(|r| r.bytes)
                    .sum();
                let shown = root.to_string_lossy();
                let name = shown.strip_prefix(r"\\?\").unwrap_or(&shown).to_string();
                let free = crate::game::available_bytes(&root);
                Drive {
                    root,
                    name,
                    free,
                    used,
                }
            })
            .collect();
        drives.sort_by_key(|d| std::cmp::Reverse(d.used));
        Self {
            rows,
            drives,
            shaders,
            previous,
        }
    }
    // Remeasuring after a failed cleanup must not widen a retry to all
    // drives. Usage can reorder the dropdown, so follow the volume root.
    // Only an existing All drives selection can carry over as zero. None
    // requires an explicit choice, even if a single different drive remains.
    pub(crate) fn refreshed_index(&self, previous: Option<&Self>, index: i32) -> Option<usize> {
        let index = usize::try_from(index).ok()?;
        if index == 0 {
            return Some(0);
        }
        let old = previous?.drives.get(index - 1)?;
        self.drives
            .iter()
            .position(|d| d.root == old.root)
            .map(|i| i + 1)
    }

    pub(crate) fn shader_plan(&self, index: usize, folder: &str) -> super::ShaderPlan {
        let drive = match index {
            0 => None,
            n => match self.drives.get(n - 1) {
                Some(d) => Some(d.root.as_path()),
                None => return Default::default(),
            },
        };
        self.shaders.scoped(&self.selected(index), drive, folder)
    }
    pub fn has_previous_files(&self) -> bool {
        !self.previous.files.is_empty()
    }

    pub fn choices(&self, index: Option<usize>) -> Vec<String> {
        if self.drives.len() <= 1 && index == Some(0) {
            return vec![];
        }
        std::iter::once(crate::i18n::now("All drives"))
            .chain(self.drives.iter().map(|d| match d.free {
                Some(free) => format!(
                    "{} · {} used · {} free",
                    d.name,
                    format_size(d.used),
                    format_size(free)
                ),
                None => format!("{} · {} used", d.name, format_size(d.used)),
            }))
            .collect()
    }
    pub fn selected(&self, index: usize) -> Vec<Row> {
        let drive = match index {
            0 => None,
            n => match self.drives.get(n - 1) {
                Some(d) => Some(d),
                None => return Vec::new(),
            },
        };
        let mut rows = Vec::<Row>::new();
        for row in &self.rows {
            if drive.is_some_and(|d| row.drive.as_ref() != Some(&d.root)) {
                continue;
            }
            // Measurement emits consecutive rows per volume. All drives has
            // one action per folder, even when it contains a nested mount.
            if drive.is_none()
                && row.group == "Shader caches"
                && let Some(previous) = rows.last_mut()
                && previous.path == row.path
                && previous.group == row.group
            {
                previous.bytes = previous
                    .bytes
                    .zip(row.bytes)
                    .map(|(a, b)| a.saturating_add(b));
                previous.drive = None;
            } else {
                rows.push(row.clone());
            }
        }
        rows
    }
    pub fn free_label(&self, index: usize) -> String {
        let drive = if self.drives.len() == 1 {
            self.drives.first()
        } else {
            index.checked_sub(1).and_then(|i| self.drives.get(i))
        };
        if let Some(drive) = drive {
            return drive
                .free
                .map_or_else(String::new, |n| format!("{} free", format_size(n)));
        }
        if self.drives.len() > 1 {
            format!("Across {} drives", self.drives.len())
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filtering_a_drive_counts_only_its_rows() {
        let row = |root: &str, n| Row {
            path: PathBuf::from(root).join("build"),
            drive: Some(root.into()),
            bytes: Some(n),
            label: "Longshot".into(),
            group: "Installed versions",
            removable_version: false,
            unfinished: false,
            cache: None,
        };
        let view = Snapshot {
            shaders: Default::default(),
            previous: Default::default(),
            rows: vec![row("first", 3), row("second", 9)],
            drives: vec![
                Drive {
                    root: "first".into(),
                    name: "first".into(),
                    used: 3,
                    free: Some(12),
                },
                Drive {
                    root: "second".into(),
                    name: "second".into(),
                    used: 9,
                    free: None,
                },
            ],
        };
        assert_eq!(view.selected(0).len(), 2);
        assert_eq!(view.selected(2)[0].bytes, Some(9));
        assert_eq!(view.free_label(1), "12 B free");
        assert_eq!(view.free_label(0), "Across 2 drives");
        assert_eq!(view.refreshed_index(Some(&view), 1), Some(1));
        let refreshed = Snapshot::new(
            Path::new(""),
            view.rows.clone(),
            Default::default(),
            Default::default(),
        );
        assert_eq!(refreshed.refreshed_index(Some(&view), 0), Some(0));
        assert_eq!(refreshed.refreshed_index(Some(&view), 1), Some(2));
        assert_eq!(refreshed.refreshed_index(Some(&view), 2), Some(1));
    }

    #[test]
    fn a_missing_drive_requires_a_new_selection_even_with_one_drive_left() {
        let snapshot = |names: &[&str]| Snapshot {
            shaders: Default::default(),
            previous: Default::default(),
            rows: Vec::new(),
            drives: names
                .iter()
                .map(|&name| Drive {
                    root: name.into(),
                    name: name.into(),
                    used: 0,
                    free: None,
                })
                .collect(),
        };
        let before = snapshot(&["removed", "kept"]);
        let remaining = snapshot(&["kept"]);
        let missing = remaining.refreshed_index(Some(&before), 1);
        assert_eq!(missing, None);
        assert_eq!(remaining.choices(missing).len(), 2);
        assert_eq!(remaining.refreshed_index(Some(&before), 2), Some(1));
        assert_eq!(remaining.refreshed_index(Some(&before), 0), Some(0));
        assert_eq!(remaining.refreshed_index(Some(&remaining), -1), None);
        assert_eq!(remaining.refreshed_index(None, 1), None);
        let others = snapshot(&["kept", "new"]);
        assert_eq!(others.refreshed_index(Some(&before), 1), None);
    }
}
