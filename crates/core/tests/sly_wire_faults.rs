//! SLY-R01 phase 2: real TCP sockets, bounded peers and simulated pedal commands.
use serde_json::json;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use stomp_core::{net::TcpTransport, Client, Error, SimDevice, Tree};

const FIXTURE: &str = include_str!("../../../tests/fixtures/pro_tree.txt");
const NAME: &str = "root\\sys\\_name";
const PRESET: &str = "root\\app\\preset";
const WAIT: Duration = Duration::from_secs(5);

fn pair() -> (TcpTransport, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(WAIT)).unwrap();
    peer.set_write_timeout(Some(WAIT)).unwrap();
    peer.set_nodelay(true).unwrap();
    (TcpTransport::from_stream(socket).unwrap(), peer)
}

fn read_frame(peer: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    loop {
        let mut b = [0];
        peer.read_exact(&mut b).unwrap();
        if b[0] == 0 {
            return String::from_utf8(bytes).unwrap();
        }
        bytes.push(b[0]);
        assert!(bytes.len() < 65536);
    }
}

#[test]
fn delayed_fragmented_reply_is_reassembled() {
    let (transport, mut peer) = pair();
    let server = thread::spawn(move || {
        assert_eq!(read_frame(&mut peer), format!("read {NAME}"));
        for chunk in [
            &b"root\\sys\\_"[..],
            &b"name:{\"value\":\"Stomp"[..],
            &b"Station PRO\"}"[..],
            &b"\0"[..],
        ] {
            thread::sleep(Duration::from_millis(20));
            peer.write_all(chunk).unwrap();
        }
    });
    let mut client = Client::new(transport);
    assert_eq!(client.read_value(NAME).unwrap(), json!("StompStation PRO"));
    server.join().unwrap();
}

#[test]
fn silence_expires_real_idle_deadline() {
    let (mut transport, mut peer) = pair();
    let idle = Duration::from_millis(150);
    transport.set_idle_timeout(idle);
    let (release, hold) = mpsc::channel::<()>();
    let server = thread::spawn(move || {
        assert_eq!(read_frame(&mut peer), format!("read {NAME}"));
        let _ = hold.recv_timeout(WAIT);
    });
    let start = Instant::now();
    let result = Client::new(transport).read_value(NAME);
    let elapsed = start.elapsed();
    let _ = release.send(());
    server.join().unwrap();
    assert!(matches!(result, Err(Error::Timeout)));
    assert!(elapsed >= idle && elapsed < WAIT, "{elapsed:?}");
}

#[test]
fn unterminated_frame_expires_real_idle_deadline() {
    let (mut transport, mut peer) = pair();
    transport.set_idle_timeout(Duration::from_millis(200));
    let (release, hold) = mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let _ = read_frame(&mut peer);
        peer.write_all(b"root\\sys\\_name:{\"value\":\"partial\"}")
            .unwrap();
        let _ = hold.recv_timeout(WAIT);
    });
    let result = Client::new(transport).read_value(NAME);
    let _ = release.send(());
    server.join().unwrap();
    assert!(matches!(result, Err(Error::Timeout)));
}

#[test]
fn preset_applied_but_link_lost_before_refresh() {
    let (transport, mut peer) = pair();
    let mut tree = Tree::from_browse(FIXTURE).unwrap();
    let before = tree.get(PRESET).unwrap().value.clone();
    let target = "Arena Rock Stereo - CR";
    assert_ne!(before, json!(target));
    let server = thread::spawn(move || {
        let mut device = SimDevice::from_browse(FIXTURE).unwrap();
        let write = read_frame(&mut peer);
        assert!(write.starts_with(&format!("write {PRESET}:")));
        let reply = device.handle_frame(&write);
        peer.write_all(reply.as_bytes()).unwrap();
        peer.write_all(b"\0").unwrap();
        assert_eq!(read_frame(&mut peer), "read root\\app");
        // Close before refresh can return; inspect the simulated device independently.
        device.handle_frame(&format!("read {PRESET}"))
    });
    let mut client = Client::new(transport);
    let result = client.select_preset(&mut tree, target);
    let held = server.join().unwrap();
    assert!(matches!(result, Err(Error::Protocol(_) | Error::Io(_))));
    assert_eq!(tree.get(PRESET).unwrap().value, before);
    assert!(held.contains(target));
}

#[test]
fn dropping_socket_releases_peer_and_new_connection_is_independent() {
    let (transport, mut peer) = pair();
    drop(transport);
    let mut byte = [0];
    assert_eq!(peer.read(&mut byte).unwrap(), 0);
    let (fresh, mut peer) = pair();
    let server = thread::spawn(move || {
        assert_eq!(read_frame(&mut peer), format!("read {NAME}"));
        peer.write_all(b"root\\sys\\_name:{\"value\":\"fresh\"}\0")
            .unwrap();
    });
    assert_eq!(Client::new(fresh).read_value(NAME).unwrap(), json!("fresh"));
    server.join().unwrap();
}
