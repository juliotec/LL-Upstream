//! RAR and 7z archives made here, byte by byte (RAR 4, stored) or with the 7z writer: what a hostile mod download could
//! hold is refused before anything leaves the staging folder.
use super::super::{ENTRIES, Found, Problem, room};
use super::StagedArchive;
use std::path::Path;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A RAR 4 block: its header's CRC (the low half of a CRC-32 over the rest of the header) put in front.
fn block(header: &[u8]) -> Vec<u8> {
    let mut out = (crc32(header) as u16).to_le_bytes().to_vec();
    out.extend_from_slice(header);
    out
}

struct RarEntry<'a> {
    name: &'a str,
    data: &'a [u8],
    /// 3: Unix, 2: Windows.
    host: u8,
    attributes: u32,
    directory: bool,
    /// The size the header claims (the data's own when `None`).
    declared: Option<u32>,
}

impl<'a> RarEntry<'a> {
    fn file(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name,
            data,
            host: 3,
            attributes: 0o100644,
            directory: false,
            declared: None,
        }
    }
}

/// A RAR 4 archive of stored entries.
fn rar4(entries: &[RarEntry<'_>]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x00".to_vec();
    out.extend(block(&[0x73, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0]));
    for entry in entries {
        let flags: u16 = 0x8000 | if entry.directory { 0x00E0 } else { 0 };
        let name = entry.name.as_bytes();
        let mut header = vec![0x74];
        header.extend(flags.to_le_bytes());
        header.extend((32 + name.len() as u16).to_le_bytes());
        header.extend((entry.data.len() as u32).to_le_bytes());
        header.extend(
            entry
                .declared
                .unwrap_or(entry.data.len() as u32)
                .to_le_bytes(),
        );
        header.push(entry.host);
        header.extend(crc32(entry.data).to_le_bytes());
        header.extend(0x5A21_0000u32.to_le_bytes());
        header.push(20);
        header.push(0x30);
        header.extend((name.len() as u16).to_le_bytes());
        header.extend(entry.attributes.to_le_bytes());
        header.extend(name);
        out.extend(block(&header));
        out.extend(entry.data);
    }
    out.extend(block(&[0x7B, 0x00, 0x40, 7, 0]));
    out
}

/// A 7z archive of `(name, data)` entries, each changed by `edit` before it is written.
fn sevenz(entries: &[(&str, &[u8])], edit: impl Fn(&mut sevenz_rust2::ArchiveEntry)) -> Vec<u8> {
    let mut writer = sevenz_rust2::ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    for (name, data) in entries {
        let mut entry = sevenz_rust2::ArchiveEntry::new_file(name);
        edit(&mut entry);
        writer.push_archive_entry(entry, Some(*data)).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// The archive `bytes` saved as `name` and staged as a download is.
fn stage(name: &str, bytes: &[u8]) -> (tempfile::TempDir, Result<Found, Problem>) {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    let (profile, scratch) = (home.path().join("profile"), home.path().join("scratch"));
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let found = StagedArchive::for_path(&path)
        .unwrap()
        .unpack(&path, &profile, &scratch)
        .map(|picked| picked.found);
    (home, found)
}

/// Nothing was written outside the staging folder.
fn contained(home: &Path) {
    for entry in std::fs::read_dir(home).unwrap().flatten() {
        let name = entry.file_name();
        assert!(
            ["profile", "scratch", "mod.rar", "mod.7z"].contains(&name.to_str().unwrap()),
            "{name:?}"
        );
    }
}

fn unsafe_archive(found: &Result<Found, Problem>) -> bool {
    matches!(found, Err(Problem::Unsafe(_)))
}

#[test]
fn a_rar_of_an_emulator_mod_is_staged_for_its_review() {
    let (_home, found) = stage(
        "mod.rar",
        &rar4(&[RarEntry::file("Sprint/romfs/a.bin", b"data")]),
    );
    assert!(matches!(found, Ok(Found::Import { .. })), "{found:?}");
}

#[test]
fn a_rar_that_escapes_links_or_repeats_a_name_is_refused() {
    for name in [
        "../escape/romfs/a.bin",
        "/abs/romfs/a.bin",
        "C:/romfs/a.bin",
        "a/../../b",
    ] {
        let (home, found) = stage("mod.rar", &rar4(&[RarEntry::file(name, b"data")]));
        assert!(unsafe_archive(&found), "{name}: {found:?}");
        contained(home.path());
    }
    // (a Unix symlink, and a device)
    for kind in [0o120777, 0o020644] {
        let entry = RarEntry {
            attributes: kind,
            ..RarEntry::file("Sprint/romfs/link", b"/etc/passwd")
        };
        let (_home, found) = stage("mod.rar", &rar4(&[entry]));
        assert!(unsafe_archive(&found), "{kind:o}: {found:?}");
    }
    // (two names that are one file on Windows or macOS)
    let (_home, found) = stage(
        "mod.rar",
        &rar4(&[
            RarEntry::file("Sprint/romfs/A.bin", b"one"),
            RarEntry::file("Sprint/romfs/a.bin", b"two"),
        ]),
    );
    assert!(unsafe_archive(&found), "{found:?}");
    // (a Windows-made archive keeps its own attributes)
    let entry = RarEntry {
        host: 2,
        attributes: 0x20,
        ..RarEntry::file("Sprint/romfs/a.bin", b"data")
    };
    assert!(stage("mod.rar", &rar4(&[entry])).1.is_ok());
    let directory = RarEntry {
        directory: true,
        attributes: 0o040755,
        ..RarEntry::file("Sprint/romfs", b"")
    };
    let (_home, found) = stage(
        "mod.rar",
        &rar4(&[directory, RarEntry::file("Sprint/romfs/a.bin", b"data")]),
    );
    assert!(found.is_ok(), "{found:?}");
}

#[test]
fn a_rar_larger_than_the_disk_or_its_declared_sizes_is_refused() {
    // (five entries each declaring 4 GiB, holding 4 bytes: refused for want of room, or when one is not its size)
    let names: Vec<String> = (0..5).map(|n| format!("Sprint/romfs/{n}.bin")).collect();
    let entries: Vec<RarEntry> = names
        .iter()
        .map(|n| RarEntry {
            declared: Some(u32::MAX - 1),
            ..RarEntry::file(n, b"data")
        })
        .collect();
    // (a disk with a few bytes free: refused for want of room, before any payload file is made)
    super::super::FREE.with(|free| free.set(Some(1024)));
    let (home, found) = stage("mod.rar", &rar4(&entries));
    super::super::FREE.with(|free| free.set(None));
    assert!(matches!(found, Err(Problem::NoSpace(_))), "{found:?}");
    assert!(
        walkdir(&home.path().join("scratch"))
            .iter()
            .all(|p| !p.ends_with(".bin")),
        "a payload file was made"
    );
    drop(home);
    // (room enough: refused when an entry is not its declared size)
    super::super::FREE.with(|free| free.set(Some(u64::MAX)));
    let (home, found) = stage("mod.rar", &rar4(&entries));
    super::super::FREE.with(|free| free.set(None));
    assert!(
        matches!(
            found,
            Err(Problem::UnreadableArchive(_) | Problem::Damaged(_))
        ),
        "{found:?}"
    );
    drop(home);
    // (more than any disk holds)
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        room(dir.path(), dir.path(), u64::MAX),
        Err(Problem::NoSpace(_))
    ));
    assert!(room(dir.path(), dir.path(), 1).is_ok());
}

#[test]
fn a_7z_of_an_emulator_mod_is_staged_for_its_review() {
    let (_home, found) = stage(
        "mod.7z",
        &sevenz(&[("Sprint/romfs/a.bin", b"data")], |_| {}),
    );
    assert!(matches!(found, Ok(Found::Import { .. })), "{found:?}");
}

#[test]
fn a_7z_that_escapes_links_or_repeats_a_name_is_refused() {
    for name in [
        "../escape/romfs/a.bin",
        "/abs/romfs/a.bin",
        "C:/romfs/a.bin",
    ] {
        let (home, found) = stage("mod.7z", &sevenz(&[(name, b"data")], |_| {}));
        assert!(unsafe_archive(&found), "{name}: {found:?}");
        contained(home.path());
    }
    // (a Unix symlink in the high bits, and a Windows reparse point)
    for attributes in [0x8000 | (0o120777 << 16), 0x400] {
        let archive = sevenz(&[("Sprint/romfs/link", b"/etc/passwd")], |entry| {
            entry.has_windows_attributes = true;
            entry.windows_attributes = attributes;
        });
        let (_home, found) = stage("mod.7z", &archive);
        assert!(unsafe_archive(&found), "{attributes:x}: {found:?}");
    }
    let archive = sevenz(
        &[
            ("Sprint/romfs/A.bin", b"one"),
            ("Sprint/romfs/a.bin", b"two"),
        ],
        |_| {},
    );
    let (_home, found) = stage("mod.7z", &archive);
    assert!(unsafe_archive(&found), "{found:?}");
}

#[test]
fn a_7z_of_more_entries_than_a_mod_may_have_is_refused() {
    let names: Vec<String> = (0..=ENTRIES).map(|n| format!("Sprint/romfs/{n}")).collect();
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
    let (home, found) = stage("mod.7z", &sevenz(&entries, |_| {}));
    assert!(matches!(found, Err(Problem::TooMany(_))), "{found:?}");
    assert!(!home.path().join("scratch/mod/Sprint").exists());
}

/// Every file under `dir`, as a path string.
fn walkdir(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                stack.push(entry.path());
            } else {
                found.push(entry.path().to_string_lossy().into_owned());
            }
        }
    }
    found
}
