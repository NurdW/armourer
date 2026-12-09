//! Opening an archive from a stranger. Every test here is about a zip that is trying
//! something.

use std::io::Write;
use std::path::{Path, PathBuf};

use armourer::mods::safepath::{self, Limits};
use sha2::{Digest, Sha256};

/// Build a zip on the spot. `mode` sets unix permissions, which is how a symlink entry is
/// made.
fn make_zip(dir: &Path, name: &str, entries: &[(&str, &[u8], Option<u32>)]) -> PathBuf {
    let path = dir.join(name);
    let file = std::fs::File::create(&path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let base =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (entry_name, data, mode) in entries {
        // The unix mode lives in the top half of the external attributes; that is where a
        // symlink flag has to be set for a reader to see it.
        let options = match mode {
            Some(mode) => base.external_attributes(mode << 16),
            None => base,
        };
        writer.start_file(*entry_name, options).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
    path
}

fn sha256_of(bytes: &[u8]) -> String {
    Sha256::new()
        .chain_update(bytes)
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn an_ordinary_path_inside_the_folder_is_fine() {
    let root = Path::new("/srv/csgo");
    assert_eq!(
        safepath::safe_join(root, "maps/de_mirage.bsp").unwrap(),
        PathBuf::from("/srv/csgo/maps/de_mirage.bsp")
    );
    // A ./ at the start is ugly but harmless.
    assert!(safepath::safe_join(root, "./maps/de_nuke.bsp").is_ok());
}

#[test]
fn a_path_that_climbs_out_is_refused() {
    let root = Path::new("/srv/csgo");
    for bad in [
        "../etc/passwd",
        "maps/../../../etc/passwd",
        "/etc/passwd",
        "..",
        "maps/../..",
    ] {
        assert!(
            safepath::safe_join(root, bad).is_err(),
            "{bad} should never be allowed to land inside the folder"
        );
    }
}

#[test]
fn backslashes_and_empty_names_are_refused() {
    let root = Path::new("/srv/csgo");
    assert!(safepath::safe_join(root, "").is_err());
    assert!(safepath::safe_join(root, r"maps\de_nuke.bsp").is_err());
    assert!(safepath::safe_join(root, "C:\\windows\\system32\\evil.bsp").is_err());
}

#[test]
fn a_normal_map_archive_unpacks_and_is_hashed() {
    let dir = tempfile::tempdir().unwrap();
    let bsp = b"Version 46 fake bsp data".to_vec();
    let zip_path = make_zip(
        dir.path(),
        "map.zip",
        &[
            ("maps/de_test.bsp", &bsp, None),
            ("maps/de_test.nav", b"nav data", None),
        ],
    );
    let dest = dir.path().join("out");
    let entries = safepath::extract_zip(&zip_path, &dest, &Limits::default()).unwrap();

    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].relpath, "maps/de_test.bsp");
    assert_eq!(entries[0].sha256, sha256_of(&bsp));
    assert_eq!(
        std::fs::read(dest.join("maps/de_test.bsp")).unwrap(),
        bsp.as_slice()
    );
}

#[test]
fn an_entry_that_escapes_is_refused_and_nothing_lands_outside() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(
        dir.path(),
        "evil.zip",
        &[
            ("../escaped.txt", b"owned", None),
            ("maps/ok.bsp", b"fine", None),
        ],
    );
    let dest = dir.path().join("out");
    let err = safepath::extract_zip(&zip_path, &dest, &Limits::default())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("climb out") || err.contains("unsafe"),
        "got: {err}"
    );
    assert!(
        !dir.path().join("escaped.txt").exists(),
        "nothing may land outside"
    );
}

#[test]
fn a_symlink_in_an_archive_is_refused() {
    // A symlink to /etc/passwd is an ordinary zip entry, and unpacking it is how a read
    // outside the folder happens.
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(
        dir.path(),
        "sneaky.zip",
        &[
            ("maps/pawn.bsp", b"real file", None),
            ("maps/link.bsp", b"/etc/passwd", Some(0o120777)),
        ],
    );
    let err = safepath::extract_zip(&zip_path, &dir.path().join("out"), &Limits::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("symbolic link"), "got: {err}");
}

#[test]
fn a_file_bigger_than_the_limit_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let big = vec![b'x'; 4096];
    let zip_path = make_zip(dir.path(), "big.zip", &[("maps/big.bsp", &big, None)]);
    let limits = Limits {
        max_file_bytes: 1024,
        ..Limits::default()
    };
    let err = safepath::extract_zip(&zip_path, &dir.path().join("out"), &limits)
        .unwrap_err()
        .to_string();
    assert!(err.contains("over the limit"), "got: {err}");
}

#[test]
fn too_many_files_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let data = b"x".to_vec();
    let many: Vec<(&str, &[u8], Option<u32>)> = (0..12)
        .map(|i| {
            (
                ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"][i],
                data.as_slice(),
                None,
            )
        })
        .collect();
    let zip_path = make_zip(dir.path(), "many.zip", &many);
    let limits = Limits {
        max_files: 5,
        ..Limits::default()
    };
    let out = dir.path().join("out");
    let err = safepath::extract_zip(&zip_path, &out, &limits)
        .unwrap_err()
        .to_string();
    assert!(err.contains("limit"), "got: {err}");
    assert!(!out.exists(), "refusing means refusing, not half-unpacking");
}

#[test]
fn a_file_type_we_do_not_expect_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(
        dir.path(),
        "weird.zip",
        &[("maps/shell.sh", b"#!/bin/sh\nrm -rf /\n", None)],
    );
    let err = safepath::extract_zip(&zip_path, &dir.path().join("out"), &Limits::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("not a file type"), "got: {err}");
}

#[test]
fn a_file_with_no_extension_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(dir.path(), "noext.zip", &[("maps/README", b"hi", None)]);
    assert!(safepath::extract_zip(&zip_path, &dir.path().join("out"), &Limits::default()).is_err());
}

#[test]
fn a_not_a_zip_file_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let not_zip = dir.path().join("not.zip");
    std::fs::write(&not_zip, b"this is a text file pretending hard").unwrap();
    let err = safepath::extract_zip(&not_zip, &dir.path().join("out"), &Limits::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("zip"), "got: {err}");
}
