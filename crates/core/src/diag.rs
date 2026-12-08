//! Diagnostics: an opt-in, in-memory log of what the app and the pedal said to each other, so a user can
//! send us what happened (especially while connecting). Off by default and then costs one atomic read.
//!
//! Never recorded: the licence, `key`, `pwd`, anything under `wifi`, or the device id. A line that
//! mentions one of those paths is replaced by `[redacted]`, and every logged text is cut short.

use crate::client::Transport;
use crate::error::Result;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Lines kept; the oldest are dropped first.
pub const CAPACITY: usize = 2000;
/// Longest text kept from one request or reply.
const PREVIEW: usize = 120;

static ON: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static START: OnceLock<Instant> = OnceLock::new();

/// Is diagnostics on?
pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Turn diagnostics on or off. Turning it on starts a fresh log; turning it off keeps what was recorded
/// so it can still be saved.
pub fn set_enabled(on: bool) {
    if on && !ON.swap(true, Ordering::SeqCst) {
        clear();
        START.get_or_init(Instant::now);
        record("diag", "diagnostics on".to_string());
    } else if !on && ON.swap(false, Ordering::SeqCst) {
        record_always("diag", "diagnostics off".to_string());
    }
}

/// Throw the recorded lines away.
pub fn clear() {
    if let Ok(mut l) = LOG.lock() {
        l.clear();
    }
}

fn record_always(category: &str, msg: String) {
    let t = START.get_or_init(Instant::now).elapsed();
    let line = format!(
        "+{:>4}.{:03}s {category:<5} {msg}",
        t.as_secs(),
        t.subsec_millis()
    );
    if let Ok(mut l) = LOG.lock() {
        if l.len() >= CAPACITY {
            l.pop_front();
        }
        l.push_back(line);
    }
}

fn record(category: &str, msg: String) {
    if enabled() {
        record_always(category, msg);
    }
}

/// Like [`log`], but the text is only built when diagnostics is on, so a call in a hot path costs one atomic read
/// (not an allocation) while it is off.
pub fn log_with(category: &str, msg: impl FnOnce() -> String) {
    if enabled() {
        record_always(category, safe(&msg()));
    }
}

/// Add a line under `category` (`app`, `scan`, `conn`, `io`, `ble`...). Does nothing while diagnostics is off.
pub fn log(category: &str, msg: impl AsRef<str>) {
    if enabled() {
        record_always(category, safe(msg.as_ref()));
    }
}

/// The recorded lines, oldest first, under `header` (what the app is and where it runs).
pub fn report(header: &str) -> String {
    let lines: Vec<String> = LOG
        .lock()
        .map(|l| l.iter().cloned().collect())
        .unwrap_or_default();
    format!("{header}\nlines: {}\n\n{}\n", lines.len(), lines.join("\n"))
}

/// Does this text mention something that must never be recorded?
fn is_secret(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "\\sys\\key",
        "\\sys\\pwd",
        "\\sys\\wifi",
        "\\sys\\_id",
        "_license",
    ]
    .iter()
    .any(|p| t.contains(p))
}

/// Text fit for the log: one line, control characters dropped, secrets replaced, cut to [`PREVIEW`] characters.
pub fn safe(text: &str) -> String {
    if is_secret(text) {
        return "[redacted]".to_string();
    }
    // Cut first: a reply can be 100 KB and only the start is kept.
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(PREVIEW)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Wraps a transport and records each request and its reply (size, time, a short preview, or the error).
pub struct Logged<T> {
    inner: T,
    label: &'static str,
}

impl<T> Logged<T> {
    pub fn new(inner: T, label: &'static str) -> Self {
        Self { inner, label }
    }
}

impl<T: Transport> Transport for Logged<T> {
    fn cleanup_tuner_off(&mut self) -> Result<String> {
        self.inner.cleanup_tuner_off()
    }

    fn request(&mut self, lines: &[String]) -> Result<String> {
        if !enabled() {
            return self.inner.request(lines);
        }
        let ask = safe(&lines.join(" | "));
        let started = Instant::now();
        let result = self.inner.request(lines);
        let took = started.elapsed();
        match &result {
            Ok(reply) => record(
                self.label,
                format!(
                    "{ask} -> {} bytes in {} ms: {}",
                    reply.len(),
                    took.as_millis(),
                    safe(reply)
                ),
            ),
            Err(e) => record(
                self.label,
                format!(
                    "{ask} -> error after {} ms: {}",
                    took.as_millis(),
                    safe(&e.to_string())
                ),
            ),
        }
        result
    }
}

/// How long since diagnostics was turned on (for tests and headers).
pub fn uptime() -> Duration {
    START.get().map(Instant::elapsed).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    // The log is global: tests that use it run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    struct Fake(Vec<Result<String>>);
    impl Transport for Fake {
        fn request(&mut self, _: &[String]) -> Result<String> {
            self.0.remove(0)
        }
    }

    #[test]
    fn secrets_are_replaced_and_text_is_cut() {
        assert_eq!(safe("read root\\sys\\key"), "[redacted]");
        assert_eq!(safe("write root\\sys\\wifi\\password:{}"), "[redacted]");
        assert_eq!(safe("root\\sys\\_ID"), "[redacted]");
        assert_eq!(safe("a\r\nb\0c"), "a  b c");
        let long = "x".repeat(500);
        assert_eq!(safe(&long).chars().count(), PREVIEW + 1);
        assert_eq!(safe("browse root"), "browse root");
    }

    #[test]
    fn text_is_only_built_while_diagnostics_is_on_and_a_huge_reply_is_cut_first() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_enabled(false);
        log_with("ble", || panic!("must not be built while off"));
        set_enabled(true);
        clear();
        log_with("ble", || "notification 5 bytes".to_string());
        assert!(report("h").contains("notification 5 bytes"));
        // control characters inside the kept part are blanked, and a long text ends with an ellipsis
        let huge = format!("a\nb{}", "x".repeat(200_000));
        let s = safe(&huge);
        assert!(s.starts_with("a b") && s.ends_with('…'));
        assert_eq!(s.chars().count(), PREVIEW + 1);
        set_enabled(false);
    }

    #[test]
    fn off_records_nothing_and_on_records_requests_and_errors() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_enabled(false);
        clear();
        log("app", "ignored");
        let mut t = Logged::new(
            Fake(vec![Ok("a".into()), Ok("{}".into()), Err(Error::Timeout)]),
            "usb",
        );
        t.request(&["read root\\x".into()]).unwrap();
        assert!(!report("h").contains("root\\x"));

        set_enabled(true);
        log("conn", "opening");
        t.request(&["read root\\sys\\key".into()]).unwrap();
        assert!(t.request(&["browse root".into()]).is_err());
        let r = report("StompStation test");
        assert!(r.starts_with("StompStation test\n"));
        assert!(r.contains("conn  opening"));
        assert!(r.contains("[redacted] -> 2 bytes"));
        assert!(r.contains("browse root -> error after"));
        assert!(!r.contains("sys\\key"));
        let _ = uptime();
        set_enabled(false);
        assert!(report("h").contains("diagnostics off"));
        clear();
    }

    #[test]
    fn the_log_keeps_only_the_newest_lines() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_enabled(true);
        for i in 0..CAPACITY + 50 {
            log("t", format!("line {i}"));
        }
        let r = report("h");
        assert!(r.contains(&format!("line {}", CAPACITY + 49)));
        assert!(!r.contains("line 0 "));
        assert!(r.contains(&format!("lines: {CAPACITY}")));
        set_enabled(false);
        clear();
    }
}
