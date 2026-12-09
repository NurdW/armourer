//! The board: what people have asked for, and the admin's decisions.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::auth::users::User;
use crate::mods::requests::{self, Comment, Kind, Request, Status};
use crate::web::AppState;
use crate::web::extract::{Admin, Authed};
use crate::web::html::Page;
use crate::web::pages::chrome;

/// Minutes left on a "apply when empty" wait for this request, if there is one.
fn queue_minutes_left(db: &crate::db::Db, request_id: i64) -> Option<i64> {
    crate::mods::queue::waits(db)
        .ok()?
        .into_iter()
        .find(|wait| wait.request_id == request_id)
        .and_then(|wait| crate::mods::queue::minutes_left(&wait))
}

#[derive(Template)]
#[template(path = "requests/list.html")]
struct ListPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    open: Vec<Request>,
    closed: Vec<Request>,
    mine: Vec<i64>,
}

#[derive(Template)]
#[template(path = "requests/new.html")]
struct NewPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    kind: String,
    title: String,
    why: String,
    url: String,
    kinds: Vec<(&'static str, &'static str)>,
}

#[derive(Template)]
#[template(path = "requests/detail.html")]
struct DetailPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    request: Request,
    comments: Vec<Comment>,
    my_vote: Option<i64>,
    can_withdraw: bool,
    can_decide: bool,
    can_stage: bool,
    can_fetch: bool,
    can_apply: bool,
    can_rollback: bool,
    /// Minutes left if this request is waiting for the server to empty; None when it is not.
    wait_minutes: Option<i64>,
    /// The ceiling an admin can ask for, so the page can state it before they click.
    wait_minutes_allowed: u32,
    /// What is sitting in the staging folder waiting to be applied.
    staged: Vec<StagedRow>,
    /// "de_nuke" if we can tell which map this request is about, so the page can say whether
    /// the server already has it.
    map_name: Option<String>,
    map_installed: bool,
}

/// One staged file, as the detail page shows it.
pub struct StagedRow {
    pub relpath: String,
    pub size_kb: u64,
    pub sha_short: String,
}

#[derive(Deserialize)]
pub struct NewForm {
    pub csrf: String,
    pub kind: String,
    pub title: String,
    pub why: String,
    pub url: String,
}

#[derive(Deserialize)]
pub struct VoteForm {
    pub csrf: String,
    /// `up` or `down`; a second press of the same one takes the vote back.
    pub value: String,
}

#[derive(Deserialize)]
pub struct CommentForm {
    pub csrf: String,
    pub body: String,
}

#[derive(Deserialize)]
pub struct DecideForm {
    pub csrf: String,
    /// `approve` or `reject`
    pub decision: String,
    pub note: String,
}

pub async fn list(State(state): State<AppState>, authed: Authed) -> impl IntoResponse {
    let all = requests::list(&state.db, false).unwrap_or_default();
    let open: Vec<Request> = all
        .iter()
        .filter(|r| !finished(r.status))
        .cloned()
        .collect();
    let closed: Vec<Request> = all
        .iter()
        .filter(|r| finished(r.status))
        .take(30)
        .cloned()
        .collect();
    let mine = all
        .iter()
        .filter(|r| r.requested_by == authed.user.id)
        .map(|r| r.id)
        .collect();
    let (user, is_admin, csrf, error, flash) = chrome(Some(&authed));
    Page(ListPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        open,
        closed,
        mine,
    })
}

fn finished(status: Status) -> bool {
    matches!(
        status,
        Status::Applied | Status::Rejected | Status::RolledBack | Status::Withdrawn
    )
}

pub async fn new_get(authed: Authed) -> impl IntoResponse {
    let (user, is_admin, csrf, error, flash) = chrome(Some(&authed));
    Page(NewPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        kind: String::new(),
        title: String::new(),
        why: String::new(),
        url: String::new(),
        kinds: kind_choices(),
    })
}

fn kind_choices() -> Vec<(&'static str, &'static str)> {
    vec![
        (Kind::MapWorkshop.as_str(), Kind::MapWorkshop.label()),
        (Kind::MapZip.as_str(), Kind::MapZip.label()),
        (Kind::Plugin.as_str(), Kind::Plugin.label()),
        (Kind::Extension.as_str(), Kind::Extension.label()),
        (Kind::Other.as_str(), Kind::Other.label()),
    ]
}

pub async fn new_post(
    State(state): State<AppState>,
    authed: Authed,
    Form(form): Form<NewForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response;
    }
    let kind = match Kind::parse(&form.kind) {
        Ok(kind) => kind,
        Err(err) => return render_error(&authed, &form, &err.to_string()),
    };
    match requests::create(
        &state.db,
        kind,
        &form.title,
        &form.why,
        Some(&form.url),
        authed.user.id,
    ) {
        Ok(request) => {
            state.notify.send(
                "request.new",
                format!(
                    "{} asked for {}: {}",
                    authed.user.display_name, request.title, request.why
                ),
            );
            axum::response::Redirect::to(&format!("/requests/{}", request.id)).into_response()
        }
        Err(err) => render_error(&authed, &form, &err.to_string()),
    }
}

fn render_error(authed: &Authed, form: &NewForm, message: &str) -> Response {
    let (user, is_admin, csrf, _, _) = chrome(Some(authed));
    Page(NewPage {
        user,
        is_admin,
        csrf,
        error: Some(message.to_string()),
        flash: None,
        kind: form.kind.clone(),
        title: form.title.clone(),
        why: form.why.clone(),
        url: form.url.clone(),
        kinds: kind_choices(),
    })
    .with_status(StatusCode::BAD_REQUEST)
    .into_response()
}

trait WithStatus {
    fn with_status(self, status: StatusCode) -> Response;
}
impl WithStatus for Page<NewPage> {
    fn with_status(self, status: StatusCode) -> Response {
        let mut response = self.into_response();
        *response.status_mut() = status;
        response
    }
}

pub async fn detail(
    State(state): State<AppState>,
    authed: Authed,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match build(&state, &authed, id, None, None) {
        Ok(page) => page.into_response(),
        Err(err) => err.into_response(),
    }
}

/// Render the detail page. A page that is showing a complaint about a form says so with a
/// 400, so a script (and a browser's network log) can tell the difference.
fn render(
    state: &AppState,
    authed: &Authed,
    id: i64,
    error: Option<String>,
    flash: Option<String>,
) -> Response {
    match build(state, authed, id, error.clone(), flash) {
        Ok(page) => {
            let mut response = page.into_response();
            if error.is_some() {
                *response.status_mut() = StatusCode::BAD_REQUEST;
            }
            response
        }
        Err(response) => response,
    }
}

/// Used by the upload page, which lives in its own module.
pub fn error_page(state: &AppState, authed: &Authed, id: i64, message: &str) -> Response {
    render(state, authed, id, Some(message.to_string()), None)
}

pub fn ok_page(state: &AppState, authed: &Authed, id: i64, flash: &str) -> Response {
    render(state, authed, id, None, Some(flash.to_string()))
}

fn build(
    state: &AppState,
    authed: &Authed,
    id: i64,
    error: Option<String>,
    flash: Option<String>,
) -> Result<Page<DetailPage>, Response> {
    let request = requests::by_id(&state.db, id)
        .map_err(|_| axum::response::Redirect::to("/requests").into_response())?;
    let comments = requests::comments(&state.db, id).unwrap_or_default();
    let my_vote = requests::my_vote(&state.db, id, authed.user.id).unwrap_or(None);
    let (user, is_admin, csrf, _, _) = chrome(Some(authed));
    Ok(Page(DetailPage {
        user,
        is_admin,
        csrf,
        error,
        flash,
        can_withdraw: requests::can_withdraw(&request, authed.user.id),
        can_decide: is_admin && matches!(request.status, Status::Pending),
        can_stage: is_admin && matches!(request.status, Status::Approved),
        can_fetch: is_admin
            && matches!(request.status, Status::Approved)
            && request.source_url.is_some()
            && !matches!(request.kind, crate::mods::requests::Kind::MapUpload),
        can_apply: is_admin && matches!(request.status, Status::Staged),
        map_name: crate::mods::maps::map_name_in(&request.title)
            .or_else(|| crate::mods::maps::map_name_in(&request.why)),
        map_installed: crate::mods::maps::map_name_in(&request.title)
            .or_else(|| crate::mods::maps::map_name_in(&request.why))
            .is_some_and(|name| crate::mods::maps::is_installed(&state.config.game_dir, &name)),
        wait_minutes: queue_minutes_left(&state.db, request.id),
        wait_minutes_allowed: state.config.apply_when_empty_minutes,
        staged: crate::mods::apply::staged_files(&state.db, request.id)
            .unwrap_or_default()
            .into_iter()
            .map(|file| StagedRow {
                relpath: file.target_relpath,
                size_kb: file.size_bytes / 1024,
                sha_short: file.sha256.chars().take(12).collect(),
            })
            .collect(),
        can_rollback: is_admin
            && matches!(request.status, Status::Applied)
            && crate::mods::apply::for_request(&state.db, request.id)
                .map(|backups| backups.iter().any(|b| b.restored_at.is_none()))
                .unwrap_or(false),
        request,
        comments,
        my_vote,
    }))
}

pub async fn vote(
    State(state): State<AppState>,
    authed: Authed,
    Path(id): Path<i64>,
    Form(form): Form<VoteForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response;
    }
    let value: i8 = match form.value.as_str() {
        "up" => 1,
        "down" => -1,
        _ => {
            return render(
                &state,
                &authed,
                id,
                Some("A vote is up or down.".into()),
                None,
            );
        }
    };
    match requests::vote(&state.db, id, authed.user.id, value) {
        Ok(score) => {
            let flash = format!("Your vote is counted. The total is now {score}.");
            render(&state, &authed, id, None, Some(flash))
        }
        Err(err) => render(&state, &authed, id, Some(err.to_string()), None),
    }
}

pub async fn comment(
    State(state): State<AppState>,
    authed: Authed,
    Path(id): Path<i64>,
    Form(form): Form<CommentForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response;
    }
    match requests::comment(&state.db, id, authed.user.id, &form.body) {
        Ok(()) => render(&state, &authed, id, None, Some("Said.".into())),
        Err(err) => render(&state, &authed, id, Some(err.to_string()), None),
    }
}

pub async fn withdraw(
    State(state): State<AppState>,
    authed: Authed,
    Path(id): Path<i64>,
    Form(form): Form<VoteForm>,
) -> Response {
    if let Err(response) = authed.check_csrf(&form.csrf) {
        return response;
    }
    // The button only appears for the person who asked, but a POST is a POST: the rule is
    // checked here as well, or the button would be the only thing protecting a request.
    let request = match requests::by_id(&state.db, id) {
        Ok(request) => request,
        Err(err) => return render(&state, &authed, id, Some(err.to_string()), None),
    };
    if !requests::can_withdraw(&request, authed.user.id) {
        return render(
            &state,
            &authed,
            id,
            Some("Only the person who asked for it can take it off the board.".into()),
            None,
        );
    }
    match requests::transition(&state.db, id, Status::Withdrawn, Some(authed.user.id), None) {
        Ok(_) => render(&state, &authed, id, None, Some("Withdrawn.".into())),
        Err(err) => render(&state, &authed, id, Some(err.to_string()), None),
    }
}

/// Approve or reject. The note is not optional for a refusal: "no" tells the person
/// nothing, and they are the one who has to live with the answer.
pub async fn decide(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    Form(form): Form<DecideForm>,
) -> Response {
    if let Err(response) = admin.0.check_csrf(&form.csrf) {
        return response;
    }
    let to = match form.decision.as_str() {
        "approve" => Status::Approved,
        "reject" => Status::Rejected,
        _ => {
            return render(
                &state,
                &admin.0,
                id,
                Some("I do not know that decision.".into()),
                None,
            );
        }
    };
    let note = form.note.trim();
    if to == Status::Rejected && note.is_empty() {
        return render(
            &state,
            &admin.0,
            id,
            Some("Say why when you turn one down — a word is enough.".into()),
            None,
        );
    }
    let note = (!note.is_empty()).then_some(note);
    match requests::transition(&state.db, id, to, Some(admin.0.user.id), note) {
        Ok(request) => {
            state.notify.send(
                if to == Status::Approved {
                    "request.approved"
                } else {
                    "request.rejected"
                },
                format!(
                    "{} {} {}: {}",
                    admin.0.user.display_name,
                    if to == Status::Approved {
                        "approved"
                    } else {
                        "declined"
                    },
                    request.title,
                    note.unwrap_or("no note given")
                ),
            );
            render(&state, &admin.0, id, None, Some("Decided.".into()))
        }
        Err(err) => render(&state, &admin.0, id, Some(err.to_string()), None),
    }
}
