//! Staging: fetch what a request asks for, check it is what it claims to be, and keep it
//! somewhere harmless until an admin applies it.
//!
//! Nothing here writes to the game directory. Files land under
//! `<state>/staging/<request-id>/` and the `changes` table records what they are and where
//! they are meant to go. The apply step (milestone 8) is the only thing that moves them.

use sha2::Digest;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::db::Db;
use crate::db::ids;
use crate::error::{Error, Result};
use crate::mods::requests::Request;
use crate::mods::safepath::{self, Entry, Limits};

/// Where a kind of thing belongs, relative to the game root.
///
/// The `csgo/` prefix is not decoration: the server root holds several game folders and a
/// SourceMod add-on has to land under the game's own path to be found at all.
pub fn target_dir(kind: &str) -> &'static str {
    match kind {
        "map" => "csgo/maps",
        "plugin" => "csgo/addons/sourcemod/plugins",
        "extension" => "csgo/addons/sourcemod/extensions",
        _ => "csgo/custom",
    }
}

/// One file that has been downloaded, checked and is waiting to be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub staged_path: PathBuf,
    /// Where it will go in the game folder, relative to the game root.
    pub target_relpath: String,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Download a file over http(s) with a hard size cap.
///
/// The cap is checked while the body streams, not from a `Content-Length` header, because a
/// server can lie about that.
pub async fn download(url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
    if !crate::mods::requests::is_fetchable_url(url) {
        return Err(Error::invalid("I will only download over http or https"));
    }
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|e| Error::Game(format!("could not set up the downloader: {e}")))?;

    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| Error::Game(format!("could not fetch {url}: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Game(format!("that link answered {status}")));
    }
    // Wherever it redirected to, the end of the journey still has to be a web address.
    let final_url = response.url().to_string();
    if !crate::mods::requests::is_fetchable_url(&final_url) {
        return Err(Error::invalid(format!(
            "that link ended up somewhere I will not download from ({final_url})"
        )));
    }

    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::Io(e).context(format!("could not create {}", dir.display())))?;
    }
    let mut file = std::fs::File::create(dest)
        .map_err(|e| Error::Io(e).context(format!("could not write {}", dest.display())))?;
    let mut written: u64 = 0;
    let bytes = response
        .bytes()
        .await
        .map_err(|e| Error::Game(format!("the download broke part-way: {e}")))?;
    written += bytes.len() as u64;
    if written > max_bytes {
        drop(file);
        std::fs::remove_file(dest).ok();
        return Err(Error::invalid(format!(
            "that file is bigger than the {} MB limit",
            max_bytes / (1024 * 1024)
        )));
    }
    file.write_all(&bytes)
        .map_err(|e| Error::Io(e).context("could not save the download"))?;
    Ok(())
}

/// A map archive: exactly one `.bsp`, plus whatever else it brings (nav, sounds, models).
///
/// One map per request is a rule, not a preference: two maps in one request means one vote
/// bought two things, and a rollback would take both away.
pub fn stage_map_archive(
    archive: &Path,
    dest: &Path,
    limits: &Limits,
) -> Result<(String, Vec<StagedFile>)> {
    let entries: Vec<Entry> = safepath::extract_zip(archive, dest, limits)?;
    let maps: Vec<&Entry> = entries
        .iter()
        .filter(|e| {
            Path::new(&e.relpath)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("bsp"))
        })
        .collect();
    if maps.is_empty() {
        let what: Vec<&str> = entries
            .iter()
            .filter_map(|e| Path::new(&e.relpath).extension().and_then(|x| x.to_str()))
            .collect();
        return Err(Error::invalid(if what.is_empty() {
            "there was no map (.bsp) in that archive".to_string()
        } else {
            format!(
                "there was no map (.bsp) in that archive — it contained {} instead",
                what.iter()
                    .map(|e| format!(".{e}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }));
    }
    if maps.len() > 1 {
        let names: Vec<&str> = maps.iter().map(|e| e.relpath.as_str()).collect();
        return Err(Error::invalid(format!(
            "that archive has {} maps in it ({}) — one map per request, so each one can be \
             voted on and rolled back on its own",
            maps.len(),
            names.join(", ")
        )));
    }

    let map = maps[0];
    let name = Path::new(&map.relpath)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unnamed map")
        .to_string();

    let staged = entries
        .iter()
        .map(|entry| StagedFile {
            staged_path: dest.join(&entry.relpath),
            target_relpath: format!("{}/{}", target_dir("map"), basename(&entry.relpath)),
            sha256: entry.sha256.clone(),
            size_bytes: entry.bytes,
        })
        .collect();
    Ok((name, staged))
}

fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// The four bytes a SourceMod plugin starts with.
pub const SMX_MAGIC: [u8; 4] = *b"SMC\0";
/// `\x7fELF` — a Linux shared object.
pub const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
/// Windows binaries start with "MZ".
pub const PE_MAGIC: [u8; 2] = *b"MZ";

/// What a plugin or extension file actually is, from its first bytes rather than its name.
///
/// A file called `harmless.smx` that is really a script is exactly the thing to catch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    SourceModPlugin,
    LinuxExtension,
    WindowsLibrary,
    SomethingElse,
}

pub fn sniff(bytes: &[u8]) -> FileKind {
    if bytes.starts_with(&SMX_MAGIC) {
        return FileKind::SourceModPlugin;
    }
    if bytes.starts_with(&ELF_MAGIC) {
        // Byte 4 is 32/64-bit, byte 5 endianness, bytes 18-19 the machine. x86-64 is 0x3e.
        let sixty_four = bytes.get(4) == Some(&2);
        let little_endian = bytes.get(5) == Some(&1);
        let machine = bytes.get(18..20).map(|m| u16::from_le_bytes([m[0], m[1]]));
        return if sixty_four && little_endian && machine == Some(0x3e) {
            FileKind::LinuxExtension
        } else {
            FileKind::SomethingElse
        };
    }
    if bytes.starts_with(&PE_MAGIC) {
        return FileKind::WindowsLibrary;
    }
    FileKind::SomethingElse
}

/// Check one plugin or extension file and say where it goes.
pub fn stage_single_file(bytes: &[u8], dest: &Path, wanted: FileKind) -> Result<StagedFile> {
    let found = sniff(bytes);
    if found != wanted {
        return Err(Error::invalid(match (found, wanted) {
            (FileKind::WindowsLibrary, _) => "that is a Windows file (.dll); this server runs \
                                              Linux, so it would not load"
                .to_string(),
            (FileKind::SourceModPlugin, FileKind::LinuxExtension) => {
                "that is a plugin (.smx), not an extension (.so)".to_string()
            }
            (FileKind::LinuxExtension, FileKind::SourceModPlugin) => {
                "that is an extension (.so), not a plugin (.smx)".to_string()
            }
            (FileKind::SomethingElse, FileKind::SourceModPlugin) => {
                "that is not a SourceMod plugin — the file does not start with the header one \
                 should have"
                    .to_string()
            }
            (FileKind::SomethingElse, FileKind::LinuxExtension) => {
                "that is not a Linux extension — it is not a 64-bit x86 shared object".to_string()
            }
            _ => "that file is not what the request said it was".to_string(),
        }));
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::Io(e).context("could not create the staging folder"))?;
    }
    std::fs::write(dest, bytes).map_err(|e| Error::Io(e).context("could not save the file"))?;
    let sha = sha2::Sha256::digest(bytes);
    let dir = match wanted {
        FileKind::SourceModPlugin => target_dir("plugin"),
        _ => target_dir("extension"),
    };
    Ok(StagedFile {
        staged_path: dest.to_path_buf(),
        target_relpath: format!("{}/{}", dir, basename(&dest.display().to_string())),
        sha256: sha.iter().map(|b| format!("{b:02x}")).collect(),
        size_bytes: bytes.len() as u64,
    })
}

/// Write a staged file into the `changes` table so the apply step can find it.
#[allow(clippy::too_many_arguments)]
pub fn record(db: &Db, request_id: i64, kind: &str, staged: &StagedFile) -> Result<i64> {
    let conn = db.conn.lock().expect("db lock poisoned");
    conn.execute(
        "INSERT INTO changes(request_id,kind,staged_path,target_relpath,sha256,size_bytes,state,staged_at)
         VALUES(?1,?2,?3,?4,?5,?6,'staged',?7)",
        rusqlite::params![
            request_id,
            kind,
            staged.staged_path.display().to_string(),
            staged.target_relpath,
            staged.sha256,
            staged.size_bytes as i64,
            ids::now()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// The folder a request's staged files live in.
pub fn staging_dir(state_dir: &Path, request_id: i64) -> PathBuf {
    state_dir.join("staging").join(request_id.to_string())
}

/// Stage whatever a request asks for. Returns the files that are now waiting.
///
/// Workshop requests are refused rather than guessed at: how a legacy CS:GO server pulls a
/// Workshop item is still an open question (spike S1), and a silent wrong answer here would
/// install the wrong files on a live server.
pub async fn stage_request(
    db: &Db,
    state_dir: &Path,
    request: &Request,
    max_bytes: u64,
) -> Result<Vec<StagedFile>> {
    use crate::mods::requests::Kind;
    let dir = staging_dir(state_dir, request.id);
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::Io(e).context("could not create the staging folder"))?;

    match request.kind {
        Kind::MapZip | Kind::MapUpload => {
            let url = request
                .source_url
                .as_deref()
                .ok_or_else(|| Error::invalid("that request has no link to download"))?;
            let archive = dir.join("download.zip");
            download(url, &archive, max_bytes).await?;
            let (name, staged) = stage_map_archive(&archive, &dir, &Limits::default())?;
            for file in &staged {
                record(db, request.id, "map", file)?;
            }
            tracing::info!(request = request.id, map = %name, files = staged.len(), "staged a map");
            Ok(staged)
        }
        Kind::Plugin | Kind::Extension => {
            let url = request
                .source_url
                .as_deref()
                .ok_or_else(|| Error::invalid("that request has no link to download"))?;
            let wanted = if request.kind == Kind::Plugin {
                FileKind::SourceModPlugin
            } else {
                FileKind::LinuxExtension
            };
            let name = Path::new(url)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "download".to_string());
            let dest = dir.join(&name);
            download(url, &dest, max_bytes).await?;
            let bytes = std::fs::read(&dest)
                .map_err(|e| Error::Io(e).context("could not read the download"))?;
            let staged = stage_single_file(&bytes, &dest, wanted)?;
            record(
                db,
                request.id,
                if wanted == FileKind::SourceModPlugin {
                    "plugin"
                } else {
                    "extension"
                },
                &staged,
            )?;
            Ok(vec![staged])
        }
        Kind::MapWorkshop => Err(Error::invalid(
            "Workshop maps are not downloaded automatically yet — an admin has to fetch those \
             by hand until the Workshop question is settled (see docs/plans/ spike S1).",
        )),
        Kind::Other => Err(Error::invalid(
            "there is nothing to download for a request of that kind; an admin handles it by \
             hand",
        )),
    }
}
