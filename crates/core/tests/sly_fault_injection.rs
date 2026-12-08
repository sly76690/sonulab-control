//! SLY-R01: deterministic client-level fault injection, no hardware or sleeps.
use serde_json::json;
use std::collections::VecDeque;
use std::io;
use stomp_core::{Client, Error, Result, SimDevice, Transport, Tree};

const FIXTURE: &str = include_str!("../../../tests/fixtures/pro_tree.txt");
const NAME: &str = "root\\sys\\_name";
const GATE: &str = "root\\app\\gate\\on_off";

enum Fault {
    TimeoutBefore,
    LinkLost,
    Truncated,
    Reply(&'static str),
    LostAcknowledgement,
    Pass,
}

struct FaultTransport {
    device: SimDevice,
    faults: VecDeque<Fault>,
    requests: Vec<Vec<String>>,
}

impl FaultTransport {
    fn new(faults: impl IntoIterator<Item = Fault>) -> Self {
        Self {
            device: SimDevice::from_browse(FIXTURE).unwrap(),
            faults: faults.into_iter().collect(),
            requests: Vec::new(),
        }
    }
}

impl Transport for FaultTransport {
    fn request(&mut self, lines: &[String]) -> Result<String> {
        self.requests.push(lines.to_vec());
        match self.faults.pop_front().unwrap_or(Fault::Pass) {
            Fault::TimeoutBefore => Err(Error::Timeout),
            Fault::LinkLost => {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "injected link loss").into())
            }
            Fault::Truncated => Ok(format!("{NAME}:{{\"value\":")),
            Fault::Reply(reply) => Ok(reply.into()),
            Fault::LostAcknowledgement => {
                self.device.request(lines)?;
                Err(Error::Timeout)
            }
            Fault::Pass => self.device.request(lines),
        }
    }
}

#[test]
fn silent_device_returns_timeout_without_implicit_retry() {
    let mut client = Client::new(FaultTransport::new([Fault::TimeoutBefore]));
    assert!(matches!(client.read_value(NAME), Err(Error::Timeout)));
    assert_eq!(client.into_inner().requests.len(), 1);
}

#[test]
fn broken_link_is_reported_as_io_error() {
    let mut client = Client::new(FaultTransport::new([Fault::LinkLost]));
    assert!(
        matches!(client.read_value(NAME), Err(Error::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe)
    );
}

#[test]
fn truncated_json_is_not_accepted_as_a_value() {
    let mut client = Client::new(FaultTransport::new([Fault::Truncated]));
    assert!(matches!(client.read_value(NAME), Err(Error::Json(_))));
}

#[test]
fn unrelated_reply_does_not_match_requested_path() {
    let mut client = Client::new(FaultTransport::new([Fault::Reply(
        "root\\sys\\_ver:{\"value\":\"old\"}",
    )]));
    assert!(matches!(client.read_value(NAME), Err(Error::NotFound(_))));
}

#[test]
fn lost_acknowledgement_does_not_replay_write_or_confirm_cache() {
    let mut tree = Tree::from_browse(FIXTURE).unwrap();
    let before = tree.get(GATE).unwrap().value.clone();
    let target = if before == json!("ON") {
        json!("OFF")
    } else {
        json!("ON")
    };
    let mut client = Client::new(FaultTransport::new([Fault::LostAcknowledgement]));
    assert!(matches!(
        client.write_checked(&mut tree, GATE, &target),
        Err(Error::Timeout)
    ));
    assert_eq!(tree.get(GATE).unwrap().value, before);
    let transport = client.into_inner();
    assert_eq!(transport.requests.len(), 1);
    // The device applied the write even though the client never received an acknowledgement.
    assert_eq!(Client::new(transport).read_value(GATE).unwrap(), target);
}

#[test]
fn explicit_read_after_timeout_is_possible_in_fake_transport() {
    let mut client = Client::new(FaultTransport::new([Fault::TimeoutBefore, Fault::Pass]));
    assert!(matches!(client.read_value(NAME), Err(Error::Timeout)));
    assert_eq!(client.read_value(NAME).unwrap(), json!("StompStation PRO"));
    assert_eq!(client.into_inner().requests.len(), 2);
}

#[test]
fn same_path_stale_reply_exposes_current_protocol_limitation() {
    let mut client = Client::new(FaultTransport::new([
        Fault::TimeoutBefore,
        Fault::Reply("root\\sys\\_name:{\"value\":\"stale\"}"),
    ]));
    assert!(matches!(client.read_value(NAME), Err(Error::Timeout)));
    // Characterisation, NOT desired recovery behaviour: no request ID exists at this layer.
    assert_eq!(client.read_value(NAME).unwrap(), json!("stale"));
}

#[test]
fn fresh_simulated_client_can_read_after_old_link_fails() {
    for _ in 0..100 {
        let mut old = Client::new(FaultTransport::new([Fault::LinkLost]));
        assert!(old.read_value(NAME).is_err());
        drop(old);
        let mut fresh = Client::new(FaultTransport::new([]));
        assert_eq!(fresh.read_value(NAME).unwrap(), json!("StompStation PRO"));
    }
}
