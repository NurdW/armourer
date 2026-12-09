use armourer::auth::passwords;

#[test]
fn a_password_hashes_and_verifies() {
    let hash = passwords::hash("correct horse battery").unwrap();
    assert!(passwords::verify("correct horse battery", &hash));
    assert!(!passwords::verify("Correct horse battery", &hash));
    assert!(hash.starts_with("$argon2id$"), "should be argon2id: {hash}");
}

#[test]
fn the_same_password_hashes_differently_each_time() {
    // A shared salt would make two identical passwords look identical in a leaked dump.
    let a = passwords::hash("same password here").unwrap();
    let b = passwords::hash("same password here").unwrap();
    assert_ne!(a, b);
    assert!(passwords::verify("same password here", &a));
    assert!(passwords::verify("same password here", &b));
}

#[test]
fn a_corrupt_hash_is_a_no_not_a_panic() {
    assert!(!passwords::verify("anything", "not a hash"));
    assert!(!passwords::verify("anything", ""));
    assert!(!passwords::verify("anything", "$argon2id$v=19$broken"));
}

#[test]
fn short_passwords_are_refused_with_a_reason() {
    assert!(passwords::check_strength("short").is_err());
    assert!(passwords::check_strength(&"a".repeat(passwords::MIN_LENGTH)).is_ok());
    assert!(
        passwords::check_strength(&"a".repeat(2000)).is_err(),
        "absurd length"
    );
}

#[test]
fn the_plaintext_never_appears_in_the_hash_string() {
    let hash = passwords::hash("s3cr3t-passphrase").unwrap();
    assert!(!hash.contains("s3cr3t-passphrase"));
}
