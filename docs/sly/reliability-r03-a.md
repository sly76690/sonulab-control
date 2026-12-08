# R03-A — Link detection policy

This branch is stacked on the unmerged R02 consolidation SHA d3a9916e2fc81757a77330fc1fa3e36872273590. Do not merge R03 until R02 is green and merged. Reconcile later R02 corrections first.

The pure core detector distinguishes valid but slow observations, refused commands, link loss, uncertain protocol replies and cancellation. A lost or uncertain generation cannot be healed by a late response. It produces decisions but does not execute retries, change the existing session or alter hardware. Interrupted I/O is treated conservatively as cancellation; a future transport-specific cancellation token should distinguish spontaneous EINTR. Five unit tests added. Existing runtime integration, timing thresholds, typed IPC, identity pinning and resynchronisation remain to be implemented.

R03-B: bounded recovery state machine and generation fencing. R03-C/D/E: USB/BLE/network identity and transport release strategies. R03-F: read-only identity check and complete snapshot before publication. R03-G: status and user cancellation in UI. R03-H: simulated fault injection and actual hardware endurance. No automatic replay of uncertain writes; do not touch the live rig. No merge or release without CI.
