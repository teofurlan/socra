# server-rs

Hand-written Rust port of the Socra server units from wave 1 on. `rust-anything bridge` keeps every
export of these units in Python (Protocols, async methods, dataclasses), so there is no recording to
diff against. Each module is pinned by Rust tests translated from the unit's pytest suite
(`rust/DECISIONS.md`, ADR-009).

| Module | Original | Tests translated from |
| --- | --- | --- |
| `ports` | `server/src/socra_server/ports.py` | (interfaces only) |
| `walkthrough` | `server/src/socra_server/walkthrough.py` | `server/tests/test_walkthrough_runner.py` |
| `domain::agent` | `server/src/socra_server/domain/agent.py` (dataclasses) | |
| `domain::modes` | `server/src/socra_server/domain/modes.py` (`Mode` only) | |
| `domain::walkthrough` | `server/src/socra_server/domain/walkthrough.py` (`Command`, `StepCursor`) | |

Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
