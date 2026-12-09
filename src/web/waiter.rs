//! The background task that honours "apply when the server is empty".
//!
//! An admin says *now*; the change goes on later, when the last player has logged off and
//! nobody's round is cut short. The wait is bounded: an unbounded one is a change that never
//! happens while everyone believes it is coming, so on expiry the row is deleted, the request
//! stays `staged`, and the person who asked is told.

use std::time::Duration;

use crate::mods::queue;
use crate::web::AppState;
use crate::web::audit;

/// How often to look at the server and the list of waits.
const POLL: Duration = Duration::from_secs(5);

pub async fn watch_for_empty(state: AppState) {
    loop {
        tokio::time::sleep(POLL).await;
        tick(&state).await;
    }
}

/// One look at the list. Split out so a test can drive it without waiting five seconds.
pub async fn tick(state: &AppState) {
    let waits = match queue::waits(&state.db) {
        Ok(waits) => waits,
        Err(err) => {
            tracing::warn!(%err, "could not read the apply-when-empty list");
            return;
        }
    };
    for wait in waits {
        let snapshot = state.cache.get().await;
        let Some(minutes_left) = queue::minutes_left(&wait) else {
            let _ = queue::stop_waiting(&state.db, wait.request_id);
            audit::record(
                &state.db,
                wait.requested_by,
                "request.wait.expired",
                &format!("#{} stayed staged", wait.request_id),
            )
            .ok();
            state.notify.send(
                "request.wait.expired",
                format!(
                    "request #{} is still staged: the server never emptied within the time you \
                     gave it",
                    wait.request_id
                ),
            );
            continue;
        };
        // An empty player list from a server that is not answering means nothing, so the
        // server has to be up before "empty" counts.
        let empty = snapshot.status.up && snapshot.status.players.is_empty();
        if !empty {
            tracing::debug!(
                request_id = wait.request_id,
                minutes_left,
                "still waiting for the server to empty"
            );
            continue;
        }
        // Same one-action-at-a-time rule as every other apply: if an admin is mid-restart,
        // this waits for the next tick rather than racing them.
        let Ok(_guard) = state.control_busy.try_lock() else {
            continue;
        };
        let flow = queue::Flow {
            db: &state.db,
            config: &state.config,
            control: &state.control,
            cache: &state.cache,
            notify: &state.notify,
            actor: wait.requested_by,
        };
        let outcome = queue::apply_one(&flow, wait.request_id, false).await;
        let _ = queue::stop_waiting(&state.db, wait.request_id);
        tracing::info!(
            request_id = wait.request_id,
            outcome = %outcome.sentence(),
            "applied a change that was waiting for the server to empty"
        );
    }
}
