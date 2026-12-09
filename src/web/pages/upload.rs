//! Uploading a file from the browser instead of pointing at one.
//!
//! Same destination as the download path and the same checks — one door or two, the rules do
//! not change. The size limit is enforced by axum while the body streams, so a 2 GB upload
//! does not turn into a 2 GB allocation.
//!
//! A multipart body is not parsed by the shared CSRF layer (that one only looks at ordinary
//! form posts), so this page checks the token itself.

use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::Response;

use crate::mods::requests::Status;
use crate::mods::safepath::Limits;
use crate::mods::stage;
use crate::web::AppState;
use crate::web::extract::Admin;
use crate::web::pages::requests;

/// `POST /requests/{id}/upload` — one file, in a form field called `file`.
pub async fn upload(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Response {
    let mut csrf: Option<String> = None;
    let mut file_name: Option<String> = None;
    let mut file_bytes: Option<Vec<u8>> = None;

    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                return bad_request(&state, &admin, id, &format!("the upload broke: {err}"));
            }
        };
        match field.name().unwrap_or_default().to_string().as_str() {
            "csrf" => csrf = field.text().await.ok(),
            "file" => {
                file_name = field.file_name().map(|name| name.to_string());
                // Read it a chunk at a time so the size limit is ours to enforce: axum's own
                // limit reports a generic "bad multipart" error, which would be a confusing
                // thing to show someone who simply picked a big file.
                let limit = (state.config.upload_limit_mb as usize) * 1024 * 1024;
                let mut buf: Vec<u8> = Vec::new();
                let mut failure: Option<Response> = None;
                loop {
                    match field.chunk().await {
                        Ok(Some(chunk)) if buf.len() + chunk.len() > limit => {
                            failure = Some(too_large(&state, &admin, id));
                            break;
                        }
                        Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
                        Ok(None) => break,
                        Err(err) => {
                            failure = Some(bad_request(
                                &state,
                                &admin,
                                id,
                                &format!("the upload broke part-way: {err}"),
                            ));
                            break;
                        }
                    }
                }
                if let Some(response) = failure {
                    return response;
                }
                file_bytes = Some(buf);
            }
            // Anything else in the form is ignored, but it still has to be read out of the
            // stream or the next field never arrives.
            _ => {
                field.bytes().await.ok();
            }
        }
    }

    if csrf.as_deref() != Some(admin.0.csrf.as_str()) {
        return forbidden(&state, &admin, id);
    }
    let request = match crate::mods::requests::by_id(&state.db, id) {
        Ok(request) => request,
        Err(err) => return bad_request(&state, &admin, id, &err.to_string()),
    };
    // Only an approved request can be staged, so an upload cannot be used to park arbitrary
    // files on the machine before anyone has agreed to them.
    if request.status != Status::Approved {
        return bad_request(
            &state,
            &admin,
            id,
            "only an approved request can be staged — approve it first",
        );
    }
    let Some(bytes) = file_bytes else {
        return bad_request(&state, &admin, id, "there was no file in that form");
    };
    // A browser may send a full path; only the last piece is a name.
    let name = file_name
        .as_deref()
        .unwrap_or("upload.zip")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("upload.zip")
        .to_string();
    if !name.to_ascii_lowercase().ends_with(".zip") {
        return bad_request(
            &state,
            &admin,
            id,
            "upload the map as a .zip — that is the only thing I can check properly",
        );
    }

    let dir = stage::staging_dir(&state.config.state_dir, id);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        return bad_request(
            &state,
            &admin,
            id,
            &format!("could not create the staging folder: {err}"),
        );
    }
    let archive = dir.join("upload.zip");
    if let Err(err) = std::fs::write(&archive, &bytes) {
        return bad_request(
            &state,
            &admin,
            id,
            &format!("could not save the upload: {err}"),
        );
    }

    match stage::stage_map_archive(&archive, &dir, &Limits::default()) {
        Ok((map_name, files)) => {
            for file in &files {
                stage::record(&state.db, id, "map", file).ok();
            }
            crate::web::audit::record(
                &state.db,
                Some(admin.0.user.id),
                "request.stage",
                &format!("#{} {} ({} files)", id, map_name, files.len()),
            )
            .ok();
            // The archive itself is not needed once the files are out of it.
            std::fs::remove_file(&archive).ok();
            requests::ok_page(
                &state,
                &admin.0,
                id,
                &format!(
                    "Staged {map_name}: {} file(s) waiting to be applied.",
                    files.len()
                ),
            )
        }
        Err(err) => {
            // Nothing was installed, and the archive we were handed is not kept around.
            std::fs::remove_file(&archive).ok();
            bad_request(&state, &admin, id, &err.to_string())
        }
    }
}

fn bad_request(state: &AppState, admin: &Admin, id: i64, message: &str) -> Response {
    requests::error_page(state, &admin.0, id, message)
}

fn forbidden(state: &AppState, admin: &Admin, id: i64) -> Response {
    let mut response =
        requests::error_page(state, &admin.0, id, "that form was not from this site");
    *response.status_mut() = StatusCode::FORBIDDEN;
    response
}

fn too_large(state: &AppState, admin: &Admin, id: i64) -> Response {
    let limit = state.config.upload_limit_mb;
    let mut response = requests::error_page(
        state,
        &admin.0,
        id,
        &format!("that file is bigger than the {limit} MB upload limit"),
    );
    *response.status_mut() = StatusCode::PAYLOAD_TOO_LARGE;
    response
}
