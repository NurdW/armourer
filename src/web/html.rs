//! Turning an askama template into an axum response.
//!
//! askama used to ship `askama_axum` for this; newer askama dropped integration crates, so
//! the whole integration is these twenty lines — which is arguably how it should have been.

use axum::http::header::CONTENT_TYPE;
use axum::response::{Html, IntoResponse, Response};

use crate::error::{Error, Result};

/// A template that renders to a page.
pub struct Page<T: askama::Template>(pub T);

impl<T: askama::Template> Page<T> {
    fn body(template: &T) -> Result<String> {
        template.render().map_err(|e| {
            // A template that fails to render is a bug of ours, not something the player can
            // fix, so it goes to the log as well as the response.
            tracing::error!(error = %e, "template failed to render");
            Error::Internal(format!("template failed to render: {e}"))
        })
    }
}

impl<T: askama::Template> IntoResponse for Page<T> {
    fn into_response(self) -> Response {
        match Self::body(&self.0) {
            Ok(body) => Html(body).into_response(),
            Err(err) => err.into_response(),
        }
    }
}

/// A template that renders to a fragment for htmx to swap in. Same thing, different header
/// so htmx knows it is HTML and not a script.
pub struct Fragment<T: askama::Template>(pub T);

impl<T: askama::Template> IntoResponse for Fragment<T> {
    fn into_response(self) -> Response {
        match Page::body(&self.0) {
            Ok(body) => ([(CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response(),
            Err(err) => err.into_response(),
        }
    }
}
