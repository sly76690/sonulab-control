# SLY-R01 — Fault injection (phase 1)

Baseline: upstream v0.9.1, a1d280d43681b39919cc35fd3dd7fd117de21443.

Test-only transport around the existing SimDevice. No production code, firmware, network or new dependencies. Faults are scripted per request; timeouts are injected immediately, not measured.

Run: `cargo test -p stomp-core --test sly_fault_injection`.

Coverage: timeout, broken pipe, truncated JSON, wrong path, lost write acknowledgement, explicit read after timeout, same-path stale response characterization, 100 simulated client replacements.

The stale-response test records a known limitation, not a desired invariant; replace it with a rejection assertion when R02/R03 adds session recovery. A lost acknowledgement must never cause automatic replay. A successful simulator replacement does not establish real USB/BLE reconnect reliability.

Deferred: wire fragmentation and delayed replies using pseudo-terminal/TCP peers, bounded BLE teardown, cancellation, disconnect during preset switch, session generation races, actual reconnect and endurance tests. R02 must add lifecycle-level tests; R01 phase 1 alone does not validate these behaviours.

## Phase 2

Five TCP loopback tests exercise production TcpTransport: delayed chunks, real idle timeout, missing NUL, preset acknowledgement followed by lost refresh, socket release and fresh connection. Two Tauri tests characterize the real session lock and a gated outstanding connection. Two BLE unit tests exercise the production Drop with fake workers (not btleplug or radio teardown). All characterization assertions document current behavior and must be inverted/replaced when R02 fixes it.

Commands:
- cargo test -p stomp-core --test sly_wire_faults
- cargo test -p stomp-core --features ble sly_r01
- cargo test -p stompstation-control --lib sly_r01

Not covered: 90 s total deadline, real BLE OS calls, USB unplug, cancellation of actual connect-in-progress, hardware soak. No claim of passing until CI or local execution.
