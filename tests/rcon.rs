//! RCON tests run against a fake server in this process, so the protocol is covered without
//! a running game server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use armourer::game::rcon::{self, decode, encode};

const GOOD: &str = "hunter2";

fn read_packet(stream: &mut TcpStream) -> Option<(i32, i32, String)> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).ok()?;
    let len = i32::from_le_bytes(header) as usize;
    let mut rest = vec![0u8; len];
    stream.read_exact(&mut rest).ok()?;
    let mut buf = header.to_vec();
    buf.extend_from_slice(&rest);
    decode(&buf).map(|p| (p.id, p.kind, p.body))
}

fn write_packet(stream: &mut TcpStream, id: i32, kind: i32, body: &str) {
    stream.write_all(&encode(id, kind, body)).unwrap();
    stream.flush().unwrap();
}

/// Start a fake server. `mode` decides how it behaves after the login attempt.
fn fake_server(mode: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some((_id, _kind, password)) = read_packet(&mut stream) else {
                continue;
            };
            if mode == "bad-auth" || password != GOOD {
                write_packet(&mut stream, -1, 2, "");
                continue;
            }
            // A real Source server sends an empty response before the auth response.
            write_packet(&mut stream, 1, 0, "");
            write_packet(&mut stream, 1, 2, "");

            match mode {
                "silent" => thread::sleep(Duration::from_secs(30)),
                "split" => {
                    if read_packet(&mut stream).is_some() {
                        let full = encode(2, 0, "hostname: Split Response");
                        let (first, second) = full.split_at(9);
                        stream.write_all(first).unwrap();
                        stream.flush().unwrap();
                        thread::sleep(Duration::from_millis(50));
                        stream.write_all(second).unwrap();
                        stream.flush().unwrap();
                    }
                }
                _ => {
                    if let Some((id, _, body)) = read_packet(&mut stream) {
                        let reply = format!("echo:{body}");
                        write_packet(&mut stream, id, 0, &reply);
                    }
                }
            }
        }
    });
    addr
}

#[tokio::test]
async fn login_then_command_round_trips() {
    let server = fake_server("ok");
    let addr = server.parse().unwrap();
    let mut rcon = rcon::Rcon::connect(addr, GOOD, Duration::from_secs(2))
        .await
        .expect("login should succeed");
    let out = rcon.command("status").await.unwrap();
    assert_eq!(out, "echo:status");
}

#[tokio::test]
async fn a_wrong_password_is_named_as_such() {
    let server = fake_server("ok");
    let addr = server.parse().unwrap();
    let err = rcon::Rcon::connect(addr, "wrong", Duration::from_secs(2))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("authentication failed"),
        "should say what went wrong, got: {err}"
    );
    assert!(
        !err.contains("hunter2"),
        "the good password must not leak into errors"
    );
}

#[tokio::test]
async fn a_response_split_across_two_packets_is_reassembled() {
    let server = fake_server("split");
    let addr = server.parse().unwrap();
    let mut rcon = rcon::Rcon::connect(addr, GOOD, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(
        rcon.command("status").await.unwrap(),
        "hostname: Split Response"
    );
}

#[tokio::test]
async fn a_server_that_stops_replying_times_out() {
    // The fake answers the login and then goes quiet — the realistic failure, where the
    // server is wedged mid-command. armourer must stop waiting, not hang a page forever.
    let server = fake_server("silent");
    let addr = server.parse().unwrap();
    let mut rcon = rcon::Rcon::connect(addr, GOOD, Duration::from_millis(500))
        .await
        .expect("login itself works");
    let err = rcon.command("status").await.unwrap_err().to_string();
    assert!(
        err.contains("no reply") || err.contains("cut off"),
        "got: {err}"
    );
}

#[test]
fn packet_encoding_matches_the_spec() {
    // len counts everything after itself: id(4) + type(4) + body + two NULs.
    let bytes = encode(7, 2, "hi");
    assert_eq!(&bytes[0..4], &12i32.to_le_bytes());
    assert_eq!(&bytes[4..8], &7i32.to_le_bytes());
    assert_eq!(&bytes[8..12], &2i32.to_le_bytes());
    assert_eq!(&bytes[12..14], b"hi");
    assert_eq!(&bytes[14..16], &[0, 0]);

    let packet = decode(&bytes).unwrap();
    assert_eq!((packet.id, packet.kind, packet.body.as_str()), (7, 2, "hi"));
    assert!(
        decode(&bytes[..10]).is_none(),
        "a short buffer is not a packet"
    );
}
