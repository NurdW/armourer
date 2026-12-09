//! Staging: what a downloaded thing turns into, and what gets refused on the way.

use std::io::Write;
use std::path::Path;

use armourer::mods::safepath::Limits;
use armourer::mods::stage::{self, FileKind};

fn make_zip(dir: &Path, name: &str, entries: &[(&str, &[u8])]) -> std::path::PathBuf {
    let path = dir.join(name);
    let file = std::fs::File::create(&path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (entry, data) in entries {
        writer.start_file(*entry, options).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap();
    path
}

fn smx() -> Vec<u8> {
    let mut bytes = vec![b'S', b'M', b'C', 0, 1, 2, 3, 4];
    bytes.extend_from_slice(b"a plugin body");
    bytes
}

fn elf_so() -> Vec<u8> {
    let mut bytes = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0];
    bytes.extend_from_slice(&[0; 10]);
    bytes.extend_from_slice(&[0x3e, 0x00]); // e_machine = x86-64
    bytes.extend_from_slice(b"extension body");
    bytes
}

#[test]
fn a_map_archive_stages_and_says_which_map_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(
        dir.path(),
        "de_dust2.zip",
        &[
            ("maps/de_dust2.bsp", b"bsp bytes"),
            ("maps/de_dust2.nav", b"nav bytes"),
            ("sound/foo/bar.wav", b"audio"),
        ],
    );
    let out = dir.path().join("staged");
    let (name, files) = stage::stage_map_archive(&zip_path, &out, &Limits::default()).unwrap();
    assert_eq!(name, "de_dust2");
    assert_eq!(files.len(), 3);
    let map = files
        .iter()
        .find(|f| f.target_relpath.ends_with("de_dust2.bsp"))
        .unwrap();
    assert_eq!(map.target_relpath, "csgo/maps/de_dust2.bsp");
    assert!(map.staged_path.exists(), "the file is really on disk");
    assert_eq!(map.sha256.len(), 64);
}

#[test]
fn an_archive_with_no_map_names_what_it_had_instead() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(
        dir.path(),
        "wrong.zip",
        &[
            ("readme.txt", b"no map here"),
            ("models/thing.mdl", b"model"),
        ],
    );
    let err = stage::stage_map_archive(&zip_path, &dir.path().join("out"), &Limits::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("no map"), "got: {err}");
    assert!(err.contains(".txt"), "it should say what it found: {err}");
}

#[test]
fn two_maps_in_one_request_is_refused() {
    // One vote should not buy two things that can only be undone together.
    let dir = tempfile::tempdir().unwrap();
    let zip_path = make_zip(
        dir.path(),
        "two.zip",
        &[("maps/one.bsp", b"one"), ("maps/two.bsp", b"two")],
    );
    let err = stage::stage_map_archive(&zip_path, &dir.path().join("out"), &Limits::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("one map per request"), "got: {err}");
}

#[test]
fn files_are_judged_by_their_contents_not_their_names() {
    assert_eq!(stage::sniff(&smx()), FileKind::SourceModPlugin);
    assert_eq!(stage::sniff(&elf_so()), FileKind::LinuxExtension);
    assert_eq!(stage::sniff(b"MZ\0\0windows"), FileKind::WindowsLibrary);
    assert_eq!(
        stage::sniff(b"#!/bin/sh\nrm -rf /\n"),
        FileKind::SomethingElse
    );
}

#[test]
fn a_plugin_goes_to_the_plugins_folder() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("retakes.smx");
    let staged = stage::stage_single_file(&smx(), &dest, FileKind::SourceModPlugin).unwrap();
    assert_eq!(
        staged.target_relpath,
        "csgo/addons/sourcemod/plugins/retakes.smx"
    );
    assert!(dest.exists());
    assert_eq!(staged.size_bytes, smx().len() as u64);
}

#[test]
fn an_extension_goes_to_the_extensions_folder() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("anti-cheat.so");
    let staged = stage::stage_single_file(&elf_so(), &dest, FileKind::LinuxExtension).unwrap();
    assert_eq!(
        staged.target_relpath,
        "csgo/addons/sourcemod/extensions/anti-cheat.so"
    );
}

#[test]
fn a_file_that_is_not_what_it_claims_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // A .smx name with a script inside.
    let err = stage::stage_single_file(
        b"#!/bin/sh\necho hi\n",
        &dir.path().join("innocent.smx"),
        FileKind::SourceModPlugin,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("does not start with the header"), "got: {err}");

    // A Windows dll on a Linux server.
    let err = stage::stage_single_file(
        b"MZ\0\0windows dll",
        &dir.path().join("thing.so"),
        FileKind::LinuxExtension,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Windows"), "got: {err}");

    // A plugin where an extension was asked for.
    assert!(
        stage::stage_single_file(&smx(), &dir.path().join("x.so"), FileKind::LinuxExtension)
            .is_err()
    );
}

#[tokio::test]
async fn a_download_is_fetched_to_a_file() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/map.zip"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_bytes(b"pretend zip bytes".to_vec()),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("download.zip");
    stage::download(
        &format!("{}/map.zip", server.uri()),
        &dest,
        10 * 1024 * 1024,
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"pretend zip bytes");
}

#[tokio::test]
async fn a_download_bigger_than_the_limit_is_refused_and_cleaned_up() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/big.zip"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 5_000]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("big.zip");
    let err = stage::download(&format!("{}/big.zip", server.uri()), &dest, 1_000)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("limit"), "got: {err}");
    assert!(!dest.exists(), "a refused download leaves nothing behind");
}

#[tokio::test]
async fn only_http_and_https_are_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("x");
    for bad in ["file:///etc/passwd", "ftp://example.com/x.zip", "not a url"] {
        assert!(
            stage::download(bad, &dest, 1024).await.is_err(),
            "{bad} must not be fetched"
        );
    }
}

#[tokio::test]
async fn a_link_that_404s_says_so() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .respond_with(wiremock::ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let err = stage::download(
        &format!("{}/gone.zip", server.uri()),
        &dir.path().join("x"),
        1024,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("404"), "got: {err}");
}
