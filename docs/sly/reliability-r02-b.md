# R02-B — Connection transitions

Base: f983c03fac46710d89c8814044bf4a18612af901 (R02-A merge).

Introduce Disconnecting and a physical transition reservation held across local teardown/open/publication. A competing connect is refused rather than queued. Disconnect during an open invalidates its generation but retains the reservation until the opener and any obsolete transport have returned/dropped. Disconnect during replacement cleanup prevents open if observed before the next open call. Repeated disconnect during a transition is idempotent. Scope: session-managed transports only; OS Bluetooth teardown and advertising cannot be inferred from local Drop, and driver calls remain potentially unbounded. Existing connect guard, write policy and API preserved. No reconnect, command scheduler or lock split.

R02-A race tests now require replacement only after obsolete open has drained, and a gated transport destructor tests real session teardown ordering. R01 remains unchanged. The reservation is RAII-managed, released atomically on successful publication; error/obsolete paths release after local result drop. A disconnect during a physical transition acknowledges logical invalidation, not completed physical teardown.

Validation pending CI. Hardware validation and bounded transport cancellation are deferred. The global I/O lock still delays disconnect during an active command. UI events and queued commands are not fenced by this phase.
