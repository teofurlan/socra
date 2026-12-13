"""GET /api/status tells a second start that this port is Socra and whether a page is open."""
from __future__ import annotations

import asyncio
import json

import pytest

from socra_server.adapters.preferences_file import PreferencesFile
from socra_server.entrypoints import http_server


@pytest.fixture(autouse=True)
def _reset_status_probe():
    yield
    http_server.wire_agent_page(lambda: False)


async def _request(port: int, method: str = "GET", path: str = "/api/status") -> tuple[str, dict[str, str], bytes]:
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(f"{method} {path} HTTP/1.1\r\nHost: localhost\r\n\r\n".encode())
    await writer.drain()
    raw = await reader.read()
    writer.close()
    head, _, body = raw.partition(b"\r\n\r\n")
    status_line, *fields = head.decode().split("\r\n")
    headers = {k.lower(): v.strip() for k, _, v in (f.partition(":") for f in fields)}
    return status_line, headers, body


async def _serve(tmp_path):
    (tmp_path / "index.html").write_text("<html></html>")
    return http_server.serve_page(dist=tmp_path, port=0, preferences=PreferencesFile(tmp_path / "prefs.json"))


async def test_status_identifies_socra_and_reports_no_agent_page_by_default(tmp_path):
    async with await _serve(tmp_path) as server:
        port = server.sockets[0].getsockname()[1]
        status, headers, body = await _request(port)

    assert status == "HTTP/1.1 200 OK"
    assert headers["content-type"] == "application/json"
    assert headers["cache-control"] == "no-store"
    assert json.loads(body) == {"app": "socra", "agent_page": False}


async def test_status_follows_the_injected_agent_page_state(tmp_path):
    connected = False
    http_server.wire_agent_page(lambda: connected)
    async with await _serve(tmp_path) as server:
        port = server.sockets[0].getsockname()[1]
        _, _, before = await _request(port)
        connected = True
        _, _, after = await _request(port)

    assert json.loads(before)["agent_page"] is False
    assert json.loads(after)["agent_page"] is True


async def test_status_rejects_writes_and_a_failing_probe_reads_as_no_page(tmp_path):
    def broken() -> bool:
        raise RuntimeError("channel gone")

    http_server.wire_agent_page(broken)
    async with await _serve(tmp_path) as server:
        port = server.sockets[0].getsockname()[1]
        post_status, _, _ = await _request(port, method="POST")
        _, _, body = await _request(port)

    assert post_status.startswith("HTTP/1.1 405")
    assert json.loads(body) == {"app": "socra", "agent_page": False}
