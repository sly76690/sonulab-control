# R02-D — Command generation fencing

Base: 78566663107a6aada2b2da39c135416cc1a7ae13. Session tickets are captured before IPC work enters spawn_blocking and before each ordinary synchronous with_state call waits on the device lock. Under the slot lock, a ticket for a superseded generation is rejected before the callback executes. A disconnected ticket always sees None, even if a session has since opened. Already admitted exchanges retain existing completion semantics and can finish on the old transport; they cannot migrate to a new one.

MIDI intake binds to shared lifecycle metadata at bridge start and tags queued CCs at receipt. Flush filters stale tags and validates its own ticket before writing. Current-generation coalescing and checked write policy retained. Synthetic/hardware test fixtures bind the same metadata source. Tuner poll captures a session ticket for its loop and retains independent poll-generation checks; it suppresses results when the observed session generation has changed. A stopped worker checks its worker generation after the batching delay.

Four deterministic tests: stale IPC/synchronous ticket, disconnected ticket, stale MIDI after replacement, disconnected MIDI followed by connect. Existing MIDI fixtures adapted. No firmware or IPC schema change.

Limits: commands already admitted may finish on the old session; event delivery and frontend commands not yet received by backend are not atomically generation-fenced. No retry, cancellation, bounded transport calls, or scheduler. Generation source is scoped to the lifetime of AppState. Tests, compilation, format, Clippy and hardware validation deferred, not claimed successful. Stack must remain unmerged until validated.
