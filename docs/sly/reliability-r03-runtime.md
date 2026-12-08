# R03 — Runtime recovery integration (first candidate)

R03-C/E: reuse the selected transport and address, or existing discovery when no address is known. The candidate must match the full internal device ID before browse, and the full snapshot must contain the same ID. No full ID is exposed in IPC. A first-found mismatch is rejected, not silently switched; enumerating all USB/BLE/Wi-Fi candidates remains necessary for multi-device recovery.

R03-D: existing BLE admission guard is respected. No automatic clearing of the R02 quarantine without verified release. Quarantine recovery remains open; a failed teardown can still require manual intervention.

R03-F: backend owns a bounded recovery reservation across attempts and only publishes a verified fresh snapshot. Old ordinary commands cannot access broken sessions; cancellation invalidates ownership. No write replay, editing stays locked. R03-G: main polling invokes the backend recovery status and shows a cancel action. Tuner/live triggers, translated messages, dirty-state semantics and stale IPC writes need further validation. Main polling only; no claim of full recovery coverage. R03-H: existing pure-policy unit tests plus identity and hardware test plan; no physical tests run. Branch is stacked on older R02 and must be reconciled before merging. CI required.
