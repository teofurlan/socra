# Port decisions

Architecture decision records for the Rust port of the Socra server. Numbered in order and never
renumbered; a changed decision gets a new ADR that supersedes the old one.

## ADR-001: Port the whole server to one Rust binary, starting with the domain

Status: accepted (2026-12-20)

Context: The Socra server (`server/src/socra_server`) is about 8,800 lines of Python in 10 units
(`rust-anything analyze --whole-app`). The user asked to move the project to Rust with
rust-anything. The alternative was to port only `domain/` behind PyO3 bindings and keep the rest in
Python.

Decision: Port the whole server to one standalone Rust binary, wave by wave in the order
`analyze` gives, starting with `domain/` (wave 0). The Python server stays runnable and answers
whatever is not ported yet until `app lift`.

Consequences: A long, multi-session port. Every external dependency needs a Rust replacement
(see `research/`). The Python original stays in the repository as reference until the user
decides the cutover.

## ADR-002: The web page stays TypeScript; voice tooling is out of scope

Status: accepted (2026-12-20)

Context: `web/` is a React app that runs in the browser and talks to the server over WebSocket and
HTTP. `voice/` holds dictation and voice-comparison tooling outside the server package.

Decision: `web/` is not ported. `voice/` is not ported, except for any part the server imports at
run time (the audio research decides that).

Consequences: The Rust server must keep the WebSocket and HTTP contract the page uses today,
message for message.

## ADR-003: Units are bridged as scaffolds

Status: accepted (2026-12-20)

Context: In a whole-app port the bindings between Python and each Rust unit exist only so the app
keeps running during the port.

Decision: Every unit is bridged with `--end-state scaffold`; `app lift` deletes the bindings.

Consequences: No caller depends on the PyO3 bindings after the lift.

## ADR-004: Our own tests cover what rust-anything cannot record

Status: accepted (2026-12-20)

Context: `app record` and `app replay` cover CLI runs and HTTP request/response only. WebSocket
routes are ignored by design (`src/obligations/evidence/routes.rs` in rust-anything 6.3.0), and
the MCP stdio transport and audio input/output are not recorded.

Decision: Unit behavior is proven by `record`, `diff` and `gate`. The WebSocket protocol, the MCP
tools and the audio paths are proven by the existing pytest suite (run against the Rust code
through the bindings while they exist) plus Rust integration tests written for the port.

Consequences: Those Rust integration tests are part of each unit that touches a transport, and the
lift cannot rely on `app replay` alone.

## ADR-005: Record with the server's own Python

Status: accepted (2026-12-20)

Context: `record` runs the original with `python3` from PATH unless `RUST_ANYTHING_PYTHON` names
another interpreter. The first recordings used Python 3.13.14 from PATH, while the server runs on
its `server/.venv` (CPython 3.14.6), and some error texts differ between the two (for example
`too many values to unpack (expected 2, got 3)` in 3.14).

Decision: Every unit is recorded with
`RUST_ANYTHING_PYTHON=<repo>/server/.venv/Scripts/python.exe`, the interpreter the server uses.

Consequences: Ports match the behavior users get today. Changing the server's Python version means
recording every unit again.

## ADR-006: Two speakable_text write-back cases are known failures

Status: accepted (2026-12-20, by the user)

Context: `speakable_text` changes the `SpokenPaths` instance it receives. The Rust port computes
that change correctly (296/296 when a writer's copy wrote it back by hand), but the generated
Python wrapper's `_copy_back` writes changed arguments back only into lists, dicts, sets and
bytearrays, not into class instances. Two recorded cases check the instance after the call and
fail on the bindings alone.

Decision: List those two cases in `domain-rs/known-failures.txt` and pass
`--accept-known-failures 2` to `gate`, instead of patching rust-anything or keeping the function
in Python.

Consequences: The domain gate is a weaker pass, and every report quotes it. The bindings are
deleted at the lift (ADR-003), where the Rust caller passes the paths by `&mut` and the gap closes.

## ADR-007: Record, diff and gate with SOCRA_LANGUAGE=es

Status: accepted (2026-12-20)

Context: The domain reads `SOCRA_LANGUAGE` once at import and picks the language's phrases,
polite words and abbreviations from it (default `en`). The machine that recorded `domain-rs` has
`SOCRA_LANGUAGE=es` set, so every recorded case ran in Spanish. Without the variable, the port
runs in English and 231 of 4804 cases differ (4571 match). With it, 4802/4804 match.

Decision: `record`, `diff` and `gate` run with `SOCRA_LANGUAGE=es`, next to
`RUST_ANYTHING_PYTHON` (ADR-005). The crate's own Rust tests do not depend on the variable: a test
of language-specific behavior asserts the result for whichever language is active.

Consequences: The recordings pin the Spanish behavior only. English-specific paths are covered by
the Rust tests and the Python suite, not by recorded cases; a second recording in English is open.

## ADR-008: A unit's bridge ports only what a recording can verify

Status: accepted (2026-12-20)

Context: `bridge` ported 19 functions and the `SentenceSplitter` class of `domain/`. It kept 14
public functions and about 45 classes in Python, because a recording cannot hold them: dataclasses,
class-instance arguments or returns, and callable parameters. `rust/domain-rs/README.md` lists each
kept item with its reason. Of those, only `render_seed` and `validate_targets` were kept by hand
(`--keep`); `bridge` kept the rest on its own.

Decision: A wave counts as done when its recordable surface passes `gate`. The kept items stay in
Python until the lift of the unit that calls them. They are then written in Rust by hand and pinned
by Rust tests and the Python suite, not by recorded cases.

Consequences: About a third of the domain's public functions, and all of its dataclasses, still run
in Python after wave 0. `MAP.md` reports both numbers for each unit.

## ADR-009: From wave 1 on, units are written by hand in one crate

Status: accepted (2026-12-21)

Context: `rust-anything bridge` refuses every export of `ports.py` and `walkthrough.py` (wave 1),
`agent_registry.py` and `socra_tools.py` (wave 2) and `deck_session.py` (wave 4). They are Protocol
classes, classes with async methods or `@property` methods, a constructor with keyword-only
parameters, and dataclasses; rust-anything 6.3.0 keeps all of them in Python. So after wave 0 the
per-unit record and diff loop has nothing to verify. The alternatives were to stop the port at the
domain, or to plan only the final binary and write no Rust until then.

Decision: The units from wave 1 on are written by hand in one crate, `rust/server-rs` (a library
now, the binary at the lift). Each unit is pinned by Rust tests translated from its pytest suite.
When a test needs a value that Python domain code still computes (for example a scene's state at a
step), the value is taken by running the Python original, never derived by hand. The async runtime
is tokio, which `rmcp` already requires (`research/mcp-agent-async.md`). The crate does not depend
on `domain-rs`, a PyO3 extension: the domain items a unit needs are written by hand in
`server-rs/src/domain/`, and `domain-rs`'s ported modules move in at the lift.

Consequences: These units have no recorded diff; their tests and the Python suite are the evidence.
The running app keeps calling the Python code until the lift, so the Rust units are not exercised
end to end before then. The open question on the async runtime is settled.
