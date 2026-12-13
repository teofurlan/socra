"""Standalone agent start and the native folder dialog, without real windows."""
from __future__ import annotations

import asyncio
import contextlib
import logging
import sys
import types

import pytest

from socra_server import __main__ as main_mod
from socra_server.adapters import folder_dialog
from socra_server.adapters.preferences_file import PreferencesFile
from socra_server.entrypoints import http_server
from socra_server.entrypoints.http_server import AGENT_PAGE_URL, PAGE_URL
from tests.conftest import free_ports

_serve_page = http_server.serve_page  # the fixtures below replace the module attribute


async def test_server_running_detects_a_listening_port():
    server = await asyncio.start_server(lambda r, w: w.close(), "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    try:
        assert await main_mod.server_running("127.0.0.1", port)
    finally:
        server.close()
        await server.wait_closed()

    assert not await main_mod.server_running("127.0.0.1", port)


class _Channel:
    def __init__(self, connected: bool) -> None:
        self.is_connected = connected


class _FakeAgent:
    def __init__(self, connected: bool = False) -> None:
        self.channel = _Channel(connected)

    async def shutdown(self) -> None:
        pass


class _FakeLoader:
    def start(self) -> None:
        pass


@pytest.fixture
def page_port(monkeypatch, tmp_path):
    """Point the standalone start at an isolated HTTP port and an empty build."""
    (tmp_path / "index.html").write_text("<html></html>")
    (port,) = free_ports(1)
    monkeypatch.setattr(http_server, "HTTP_PORT", port)
    monkeypatch.setattr(
        http_server, "serve_page", lambda: _serve_page(dist=tmp_path, port=port, preferences=PreferencesFile(tmp_path / "p.json"))
    )
    return port


@pytest.fixture
def standalone_started(monkeypatch):
    """Replace the apps and the WebSocket server; record how many servers started."""
    started: list[str] = []

    def build(loop):
        started.append("apps")
        return None, _FakeAgent(), _FakeLoader()

    async def ws_forever():
        await asyncio.Future()

    monkeypatch.setattr(main_mod, "_build_apps", build)
    monkeypatch.setattr(main_mod.ws_server, "serve_forever", ws_forever)
    return started


@contextlib.asynccontextmanager
async def _running_socra(port: int, tmp_path, *, agent_page: bool):
    """A real page server standing in for another Socra, with or without an open agent page."""
    (tmp_path / "index.html").write_text("<html></html>")
    http_server.wire_agent_page(lambda: agent_page)
    async with _serve_page(dist=tmp_path, port=port, preferences=PreferencesFile(tmp_path / "p.json")):
        yield


async def test_standalone_opens_no_window_when_socra_runs_with_an_agent_page(page_port, standalone_started, tmp_path):
    opened: list[str] = []

    async with _running_socra(page_port, tmp_path, agent_page=True):
        await main_mod._standalone(launch=opened.append)

    assert opened == []
    assert standalone_started == []


async def test_standalone_opens_one_window_when_socra_runs_without_an_agent_page(page_port, standalone_started, tmp_path):
    opened: list[str] = []

    async with _running_socra(page_port, tmp_path, agent_page=False):
        await main_mod._standalone(launch=opened.append)

    assert opened == [AGENT_PAGE_URL]
    assert standalone_started == []


@pytest.mark.parametrize(
    "reply",
    [
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi",
        b"HTTP/1.1 200 OK\r\n\r\n" + b'{"app": "other", "agent_page": true}',
        b"HTTP/1.1 200 OK\r\n\r\n" + b"[" * 4000,  # json.loads raises RecursionError, not ValueError
        b"not http at all",
        b"",
    ],
)
async def test_standalone_leaves_a_foreign_listener_alone(page_port, standalone_started, reply, caplog):
    opened: list[str] = []

    async def foreign(reader, writer):
        await reader.read(1024)
        writer.write(reply)
        await writer.drain()
        writer.close()

    server = await asyncio.start_server(foreign, "127.0.0.1", page_port)
    try:
        with caplog.at_level(logging.WARNING):
            await main_mod._standalone(launch=opened.append)
    finally:
        server.close()
        await server.wait_closed()

    assert opened == []
    assert standalone_started == []
    assert "not Socra" in caplog.text


async def test_a_json_body_too_deep_to_decode_is_not_socra(page_port, standalone_started, monkeypatch, caplog):
    # Python 3.12 raises RecursionError for a deeply nested body and 3.14 does not, so the
    # decoder failure is forced instead of depending on the interpreter (CI runs 3.12).
    def too_deep(body):
        raise RecursionError("maximum recursion depth exceeded while decoding a JSON array")

    monkeypatch.setattr(main_mod.json, "loads", too_deep)

    async def foreign(reader, writer):
        await reader.read(1024)
        writer.write(b'HTTP/1.1 200 OK\r\n\r\n{"app": "socra"}')
        await writer.drain()
        writer.close()

    opened: list[str] = []
    server = await asyncio.start_server(foreign, "127.0.0.1", page_port)
    try:
        with caplog.at_level(logging.WARNING):
            await main_mod._standalone(launch=opened.append)
    finally:
        server.close()
        await server.wait_closed()

    assert opened == []
    assert standalone_started == []
    assert "not Socra" in caplog.text


async def test_standalone_leaves_a_silent_listener_alone(page_port, standalone_started, monkeypatch, caplog):
    monkeypatch.setattr(main_mod, "SERVER_PROBE_TIMEOUT_S", 0.05)
    release = asyncio.Event()

    async def silent(reader, writer):
        await release.wait()  # accepts the connection and never answers
        writer.close()

    opened: list[str] = []
    server = await asyncio.start_server(silent, "127.0.0.1", page_port)
    try:
        with caplog.at_level(logging.WARNING):
            await main_mod._standalone(launch=opened.append)
    finally:
        release.set()
        server.close()
        await server.wait_closed()

    assert opened == []
    assert standalone_started == []
    assert "not Socra" in caplog.text


async def test_standalone_starts_normally_when_the_port_is_free_after_a_crash(page_port, standalone_started):
    opened: list[str] = []

    await main_mod._standalone(launch=opened.append, idle_s=0.05, poll_s=0.01)

    assert opened == [AGENT_PAGE_URL]
    assert standalone_started == ["apps"]


async def test_two_simultaneous_starts_leave_one_server_and_one_window(page_port, standalone_started):
    opened: list[str] = []

    await asyncio.wait_for(
        asyncio.gather(
            main_mod._standalone(launch=opened.append, idle_s=0.5, poll_s=0.05),
            main_mod._standalone(launch=opened.append, idle_s=0.5, poll_s=0.05),
        ),
        timeout=10,
    )

    assert standalone_started == ["apps"]
    assert opened == [AGENT_PAGE_URL]


async def test_a_second_start_after_the_window_never_connected_opens_another(page_port, standalone_started, tmp_path, monkeypatch):
    # The grace period for a window that is still opening is bounded: a page that never
    # connects must not make the shortcut do nothing forever.
    monkeypatch.setattr(main_mod, "WINDOW_OPENING_GRACE_S", 0.0)
    opened: list[str] = []

    async def first():
        await main_mod._standalone(launch=opened.append, idle_s=0.4, poll_s=0.05)

    task = asyncio.create_task(first())
    await asyncio.sleep(0.15)
    await main_mod._standalone(launch=opened.append, idle_s=0.4, poll_s=0.05)
    await task

    assert opened == [AGENT_PAGE_URL, AGENT_PAGE_URL]
    assert standalone_started == ["apps"]


def test_the_opening_grace_ends_once_a_page_has_connected_and_dropped():
    # The grace is for a window that has not connected yet. After a page connected and was
    # closed, Socra exits at the idle limit (15 s, shorter than the grace): a shortcut pressed
    # meanwhile must open a window, not trust a page that is gone.
    state = main_mod._AgentPageState()
    state.agent = _FakeAgent(connected=True)
    assert state.page_open()

    state.agent.channel.is_connected = False

    assert not state.page_open()


async def test_the_idle_watch_lets_the_start_observe_the_page_each_tick():
    ticks: list[bool] = []

    await main_mod._idle_watch(_Channel(connected=False), 0.03, 0.01, on_poll=lambda: ticks.append(True))

    assert ticks, "on_poll was never called"


def test_agent_page_url_selects_agent_mode():
    assert AGENT_PAGE_URL == f"{PAGE_URL}?mode=agent"


def _fake_tkinter(monkeypatch, chosen: str):
    calls: dict = {}

    class FakeTk:
        def withdraw(self):
            calls["withdrawn"] = True

        def attributes(self, *args):
            calls["attributes"] = args

        def destroy(self):
            calls["destroyed"] = True

    def askdirectory(**kwargs):
        calls["kwargs"] = kwargs
        return chosen

    tk = types.ModuleType("tkinter")
    tk.Tk = FakeTk
    dialog = types.ModuleType("tkinter.filedialog")
    dialog.askdirectory = askdirectory
    tk.filedialog = dialog
    monkeypatch.setitem(sys.modules, "tkinter", tk)
    monkeypatch.setitem(sys.modules, "tkinter.filedialog", dialog)
    return calls


def test_folder_dialog_returns_a_native_path_on_top_of_other_windows(monkeypatch, tmp_path):
    calls = _fake_tkinter(monkeypatch, tmp_path.as_posix())

    assert folder_dialog.pick_folder() == str(tmp_path)
    assert calls["attributes"] == ("-topmost", True)
    assert calls["kwargs"]["mustexist"] is True
    assert calls["destroyed"]


@pytest.mark.parametrize("chosen", ["", ()])
def test_folder_dialog_cancel_returns_none(monkeypatch, chosen):
    calls = _fake_tkinter(monkeypatch, chosen)

    assert folder_dialog.pick_folder() is None
    assert calls["destroyed"]


def test_an_mcp_hosted_socra_reports_its_agent_page_at_status(monkeypatch):
    # An exam MCP server also serves the agent page; without this the shortcut would see
    # "no agent page" there and open a second window every time it is pressed.
    monkeypatch.setattr(http_server, "_agent_page_connected", lambda: False)
    agent = _FakeAgent(connected=False)

    main_mod._report_agent_page(agent)
    assert http_server._status("GET")[1] == b'{"app": "socra", "agent_page": false}'

    agent.channel.is_connected = True
    assert http_server._status("GET")[1] == b'{"app": "socra", "agent_page": true}'
