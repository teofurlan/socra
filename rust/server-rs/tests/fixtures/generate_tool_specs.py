"""Regenerates tool_specs.json: every Socra tool spec as Python defines it, and which specs each mode gets.

Run from the `server` directory with the server's interpreter (`;` separates paths on Windows,
`:` elsewhere):

    cd server && SOCRA_LANGUAGE=en PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_tool_specs.py

No description or schema depends on SOCRA_LANGUAGE (only the scene_guide handler does, and the
handler matrix pins that per language): running it with SOCRA_LANGUAGE=es writes the same bytes
(checked by hand when the fixture was made).

`schema_json` is the schema as compact JSON in key order (`separators=(",", ":")`), so the Rust
test compares bytes, not just values. Every value is produced by Python, never written by hand.
"""
import json
import pathlib

from socra_server.domain.modes import MODES
from socra_server.socra_tools import TOOL_SPECS, specs_for

out = {
    "specs": [
        {
            "id": spec.id,
            "description": spec.description,
            "schema_json": json.dumps(spec.schema, separators=(",", ":"), ensure_ascii=False),
        }
        for spec in TOOL_SPECS
    ],
    "specs_for": {key: [spec.id for spec in specs_for(mode)] for key, mode in MODES.items()},
}
target = pathlib.Path(__file__).with_name("tool_specs.json")
target.write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
print(f"wrote {target}")
