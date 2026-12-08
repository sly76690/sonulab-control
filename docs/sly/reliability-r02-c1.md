# R02-C1 — Separate lifecycle admission from I/O lock waits

Base: 631f9b718520e4751e710f756e7734de3bddf7fa (R02-B, CI not yet validated). Stacked work, not merged into development.

A transition reserves its lifecycle generation and physical ownership under the lifecycle mutex before waiting on the old session's I/O mutex. It does not hold the lifecycle lock while waiting for an active request. A subsequent disconnect can invalidate a pending replacement even if the old device request still holds the I/O mutex. Publication acquires the session slot before lifecycle. Ordinary with_state commands check logical admission after acquiring the session slot, then release lifecycle before device I/O.

The session mutex still serializes I/O; this is a first lock-separation step, not a fully nonblocking connection manager. Commands already admitted may run to completion. Tuner and MIDI direct session-lock consumers and window cleanup are not migrated yet; command generation fencing, cancellation, bounded teardown, frontend events and hardware validation remain outstanding. A disconnect owning teardown may still wait for active I/O. No new transport can be opened while the local transition reservation exists.

Tests: two additional deterministic tests cover lifecycle reservation while the slot is locked and command refusal after logical disconnect. R01 gated session fixture now initializes lifecycle metadata. Existing R01 lock-wait characterization is retained. CI and rustfmt/clippy execution are deferred; no tests claimed passing for this commit.
