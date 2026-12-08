//! Wi-Fi / Ethernet transport: the same NUL-terminated frames as USB, over a TCP socket.
//!
//! The PRO announces itself over mDNS as `_http._tcp` (instance `voidx…`, TXT `id=voidx`), and the
//! announcement carries the port. [`TcpTransport`] is plain std networking, so it works on every
//! platform including iPadOS; discovery ([`discover`]) needs the `wifi` feature.
//!
//! Not yet confirmed on a real pedal (see `docs/protocol.md`): everything here follows what the
//! official app is seen to do and is exercised against the simulator over loopback.

use crate::client::Transport;
use crate::error::{Error, Result};
use crate::frame::{encode, FrameReader};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Give up when no byte arrives for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// Hard cap for one reply, however steadily it trickles in (the tree is ~96 KB).
const TOTAL_TIMEOUT: Duration = Duration::from_secs(90);

/// Split user input (`192.168.1.20:5555`, `pedal.local:5555`, `[fe80::1]:5555`) into an address
/// that can be resolved. The port is required: the pedal chooses it and announces it over mDNS.
pub fn parse_address(input: &str) -> Result<String> {
    let s = input.trim();
    if s.is_empty() {
        return Err(Error::Protocol(
            "enter the pedal's address, like 192.168.1.20:5555".into(),
        ));
    }
    let (host, port) = s
        .rsplit_once(':')
        .filter(|(h, _)| !h.is_empty() && (!h.contains(':') || h.ends_with(']')))
        .ok_or_else(|| Error::Protocol(format!("'{s}' needs a port, like 192.168.1.20:5555")))?;
    match port.parse::<u16>() {
        Ok(p) if p > 0 => Ok(format!("{host}:{p}")),
        _ => Err(Error::Protocol(format!("'{port}' is not a valid port"))),
    }
}

pub struct TcpTransport {
    stream: TcpStream,
    reader: FrameReader,
    idle_timeout: Duration,
}

impl TcpTransport {
    /// Connect to `host:port` (see [`parse_address`] for accepted forms).
    pub fn connect(address: &str) -> Result<Self> {
        crate::progress::stage("Connecting over Wi-Fi");
        let address = parse_address(address)?;
        let addrs: Vec<SocketAddr> = address
            .to_socket_addrs()
            .map_err(|e| Error::Protocol(format!("{address}: {e}")))?
            .collect();
        let mut last = None;
        for a in addrs {
            match TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
                Ok(s) => return Self::from_stream(s),
                Err(e) => last = Some(e),
            }
        }
        Err(match last {
            Some(e) => Error::Protocol(format!("could not connect to {address}: {e}")),
            None => Error::Protocol(format!("{address} did not resolve to an address")),
        })
    }

    /// Wrap an already connected socket (used by tests).
    pub fn from_stream(stream: TcpStream) -> Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_millis(50)))?;
        stream.set_write_timeout(Some(IDLE_TIMEOUT))?;
        Ok(Self {
            stream,
            reader: FrameReader::new(),
            idle_timeout: IDLE_TIMEOUT,
        })
    }

    pub fn set_idle_timeout(&mut self, t: Duration) {
        self.idle_timeout = t;
    }
}

impl Transport for TcpTransport {
    fn request(&mut self, lines: &[String]) -> Result<String> {
        // A late reply from an earlier timed-out request must never answer this one: start clean
        // and drain whatever is already buffered on the socket.
        self.reader = FrameReader::new();
        self.stream.set_nonblocking(true)?;
        let mut sink = [0u8; 4096];
        while matches!(self.stream.read(&mut sink), Ok(n) if n > 0) {}
        self.stream.set_nonblocking(false)?;

        self.stream.write_all(&encode(lines))?;
        self.stream.flush()?;
        let started = Instant::now();
        let mut last_data = started;
        let mut buf = [0u8; 4096];
        while last_data.elapsed() < self.idle_timeout && started.elapsed() < TOTAL_TIMEOUT {
            match self.stream.read(&mut buf) {
                Ok(0) => return Err(Error::disconnected("the pedal closed the connection")),
                Ok(n) => {
                    last_data = Instant::now();
                    if let Some(frame) = self.reader.push(&buf[..n])?.into_iter().next() {
                        return Ok(frame);
                    }
                    crate::progress::bytes(self.reader.pending());
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::Timeout)
    }
}

/// A pedal found on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// mDNS instance name, e.g. `voidx1A2B`.
    pub name: String,
    /// `ip:port`, ready for [`TcpTransport::connect`].
    pub address: String,
}

/// Does an mDNS instance name or its TXT `id` look like a StompStation?
pub fn is_stomp_service(instance: &str, txt_id: Option<&str>) -> bool {
    let n = instance.to_lowercase();
    n.starts_with("voidx")
        || n.contains("stompstation")
        || n.contains("sonulab")
        || txt_id.is_some_and(|i| i.eq_ignore_ascii_case("voidx"))
}

/// The pedal an mDNS announcement (full name, TXT `id`, addresses, port) describes, if it is one
/// and has an IPv4 address.
#[cfg(feature = "wifi")]
fn found_from_parts(
    full: &str,
    txt_id: Option<&str>,
    mut v4: Vec<std::net::Ipv4Addr>,
    port: u16,
) -> Option<Found> {
    let instance = full.split("._http._tcp").next().unwrap_or(full);
    if !is_stomp_service(instance, txt_id) {
        return None;
    }
    // Prefer IPv4: it needs no zone id and every router hands one out.
    v4.sort();
    let ip = v4.first()?;
    Some(Found {
        name: instance.to_string(),
        address: format!("{ip}:{port}"),
    })
}

/// Browse `_http._tcp` for up to `wait` and return every pedal that answered (stops early once
/// one has, after a short grace period for others).
#[cfg(feature = "wifi")]
pub fn discover(wait: Duration) -> Result<Vec<Found>> {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    let net = |e: mdns_sd::Error| Error::Protocol(format!("network discovery: {e}"));
    let daemon = ServiceDaemon::new().map_err(net)?;
    let rx = daemon.browse("_http._tcp.local.").map_err(net)?;
    let started = Instant::now();
    let mut found: Vec<Found> = Vec::new();
    let mut first_at: Option<Instant> = None;
    while started.elapsed() < wait {
        if first_at.is_some_and(|t| t.elapsed() > Duration::from_millis(1500)) {
            break;
        }
        let left = wait
            .saturating_sub(started.elapsed())
            .min(Duration::from_millis(250));
        let Ok(ServiceEvent::ServiceResolved(info)) = rx.recv_timeout(left) else {
            continue;
        };
        let Some(f) = found_from_parts(
            info.get_fullname(),
            info.get_property_val_str("id"),
            info.get_addresses_v4().into_iter().collect(),
            info.get_port(),
        ) else {
            continue;
        };
        if !found.iter().any(|g| g.address == f.address) {
            found.push(f);
            first_at.get_or_insert_with(Instant::now);
        }
    }
    let _ = daemon.shutdown();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_need_a_port() {
        assert_eq!(
            parse_address(" 192.168.1.20:5555 ").unwrap(),
            "192.168.1.20:5555"
        );
        assert_eq!(parse_address("pedal.local:80").unwrap(), "pedal.local:80");
        assert_eq!(parse_address("[fe80::1]:5555").unwrap(), "[fe80::1]:5555");
        for bad in [
            "",
            "  ",
            "192.168.1.20",
            "host:",
            "host:0",
            "host:70000",
            ":5555",
            "fe80::1",
        ] {
            assert!(parse_address(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn recognises_the_pedals_announcement() {
        assert!(is_stomp_service("voidx1A2B", None));
        assert!(is_stomp_service("Kitchen", Some("voidx")));
        assert!(is_stomp_service("StompStation PRO", None));
        assert!(!is_stomp_service("Printer", None));
        assert!(!is_stomp_service("Printer", Some("other")));
    }

    #[cfg(feature = "wifi")]
    #[test]
    fn announcements_become_found_pedals() {
        let ip = |a, b, c, d| std::net::Ipv4Addr::new(a, b, c, d);
        let f = found_from_parts(
            "voidx1A2B._http._tcp.local.",
            Some("voidx"),
            vec![ip(192, 168, 1, 9), ip(192, 168, 1, 5)],
            5555,
        )
        .unwrap();
        assert_eq!(f.address, "192.168.1.5:5555");
        assert_eq!(f.name, "voidx1A2B");
        // not a pedal
        assert!(
            found_from_parts("Printer._http._tcp.local.", None, vec![ip(1, 2, 3, 4)], 80).is_none()
        );
        // no IPv4 address
        assert!(found_from_parts("voidx1._http._tcp.local.", None, vec![], 80).is_none());
    }

    #[cfg(feature = "wifi")]
    #[test]
    fn discovery_returns_without_error_or_hangs() {
        // Whatever the network offers (usually nothing), a short scan must finish; a sandbox
        // without multicast may refuse to start the daemon, which is also a clean error.
        let t = Instant::now();
        let _ = discover(Duration::from_millis(300));
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn unresolvable_hosts_and_closed_connections_are_errors() {
        let e = TcpTransport::connect("nonexistent.invalid:5555")
            .err()
            .unwrap();
        assert!(matches!(e, Error::Protocol(_)), "{e}");
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let h = std::thread::spawn(move || drop(l.accept().unwrap()));
        let mut t = TcpTransport::connect(&addr).unwrap();
        h.join().unwrap();
        let e = t.request(&["read root".to_string()]).unwrap_err();
        assert!(
            matches!(e, Error::Protocol(_) | Error::Io(_)),
            "closed peer: {e}"
        );
    }
}
