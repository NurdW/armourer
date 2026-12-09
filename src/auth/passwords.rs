//! Password hashing with argon2id.

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};

use crate::error::{Error, Result};

/// Shortest password we accept. These are friends, not a bank — but a 3-character password
/// on a box that can restart a game server is not a password.
pub const MIN_LENGTH: usize = 10;

/// Hash a password. Every call produces a different string (fresh random salt), so two
/// people with the same password do not look alike in the database.
pub fn hash(password: &str) -> Result<String> {
    // The crate generates a fresh 16-byte salt internally, which is exactly what we want:
    // nobody has to remember to pass one.
    let hash: PasswordHash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| Error::Invalid(format!("could not hash the password: {e}")))?;
    Ok(hash.to_string())
}

/// Check a password against a stored hash. Returns `false` for a corrupt hash rather than
/// panicking, so a bad row cannot take the login page down.
pub fn verify(password: &str, stored: &str) -> bool {
    match PasswordHash::new(stored) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// A human-readable complaint, or Ok. Kept separate from hashing so the same rules apply to
/// the web form and `arm user add`.
pub fn check_strength(password: &str) -> Result<()> {
    if password.len() < MIN_LENGTH {
        return Err(Error::invalid(format!(
            "the password must be at least {MIN_LENGTH} characters — it protects a server \
             your friends play on"
        )));
    }
    if password.len() > 1024 {
        // argon2 cost grows with length; refuse absurd input rather than DoS the login page.
        return Err(Error::invalid("that password is unreasonably long"));
    }
    Ok(())
}
