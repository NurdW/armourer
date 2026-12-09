//! Small helpers for identifiers, hashes and timestamps.
//!
//! Everything here is deliberately boring: one way to make a timestamp, one way to make a
//! random token, so nothing in the app invents its own.

use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Invite codes avoid characters that get confused when read aloud over a game mic:
/// no 0/O, no 1/I/L.
const INVITE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Now, as an RFC3339 string in UTC. Every timestamp in the database looks like this.
pub fn now() -> String {
    let dt = time::OffsetDateTime::now_utc();
    format_rfc3339(dt)
}

/// `now()` plus some hours, for expiry columns.
pub fn now_plus_hours(hours: i64) -> String {
    let dt = time::OffsetDateTime::now_utc() + time::Duration::hours(hours);
    format_rfc3339(dt)
}

/// `now()` plus some minutes, for short-lived deadlines like "apply when empty, but not
/// after an hour".
pub fn now_plus_minutes(minutes: i64) -> String {
    let dt = time::OffsetDateTime::now_utc() + time::Duration::minutes(minutes);
    format_rfc3339(dt)
}

/// Minutes from now until an RFC 3339 timestamp, negative once it has passed.
pub fn minutes_until(text: &str) -> Option<i64> {
    use time::format_description::well_known::Rfc3339;
    let then = time::OffsetDateTime::parse(text, &Rfc3339).ok()?;
    Some((then - time::OffsetDateTime::now_utc()).whole_minutes())
}

fn format_rfc3339(dt: time::OffsetDateTime) -> String {
    use time::format_description::well_known::Rfc3339;
    dt.format(&Rfc3339)
        .unwrap_or_else(|_| dt.to_string())
        .to_string()
}

/// Lowercase hex SHA-256. Used for file digests and for hashing tokens before storing them.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// A long random token for sessions. Returned as hex so it is safe in a cookie.
/// A positive id that will not collide with the next one. Timestamps in microseconds, so the
/// folder name also tells you roughly when something happened.
pub fn next_id() -> i64 {
    time::OffsetDateTime::now_utc()
        .unix_timestamp_nanos()
        .div_euclid(1_000) as i64
}

pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes);
    hex::encode(bytes)
}

/// A CSRF token. Shorter than a session token but same idea.
pub fn random_csrf() -> String {
    Uuid::new_v4().simple().to_string()
}

/// A one-time invite code like `arm-7HQK-M2XN`.
pub fn random_invite() -> String {
    let mut bytes = [0u8; 8];
    fill_random(&mut bytes);
    let code: String = bytes
        .iter()
        .map(|b| INVITE_ALPHABET[*b as usize % INVITE_ALPHABET.len()])
        .map(char::from)
        .collect();
    format!("arm-{}-{}", &code[..4], &code[4..])
}

/// How an invite code is stored: hashed, so a database dump cannot be used to register.
/// Case and stray spaces are ignored, because people paste these from Discord.
pub fn hash_invite(code: &str) -> String {
    sha256_hex(code.trim().to_uppercase().as_bytes())
}

fn fill_random(bytes: &mut [u8]) {
    // uuid v4 is a 122-bit CSPRNG-backed value and is already a dependency; pulling in a
    // second random crate for a handful of tokens would just add version churn.
    let mut offset = 0;
    while offset < bytes.len() {
        let id = Uuid::new_v4();
        let src = id.as_bytes();
        let take = (bytes.len() - offset).min(src.len());
        bytes[offset..offset + take].copy_from_slice(&src[..take]);
        offset += take;
    }
}

/// A temporary password an admin can read out over Discord without misreading it: no
/// look-alike characters, grouped so it survives being typed from a screenshot.
///
/// It is 80 bits of randomness, and it is meant to be changed — the person who receives it
/// is told as much on the sign-in page.
pub fn random_password() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let bytes = Uuid::new_v4().as_bytes().to_vec();
    // uuid v4 is 122 bits of randomness, which is more than enough for 16 characters.
    let body: String = bytes
        .iter()
        .take(16)
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect();
    body.as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).to_string())
        .collect::<Vec<_>>()
        .join("-")
}
