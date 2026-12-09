//! Signing in, registering with an invite code, and signing out.

use askama::Template;
use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::auth::users::User;
use crate::auth::{invites, sessions, users};
use crate::db::ids;
use crate::web::cookies::{self, CSRF_COOKIE, SESSION_COOKIE};
use crate::web::extract::{Authed, Ip, next_target};
use crate::web::html::Page;
use crate::web::{AppState, audit};

/// One hour is plenty: it only has to survive the time between opening the page and typing.
const CSRF_COOKIE_SECONDS: u64 = 3600;

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    username: String,
    next: String,
}

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterPage {
    user: Option<User>,
    is_admin: bool,
    csrf: String,
    error: Option<String>,
    flash: Option<String>,
    invite: String,
    username: String,
    display_name: String,
}

#[derive(Deserialize)]
pub struct NextQuery {
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    csrf: String,
    next: Option<String>,
    username: String,
    password: String,
}

#[derive(Deserialize)]
pub struct RegisterForm {
    csrf: String,
    invite: String,
    username: String,
    display_name: String,
    password: String,
}

#[derive(Deserialize)]
pub struct CsrfOnly {
    csrf: String,
}

pub async fn login_get(
    State(state): State<AppState>,
    Query(query): Query<NextQuery>,
) -> impl IntoResponse {
    let token = ids::random_csrf();
    let page = LoginPage {
        user: None,
        is_admin: false,
        csrf: token.clone(),
        error: None,
        flash: None,
        username: String::new(),
        next: next_target(query.next.as_deref()).to_string(),
    };
    login_page_response(&state, page, StatusCode::OK, token)
}

pub async fn login_post(
    State(state): State<AppState>,
    Ip(ip): Ip,
    headers: axum::http::HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let next = next_target(form.next.as_deref()).to_string();
    let again = |error: String, status: StatusCode| {
        let token = ids::random_csrf();
        login_page_response(
            &state,
            LoginPage {
                user: None,
                is_admin: false,
                csrf: token.clone(),
                error: Some(error),
                flash: None,
                username: form.username.clone(),
                next: next.clone(),
            },
            status,
            token,
        )
    };

    if let Some(message) = state.attempts.check(ip) {
        return again(message, StatusCode::TOO_MANY_REQUESTS);
    }
    // Before you have a session there is nothing to tie the form to, so the token lives in a
    // short cookie that only this site can read and the form has to repeat.
    if cookies::read(&headers, CSRF_COOKIE).as_deref() != Some(form.csrf.as_str()) {
        return again(
            "That form had gone stale. Try again.".into(),
            StatusCode::FORBIDDEN,
        );
    }

    match users::authenticate(&state.db, &form.username, &form.password) {
        Ok(Some(user)) => {
            state.attempts.success(ip);
            let hours = state.config.session_hours;
            let secure = state.config.cookie_secure();
            match sessions::create(&state.db, user.id, hours, Some(&ip.to_string())) {
                Ok(token) => {
                    audit::record(&state.db, Some(&user.username), "login", "signed in").ok();
                    let mut response = Redirect::to(&next).into_response();
                    set_cookie(
                        &mut response,
                        SESSION_COOKIE,
                        &token,
                        u64::from(hours) * 3600,
                        secure,
                    );
                    clear_cookie(&mut response, CSRF_COOKIE, secure);
                    response
                }
                Err(_) => again(
                    "Something went wrong. Try once more.".into(),
                    StatusCode::INTERNAL_SERVER_ERROR,
                ),
            }
        }
        Ok(None) => {
            state.attempts.failure(ip);
            tracing::info!(%ip, username = %form.username, "failed sign-in");
            state.notify.send(
                "user.login-failed",
                format!("Someone failed to sign in as {} from {ip}", form.username),
            );
            again(
                "That username and password do not match — and that is all we will say, even \
                 to you."
                    .into(),
                StatusCode::UNAUTHORIZED,
            )
        }
        Err(_) => again(
            "The database is not answering.".into(),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

pub async fn register_get(State(state): State<AppState>) -> impl IntoResponse {
    let token = ids::random_csrf();
    let page = RegisterPage {
        user: None,
        is_admin: false,
        csrf: token.clone(),
        error: None,
        flash: None,
        invite: String::new(),
        username: String::new(),
        display_name: String::new(),
    };
    (
        AppendHeaders([(
            header::SET_COOKIE,
            cookies::set(
                CSRF_COOKIE,
                &token,
                Some(CSRF_COOKIE_SECONDS),
                state.config.cookie_secure(),
            ),
        )]),
        Page(page),
    )
}

pub async fn register_post(
    State(state): State<AppState>,
    Ip(ip): Ip,
    headers: axum::http::HeaderMap,
    Form(form): Form<RegisterForm>,
) -> Response {
    let again = |error: String, status: StatusCode| -> Response {
        let token = ids::random_csrf();
        let mut response = Page(RegisterPage {
            user: None,
            is_admin: false,
            csrf: token.clone(),
            error: Some(error),
            flash: None,
            invite: form.invite.clone(),
            username: form.username.clone(),
            display_name: form.display_name.clone(),
        })
        .into_response();
        response.headers_mut().append(
            header::SET_COOKIE,
            cookies::set(
                CSRF_COOKIE,
                &token,
                Some(CSRF_COOKIE_SECONDS),
                state.config.cookie_secure(),
            ),
        );
        *response.status_mut() = status;
        response
    };

    if let Some(message) = state.attempts.check(ip) {
        return again(message, StatusCode::TOO_MANY_REQUESTS);
    }
    if cookies::read(&headers, CSRF_COOKIE).as_deref() != Some(form.csrf.as_str()) {
        return again(
            "That form had gone stale. Try again.".into(),
            StatusCode::FORBIDDEN,
        );
    }
    if !invites::is_usable(&state.db, &form.invite) {
        let why = invites::explain_refusal(&state.db, &form.invite)
            .unwrap_or_else(|| "That invite code is not usable.".into());
        state.attempts.failure(ip);
        return again(why, StatusCode::FORBIDDEN);
    }

    // The first account has to be an admin or nobody can ever make a second one.
    let role = if users::count_admins(&state.db).unwrap_or(0) == 0 {
        crate::auth::users::Role::Admin
    } else {
        crate::auth::users::Role::Player
    };

    match users::create(
        &state.db,
        &form.username,
        &form.display_name,
        &form.password,
        role,
    ) {
        Ok(user) => {
            if let Err(err) = invites::mark_used(&state.db, &form.invite, user.id) {
                tracing::warn!(error = %err, "account created but invite not marked used");
            }
            audit::record(
                &state.db,
                Some(&user.username),
                "register",
                "account created",
            )
            .ok();
            let hours = state.config.session_hours;
            match sessions::create(&state.db, user.id, hours, Some(&ip.to_string())) {
                Ok(token) => {
                    let mut response = Redirect::to("/").into_response();
                    set_cookie(
                        &mut response,
                        SESSION_COOKIE,
                        &token,
                        u64::from(hours) * 3600,
                        state.config.cookie_secure(),
                    );
                    clear_cookie(&mut response, CSRF_COOKIE, state.config.cookie_secure());
                    response
                }
                Err(_) => again("Account made — sign in now.".into(), StatusCode::SEE_OTHER),
            }
        }
        Err(err) => again(err.to_string(), StatusCode::BAD_REQUEST),
    }
}

pub async fn logout(
    State(state): State<AppState>,
    authed: Authed,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if authed.check_csrf(&form.csrf).is_ok() {
        sessions::revoke(&state.db, &authed.token).ok();
        audit::record(
            &state.db,
            Some(&authed.user.username),
            "logout",
            "signed out",
        )
        .ok();
    }
    let mut response = Redirect::to("/login").into_response();
    clear_cookie(&mut response, SESSION_COOKIE, state.config.cookie_secure());
    response
}

fn login_page_response(
    state: &AppState,
    page: LoginPage,
    status: StatusCode,
    csrf: String,
) -> Response {
    let mut response = Page(page).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        cookies::set(
            CSRF_COOKIE,
            &csrf,
            Some(CSRF_COOKIE_SECONDS),
            state.config.cookie_secure(),
        ),
    );
    *response.status_mut() = status;
    response
}

fn set_cookie(response: &mut Response, name: &str, value: &str, seconds: u64, secure: bool) {
    response.headers_mut().append(
        header::SET_COOKIE,
        cookies::set(name, value, Some(seconds), secure),
    );
}

fn clear_cookie(response: &mut Response, name: &str, secure: bool) {
    response
        .headers_mut()
        .append(header::SET_COOKIE, cookies::clear(name, secure));
}
