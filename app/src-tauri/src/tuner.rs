//! The tuner: one sample per tick from a background thread, sent to the screen as events.

use super::*;

/// One tick of the tuner: a single batched `read root\settings\tuner` (frequency, level, reference,
/// power), with the note and cents worked out here so the UI only has to draw them.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct TunerSample {
    pub(crate) freq: f64,
    pub(crate) level: f64,
    pub(crate) on: bool,
    pub(crate) note: Option<String>,
    pub(crate) midi: Option<i32>,
    pub(crate) octave: Option<i32>,
    pub(crate) cents: Option<f64>,
}

pub(crate) fn tuner_sample_in(session: Option<&mut Session>) -> Result<TunerSample, String> {
    let s = session.ok_or("not connected")?;
    if let Err(e) = s
        .client
        .refresh_changes(&mut s.tree, "root\\settings\\tuner")
    {
        s.broken = true;
        return Err(err(e));
    }
    let num = |p: &str| s.tree.get(p).and_then(|n| n.value.as_f64()).unwrap_or(0.0);
    let freq = num("root\\settings\\tuner\\tuner\\_freq");
    let level = num(TUNER_LEVEL);
    let ref_hz = s
        .tree
        .get(TUNER_REF)
        .and_then(|n| n.value.as_str().and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(440.0);
    let on = s
        .tree
        .get(TUNER_ON)
        .and_then(|n| n.value.as_str().map(|v| v == "ON"))
        == Some(true);
    let r = note_from_freq(freq, ref_hz);
    Ok(TunerSample {
        freq,
        level,
        on,
        note: r.as_ref().map(|r| r.name.to_string()),
        midi: r.as_ref().map(|r| r.midi),
        octave: r.as_ref().map(|r| r.octave),
        cents: r.as_ref().map(|r| r.cents),
    })
}

/// Generation counter: starting or stopping the tuner poll bumps it and the old thread exits.
#[derive(Default)]
pub(crate) struct TunerPoll(pub(crate) AtomicU64, pub(crate) AtomicBool);

/// Poll rate while the tuner view is open (~30 Hz, one request per tick).
pub(crate) const TUNER_TICK: Duration = Duration::from_millis(33);

/// Start the tuner poll on a background thread; samples arrive as `tuner` events.
#[tauri::command]
pub async fn start_tuner<R: Runtime>(
    app: AppHandle<R>,
    poll: State<'_, TunerPoll>,
) -> Result<(), String> {
    let gen = poll.0.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        tuner_poll_loop(
            &app.state::<AppState>(),
            &app.state::<TunerPoll>(),
            gen,
            |ev| {
                let _ = match ev {
                    TunerEvent::Sample(s) => app.emit("tuner", s),
                    TunerEvent::Error(e) => app.emit("tuner-error", e),
                };
            },
        )
    });
    Ok(())
}

/// What the tuner poll reports to the UI.
pub(crate) enum TunerEvent {
    Sample(TunerSample),
    Error(String),
}

/// The tuner poll: one sample per tick until the generation changes or a read fails.
pub(crate) fn tuner_poll_loop(
    state: &AppState,
    poll: &TunerPoll,
    gen: u64,
    mut emit: impl FnMut(TunerEvent),
) {
    let generation = match session_generation(state) {
        Ok(generation) => generation,
        Err(e) => {
            emit(TunerEvent::Error(e));
            return;
        }
    };
    let mut next = Instant::now();
    let mut last: Option<TunerSample> = None;
    loop {
        if poll.0.load(Ordering::SeqCst) != gen {
            return;
        }
        let sample = with_generation(state, generation, |session| {
            // A poll stopped while waiting for device I/O must not read a new session.
            if poll.0.load(Ordering::SeqCst) != gen {
                return Ok(None);
            }
            tuner_sample_in(session).map(Some)
        });
        if poll.0.load(Ordering::SeqCst) != gen {
            return;
        }
        if session_generation(state).ok() != Some(generation) {
            return;
        }
        let sample = match sample {
            Ok(Some(sample)) => Ok(sample),
            Ok(None) => return,
            Err(e) => Err(e),
        };
        match sample {
            Ok(s) => {
                // An unchanged reading (silence, steady note) is not worth an IPC event.
                if last.as_ref() != Some(&s) {
                    emit(TunerEvent::Sample(s.clone()));
                    last = Some(s);
                }
            }
            Err(e) => {
                emit(TunerEvent::Error(e));
                return;
            }
        }
        next += TUNER_TICK;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now; // the device is slower than the tick: run flat out, no backlog
        }
    }
}

#[tauri::command]
pub async fn stop_tuner(poll: State<'_, TunerPoll>) -> Result<(), String> {
    poll.0.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// Never leave the pedal in tuner mode: write OFF if the tree says it is on. Best effort (the
/// connection may already be gone), and the only write this does is the tuner power.
pub(crate) fn tuner_off_in(session: Option<&mut Session>) {
    if let Some(s) = session.filter(|s| !s.broken) {
        let on = s
            .tree
            .get(TUNER_ON)
            .and_then(|n| n.value.as_str().map(|v| v == "ON"));
        if on == Some(true) {
            let _ = s
                .client
                .write_checked(&mut s.tree, TUNER_ON, &Value::String("OFF".into()));
        }
    }
}
