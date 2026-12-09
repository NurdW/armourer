use std::fmt;

/// Everything that can go wrong, with a message that tells a non-expert what to do next.
///
/// The rule for every variant: the text must name the fix, not just the failure. "permission
/// denied" is useless over the phone; "check /etc/sudoers.d/armourer" is not.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("configuration problem: {0}")]
    Config(String),

    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("could not talk to the game server: {0}")]
    Game(String),

    #[error("not allowed: {0}")]
    Permission(String),

    #[error("input rejected: {0}")]
    Invalid(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// Something we did not expect and cannot explain to the user beyond "try again and tell
    /// an admin"; the detail goes to the log, not the browser.
    #[error("something went wrong: {0}")]
    Internal(String),

    #[error("{context}: {source}")]
    Context {
        context: String,
        #[source]
        source: Box<Error>,
    },
}

impl Error {
    /// Wrap an error with what we were trying to do, so the final message reads as a sentence.
    pub fn context(self, context: impl Into<String>) -> Error {
        Error::Context {
            context: context.into(),
            source: Box::new(self),
        }
    }

    pub fn config(msg: impl Into<String>) -> Error {
        Error::Config(msg.into())
    }
    pub fn game(msg: impl Into<String>) -> Error {
        Error::Game(msg.into())
    }
    pub fn permission(msg: impl Into<String>) -> Error {
        Error::Permission(msg.into())
    }
    pub fn invalid(msg: impl Into<String>) -> Error {
        Error::Invalid(msg.into())
    }
}

/// A value that must never leak into a log line, a `Debug` print, or a settings page.
///
/// Both the rcon password and the Discord webhook URL are bearer credentials: anyone who reads
/// one can do what the server does with it.
pub struct SecretString(String);

impl SecretString {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }
    /// The only sanctioned way to read the plaintext.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Clone for SecretString {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"***\"")
    }
}

impl serde::Serialize for SecretString {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str("***")
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
