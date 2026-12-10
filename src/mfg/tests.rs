use super::*;
use std::path::Path;

const AMD64: u16 = 0x8664;
const I386: u16 = 0x14c;

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// A stand-in Windows program file (PE32+): one section with the export names and the imports given, padded to size
fn program(
    machine: u16,
    dll: bool,
    exports: &[&str],
    imports: &[(&str, &[&str])],
    size: usize,
) -> Vec<u8> {
    const RAW: usize = 0x200;
    const VA: u32 = 0x1000;
    let rva = |at: usize| VA + at as u32;
    let mut sec = Vec::new();
    let mut export_dir = 0;
    if !exports.is_empty() {
        // (the directory, then the functions' table (right after it: [`empty_slot`]), the names' and the ordinals')
        let n = exports.len();
        let dir = sec.len();
        sec.resize(dir + 40, 0);
        let functions = sec.len();
        sec.resize(functions + 4 * n, 0);
        let table = sec.len();
        sec.resize(table + 4 * n, 0);
        let ordinals = sec.len();
        sec.resize(ordinals + 2 * n, 0);
        for (i, name) in exports.iter().enumerate() {
            let at = sec.len();
            sec.extend_from_slice(name.as_bytes());
            sec.push(0);
            put32(&mut sec, table + 4 * i, rva(at));
            put32(&mut sec, functions + 4 * i, rva(dir) + 0x40 + i as u32);
            sec[ordinals + 2 * i..ordinals + 2 * i + 2].copy_from_slice(&(i as u16).to_le_bytes());
        }
        put32(&mut sec, dir + 20, n as u32);
        put32(&mut sec, dir + 24, n as u32);
        put32(&mut sec, dir + 28, rva(functions));
        put32(&mut sec, dir + 32, rva(table));
        put32(&mut sec, dir + 36, rva(ordinals));
        export_dir = rva(dir);
    }
    let mut import_dir = 0;
    if !imports.is_empty() {
        let dir = sec.len();
        sec.resize(dir + 20 * (imports.len() + 1), 0);
        for (k, (dll_name, names)) in imports.iter().enumerate() {
            let thunks = sec.len();
            sec.resize(thunks + 8 * (names.len() + 1), 0);
            for (j, name) in names.iter().enumerate() {
                let at = sec.len();
                sec.extend_from_slice(&[0, 0]);
                sec.extend_from_slice(name.as_bytes());
                sec.push(0);
                put64(&mut sec, thunks + 8 * j, u64::from(rva(at)));
            }
            let at = sec.len();
            sec.extend_from_slice(dll_name.as_bytes());
            sec.push(0);
            put32(&mut sec, dir + 20 * k, rva(thunks));
            put32(&mut sec, dir + 20 * k + 12, rva(at));
            put32(&mut sec, dir + 20 * k + 16, rva(thunks));
        }
        import_dir = rva(dir);
    }
    let mut file = vec![0u8; RAW];
    file[..2].copy_from_slice(b"MZ");
    put32(&mut file, 0x3c, 0x40);
    file[0x40..0x44].copy_from_slice(b"PE\0\0");
    let coff = 0x44;
    file[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
    file[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
    file[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
    let flags: u16 = 0x0022 | if dll { 0x2000 } else { 0 };
    file[coff + 18..coff + 20].copy_from_slice(&flags.to_le_bytes());
    let optional = coff + 20;
    file[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    put32(&mut file, optional + 108, 16);
    put32(&mut file, optional + 112, export_dir);
    put32(&mut file, optional + 116, 40);
    put32(&mut file, optional + 120, import_dir);
    put32(&mut file, optional + 124, 40);
    let section = optional + 240;
    file[section..section + 5].copy_from_slice(b".data");
    put32(&mut file, section + 8, sec.len() as u32);
    put32(&mut file, section + 12, VA);
    put32(&mut file, section + 16, sec.len() as u32);
    put32(&mut file, section + 20, RAW as u32);
    file.extend_from_slice(&sec);
    if file.len() < size {
        file.resize(size, 0);
    }
    file
}

/// The function slot of export index emptied in a [`program`] with exports: Windows can't resolve that name
fn empty_slot(bytes: &mut [u8], index: usize) {
    let at = 0x200 + 40 + 4 * index;
    bytes[at..at + 4].fill(0);
}

/// A stand-in MFG Unlocker: an x64 DLL exporting what the game needs, a little more, and extra bytes so copies differ
fn unlocker(extra: u8) -> Vec<u8> {
    let mut names: Vec<&str> = GAME_NEEDS.to_vec();
    names.extend(["timeEndPeriod", "timeGetTime"]);
    let mut bytes = program(AMD64, true, &names, &[], 128 << 10);
    let end = bytes.len() - 1;
    bytes[end] = extra;
    bytes
}

/// A stand-in game program importing names from winmm.dll (none: nothing from it)
fn game_program(winmm: Option<&[&str]>) -> Vec<u8> {
    let mut imports: Vec<(&str, &[&str])> = vec![("KERNEL32.dll", &["Sleep"][..])];
    if let Some(names) = winmm {
        imports.push(("WINMM.dll", names));
    }
    program(AMD64, false, &[], &imports, 4096)
}

fn mfg_product(_: &Path) -> Option<Product> {
    Some(Product {
        name: "MFG Unlocker".into(),
        version: [1, 7, 3, 5],
    })
}

/// The official-release stand-in: every file is in the v1.7.3 release's list
fn released(_: &str) -> Official {
    Official::Release("v1.7.3".into())
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn the_reader_finds_exports_and_a_dlls_imports_in_any_case() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dll = temp.path().join("a.dll");
    fs::write(&dll, unlocker(1))?;
    let mut file = pe::Pe::open(&dll)?;
    assert!(file.is_x64_dll());
    let exports = file.exports()?;
    assert!(
        GAME_NEEDS
            .iter()
            .all(|need| exports.iter().any(|e| e == need))
    );
    let exe = temp.path().join("game.exe");
    fs::write(
        &exe,
        game_program(Some(&["timeBeginPeriod", "waveOutOpen"][..])),
    )?;
    let mut file = pe::Pe::open(&exe)?;
    assert!(!file.is_x64_dll(), "a program, not a DLL");
    assert_eq!(
        file.imports_from("winmm.dll")?,
        Some(names(&["timeBeginPeriod", "waveOutOpen"]))
    );
    assert_eq!(file.imports_from("dbghelp.dll")?, None);
    Ok(())
}

#[test]
fn the_reader_refuses_what_is_not_a_whole_pe32_plus_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("x.dll");
    let mut whole = unlocker(1);
    for bytes in [
        b"MZ just text".to_vec(),
        b"not a program at all".to_vec(),
        whole[..0x100].to_vec(),
    ] {
        fs::write(&path, bytes)?;
        let error = pe::Pe::open(&path).err().expect("refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
    // (an export name table pointing past the end is refused, not read)
    whole.truncate(0x200 + 40);
    fs::write(&path, &whole)?;
    let mut file = pe::Pe::open(&path)?;
    assert_eq!(
        file.exports().err().map(|e| e.kind()),
        Some(io::ErrorKind::InvalidData)
    );
    fs::write(&path, program(I386, true, GAME_NEEDS, &[], 4096))?;
    assert!(!pe::Pe::open(&path)?.is_x64_dll(), "a 32-bit DLL");
    Ok(())
}

#[test]
fn an_add_copies_only_mfg_unlocker_new_enough_and_able_to_stand_in_for_winmm() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("Longshot").join("mfg");
    let picked = temp.path().join("MFGUnlocker.dll");
    let other = |_: &Path| {
        Some(Product {
            name: "Something Else".into(),
            version: [9, 0, 0, 0],
        })
    };
    let old = |_: &Path| {
        Some(Product {
            name: "MFG Unlocker".into(),
            version: [1, 7, 2, 9],
        })
    };
    fs::write(&picked, unlocker(1))?;
    let refused = |result: Result<Added, Failure>| match result {
        Err(Failure::Refused(why)) => Some(why),
        _ => None,
    };
    assert_eq!(
        refused(install(&picked, &folder, other, released, None, |_| {})),
        Some(Refusal::NotMfg)
    );
    assert_eq!(
        refused(install(
            &picked,
            &folder,
            |_: &Path| None,
            released,
            None,
            |_| {}
        )),
        Some(Refusal::NotMfg),
        "no version resource"
    );
    assert_eq!(
        refused(install(&picked, &folder, old, released, None, |_| {})),
        Some(Refusal::Old)
    );
    assert_eq!(Refusal::Old.value(), "1.7.3");
    fs::write(
        &picked,
        program(AMD64, true, &GAME_NEEDS[1..], &[], 128 << 10),
    )?;
    assert_eq!(
        refused(install(
            &picked,
            &folder,
            mfg_product,
            released,
            None,
            |_| {}
        )),
        Some(Refusal::Lacks(names(&["timeBeginPeriod"])))
    );
    fs::write(&picked, program(AMD64, false, GAME_NEEDS, &[], 128 << 10))?;
    assert_eq!(
        refused(install(
            &picked,
            &folder,
            mfg_product,
            released,
            None,
            |_| {}
        )),
        Some(Refusal::NotMfg),
        "a program, not a DLL"
    );
    fs::write(&picked, b"tiny")?;
    assert_eq!(
        refused(install(
            &picked,
            &folder,
            mfg_product,
            released,
            None,
            |_| {}
        )),
        Some(Refusal::NotMfg)
    );
    assert_eq!(
        refused(install(
            &temp.path().join("gone.dll"),
            &folder,
            mfg_product,
            released,
            None,
            |_| {}
        )),
        Some(Refusal::Gone)
    );
    assert!(added(&folder).is_none(), "nothing refused is copied");
    // (a good one is copied whole, with its progress, and leaves no temporary file)
    fs::write(&picked, unlocker(1))?;
    let mut last = 0.0;
    let done = install(&picked, &folder, mfg_product, released, None, |share| {
        last = share
    })
    .map_err(|e| io::Error::other(e.to_string()))?;
    assert_eq!(done.how, How::Copied);
    assert_eq!(done.product.version, [1, 7, 3, 5]);
    assert_eq!(done.official, Some(Official::Release("v1.7.3".into())));
    assert_eq!(last, 1.0);
    assert_eq!(fs::read(folder.join(FILE_NAME))?, unlocker(1));
    assert_eq!(fs::read_dir(&folder)?.count(), 1);
    // (the same file again, or the copy itself picked: nothing copied; a newer file replaces the copy)
    let again = install(&picked, &folder, mfg_product, released, None, |_| {})
        .map_err(|e| io::Error::other(e.to_string()))?;
    assert_eq!(again.how, How::AlreadyIn);
    assert_eq!(
        again.official, None,
        "the same file is not asked of GitHub again"
    );
    let itself = install(
        &folder.join(FILE_NAME),
        &folder,
        mfg_product,
        released,
        None,
        |_| {},
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    assert_eq!(itself.how, How::AlreadyIn);
    fs::write(&picked, unlocker(2))?;
    let newer = install(&picked, &folder, mfg_product, released, None, |_| {})
        .map_err(|e| io::Error::other(e.to_string()))?;
    assert_eq!(newer.how, How::Copied);
    assert_eq!(fs::read(folder.join(FILE_NAME))?, unlocker(2));
    assert!(
        fs::read(&picked)? == unlocker(2),
        "the file added from is not touched"
    );
    // (Remove takes the copy and the empty folder; a second Remove finds none)
    assert!(remove(&folder).map_err(|e| io::Error::other(e.to_string()))?);
    assert!(!folder.exists());
    assert!(!remove(&folder).map_err(|e| io::Error::other(e.to_string()))?);
    Ok(())
}

/// A game folder with a program importing the game's winmm names, and the launcher's copy beside it
fn game_and_copy(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let game = root.join("builds").join("default");
    fs::create_dir_all(&game)?;
    fs::write(
        game.join("longshot-game.exe"),
        game_program(Some(GAME_NEEDS)),
    )?;
    let copy = root.join("mfg").join(FILE_NAME);
    fs::create_dir_all(copy.parent().unwrap_or(root))?;
    fs::write(&copy, unlocker(1))?;
    Ok((game, copy))
}

#[test]
fn a_play_places_the_copy_as_winmm_with_the_settings_file_and_takes_them_away_after()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    assert_eq!(fs::read(game.join(PROXY))?, unlocker(1));
    assert_eq!(fs::read_to_string(game.join(SETTINGS))?, SETTINGS_TEXT);
    assert!(game.join(RECORD).is_file());
    // (the next Play finds it in place; a newer copy replaces it, the settings file stays as it is)
    assert_eq!(sync(&game, Some(&copy))?, Placement::Unchanged);
    fs::write(&copy, unlocker(2))?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    assert_eq!(fs::read(game.join(PROXY))?, unlocker(2));
    // (no copy wanted: both of the launcher's files go, with the record; no temporary file is left)
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(PROXY).exists());
    assert!(!game.join(SETTINGS).exists());
    assert!(!game.join(RECORD).exists());
    assert_eq!(sync(&game, None)?, Placement::Nothing);
    let left: Vec<_> = fs::read_dir(&game)?
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left, ["longshot-game.exe"]);
    Ok(())
}

#[test]
fn a_play_never_replaces_or_deletes_the_players_own_files() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    // (a winmm.dll put there by hand: nothing placed, nothing taken)
    fs::write(game.join(PROXY), b"the player's own")?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::NotOurs);
    assert_eq!(sync(&game, None)?, Placement::Nothing);
    assert_eq!(fs::read(game.join(PROXY))?, b"the player's own");
    assert!(!game.join(SETTINGS).exists());
    fs::remove_file(game.join(PROXY))?;
    // (the launcher's copy replaced by the player since, and the settings file changed by MFG Unlocker: both stay)
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    std::thread::sleep(Duration::from_millis(20));
    fs::write(game.join(PROXY), b"replaced by hand")?;
    fs::write(
        game.join(SETTINGS),
        "[Overlay]\r\nFirstLaunchMenuShown=1\r\nToggleKey=45\r\n",
    )?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::NotOurs);
    assert_eq!(sync(&game, None)?, Placement::Nothing);
    assert_eq!(fs::read(game.join(PROXY))?, b"replaced by hand");
    assert!(fs::read_to_string(game.join(SETTINGS))?.contains("ToggleKey=45"));
    assert!(
        !game.join(RECORD).exists(),
        "nothing of the launcher's is left there"
    );
    // (a settings file of the player's before the first Play is kept as it is)
    fs::remove_file(game.join(PROXY))?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    assert!(fs::read_to_string(game.join(SETTINGS))?.contains("ToggleKey=45"));
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(game.join(SETTINGS).is_file());
    Ok(())
}

#[test]
fn a_play_places_nothing_the_game_could_not_start_with() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    // (a newer game imports a winmm name the copy lacks: the copy is taken away, none placed)
    fs::write(
        game.join("longshot-game.exe"),
        game_program(Some(&["timeBeginPeriod", "mciSendStringW"][..])),
    )?;
    assert_eq!(
        sync(&game, Some(&copy))?,
        Placement::Lacks(names(&["mciSendStringW"]))
    );
    assert!(!game.join(PROXY).exists());
    // (a game that imports nothing from winmm would never load it)
    fs::write(game.join("longshot-game.exe"), game_program(None))?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::NotImported);
    assert!(!game.join(PROXY).exists());
    // (an older build's program name works too; a folder with no program is left alone)
    fs::remove_file(game.join("longshot-game.exe"))?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::NoProgram);
    fs::write(game.join("longshot.exe"), game_program(Some(GAME_NEEDS)))?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    Ok(())
}

#[test]
fn a_replace_stopped_half_way_still_knows_the_copy_in_place() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    // (the record as a stopped replace leaves it: the copy in place known only as pending)
    let record = fs::read_to_string(game.join(RECORD))?;
    let pending = record.replace(&format!("{PROXY}="), &format!("{PENDING}{PROXY}="));
    fs::write(game.join(RECORD), pending)?;
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(PROXY).exists());
    Ok(())
}

#[test]
fn removing_the_copy_takes_it_away_from_every_game_folder() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    let other = temp.path().join("builds").join("other");
    fs::create_dir_all(&other)?;
    fs::write(
        other.join("longshot-game.exe"),
        game_program(Some(GAME_NEEDS)),
    )?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    assert_eq!(sync(&other, Some(&copy))?, Placement::Placed);
    let failed = take_away_from(&[game.clone(), other.clone(), temp.path().join("gone")]);
    assert!(failed.is_empty());
    assert!(!game.join(PROXY).exists() && !other.join(PROXY).exists());
    Ok(())
}

#[test]
fn it_is_for_rtx_20_30_and_40_or_an_unknown_gpu() {
    let gpu = |nvidia, name: &str| Gpu {
        nvidia,
        name: Some(name.into()),
    };
    assert!(for_gpus(&[]));
    for name in [
        "NVIDIA GeForce RTX 2080 Ti",
        "NVIDIA GeForce RTX 3070",
        "NVIDIA GeForce RTX 4090",
    ] {
        assert!(for_gpus(&[gpu(true, name)]), "{name}");
    }
    for (nvidia, name) in [
        (true, "NVIDIA GeForce RTX 5090"),
        (true, "NVIDIA GeForce GTX 1080"),
        (false, "AMD Radeon RX 7900 XTX"),
    ] {
        assert!(!for_gpus(&[gpu(nvidia, name)]), "{name}");
    }
    assert!(!for_gpus(&[
        gpu(true, "NVIDIA GeForce RTX 4090"),
        gpu(true, "NVIDIA GeForce RTX 5080")
    ]));
    assert!(
        !offered(false, &[gpu(true, "NVIDIA GeForce RTX 3080")]),
        "Windows only"
    );
}

#[test]
fn versions_and_names_read_as_the_screens_show_them() {
    assert_eq!(version_text([1, 7, 3, 0]), "1.7.3");
    assert_eq!(version_text([1, 7, 3, 5]), "1.7.3.5");
    assert_eq!(names_text(&names(&["a", "b"])), "a, b");
    assert_eq!(names_text(&names(&["a", "b", "c", "d"])), "a, b, c, …");
    assert_eq!(
        lacking(&names(&["timeBeginPeriod"]), &["timebeginperiod"]),
        names(&["timebeginperiod"])
    );
}

#[test]
fn a_file_no_official_release_lists_is_refused_and_one_not_checked_waits_for_the_players_yes()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("mfg");
    let picked = temp.path().join("MFGUnlocker.dll");
    fs::write(&picked, unlocker(1))?;
    let not_listed = install(
        &picked,
        &folder,
        mfg_product,
        |_: &str| Official::NotListed,
        None,
        |_| {},
    );
    assert!(matches!(
        not_listed,
        Err(Failure::Refused(Refusal::NotOfficial))
    ));
    assert!(
        added(&folder).is_none(),
        "a changed or unofficial build is not copied"
    );
    let offline = |_: &str| Official::Unchecked("offline".into());
    let stopped = install(&picked, &folder, mfg_product, offline, None, |_| {});
    let Err(Failure::Unchecked(file)) = stopped else {
        panic!("an unchecked file waits for the player's answer");
    };
    assert_eq!(file.why, "offline");
    assert!(
        added(&folder).is_none(),
        "nothing copied before the player says yes"
    );
    let other = install(
        &picked,
        &folder,
        mfg_product,
        offline,
        Some(&"0".repeat(64)),
        |_| {},
    );
    assert!(
        matches!(other, Err(Failure::Unchecked(_))),
        "a yes counts for the file as it was checked alone"
    );
    let yes = install(
        &picked,
        &folder,
        mfg_product,
        offline,
        Some(&file.sha256),
        |_| {},
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    assert_eq!(yes.how, How::Copied);
    assert_eq!(yes.official, Some(Official::Unchecked("offline".into())));
    assert_eq!(fs::read(folder.join(FILE_NAME))?, unlocker(1));
    Ok(())
}

/// A stand-in for GitHub: the release list and each release's list of hashes, by address; a missing one fails to load
fn github(pages: &[(&str, &str)]) -> impl Fn(&str, Duration) -> anyhow::Result<String> + use<> {
    let pages: Vec<(String, String)> = pages
        .iter()
        .map(|(url, text)| ((*url).to_owned(), (*text).to_owned()))
        .collect();
    move |url: &str, _: Duration| {
        pages
            .iter()
            .find(|(at, _)| at == url)
            .map(|(_, text)| text.clone())
            .ok_or_else(|| anyhow::anyhow!("{url}: not reached"))
    }
}

#[test]
fn the_official_releases_are_read_from_their_lists_of_hashes() {
    let sums = |tag: &str| format!("{RELEASE_FILES}{tag}/{SUMS}");
    let list = format!(
        r#"[{{"tag_name":"v1.7.4","draft":false,"assets":[{{"name":"MFGUnlocker-v1.7.4.zip","browser_download_url":"{RELEASE_FILES}v1.7.4/MFGUnlocker-v1.7.4.zip"}},{{"name":"SHA256SUMS.txt","browser_download_url":"{a}"}}]}},
            {{"tag_name":"v1.7.3","assets":[{{"name":"SHA256SUMS.txt","browser_download_url":"{b}"}}]}},
            {{"tag_name":"draft","draft":true,"assets":[{{"name":"SHA256SUMS.txt","browser_download_url":"{c}"}}]}},
            {{"tag_name":"elsewhere","assets":[{{"name":"SHA256SUMS.txt","browser_download_url":"https://example.com/SHA256SUMS.txt"}}]}}]"#,
        a = sums("v1.7.4"),
        b = sums("v1.7.3"),
        c = sums("draft"),
    );
    let ours = "ae31d1d40ad47c017e7a61c94b40ee828475ebc544bf4a84711c70b7fa46db7c";
    let v174 = format!(
        "{}  MFGUnlocker-v1.7.4.zip\n{}  MFGUnlocker.dll\n",
        "1".repeat(64),
        "2".repeat(64)
    );
    let v173 = format!(
        "{}  MFGUnlocker-v1.7.3.zip\r\n{}  *MFGUnlocker.dll\r\n",
        "3".repeat(64),
        ours.to_ascii_uppercase()
    );
    let draft = format!("{ours}  MFGUnlocker.dll\n");
    let elsewhere = format!("{ours}  MFGUnlocker.dll\n");
    let all = github(&[
        (RELEASES, list.as_str()),
        (sums("v1.7.4").as_str(), v174.as_str()),
        (sums("v1.7.3").as_str(), v173.as_str()),
        (sums("draft").as_str(), draft.as_str()),
        ("https://example.com/SHA256SUMS.txt", elsewhere.as_str()),
    ]);
    // (in either case of hex, a binary-mode name too; a draft's list and one from another place are not read)
    assert_eq!(official(ours, &all), Official::Release("v1.7.3".into()));
    assert_eq!(
        official(&"2".repeat(64), &all),
        Official::Release("v1.7.4".into())
    );
    assert_eq!(
        official(&"3".repeat(64), &all),
        Official::NotListed,
        "the zip's hash is not the DLL's"
    );
    assert_eq!(official(&"9".repeat(64), &all), Official::NotListed);
    // (a release whose list could not be read: not checked, never refused)
    let partly = github(&[
        (RELEASES, list.as_str()),
        (sums("v1.7.4").as_str(), v174.as_str()),
    ]);
    assert!(matches!(
        official(&"9".repeat(64), &partly),
        Official::Unchecked(_)
    ));
    assert_eq!(
        official(&"2".repeat(64), &partly),
        Official::Release("v1.7.4".into())
    );
    // (GitHub not reached, or an answer this launcher can't read: not checked)
    assert!(matches!(
        official(ours, &github(&[])),
        Official::Unchecked(_)
    ));
    assert!(matches!(
        official(ours, &github(&[(RELEASES, "{}")])),
        Official::Unchecked(_)
    ));
    assert!(matches!(
        official(ours, &github(&[(RELEASES, "[]")])),
        Official::Unchecked(_)
    ));
}

#[test]
fn the_test_switch_takes_any_nvidia_gpu() {
    let gpu = |nvidia, name: &str| Gpu {
        nvidia,
        name: Some(name.into()),
    };
    assert!(!for_gpus_with(
        &[gpu(true, "NVIDIA GeForce RTX 5090")],
        false
    ));
    assert!(for_gpus_with(&[gpu(true, "NVIDIA GeForce RTX 5090")], true));
    assert!(for_gpus_with(&[gpu(true, "NVIDIA GeForce GTX 1080")], true));
    assert!(
        !for_gpus_with(&[gpu(false, "AMD Radeon RX 7900 XTX")], true),
        "NVIDIA only"
    );
}

#[test]
#[ignore = "reads GitHub's release list: run it by hand"]
fn githubs_real_release_list_knows_v1_7_3() {
    // (the SHA-256 of v1.7.3's MFGUnlocker.dll, from that release's SHA256SUMS.txt)
    let v173 = "ae31d1d40ad47c017e7a61c94b40ee828475ebc544bf4a84711c70b7fa46db7c";
    assert_eq!(official(v173, &fetch), Official::Release("v1.7.3".into()));
}

#[test]
fn the_release_check_stops_at_its_deadline() {
    let all = github(&[(RELEASES, "[]")]);
    let past = std::time::Instant::now() - Duration::from_secs(1);
    assert!(
        matches!(official_by("a", &all, past), Official::Unchecked(why) if why.contains("time"))
    );
}

#[test]
fn a_name_whose_function_slot_is_empty_is_not_an_export() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dll = temp.path().join("a.dll");
    let mut bytes = unlocker(1);
    empty_slot(&mut bytes, 6);
    fs::write(&dll, &bytes)?;
    let exports = pe::Pe::open(&dll)?.exports()?;
    assert_eq!(lacking(&exports, GAME_NEEDS), names(&[GAME_NEEDS[6]]));
    let folder = temp.path().join("mfg");
    let refused = install(&dll, &folder, mfg_product, released, None, |_| {});
    assert!(matches!(refused, Err(Failure::Refused(Refusal::Lacks(_)))));
    Ok(())
}

#[test]
fn the_launchers_files_are_known_by_their_content() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    // (the same content as a new file, as a copy to another drive makes it: still the launcher's)
    let bytes = fs::read(game.join(PROXY))?;
    fs::remove_file(game.join(PROXY))?;
    fs::write(game.join(PROXY), &bytes)?;
    let settings = fs::read(game.join(SETTINGS))?;
    fs::remove_file(game.join(SETTINGS))?;
    fs::write(game.join(SETTINGS), &settings)?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Unchanged);
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(PROXY).exists() && !game.join(SETTINGS).exists());
    // (other content of the same length, even with the same file and time: the player's)
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    let mut edited = fs::read(game.join(PROXY))?;
    let last = edited.len() - 1;
    edited[last] ^= 0xff;
    let when = fs::metadata(game.join(PROXY))?.modified()?;
    fs::OpenOptions::new()
        .write(true)
        .open(game.join(PROXY))?
        .write_all(&edited)?;
    fs::OpenOptions::new()
        .write(true)
        .open(game.join(PROXY))?
        .set_modified(when)?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::NotOurs);
    assert_eq!(fs::read(game.join(PROXY))?, edited, "never replaced");
    assert_eq!(
        sync(&game, None)?,
        Placement::TakenAway,
        "its settings file alone goes"
    );
    assert_eq!(fs::read(game.join(PROXY))?, edited, "never deleted");
    Ok(())
}

#[test]
fn a_settings_file_put_there_half_way_is_still_known() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    let record = fs::read_to_string(game.join(RECORD))?;
    let pending = record.replace(&format!("{SETTINGS}="), &format!("{PENDING}{SETTINGS}="));
    assert_ne!(pending, record);
    fs::write(game.join(RECORD), pending)?;
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(SETTINGS).exists() && !game.join(PROXY).exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_delete_that_fails_keeps_the_record_so_the_next_try_takes_it() -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    {
        // (held as a running game holds it: no delete allowed)
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(game.join(PROXY))?;
        assert!(sync(&game, None).is_err());
        assert!(game.join(PROXY).exists());
    }
    assert_eq!(
        placed_in(std::slice::from_ref(&game)),
        std::slice::from_ref(&game),
        "still known"
    );
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(PROXY).exists());
    assert!(placed_in(&[game]).is_empty());
    Ok(())
}

/// path held open with no sharing at all, as a program that locks a file: it can't be read, written or deleted
#[cfg(windows)]
fn locked(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new().read(true).share_mode(0).open(path)
}

#[cfg(windows)]
#[test]
fn a_settings_file_that_cant_be_read_never_keeps_the_copy_in_place() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    {
        let _held = locked(&game.join(SETTINGS))?;
        assert!(sync(&game, None).is_err(), "the settings file's read fails");
        assert!(!game.join(PROXY).exists(), "the copy goes all the same");
        assert!(game.join(SETTINGS).exists());
    }
    // (its entry stayed: the next try takes it away)
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(SETTINGS).exists() && !game.join(RECORD).exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn a_settings_file_not_the_launchers_is_never_read() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (game, copy) = game_and_copy(temp.path())?;
    fs::write(game.join(SETTINGS), b"[Overlay]\r\nToggleKey=45\r\n")?;
    let _held = locked(&game.join(SETTINGS))?;
    assert_eq!(sync(&game, Some(&copy))?, Placement::Placed);
    assert!(game.join(PROXY).exists());
    assert_eq!(sync(&game, None)?, Placement::TakenAway);
    assert!(!game.join(PROXY).exists() && game.join(SETTINGS).exists());
    Ok(())
}
