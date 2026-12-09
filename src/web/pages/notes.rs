//! The notes page: small notices with an audience.
//!
//! Anyone signed in can post; only admins can post *for admins only* or pin. Both of those
//! are checked here and again in the data layer, because the page is the part someone will
//! eventually rewrite.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::notes::{self, Audience};
use crate::web::AppState;
use crate::web::audit;
use crate::web::extract::{Admin, Authed};
use crate::web::html::Page;
use crate::web::pages::chrome;

#[derive(Template)]
#[template(path = "notes.html")]
struct NotesPage {
    user: Option<crate::auth::users::User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    notes: Vec<Card>,
    /// The body limit, so the textarea can say what it will accept.
    max_body: usize,
}

struct Card {
    id: i64,
    title: String,
    body: String,
    author_name: String,
    created_at: String,
    edited: bool,
    pinned: bool,
    admins_only: bool,
    can_edit: bool,
}

async fn build(
    state: &AppState,
    authed: &Authed,
    error: Option<String>,
    flash: Option<String>,
) -> NotesPage {
    let cards = notes::visible(&state.db, authed.is_admin())
        .unwrap_or_default()
        .into_iter()
        .map(|note| Card {
            can_edit: notes::can_edit(&note, authed.user.id, authed.is_admin()),
            edited: note.updated_at != note.created_at,
            id: note.id,
            title: note.title,
            body: note.body,
            author_name: note.author_name,
            created_at: note.created_at,
            pinned: note.pinned,
            admins_only: note.admins_only,
        })
        .collect();
    let (user, is_admin, csrf, _, _) = chrome(Some(authed));
    NotesPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        notes: cards,
        max_body: notes::MAX_BODY,
    }
}

pub async fn page(State(state): State<AppState>, authed: Authed) -> Response {
    Page(build(&state, &authed, None, None).await).into_response()
}

#[derive(Deserialize)]
pub struct NewForm {
    csrf: String,
    title: String,
    body: String,
    /// Absent means "everyone", which is the safe default.
    admins_only: Option<String>,
}

pub async fn create(
    State(state): State<AppState>,
    authed: Authed,
    Form(form): Form<NewForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response.into_response();
    }
    // Only an admin may aim a note at admins; a player ticking the box gets a note for
    // everyone, not an error page they cannot do anything about.
    let audience = if authed.is_admin() && form.admins_only.is_some() {
        Audience::Admins
    } else {
        Audience::Everyone
    };
    match notes::create(&state.db, &form.title, &form.body, audience, authed.user.id) {
        Ok(note) => Page(
            build(
                &state,
                &authed,
                None,
                Some(format!("Posted “{}”.", note.title)),
            )
            .await,
        )
        .into_response(),
        Err(err) => {
            let mut response =
                Page(build(&state, &authed, Some(err.to_string()), None).await).into_response();
            // A rejected note is the caller's mistake, so it says so in the status line as
            // well as on the page.
            *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
            response
        }
    }
}

#[derive(Deserialize)]
pub struct EditForm {
    csrf: String,
    title: String,
    body: String,
    admins_only: Option<String>,
}

pub async fn edit(
    State(state): State<AppState>,
    authed: Authed,
    Path(id): Path<i64>,
    Form(form): Form<EditForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response.into_response();
    }
    async fn back(
        state: &AppState,
        authed: &Authed,
        error: Option<String>,
        flash: Option<String>,
    ) -> Response {
        Page(build(state, authed, error, flash).await).into_response()
    }
    let note = match notes::by_id(&state.db, id) {
        Ok(note) => note,
        Err(err) => return back(&state, &authed, Some(err.to_string()), None).await,
    };
    if !notes::can_edit(&note, authed.user.id, authed.is_admin()) {
        return back(
            &state,
            &authed,
            Some(
                "only the person who wrote it can change that, and only until an admin pins it"
                    .to_string(),
            ),
            None,
        )
        .await;
    }
    // An admin can put a note out to admins or take it back to everyone; anyone else editing
    // keeps whatever audience the note already had.
    let audience = if note.admins_only || (authed.is_admin() && form.admins_only.is_some()) {
        Audience::Admins
    } else {
        Audience::Everyone
    };
    match notes::edit(&state.db, id, &form.title, &form.body, audience) {
        Ok(note) => {
            audit::record(
                &state.db,
                Some(authed.user.id),
                "note.edit",
                &format!("#{id} ({})", note.title),
            )
            .ok();
            back(
                &state,
                &authed,
                None,
                Some(format!("Updated “{}”.", note.title)),
            )
            .await
        }
        Err(err) => {
            let mut response = back(&state, &authed, Some(err.to_string()), None).await;
            *response.status_mut() = axum::http::StatusCode::BAD_REQUEST;
            response
        }
    }
}

#[derive(Deserialize)]
pub struct PinForm {
    csrf: String,
    /// The form posts the state it wants: "1" to pin, absent to unpin.
    pinned: Option<String>,
}

pub async fn pin(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    Form(form): Form<PinForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response.into_response();
    }
    let pinned = form.pinned.is_some();
    match notes::set_pinned(&state.db, id, pinned) {
        Ok(note) => {
            audit::record(
                &state.db,
                Some(admin.0.user.id),
                if pinned { "note.pin" } else { "note.unpin" },
                &format!("#{id} ({})", note.title),
            )
            .ok();
            Page(
                build(
                    &state,
                    &admin.0,
                    None,
                    Some(format!(
                        "{} “{}”.",
                        if pinned { "Pinned" } else { "Unpinned" },
                        note.title
                    )),
                )
                .await,
            )
            .into_response()
        }
        Err(err) => {
            Page(build(&state, &admin.0, Some(err.to_string()), None).await).into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct DeleteForm {
    csrf: String,
}

pub async fn remove(
    State(state): State<AppState>,
    authed: Authed,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response.into_response();
    }
    let note = match notes::by_id(&state.db, id) {
        Ok(note) => note,
        Err(err) => {
            return Page(build(&state, &authed, Some(err.to_string()), None).await).into_response();
        }
    };
    if !notes::can_edit(&note, authed.user.id, authed.is_admin()) {
        return Page(
            build(
                &state,
                &authed,
                Some(
                    "only the person who wrote it can delete that, and only until an admin pins it"
                        .to_string(),
                ),
                None,
            )
            .await,
        )
        .into_response();
    }
    match notes::remove(&state.db, id) {
        Ok(()) => {
            audit::record(
                &state.db,
                Some(authed.user.id),
                "note.delete",
                &format!("#{id} ({})", note.title),
            )
            .ok();
            Page(build(&state, &authed, None, Some("Note deleted.".to_string())).await)
                .into_response()
        }
        Err(err) => Page(build(&state, &authed, Some(err.to_string()), None).await).into_response(),
    }
}
