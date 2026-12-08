//! Bluetooth LE transport over the Nordic UART Service.
//!
//! Same frames as USB (see `frame.rs`): requests are written to the RX characteristic in small
//! chunks, replies arrive as notifications on the TX characteristic and are reassembled until
//! the terminating NUL. btleplug is async, so all BLE work runs on one background thread with
//! its own small runtime; [`BleTransport`] talks to it over channels and stays a plain blocking
//! [`Transport`] that is safe to call from anywhere (including inside another async runtime).

use crate::client::Transport;
use crate::diag;
use crate::error::{Error, Result};
use crate::frame::{encode, FrameReader};
use btleplug::api::{Central, Manager as _, Peripheral as _, ScanFilter, WriteType};
use btleplug::platform::{Manager, Peripheral};
use futures::{FutureExt, StreamExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use uuid::Uuid;

/// Nordic UART Service.
pub const NUS_SERVICE: Uuid = Uuid::from_u128(0x6E400001_B5A3_F393_E0A9_E50E24DCCA9E);
/// Write here (client to device).
pub const NUS_RX: Uuid = Uuid::from_u128(0x6E400002_B5A3_F393_E0A9_E50E24DCCA9E);
/// Notifications come from here (device to client).
pub const NUS_TX: Uuid = Uuid::from_u128(0x6E400003_B5A3_F393_E0A9_E50E24DCCA9E);

/// Bytes per GATT write. Far below the negotiated MTU (515 on the PRO) so it works on every
/// stack; requests are short, so this costs nothing noticeable.
const WRITE_CHUNK: usize = 120;
const SCAN_TIMEOUT: Duration = Duration::from_secs(30);
/// A reply may take long in total (the tree is ~96 KB) but must keep making progress.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(90);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Admission {
    busy: AtomicBool,
    quarantined: AtomicBool,
}

impl Admission {
    fn acquire(&self) -> Result<Permit<'_>> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(Error::disconnected(
                "bluetooth transport transition in progress",
            ));
        }
        let permit = Permit {
            admission: self,
            clean: false,
        };
        if self.quarantined.load(Ordering::SeqCst) {
            // Do not clear quarantine while rejecting a new connection.
            return Err(Error::disconnected(
                "bluetooth release unconfirmed; reset Bluetooth or restart the app",
            ));
        }
        Ok(permit)
    }
}

struct Permit<'a> {
    admission: &'a Admission,
    clean: bool,
}

impl Permit<'_> {
    fn set_clean(&mut self, clean: bool) {
        self.clean = clean;
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if !self.clean {
            self.admission.quarantined.store(true, Ordering::SeqCst);
        }
        self.admission.busy.store(false, Ordering::SeqCst);
    }
}

static BLE_ADMISSION: Admission = Admission {
    busy: AtomicBool::new(false),
    quarantined: AtomicBool::new(false),
};

/// Bound individual async stack calls; never detach a live BLE worker to
/// pretend that ownership has been released.
async fn bounded<T>(future: impl std::future::Future<Output = T>) -> Result<T> {
    bounded_for(CONTROL_TIMEOUT, future).await
}

async fn bounded_for<T>(
    timeout: Duration,
    future: impl std::future::Future<Output = T>,
) -> Result<T> {
    tokio::time::timeout(timeout, future)
        .await
        .map_err(|_| Error::Timeout)
}

/// A successful disconnect call alone is not evidence that the OS reports a released link.
async fn disconnect_peripheral(peripheral: &Peripheral) -> bool {
    match bounded(peripheral.disconnect()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => diag::log("ble", format!("disconnect failed: {e}")),
        Err(e) => diag::log("ble", format!("disconnect deadline: {e}")),
    }
    let released = bounded_for(RELEASE_TIMEOUT, async {
        loop {
            if matches!(peripheral.is_connected().await, Ok(false)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .is_ok();
    if !released {
        diag::log("ble", "release unconfirmed; further BLE opens quarantined");
        BLE_ADMISSION.quarantined.store(true, Ordering::SeqCst);
    }
    released
}

/// Does an advertised name look like a StompStation?
pub fn is_stomp_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("stompstation") || n.contains("sonulab")
}

/// Split `data` into pieces of at most `size` bytes.
pub fn chunks(data: &[u8], size: usize) -> impl Iterator<Item = &[u8]> {
    data.chunks(size.max(1))
}

fn ble_err<E: std::fmt::Display>(e: E) -> Error {
    Error::Protocol(format!("bluetooth: {e}"))
}

struct Job {
    frame: Vec<u8>,
    cleanup: bool,
    reply: mpsc::Sender<Result<String>>,
}

pub struct BleTransport {
    jobs: Option<mpsc::Sender<Job>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

// coverage: everything below that touches btleplug (connect_first, worker, exchange, open,
// connect_peripheral, request, Drop) needs a real Bluetooth adapter and a powered StompStation;
// it is excluded from the coverage run (see scripts/coverage-rust.sh), only the pure helpers
// above are unit tested.
impl BleTransport {
    /// Scan for the first StompStation (up to ~30 s), connect, and subscribe to replies.
    pub fn connect_first() -> Result<Self> {
        Self::connect_cancellable(Arc::new(AtomicBool::new(false)))
    }

    pub fn connect_cancellable(cancel: Arc<AtomicBool>) -> Result<Self> {
        let mut permit = BLE_ADMISSION.acquire()?;
        // A failed thread spawn has not touched the adapter.
        permit.set_clean(true);
        let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String>>();
        let worker = std::thread::Builder::new()
            .name("stomp-ble".into())
            .spawn(move || {
                // Move the entire RAII permit, not just its clean field, into the worker.
                let mut permit = permit;
                // A panic after touching the adapter leaves release uncertain.
                permit.set_clean(false);
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        permit.set_clean(true);
                        let _ = ready_tx.send(Err(ble_err(e)));
                        return;
                    }
                };
                rt.block_on(worker(jobs_rx, ready_tx, cancel));
                drop(rt);
                // Failed disconnects have already latched quarantine.
                permit.set_clean(!BLE_ADMISSION.quarantined.load(Ordering::SeqCst));
            })
            .map_err(Error::Io)?;
        // The advertised name is only needed to decide what to connect to; wait for "ready".
        match ready_rx.recv() {
            Ok(Ok(_)) => {}
            outcome => {
                drop(jobs_tx);
                let _ = worker.join();
                return Err(match outcome {
                    Ok(Err(e)) => e,
                    _ => Error::disconnected("bluetooth thread stopped"),
                });
            }
        }
        Ok(Self {
            jobs: Some(jobs_tx),
            worker: Some(worker),
        })
    }
}

impl Drop for BleTransport {
    fn drop(&mut self) {
        // Closing the channel ends the worker, which disconnects the peripheral. Wait for that:
        // the pedal takes one connection at a time and would stay busy if we exited mid-teardown.
        self.jobs.take();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl Transport for BleTransport {
    fn request(&mut self, lines: &[String]) -> Result<String> {
        self.submit(encode(lines), false)
    }

    fn cleanup_tuner_off(&mut self) -> Result<String> {
        let line = format!(
            "write {}:{}",
            crate::policy::TUNER_ON,
            serde_json::json!({"value": "OFF"})
        );
        self.submit(encode(&[line]), true)
    }
}

impl BleTransport {
    fn submit(&mut self, frame: Vec<u8>, cleanup: bool) -> Result<String> {
        let (tx, rx) = mpsc::channel();
        self.jobs
            .as_ref()
            .ok_or_else(|| Error::disconnected("bluetooth closed"))?
            .send(Job {
                frame,
                cleanup,
                reply: tx,
            })
            .map_err(|_| Error::disconnected("bluetooth connection lost"))?;
        let timeout = if cleanup {
            Duration::from_secs(3)
        } else {
            TOTAL_TIMEOUT + Duration::from_secs(5)
        };
        rx.recv_timeout(timeout).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => Error::Timeout,
            mpsc::RecvTimeoutError::Disconnected => Error::disconnected("bluetooth worker stopped"),
        })?
    }
}

async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn worker(
    jobs: mpsc::Receiver<Job>,
    ready: mpsc::Sender<Result<String>>,
    cancel: Arc<AtomicBool>,
) {
    let (peripheral, name) = match open().await {
        Ok(p) => p,
        Err(e) => {
            diag::log("ble", format!("open failed: {e}"));
            let _ = ready.send(Err(e));
            return;
        }
    };
    let mut notifications = match bounded(peripheral.notifications()).await {
        Ok(Ok(s)) => s,
        result => {
            let error = match result {
                Ok(Err(e)) => ble_err(e),
                Err(e) => e,
                Ok(Ok(_)) => unreachable!(),
            };
            let _ = disconnect_peripheral(&peripheral).await;
            let _ = ready.send(Err(error));
            return;
        }
    };
    let chars = peripheral.characteristics();
    diag::log(
        "ble",
        format!(
            "{} characteristics; uart rx {}, tx {}",
            chars.len(),
            chars.iter().any(|c| c.uuid == NUS_RX),
            chars.iter().any(|c| c.uuid == NUS_TX)
        ),
    );
    let (Some(rx_char), Some(tx_char)) = (
        chars.iter().find(|c| c.uuid == NUS_RX).cloned(),
        chars.iter().find(|c| c.uuid == NUS_TX).cloned(),
    ) else {
        let _ = disconnect_peripheral(&peripheral).await;
        let _ = ready.send(Err(Error::Protocol(
            "device has no Nordic UART characteristics".into(),
        )));
        return;
    };
    if let Err(e) = bounded(peripheral.subscribe(&tx_char))
        .await
        .and_then(|r| r.map_err(ble_err))
    {
        let _ = disconnect_peripheral(&peripheral).await;
        let _ = ready.send(Err(e));
        return;
    }
    diag::log("ble", "subscribed to notifications; ready");
    if cancel.load(Ordering::SeqCst) {
        let _ = disconnect_peripheral(&peripheral).await;
        let _ = ready.send(Err(Error::cancelled()));
        return;
    }
    if ready.send(Ok(name)).is_err() {
        let _ = disconnect_peripheral(&peripheral).await;
        return;
    }

    // `recv` blocks this thread, which is fine: it has no other work.
    while let Ok(job) = jobs.recv() {
        // Forget anything left over from an earlier, timed-out request.
        for _ in 0..1024 {
            if notifications.next().now_or_never().flatten().is_none() {
                break;
            }
        }
        let mut reader = FrameReader::new();
        let result = if job.cleanup {
            tokio::time::timeout(
                Duration::from_secs(2),
                exchange(
                    &peripheral,
                    &rx_char,
                    &mut notifications,
                    &mut reader,
                    &job.frame,
                ),
            )
            .await
            .unwrap_or(Err(Error::Timeout))
        } else {
            let request = tokio::time::timeout(
                TOTAL_TIMEOUT,
                exchange(
                    &peripheral,
                    &rx_char,
                    &mut notifications,
                    &mut reader,
                    &job.frame,
                ),
            );
            let stop = cancelled(&cancel);
            futures::pin_mut!(request, stop);
            match futures::future::select(stop, request).await {
                futures::future::Either::Left(_) => Err(Error::cancelled()),
                futures::future::Either::Right((reply, _)) => reply.unwrap_or(Err(Error::Timeout)),
            }
        };
        let failed = result.is_err();
        let _ = job.reply.send(result);
        // An untagged delayed reply cannot safely be associated with the next
        // request. Retire this link after a failed exchange; never replay writes.
        if failed || job.cleanup {
            break;
        }
    }
    diag::log("ble", "closing; disconnecting");
    let _ = disconnect_peripheral(&peripheral).await;
}

async fn exchange(
    peripheral: &Peripheral,
    rx_char: &btleplug::api::Characteristic,
    notifications: &mut (impl futures::Stream<Item = btleplug::api::ValueNotification> + Unpin),
    reader: &mut FrameReader,
    frame: &[u8],
) -> Result<String> {
    for piece in chunks(frame, WRITE_CHUNK) {
        peripheral
            .write(rx_char, piece, WriteType::WithoutResponse)
            .await
            .map_err(ble_err)?;
    }
    let started = tokio::time::Instant::now();
    loop {
        let left = TOTAL_TIMEOUT.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(Error::Timeout);
        }
        match tokio::time::timeout(IDLE_TIMEOUT.min(left), notifications.next()).await {
            Err(_) => {
                diag::log("ble", "no notification before the idle timeout");
                return Err(Error::Timeout);
            }
            Ok(None) => return Err(Error::disconnected("bluetooth connection lost")),
            Ok(Some(n)) if n.uuid == NUS_TX => {
                diag::log_with("ble", || format!("notification {} bytes", n.value.len()));
                if let Some(frame) = reader.push(&n.value)?.into_iter().next() {
                    return Ok(frame);
                }
                crate::progress::bytes(reader.pending());
            }
            Ok(Some(_)) => {}
        }
    }
}

/// Find and connect to the first StompStation, with services discovered.
async fn open() -> Result<(Peripheral, String)> {
    let manager = bounded(Manager::new()).await?.map_err(ble_err)?;
    let adapter = bounded(manager.adapters())
        .await?
        .map_err(ble_err)?
        .into_iter()
        .next()
        .ok_or_else(|| Error::Protocol("no Bluetooth adapter".into()))?;
    if let Err(e) = bounded(adapter.start_scan(ScanFilter::default()))
        .await
        .and_then(|r| r.map_err(ble_err))
    {
        let _ = bounded(adapter.stop_scan()).await;
        return Err(e);
    }
    diag::log("ble", "scanning for a StompStation (up to 30 s)");
    crate::progress::stage("Looking for the pedal over Bluetooth");
    let found = tokio::time::timeout(SCAN_TIMEOUT, async {
        loop {
            for p in adapter.peripherals().await.map_err(ble_err)? {
                if let Ok(Some(props)) = p.properties().await {
                    let by_name = props.local_name.as_deref().is_some_and(is_stomp_name);
                    if by_name || props.services.contains(&NUS_SERVICE) {
                        let name = props.local_name.unwrap_or_else(|| "StompStation".into());
                        return Ok((p, name));
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or(Err(Error::NoDevice));
    bounded(adapter.stop_scan()).await?.map_err(ble_err)?;
    let (p, name) = found?;
    diag::log("ble", format!("found {name}; connecting"));
    crate::progress::stage(format!("Found {name}, connecting"));
    connect_peripheral(p, name).await
}

/// Names of the StompStations advertising within `wait`; nothing is connected. Needs a Bluetooth
/// adapter (an error otherwise). Runs on its own thread with its own runtime, like [`BleTransport`].
pub fn scan(wait: Duration) -> Result<Vec<String>> {
    std::thread::Builder::new()
        .name("stomp-ble-scan".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(ble_err)?;
            rt.block_on(scan_names(wait))
        })
        .map_err(Error::Io)?
        .join()
        .map_err(|_| Error::Protocol("bluetooth scan stopped".into()))?
}

async fn scan_names(wait: Duration) -> Result<Vec<String>> {
    let manager = Manager::new().await.map_err(ble_err)?;
    let adapter = manager
        .adapters()
        .await
        .map_err(ble_err)?
        .into_iter()
        .next()
        .ok_or_else(|| Error::Protocol("no Bluetooth adapter".into()))?;
    adapter
        .start_scan(ScanFilter::default())
        .await
        .map_err(ble_err)?;
    tokio::time::sleep(wait).await;
    diag::log("ble", format!("scan listened {} ms", wait.as_millis()));
    let mut names: Vec<String> = Vec::new();
    for p in adapter.peripherals().await.map_err(ble_err)? {
        if let Ok(Some(props)) = p.properties().await {
            let by_name = props.local_name.as_deref().is_some_and(is_stomp_name);
            if by_name || props.services.contains(&NUS_SERVICE) {
                let name = props.local_name.unwrap_or_else(|| "StompStation".into());
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    let _ = adapter.stop_scan().await;
    Ok(names)
}

async fn connect_peripheral(p: Peripheral, name: String) -> Result<(Peripheral, String)> {
    if let Err(e) = bounded(p.connect()).await.and_then(|r| r.map_err(ble_err)) {
        let _ = disconnect_peripheral(&p).await;
        return Err(e);
    }
    diag::log("ble", "connected; discovering services");
    crate::progress::stage("Connected, setting up the link");
    if let Err(e) = bounded(p.discover_services())
        .await
        .and_then(|r| r.map_err(ble_err))
    {
        let _ = disconnect_peripheral(&p).await;
        return Err(e);
    }
    diag::log("ble", "services discovered");
    Ok((p, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_the_pedal_by_name() {
        assert!(is_stomp_name("StompStation PRO"));
        assert!(is_stomp_name("SONULAB StompStation"));
        assert!(!is_stomp_name("P124 SkyQ LC103"));
        assert!(!is_stomp_name(""));
    }

    #[test]
    fn errors_are_labelled_as_bluetooth() {
        assert_eq!(
            ble_err("no adapter").to_string(),
            "protocol error: bluetooth: no adapter"
        );
    }

    #[test]
    fn splits_writes_without_losing_bytes() {
        let data: Vec<u8> = (0..=255).collect();
        let parts: Vec<&[u8]> = chunks(&data, WRITE_CHUNK).collect();
        assert!(parts.iter().all(|p| p.len() <= WRITE_CHUNK));
        assert_eq!(parts.concat(), data);
        assert_eq!(chunks(&[], 20).count(), 0);
        assert_eq!(chunks(&[1, 2, 3], 0).count(), 3); // size 0 is treated as 1
    }

    #[test]
    fn sly_r01_drop_closes_job_channel_and_joins_fake_worker() {
        let (tx, rx) = mpsc::channel::<Job>();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
            done_tx.send(()).unwrap();
        });
        let transport = BleTransport {
            jobs: Some(tx),
            worker: Some(worker),
        };
        drop(transport);
        done_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn sly_r01_drop_waits_for_worker_teardown() {
        let (tx, rx) = mpsc::channel::<Job>();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
            entered_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });
        let transport = BleTransport {
            jobs: Some(tx),
            worker: Some(worker),
        };
        let (done_tx, done_rx) = mpsc::channel();
        let closer = std::thread::spawn(move || {
            drop(transport);
            done_tx.send(()).unwrap();
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let early = done_rx.recv_timeout(Duration::from_millis(50));
        release_tx.send(()).unwrap();
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        closer.join().unwrap();
    }

    #[test]
    fn bounded_stack_call_returns_timeout_for_pending_future() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = rt.block_on(bounded_for(
            Duration::from_millis(10),
            std::future::pending::<()>(),
        ));
        assert!(matches!(result, Err(Error::Timeout)));
    }

    #[test]
    fn bounded_stack_call_preserves_completed_value() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert_eq!(
            rt.block_on(bounded_for(Duration::from_secs(1), async { 42 }))
                .unwrap(),
            42
        );
    }

    #[test]
    fn cancellation_future_finishes_when_flag_is_set() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cancel = AtomicBool::new(true);
        assert!(rt
            .block_on(bounded_for(Duration::from_secs(1), cancelled(&cancel)))
            .is_ok());
    }

    #[test]
    fn release_admission_excludes_overlapping_workers() {
        let admission = Admission::default();
        let mut first = admission.acquire().unwrap();
        assert!(admission.acquire().is_err());
        first.set_clean(true);
        drop(first);
        let mut next = admission.acquire().unwrap();
        next.set_clean(true);
    }

    #[test]
    fn uncertain_release_quarantines_future_connections() {
        let admission = Admission::default();
        let permit = admission.acquire().unwrap();
        drop(permit);
        assert!(admission.quarantined.load(Ordering::SeqCst));
        assert!(admission.acquire().is_err());
        assert!(admission.acquire().is_err());
    }
}
