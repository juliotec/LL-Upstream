use super::{ENTRIES, Problem, archive::Output, io_problem, room, shown};
use rar_reader::{Archive, Error, HostOs, Limits, Unsupported};
use std::{fs::File, io::BufReader};

pub(super) fn unpack(input: File, output: &mut Output<'_>) -> Result<(), Problem> {
    let path = output.source;
    let name = shown(path);
    let mut limits = Limits::default();
    // (no byte limit of the launcher's own: room on the disk, each entry held to its declared size)
    limits.max_entry_size = u64::MAX;
    limits.max_total_size = u64::MAX;
    limits.max_entries = ENTRIES as u32;
    // (no ratio limit of its own, in effect, as solid archives' entries pack to little: the total is held to the room
    // on the disk, each entry to its declared size, which is what bounds a bomb)
    limits.max_ratio = u64::MAX;
    limits.max_volumes = 1;
    limits.sfx_search = 0;
    let failure = |error| match error {
        Error::Unsupported(Unsupported::EncryptedData | Unsupported::EncryptedHeaders) => {
            Problem::Password(name.clone())
        }
        Error::Limit(_) => Problem::TooMany(name.clone()),
        Error::Io(error) | Error::Output(error) => io_problem(path, &error),
        _ => Problem::UnreadableArchive(name.clone()),
    };
    let mut archive = Archive::with_limits(BufReader::new(input), limits).map_err(failure)?;
    // (the sizes the entries declare, refused together before any file is made)
    room(
        path,
        &output.payload,
        archive
            .entries()
            .iter()
            .fold(0u64, |sum, entry| sum.saturating_add(entry.size)),
    )?;
    for index in 0..archive.entries().len() {
        let entry = &archive.entries()[index];
        if entry.encrypted {
            return Err(Problem::Password(name));
        }
        if entry.is_link()
            || (entry.host_os == HostOs::Unix
                && !matches!(entry.attributes & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err(Problem::Unsafe(name));
        }
        let size = entry.size;
        if let Some(mut file) = output.entry(&entry.name, entry.is_dir())?
            && archive.extract(index, &mut file).map_err(failure)? != size
        {
            return Err(Problem::UnreadableArchive(name));
        }
    }
    Ok(())
}
