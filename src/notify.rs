//! Discord notifications, so you hear about the server without watching a page.
//!
//! Sending happens in a background task: a slow or broken Discord must never make a page
//! load slowly, and a dropped message is a small loss next to a hung request. The webhook
//! URL is a bearer secret — anyone who has it can post as your bot — so it is never logged.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::config::Config;
use crate::error::{Error, Result, SecretString};

/// Identical messages inside this window are dropped. A flapping network interface should
/// produce one Discord message, not forty.
pub const COALESCE_WINDOW: Duration = Duration::from_secs(60);
/// Enough room for a burst; past this we drop and log rather than grow without bound.
const QUEUE: usize = 32;

/// The events you can ask for in `config.events`. Unknown names are refused at startup so a
/// typo does not silently mean "no notifications".
pub const EVENTS: &[&str] = &[
    "server.down",
    "server.recovered",
    "server.control",
    "user.register",
    "user.login-failed",
    "request.new",
    "request.approved",
    "request.rejected",
    "request.applied",
    "request.rolled-back",
    "request.wait.expired",
    "admins.changed",
    "rotation.saved",
    "settings.changed",
];

pub fn is_known_event(name: &str) -> bool {
    EVENTS.contains(&name)
}

struct Job {
    key: String,
    text: String,
}

/// Cheap to clone; `None` inside means "notifications are off".
#[derive(Clone)]
pub struct Notifier {
    tx: Option<mpsc::Sender<Job>>,
    enabled: Arc<Mutex<Vec<String>>>,
}

impl Notifier {
    /// A notifier that does nothing. Used by tests and by a config with no webhook.
    pub fn disabled() -> Notifier {
        Notifier {
            tx: None,
            enabled: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Start the background sender if the config asks for one.
    pub fn from_config(config: &Config) -> Result<Notifier> {
        let Some(webhook) = config.notify.discord_webhook.clone() else {
            return Ok(Notifier::disabled());
        };
        for event in &config.notify.events {
            if !is_known_event(event) {
                return Err(Error::config(format!(
                    "notify.events contains {event:?}; the names are {}",
                    EVENTS.join(", ")
                )));
            }
        }
        let enabled = if config.notify.events.is_empty() {
            EVENTS.iter().map(|s| s.to_string()).collect()
        } else {
            config.notify.events.clone()
        };
        Ok(Notifier::spawn(webhook, enabled))
    }

    /// Start a sender for a given URL. Split out so tests can point it at a fake server.
    pub fn spawn(webhook: SecretString, enabled: Vec<String>) -> Notifier {
        let (tx, rx) = mpsc::channel::<Job>(QUEUE);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();
        tokio::spawn(sender(client, webhook.expose().to_string(), rx));
        Notifier {
            tx: Some(tx),
            enabled: Arc::new(Mutex::new(enabled)),
        }
    }

    /// Deliberately terse: a debug print of a notifier must not be able to leak a webhook
    /// URL or a message body.
    pub fn is_enabled(&self) -> bool {
        self.tx.is_some()
    }

    /// Fire and forget. Returns false when the message was not queued, which is never a
    /// reason to fail the thing that triggered it.
    pub fn send(&self, event: &str, text: impl Into<String>) -> bool {
        let Some(tx) = &self.tx else {
            return false;
        };
        if !self
            .enabled
            .lock()
            .expect("notify lock poisoned")
            .iter()
            .any(|e| e == event)
        {
            return false;
        }
        let job = Job {
            key: event.to_string(),
            text: text.into(),
        };
        // `try_send` rather than `send().await`: a full queue means Discord is not keeping up
        // and the page that triggered this should not care.
        match tx.try_send(job) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(job)) => {
                tracing::warn!(event = %job.key, "discord queue is full, dropping a message");
                false
            }
            Err(_) => false,
        }
    }
}

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notifier")
            .field("enabled", &self.tx.is_some())
            .finish()
    }
}

async fn sender(client: reqwest::Client, webhook: String, mut rx: mpsc::Receiver<Job>) {
    let mut last_sent: HashMap<String, Instant> = HashMap::new();
    while let Some(job) = rx.recv().await {
        if last_sent
            .get(&job.key)
            .is_some_and(|previous| previous.elapsed() < COALESCE_WINDOW)
        {
            tracing::debug!(event = %job.key, "notifying Discord again too soon, skipped");
            continue;
        }
        last_sent.insert(job.key.clone(), Instant::now());
        match post(&client, &webhook, &job.text).await {
            Ok(()) => {}
            Err(first) => {
                // One retry, shortly. Discord rate limits answer with 429 and a wait time;
                // if that is what happened we would rather miss one message than pile up.
                tokio::time::sleep(Duration::from_millis(500)).await;
                match post(&client, &webhook, &job.text).await {
                    Ok(()) => {}
                    Err(second) => tracing::warn!(
                        error = %first,
                        error2 = %second,
                        event = %job.key,
                        "could not post to Discord"
                    ),
                }
            }
        }
    }
}

async fn post(client: &reqwest::Client, webhook: &str, text: &str) -> Result<()> {
    let response = client
        .post(webhook)
        .json(&serde_json::json!({ "content": text }))
        .send()
        .await
        .map_err(|e| Error::Game(format!("discord request failed: {e}")))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    // The body of a webhook error can echo the URL, so we do not include it.
    Err(Error::Game(format!("discord answered {status}")))
}

/// The wording for a poller event, kept here so the message reads the same wherever it
/// comes from.
pub fn describe_down(problem: &str, unit: &str) -> String {
    format!(":red_circle: The game server is not answering. Unit `{unit}` — {problem}")
}

pub fn describe_recovered(unit: &str) -> String {
    format!(":green_circle: The game server (`{unit}`) is answering again.")
}

pub fn describe_control(actor: &str, verb: &str, detail: &str) -> String {
    format!(":wrench: {actor} asked to {verb} the server — {detail}")
}
