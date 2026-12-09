use std::fs;
use std::path::Path;

use armourer::mods::rotation::{self, Source};

fn game(dir: &Path) -> std::path::PathBuf {
    let game = dir.join("server");
    fs::create_dir_all(game.join("csgo/cfg")).unwrap();
    fs::create_dir_all(dir.join("config")).unwrap();
    game
}

#[test]
fn both_spellings_of_a_line_mean_the_same_map() {
    let maps = rotation::parse("map de_nuke\nde_mirage\n");
    assert_eq!(maps, vec!["de_nuke".to_string(), "de_mirage".to_string()]);
}

#[test]
fn comments_blank_lines_and_repeats_are_sorted_out() {
    let maps = rotation::parse("// ours\n\nmap de_nuke // again\nmap de_nuke\nmap de_inferno\n");
    assert_eq!(maps, vec!["de_nuke".to_string(), "de_inferno".to_string()]);
}

#[test]
fn a_line_that_is_not_a_map_name_is_ignored_rather_than_executed() {
    // This is a file the server executes, so nothing but a bare word gets through.
    assert!(rotation::parse("map de_nuke;exec bad.cfg\nmap ../etc\nmap $x\n").is_empty());
    assert!(rotation::is_map_name("de_mirage"));
    assert!(!rotation::is_map_name("de-mirage;quit"));
    assert!(!rotation::is_map_name(""));
}

#[test]
fn saving_refuses_a_rotation_that_would_leave_the_server_with_nothing() {
    let err = rotation::validate("// only a comment\n").unwrap_err();
    assert!(
        err.contains("nothing to play"),
        "the empty case says what happens: {err}"
    );
}

#[test]
fn a_bad_line_is_named_by_number_so_it_is_findable() {
    let err = rotation::validate("map de_nuke\nmap de-nuke!\n").unwrap_err();
    assert!(err.contains("line 2"), "which line: {err}");
    let err = rotation::validate("map de_nuke\nmap\n").unwrap_err();
    assert!(err.contains("line 2"), "a bare `map`: {err}");
    let err = rotation::validate("de_nuke\nde_nuke\n").unwrap_err();
    assert!(err.contains("twice"), "a repeat is caught: {err}");
}

#[test]
fn the_host_file_is_what_wins_and_what_gets_written() {
    let dir = tempfile::tempdir().unwrap();
    let game = game(dir.path());

    // Nothing yet: the live file is shown so the box is not empty, and it says so.
    fs::write(
        game.join("csgo/cfg/maplist.cfg"),
        "map de_dust2\nmap de_mirage\n",
    )
    .unwrap();
    let read = rotation::read(&game);
    assert_eq!(read.source, Source::LiveFile);
    assert_eq!(
        read.maps,
        vec!["de_dust2".to_string(), "de_mirage".to_string()]
    );

    let maps = rotation::validate("de_nuke\nde_overpass\n").unwrap();
    let file = rotation::write(&game, &maps).unwrap();
    assert_eq!(file, dir.path().join("config/maprotation.cfg"));
    let read = rotation::read(&game);
    assert_eq!(read.source, Source::HostFile);
    assert_eq!(
        read.maps,
        vec!["de_nuke".to_string(), "de_overpass".to_string()]
    );
    // The live file is untouched: the container decides, not us.
    assert!(game.join("csgo/cfg/maplist.cfg").is_file());
}

#[test]
fn a_rendered_file_reads_back_as_the_same_list() {
    let maps = vec!["de_nuke".to_string(), "de_mirage".to_string()];
    assert_eq!(rotation::parse(&rotation::render(&maps)), maps);
}
