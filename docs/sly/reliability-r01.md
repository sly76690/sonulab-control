# SLY-R01 — Fault injection (phase 1)

Baseline: upstream v0.9.1, a1d280d43681b39919cc35fd3dd7fd117de21443.

Test-only transport around the existing SimDevice. No production code, firmware, network or new dependencies. Faults are scripted per request; timeouts are injected immediately, not measured.

Run: `cargo test -p stomp-core --test sly_fault_injection`.

Coverage: timeout, broken pipe, truncated JSON, wrong path, lost write acknowledgement, explicit read after timeout, same-path stale response characterization, 100 simulated client replacements.

The stale-response test records a known limitation, not a desired invariant; replace it with a rejection assertion when R02/R03 adds session recovery. A lost acknowledgement must never cause automatic replay. A successful simulator replacement does not establish real USB/BLE reconnect reliability.

Deferred: wire fragmentation and delayed replies using pseudo-terminal/TCP peers, bounded BLE teardown, cancellation, disconnect during preset switch, session generation races, actual reconnect and endurance tests. R02 must add lifecycle-level tests; R01 phase 1 alone does not validate these behaviours.
