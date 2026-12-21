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
| `pyfmt` | Python's `str()`, `int()`, truthiness, `strip()` and `repr()` over JSON values (new; the handlers need them) | `tests/pyfmt.rs` (against `pyunicode.json`, `pyfmt_cases.json`) |
| `socra_tools` | `server/src/socra_server/socra_tools.py` | `server/tests/test_socra_tools.py`, the `socra_tools` tests of `test_deck_exam_mode.py`, `test_deck_review.py`, `test_agent_scene.py` (list in `tests/socra_tools.rs`); the Python case matrices in `tests/socra_tools_matrix.rs` |
| `domain::modes` | `server/src/socra_server/domain/modes.py` (`Mode`, the tool ids, the catalogue, `get_mode`) | `server/tests/test_modes.py` (`tests/domain_texts.rs`) |
| `domain::scene` | `server/src/socra_server/domain/scene.py` (`PRESENT_PURPOSE`, `PRESENT_SUMMARY`, `SCENE_GUIDE` only) | |
| `domain::scene_guide` | `server/src/socra_server/domain/scene_guide.py` | `server/tests/test_scene_guide.py` (`tests/domain_texts.rs`) |
| `domain::decks` | `server/src/socra_server/domain/decks.py` (`DEFAULT_NEW_LIMIT`, `MAX_NEW_LIMIT` only) | |
| `domain::speech` | `server/src/socra_server/domain/speech.py` (`resolve_language`, the language code and name only) | |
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

### `socra_tools`, `pyfmt` and the domain texts

- **The language is an argument (ADR-007).** Python reads `SOCRA_LANGUAGE` once at import into
  `SPEECH_LANGUAGE_NAME`, which the voice rules, the mode instructions and the scene guide
  interpolate. Every such text takes a `domain::speech::Language` (`mode_catalogue(language)`,
  `scene_guide_in(language, topic)`, `tool_specs_in(language)`, `voice_rules(language)`); thin
  wrappers (`modes()`, `get_mode`, `scene_guide`, `tool_specs()`, `specs_for`) read the variable
  once, like the import. An unset, blank or unknown value is English, with a warning for an unknown
  one, as in Python; only each language row's code and name are ported. No test reads the
  variable: the texts are pinned for `en` and `es` against fixtures produced by Python
  (`domain_texts_<lang>.json`). Only the `scene_guide` handler depends on the language; no
  description or schema does (`tool_specs.json` is the same for both).
- **Python constants are functions or typed values.** `MODES`, `TOOL_SPECS`, `AUTHORING`,
  `ADVICE` and `EXAMPLES` are functions (`mode_catalogue`, `tool_specs_in`, `authoring`, `advice`,
  `example`), since some depend on the language and others build `serde_json` values.
  `Mode.tools` is a `BTreeSet`, as in the wave 1 port. `get_mode` returns `Result<_, UnknownMode>`
  whose `Display` is Python's `str(exc)` (`Unknown mode: 'poet'`).
- **`ToolSpec`** holds `description: String`, the schema as a `serde_json::Value` (key order
  kept, so it serializes to the same bytes as Python's `json.dumps`) and a `ToolHandler`: an
  `Arc` of `Fn(&dyn SocraToolbox, &Map<String, Value>) -> BoxFuture<Result<String, BoxError>>`.
  Run one with `spec.call(toolbox, args)`. `specs_in(specs, mode)` and `specs_for(mode)` keep
  catalogue order. A toolbox error is the handler's `Err`.
- **Ints beyond `i64`.** The port trait takes `Option<i64>` and `i64`; a JSON int can be larger
  (up to `u64` as a `Value`, anything as a Python int). An `attempt` beyond `i64` is answered
  with the refusal for a non-number (`The attempt must be the whole number next_card gave; ...`)
  and no toolbox call; Python passes it on and the deck session refuses it as the draw of another
  ask. A `new_limit` or search `limit` beyond `i64` is clamped to `i64::MIN`/`i64::MAX` (the deck
  session clamps `new_limit` to `0..=MAX_NEW_LIMIT`, and a search limit only needs to be large).
  A bool search `limit` reaches the toolbox as 1 (`True`) as an `i64`; `False` is not `> 0`, so
  the default applies, as in Python.
- **Values a `serde_json::Value` cannot hold.** Without `arbitrary_precision` (a later wave owns
  the boundary), `serde_json` reads a JSON int outside `i64`/`u64` as a rounded `f64`, so it does
  arrive, as a float: `100000000000000000000` is `1e20` (`py_str` gives `1e+20`, `py_is_int` is
  false, so a search `limit` of that value takes the default 5, where Python uses it),
  `-9223372036854775809` is `-9.223372036854776e+18` and `18446744073709551616` is
  `1.8446744073709552e+19`. A JSON `-0` is `-0.0` (Python: the int `0`, `str` gives `0`). A float
  text beyond `f64` (`1e400`) is a parse error (Python: `inf`), and `NaN` and `Infinity`
  (`json.loads` accepts them) are rejected too. In Python `int(inf)` raises `OverflowError`,
  which `except (TypeError, ValueError)` does not catch, so the handler raises; that cannot happen
  here. The handler matrix keeps these 58 cases marked `representable: false` and the test checks
  that they are exactly these.
- **A missing `scene` or `targets` is `null`,** which is what Python's `args.get` gives (`None`);
  `present` and `point_at` take `&Value`.
- **A transcript hit is a JSON object** (`turn`, `role`, `snippet`), as the port trait returns it;
  Python's is a `TranscriptHit`. A missing field is an `Err` (Python: `AttributeError`).
- **`CallbackToolbox`** takes boxed async closures that own their arguments
  (`callback(|argument| async move { ... })` builds one); `decks` is an
  `Option<Arc<dyn DeckTools>>` (a new trait with the duck-typed methods of `DeckSession`:
  `grade`, `import_deck`, `start_deck`, `next_card`) and `mode` an optional
  `Fn() -> Option<String>`. A mode callback that returns `None` counts as outside Exam mode, as
  in Python (`None != "exam"`). The check order of each method is Python's (decks missing versus
  outside Exam mode differs between methods) and is pinned by `callback_toolbox_cases.json`.
- **`pyfmt`** reproduces `str(x)`, `int(x)`, truthiness, `str.strip()` and `repr()` for JSON
  values: float `repr` (`1e+16`, `1e-05`), list and dict `repr` with Python's quoting, `int()` of
  strings with whitespace, sign, underscores, any Unicode decimal digits and the 4300-digit limit,
  with the exception class and message. Unicode tables come from the new dependency
  `unicode-general-category` (the one `domain-rs` uses); the tests check `strip`, `isprintable` and
  the decimal digit values over every code point against Python 3.14 (Unicode 16.0.0), so a Unicode
  update of either side fails a test. `serde_json` is built with `float_roundtrip`: without it some
  float texts (`123456789.12345679`) parse one ulp off what `json.loads` gives. `py_str_repr`, `py_is_printable` and `py_strip` are adapted
  from `domain-rs` (gate-verified there; it is not a dependency, ADR-009).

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
  Python's `str(exc)`, including the `{x!r}` quoting (`pyfmt::py_str_repr`).
- **`resolve` returns an `Arc`** handle to the backend instead of the object itself; compare
  handles with `Arc::ptr_eq`.
- **A failing `check`** (`Err`) becomes an `unreachable` status carrying the error's text, with a
  `tracing` warning, like Python's `except Exception`. A panic is not caught.
- **Order and concurrency.** A `Vec` plus an id index replaces the insertion-ordered dict;
  `join_all` replaces `asyncio.gather`, so the checks run concurrently and the results keep the
  registration order.

### Matching Python on purpose

- **Non-finite durations.** Python's `asyncio.wait` never times out with `timeout=nan` or
  `timeout=inf` and times out at once on a negative timeout (checked on CPython 3.14). The runner
  does the same: a NaN or infinite clip duration waits for the page's playback done
  (`a_non_finite_duration_waits_for_the_page_like_python`).
