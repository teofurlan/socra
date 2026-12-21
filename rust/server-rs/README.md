# server-rs

Hand-written Rust port of the Socra server units from wave 1 on. `rust-anything bridge` keeps every
export of these units in Python (Protocols, async methods, dataclasses), so there is no recording to
diff against. Each module is pinned by Rust tests translated from the unit's pytest suite
(`rust/DECISIONS.md`, ADR-009).

| Module | Original | Tests translated from |
| --- | --- | --- |
| `ports` | `server/src/socra_server/ports.py` | (interfaces only) |
| `walkthrough` | `server/src/socra_server/walkthrough.py` | `server/tests/test_walkthrough_runner.py` |
| `agent_registry` | `server/src/socra_server/agent_registry.py` | `server/tests/test_agent_registry.py` |
| `domain::agent` | `server/src/socra_server/domain/agent.py` (dataclasses) | |
| `domain::modes` | `server/src/socra_server/domain/modes.py` (`Mode` only) | |
| `domain::walkthrough` | `server/src/socra_server/domain/walkthrough.py` (`Command`, `StepCursor`) | |

Checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

## Differences from Python

The rule is to port the Python behavior as it is, bugs included. These are the intended
differences; each is also marked `Rust:` in the source.

### `walkthrough` (the runner)

- **Cancellation token.** `run` and `replay` take a `CancellationToken` instead of being cancelled
  as a task. Cancelling it closes the page (`ended`/`stopped`) and returns `Err(Cancelled)`, like
  `CancelledError` escaping `run`. A token cancelled before the call runs nothing, like a Python
  task cancelled before it starts.
- **`Drop` sends no messages.** A dropped future, such as `JoinHandle::abort`, resets the runner
  but sends no `ended` and sets no `idle` (`Drop` cannot await). It is the second-level escape that
  a second `cancel()` is in Python. Callers cancel through the token, not by aborting the task.
- **`EndFailed` replaces `Cancelled`.** When `end` fails on the cancel path, `Err(EndFailed)` comes
  back, as the failure escapes `run` in Python instead of the `CancelledError`.
- **Cancel while the `error` close is sent, or already pending when it starts.** `Err(Cancelled)`
  instead of the `error` result, with no `stopped` message: the same as Python, where the
  `CancelledError` is raised inside the `except Exception` block. The close runs first, as in
  Python: with a cancel already pending, `ended/error` and `idle` still reach the page when `send`
  and `set_state` do not suspend; when `send` suspends, the cancel interrupts it (`ended/error`
  sent, no `idle`). Checked on CPython 3.14 and pinned by two tests.
- **Cancel while `end("completed")` is sent.** The page gets `ended/completed`, then
  `ended/stopped`, and `run` returns `Err(Cancelled)`: the same as Python (pinned by a test).
- **`replay` takes `index: usize`.** Python accepts a negative index, which wraps; the caller must
  validate the index. An index past the scene is an `error` result, as in Python; at
  `usize::MAX` the reported `step` saturates at `usize::MAX`, where Python's `index + 1` is exact.
- **`seq` is `u64`.** Python's is an unbounded `int`.
- **`Gone` when the command channel closes.** The sender lives as long as the run, so this is
  unreachable while a run is active.
- **A `spawn_blocking` panic is an `error` result.** The synthesizer runs on a blocking thread; a
  panic there ends the run with an `error` result whose message is the `JoinError` text.
- **`snapshot` returns `[]` for a cursor outside the scene.** Python raises `IndexError`.
- **`is_connected` is infallible.** Python's callable could raise.
- **One trait, `WalkthroughIo`,** replaces the five callables, and `Scene` is a trait over the
  Python `Scene`, which stays in Python.

### `ports` and `domain`

- Constructors (`new`, `with_message`) replace dataclass defaults; there is no `Default`.
- `BackendState` and `ModeId` are enums (Python's `Literal` strings); `as_str` gives the Python text.
- `Mode.tools` is a `BTreeSet<String>` (Python's `frozenset`), so it iterates in order.
- Methods that do I/O or can fail return `Result<_, BoxError>`. `send` reports failure in its
  event stream (`AgentError`), so it stays infallible. `AgentBackend::check` is fallible: Python
  implementations report most problems in the returned status but may also raise, and the registry
  turns a raised error into an unreachable status.
- `PermissionDecider::decide` replaces calling the object (`__call__`); any async closure is one.
- `AgentBackend` attributes (`id`, `label`, `supports_modes`, `models`) are methods.

### `agent_registry`

- **Errors are values.** `BackendRegistry::new` returns `Err(DuplicateBackendId)` and `resolve`
  returns `Err(UnknownSelection)` where Python raised `ValueError`; each `Display` text equals
  Python's `str(exc)`, including the `{x!r}` quoting.
- **`resolve` returns an `Arc`** handle to the backend instead of the object itself; compare
  handles with `Arc::ptr_eq`.
- **A failing `check`** (`Err`) becomes an `unreachable` status carrying the error's text, with a
  `tracing` warning, like Python's `except Exception`. A panic is not caught.
- **Order and concurrency.** A `Vec` plus an id index replaces the insertion-ordered dict;
  `join_all` replaces `asyncio.gather`, so the checks run concurrently and the results keep the
  registration order.
- **`repr` of unassigned characters.** The private `py_repr` escapes control, separator, format
  (Unicode 16.0, as in Python 3.14) and private-use characters like Python, but keeps an
  unassigned character (such as U+2065) as is where Python escapes it.

### Matching Python on purpose

- **Non-finite durations.** Python's `asyncio.wait` never times out with `timeout=nan` or
  `timeout=inf` and times out at once on a negative timeout (checked on CPython 3.14). The runner
  does the same: a NaN or infinite clip duration waits for the page's playback done
  (`a_non_finite_duration_waits_for_the_page_like_python`).
