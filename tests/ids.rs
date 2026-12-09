use armourer::db::ids;

#[test]
fn invite_codes_are_readable_aloud_and_unique() {
    let a = ids::random_invite();
    let b = ids::random_invite();
    assert_ne!(a, b);
    // arm-XXXX-XXXX
    assert_eq!(a.len(), 13, "unexpected invite format: {a}");
    assert!(a.starts_with("arm-"));
    for c in a.chars().skip(4).filter(|c| *c != '-') {
        assert!(!"01OILoijl".contains(c), "{c} is easy to misread in {a}");
    }
}

#[test]
fn invite_hashing_ignores_case_and_paste_stray_spaces() {
    let code = ids::random_invite();
    assert_eq!(
        ids::hash_invite(&code.to_lowercase()),
        ids::hash_invite(&code.to_uppercase())
    );
    assert_eq!(
        ids::hash_invite(&format!("  {code}  ")),
        ids::hash_invite(&code)
    );
    assert_ne!(
        ids::hash_invite("arm-AAAA-AAAA"),
        ids::hash_invite("arm-BBBB-BBBB")
    );
}

#[test]
fn sha256_matches_the_known_test_vector() {
    assert_eq!(
        ids::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn tokens_are_long_hex_and_unique() {
    let a = ids::random_token();
    assert_eq!(a.len(), 64);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, ids::random_token());
    assert_eq!(ids::random_csrf().len(), 32);
}

#[test]
fn timestamps_are_rfc3339_utc_and_ordered() {
    let now = ids::now();
    time::OffsetDateTime::parse(&now, &time::format_description::well_known::Rfc3339)
        .expect("now() must be RFC3339");
    let later = ids::now_plus_hours(7);
    assert!(later > now, "{later} should be after {now}");
    assert!(ids::now_plus_hours(-1) < now);
}
