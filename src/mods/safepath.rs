//! Opening an archive somebody else gave us, without trusting it.
//!
//! A zip file is a list of names and bytes chosen by a stranger. The names are the danger:
//! `../../etc/passwd` and a symlink pointing outside the directory are both ordinary zip
//! entries. So every name is checked before anything is written, sizes are checked before
//! they are decompressed, and the total is counted as it goes rather than trusted from the
//! header — a "zip bomb" lies about its size.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// What an archive is allowed to contain.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Refuse before reading anything if there are more entries than this.
    pub max_files: u64,
    /// The biggest single file we will write.
    pub max_file_bytes: u64,
    /// The biggest total, counted as we decompress rather than believed from the header.
    pub max_total_bytes: u64,
    /// Lowercase extensions we accept, without the dot. Anything else is refused — a map
    /// archive that turns out to contain a `.sh` is not a map archive.
    pub allow_ext: Vec<String>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_files: 500,
            max_file_bytes: 200 * 1024 * 1024,
            max_total_bytes: 400 * 1024 * 1024,
            // The things a Source engine map or a SourceMod add-on is actually made of.
            // Anything else — `.sh`, `.py`, `.exe` — has no business being in one of these
            // archives, which is the point of the list.
            allow_ext: vec![
                "bsp".into(),
                "nav".into(),
                "mdl".into(),
                "vvd".into(),
                "vtx".into(),
                "phy".into(),
                "ani".into(),
                "vmt".into(),
                "vtf".into(),
                "spr".into(),
                "png".into(),
                "jpg".into(),
                "tga".into(),
                "wav".into(),
                "mp3".into(),
                "txt".into(),
                "cfg".into(),
                "kv".into(),
                "res".into(),
                "list".into(),
                "ini".into(),
                "json".into(),
                "smx".into(),
                "so".into(),
            ],
        }
    }
}

/// One file we actually wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path inside the destination, with forward slashes on every platform.
    pub relpath: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Join `inner` onto `root` and refuse anything that would land outside it.
pub fn safe_join(root: &Path, inner: &str) -> Result<PathBuf> {
    if inner.is_empty() {
        return Err(Error::invalid("an entry in the archive had no name"));
    }
    if inner.contains('\\') {
        return Err(Error::invalid(format!(
            "{inner:?} uses backslashes; a zip entry should use /"
        )));
    }
    if inner.starts_with('/') {
        return Err(Error::invalid(format!(
            "{inner:?} is an absolute path — that is not inside the folder we are unpacking \
             into"
        )));
    }
    if Path::new(inner).is_absolute() {
        return Err(Error::invalid(format!("{inner:?} is an absolute path")));
    }
    let mut out = root.to_path_buf();
    for part in Path::new(inner).components() {
        match part {
            Component::Normal(name) => out.push(name),
            // "." is harmless but pointless; everything else is a way out.
            Component::CurDir => {}
            _ => {
                return Err(Error::invalid(format!(
                    "{inner:?} tries to climb out of the folder we are unpacking into"
                )));
            }
        }
    }
    if out == root {
        return Err(Error::invalid(
            "an entry in the archive pointed at the folder itself",
        ));
    }
    Ok(out)
}

fn extension_ok(path: &str, limits: &Limits) -> bool {
    match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some(ext) => limits
            .allow_ext
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(ext)),
        // A file with no extension is refused: there is no legitimate reason in a map or
        // plugin archive, and it is a favourite hiding place.
        None => false,
    }
}

/// Unpack `archive` into `dest`, checking every entry first.
///
/// Nothing is written until the entry has passed every check, and the byte count is what we
/// actually read, not what the header claimed.
pub fn extract_zip(archive: &Path, dest: &Path, limits: &Limits) -> Result<Vec<Entry>> {
    let file = File::open(archive)
        .map_err(|e| Error::Io(e).context(format!("could not open {}", archive.display())))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| Error::invalid(format!("that is not a zip file I can read: {e}")))?;

    if (zip.len() as u64) > limits.max_files {
        return Err(Error::invalid(format!(
            "that archive has {} files and the limit is {}",
            zip.len(),
            limits.max_files
        )));
    }
    std::fs::create_dir_all(dest)
        .map_err(|e| Error::Io(e).context(format!("could not create {}", dest.display())))?;

    let mut written: u64 = 0;
    let mut entries = Vec::new();

    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| Error::invalid(format!("the archive is damaged: {e}")))?;
        let name = entry
            .enclosed_name()
            .ok_or_else(|| Error::invalid("an entry in the archive has an unsafe name"))?;
        let name = name.to_string_lossy().to_string();

        if entry.is_symlink() {
            return Err(Error::invalid(format!(
                "{name:?} is a symbolic link — an archive is not allowed to create one, \
                 because it could point anywhere on the machine"
            )));
        }
        if entry.is_dir() {
            continue;
        }
        let target = safe_join(dest, &name)?;
        if !extension_ok(&name, limits) {
            return Err(Error::invalid(format!(
                "{name:?} is not a file type we accept here"
            )));
        }
        if entry.size() > limits.max_file_bytes {
            return Err(Error::invalid(format!(
                "{name:?} claims to be {} MB, which is over the limit of {} MB",
                entry.size() / (1024 * 1024),
                limits.max_file_bytes / (1024 * 1024)
            )));
        }

        // Copy while hashing and counting, so a file that lies about its length is stopped
        // part-way rather than filling the disk.
        let mut hash = Sha256::new();
        let mut bytes: u64 = 0;
        let mut buffer = [0u8; 64 * 1024];
        let mut out = match target.parent() {
            Some(dir) => {
                std::fs::create_dir_all(dir).map_err(|e| {
                    Error::Io(e).context(format!("could not create {}", dir.display()))
                })?;
                File::create(&target).map_err(|e| {
                    Error::Io(e).context(format!("could not write {}", target.display()))
                })?
            }
            None => return Err(Error::invalid(format!("{name:?} has no folder"))),
        };
        loop {
            let read = entry
                .read(&mut buffer)
                .map_err(|e| Error::invalid(format!("could not read {name:?}: {e}")))?;
            if read == 0 {
                break;
            }
            bytes += read as u64;
            if bytes > limits.max_file_bytes {
                drop(out);
                std::fs::remove_file(&target).ok();
                return Err(Error::invalid(format!(
                    "{name:?} turned out to be bigger than the limit once it was unpacked — \
                     that is what a zip bomb looks like"
                )));
            }
            written += read as u64;
            if written > limits.max_total_bytes {
                drop(out);
                std::fs::remove_file(&target).ok();
                return Err(Error::invalid(format!(
                    "that archive unpacks to more than the limit of {} MB",
                    limits.max_total_bytes / (1024 * 1024)
                )));
            }
            hash.update(&buffer[..read]);
            out.write_all(&buffer[..read])
                .map_err(|e| Error::Io(e).context(format!("could not write {name:?}")))?;
        }
        entries.push(Entry {
            relpath: name,
            bytes,
            sha256: hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
        });
    }

    entries.sort_by(|a, b| a.relpath.cmp(&b.relpath));
    Ok(entries)
}
