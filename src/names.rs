//! Gives downloaded files their real names when a post was made with scrambled ones.
//! The par2 files of a post list every file with its real name and the MD5 of its first 16 kB, so
//! a file is recognised by its content. This needs no par2 program and no full verify.
//! What is still without an extension afterwards gets one from the first bytes of the file.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use md5::{Digest, Md5};

use crate::postprocess::{extension, files_in};
use crate::settings::safe_name;
use crate::usenet::nzb;

const MAGIC: &[u8; 8] = b"PAR2\0PKT";
const FILE_DESCRIPTION: &[u8; 16] = b"PAR 2.0\0FileDesc";
const RECOVERY_SLICE: &[u8; 16] = b"PAR 2.0\0RecvSlic";
/// Packet header: magic, length, MD5 of the packet, recovery set id, type.
const HEADER: usize = 64;
/// A file description without the name: file id, MD5, MD5 of the first 16 kB, length.
const DESCRIPTION: usize = 56;
/// par2 hashes this much of the start of each file.
const HEAD: u64 = 16 * 1024;

/// What one par2 file says.
struct Par2 {
    set: [u8; 16],
    /// How many recovery blocks it carries; none in the small index file.
    recovery: u32,
    /// The files it describes: MD5 of the first 16 kB, length, real name.
    files: Vec<([u8; 16], u64, String)>,
}

/// Reads the packets of a par2 file, whatever its name is. None when it is not one.
fn read_par2(path: &Path) -> Option<Par2> {
    let mut file = File::open(path).ok()?;
    let mut found: Option<Par2> = None;
    let mut header = [0u8; HEADER];
    while file.read_exact(&mut header).is_ok() && &header[..8] == MAGIC {
        let length = u64::from_le_bytes(header[8..16].try_into().ok()?);
        let Some(body) = length.checked_sub(HEADER as u64) else {
            break;
        };
        let par2 = found.get_or_insert_with(|| Par2 {
            set: header[32..48].try_into().unwrap_or_default(),
            recovery: 0,
            files: Vec::new(),
        });
        let kind = &header[48..64];
        if kind == FILE_DESCRIPTION
            && (DESCRIPTION as u64..=DESCRIPTION as u64 + 4096).contains(&body)
        {
            let mut packet = vec![0u8; body as usize];
            if file.read_exact(&mut packet).is_err() {
                break;
            }
            let head: [u8; 16] = packet[32..48].try_into().ok()?;
            let size = u64::from_le_bytes(packet[48..56].try_into().ok()?);
            let name = String::from_utf8_lossy(&packet[DESCRIPTION..]);
            // A name can carry a folder; only the file's own name is used.
            let name = name.trim_end_matches('\0').replace('\\', "/");
            let name = name.rsplit('/').next().unwrap_or_default().trim();
            if !name.is_empty() {
                par2.files.push((head, size, safe_name(name)));
            }
            continue;
        }
        if kind == RECOVERY_SLICE {
            par2.recovery += 1;
        }
        if file.seek(SeekFrom::Current(body as i64)).is_err() {
            break;
        }
    }
    found
}

/// The MD5 of the first 16 kB of a file.
fn head_md5(path: &Path) -> io::Result<[u8; 16]> {
    let mut head = Vec::with_capacity(HEAD as usize);
    File::open(path)?.take(HEAD).read_to_end(&mut head)?;
    Ok(Md5::digest(&head).into())
}

/// The extension that fits the first bytes of a file.
fn sniff(path: &Path) -> Option<&'static str> {
    let mut start = Vec::with_capacity(512);
    File::open(path)
        .ok()?
        .take(512)
        .read_to_end(&mut start)
        .ok()?;
    let at = |offset: usize, bytes: &[u8]| start.get(offset..offset + bytes.len()) == Some(bytes);
    if at(0, &[0x1A, 0x45, 0xDF, 0xA3]) {
        Some("mkv")
    } else if at(4, b"ftyp") {
        Some("mp4")
    } else if at(0, b"RIFF") && at(8, b"AVI ") {
        Some("avi")
    } else if at(0, b"G") && at(188, b"G") && at(376, b"G") {
        Some("ts")
    } else if at(0, b"Rar!\x1a\x07") {
        Some("rar")
    } else if at(0, &[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C]) {
        Some("7z")
    } else if at(0, b"PK\x03\x04") {
        Some("zip")
    } else {
        None
    }
}

/// Renames inside `dir` when the new name is free. Says whether it did.
fn rename(dir: &Path, from: &str, to: &str) -> bool {
    from != to && !dir.join(to).exists() && std::fs::rename(dir.join(from), dir.join(to)).is_ok()
}

/// Gives the files in `dir` their real names. Returns how many files were renamed.
pub fn restore(dir: &Path) -> u32 {
    let mut renamed = 0;
    let mut pars: Vec<(String, Par2)> = Vec::new();
    let mut others: Vec<String> = Vec::new();
    for name in files_in(dir) {
        match read_par2(&dir.join(&name)) {
            Some(par2) => pars.push((name, par2)),
            None => others.push(name),
        }
    }

    // Real names by content. Two different names for the same content: nobody can tell, so neither.
    let mut real: HashMap<([u8; 16], u64), Option<&str>> = HashMap::new();
    for (head, size, name) in pars.iter().flat_map(|(_, par2)| &par2.files) {
        real.entry((*head, *size))
            .and_modify(|known| {
                if *known != Some(name.as_str()) {
                    *known = None;
                }
            })
            .or_insert(Some(name));
    }
    let sizes: HashSet<u64> = real.keys().map(|(_, size)| *size).collect();
    for name in &mut others {
        let path = dir.join(name.as_str());
        let Some(size) = path.metadata().ok().map(|meta| meta.len()) else {
            continue;
        };
        if !sizes.contains(&size) {
            continue;
        }
        let Ok(head) = head_md5(&path) else {
            continue;
        };
        if let Some(Some(wanted)) = real.get(&(head, size))
            && rename(dir, name, wanted)
        {
            *name = wanted.to_string();
            renamed += 1;
        }
    }

    // Scrambled par2 files become one set that par2 finds by itself: `set.par2`, `set.vol000+02.par2`.
    pars.sort_by_key(|(_, par2)| (par2.set, par2.recovery));
    let mut taken: HashMap<[u8; 16], u32> = HashMap::new();
    for (name, par2) in pars.iter().filter(|(name, _)| !nzb::is_par2(name)) {
        let set: String = par2.set[..4].iter().map(|b| format!("{b:02x}")).collect();
        let mut wanted = format!("{set}.par2");
        if par2.recovery > 0 || dir.join(&wanted).exists() {
            let first = taken.entry(par2.set).or_default();
            wanted = format!("{set}.vol{:03}+{:02}.par2", *first, par2.recovery);
            *first += par2.recovery.max(1);
        }
        if rename(dir, name, &wanted) {
            renamed += 1;
        }
    }

    // No par2 file knew these: the content says what kind of file it is.
    let nameless: Vec<(&String, &'static str)> = others
        .iter()
        .filter(|name| extension(name).is_none())
        .filter_map(|name| Some((name, sniff(&dir.join(name))?)))
        .collect();
    // The volumes of a RAR set need names in the right order, which the first bytes do not tell.
    let rars = nameless.iter().filter(|(_, kind)| *kind == "rar").count();
    for (name, kind) in nameless {
        if (kind != "rar" || rars == 1) && rename(dir, name, &format!("{name}.{kind}")) {
            renamed += 1;
        }
    }
    renamed
}
