"""Run MCP stdio, WebSocket, and loopback HTTP servers in one asyncio loop.

``socra-server --agent`` starts the same WebSocket and HTTP servers without
MCP stdio and opens the agent page; if Socra is already running (for example
as an exam MCP server), it opens a page only when no agent page is open.
"""
from __future__ import annotations

import asyncio
from collections.abc import Callable
from contextlib import AsyncExitStack
import json
import logging
import os
from pathlib import Path
import sys
import time

import anyio
from mcp.server.stdio import stdio_server

from socra_server.adapters.browser import launch_page
from socra_server.adapters.claude_code_agent import ClaudeCodeBackend
from socra_server.adapters.folder_dialog import pick_folder
from socra_server.adapters.pi_agent import PiBackend
from socra_server.adapters.preferences_file import PreferencesFile
from socra_server.adapters.transcript_store import TranscriptStore
from socra_server.agent_app import AgentApp
from socra_server.agent_registry import BackendRegistry
from socra_server.app import ExamApp, ModelLoader, PageChannel
from socra_server.entrypoints import http_server, mcp_tools, ws_server
from socra_server.ports import AgentBackend

LOG_DIR = Path(__file__).resolve().parents[2] / "logs"


def _ensure_streams(log_dir: Path = LOG_DIR) -> None:
    """Under pythonw (the desktop shortcut) there is no console: stdout and
    stderr are None, and a library writing to them (a progress bar, a print)
    would crash the server.  Send them to a log file instead."""
    if sys.stdout is not None and sys.stderr is not None:
        return
    log_dir.mkdir(parents=True, exist_ok=True)
    stream = open(log_dir / "socra-agent.log", "a", encoding="utf-8", buffering=1)
    if sys.stdout is None:
        sys.stdout = stream
    if sys.stderr is None:
        sys.stderr = stream


_ensure_streams()

# All logging to stderr — stdout is the JSON-RPC transport
logging.basicConfig(
    stream=sys.stderr,
    level=logging.DEBUG,
    format="%(name)s %(levelname)s %(message)s",
)
logger = logging.getLogger(__name__)


SERVER_PROBE_TIMEOUT_S = 0.5
# Agent mode stops after this long without an agent page, freeing the ports. A reload
# reconnects within a couple of seconds, so closing the page ends Socra soon after.
DEFAULT_AGENT_IDLE_S = 15.0
AGENT_IDLE_S = float(os.environ.get("SOCRA_AGENT_IDLE_S", str(DEFAULT_AGENT_IDLE_S)))
# A start that wins the port has just asked for a window, and the page takes a moment to
# connect. For this long that window counts as an agent page, so a second start pressed at
# the same moment does not open another one.
WINDOW_OPENING_GRACE_S = 30.0
SW_HIDE = 0
ALLOC_CONSOLE_MODE_NO_WINDOW = 2


def _alloc_windowless_console(kernel32) -> bool:
    """Windows 11 24H2 and later can create a console session with no window at all.
    Returns False when the call is missing (older Windows) or fails."""
    alloc = getattr(kernel32, "AllocConsoleWithOptions", None)
    if alloc is None:
        return False
    import ctypes
    from ctypes import wintypes

    class AllocConsoleOptions(ctypes.Structure):
        _fields_ = [("mode", ctypes.c_int), ("useShowWindow", wintypes.BOOL), ("showWindow", wintypes.WORD)]

    options = AllocConsoleOptions(ALLOC_CONSOLE_MODE_NO_WINDOW, False, 0)
    result = ctypes.c_int(0)
    return alloc(ctypes.byref(options), ctypes.byref(result)) == 0  # S_OK


def _hide_console_for_children(kernel32=None, user32=None, *, platform: str = sys.platform) -> None:
    """Under pythonw (the desktop shortcut) Socra has no console, so every console program it
    starts (Pi, the Claude CLI) would open a terminal window of its own, and closing that
    window would kill it. One windowless console, inherited by all of them, avoids both.

    AllocConsole is only a fallback: when Windows Terminal is the default terminal, it opens
    a Terminal window that ShowWindow cannot hide."""
    if platform != "win32":
        return
    if kernel32 is None or user32 is None:
        import ctypes

        kernel32, user32 = ctypes.windll.kernel32, ctypes.windll.user32
    if kernel32.GetConsoleWindow():
        return  # started from a terminal: leave it visible
    if _alloc_windowless_console(kernel32):
        return
    if kernel32.AllocConsole():
        window = kernel32.GetConsoleWindow()
        if window:
            user32.ShowWindow(window, SW_HIDE)


def agent_backends() -> list[AgentBackend]:
    """The agents the selector offers, in order; the first ready one is the default."""
    return [ClaudeCodeBackend(), PiBackend()]


def _build_apps(
    loop: asyncio.AbstractEventLoop, *, preferences: PreferencesFile | None = None
) -> tuple[ExamApp, AgentApp, ModelLoader]:
    """Wire exam and agent mode to one model loader; each page has its own channel."""
    prefs = PreferencesFile() if preferences is None else preferences
    loader = ModelLoader(preferences=prefs)
    loader.attach_loop(loop)
    exam = ExamApp(channel=PageChannel(), loader=loader)
    transcripts = TranscriptStore()
    transcripts.prune()
    agent = AgentApp(
        channel=PageChannel(),
        registry=BackendRegistry(agent_backends()),
        loader=loader,
        folder_picker=pick_folder,
        transcripts=transcripts,
    )
    mcp_tools.wire_app(exam)
    ws_server.wire_app(exam)
    ws_server.wire_agent_app(agent)
    return exam, agent, loader


async def server_running(host: str, port: int) -> bool:
    """True when something already listens on the page port (another Socra)."""
    try:
        _, writer = await asyncio.wait_for(
            asyncio.open_connection(host, port), timeout=SERVER_PROBE_TIMEOUT_S
        )
    except (OSError, TimeoutError):
        return False
    writer.close()
    try:
        await writer.wait_closed()
    except OSError:
        pass
    return True


async def _listen(stack: AsyncExitStack, open_server, port: int, name: str) -> int:
    """Bind ``port``, or a free one when another Socra (an agent-mode start or
    another MCP session) holds it, and return the port actually bound."""
    try:
        server = await stack.enter_async_context(open_server(port))
    except OSError as exc:
        logger.warning("%s cannot bind port %d (%s); using a free port", name, port, exc)
        server = await stack.enter_async_context(open_server(0))
    return server.sockets[0].getsockname()[1]


async def open_listeners(
    stack: AsyncExitStack,
    exam: ExamApp,
    *,
    ws_port: int | None = None,
    http_port: int | None = None,
) -> None:
    """Start this process's WebSocket and page servers and point the exam at them,
    so its page always connects back to this process (#26).

    A failure here only costs the page: the MCP tools keep running and report
    no_client with an error and no URL (the default one may be another
    session's page), instead of the whole server dying before the handshake."""
    ws_port = ws_server.WS_PORT if ws_port is None else ws_port
    http_port = http_server.HTTP_PORT if http_port is None else http_port
    try:
        bound_ws = await _listen(
            stack, lambda port: ws_server.serve_pages(port=port), ws_port, "WebSocket server"
        )
        bound_http = await _listen(
            stack, lambda port: http_server.serve_page(dist=exam.web_dist, port=port), http_port, "Page server"
        )
    except Exception:
        logger.exception("Exam page unavailable: could not start its servers")
        exam.page_url = None
        return
    exam.page_url = http_server.page_url(
        bound_http, None if bound_ws == ws_server.PAGE_DEFAULT_WS_PORT else bound_ws
    )
    logger.info("Exam page on %s", exam.page_url)


async def _idle_watch(
    channel, idle_s: float, poll_s: float = 1.0, on_poll: Callable[[], object] | None = None,
) -> None:
    """Return once no agent page has been connected for ``idle_s`` seconds.

    ``on_poll`` runs on every tick, so the caller sees a page that connected between two
    status requests."""
    idle = 0.0
    while idle < idle_s:
        await asyncio.sleep(poll_s)
        if on_poll is not None:
            on_poll()
        idle = 0.0 if channel.is_connected else idle + poll_s


async def _running_socra_status(host: str, port: int) -> dict | None:
    """What a Socra on the page port says at /api/status, or None when the listener is
    not Socra (it is silent, slow, or answers something else)."""
    try:
        async with asyncio.timeout(SERVER_PROBE_TIMEOUT_S * 4):
            reader, writer = await asyncio.open_connection(host, port)
            try:
                writer.write(f"GET {http_server.STATUS_PATH} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n".encode())
                await writer.drain()
                raw = await reader.read(4096)
            finally:
                writer.close()
    except (OSError, TimeoutError):
        return None
    head, _, body = raw.partition(b"\r\n\r\n")
    if not head.startswith(b"HTTP/1.1 200"):
        return None
    try:
        status = json.loads(body)
    except (ValueError, RecursionError):  # a stranger's body can nest too deep to decode
        return None
    return status if isinstance(status, dict) and status.get("app") == "socra" else None


async def _join_running_socra(launch: Callable[[str], None]) -> None:
    """The page port is taken: open a window only if it is Socra and has no agent page."""
    status = await _running_socra_status(http_server.HTTP_HOST, http_server.HTTP_PORT)
    if status is None:
        logger.warning(
            "Port %d is in use by something that is not Socra; not starting another server",
            http_server.HTTP_PORT,
        )
        return
    if status.get("agent_page"):
        logger.info("Socra is already running with an agent page; nothing to open")
        return
    logger.info("Socra is already running without an agent page; opening one")
    await asyncio.to_thread(launch, http_server.AGENT_PAGE_URL)


def _report_agent_page(agent: AgentApp) -> None:
    """Let /api/status say whether this process's agent page is open (the exam MCP server
    serves it too), so a shortcut pressed meanwhile does not open a second window."""
    http_server.wire_agent_page(lambda: agent.channel.is_connected)


class _AgentPageState:
    """What this start reports at /api/status: a page is open, or a window was just asked for.

    The grace only covers a window that has not connected yet. Once a page has connected, only
    a connected page counts: Socra exits at the idle limit after it is closed, and a shortcut
    pressed in the meantime must open a window instead of trusting a page that is gone."""

    def __init__(self) -> None:
        self.agent: AgentApp | None = None
        self._opening_until = time.monotonic() + WINDOW_OPENING_GRACE_S
        self._page_seen = False

    def observe(self) -> bool:
        """True while an agent page is connected; remembers that one has been."""
        if self.agent is not None and self.agent.channel.is_connected:
            self._page_seen = True
            return True
        return False

    def page_open(self) -> bool:
        if self.observe():
            return True
        return not self._page_seen and time.monotonic() < self._opening_until


async def _standalone(
    launch: Callable[[str], None] = launch_page,
    idle_s: float = AGENT_IDLE_S,
    poll_s: float = 1.0,
) -> None:
    """Agent-mode start: run HTTP + WebSocket without MCP, or join a running Socra.

    The page port is bound first, so two starts at the same moment cannot both
    win it: a bind failure means another process is listening, and /api/status
    tells whether that is Socra and whether it already has an agent page.

    It stops by itself once no agent page has been open for ``idle_s``, so it
    never keeps the ports an exam MCP server needs.
    """
    state = _AgentPageState()
    agent = ws_task = None
    bound = False
    try:
        async with http_server.serve_page() as server:
            bound = True
            # asyncio yields once after it starts serving, so a status request in that single turn
            # would still read the default (no page); wiring right away keeps that gap minimal.
            http_server.wire_agent_page(state.page_open)
            _, agent, loader = _build_apps(asyncio.get_running_loop())
            state.agent = agent
            loader.start()
            ws_task = asyncio.create_task(ws_server.serve_forever(), name="ws-server")
            await asyncio.to_thread(launch, http_server.AGENT_PAGE_URL)
            logger.info("Socra agent mode on %s", http_server.AGENT_PAGE_URL)
            serving = asyncio.create_task(server.serve_forever(), name="http-server")
            idle = asyncio.create_task(_idle_watch(agent.channel, idle_s, poll_s, on_poll=state.observe), name="idle-watch")
            await asyncio.wait({serving, idle}, return_when=asyncio.FIRST_COMPLETED)
            for task in (serving, idle):
                task.cancel()
            await asyncio.gather(serving, idle, return_exceptions=True)
            logger.info("No agent page for %.0f s; stopping agent mode", idle_s)
    except OSError as exc:
        if bound:
            raise
        logger.info("Page port %d is taken (%s); asking what is running there", http_server.HTTP_PORT, exc)
        await _join_running_socra(launch)
    finally:
        if ws_task is not None:
            ws_task.cancel()
            await asyncio.gather(ws_task, return_exceptions=True)
        if agent is not None:
            await agent.shutdown()


async def _amain(protocol_stdout) -> None:
    loop = asyncio.get_running_loop()

    exam, agent, loader = _build_apps(loop)

    # Build the MCP server
    mcp = mcp_tools.create_mcp()

    # Start model loading in background (non-blocking)
    loader.start()

    try:
        # Network listeners share the MCP loop; binding is immediate and model
        # loading never blocks them.
        async with AsyncExitStack() as listeners:
            await open_listeners(listeners, exam)
            _report_agent_page(agent)
            logger.debug("socra-server started; MCP handshake available immediately")

            # Run MCP over stdio (blocks until the client disconnects / process exits)
            # Keep the wire separate from fd 1: native speech libraries may print.
            async with stdio_server(stdout=anyio.wrap_file(protocol_stdout)) as (reader, writer):
                await mcp._mcp_server.run(
                    reader, writer, mcp._mcp_server.create_initialization_options()
                )
    finally:
        await agent.shutdown()


def main() -> None:
    """Console script entry point."""
    ws_server.setup_file_logging(ws_server.log_path())
    if len(sys.argv) > 1 and sys.argv[1] == "setup":
        from socra_server.setup import main as setup_main
        setup_main(sys.argv[2:])
        return
    if "--agent" in sys.argv[1:]:
        _hide_console_for_children()
        try:
            asyncio.run(_standalone())
        except KeyboardInterrupt:
            pass
        return
    sys.stdout.flush()
    with os.fdopen(os.dup(sys.stdout.fileno()), "w", encoding="utf-8") as protocol_stdout:
        # Redirect once for the process, not temporarily around worker threads:
        # a temporary redirect could divert concurrent JSON-RPC responses.
        os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
        if sys.platform == "win32":
            import ctypes
            import msvcrt

            ctypes.windll.kernel32.SetStdHandle(
                -11, ctypes.c_void_p(msvcrt.get_osfhandle(sys.stderr.fileno()))
            )
        asyncio.run(_amain(protocol_stdout))


if __name__ == "__main__":
    main()
