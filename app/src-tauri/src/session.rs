//! The device session: the open transport and tree, how a connection is made and ended, reading values back, and the
//! helpers every command uses.

use super::*;

pub(crate) const SIM_TREE: &str = include_str!("../../../tests/fixtures/pro_tree.txt");

pub(crate) type Boxed = Box<dyn Transport + Send>;

pub(crate) struct Session {
    pub(crate) client: Client<Boxed>,
    pub(crate) tree: Tree,
    /// "usb", "ble", "wifi" or "sim". Unconfirmed protocol features are sim-only.
    pub(crate) source: String,
    /// Mirrors the UI's "Enable editing" lock; every write command refuses while it is off.
    pub(crate) editing: bool,
    /// Set when a read failed: the link is probably dead, so cleanup must not try to write to it
    /// (that would block until the transport times out).
    pub(crate) broken: bool,
}

#[derive(Default)]
pub(crate) struct AppState(
    pub(crate) std::sync::Arc<Mutex<Option<Session>>>,
    std::sync::Arc<Mutex<Lifecycle>>,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
}

/// Tokens are never reused, including after a failed open or a disconnect.
#[derive(Default)]
pub(crate) struct Lifecycle {
    generation: u64,
    phase: Phase,
    physical_busy: bool,
    cancellation: std::sync::Arc<AtomicBool>,
    shutting_down: bool,
}

impl Lifecycle {
    fn advance(&mut self, phase: Phase) -> Result<u64, String> {
        // Connected can only be reached by completion of the current open.
        if phase == Phase::Connected {
            return Err("invalid session transition".into());
        }
        let next = self
            .generation
            .checked_add(1)
            .ok_or("session generation exhausted")?;
        self.generation = next;
        self.phase = phase;
        Ok(next)
    }

    fn complete(&mut self, generation: u64, succeeded: bool) -> Result<(), String> {
        if generation != self.generation || self.phase != Phase::Connecting {
            return Err("obsolete session result".into());
        }
        self.phase = if succeeded {
            Phase::Connected
        } else {
            Phase::Disconnected
        };
        Ok(())
    }
}

impl AppState {
    #[cfg(test)]
    pub(crate) fn from_session(session: Option<Session>) -> Self {
        let phase = if session.is_some() {
            Phase::Connected
        } else {
            Phase::Disconnected
        };
        Self(
            std::sync::Arc::new(Mutex::new(session)),
            std::sync::Arc::new(Mutex::new(Lifecycle {
                generation: 0,
                phase,
                physical_busy: false,
                cancellation: std::sync::Arc::new(AtomicBool::new(false)),
                shutting_down: false,
            })),
        )
    }
}

#[derive(Serialize)]
pub(crate) struct NodeDto {
    pub(crate) path: String,
    pub(crate) meta: Value,
}

#[derive(Serialize)]
pub(crate) struct Snapshot {
    pub(crate) source: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) nodes: Vec<NodeDto>,
}

#[derive(Serialize, Debug, Clone)]
pub(crate) struct ValueChange {
    pub(crate) path: String,
    pub(crate) value: Value,
}

pub(crate) fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Run blocking device work off the async runtime (serial/BLE calls can take seconds).
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(err)?
}

/// Run `f` on a blocking thread with the session (if any) locked.
pub(crate) async fn with_session<R: Runtime, T: Send + 'static>(
    app: AppHandle<R>,
    f: impl FnOnce(Option<&mut Session>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let generation = session_generation(&app.state::<AppState>())?;
    blocking(move || with_generation(&app.state::<AppState>(), generation, f)).await
}

/// A ticket identifies the connected session, never a future connection.
/// None represents a command submitted while no session was admitted.
pub(crate) type SessionGeneration = Option<u64>;

pub(crate) fn generation_from(lifecycle: &Mutex<Lifecycle>) -> Result<SessionGeneration, String> {
    let lifecycle = lifecycle.lock().map_err(err)?;
    Ok(
        (lifecycle.phase == Phase::Connected && !lifecycle.physical_busy)
            .then_some(lifecycle.generation),
    )
}

pub(crate) fn session_generation(state: &AppState) -> Result<SessionGeneration, String> {
    generation_from(&state.1)
}

pub(crate) fn generation_source(state: &AppState) -> std::sync::Arc<Mutex<Lifecycle>> {
    state.1.clone()
}

pub(crate) fn with_state<T>(
    state: &AppState,
    f: impl FnOnce(Option<&mut Session>) -> Result<T, String>,
) -> Result<T, String> {
    with_generation(state, session_generation(state)?, f)
}

pub(crate) fn with_generation<T>(
    state: &AppState,
    generation: SessionGeneration,
    f: impl FnOnce(Option<&mut Session>) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = state
        .0
        .lock()
        .map_err(|_| "the device session is unavailable".to_string())?;
    let current = session_generation(state)?;
    if generation.is_some() && generation != current {
        return Err("obsolete session command".into());
    }
    if generation.is_some() {
        if guard.as_ref().is_some_and(|session| session.broken) {
            return Err("device session is retired".into());
        }
        f(guard.as_mut())
    } else {
        f(None)
    }
}

/// Reject additional frames once the session has been cancelled. A request
/// already inside a synchronous driver may still finish.
struct CancellableTransport {
    inner: Boxed,
    cancel: std::sync::Arc<AtomicBool>,
}

impl Transport for CancellableTransport {
    fn request(&mut self, lines: &[String]) -> stomp_core::Result<String> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(stomp_core::Error::cancelled());
        }
        self.inner.request(lines)
    }

    fn cleanup_tuner_off(&mut self) -> stomp_core::Result<String> {
        self.inner.cleanup_tuner_off()
    }
}

/// Switch the pedal's tuner off (if on) and drop the session, releasing the connection.
pub(crate) fn close_session(mut old: Option<Session>) {
    if let Some(session) = old.as_mut().filter(|s| !s.broken) {
        let on = session.tree.get(TUNER_ON).and_then(|n| n.value.as_str()) == Some("ON");
        if on {
            if let Err(e) = session.client.cleanup_tuner_off() {
                stomp_core::diag::log("conn", format!("tuner cleanup failed: {e}"));
            }
        }
    }
}

/// How long to look for the pedal on the network before suggesting a manual address.
pub(crate) const DISCOVERY_WAIT: Duration = Duration::from_secs(5);

/// The address to use for Wi-Fi: the one the user typed, else the first pedal that announces itself.
pub(crate) fn wifi_address(address: Option<&str>) -> Result<String, String> {
    if let Some(a) = address.map(str::trim).filter(|a| !a.is_empty()) {
        return Ok(a.to_string());
    }
    // coverage: `discover` needs a pedal announcing itself over mDNS; `first_pedal` is tested.
    first_pedal(stomp_core::net::discover(DISCOVERY_WAIT).map_err(err)?)
}

pub(crate) fn first_pedal(found: Vec<stomp_core::net::Found>) -> Result<String, String> {
    found.into_iter().next().map(|f| f.address).ok_or_else(|| {
        "No pedal found on this network. Check that it is on the same Wi-Fi, or enter its address (like 192.168.1.20:5555)."
            .to_string()
    })
}

// The `#[tauri::command]` wrappers are generic over the runtime and tested on Tauri's mock runtime
// (`command_tests.rs`); only `run`, `start_tuner`'s real window events and the OS dialogs need a live app.
pub(crate) fn connect_blocking<R: Runtime>(
    app: &AppHandle<R>,
    source: &str,
    address: Option<&str>,
) -> Result<Snapshot, String> {
    // Tell the screen which step the connect is on, and that bytes are arriving (`connect-progress` events).
    // Byte counts are throttled: a Bluetooth reply is hundreds of notifications.
    let events = app.clone();
    let last_bytes = Mutex::new(Instant::now() - Duration::from_secs(1));
    stomp_core::progress::set_sink(Some(std::sync::Arc::new(move |p| match p {
        stomp_core::progress::Progress::Stage(s) => {
            let _ = events.emit("connect-progress", serde_json::json!({ "stage": s }));
        }
        stomp_core::progress::Progress::Bytes(n) => {
            if let Ok(mut t) = last_bytes.lock() {
                if t.elapsed() >= Duration::from_millis(150) {
                    *t = Instant::now();
                    let _ = events.emit("connect-progress", serde_json::json!({ "bytes": n }));
                }
            }
        }
    })));
    let result = connect_in(
        &app.state::<AppState>(),
        &app.state::<TunerPoll>(),
        source,
        address,
    );
    stomp_core::progress::set_sink(None);
    result
}

pub(crate) fn connect_in(
    state: &AppState,
    poll: &TunerPoll,
    source: &str,
    address: Option<&str>,
) -> Result<Snapshot, String> {
    connect_with(state, poll, |cancel| {
        open_session_with_cancel(source, address, cancel, None)
    })
}

/// Injection seam for deterministic lifecycle tests; production uses the real opener.
fn connect_with(
    state: &AppState,
    poll: &TunerPoll,
    open: impl FnOnce(std::sync::Arc<AtomicBool>) -> Result<(Session, Snapshot), String>,
) -> Result<Snapshot, String> {
    // Reserve ownership before waiting for device I/O; no lifecycle lock is
    // held while an old request drains.
    let (generation, mut transition) = reserve_connect(state)?;
    poll.0.fetch_add(1, Ordering::SeqCst);
    let old = state.0.lock().map_err(err)?.take();
    close_session(old);
    // A disconnect during replacement teardown must prevent a new open.
    {
        let lifecycle = state.1.lock().map_err(err)?;
        if lifecycle.generation != generation {
            return Err("obsolete session result".into());
        }
    }
    let cancel = state.1.lock().map_err(err)?.cancellation.clone();
    let result = open(cancel).inspect_err(|e| {
        stomp_core::diag::log("conn", format!("connect failed: {e}"));
    });
    // The slot is empty while the transition is reserved. Acquire it first so
    // lifecycle remains accessible even if a command temporarily holds it.
    let mut slot = state.0.lock().map_err(err)?;
    let mut lifecycle = state.1.lock().map_err(err)?;
    // Validate before publishing either success or failure. Stale sessions are simply
    // dropped: no cleanup writes may be sent by an obsolete connection attempt.
    lifecycle.complete(generation, result.is_ok())?;
    match result {
        Ok((session, snapshot)) => {
            *slot = Some(session);
            // Publish and release ownership atomically, before another disconnect.
            lifecycle.physical_busy = false;
            transition.0 = None;
            drop(slot);
            drop(lifecycle);
            Ok(snapshot)
        }
        Err(e) => Err(e),
    }
}

/// Open the transport for `source`, read the device info and tree, and build the session plus the
/// snapshot the UI gets.
#[cfg(test)]
pub(crate) fn open_session(
    source: &str,
    address: Option<&str>,
) -> Result<(Session, Snapshot), String> {
    open_session_with_cancel(
        source,
        address,
        std::sync::Arc::new(AtomicBool::new(false)),
        None,
    )
}

fn open_session_with_cancel(
    source: &str,
    address: Option<&str>,
    cancel: std::sync::Arc<AtomicBool>,
    expected_id: Option<&str>,
) -> Result<(Session, Snapshot), String> {
    use stomp_core::diag;
    if cancel.load(Ordering::SeqCst) {
        return Err("session cancelled".into());
    }
    diag::log(
        "conn",
        format!(
            "connect over {source}{}",
            if address.is_some_and(|a| !a.trim().is_empty()) {
                " (address given)"
            } else {
                ""
            }
        ),
    );
    let opened = std::time::Instant::now();
    let transport: Boxed = match source {
        // coverage: needs a real USB StompStation
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        "usb" => match address.map(str::trim).filter(|a| !a.is_empty()) {
            Some(port) => Box::new(SerialTransport::open(port).map_err(err)?),
            None => Box::new(SerialTransport::open_first().map_err(err)?),
        },
        #[cfg(any(target_os = "ios", target_os = "android"))]
        "usb" => return Err("USB serial is not available on this platform".into()),
        // coverage: needs a real Bluetooth adapter and pedal
        #[cfg(not(target_os = "android"))]
        "ble" => Box::new(BleTransport::connect_cancellable(cancel.clone()).map_err(err)?),
        #[cfg(target_os = "android")]
        "ble" => return Err("Bluetooth is not available on this platform".into()),
        "wifi" => Box::new(TcpTransport::connect(&wifi_address(address)?).map_err(err)?),
        "sim" => Box::new(SimDevice::from_browse(SIM_TREE).map_err(err)?),
        other => return Err(format!("unknown source: {other}")),
    };
    diag::log(
        "conn",
        format!("transport open after {} ms", opened.elapsed().as_millis()),
    );
    let label = match source {
        "usb" => "usb",
        "ble" => "ble",
        "wifi" => "wifi",
        _ => "sim",
    };
    let guarded = CancellableTransport {
        inner: transport,
        cancel,
    };
    let mut client = Client::new(Box::new(diag::Logged::new(guarded, label)) as Boxed);
    stomp_core::progress::stage("Reading the pedal's name and firmware");
    let info = client.info().map_err(|e| {
        diag::log("conn", format!("reading device info failed: {e}"));
        err(e)
    })?;
    if let Some(expected) = expected_id {
        verify_recovery_identity(expected, &info.id)?;
    }
    stomp_core::progress::stage("Receiving the pedal's settings");
    let tree = client.browse("root").map_err(|e| {
        diag::log("conn", format!("reading the tree failed: {e}"));
        err(e)
    })?;
    diag::log(
        "conn",
        format!(
            "connected: firmware {}, {} nodes, {} skipped, {} ms in all",
            info.version,
            tree.iter().count(),
            tree.skipped().len(),
            opened.elapsed().as_millis()
        ),
    );
    if let Some(expected) = expected_id {
        verify_recovery_identity(expected, recovery_identity(&tree).unwrap_or(""))?;
    }
    let nodes = snapshot_nodes(&tree);
    Ok((
        Session {
            client,
            tree,
            source: source.to_string(),
            editing: true,
            broken: false,
        },
        Snapshot {
            source: source.to_string(),
            name: info.name,
            version: info.version,
            nodes,
        },
    ))
}

/// Last four characters only, never a byte slice (ids are ASCII, but this must not panic on
/// anything else).
pub(crate) fn mask_tail(s: &str) -> String {
    let n = s.chars().count();
    if n == 0 {
        return String::new();
    }
    format!(
        "•••• {}",
        s.chars().skip(n.saturating_sub(4)).collect::<String>()
    )
}

/// Values that must never reach the webview or the IPC channel: the licence, key, password and
/// anything under `wifi`. The device id is sent masked (last four characters).
pub(crate) fn is_secret(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p == "root\\sys\\key"
        || p == "root\\sys\\pwd"
        || p == "root\\sys\\_license"
        || p == "root\\sys\\wifi"
        || p.starts_with("root\\sys\\wifi\\")
}

/// The node list for the UI, with secrets stripped and the id masked. Names, version, arch and
/// author are kept.
pub(crate) fn snapshot_nodes(tree: &Tree) -> Vec<NodeDto> {
    tree.iter()
        .map(|n| {
            let mut meta = n.meta.clone();
            let lower = n.path.to_ascii_lowercase();
            let new = if is_secret(&n.path) {
                Some(Value::String(String::new()))
            } else if lower == "root\\sys\\_id" {
                Some(Value::String(mask_tail(n.value.as_str().unwrap_or(""))))
            } else {
                None
            };
            if let (Some(v), Some(m)) = (new, meta.as_object_mut()) {
                // `def` repeats the value on these nodes, so it is replaced too.
                for k in ["value", "def"] {
                    if m.contains_key(k) {
                        m.insert(k.into(), v.clone());
                    }
                }
            }
            NodeDto {
                path: n.path.clone(),
                meta,
            }
        })
        .collect()
}

/// Sets the flag back to false when dropped.
pub(crate) struct ClearOnDrop<'a>(pub(crate) &'a AtomicBool);

impl Drop for ClearOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Runs `f` unless another connect is in progress; the flag is cleared afterwards, even if `f` panics,
/// so later connects are not refused for good.
pub(crate) fn connect_guarded<T>(
    flag: &AtomicBool,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if flag.swap(true, Ordering::SeqCst) {
        return Err("already connecting".to_string());
    }
    let _clear = ClearOnDrop(flag);
    f()
}

/// Connect to the pedal over USB (`usb`), Bluetooth LE (`ble`), Wi-Fi (`wifi`, optionally at
/// `address` as `host:port`, else discovered) or to the built-in simulator (`sim`).
#[tauri::command]
pub async fn connect<R: Runtime>(
    source: String,
    address: Option<String>,
    app: AppHandle<R>,
) -> Result<Snapshot, String> {
    blocking(move || {
        // One connect at a time: two racing would fight over the single USB/BLE connection.
        connect_guarded(&app.state::<TunerPoll>().1, || {
            connect_blocking(&app, &source, address.as_deref())
        })
    })
    .await
}


fn recovery_identity(tree: &Tree) -> Option<&str> {
    tree.get("root\\sys\\_id")
        .and_then(|node| node.value.as_str())
        .filter(|id| !id.trim().is_empty())
}

fn verify_recovery_identity(expected: &str, observed: &str) -> Result<(), String> {
    if expected.trim().is_empty() || expected != observed {
        return Err("recovery device identity mismatch or unavailable".into());
    }
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct RecoveryStatus {
    broken: bool,
    generation: Option<u64>,
}

/// Read local state only; no extra frame is sent to the device.
#[tauri::command]
pub async fn recovery_status<R: Runtime>(
    app: AppHandle<R>,
) -> Result<RecoveryStatus, String> {
    blocking(move || {
        let state = app.state::<AppState>();
        let slot = state.0.lock().map_err(err)?;
        let generation = session_generation(&state)?;
        Ok(RecoveryStatus {
            broken: generation.is_some() && slot.as_ref().is_some_and(|s| s.broken),
            generation,
        })
    })
    .await
}

fn recover_in(
    state: &AppState,
    poll: &TunerPoll,
    expected_generation: u64,
    address: Option<&str>,
    progress: impl Fn(u8, &str),
) -> Result<Snapshot, String> {
    use stomp_core::recovery::RecoveryManager;
    // Lock slot then lifecycle, as for ordinary command admission. Reserve only the exact
    // broken generation that requested recovery; a concurrent manual connection wins.
    let mut slot = state.0.lock().map_err(err)?;
    let old = slot.as_ref().ok_or("no session to recover")?;
    if !old.broken || old.source == "sim" {
        return Err("session is not eligible for recovery".into());
    }
    let identity = recovery_identity(&old.tree)
        .ok_or("device identity unavailable; reconnect manually")?
        .to_owned();
    let source = old.source.clone();
    let (generation, mut transition, cancel) = {
        let mut lifecycle = state.1.lock().map_err(err)?;
        if lifecycle.shutting_down
            || lifecycle.physical_busy
            || lifecycle.phase != Phase::Connected
            || lifecycle.generation != expected_generation
        {
            return Err("obsolete recovery request".into());
        }
        let generation = lifecycle.advance(Phase::Connecting)?;
        lifecycle.cancellation.store(true, Ordering::SeqCst);
        lifecycle.cancellation = std::sync::Arc::new(AtomicBool::new(false));
        lifecycle.physical_busy = true;
        (
            generation,
            PhysicalTransition(Some(state.1.clone())),
            lifecycle.cancellation.clone(),
        )
    };
    poll.0.fetch_add(1, Ordering::SeqCst);
    let old = slot.take();
    drop(slot);
    // Broken sessions never send cleanup writes.
    close_session(old);
    let mut manager = RecoveryManager::new(generation, 3);
    let mut last_error = "recovery attempts exhausted".to_owned();
    for attempt in 1..=3_u8 {
        if cancel.load(Ordering::SeqCst) {
            manager.cancel();
            return Err("recovery cancelled".into());
        }
        if !manager.released(generation) {
            break;
        }
        let Some(delay) = manager.retry_delay_ms() else {
            break;
        };
        progress(attempt, "Waiting to reconnect");
        let deadline = Instant::now() + Duration::from_millis(delay);
        while Instant::now() < deadline {
            if cancel.load(Ordering::SeqCst) {
                manager.cancel();
                return Err("recovery cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let ticket = manager
            .start_attempt(generation)
            .ok_or("invalid recovery transition")?;
        progress(attempt, "Verifying device and receiving settings");
        match open_session_with_cancel(&source, address, cancel.clone(), Some(&identity)) {
            Ok((mut session, snapshot)) => {
                if !manager.opened(ticket, true) || !manager.resynchronised(ticket) {
                    return Err("invalid recovery result".into());
                }
                // Never restore editing or replay old queued writes automatically.
                session.editing = false;
                let mut slot = state.0.lock().map_err(err)?;
                let mut lifecycle = state.1.lock().map_err(err)?;
                if cancel.load(Ordering::SeqCst) {
                    return Err("recovery cancelled".into());
                }
                lifecycle.complete(generation, true)?;
                *slot = Some(session);
                lifecycle.physical_busy = false;
                transition.0 = None;
                return Ok(snapshot);
            }
            Err(error) => {
                last_error = error;
                manager.failed(ticket);
            }
        }
    }
    Err(last_error)
}

#[tauri::command]
pub async fn recover_connection<R: Runtime>(
    expected_generation: u64,
    address: Option<String>,
    app: AppHandle<R>,
) -> Result<Snapshot, String> {
    blocking(move || {
        recover_in(
            &app.state::<AppState>(),
            &app.state::<TunerPoll>(),
            expected_generation,
            address.as_deref(),
            |attempt, stage| {
                let _ = app.emit(
                    "connect-progress",
                    serde_json::json!({ "stage": format!("Recovery {attempt}/3: {stage}") }),
                );
            },
        )
    })
    .await
}

pub(crate) fn refresh_in(session: Option<&mut Session>) -> Result<Vec<ValueChange>, String> {
    let s = session.ok_or("not connected")?;
    match s.client.refresh_changes(&mut s.tree, "root\\app") {
        Ok(c) => Ok(changes(c)),
        Err(e) => Err(note_link(s, e)),
    }
}

/// Re-read the live values under `root\app` and return only what changed.
#[tauri::command]
pub async fn refresh<R: Runtime>(app: AppHandle<R>) -> Result<Vec<ValueChange>, String> {
    with_session(app, refresh_in).await
}

/// Re-read a handful of parameters (Live mode's four dials). Read-only, and limited to `root\\app`.
pub(crate) fn refresh_paths_in(
    session: Option<&mut Session>,
    paths: &[String],
) -> Result<Vec<ValueChange>, String> {
    let s = session.ok_or("not connected")?;
    if paths.len() > 8
        || paths
            .iter()
            .any(|p| !p.to_ascii_lowercase().starts_with("root\\app\\"))
    {
        return Err("only a few root\\app parameters can be re-read this way".into());
    }
    // one frame for all of them (Live mode's four dials were four round trips about five times a second)
    match s.client.refresh_paths_changes(&mut s.tree, paths) {
        Ok(c) => Ok(changes(c)),
        Err(e) => Err(note_link(s, e)),
    }
}

#[tauri::command]
pub async fn refresh_paths<R: Runtime>(
    paths: Vec<String>,
    app: AppHandle<R>,
) -> Result<Vec<ValueChange>, String> {
    with_session(app, move |s| refresh_paths_in(s, &paths)).await
}

/// Link failures and uncertain replies retire the session; a refused command alone does not.
pub(crate) fn note_link(s: &mut Session, e: stomp_core::Error) -> String {
    if e.invalidates_session() {
        s.broken = true;
    }
    err(e)
}

pub(crate) fn require_editing(s: &Session) -> Result<(), String> {
    if s.editing {
        Ok(())
    } else {
        Err("editing is not enabled".into())
    }
}

pub(crate) fn changes(list: Vec<(String, Value)>) -> Vec<ValueChange> {
    list.into_iter()
        .map(|(path, value)| ValueChange { path, value })
        .collect()
}

pub(crate) fn editable(session: Option<&mut Session>) -> Result<&mut Session, String> {
    let s = session.ok_or("not connected")?;
    require_editing(s)?;
    Ok(s)
}

#[tauri::command]
pub async fn set_editing<R: Runtime>(on: bool, app: AppHandle<R>) -> Result<(), String> {
    with_session(app, move |s| set_editing_in(s, on)).await
}

pub(crate) fn set_editing_in(session: Option<&mut Session>, on: bool) -> Result<(), String> {
    if let Some(s) = session {
        s.editing = on;
    }
    Ok(())
}

#[tauri::command]
pub async fn disconnect<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    app.state::<TunerPoll>().0.fetch_add(1, Ordering::SeqCst);
    blocking(move || disconnect_in(&app.state::<AppState>())).await
}

/// Releases the transition reservation only after local transport teardown returns.
/// This does not guarantee that the pedal has resumed advertising.
struct PhysicalTransition(Option<std::sync::Arc<Mutex<Lifecycle>>>);

impl Drop for PhysicalTransition {
    fn drop(&mut self) {
        if let Some(source) = self.0.as_ref() {
            if let Ok(mut lifecycle) = source.lock() {
                lifecycle.physical_busy = false;
                if matches!(lifecycle.phase, Phase::Connecting | Phase::Disconnecting) {
                    lifecycle.phase = Phase::Disconnected;
                }
            }
        }
    }
}

fn reserve_connect(state: &AppState) -> Result<(u64, PhysicalTransition), String> {
    let mut lifecycle = state.1.lock().map_err(err)?;
    if lifecycle.shutting_down {
        return Err("application is shutting down".into());
    }
    if lifecycle.physical_busy {
        return Err("transport transition in progress".into());
    }
    let generation = lifecycle.advance(Phase::Connecting)?;
    lifecycle.cancellation.store(true, Ordering::SeqCst);
    lifecycle.cancellation = std::sync::Arc::new(AtomicBool::new(false));
    lifecycle.physical_busy = true;
    Ok((generation, PhysicalTransition(Some(state.1.clone()))))
}

fn reserve_disconnect(state: &AppState) -> Result<Option<PhysicalTransition>, String> {
    reserve_disconnect_mode(state, false)
}

fn reserve_disconnect_mode(
    state: &AppState,
    shutdown: bool,
) -> Result<Option<PhysicalTransition>, String> {
    let mut lifecycle = state.1.lock().map_err(err)?;
    if shutdown {
        lifecycle.shutting_down = true;
    }
    if lifecycle.physical_busy {
        // Invalidate an existing transition without waiting for its I/O or
        // releasing its exclusive ownership.
        if lifecycle.phase != Phase::Disconnecting {
            lifecycle.advance(Phase::Disconnecting)?;
        }
        lifecycle.cancellation.store(true, Ordering::SeqCst);
        return Ok(None);
    }
    lifecycle.advance(Phase::Disconnecting)?;
    lifecycle.cancellation.store(true, Ordering::SeqCst);
    lifecycle.physical_busy = true;
    Ok(Some(PhysicalTransition(Some(state.1.clone()))))
}

fn finish_disconnect(
    slot: &Mutex<Option<Session>>,
    _transition: PhysicalTransition,
) -> Result<(), String> {
    let old = slot.lock().map_err(err)?.take();
    close_session(old);
    Ok(())
}

pub(crate) fn disconnect_in(state: &AppState) -> Result<(), String> {
    let Some(transition) = reserve_disconnect(state)? else {
        return Ok(());
    };
    finish_disconnect(&state.0, transition)
}

/// Window callbacks must never wait for the device lock or transport Drop.
pub(crate) fn shutdown_in(state: &AppState) -> Result<(), String> {
    let Some(transition) = reserve_disconnect_mode(state, true)? else {
        return Ok(());
    };
    let slot = state.0.clone();
    std::thread::Builder::new()
        .name("stomp-shutdown".into())
        .spawn(move || {
            if let Err(e) = finish_disconnect(&slot, transition) {
                stomp_core::diag::log("conn", format!("shutdown failed: {e}"));
            }
        })
        .map_err(err)?;
    Ok(())
}

/// Observe the completion of the already-reserved teardown. No device lock is acquired.
pub(crate) fn shutdown_complete(state: &AppState) -> bool {
    state.1.lock().is_ok_and(|lifecycle| {
        lifecycle.shutting_down
            && !lifecycle.physical_busy
            && lifecycle.phase == Phase::Disconnected
    })
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::sync::{mpsc, Arc};

    #[test]
    fn transitions_require_current_connecting_generation() {
        let mut lifecycle = Lifecycle::default();
        assert!(lifecycle.complete(0, true).is_err());
        assert!(lifecycle.advance(Phase::Connected).is_err());
        assert_eq!(lifecycle.generation, 0);
        assert_eq!(lifecycle.phase, Phase::Disconnected);
        let first = lifecycle.advance(Phase::Connecting).unwrap();
        lifecycle.complete(first, true).unwrap();
        assert_eq!(lifecycle.phase, Phase::Connected);
        assert!(lifecycle.complete(first, false).is_err());
        let disconnected = lifecycle.advance(Phase::Disconnected).unwrap();
        assert!(disconnected > first);
        assert!(lifecycle.complete(first, true).is_err());
        let second = lifecycle.advance(Phase::Connecting).unwrap();
        lifecycle.complete(second, false).unwrap();
        assert_eq!(lifecycle.phase, Phase::Disconnected);
        assert!(second > disconnected);
    }

    #[test]
    fn exhausted_generation_never_wraps_or_changes_state() {
        let mut lifecycle = Lifecycle {
            generation: u64::MAX,
            phase: Phase::Connected,
            physical_busy: false,
            cancellation: std::sync::Arc::new(AtomicBool::new(false)),
            shutting_down: false,
        };
        assert!(lifecycle.advance(Phase::Disconnected).is_err());
        assert_eq!(lifecycle.generation, u64::MAX);
        assert_eq!(lifecycle.phase, Phase::Connected);
    }

    // Channels gate the real publication path after generation allocation, with no sleeps.
    fn late_open(replacement: bool, failure: bool) {
        let state = Arc::new(AppState::default());
        let worker_state = state.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            connect_with(&worker_state, &TunerPoll::default(), |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                if failure {
                    Err("old open failed".into())
                } else {
                    open_session("sim", None)
                }
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let old_generation = state.1.lock().unwrap().generation;
        disconnect_in(&state).unwrap();
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnecting);
        if replacement {
            assert_eq!(
                connect_in(&state, &TunerPoll::default(), "sim", None)
                    .err()
                    .unwrap(),
                "transport transition in progress"
            );
        }
        let current_generation = state.1.lock().unwrap().generation;
        assert!(current_generation > old_generation);
        release_tx.send(()).unwrap();
        assert_eq!(
            worker.join().unwrap().err().unwrap(),
            "obsolete session result"
        );
        {
            let lifecycle = state.1.lock().unwrap();
            assert_eq!(lifecycle.generation, current_generation);
            assert_eq!(lifecycle.phase, Phase::Disconnected);
            assert!(!lifecycle.physical_busy);
        }
        if replacement {
            connect_in(&state, &TunerPoll::default(), "sim", None).unwrap();
            with_state(&state, |s| set_editing_in(s, false)).unwrap();
        }
        let slot = state.0.lock().unwrap();
        assert_eq!(slot.is_some(), replacement);
        if let Some(session) = slot.as_ref() {
            assert!(!session.editing);
            assert!(require_editing(session).is_err());
        }
    }

    #[test]
    fn disconnect_rejects_late_success() {
        late_open(false, false);
    }

    #[test]
    fn replacement_rejects_late_success_without_changing_edit_lock() {
        late_open(true, false);
    }

    #[test]
    fn replacement_rejects_late_failure() {
        late_open(true, true);
    }

    #[test]
    fn failed_open_and_repeated_disconnect_allow_fresh_session() {
        let state = AppState::default();
        assert!(connect_in(&state, &TunerPoll::default(), "invalid", None).is_err());
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnected);
        disconnect_in(&state).unwrap();
        disconnect_in(&state).unwrap();
        connect_in(&state, &TunerPoll::default(), "sim", None).unwrap();
        assert_eq!(state.1.lock().unwrap().generation, 4);
        assert_eq!(state.1.lock().unwrap().phase, Phase::Connected);
    }

    #[test]
    fn closing_transport_blocks_new_open_until_drop_returns() {
        struct GatedDrop {
            entered: mpsc::Sender<()>,
            release: mpsc::Receiver<()>,
        }

        impl Transport for GatedDrop {
            fn request(&mut self, _: &[String]) -> stomp_core::Result<String> {
                panic!("broken session must not send cleanup writes");
            }
        }

        impl Drop for GatedDrop {
            fn drop(&mut self) {
                self.entered.send(()).unwrap();
                self.release.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let state = Arc::new(AppState::from_session(Some(Session {
            client: Client::new(Box::new(GatedDrop {
                entered: entered_tx,
                release: release_rx,
            }) as Boxed),
            tree: Tree::from_browse(SIM_TREE).unwrap(),
            source: "sim".into(),
            editing: false,
            broken: true,
        })));
        let closing = state.clone();
        let worker = std::thread::spawn(move || disconnect_in(&closing));
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnecting);
        assert_eq!(
            connect_in(&state, &TunerPoll::default(), "sim", None)
                .err()
                .unwrap(),
            "transport transition in progress"
        );
        disconnect_in(&state).unwrap();
        assert!(state.1.lock().unwrap().physical_busy);
        release_tx.send(()).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnected);
        connect_in(&state, &TunerPoll::default(), "sim", None).unwrap();
        assert_eq!(state.1.lock().unwrap().phase, Phase::Connected);
    }

    #[test]
    fn lifecycle_reservation_does_not_wait_for_session_mutex() {
        let state = AppState::default();
        let slot = state.0.lock().unwrap();
        let (generation, transition) = reserve_connect(&state).unwrap();
        assert_eq!(state.1.lock().unwrap().phase, Phase::Connecting);
        assert!(reserve_disconnect(&state).unwrap().is_none());
        {
            let lifecycle = state.1.lock().unwrap();
            assert!(lifecycle.generation > generation);
            assert_eq!(lifecycle.phase, Phase::Disconnecting);
            assert!(lifecycle.physical_busy);
        }
        assert!(reserve_connect(&state).is_err());
        drop(slot);
        drop(transition);
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnected);
    }

    #[test]
    fn command_admission_closes_during_reserved_disconnect() {
        let (session, _) = open_session("sim", None).unwrap();
        let state = AppState::from_session(Some(session));
        let transition = reserve_disconnect(&state).unwrap().unwrap();
        // The slot has not yet been detached, but a new command must not use it.
        assert!(with_state(&state, |s| Ok(s.is_none())).unwrap());
        let old = state.0.lock().unwrap().take();
        close_session(old);
        drop(transition);
        assert!(with_state(&state, |s| Ok(s.is_none())).unwrap());
        connect_in(&state, &TunerPoll::default(), "sim", None).unwrap();
        assert!(with_state(&state, |s| Ok(s.is_some())).unwrap());
    }

    #[test]
    fn background_access_respects_reserved_disconnect() {
        let (session, _) = open_session("sim", None).unwrap();
        let state = AppState::from_session(Some(session));
        let transition = reserve_disconnect(&state).unwrap().unwrap();
        let poll = TunerPoll::default();
        let mut events = Vec::new();
        tuner_poll_loop(&state, &poll, 0, |event| events.push(event));
        assert!(matches!(
            events.as_slice(),
            [TunerEvent::Error(e)] if e == "not connected"
        ));
        let old = state.0.lock().unwrap().take();
        close_session(old);
        drop(transition);
    }

    #[test]
    fn obsolete_ticket_cannot_execute_on_replacement() {
        let state = AppState::default();
        let poll = TunerPoll::default();
        connect_in(&state, &poll, "sim", None).unwrap();
        let ticket = session_generation(&state).unwrap();
        disconnect_in(&state).unwrap();
        connect_in(&state, &poll, "sim", None).unwrap();
        let result: Result<(), String> = with_generation(&state, ticket, |_| {
            panic!("obsolete command must not execute");
        });
        assert_eq!(result.unwrap_err(), "obsolete session command");
        assert!(with_state(&state, |session| Ok(session.is_some())).unwrap());
    }

    #[test]
    fn disconnected_ticket_never_acquires_future_session() {
        let state = AppState::default();
        let ticket = session_generation(&state).unwrap();
        assert_eq!(ticket, None);
        connect_in(&state, &TunerPoll::default(), "sim", None).unwrap();
        assert!(with_generation(&state, ticket, |session| Ok(session.is_none())).unwrap());
    }

    #[test]
    fn cancellation_signal_is_observed_without_device_lock() {
        let state = AppState::default();
        let (generation, transition) = reserve_connect(&state).unwrap();
        let token = state.1.lock().unwrap().cancellation.clone();
        let slot = state.0.lock().unwrap();
        assert!(!token.load(Ordering::SeqCst));
        assert!(reserve_disconnect(&state).unwrap().is_none());
        assert!(token.load(Ordering::SeqCst));
        assert!(state.1.lock().unwrap().generation > generation);
        drop(slot);
        drop(transition);
        let (_, next) = reserve_connect(&state).unwrap();
        assert!(!state.1.lock().unwrap().cancellation.load(Ordering::SeqCst));
        drop(next);
    }

    #[test]
    fn window_shutdown_admission_returns_while_io_slot_is_locked() {
        let state = AppState::default();
        let slot = state.0.lock().unwrap();
        shutdown_in(&state).unwrap();
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnecting);
        assert!(reserve_connect(&state).is_err());
        drop(slot);
        let until = Instant::now() + Duration::from_secs(5);
        while state.1.lock().unwrap().physical_busy {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        assert_eq!(state.1.lock().unwrap().phase, Phase::Disconnected);
    }

    #[test]
    fn cancelled_transport_rejects_normal_request_but_allows_tuner_cleanup() {
        let flag = std::sync::Arc::new(AtomicBool::new(true));
        let sim = SimDevice::from_browse(SIM_TREE).unwrap();
        let mut transport = CancellableTransport {
            inner: Box::new(sim),
            cancel: flag.clone(),
        };
        assert!(transport.request(&["read root".into()]).is_err());
        assert!(transport.cleanup_tuner_off().is_ok());
        assert!(flag.load(Ordering::SeqCst));
        assert!(transport.request(&["read root".into()]).is_err());
    }

    #[test]
    fn shutdown_permanently_closes_connection_admission() {
        let state = AppState::default();
        let transition = reserve_disconnect_mode(&state, true).unwrap().unwrap();
        assert!(!shutdown_complete(&state));
        assert_eq!(
            reserve_connect(&state).err().unwrap(),
            "application is shutting down"
        );
        drop(transition);
        assert!(shutdown_complete(&state));
        assert!(reserve_connect(&state).is_err());
    }

    #[test]
    fn shutdown_invalidates_an_existing_connect_and_waits_for_owner() {
        let state = AppState::default();
        let (generation, transition) = reserve_connect(&state).unwrap();
        assert!(reserve_disconnect_mode(&state, true).unwrap().is_none());
        assert!(!shutdown_complete(&state));
        {
            let lifecycle = state.1.lock().unwrap();
            assert!(lifecycle.generation > generation);
            assert!(lifecycle.cancellation.load(Ordering::SeqCst));
        }
        drop(transition);
        assert!(shutdown_complete(&state));
    }
}
