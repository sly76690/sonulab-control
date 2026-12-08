# R02-C2 — Centralize background session access

Base: 02176f187cf8522ce5bcab4cf46e58c92c434ba0. Tuner sampling, MIDI bridge batches, rule validation, and window tuner-off cleanup use the common with_state admission path. The tuner checks its own generation again after acquiring the session slot and before reporting a sample/error. MIDI callback delivery occurs after the I/O mutex is released; checked writes, batch coalescing, editing lock and broken-link policy remain intact. No changes to MIDI intake queue or IPC contract.

Two deterministic tests cover tuner refusal during a reserved disconnect and unlocked MIDI callback delivery. Existing poison-lock tuner error wording is retained. The window-close cleanup is still synchronous and may block; bounded shutdown remains R02-E. Queued MIDI/IPC commands are not yet bound to session generations, and post-admission event races remain possible (R02-D). Device I/O remains serialized; this is not a scheduler or automatic recovery.

Validation deferred by user request: no local compile, rustfmt, Clippy, tests or physical device verification claimed. Changes stacked on unvalidated R02-B/C1; do not merge until validated.
