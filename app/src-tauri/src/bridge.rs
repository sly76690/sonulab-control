//! The MIDI bridge: listens on every OS MIDI input port (except those the user switched off) and turns control changes into ordinary checked parameter
//! writes, so any CC can drive any parameter (the pedal's own controllers are limited to 6 CCs with 3 links each).
//!
//! Preset safety: a bridged change is a live change of the working preset, exactly like a slider. Nothing here saves,
//! nothing is re-applied after a preset change (a value is written only when a CC arrives), and pending values are
//! dropped when the app switches preset. Writes go through `write_in`, so the hardware write policy and the editing
//! lock apply as for any other write.
//!
//! Buffering: incoming CCs only queue the latest value per parameter; the worker flushes the queue every
//! `FLUSH_EVERY` and sends everything that changed in one message where the connection allows it (`write_many_in`).
//!
//! Several controllers: every port feeds the same queue and rules are matched on channel and CC only, so controllers
//! are told apart by their MIDI channel (a merged or chained port works the same way). Two controllers on the same
//! channel and CC cannot be separated, and a message does not say which port it came from.

use crate::{
    generation_from, generation_source, session_generation, with_generation, with_state,
    write_many_in, AppState, Lifecycle, SessionGeneration, ValueChange,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use stomp_core::{parse_cc, rule_value, validate_rule, BridgeRule};
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The shortest gap between two rounds of writes (the sliders send at most one write per 40 ms): a fast knob sweep
/// sends many CCs, only the latest per parameter matters, and a slower link is not flooded.
const FLUSH_EVERY: Duration = Duration::from_millis(40);
/// How long the worker sleeps with nothing to do before it checks whether it was stopped.
const IDLE_CHECK: Duration = Duration::from_millis(250);
/// A problem (not connected, editing locked) is reported at most this often.
const ERROR_EVERY: Duration = Duration::from_secs(1);

#[derive(Deserialize, Debug, Clone)]
pub struct RuleDto {
    pub channel: Option<u8>,
    pub cc: u8,
    pub target: String,
    pub min: f64,
    pub max: f64,
}

impl From<RuleDto> for BridgeRule {
    fn from(r: RuleDto) -> Self {
        BridgeRule {
            channel: r.channel,
            cc: r.cc,
            target: r.target,
            min: r.min,
            max: r.max,
        }
    }
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct MidiSeen {
    pub channel: u8,
    pub cc: u8,
    pub value: u8,
}

pub enum Out {
    Changes(Vec<ValueChange>),
    Seen(MidiSeen),
    Error(String),
}

/// A queued value: the rule that produced it and the CC value.
type Queued = (Arc<BridgeRule>, u8, SessionGeneration);

/// A rule with its target shared, so queuing a CC costs two reference counts and no allocation.
struct Rule {
    rule: Arc<BridgeRule>,
    target: Arc<str>,
}

#[derive(Default)]
pub struct Shared {
    session_source: Mutex<Option<Arc<Mutex<Lifecycle>>>>,
    rules: Mutex<Vec<Rule>>,
    /// The latest value per target waiting to be written, with the rule that produced it.
    pending: Mutex<HashMap<Arc<str>, Queued>>,
    /// The latest control change seen, for the screen's monitor and Learn.
    seen: Mutex<Option<MidiSeen>>,
    /// Set when a CC arrives; the worker sleeps on it instead of waking up on a timer.
    work: Mutex<bool>,
    wake: Condvar,
}

impl Shared {
    fn bind_session(&self, state: &AppState) -> Result<(), String> {
        *self.session_source.lock().map_err(|e| e.to_string())? = Some(generation_source(state));
        self.clear();
        Ok(())
    }

    pub fn set_rules(&self, rules: Vec<BridgeRule>) {
        if let Ok(mut r) = self.rules.lock() {
            *r = rules
                .into_iter()
                .map(|rule| Rule {
                    target: Arc::from(rule.target.as_str()),
                    rule: Arc::new(rule),
                })
                .collect();
        }
        self.clear();
    }

    /// Sleep until a CC arrives (or `timeout` passes, or [`Shared::wake_up`]); false when it timed out idle.
    pub fn wait_for_work(&self, timeout: Duration) -> bool {
        let Ok(mut work) = self.work.lock() else {
            return false;
        };
        if !*work {
            work = match self.wake.wait_timeout_while(work, timeout, |w| !*w) {
                Ok((w, _)) => w,
                Err(_) => return false,
            };
        }
        std::mem::take(&mut *work)
    }

    /// Wake the worker now (the bridge was stopped or replaced).
    pub fn wake_up(&self) {
        if let Ok(mut w) = self.work.lock() {
            *w = true;
        }
        self.wake.notify_all();
    }

    /// Called for every MIDI message from the port; cheap, takes no session lock.
    pub fn on_message(&self, msg: &[u8]) {
        let Some((channel, cc, value)) = parse_cc(msg) else {
            return;
        };
        if let Ok(mut s) = self.seen.lock() {
            *s = Some(MidiSeen { channel, cc, value });
        }
        let generation = self.session_source.lock().ok().and_then(|source| {
            source
                .as_ref()
                .and_then(|s| generation_from(s).ok().flatten())
        });
        let (Ok(rules), Ok(mut pending)) = (self.rules.lock(), self.pending.lock()) else {
            return;
        };
        for r in rules.iter().filter(|r| r.rule.matches(channel, cc)) {
            pending.insert(r.target.clone(), (r.rule.clone(), value, generation));
        }
        drop((rules, pending));
        self.wake_up(); // also for a CC no rule uses: the monitor and Learn show it
    }

    /// Drop what has not been written yet (the app switched preset: those values belonged to the old sound).
    pub fn clear(&self) {
        if let Ok(mut p) = self.pending.lock() {
            p.clear();
        }
    }

    /// Write what is pending and report it. A rule is checked against the live tree again at write time.
    pub fn flush(&self, state: &AppState, emit: &mut dyn FnMut(Out)) {
        if let Some(s) = self.seen.lock().ok().and_then(|mut s| s.take()) {
            emit(Out::Seen(s));
        }
        let pending: Vec<(Arc<str>, Queued)> = match self.pending.lock() {
            Ok(mut p) if !p.is_empty() => p.drain().collect(),
            _ => return,
        };
        let generation = match session_generation(state) {
            Ok(generation) => generation,
            Err(e) => {
                emit(Out::Error(e));
                return;
            }
        };
        let result = with_generation(state, generation, |session| {
            let mut problem = None;
            // Work out every value first, then send them all together: one message (and one wait for the pedal's
            // answer) for a whole sweep instead of one per parameter.
            let mut batch: Vec<(String, Value)> = Vec::new();
            for (target, (rule, v, queued_generation)) in pending {
                if queued_generation != generation {
                    problem = Some("obsolete session command".to_string());
                    continue;
                }
                let value = match session.as_ref() {
                    None => Err("not connected".to_string()),
                    // A link that already failed is not tried again: every attempt would block until the
                    // transport times out, with the session locked for everything else.
                    Some(s) if s.broken => Err("the pedal is not responding".to_string()),
                    Some(s) => rule_value(&s.tree, &rule, v).map_err(|e| e.to_string()),
                };
                match value {
                    // The pedal already has this value: nothing to send.
                    Ok(value)
                        if session
                            .as_ref()
                            .is_some_and(|s| same_value(&s.tree, &target, &value)) => {}
                    Ok(value) => batch.push((target.to_string(), value)),
                    Err(e) => problem = Some(e),
                }
            }
            let mut done = Vec::new();
            if !batch.is_empty() {
                for r in write_many_in(session, &batch) {
                    match r {
                        Ok(c) => done.push(c),
                        Err(e) => problem = Some(e),
                    }
                }
            }
            Ok((done, problem))
        });
        // Do not invoke application callbacks while holding the device I/O lock.
        match result {
            Ok((done, problem)) => {
                if !done.is_empty() {
                    emit(Out::Changes(done));
                }
                if let Some(e) = problem {
                    emit(Out::Error(e));
                }
            }
            Err(e) => emit(Out::Error(e)),
        }
    }
}

/// Is `value` what the tree already holds at `path`? Numbers compare as numbers (`1` and `1.0` are the same).
fn same_value(tree: &stomp_core::Tree, path: &str, value: &Value) -> bool {
    match (tree.get(path).map(|n| &n.value), value) {
        (Some(Value::Number(a)), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Some(have), want) => have == want,
        (None, _) => false,
    }
}

/// Check each rule against the connected pedal's tree (when there is one) so the screen can say what is wrong.
pub fn check_rules(state: &AppState, rules: &[BridgeRule]) -> Result<(), String> {
    with_state(state, |session| {
        let Some(s) = session else {
            return Ok(());
        };
        rules
            .iter()
            .try_for_each(|r| validate_rule(&s.tree, r).map_err(|e| e.to_string()))
    })
}

pub struct BridgeState {
    shared: Arc<Shared>,
    generation: Arc<AtomicU64>,
    conn: Mutex<Vec<Conn>>,
}

impl Default for BridgeState {
    fn default() -> Self {
        BridgeState {
            shared: Arc::new(Shared::default()),
            generation: Arc::new(AtomicU64::new(0)),
            conn: Mutex::new(Vec::new()),
        }
    }
}

impl BridgeState {
    /// The app switched preset itself: forget values that were waiting for the old one.
    pub fn clear_pending(&self) {
        self.shared.clear();
    }
}

/// An open input (dropping it closes it). Boxed so tests can stand in for a real MIDI connection.
type Conn = Box<dyn std::any::Any + Send>;

#[cfg(not(target_os = "android"))]
fn input_names() -> Result<Vec<String>, String> {
    let m = midir::MidiInput::new("stompstation-control").map_err(|e| e.to_string())?;
    Ok(m.ports()
        .iter()
        .map(|p| m.port_name(p).unwrap_or_default())
        .collect())
}

/// Open the port at `index` of the current list, provided it still has this `name` (the list can change between
/// listing and opening). Two identical controllers share a name, so ports are opened by position.
#[cfg(not(target_os = "android"))]
fn connect_at(index: usize, name: &str, shared: Arc<Shared>) -> Result<Conn, String> {
    let mut m = midir::MidiInput::new("stompstation-control").map_err(|e| e.to_string())?;
    m.ignore(midir::Ignore::All);
    let p = m
        .ports()
        .into_iter()
        .nth(index)
        .filter(|p| m.port_name(p).is_ok_and(|n| n == name))
        .ok_or_else(|| format!("MIDI input {name:?} not found"))?;
    m.connect(&p, "bridge", move |_, msg, _| shared.on_message(msg), ())
        .map(|c| Box::new(c) as Conn)
        .map_err(|e| e.to_string())
}

/// Open the first port with this name (tests).
#[cfg(all(test, not(target_os = "android")))]
fn connect(port: &str, shared: Arc<Shared>) -> Result<Conn, String> {
    let index = input_names()?
        .iter()
        .position(|n| n == port)
        .ok_or_else(|| format!("MIDI input {port:?} not found"))?;
    connect_at(index, port, shared)
}

#[cfg(target_os = "android")]
fn input_names() -> Result<Vec<String>, String> {
    Err("MIDI input is not available on Android yet".into())
}

#[cfg(target_os = "android")]
fn connect_at(_index: usize, _name: &str, _shared: Arc<Shared>) -> Result<Conn, String> {
    Err("MIDI input is not available on Android yet".into())
}

#[cfg(all(test, target_os = "android"))]
fn connect(_port: &str, _shared: Arc<Shared>) -> Result<Conn, String> {
    Err("MIDI input is not available on Android yet".into())
}

/// Turn what a flush produced into events for the screen. Problems are throttled to one per `ERROR_EVERY`.
fn forward(o: Out, last_error: &mut Option<Instant>, emit: &mut dyn FnMut(&'static str, Value)) {
    match o {
        Out::Changes(c) => emit(
            "bridge-change",
            serde_json::to_value(c).unwrap_or(Value::Null),
        ),
        Out::Seen(s) => emit(
            "bridge-midi",
            serde_json::to_value(s).unwrap_or(Value::Null),
        ),
        Out::Error(e) => {
            if last_error.is_none_or(|t| t.elapsed() >= ERROR_EVERY) {
                *last_error = Some(Instant::now());
                emit("bridge-error", Value::String(e));
            }
        }
    }
}

fn spawn_worker<R: Runtime>(
    app: AppHandle<R>,
    shared: Arc<Shared>,
    generation: Arc<AtomicU64>,
    mine: u64,
) {
    std::thread::spawn(move || {
        let mut last_error: Option<Instant> = None;
        while generation.load(Ordering::SeqCst) == mine {
            // Asleep until a CC arrives; the timeout only lets a stopped worker notice and leave.
            if !shared.wait_for_work(IDLE_CHECK) {
                continue;
            }
            if generation.load(Ordering::SeqCst) != mine {
                break;
            }
            std::thread::sleep(FLUSH_EVERY); // let a sweep gather: only its latest value is written
            if generation.load(Ordering::SeqCst) != mine {
                break;
            }
            shared.flush(&app.state::<AppState>(), &mut |o| {
                forward(o, &mut last_error, &mut |name, v| {
                    let _ = app.emit(name, v);
                })
            });
        }
    });
}

/// What `start_in` did: the generation for the worker, and the ports that could not be opened.
struct Started {
    generation: u64,
    skipped: Vec<String>,
}

/// Replace the running bridge: check the rules, stop the old connections, install the rules and open every input
/// port whose name is not in `exclude`. A port that fails to open is skipped and reported; with none open it is an
/// error and nothing is left running.
fn start_in(
    state: &AppState,
    b: &BridgeState,
    exclude: &[String],
    rules: Vec<BridgeRule>,
    list: impl FnOnce() -> Result<Vec<String>, String>,
    connect: impl Fn(usize, &str, Arc<Shared>) -> Result<Conn, String>,
) -> Result<Started, String> {
    check_rules(state, &rules)?;
    b.generation.fetch_add(1, Ordering::SeqCst);
    b.shared.wake_up(); // the old worker leaves now rather than at its next check
    b.conn.lock().map_err(|e| e.to_string())?.clear();
    b.shared.bind_session(state)?;
    b.shared.set_rules(rules);
    let names = list()?;
    let mut conns = Vec::new();
    let mut skipped = Vec::new();
    let mut last_error = String::new();
    for (i, name) in names.iter().enumerate() {
        if exclude.contains(name) {
            continue;
        }
        match connect(i, name, b.shared.clone()) {
            Ok(c) => conns.push(c),
            Err(e) => {
                last_error = e;
                skipped.push(name.clone());
            }
        }
    }
    if conns.is_empty() {
        return Err(if skipped.is_empty() {
            "No MIDI input to listen on".into()
        } else {
            last_error
        });
    }
    *b.conn.lock().map_err(|e| e.to_string())? = conns;
    Ok(Started {
        generation: b.generation.fetch_add(1, Ordering::SeqCst) + 1,
        skipped,
    })
}

fn set_rules_in(state: &AppState, b: &BridgeState, rules: Vec<BridgeRule>) -> Result<(), String> {
    check_rules(state, &rules)?;
    b.shared.set_rules(rules);
    Ok(())
}

pub(crate) fn stop_in(b: &BridgeState) -> Result<(), String> {
    b.generation.fetch_add(1, Ordering::SeqCst);
    b.shared.wake_up();
    b.conn.lock().map_err(|e| e.to_string())?.clear();
    b.shared.clear();
    Ok(())
}

#[tauri::command]
pub async fn bridge_ports() -> Result<Vec<String>, String> {
    // coverage: async command wrapper; `input_names` is called by a test.
    tauri::async_runtime::spawn_blocking(input_names)
        .await
        .map_err(|e| e.to_string())?
}

/// Start listening on every MIDI input except those named in `exclude`, with these rules (replacing any running
/// bridge). Returns the names of ports that could not be opened.
#[tauri::command]
pub async fn bridge_start<R: Runtime>(
    exclude: Vec<String>,
    rules: Vec<RuleDto>,
    app: AppHandle<R>,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let rules: Vec<BridgeRule> = rules.into_iter().map(Into::into).collect();
        let b = app.state::<BridgeState>();
        let started = start_in(
            &app.state::<AppState>(),
            &b,
            &exclude,
            rules,
            input_names,
            connect_at,
        )?;
        spawn_worker(
            app.clone(),
            b.shared.clone(),
            b.generation.clone(),
            started.generation,
        );
        Ok(started.skipped)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Replace the rules of a running (or stopped) bridge.
#[tauri::command]
pub async fn bridge_set_rules<R: Runtime>(
    rules: Vec<RuleDto>,
    app: AppHandle<R>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let rules: Vec<BridgeRule> = rules.into_iter().map(Into::into).collect();
        set_rules_in(&app.state::<AppState>(), &app.state::<BridgeState>(), rules)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn bridge_stop<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || stop_in(&app.state::<BridgeState>()))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;
    use serde_json::{json, Value};
    use stomp_core::{Client, SimDevice};

    fn state(editing: bool) -> AppState {
        let mut client: Client<crate::Boxed> = Client::new(Box::new(
            SimDevice::from_browse(include_str!("../../../tests/fixtures/pro_tree.txt")).unwrap(),
        ));
        let tree = client.browse("root").unwrap();
        AppState::from_session(Some(Session {
            client,
            tree,
            source: "sim".into(),
            editing,
            broken: false,
        }))
    }

    fn rule(cc: u8, target: &str, min: f64, max: f64) -> BridgeRule {
        BridgeRule {
            channel: Some(1),
            cc,
            target: target.into(),
            min,
            max,
        }
    }

    fn run(shared: &Shared, st: &AppState) -> Vec<Out> {
        let mut out = Vec::new();
        shared.flush(st, &mut |o| out.push(o));
        out
    }

    fn value(st: &AppState, path: &str) -> Value {
        st.0.lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tree
            .get(path)
            .unwrap()
            .value
            .clone()
    }

    #[test]
    fn a_cc_writes_its_parameter_and_only_the_latest_value_per_parameter_is_sent() {
        let (shared, st) = (Shared::default(), state(true));
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![
            rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0),
            rule(41, "root\\app\\gate\\on_off", 0.0, 100.0),
        ]);
        for v in [10u8, 50, 127] {
            shared.on_message(&[0xB0, 40, v]); // a fast sweep
        }
        shared.on_message(&[0xB0, 41, 127]);
        shared.on_message(&[0xB1, 40, 0]); // another channel: not ours
        shared.on_message(&[0xC0, 3]); // not a control change
        let out = run(&shared, &st);
        let seen: Vec<_> = out
            .iter()
            .filter_map(|o| {
                if let Out::Seen(s) = o {
                    Some(s.clone())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            seen,
            vec![MidiSeen {
                channel: 2,
                cc: 40,
                value: 0
            }]
        ); // the latest message, for the monitor
        let Some(Out::Changes(c)) = out.iter().find(|o| matches!(o, Out::Changes(_))) else {
            panic!("no changes")
        };
        assert_eq!(c.len(), 2);
        assert_eq!(value(&st, "root\\app\\delay\\fdbk").as_f64(), Some(100.0));
        assert_eq!(value(&st, "root\\app\\gate\\on_off"), json!("ON"));
        assert!(
            run(&shared, &st).is_empty(),
            "nothing is written again until another CC arrives"
        );
    }

    #[test]
    fn nothing_is_written_while_editing_is_locked_and_the_reason_is_reported() {
        let (shared, st) = (Shared::default(), state(false));
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        let before = value(&st, "root\\app\\delay\\fdbk");
        shared.on_message(&[0xB0, 40, 127]);
        let out = run(&shared, &st);
        assert!(out
            .iter()
            .any(|o| matches!(o, Out::Error(e) if e.contains("editing"))));
        assert_eq!(value(&st, "root\\app\\delay\\fdbk"), before);
    }

    #[test]
    fn switching_preset_drops_waiting_values_and_changed_rules_start_clean() {
        let (shared, st) = (Shared::default(), state(true));
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        let before = value(&st, "root\\app\\delay\\fdbk");
        shared.on_message(&[0xB0, 40, 127]);
        shared.clear(); // what the app does when it switches preset itself
        assert!(!run(&shared, &st)
            .iter()
            .any(|o| matches!(o, Out::Changes(_))));
        assert_eq!(value(&st, "root\\app\\delay\\fdbk"), before);
        shared.on_message(&[0xB0, 40, 127]);
        shared.set_rules(vec![]); // replacing the rules also drops what was waiting
        assert!(!run(&shared, &st)
            .iter()
            .any(|o| matches!(o, Out::Changes(_))));
    }

    #[test]
    fn rules_are_checked_against_the_pedal_and_a_bad_one_never_writes() {
        let st = state(true);
        assert!(check_rules(&st, &[rule(40, "root\\app\\reverb\\mix", 0.0, 100.0)]).is_ok());
        for bad in [
            rule(40, "root\\sys\\key", 0.0, 100.0),
            rule(40, "root\\app\\router", 0.0, 100.0),
            rule(40, "root\\app\\output\\pst\\ctl1\\src", 0.0, 100.0),
        ] {
            assert!(
                check_rules(&st, std::slice::from_ref(&bad)).is_err(),
                "{}",
                bad.target
            );
        }
        // a rule that became invalid after it was set is refused at write time
        let shared = Shared::default();
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, "root\\sys\\key", 0.0, 100.0)]);
        shared.on_message(&[0xB0, 40, 127]);
        assert!(run(&shared, &st).iter().any(|o| matches!(o, Out::Error(_))));
        assert!(AppState::from_session(None).0.lock().unwrap().is_none());
    }

    /// A session on the simulator (reporting itself as `source`) that counts the frames sent to it.
    fn counted_state(source: &str) -> (AppState, Arc<std::sync::atomic::AtomicUsize>) {
        struct Counting(SimDevice, Arc<std::sync::atomic::AtomicUsize>);
        impl stomp_core::Transport for Counting {
            fn request(&mut self, lines: &[String]) -> stomp_core::Result<String> {
                self.1.fetch_add(1, Ordering::SeqCst);
                self.0.request(lines)
            }
        }
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sim =
            SimDevice::from_browse(include_str!("../../../tests/fixtures/pro_tree.txt")).unwrap();
        let mut client: Client<crate::Boxed> = Client::new(Box::new(Counting(sim, n.clone())));
        let tree = client.browse("root").unwrap();
        n.store(0, Ordering::SeqCst);
        let st = AppState::from_session(Some(Session {
            client,
            tree,
            source: source.into(),
            editing: true,
            broken: false,
        }));
        (st, n)
    }

    fn sweep(shared: &Shared) {
        shared.set_rules(vec![
            rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0),
            rule(41, "root\\app\\gate\\on_off", 0.0, 100.0),
            rule(42, "root\\app\\reverb\\mix", 0.0, 100.0),
        ]);
        for v in [10u8, 60, 127] {
            for cc in [40u8, 41, 42] {
                shared.on_message(&[0xB0, cc, v]);
            }
        }
    }

    #[test]
    fn a_sweep_over_several_parameters_is_one_message_to_the_simulator() {
        let (st, frames) = counted_state("sim");
        let shared = Shared::default();
        shared.bind_session(&st).unwrap();
        sweep(&shared);
        let out = run(&shared, &st);
        let Some(Out::Changes(c)) = out.iter().find(|o| matches!(o, Out::Changes(_))) else {
            panic!("no changes")
        };
        assert_eq!(c.len(), 3);
        assert_eq!(frames.load(Ordering::SeqCst), 1, "all three in one frame");
        assert_eq!(value(&st, "root\\app\\delay\\fdbk").as_f64(), Some(100.0));
        assert_eq!(value(&st, "root\\app\\gate\\on_off"), json!("ON"));
        assert_eq!(value(&st, "root\\app\\reverb\\mix").as_f64(), Some(1.0));
    }

    #[test]
    fn on_a_pedal_the_same_sweep_is_also_one_message_and_a_one_item_flush_is_a_plain_write() {
        let (st, frames) = counted_state("usb");
        let shared = Shared::default();
        shared.bind_session(&st).unwrap();
        sweep(&shared);
        let out = run(&shared, &st);
        let changes: usize = out
            .iter()
            .map(|o| if let Out::Changes(c) = o { c.len() } else { 0 })
            .sum();
        assert_eq!(changes, 3);
        assert_eq!(frames.load(Ordering::SeqCst), 1, "one frame for the sweep");
        shared.on_message(&[0xB0, 40, 0]);
        run(&shared, &st);
        assert_eq!(frames.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn re_reading_several_parameters_is_one_message_and_reports_only_what_changed() {
        let (st, frames) = counted_state("usb");
        let paths: Vec<String> = [
            "root\\app\\delay\\fdbk",
            "root\\app\\reverb\\mix",
            "root\\app\\gate\\on_off",
            "root\\app\\delay\\mix",
        ]
        .map(String::from)
        .to_vec();
        let mut g = st.0.lock().unwrap();
        assert!(crate::refresh_paths_in(g.as_mut(), &paths)
            .unwrap()
            .is_empty());
        assert_eq!(frames.load(Ordering::SeqCst), 1, "four dials, one frame");
        // the pedal's knob moved: a write behind the session's back, then the re-read finds it
        g.as_mut()
            .unwrap()
            .client
            .write(&paths[1], &json!(0.9))
            .unwrap();
        let before = frames.load(Ordering::SeqCst);
        let c = crate::refresh_paths_in(g.as_mut(), &paths).unwrap();
        assert_eq!(frames.load(Ordering::SeqCst), before + 1);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].path, paths[1]);
        // anything outside root\app is still refused
        assert!(crate::refresh_paths_in(g.as_mut(), &["root\\sys\\key".into()]).is_err());
    }

    #[test]
    fn one_refused_parameter_in_a_batch_does_not_stop_the_others() {
        let (st, _) = counted_state("sim");
        let shared = Shared::default();
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![
            rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0),
            rule(41, "root\\sys\\key", 0.0, 100.0), // became invalid after it was set
        ]);
        shared.on_message(&[0xB0, 40, 127]);
        shared.on_message(&[0xB0, 41, 127]);
        let out = run(&shared, &st);
        assert!(out
            .iter()
            .any(|o| matches!(o, Out::Changes(c) if c.len() == 1)));
        assert!(out.iter().any(|o| matches!(o, Out::Error(_))));
        assert_eq!(value(&st, "root\\app\\delay\\fdbk").as_f64(), Some(100.0));
    }

    #[test]
    fn write_many_reports_each_item_and_respects_the_editing_lock() {
        let (st, _) = counted_state("sim");
        let items = vec![
            ("root\\app\\delay\\fdbk".to_string(), json!(20.0)),
            ("root\\app\\reverb\\mix".to_string(), json!(0.25)),
        ];
        let mut g = st.0.lock().unwrap();
        g.as_mut().unwrap().editing = false;
        let r = write_many_in(g.as_mut(), &items);
        assert!(r
            .iter()
            .all(|x| matches!(x, Err(e) if e.contains("editing"))));
        g.as_mut().unwrap().editing = true;
        let r = write_many_in(g.as_mut(), &items);
        assert!(r.iter().all(Result::is_ok));
        assert!(write_many_in(None, &items)
            .iter()
            .all(|x| matches!(x, Err(e) if e == "not connected")));
    }

    // ---- the worker thread and the commands, on Tauri's mock runtime ----

    use crate::command_tests::{mock_app, run as block_on};
    use std::sync::mpsc;
    use std::time::Duration;
    use tauri::Listener;

    /// Start a worker for a fresh generation and report the events it emits as `(name, payload)`.
    fn watch_worker(
        app: &tauri::App<tauri::test::MockRuntime>,
        rules: Vec<BridgeRule>,
    ) -> (mpsc::Receiver<(&'static str, String)>, u64) {
        let (tx, rx) = mpsc::channel();
        for name in ["bridge-change", "bridge-error", "bridge-midi"] {
            let tx = tx.clone();
            app.listen(name, move |e| {
                let _ = tx.send((name, e.payload().to_string()));
            });
        }
        let b = app.state::<BridgeState>();
        b.shared.bind_session(&app.state::<AppState>()).unwrap();
        b.shared.set_rules(rules);
        let mine = b.generation.fetch_add(1, Ordering::SeqCst) + 1;
        spawn_worker(
            app.handle().clone(),
            b.shared.clone(),
            b.generation.clone(),
            mine,
        );
        (rx, mine)
    }

    /// The payload of the next `want` event; `bridge-midi` (what the monitor shows) comes along with the others.
    fn next(rx: &mpsc::Receiver<(&'static str, String)>, want: &str) -> String {
        loop {
            let (name, payload) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if name == want {
                return payload;
            }
        }
    }

    #[test]
    fn the_worker_turns_a_cc_into_a_write_and_tells_the_screen() {
        let app = mock_app();
        block_on(crate::connect("sim".into(), None, app.handle().clone())).unwrap();
        let (rx, _) = watch_worker(&app, vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        let b = app.state::<BridgeState>();
        b.shared.on_message(&[0xB0, 40, 127]);
        let payload = next(&rx, "bridge-change");
        assert!(payload.contains("delay"), "{payload}");
        // the write reached the session's tree
        let st = app.state::<AppState>();
        assert_eq!(value(&st, "root\\app\\delay\\fdbk"), json!(100.0));
        // stopping bumps the generation: the worker leaves and a later CC is not written by it
        stop_in(&b).unwrap();
    }

    #[test]
    fn the_worker_reports_a_missing_pedal_once_per_second_not_per_message() {
        let app = mock_app();
        let (rx, _) = watch_worker(&app, vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        let b = app.state::<BridgeState>();
        b.shared.on_message(&[0xB0, 40, 10]);
        let payload = next(&rx, "bridge-error");
        assert!(payload.contains("not connected"), "{payload}");
        b.shared.on_message(&[0xB0, 40, 20]);
        b.shared.on_message(&[0xB0, 40, 30]);
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            !rx.try_iter().any(|(n, _)| n == "bridge-error"),
            "a repeat inside ERROR_EVERY is held back"
        );
        stop_in(&b).unwrap();
    }

    #[test]
    fn a_stopped_worker_leaves_without_writing() {
        let app = mock_app();
        block_on(crate::connect("sim".into(), None, app.handle().clone())).unwrap();
        let (rx, _) = watch_worker(&app, vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        let b = app.state::<BridgeState>();
        let before = value(&app.state::<AppState>(), "root\\app\\delay\\fdbk");
        b.generation.fetch_add(1, Ordering::SeqCst); // another start took over
        b.shared.wake_up();
        b.shared.on_message(&[0xB0, 40, 127]);
        std::thread::sleep(Duration::from_millis(600));
        assert!(!rx.try_iter().any(|(n, _)| n == "bridge-change"));
        assert_eq!(
            value(&app.state::<AppState>(), "root\\app\\delay\\fdbk"),
            before
        );
    }

    #[test]
    fn the_commands_check_rules_first_and_report_what_cannot_be_listened_to() {
        let app = mock_app();
        let h = || app.handle().clone();
        let dto = |target: &str| RuleDto {
            channel: None,
            cc: 40,
            target: target.into(),
            min: 0.0,
            max: 100.0,
        };
        // no pedal yet: rules are accepted, and stopping a bridge that never ran is harmless
        block_on(bridge_set_rules(vec![dto("root\\app\\delay\\fdbk")], h())).unwrap();
        block_on(bridge_stop(h())).unwrap();
        // with a pedal, a rule aimed at something the bridge must never write is refused, running or not
        block_on(crate::connect("sim".into(), None, h())).unwrap();
        let e = block_on(bridge_set_rules(vec![dto("root\\sys\\key")], h())).unwrap_err();
        assert!(!e.is_empty());
        block_on(bridge_set_rules(vec![dto("root\\app\\delay\\fdbk")], h())).unwrap();
        assert!(block_on(bridge_start(vec![], vec![dto("root\\sys\\key")], h())).is_err());
        // excluding every port that exists leaves nothing to listen on, whatever MIDI this machine has
        if let Ok(all) = block_on(bridge_ports()) {
            let e = block_on(bridge_start(all.clone(), vec![], h())).unwrap_err();
            assert_eq!(e, "No MIDI input to listen on");
        }
        block_on(bridge_stop(h())).unwrap();
    }

    // ---- the pure parts of the commands, and the rest of the flush paths ----

    #[test]
    fn rules_from_the_screen_keep_every_field() {
        let r: BridgeRule = RuleDto {
            channel: Some(3),
            cc: 7,
            target: "root\\x".into(),
            min: 1.0,
            max: 9.0,
        }
        .into();
        assert_eq!(
            (r.channel, r.cc, r.target.as_str()),
            (Some(3), 7, "root\\x")
        );
        assert_eq!((r.min, r.max), (1.0, 9.0));
        let dto: RuleDto = serde_json::from_value(
            json!({"channel": null, "cc": 1, "target": "t", "min": 0, "max": 1}),
        )
        .unwrap();
        assert!(dto.channel.is_none());
    }

    #[test]
    fn without_a_pedal_rules_pass_and_a_waiting_cc_reports_not_connected() {
        let none = AppState::from_session(None);
        assert!(check_rules(&none, &[rule(1, "root\\anything", 0.0, 1.0)]).is_ok());
        let shared = Shared::default();
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        shared.on_message(&[0xB0, 40, 1]);
        let out = run(&shared, &none);
        assert!(out
            .iter()
            .any(|o| matches!(o, Out::Error(e) if e == "not connected")));
    }

    #[test]
    fn events_for_the_screen_are_named_and_errors_are_throttled() {
        let mut got: Vec<(&'static str, Value)> = Vec::new();
        let mut last = None;
        let mut emit = |n: &'static str, v: Value| got.push((n, v));
        forward(
            Out::Seen(MidiSeen {
                channel: 1,
                cc: 2,
                value: 3,
            }),
            &mut last,
            &mut emit,
        );
        forward(Out::Changes(vec![]), &mut last, &mut emit);
        forward(Out::Error("first".into()), &mut last, &mut emit);
        forward(Out::Error("second".into()), &mut last, &mut emit); // within a second: dropped
        last = Some(Instant::now() - ERROR_EVERY - Duration::from_millis(1));
        forward(Out::Error("third".into()), &mut last, &mut emit);
        let names: Vec<_> = got.iter().map(|g| g.0).collect();
        assert_eq!(
            names,
            [
                "bridge-midi",
                "bridge-change",
                "bridge-error",
                "bridge-error"
            ]
        );
        assert_eq!(got[0].1, json!({"channel": 1, "cc": 2, "value": 3}));
        assert_eq!(
            (got[2].1.as_str(), got[3].1.as_str()),
            (Some("first"), Some("third"))
        );
    }

    #[test]
    fn start_installs_the_rules_and_a_failed_connection_leaves_nothing_running() {
        let st = state(true);
        let b = BridgeState::default();
        let good = || vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)];
        // a bad rule is refused before anything changes
        let bad = vec![rule(40, "root\\sys\\key", 0.0, 100.0)];
        let g0 = b.generation.load(Ordering::SeqCst);
        let names = || Ok(vec!["nope".to_string()]);
        let none: [String; 0] = [];
        assert!(start_in(&st, &b, &none, bad, names, |_, _, _| Err("unused".into())).is_err());
        assert_eq!(b.generation.load(Ordering::SeqCst), g0);
        // a port that cannot be opened: the old connections are gone and the error is passed on
        let e = start_in(&st, &b, &none, good(), names, |_, p, _| {
            Err(format!("{p} not found"))
        })
        .err()
        .unwrap();
        assert_eq!(e, "nope not found");
        assert_eq!(b.generation.load(Ordering::SeqCst), g0 + 1);
        // the rules were installed, so a CC that arrives is queued
        b.shared.on_message(&[0xB0, 40, 127]);
        assert!(run(&b.shared, &st)
            .iter()
            .any(|o| matches!(o, Out::Changes(_))));
        // changing rules while running
        set_rules_in(&st, &b, good()).unwrap();
        assert!(set_rules_in(&st, &b, vec![rule(1, "root\\sys\\key", 0.0, 1.0)]).is_err());
        // stopping drops what waits and invalidates the worker
        b.shared.on_message(&[0xB0, 40, 1]);
        stop_in(&b).unwrap();
        assert!(run(&b.shared, &st)
            .iter()
            .all(|o| !matches!(o, Out::Changes(_))));
        assert_eq!(b.generation.load(Ordering::SeqCst), g0 + 2);
        b.clear_pending();
    }

    #[test]
    fn every_port_is_opened_except_the_excluded_ones_and_a_failing_port_is_skipped() {
        let st = state(true);
        let b = BridgeState::default();
        let rules = || vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)];
        let names = || {
            Ok(vec![
                "A".into(),
                "B".into(),
                "B".into(),
                "C".into(),
                "D".into(),
            ])
        };
        let opened = std::cell::RefCell::new(Vec::new());
        let open = |i: usize, n: &str, _: Arc<Shared>| {
            if n == "D" {
                return Err("busy".to_string());
            }
            opened.borrow_mut().push((i, n.to_string()));
            Ok(Box::new(()) as Conn)
        };
        let r = start_in(&st, &b, &["C".to_string()], rules(), names, open).unwrap();
        // identical names are opened by position; the excluded name is left out; the busy one is reported
        assert_eq!(
            *opened.borrow(),
            vec![(0, "A".into()), (1, "B".into()), (2, "B".into())]
        );
        assert_eq!(r.skipped, vec!["D".to_string()]);
        assert_eq!(b.conn.lock().unwrap().len(), 3);
        stop_in(&b).unwrap();
        assert!(b.conn.lock().unwrap().is_empty());
        // everything excluded: nothing to listen on
        let e = start_in(
            &st,
            &b,
            &["A".into()],
            rules(),
            || Ok(vec!["A".into()]),
            |_, _, _| Err("x".into()),
        )
        .err()
        .unwrap();
        assert_eq!(e, "No MIDI input to listen on");
    }

    /// Listing inputs needs a MIDI service, which a headless machine may not have: either answer is fine, and a
    /// port that does not exist is never connected.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn listing_ports_works_and_an_unknown_port_is_not_connected() {
        let _ = input_names();
        let r = connect("no such port (test)", Arc::new(Shared::default()));
        assert!(r.is_err());
    }

    #[cfg(target_os = "android")]
    #[test]
    fn android_has_no_midi_input_yet() {
        assert!(input_names().is_err());
        assert!(connect("x", Arc::new(Shared::default())).is_err());
    }

    #[test]
    fn a_dead_link_is_not_written_to_and_an_unchanged_value_is_not_sent() {
        let (shared, st) = (Shared::default(), state(true));
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        shared.on_message(&[0xB0, 40, 127]);
        assert_eq!(
            run(&shared, &st)
                .iter()
                .filter(|o| matches!(o, Out::Changes(_)))
                .count(),
            1
        );
        // the same CC again: the pedal already has that value, so nothing goes out
        shared.on_message(&[0xB0, 40, 127]);
        assert!(run(&shared, &st).iter().all(|o| matches!(o, Out::Seen(_))));
        // a link that failed is reported once and never tried again
        st.0.lock().unwrap().as_mut().unwrap().broken = true;
        shared.on_message(&[0xB0, 40, 0]);
        let out = run(&shared, &st);
        assert!(out
            .iter()
            .any(|o| matches!(o, Out::Error(e) if e.contains("not responding"))));
        assert!(!out.iter().any(|o| matches!(o, Out::Changes(_))));
        assert_ne!(value(&st, "root\\app\\delay\\fdbk").as_f64(), Some(0.0));
    }

    #[test]
    fn the_worker_sleeps_until_a_cc_arrives_and_can_be_woken_to_leave() {
        let shared = Arc::new(Shared::default());
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        assert!(
            !shared.wait_for_work(Duration::from_millis(20)),
            "idle: times out"
        );
        let s2 = shared.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            s2.on_message(&[0xB0, 99, 1]); // not a rule's CC: still wakes, for the monitor
        });
        assert!(shared.wait_for_work(Duration::from_secs(5)));
        t.join().unwrap();
        assert!(
            !shared.wait_for_work(Duration::from_millis(10)),
            "the wake-up was used up"
        );
        shared.wake_up();
        assert!(shared.wait_for_work(Duration::from_millis(10)));
    }

    include!("bridge_hw_tests.rs");

    #[test]
    fn flush_callbacks_run_without_holding_session_lock() {
        let (shared, st) = (Shared::default(), state(true));
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        shared.on_message(&[0xB0, 40, 127]);
        let mut changed = false;
        shared.flush(&st, &mut |out| {
            if matches!(out, Out::Changes(_)) {
                assert!(st.0.try_lock().is_ok());
                changed = true;
            }
        });
        assert!(changed);
    }

    #[test]
    fn queued_cc_from_old_session_never_reaches_replacement() {
        let (shared, st) = (Shared::default(), state(true));
        shared.bind_session(&st).unwrap();
        let path = "root\\app\\delay\\fdbk";
        shared.set_rules(vec![rule(40, path, 0.0, 100.0)]);
        shared.on_message(&[0xB0, 40, 127]);
        crate::disconnect_in(&st).unwrap();
        crate::connect_in(&st, &crate::TunerPoll::default(), "sim", None).unwrap();
        let before = value(&st, path);
        let out = run(&shared, &st);
        assert!(out
            .iter()
            .any(|o| matches!(o, Out::Error(e) if e == "obsolete session command")));
        assert!(!out.iter().any(|o| matches!(o, Out::Changes(_))));
        assert_eq!(value(&st, path), before);
        shared.on_message(&[0xB0, 40, 127]);
        assert!(run(&shared, &st)
            .iter()
            .any(|o| matches!(o, Out::Changes(_))));
    }

    #[test]
    fn cc_received_disconnected_is_not_replayed_on_connect() {
        let st = AppState::default();
        let shared = Shared::default();
        shared.bind_session(&st).unwrap();
        let path = "root\\app\\delay\\fdbk";
        shared.set_rules(vec![rule(40, path, 0.0, 100.0)]);
        shared.on_message(&[0xB0, 40, 127]);
        crate::connect_in(&st, &crate::TunerPoll::default(), "sim", None).unwrap();
        let before = value(&st, path);
        assert!(!run(&shared, &st)
            .iter()
            .any(|o| matches!(o, Out::Changes(_))));
        assert_eq!(value(&st, path), before);
    }
}
