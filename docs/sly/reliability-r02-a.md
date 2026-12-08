# R02-A — Session state and generation management

Base: `1e1df09b97180ec1d2e3cacb2c0a314c741fbbb8` (R01 merge).

## Decision and integration

The existing `Mutex<Option<Session>>` remains the device-I/O lock. A private
lifecycle mutex in `AppState` serializes generation/state changes with session
installation and removal. Both locks are acquired in lifecycle → session order;
command, tuner and MIDI paths continue to acquire only the session lock. No
lifecycle lock is held during transport opening or tuner cleanup.

The state is internal: `Disconnected`, `Connecting`, `Connected`. It describes
logical session ownership, not physical teardown completion or link health.
The existing `broken` flag continues to suppress cleanup writes after link errors.
No IPC arguments, snapshot fields, error types, editing defaults, validation or
write guards change. Superseded opens return `obsolete session result` through
the existing string error contract.

| Event | Allowed source | Result |
| --- | --- | --- |
| Begin open | Any | Next generation, Connecting, detach old session |
| Disconnect (including repeated calls) | Any | Next generation, Disconnected, detach session |
| Successful open | Connecting, matching generation only | Connected, install session |
| Failed open | Connecting, matching generation only | Disconnected, no session |
| Late/duplicate completion | Any other state or generation | Reject without changing current state/session |
| Direct transition to Connected | None | Reject |

A checked `u64` increment never wraps; exhaustion returns an error before any
state/session change. Each admitted attempt and disconnect consumes a generation,
including unsuccessful opens. A generation is scoped to one `AppState` lifetime.
The active generation identifies the installed session until the next lifecycle
event. It is not a wire request ID and is not exposed to the UI.

`connect_in` uses `connect_with`, the same publication path exercised by tests.
Admission allocates a generation before invoking the opener. Completion checks
both generation and phase under the lifecycle lock, then publishes under the
session lock. A disconnect or a newer admitted attempt therefore invalidates
both success and failure from an older attempt. Obsolete sessions are dropped
without tuner cleanup writes; transport Drop behavior remains unchanged.
The existing atomic connect guard still prevents concurrent public opens.

## Tests: invariants versus characterization

New `session::lifecycle_tests` cover valid transitions, invalid/duplicate/stale
completion, direct invalid transition, monotone generation, checked exhaustion,
failed-open recovery, repeated disconnect, late success after disconnect, and
late success/failure after replacement (including preservation of editing lock).
Race tests use channels after real lifecycle admission and before publication;
5-second receive timeouts are deadlock watchdogs, not ordering assertions.

All 17 R01 tests remain. Fixture constructors now initialize lifecycle metadata.
The R01 connect-guard characterization gates **before** `connect_in`, hence before
generation allocation: a subsequently admitted attempt is still allowed. Its
comments now state this boundary explicitly. The new tests exercise the corrected
post-admission invariant instead of pretending that R01's old seam tested it.
The R01 lock-wait and BLE teardown characterizations remain intentional limits.
The R01 same-path stale wire reply remains a protocol limitation within a single
session; generation checks cannot identify untagged replies on that transport.

## Boundaries

No lock split/rewrite, command scheduler, automatic reconnect, firmware change,
transport cancellation, queued-command invalidation or event delivery fencing.
An in-flight device request still holds the session lock and delays disconnect.
Disconnect invalidates an admitted open at its locked transition, not when its
async wrapper is queued. A connection queued before disconnect but admitted later
is a fresh attempt. Physical open/Drop may continue or block after invalidation.
Old cleanup versus newer transport ownership remains R02-B+ work. Progress events
and tuner events retain their existing mechanisms; no claim of UI-wide stale-event
suppression. Hardware validation remains outstanding.

## Local validation (macOS arm64)

- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings`: passed.
- `cargo test --workspace --locked`: 306 passed, 7 ignored, 0 failed.
- All 17 R01 tests and all 6 new lifecycle tests passed in that workspace run.
- No physical USB/BLE/Wi-Fi pedal test performed. Ignored hardware/external-file
  tests were not enabled. Cross-platform/frontend/security checks run in PR CI.

Local dependency cache, build outputs and logs were kept outside the source
snapshot, within the current project; none are included in the commit.
