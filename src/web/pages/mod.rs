//! The pages. One module per page, each with its template next to it in `templates/`.

pub mod admins;
pub mod apply;
pub mod auth;
pub mod backups;
pub mod dashboard;
pub mod logs;
pub mod mods;
pub mod notes;
pub mod players;
pub mod requests;
pub mod server;
pub mod settings;
pub mod upload;
pub mod users;

use crate::auth::users::User;
use crate::web::extract::Authed;

/// The fields every template needs to draw the shared header.
///
/// Returned as a tuple to spread into a page struct: `Self { ..chrome(auth), .. }`.
pub fn chrome(
    auth: Option<&Authed>,
) -> (Option<User>, bool, String, Option<String>, Option<String>) {
    match auth {
        Some(a) => (
            Some(a.user.clone()),
            a.is_admin(),
            a.csrf.clone(),
            None,
            None,
        ),
        None => (None, false, String::new(), None, None),
    }
}
