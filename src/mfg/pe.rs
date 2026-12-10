//! The little of a 64-bit Windows program file (PE32+) the launcher reads for MFG Unlocker: whether it is an x64 DLL, the
//! names it exports, and the names a program imports from one DLL. Read in place, a header or a table at a time (the game's
//! program is near 1 GB), and bounded: a damaged file is refused, never trusted, and never read past its end.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

const MACHINE_AMD64: u16 = 0x8664;
const FILE_DLL: u16 = 0x2000;
const PE32_PLUS: u16 = 0x20b;
/// More sections than a linker makes: a file with more is not read
const MOST_SECTIONS: u16 = 96;
/// More names than any DLL exports, or a program imports from one DLL
const MOST_NAMES: u32 = 1 << 16;
/// More DLLs than a program imports
const MOST_DLLS: u32 = 4096;
/// A longer name is not one
const LONGEST_NAME: usize = 512;
const EXPORTS: usize = 0;
const IMPORTS: usize = 1;

fn damaged() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "not a 64-bit Windows program file",
    )
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap_or_default())
}

/// A section: where its bytes are in memory (RVA) and in the file
struct Section {
    address: u32,
    offset: u32,
    stored: u32,
}

/// An open PE32+ file, its headers read
pub(crate) struct Pe {
    file: File,
    length: u64,
    machine: u16,
    characteristics: u16,
    sections: Vec<Section>,
    /// The data directories' RVA and size, as many as the file has (16 at most)
    directories: Vec<(u32, u32)>,
}

impl Pe {
    /// path's headers: refused (InvalidData) when it is not a PE32+ file
    pub(crate) fn open(path: &Path) -> io::Result<Pe> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut dos = [0u8; 64];
        read_at(&mut file, length, 0, &mut dos)?;
        if &dos[..2] != b"MZ" {
            return Err(damaged());
        }
        let at = u64::from(u32_at(&dos, 0x3c));
        // ("PE\0\0", then the COFF header)
        let mut head = [0u8; 24];
        read_at(&mut file, length, at, &mut head)?;
        if &head[..4] != b"PE\0\0" {
            return Err(damaged());
        }
        let machine = u16_at(&head, 4);
        let count = u16_at(&head, 6);
        let optional = u16_at(&head, 20);
        let characteristics = u16_at(&head, 22);
        if count > MOST_SECTIONS || optional < 112 {
            return Err(damaged());
        }
        let mut header = vec![0u8; usize::from(optional)];
        read_at(&mut file, length, at + 24, &mut header)?;
        if u16_at(&header, 0) != PE32_PLUS {
            return Err(damaged());
        }
        let listed = (u32_at(&header, 108) as usize).min(16);
        if 112 + listed * 8 > header.len() {
            return Err(damaged());
        }
        let directories = (0..listed)
            .map(|i| (u32_at(&header, 112 + i * 8), u32_at(&header, 116 + i * 8)))
            .collect();
        let mut table = vec![0u8; usize::from(count) * 40];
        read_at(&mut file, length, at + 24 + u64::from(optional), &mut table)?;
        let sections = table
            .as_chunks::<40>()
            .0
            .iter()
            .map(|s| Section {
                address: u32_at(s, 12),
                stored: u32_at(s, 16),
                offset: u32_at(s, 20),
            })
            .collect();
        Ok(Pe {
            file,
            length,
            machine,
            characteristics,
            sections,
            directories,
        })
    }

    /// A DLL for 64-bit x86 Windows
    pub(crate) fn is_x64_dll(&self) -> bool {
        self.machine == MACHINE_AMD64 && self.characteristics & FILE_DLL != 0
    }

    fn directory(&self, index: usize) -> Option<u32> {
        self.directories
            .get(index)
            .map(|&(address, _)| address)
            .filter(|&address| address != 0)
    }

    /// Where the byte at RVA address is in the file: within the bytes a section stores in the file, or an error
    fn offset(&self, address: u32) -> io::Result<u64> {
        self.sections
            .iter()
            .find_map(|s| {
                let into = address.checked_sub(s.address)?;
                (into < s.stored).then(|| u64::from(s.offset) + u64::from(into))
            })
            .ok_or_else(damaged)
    }

    fn read(&mut self, address: u32, into: &mut [u8]) -> io::Result<()> {
        let at = self.offset(address)?;
        read_at(&mut self.file, self.length, at, into)
    }

    /// The NUL-ended ASCII name at RVA address
    fn name(&mut self, address: u32) -> io::Result<String> {
        let at = self.offset(address)?;
        let mut bytes = vec![0u8; LONGEST_NAME.min((self.length.saturating_sub(at)) as usize)];
        read_at(&mut self.file, self.length, at, &mut bytes)?;
        let end = bytes.iter().position(|&b| b == 0).ok_or_else(damaged)?;
        bytes.truncate(end);
        if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_graphic()) {
            return Err(damaged());
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The names the file exports that resolve to a function: each name's ordinal within the functions' table, and its
    /// slot there not empty, as Windows' loader resolves them (a forwarder's slot names another DLL's export: it counts).
    /// None: it exports nothing, or by ordinal only
    pub(crate) fn exports(&mut self) -> io::Result<Vec<String>> {
        let Some(address) = self.directory(EXPORTS) else {
            return Ok(Vec::new());
        };
        let mut directory = [0u8; 40];
        self.read(address, &mut directory)?;
        let functions = u32_at(&directory, 20);
        let count = u32_at(&directory, 24);
        if count > MOST_NAMES || functions > MOST_NAMES {
            return Err(damaged());
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut slots = vec![0u8; functions as usize * 4];
        if functions > 0 {
            self.read(u32_at(&directory, 28), &mut slots)?;
        }
        let mut names = vec![0u8; count as usize * 4];
        self.read(u32_at(&directory, 32), &mut names)?;
        let mut ordinals = vec![0u8; count as usize * 2];
        self.read(u32_at(&directory, 36), &mut ordinals)?;
        let slots = slots.as_chunks::<4>().0;
        let mut found = Vec::new();
        for (&name, &ordinal) in names
            .as_chunks::<4>()
            .0
            .iter()
            .zip(ordinals.as_chunks::<2>().0)
        {
            let resolves = slots
                .get(usize::from(u16::from_le_bytes(ordinal)))
                .is_some_and(|&slot| u32::from_le_bytes(slot) != 0);
            if resolves {
                found.push(self.name(u32::from_le_bytes(name))?);
            }
        }
        Ok(found)
    }

    /// The names the file imports from dll (matched in any case; an import by ordinal as `#n`); none when it imports
    /// nothing from it
    pub(crate) fn imports_from(&mut self, dll: &str) -> io::Result<Option<Vec<String>>> {
        let Some(address) = self.directory(IMPORTS) else {
            return Ok(None);
        };
        let mut found: Option<Vec<String>> = None;
        for index in 0..MOST_DLLS {
            let mut entry = [0u8; 20];
            let at = address.checked_add(index * 20).ok_or_else(damaged)?;
            self.read(at, &mut entry)?;
            if entry == [0u8; 20] {
                return Ok(found);
            }
            if !self.name(u32_at(&entry, 12))?.eq_ignore_ascii_case(dll) {
                continue;
            }
            // (the names' table, else the addresses' table, which holds the same before the loader binds it)
            let thunks = match u32_at(&entry, 0) {
                0 => u32_at(&entry, 16),
                names => names,
            };
            let names = found.get_or_insert_with(Vec::new);
            for slot in 0..MOST_NAMES {
                let mut thunk = [0u8; 8];
                let at = thunks.checked_add(slot * 8).ok_or_else(damaged)?;
                self.read(at, &mut thunk)?;
                let value = u64::from_le_bytes(thunk);
                if value == 0 {
                    break;
                }
                if value & (1 << 63) != 0 {
                    names.push(format!("#{}", value & 0xffff));
                } else {
                    // (a hint, two bytes, before the name)
                    let hint = u32::try_from(value).map_err(|_| damaged())?;
                    names.push(self.name(hint.checked_add(2).ok_or_else(damaged)?)?);
                }
            }
        }
        Err(damaged())
    }
}

/// into filled from offset at of file, which is length bytes long: an error, never a short read, past its end
fn read_at(file: &mut File, length: u64, at: u64, into: &mut [u8]) -> io::Result<()> {
    if at
        .checked_add(into.len() as u64)
        .is_none_or(|end| end > length)
    {
        return Err(damaged());
    }
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(into)
}
