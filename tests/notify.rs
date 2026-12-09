//! Discord notifications, against a fake Discord.

use std::time::{Duration, Instant};

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use armourer::config::Config;
use armourer::error::SecretString;
use armourer::notify::Notifier;

fn all() -> Vec<String> {
    armourer::notify::EVENTS
        .iter()
        .map(|s| s.to_string())
        .collect()
}

async fn webhook(status: u16) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/hook"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    server
}

/// Poll until the fake Discord has seen `want` requests. The sender is a background task,
/// so there is always a moment where a message is still in flight.
async fn wait_for_hits(server: &MockServer, want: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if hits(server).await >= want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "the webhook had {} of the {want} requests we expected",
        hits(server).await
    );
}

async fn hits(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

#[tokio::test]
async fn a_message_reaches_the_webhook() {
    let server = webhook(204).await;
    let notifier = Notifier::spawn(SecretString::new(format!("{}/hook", server.uri())), all());
    assert!(notifier.send("server.down", "the server is not answering"));

    wait_for_hits(&server, 1).await;
    let body =
        String::from_utf8(server.received_requests().await.unwrap()[0].body.clone()).unwrap();
    assert!(body.contains("the server is not answering"), "got: {body}");
    assert!(
        body.contains("content"),
        "Discord wants a content field: {body}"
    );
}

#[tokio::test]
async fn an_event_you_did_not_ask_for_is_not_sent() {
    let server = webhook(204).await;
    let notifier = Notifier::spawn(
        SecretString::new(format!("{}/hook", server.uri())),
        vec!["server.down".to_string()],
    );
    assert!(
        !notifier.send("user.register", "someone joined"),
        "not in the list"
    );
    assert!(notifier.send("server.down", "down"));

    wait_for_hits(&server, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(hits(&server).await, 1, "only the event you asked for");
}

#[tokio::test]
async fn the_same_event_twice_in_a_minute_is_posted_once() {
    // A network that flaps six times should produce one message, not six.
    let server = webhook(204).await;
    let notifier = Notifier::spawn(SecretString::new(format!("{}/hook", server.uri())), all());
    for _ in 0..5 {
        notifier.send("server.down", "down again");
    }
    wait_for_hits(&server, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hits(&server).await, 1);
}

#[tokio::test]
async fn a_webhook_that_fails_is_tried_once_more() {
    let server = webhook(500).await;
    let notifier = Notifier::spawn(SecretString::new(format!("{}/hook", server.uri())), all());
    notifier.send("server.down", "down");
    wait_for_hits(&server, 2).await;
    assert!(hits(&server).await <= 2, "one retry, not a retry storm");
}

#[tokio::test]
async fn a_notifier_with_no_webhook_does_nothing_quietly() {
    let notifier = Notifier::disabled();
    assert!(!notifier.is_enabled());
    assert!(!notifier.send("server.down", "nobody is listening"));
}

#[tokio::test]
async fn a_typo_in_the_event_list_is_refused_at_startup() {
    // Better than silently meaning "no notifications ever".
    let config = Config::parse(
        r#"
listen = "127.0.0.1:0"
base_url = "https://arm.test"
data_dir = "/tmp"
state_dir = "/tmp"
container_unit = "csgo"
env_file = "/dev/null"

[notify]
discord_webhook = "https://discord.com/api/webhooks/123/secret"
events = ["server.down", "server.donw"]
"#,
    )
    .unwrap();
    let err = Notifier::from_config(&config).unwrap_err().to_string();
    assert!(err.contains("server.donw"), "got: {err}");
    assert!(
        err.contains("server.down"),
        "should list the real names: {err}"
    );
}

#[tokio::test]
async fn no_webhook_means_a_notifier_that_is_off() {
    let config = Config::parse(
        r#"
listen = "127.0.0.1:0"
base_url = "https://arm.test"
data_dir = "/tmp"
state_dir = "/tmp"
container_unit = "csgo"
env_file = "/dev/null"
"#,
    )
    .unwrap();
    assert!(!Notifier::from_config(&config).unwrap().is_enabled());
}

#[tokio::test]
async fn the_webhook_url_never_appears_in_what_we_post() {
    let server = webhook(204).await;
    let url = format!("{}/hook", server.uri());
    let notifier = Notifier::spawn(SecretString::new(url.clone()), all());
    notifier.send("server.control", "timmy restarted the server");
    wait_for_hits(&server, 1).await;
    let request = &server.received_requests().await.unwrap()[0];
    let body = String::from_utf8(request.body.clone()).unwrap();
    assert!(!body.contains(&url), "the URL is a secret: {body}");
    assert!(!format!("{:?}", request.headers).contains(&url));
}
