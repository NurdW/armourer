//! Accounts: passwords, invite codes, users and sessions.
//!
//! There is no self-service password reset by design — nothing in this system can prove who
//! you are, because there is no email address to prove it to. An admin runs
//! `arm user passwd <name>` and tells you the new one.

pub mod invites;
pub mod passwords;
pub mod sessions;
pub mod users;

pub use users::Role;
