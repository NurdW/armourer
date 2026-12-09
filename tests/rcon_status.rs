//! Reading a server's status over rcon instead of A2S — the path a container with a broken
//! Steam initialisation forces you down.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};

use armourer::game::rcon;

const REAL_STATUS: &str = r#"status
hostname : local test 128
map      : de_mirage
players  : 2 (16 max)
playersnumnotlimited : 0
maxplayers : 16
uniqueid : 0
version  : 1.40.0.0
ipaddress: 0.0.0.0:27100
os       : L
players:
#    name id              time   connected  ping loss state
# "Alice" STEAM_1:0:1234567  1:02:03  2:00:00   40    0  active
# "Bob" [U:1:999]  02:03  02:03   35    0  active
"#;

#[test]
fn a_real_status_output_turns_into_a_real_status() {
    let status = rcon::parse_status(REAL_STATUS).expect("this is what a server prints");
    assert!(status.up);
    assert_eq!(status.hostname, "local test 128");
    assert_eq!(status.map, "de_mirage");
    assert_eq!(status.max_players, 16);
    assert_eq!(status.players.len(), 2, "the header row is not a player");
    assert_eq!(status.players[0].name, "Alice");
    assert_eq!(
        status.players[0].steamid.as_deref(),
        Some("STEAM_1:0:1234567")
    );
    assert_eq!(status.players[0].seconds_on_server, 3723, "1:02:03");
    assert_eq!(status.players[1].name, "Bob");
    assert_eq!(status.players[1].seconds_on_server, 123, "02:03");
}

#[test]
fn an_empty_server_still_reads_as_up() {
    let text = "hostname : quiet server\nmap      : de_nuke\nplayers  : 0 (10 max)\nmaxplayers : 10\nplayers:\n#    name id time connected ping loss state\n";
    let status = rcon::parse_status(text).unwrap();
    assert!(status.up);
    assert_eq!(status.map, "de_nuke");
    assert!(status.players.is_empty());
    assert_eq!(status.max_players, 10);
}

#[test]
fn something_that_is_not_a_status_is_refused() {
    assert!(rcon::parse_status("Unknown command \"status\"").is_none());
    assert!(rcon::parse_status("").is_none());
}

/// The shape a live CS:GO server actually prints: quoted hostname, the slot count inside the
/// `players` line, and a player table that ends with `#end`.
const CSGO_STATUS: &str = r#"hostname: "local test 128"
version : 1.38.8.1/13881 1575/8853 secure  [G:1:17103140]
udp/ip  : 0.0.0.0:27100  (public ip: 203.0.113.9)
os      :  Linux
type    :  community dedicated
map     : de_mirage
players : 2 humans, 0 bots (10/0 max)

# userid name uniqueid connected ping loss state rate adr
#  2  "Alice" STEAM_1:0:1234567 0:12:34 40 0 active 30000 203.0.113.9:27005
#  3  "Bob" [U:1:999] 0:02:03 35 0 active 30000 203.0.113.10:27006
#end
"#;

#[test]
fn the_format_a_live_csgo_server_prints_parses() {
    let status = rcon::parse_status(CSGO_STATUS).expect("this is what the real thing prints");
    assert_eq!(
        status.hostname, "local test 128",
        "the quotes are not part of the name"
    );
    assert_eq!(status.map, "de_mirage");
    assert_eq!(status.max_players, 10, "read out of `(10/0 max)`");
    assert_eq!(status.players.len(), 2);
    assert_eq!(status.players[0].name, "Alice");
    assert_eq!(
        status.players[0].steamid.as_deref(),
        Some("STEAM_1:0:1234567")
    );
    assert_eq!(status.players[1].name, "Bob");
}

/// A rcon server that answers a login and then two commands, so the fallback can be tested
/// without a game server.
fn fake_rcon(
    status_text: &'static str,
    tickrate: &'static str,
    empty_first: bool,
) -> (SocketAddr, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut socket) = stream else { continue };
            loop {
                let mut head = [0u8; 8];
                if socket.read_exact(&mut head).is_err() {
                    break;
                }
                // The size field counts the id we just read, and the id is what the client
                // matches replies against.
                let len = i32::from_le_bytes(head[0..4].try_into().unwrap()) as usize - 4;
                let id = i32::from_le_bytes(head[4..8].try_into().unwrap());
                let mut body = vec![0u8; len];
                if socket.read_exact(&mut body).is_err() {
                    break;
                }
                // The header already carried the id, so the body is the type then the text.
                let kind = i32::from_le_bytes(body[0..4].try_into().unwrap());
                let request = String::from_utf8_lossy(&body[4..])
                    .trim_matches('\0')
                    .to_string();
                let answer = if kind == 3 {
                    // A login: accept it by echoing the id back.
                    (2i32, String::new())
                } else if request.starts_with("sv_tickrate") {
                    (0i32, tickrate.to_string())
                } else {
                    (0i32, status_text.to_string())
                };
                if empty_first && answer.0 == 0 {
                    // The "I heard you" packet, sent before the answer exists.
                    let mut ack = Vec::new();
                    ack.extend_from_slice(&id.to_le_bytes());
                    ack.extend_from_slice(&0i32.to_le_bytes());
                    ack.extend_from_slice(&[0, 0]);
                    let mut ack_packet = Vec::new();
                    ack_packet.extend_from_slice(&(ack.len() as i32).to_le_bytes());
                    ack_packet.extend_from_slice(&ack);
                    if socket.write_all(&ack_packet).is_err() {
                        break;
                    }
                }
                let mut payload = Vec::new();
                payload.extend_from_slice(&id.to_le_bytes());
                payload.extend_from_slice(&answer.0.to_le_bytes());
                payload.extend_from_slice(answer.1.as_bytes());
                payload.extend_from_slice(&[0, 0]);
                let mut packet = Vec::new();
                packet.extend_from_slice(&(payload.len() as i32).to_le_bytes());
                packet.extend_from_slice(&payload);
                if socket.write_all(&packet).is_err() {
                    break;
                }
            }
        }
    });
    (addr, server)
}

#[tokio::test]
async fn the_fallback_asks_the_server_itself_and_gets_players_and_tickrate() {
    let (addr, server) = fake_rcon(REAL_STATUS, "\"128.000000\" = \"128.000000\"\n", false);
    let status = rcon::server_status(addr, "hunter2").await.unwrap();
    assert_eq!(status.hostname, "local test 128");
    assert_eq!(status.players.len(), 2);
    assert_eq!(status.tickrate, Some(128), "read from sv_tickrate");
    // A plain thread cannot be cancelled; it goes when the test binary exits.
    drop(server);
}

#[tokio::test]
async fn a_status_reading_from_rcon_is_marked_second_hand_by_the_poller() {
    // Nothing answers A2S on this address, so the poller has to fall back — and say it did.
    let (addr, server) = fake_rcon(CSGO_STATUS, "\"128.000000\" = \"128.000000\"\n", true);
    let dir = tempfile::tempdir().unwrap();
    let config = armourer::config::Config::parse(&format!(
        r#"
listen = "127.0.0.1:0"
base_url = "https://arm.test"
data_dir = "{}"
state_dir = "{}"
env_file = "/dev/null"
game_addr = "{addr}"
rcon_password = "hunter2"
"#,
        dir.path().display(),
        dir.path().display(),
    ))
    .unwrap();

    let status = armourer::game::poller::fetch_status(&config).await;
    assert!(status.up, "the server is up even though A2S never answered");
    assert_eq!(status.map, "de_mirage");
    assert_eq!(status.hostname, "local test 128");
    assert_eq!(
        status.players.len(),
        2,
        "the empty first packet must not be taken for the answer"
    );
    let note = status
        .degraded
        .expect("the reading says where it came from");
    assert!(note.contains("rcon"), "got: {note}");
    // A plain thread cannot be cancelled; it goes when the test binary exits.
    drop(server);
}
