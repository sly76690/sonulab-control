# R02-F-06 — First CI repair

At 74fba05, the frontend discovery test failed (1028/1029 passing in coverage) and Rust coverage failed in the old note_link classification test (129 passed, 1 failed, 6 ignored in the application suite). The frontend now queues a second connection attempt behind the initial auto-USB attempt, only if the first fails and its generation has not been invalidated. The old Rust test now checks the new explicit policy, including preservation on rejection and missing path.

Static review also found that the native CloseRequested handler could race the frontend unsaved-edit prompt. The frontend now prevents close and calls the explicit coordinated shutdown command after approval; native implicit process exit is retained and destruction is best effort. This does not yet verify macOS Cmd-Q unsaved-edit behavior. No tests or thresholds removed. All changes remain subject to fresh CI, rustfmt and hardware verification.
