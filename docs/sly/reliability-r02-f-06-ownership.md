# R02-F-06 — BLE worker ownership correction

Clippy on Linux and Windows detected that closure capture of permit.clean did not keep the complete RAII permit in the worker. Move the entire permit into a worker-local binding, so the Drop guard remains alive through runtime teardown. This is a semantic ownership correction, not a lint suppression. CI and hardware verification remain required.
