# Rust replacements: MCP, Claude agent, WebSocket/async, Windows

Research date: 2026-12-20. Scope: the Python server in `server/src/socra_server`.
Legend: **[V]** verified from a primary source (URL given), **[I]** inference, **[G]** gap (not verified).

Pinned Python versions (from `server/uv.lock`, **[V]**): `mcp 1.30.0`, `claude-agent-sdk 0.2.170`, `websockets 17.3`, `anyio 4.15.1`. Where I read the Python SDK source I read the **installed 0.2.170 / 1.30.0 copies** in `server/.venv/Lib/site-packages`, plus `main` on GitHub for the control protocol. `main` may be newer than 0.2.170, so field-level claims must be re-checked against the CLI version Socra ships.

---

## 0. Where Socra uses each library (verified by reading the repo)

| Library | Use | File |
|---|---|---|
| `mcp` (`FastMCP`) | 8 tools, server `instructions`, tool descriptions from docstrings; one tool (`present`) overrides `description=` with an f-string; stdio served via the low-level `mcp._mcp_server.run(reader, writer, create_initialization_options())` | `entrypoints/mcp_tools.py:32-150`, `__main__.py:358-361` |
| `mcp.server.stdio.stdio_server` + `anyio.wrap_file` | MCP wire goes over a **dup of the original stdout**, while fd 1 and the Win32 `STD_OUTPUT_HANDLE` are redirected to stderr so native libs (Piper, Whisper) cannot corrupt JSON-RPC | `__main__.py:358`, `:380-391` |
| `anyio` | Only `anyio.wrap_file` (one call site). Otherwise plain `asyncio` (`create_task`, `to_thread`, `AsyncExitStack`, `asyncio.timeout`, `start_server`) | `__main__.py:19,358` |
| `websockets` (asyncio API) | `serve(..., process_request=_check_path, ping_interval=20, ping_timeout=60, max_size=16 MiB)`; paths `/ws` and `/ws/agent`; `async for raw in ws`; `ws.close(code=1000/1011, reason=...)`; `ws.remote_address`; `ws.close_code/close_reason`; replace-old-connection logic | `entrypoints/ws_server.py:83-160, 366-394` |
| Hand-rolled HTTP | `asyncio.start_server` HTTP/1.1 parser: static SPA files, `GET/PUT /api/preferences` (Origin check), `GET /api/status` | `entrypoints/http_server.py` |
| `claude-agent-sdk` | `ClaudeSDKClient` + `ClaudeAgentOptions(model, cwd, cli_path, can_use_tool, system_prompt={"type":"preset","preset":"claude_code","append":...}, mcp_servers={socra: create_sdk_mcp_server(...)}, allowed_tools, include_partial_messages=True)`; `client.connect() / query() / receive_response() / interrupt() / get_server_info() / disconnect()`; message types `StreamEvent`, `AssistantMessage` (`TextBlock`, `ToolUseBlock`), `ResultMessage` (`is_error`, `errors`, `result`, `subtype`, `terminal_reason`); `@tool` + `create_sdk_mcp_server` for in-process tools; `PermissionResultAllow/Deny` | `adapters/claude_code_agent.py` |
| Pi agent | **No SDK**: `asyncio.create_subprocess_exec(pi --mode rpc ...)`, newline-delimited JSON on stdin/stdout, orderly shutdown by closing stdin then kill after a timeout. Already the shape of a tokio::process port | `adapters/pi_agent.py:71-160, 505-545` |
| Windows `ctypes` | `SetStdHandle(-11, ...)`, `GetConsoleWindow`, `AllocConsoleWithOptions` (24H2+), `AllocConsole` + `ShowWindow(SW_HIDE)`; `GetDriveTypeW`; pythonw stream fixup | `__main__.py:37-112, 380-391`, `deck_session.py:61` |

Note that `mcp_tools` tools are annotated `-> dict` (bare). **Verified locally**: in `mcp 1.30.0` `func_metadata._try_create_model_and_schema`, a bare `dict` is a `type`, not a `GenericAlias`; it has no type hints, so no output model is created. So **Socra's MCP tools publish no `outputSchema` and return no `structuredContent`**, only text content produced by `_convert_to_content` (JSON text). `tools/list` also carries no `annotations`. A Rust port that emits structured content would be a visible wire change.

---

## 1. `mcp` → `rmcp`

**Recommendation: `rmcp` (official). Fit: good.**

### Facts
- Official SDK: https://github.com/modelcontextprotocol/rust-sdk ; crates `rmcp` and `rmcp-macros`. **[V]**
- Latest on docs.rs: **rmcp 3.16.0, released 2026-12-17**; ~68.5 M downloads. https://docs.rs/crate/rmcp/latest , https://crates.io/api/v1/crates?q=claude%20agent%20sdk **[V]**
- Implements MCP spec `2026-07-28`, "compatible with `2025-11-25` and earlier"; constants `ProtocolVersion::LATEST`, `KNOWN_VERSIONS`. https://raw.githubusercontent.com/modelcontextprotocol/rust-sdk/main/README.md **[V]**
- Runtime: tokio (`tokio ^1`), serde `^1.0`, optional `schemars ^1.0`. https://docs.rs/crate/rmcp/latest **[V]**
- Features: `server` (default), `client`, `macros` (default), `schemars`, `transport-io`, `transport-async-rw`, `transport-child-process`, `transport-streamable-http-*`, `auth`, `elicitation`, … https://docs.rs/crate/rmcp/latest **[V]**
- Server skeleton: `#[tool_router]` impl with `#[tool]` methods taking `Parameters<T>` where `T: JsonSchema`; `Calculator.serve(stdio()).await?; service.waiting().await?`. README above. **[V]**
- `#[tool(...)]` attributes documented: `name`, `description` (string literal **or an expression evaluating to `&'static str`**, defaults to the doc comment), `input_schema` (explicit JSON Schema object, otherwise derived from `Parameters<T>`), `annotations(...)`. https://docs.rs/rmcp-macros/latest/rmcp_macros/attr.tool.html **[V]**
- `Tool` struct fields: `name, title, description, input_schema, output_schema, annotations, icons, meta` (`#[non_exhaustive]`). https://docs.rs/rmcp/latest/rmcp/model/struct.Tool.html **[V]**
- `ToolAnnotations`: `title, read_only_hint, destructive_hint, idempotent_hint, open_world_hint`. https://docs.rs/rmcp/latest/rmcp/model/struct.ToolAnnotations.html **[V]**
- `CallToolResult`: `content: Vec<ContentBlock>`, `structured_content: Option<Value>`, `is_error: Option<bool>`, `meta`; constructors `success`, `error`, `structured`, `structured_error`. https://docs.rs/rmcp/latest/rmcp/model/struct.CallToolResult.html **[V]**
- Transports: `stdio()` returns `(tokio::io::Stdin, tokio::io::Stdout)`; reads/writes run on tokio's **blocking thread pool**; "a pending stdin read cannot be cancelled, so runtime shutdown can wait for input or EOF". `(R, W)` tuples of `AsyncRead`/`AsyncWrite` implement `IntoTransport`; `AsyncRwTransport` (feature `transport-async-rw`). https://docs.rs/rmcp/latest/rmcp/transport/io/fn.stdio.html , https://docs.rs/rmcp/latest/rmcp/transport/index.html **[V]**

### Feature coverage matrix

| Socra needs (Python) | rmcp | Status |
|---|---|---|
| Stdio server, JSON-RPC over stdin/stdout | `serve(stdio())` or `serve((reader, writer))` | **Covered [V]** |
| 8 tools with typed args → JSON Schema (`question: str`, `index: int \| None`, `glossary: list[str] \| None`, `options`, `multiple: bool = False`, `wait_s: float = 20`) | `Parameters<T>` + `schemars` derive; `Option<T>` and `#[serde(default)]` | **Covered [V]** for the mechanism; **[I]** that the emitted schema shape matches pydantic's (see traps) |
| Free-form object arguments (`present(scene: dict)`, `explain(steps: list[dict] \| None)`) | Use `serde_json::Value` / `Vec<Value>` in the params struct, or `#[tool(input_schema = ...)]` with a hand-written schema | **Covered [V]** (`input_schema` attribute exists) |
| Tool description from docstring | doc comment fallback, or `description = ...` | **Covered [V]** |
| `present` description computed from constants at import (`PRESENT_PURPOSE + PRESENT_SUMMARY`) | `description` accepts an expression evaluating to `&'static str` | **Covered [V]**; **[I]** it must be `const`/`concat!`, not a runtime `format!` — otherwise build `Tool` manually (`Tool::new`, `with_input_schema`) |
| Server `instructions` | **[G]** I did not open `ServerInfo`/`InitializeResult` docs to confirm an `instructions` field (the MCP spec has it; very likely present) | Verify before porting |
| Tool annotations | `ToolAnnotations` exists. **Socra does not use any** (Python publishes none) | N/A |
| Structured content / output schema | exists (`structured_content`, `output_schema`). **Socra does not use it** | N/A, but must be **left out** to keep parity |
| Tool error result (`isError`) | `CallToolResult::error(...)`; protocol errors via `Err(ErrorData)` | **Covered [V]** |
| Long-blocking tool calls (`explain` blocks until the walkthrough ends; `get_answer` waits ≤ 25 s) | async handlers on tokio | **Covered [I]**; progress/cancellation not used by Socra |
| Windows | no Windows-specific doc page; tokio supports Windows | **[G]** no explicit statement in rmcp docs; **[I]** fine because stdio goes through tokio |
| Maturity | version 3.16 six days old, very high download count, official org | Good, but fast-moving major version (see trap 6) |

### Semantic traps (Python `mcp` vs `rmcp`)
1. **Wire protection of stdout.** Python hands MCP a *dup* of fd 1 and redirects fd 1 and `STD_OUTPUT_HANDLE` to stderr. rmcp's `stdio()` uses the process's `Stdout` directly; anything else writing to stdout (a stray `println!`, a C library) corrupts the stream. Port plan **[I]**: dup the stdout handle into a `std::fs::File` (`DuplicateHandle`/`from_raw_handle`), `SetStdHandle(STD_OUTPUT_HANDLE, stderr)`, then pass `(tokio::io::stdin(), tokio::fs::File::from_std(dup))` as an `(R, W)` pair (feature `transport-async-rw` is listed; `(R, W)` tuples are documented as `IntoTransport`). Whether `tokio::fs::File` over an anonymous pipe behaves well is **[G]**, test it.
2. **No `outputSchema` today.** Using `Json<T>` returns or `structured` results would add `outputSchema`/`structuredContent`; Python does not. Return `CallToolResult::success(vec![Content::text(json_string)])`. Python text is `_convert_to_content(dict)` (JSON text); I did not diff the exact whitespace (indentation) **[G]**.
3. **Schema shape differences.** pydantic emits `anyOf: [{type: integer}, {type: null}]` with `default: null` for `int | None = None`; schemars 1.x emits `type: ["integer","null"]` for `Option<i64>`. The two are equivalent for clients but not byte-identical; if any test pins the `tools/list` JSON, it will differ **[I]**. Python also marks `title` fields on every property; schemars does not.
4. **Argument validation errors.** FastMCP validates with pydantic and returns a tool error result (`isError: true`) for bad arguments; in rmcp a failed `Parameters<T>` deserialization is reported as a JSON-RPC invalid-params protocol error **[I, G]** (I did not verify). Claude sees them differently.
5. **Blocking stdin on shutdown.** rmcp docs warn that a pending stdin read cannot be cancelled and can hold up runtime shutdown. Python exits when the client closes stdin; in Rust call `std::process::exit` after cleanup, or use `stdio_pipes` when stdin is a pipe **[V]** (the doc recommends it "when both standard streams are pipes").
6. **Protocol version.** rmcp is on spec `2026-07-28` and negotiates down; `mcp 1.30` is older. Claude Code is the client; negotiation should work (backward compatible per README) **[V]**, but not tested **[G]**.
7. **Python `FastMCP` shares one asyncio loop with WS/HTTP** and calls the shared `ExamApp` directly; in Rust the same app state needs `Arc<…>` plus channel/lock discipline (`async fn` handlers are `Send`-bound; the macros doc says async tool bodies must be `Send`). **[V]**

---

## 2. `claude-agent-sdk` → spawn `claude` CLI directly

**Recommendation: no official Rust SDK exists. Write a thin tokio::process + serde_json adapter for the subset Socra uses (or vendor/evaluate `claude-codes`). Fit of off-the-shelf crates: partial; fit of a hand-written adapter: good.**

### Existing crates
- No Anthropic Rust SDK: the Python README mentions no other-language SDK (https://raw.githubusercontent.com/anthropics/claude-agent-sdk-python/main/README.md **[V]**). I found nothing official in a crates.io search (https://crates.io/api/v1/crates?q=claude-code **[V]** for the list below).
- `claude-codes` 2.1.353 (2026-12-18, ~47 k downloads, Apache-2.0, repo `meawoppl/rust-code-agent-sdks`): "Typed Rust SDK for the Claude Code CLI's stream-json protocol, with sync and async (Tokio) clients"; crate version tracks the CLI; tested against CLI 2.1.353; README says "The Claude CLI protocol is unstable and may change between versions". https://raw.githubusercontent.com/meawoppl/rust-code-agent-sdks/main/claude-codes/README.md **[V]**. Its README does **not** document the control protocol (`can_use_tool`, interrupt, set_permission_mode), hooks, `stream_event`, MCP config, or Windows **[V that README is silent; G on the code]** — I did not read its source. Single-maintainer, third party.
- `claude-code` 0.1.2 (556 downloads) wraps CLI execution; not suitable.

### How the Python SDK talks to Claude Code (verified from SDK source)
Source: `claude_agent_sdk/_internal/transport/subprocess_cli.py`, `_internal/query.py`, `client.py` (https://raw.githubusercontent.com/anthropics/claude-agent-sdk-python/main/src/claude_agent_sdk/_internal/transport/subprocess_cli.py , .../query.py , .../client.py) and the installed 0.2.170 copy. **[V]**

**Process**: `cmd = [cli_path, "--output-format", "stream-json", "--verbose", ...options..., "--input-format", "stream-json"]`. stdin/stdout piped (stderr piped only when a callback is registered). Env: removes `CLAUDECODE`, sets `CLAUDE_CODE_ENTRYPOINT=sdk-py` (overridable), `CLAUDE_AGENT_SDK_VERSION`, `CLAUDE_CODE_SDK_READS_SESSION_STATE=1` (unless set), `PWD=cwd`. **Framing**: newline-delimited JSON; read chunks, split on `\n`; skip blank lines and lines not starting `{`; a `{` line that fails to parse is an error; buffer cap 1 MB default (`max_buffer_size`); at EOF a non-zero exit code is an error. **CLI discovery**: bundled `_bundled/claude(.exe)` first; on Windows only a native `claude.exe` (refuses `.bat/.cmd`), else PATH, `~/.local/bin/claude.exe`. **Shutdown**: close stdin, wait 5 s, SIGTERM (terminate), wait 5 s, kill. **Version**: min CLI 2.0.0 checked from the first `system/init` message (`claude_code_version`); warning only.

**Control channel** (JSON lines on the same pipes):
- Frame types: `control_request`, `control_response`, `control_cancel_request`, `transcript_mirror`; everything else is a conversation message (`system`, `assistant`, `user`, `stream_event`, `result`, …).
- SDK→CLI request: `{"type":"control_request","request_id":"req_<n>_<8hex>","request":{"subtype":...}}`; reply `{"type":"control_response","response":{"subtype":"success"|"error","request_id":...,"response":{...}|"error":"..."}}`. Default timeout 60 s.
- Startup: SDK sends `initialize` (with `hooks`, optional `agents`, `skills`, …); the response is what `get_server_info()` returns (commands, output styles).
- Interrupt: `{"subtype":"interrupt"}`; the SDK sets a local flag first and clears it when the next `result` frame is read.
- A user turn: one line `{"type":"user","message":{"role":"user","content":"<text>"},"parent_tool_use_id":null,"session_id":"default"}`.
- CLI→SDK requests the SDK must answer: `can_use_tool` (request: `tool_name`, `input`, optional `permission_suggestions`, `tool_use_id`, `title`, `display_name`, `description`, `blocked_path`, `agent_id`; response: allow `{"behavior":"allow","updatedInput":<input>[,"updatedPermissions":...]}` / deny `{"behavior":"deny","message":...[,"interrupt":true]}`) per `_internal/permissions.py`; `hook_callback` (needs `callback_id`; Socra registers no hooks); `mcp_message` (`server_name`, `message` → reply `{"mcp_response": <JSON-RPC>}`, notifications get `{"jsonrpc":"2.0","result":{}}`; unknown server → JSON-RPC error `-32601`).
- SDK MCP servers (`type: "sdk"`): the config passed on `--mcp-config` has `instance` stripped; the CLI then tunnels all MCP JSON-RPC (initialize, tools/list, tools/call, ping…) for that server through `mcp_message` control requests. The Python bridge simply feeds them to a real `mcp` Server over in-memory streams (`sdk_mcp_bridge.py`), so exact method handling is "whatever the server implements" **[V]**.

### Feature mapping (everything Socra uses)

| Socra use (`claude_code_agent.py`) | Wire form | Rust mapping |
|---|---|---|
| `model=` | `--model <m>` | `Command::arg` |
| `cwd=` | process cwd (+ `PWD` env) | `Command::current_dir` + env |
| `cli_path=` / `find_cli()` (bundled then PATH) | exec path | resolve with `which`-like search; the bundled binary came from the Python wheel, so a Rust build must **ship or locate** `claude.exe` itself **[I]** |
| `system_prompt={"type":"preset","preset":"claude_code","append":X}` | `--append-system-prompt X` (preset with append). With no preset the SDK passes `--system-prompt ""` | pass `--append-system-prompt` only; **never** omit and pass nothing special: the code comment "Unset would make the SDK pass an empty system prompt" is exactly this `--system-prompt ""` behavior **[V]** |
| `allowed_tools=[mcp__socra__x, ...]` | `--allowedTools a,b,c` (comma-joined) | same |
| `mcp_servers={"socra": sdk server}` | `--mcp-config {"mcpServers":{"socra":{"type":"sdk","name":"socra"}}}` + `mcp_message` bridge | build the JSON; implement an in-process MCP responder for `initialize`, `notifications/initialized`, `tools/list`, `tools/call`, `ping` (rmcp can serve over an in-memory duplex via `(R, W)`/`transport-async-rw` **[I]**, or hand-write the five methods; the `Tool.input_schema` comes from `ToolSpec.schema`) |
| `can_use_tool=` | SDK also sets the CLI permission-prompt mechanism so the CLI emits `can_use_tool` control requests | **[G]**: I saw `--permission-prompt-tool` only for the explicit `permission_prompt_tool_name`; in 0.2.170 `grep` shows `permission_prompt_tool_name` / `"stdio"` handling in the Python sources; I did **not** confirm which flag the SDK passes when only `can_use_tool` is set. Read `_internal/client.py`/`query.py` `configure_can_use_tool` in 0.2.170 before porting |
| `include_partial_messages=True` | `--include-partial-messages`; CLI emits `{"type":"stream_event","event":{...API stream event...},"parent_tool_use_id":...}` | parse `content_block_delta` + `text_delta` exactly as `_text_chunk` does; ignore events with `parent_tool_use_id != null` |
| `client.connect()` | spawn + `initialize` control request | same; 60 s timeout |
| `client.query(text)` | the user JSON line above | write one line + `\n`, flush |
| `receive_response()` | read until the first `result` frame (inclusive) | loop on stdout lines until `type == "result"` |
| `AssistantMessage.content` blocks (`text`, `tool_use`) | `{"type":"assistant","message":{"content":[{"type":"text","text":..},{"type":"tool_use","name":..,"input":..}]}}` | serde enums |
| `ResultMessage` (`is_error`, `errors`, `result`, `subtype`, `terminal_reason`) | `{"type":"result",...}` | serde struct; keep the `_is_interrupted_result` heuristics (`terminal_reason` ∈ `aborted_streaming`/`aborted_tools`, `[ede_diagnostic`, `stop_reason=null`, `prompt_check` prefix) verbatim **[V]** from repo |
| `interrupt()` | `control_request` `{"subtype":"interrupt"}` | same; remember "interrupted" flag semantics |
| `get_server_info()["commands"]` | the `initialize` response | keep the `initialize` response JSON; read `commands[].name/description/argumentHint` |
| `disconnect()` | close stdin → wait 5 s → terminate → wait 5 s → kill | `drop(stdin)`, `timeout(5s, child.wait())`, then `child.kill()` (+ `kill_on_drop(true)` as backstop) |
| Session resume / hooks / permission modes | `--resume`, `--continue`, `--fork-session`, `--session-id`, `--permission-mode`, hook registration in `initialize` | **Not used by Socra** (no `resume`, `permission_mode`, `hooks` in `claude_code_agent.py`); no port needed now |
| `claude auth status --json` via `create_subprocess_exec` | plain process | `tokio::process::Command` |

### Traps
1. **The stream-json protocol is a CLI-internal, versioned surface.** Even the best Rust crate says it may change; the Python SDK pins a bundled CLI to avoid drift. A Rust port that finds `claude` on PATH loses that pin **[I]**. Mitigation: ship/pin the CLI; log `claude_code_version` from `system/init`.
2. **`--verbose` is mandatory** with `--output-format stream-json` (the SDK always adds it) **[V]**.
3. **Control responses can arrive interleaved with conversation messages and `control_cancel_request` must cancel an in-flight `can_use_tool` handler** (Python cancels the task). In Rust, keep `can_use_tool` handlers as spawned tasks with an abort handle keyed by `request_id` **[V]** for behavior.
4. **Back-pressure/deadlock**: the Python SDK reads stdout in a background task while `can_use_tool` waits on a user; a Rust loop that awaits the user inside the reader would stall `interrupt` replies. Use reader task + channels **[I]**.
5. **Unparseable `{` lines are errors, non-`{` lines are skipped** (diagnostics printed by the CLI) **[V]**; replicate or the stream dies on a log line.
6. **Max line size**: default 1 MB buffer in Python; tokio `read_line` has no cap. Cap it yourself.
7. **Stderr**: if you do not pipe/drain stderr (or set `Stdio::null()`), a full pipe blocks the CLI; Python only pipes it when a callback is set **[V]**.
8. **Windows**: refuse `.cmd/.bat` CLI paths (the Python SDK does, injection via cmd.exe) and reject cmd metacharacters in `resume`/`session_id` **[V]**. Rust's `Command` on Windows applies cmd.exe quoting rules only for batch files **[G, not verified here]**.
9. **Process-tree kill**: `child.kill()` kills only the CLI, not its tool subprocesses **[I]**; Python has the same limit, but on Windows a job object (`windows-sys` `CreateJobObjectW`/`AssignProcessToJobObject`) would improve it.
10. **`kill_on_drop` is off by default** and a dropped tokio `Child` keeps running ("a spawned process will, by default, continue to execute even after the Child handle has been dropped"). https://docs.rs/tokio/latest/tokio/process/struct.Command.html **[V]**.

---

## 3. `websockets` + `anyio` + asyncio → tokio + axum

**Recommendation: `axum` 0.8.x (`ws` feature, built on `tokio-tungstenite` ^0.29) for HTTP and WebSocket, `tokio` for the runtime; `anyio` has no Rust counterpart to port. Fit: good.**

### Facts
- axum latest **0.8.9 (2026-04-14)**; optional dep `tokio-tungstenite ^0.29.0`, `tokio ^1.44`, `hyper ^1.1`. https://docs.rs/crate/axum/latest **[V]**
- `WebSocketUpgrade` (feature `ws`) defaults: `read_buffer_size` 128 KiB, `write_buffer_size` 128 KiB, `max_write_buffer_size` unlimited, **`max_message_size` 64 MB, `max_frame_size` 16 MB**, `accept_unmasked_frames` false; `on_failed_upgrade` errors ignored by default. https://docs.rs/axum/latest/axum/extract/ws/struct.WebSocketUpgrade.html **[V]**
- `Message` variants Text(Utf8Bytes)/Binary/Ping/Pong/Close(Option<CloseFrame>); pings are answered automatically; after receiving a close frame axum responds with a close frame; dropping the socket closes uncleanly; to read and write concurrently `split()` the socket. https://docs.rs/axum/latest/axum/extract/ws/enum.Message.html , .../ws/index.html **[V]**
- tungstenite: pong replies are queued and flushed on the next read/write/flush; `Error::Capacity` for oversized messages, the docs do not state a close code; after `close()` keep reading until `ConnectionClosed`. https://docs.rs/tungstenite/latest/tungstenite/protocol/struct.WebSocket.html **[V]**
- `websockets` 17.3 defaults (read from installed `websockets/asyncio/server.py`): `ping_interval=20`, `ping_timeout=20`, `close_timeout=10`, `max_size=2**20`, `max_queue=16`, `write_limit=2**15`, `compression="deflate"`. **[V]** Iteration: `async for` ends normally on close 1000/1001 (or none) and raises `ConnectionClosedError` for other codes; `send()` on a closed connection raises `ConnectionClosed`. https://websockets.readthedocs.io/en/stable/reference/asyncio/server.html **[V]**

### One axum app for both?
The Python server has two listeners: WS on 8766 (`SOCRA_WS_PORT`) and HTTP on 8767 (`SOCRA_HTTP_PORT`); the page reads `?ws=<port>` to override and defaults to `ws://localhost:8766/ws` (verified in `web/src/hooks/useExamSocket.test.ts:103`, `useAgentSocket.test.ts:36`; `http_server.page_url`). The web client hardcodes the 8766 default. **Recommendation:** use axum for both **but keep two listeners** (two `axum::serve` calls on two `TcpListener`s sharing one `Router` state), so the web client, the `?ws=` convention, `_join_running_socra` probing (`/api/status`) and the exam-vs-agent port-collision logic do not change. Merging to a single port is possible (`/ws`, `/ws/agent`, `/api/*` and static fall-back all fit one `Router`) but needs a web-client change and changes the "second instance" logic **[I]**.

Replacing the hand-rolled HTTP: axum + `tower-http` `ServeDir` with SPA fallback to `index.html` (feature `fs`), `GET/HEAD/PUT` handlers, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`. Equivalents of the hand parser's limits (16 KiB header limit, 5 s overall timeout, body ≤ 16384, path checks for `\`, `:` and NUL) must be re-implemented with `DefaultBodyLimit`, `TimeoutLayer` and a path sanitizer **[I]**; I did not verify `tower-http` APIs against docs **[G]**.

### Semantic traps
1. **No keepalive by default.** Python pings every 20 s and closes if no pong within 60 s (Socra overrides `ping_timeout` to 60 on `serve_pages`, but not on `serve_on_port`). axum/tungstenite only *answer* pings; you must run your own `tokio::time::interval` sending `Message::Ping` and track the last pong, then close (use code 1011/1001 yourself). The docs I read do not describe any automatic client-ping **[V that docs are silent; I]**.
2. **Message size.** Python 16 MiB (`MAX_MESSAGE_BYTES`) vs axum default 64 MB message / 16 MB frame. Set `.max_message_size(16 << 20).max_frame_size(...)` explicitly; Python's limit applies to whole messages, a 16 MiB frame default is fine **[V values]**. Oversize behavior: Python closes the connection (the repo comment says "would close the socket mid-turn"; the docs do not name code 1009, so the exact close code is **[G]**); tungstenite returns `Error::Capacity` on read and axum surfaces it as a recv error, the docs do not state which close frame (if any) is sent **[G]**. The page sees an abnormal close in both cases but possibly a different code; test.
3. **Disconnect surfaces differently.** Python: `async for raw in ws` ends silently for normal closes, raises `ConnectionClosedError` for abnormal ones; Socra wraps with `except Exception: pass` and runs `finally` cleanup (clear connection, `handle_page_gone`, await background tasks). Rust: `socket.recv().await` returns `None` on a closed stream, `Some(Err(_))` on errors, and `Some(Ok(Message::Close(frame)))` when the peer closes (the axum docs say errors from recv/send mean "the client disconnecting") **[V]**. Put cleanup in a drop-guard or after-loop block that runs on all three paths; also on task panic/cancel.
4. **`close_code`/`close_reason` after the fact.** Python logs `ws.close_code`/`ws.close_reason` post-disconnect. In Rust you only see them if the `Close(Some(frame))` message was received; there is no property to query afterwards. Capture them in the loop **[I]**.
5. **Replace-old-connection protocol.** Socra publishes the new socket, then `await old.close(1000, "Replaced by a new page")` from a different handler task. In Rust the socket is owned by its handler task, so a "connection replaced" signal must be a message to the old task (`tokio::sync::watch`/`mpsc` with a `CancellationToken`) that makes it send the Close frame, not a method call on a shared socket **[I]**. If the socket is split, the sink half must be behind an `mpsc` writer task so `channel.send_*` (called from the MCP tool tasks) stays ordered.
6. **Ordering and concurrency.** Python's single writer is implicitly serialized per connection: `ws.send` coroutines from multiple tasks are queued by websockets. tokio-tungstenite's `send` needs `&mut`; use one writer task fed by an unbounded or bounded `mpsc`. **Backpressure:** bounded channel + `send().await` blocks tool tasks like Python's `await ws.send` does (Python also has `write_limit=32 KiB` high-water mark); an unbounded channel (the easy choice) never applies backpressure and can grow with 3.8 MB audio frames **[I]**. `max_write_buffer_size` provides backpressure only inside tungstenite **[V]**.
7. **Close handshake.** After `close()`, the peer's reply must be read until `ConnectionClosed` (tungstenite doc); dropping the socket "closes the connection uncleanly" (axum doc) — so `drop(socket)` is not equivalent to `await ws.close(...)` (which waits ≤ 10 s, `close_timeout`) **[V]**.
8. **Compression.** websockets enables `permessage-deflate` by default; tokio-tungstenite/axum do not mention it in the pages I read, and I believe it is off. Wire-level only; payloads here are base64 WAV, so little is lost **[I, G]**.
9. **Path routing / `process_request`.** Python rejects other paths with HTTP 404 *before* the handshake; in axum, unmatched routes return 404 naturally; do an `Origin` check in the handler. Note Python's `serve(...)` is called **without** `origins=`, so any web page in the user's browser can connect to `ws://127.0.0.1:8766` (the HTTP preferences write path does check `Origin`) — a pre-existing gap **[V from code]**; a Rust port is an opportunity to check `Origin` against `http://localhost:<port>`/`127.0.0.1` **[I]**.
10. **Python text frames are `str`; axum `Message::Text(Utf8Bytes)` validates UTF-8** and a binary frame arrives as `Message::Binary`: Python's `json.loads(raw)` accepts both `str` and `bytes`, so a binary frame carrying JSON worked in Python and would need an explicit arm in Rust **[I]**.
11. **`anyio` is trivial**: its only use is `anyio.wrap_file(protocol_stdout)` for the MCP stdio transport (`__main__.py:358`); no cancel scopes, task groups or memory streams are used by Socra (grep over `server/src` hits only `__main__.py:19,358`; `anyio` otherwise appears as a dev dependency for tests) **[V]**. Python's `asyncio.create_task/gather/to_thread/AsyncExitStack/timeout` map to `tokio::spawn/join!/spawn_blocking/scoped guards/tokio::time::timeout`. Semantic difference: asyncio task cancellation raises `CancelledError` at the next `await` and runs `finally`; tokio `JoinHandle::abort()` drops the future at the next `.await` (no destructors run on blocked sync code, `spawn_blocking` tasks cannot be aborted) **[I]**.

---

## 4. Windows specifics

What the Python does (`__main__.py`): (a) under `pythonw`, give stdout/stderr a log file because they are `None`; (b) `--agent` mode: if the process has no console (`GetConsoleWindow()==0`), create one **with no window** via `AllocConsoleWithOptions(mode=NO_WINDOW)` (Win 11 24H2+), else `AllocConsole()` then `ShowWindow(SW_HIDE)`, so that child console programs (Pi, `claude`) inherit it instead of each opening its own window; (c) in MCP mode, redirect Win32 `STD_OUTPUT_HANDLE` to the stderr handle (`SetStdHandle(-11, …)`) after dup'ing the protocol stream; (d) `GetDriveTypeW` for network drives (`deck_session.py:61`).

### Rust equivalents
| Python | Rust | Evidence |
|---|---|---|
| pythonw / no console window | `#![windows_subsystem = "windows"]` at the crate root of the **bin** (ignored on non-Windows and non-bin crates; only first use counts; "will run detached from any existing console") | https://doc.rust-lang.org/reference/runtime.html **[V]** |
| `_ensure_streams` (stdout None) | Under the `windows` subsystem the process has no console and std handles are invalid. The reference page I read says nothing about `println!` there **[G]**; **[I]** `println!` on an invalid handle fails (it panics via `println!` if write fails); write logs with `tracing` to a file and never `println!` | |
| `SetStdHandle`, `GetConsoleWindow`, `AllocConsole`, `ShowWindow`, `GetDriveTypeW` | `windows-sys` (latest 0.101.0 per docs.rs): the `Win32::System::Console` module lists `AllocConsole`, `GetConsoleWindow`, `SetStdHandle`; features like `Win32_System_Console`, `Win32_UI_WindowsAndMessaging` (ShowWindow), `Win32_Storage_FileSystem` (GetDriveTypeW) — feature names not read from docs **[G]** | https://docs.rs/windows-sys/latest/windows_sys/Win32/System/Console/index.html **[V]** for the three function names |
| `AllocConsoleWithOptions` | **Not listed** in the windows-sys `Console` module index I read, so it is probably **not** in `windows-sys` and has to be bound by hand: `#[link(name="kernel32", kind="raw-dylib")] extern "system" fn AllocConsoleWithOptions(*const AllocConsoleOptions, *mut i32) -> i32 /*HRESULT*/`, or `GetProcAddress` at runtime (the Python code also tolerates it missing). Signature `HRESULT AllocConsoleWithOptions(PALLOC_CONSOLE_OPTIONS, PALLOC_CONSOLE_RESULT)`, min Windows 11 24H2 (build 26100), kernel32. **[V]** for signature/requirements: https://learn.microsoft.com/en-us/windows/console/allocconsolewithoptions . The numeric `ALLOC_CONSOLE_MODE_NO_WINDOW = 2` and struct layout `{int mode; BOOL useShowWindow; WORD showWindow}` come from the repo's Python (`__main__.py:75-89`) **[V from code]**; the struct page was not fetched **[G]** |
| Hide console for children | Simpler in Rust: `tokio::process::Command::creation_flags(CREATE_NO_WINDOW = 0x08000000)` on every spawn. `creation_flags` exists on Windows (https://docs.rs/tokio/latest/tokio/process/struct.Command.html **[V]**). Microsoft: CREATE_NO_WINDOW = "console application … run without a console window", ignored with `CREATE_NEW_CONSOLE`/`DETACHED_PROCESS` (https://learn.microsoft.com/en-us/windows/win32/procthread/process-creation-flags **[V]**). **[I]** `claude`'s own children (Bash tool etc.) then inherit its hidden console; **[G]** this needs a test on a machine with Windows Terminal as default terminal (the Python comment says `AllocConsole` + `ShowWindow` fails there, which is why it prefers the NO_WINDOW alloc) — `CREATE_NO_WINDOW` creates a conhost-less hidden console and is documented as such, so it should avoid that problem, but I did not verify. Keep the "started from a terminal → leave it visible" rule: only apply flags when `GetConsoleWindow()` is null |
| Dup stdout for MCP wire | `GetStdHandle(STD_OUTPUT_HANDLE)` → `DuplicateHandle` → `File::from_raw_handle`; then `SetStdHandle(STD_OUTPUT_HANDLE, GetStdHandle(STD_ERROR_HANDLE))`. Under the `windows` subsystem these handles may be null — only valid when launched with piped stdio by an MCP client, which is the case for `socra-server` (MCP) but not `--agent` **[I]** |
| Two modes in one exe (console MCP server vs windowless `--agent`) | A `windows`-subsystem exe has no console when started from a terminal, and a `console`-subsystem exe flashes a window when started from a shortcut. Options: two bins (`socra-server` console, `socra-agent` windows), or one console exe and a shortcut that launches it hidden **[I]** — product decision, not verified |

### Traps
1. `windows_subsystem = "windows"` makes the exe's stdout/stderr go nowhere when run from a shell (no attach) **[V that it runs detached from the console]**; the MCP stdio server mode must therefore **not** be built with it.
2. `Ctrl+C`/`tokio::signal::ctrl_c` need a console; the hidden console of `--agent` mode still receives CTRL_C events only if one is allocated **[G]**.
3. `AllocConsoleWithOptions` returns an `HRESULT` (`S_OK == 0`), not a `BOOL` (Python compares `== 0`) — a classic inversion when porting **[V]**.
4. `creation_flags` is documented as always OR'd with `CREATE_UNICODE_ENVIRONMENT` **[V]**.

---

## Gaps (could not verify)
- rmcp `ServerInfo.instructions` field, how invalid-params are reported, and whether `(R, W)` over `tokio::fs::File`/anonymous pipes works on Windows.
- Which exact CLI flag the Python SDK adds when only `can_use_tool` is set (read `configure_can_use_tool` and `_internal/client.py` in 0.2.170).
- Exact `result`/`system`/`assistant` frame schemas beyond the fields Socra reads; read `message_parser.py` (0.2.170) to build serde types.
- Source of `claude-codes` (control protocol, can_use_tool, interrupt, Windows) — only the README was read.
- Close code for oversized messages in both `websockets` and tungstenite; permessage-deflate support in tokio-tungstenite; `tower-http` APIs.
- `windows-sys` cargo feature names and the `ALLOC_CONSOLE_OPTIONS` struct page.
- Whether `CREATE_NO_WINDOW` fully replaces the `AllocConsole*` dance when Windows Terminal is the default terminal.

## Sources
- rmcp: https://github.com/modelcontextprotocol/rust-sdk , https://raw.githubusercontent.com/modelcontextprotocol/rust-sdk/main/README.md , https://docs.rs/crate/rmcp/latest , https://docs.rs/rmcp/latest/rmcp/model/struct.Tool.html , .../struct.ToolAnnotations.html , .../struct.CallToolResult.html , https://docs.rs/rmcp/latest/rmcp/transport/io/fn.stdio.html , .../transport/index.html , https://docs.rs/rmcp-macros/latest/rmcp_macros/attr.tool.html
- Python SDK: https://github.com/anthropics/claude-agent-sdk-python (`subprocess_cli.py`, `_internal/query.py`, `_internal/permissions.py`, `_internal/sdk_mcp_bridge.py`, `client.py`, README) and installed `claude_agent_sdk 0.2.170`, `mcp 1.30.0` (`fastmcp/utilities/func_metadata.py`), `websockets 17.3` in `server/.venv`
- Crates: https://crates.io/api/v1/crates?q=claude%20agent%20sdk , https://crates.io/api/v1/crates?q=claude-code , https://raw.githubusercontent.com/meawoppl/rust-code-agent-sdks/main/claude-codes/README.md
- axum/tungstenite: https://docs.rs/crate/axum/latest , https://docs.rs/axum/latest/axum/extract/ws/struct.WebSocketUpgrade.html , .../ws/enum.Message.html , .../ws/index.html , https://docs.rs/tungstenite/latest/tungstenite/protocol/struct.WebSocketConfig.html , .../struct.WebSocket.html , https://websockets.readthedocs.io/en/stable/reference/asyncio/server.html
- Windows/tokio: https://doc.rust-lang.org/reference/runtime.html , https://docs.rs/windows-sys/latest/windows_sys/Win32/System/Console/index.html , https://learn.microsoft.com/en-us/windows/console/allocconsolewithoptions , https://learn.microsoft.com/en-us/windows/win32/procthread/process-creation-flags , https://docs.rs/tokio/latest/tokio/process/struct.Command.html
