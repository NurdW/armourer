//! Knowing which maps the server already has.

use std::path::Path;

use armourer::mods::maps;

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"pretend bsp bytes").unwrap();
}

#[test]
fn maps_are_listed_from_the_game_folder_sorted_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let maps_dir = dir.path().join("csgo").join("maps");
    touch(&maps_dir.join("de_nuke.bsp"));
    touch(&maps_dir.join("de_mirage.bsp"));
    touch(&maps_dir.join("de_nuke.nav")); // a nav file is not a map
    touch(&maps_dir.join("readme.txt"));

    let found = maps::installed(dir.path()).unwrap();
    let names: Vec<&str> = found.iter().map(|map| map.name.as_str()).collect();
    assert_eq!(names, vec!["de_mirage", "de_nuke"]);
    assert!(
        found[0].size_bytes > 0,
        "the size is reported for the listing"
    );
}

#[test]
fn a_game_folder_with_no_maps_folder_is_empty_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(maps::installed(dir.path()).unwrap().is_empty());
    assert!(!maps::is_installed(dir.path(), "de_nuke"));
}

#[test]
fn is_installed_looks_for_the_exact_file() {
    let dir = tempfile::tempdir().unwrap();
    touch(&dir.path().join("csgo/maps/de_nuke.bsp"));
    assert!(maps::is_installed(dir.path(), "de_nuke"));
    assert!(!maps::is_installed(dir.path(), "de_nuke2"));
    assert!(!maps::is_installed(dir.path(), "nuke"));
}

#[test]
fn a_map_name_can_be_picked_out_of_a_title_but_a_sentence_cannot() {
    assert_eq!(
        maps::map_name_in("de_ancient remake").as_deref(),
        Some("de_ancient")
    );
    assert_eq!(
        maps::map_name_in("can we add bhop_progression for the jump night").as_deref(),
        Some("bhop_progression")
    );
    assert_eq!(
        maps::map_name_in("a nicer version of dust").as_deref(),
        None
    );
    assert_eq!(
        maps::map_name_in("DE_MIRAGE").as_deref(),
        None,
        "names are lowercase"
    );
    assert_eq!(maps::map_name_in("de").as_deref(), None);
    assert_eq!(maps::map_name_in("de_").as_deref(), None);
    // A word that happens to contain an underscore is not a map: only known map prefixes
    // count, because a wrong "already installed" is worse than silence.
    assert_eq!(maps::map_name_in("made_up story").as_deref(), None);
    assert_eq!(
        maps::map_name_in("de_ancient2 is great").as_deref(),
        Some("de_ancient2")
    );
}
