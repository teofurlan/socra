"""The domain layer imports only the standard library and ``socra_server.domain``."""
from __future__ import annotations

import ast
import sys
from pathlib import Path

import pytest

import socra_server.domain as domain_package

DOMAIN_DIR = Path(domain_package.__file__).parent
MODULES = sorted(DOMAIN_DIR.glob("*.py"))


def _imported_modules(path: Path) -> list[tuple[str, int]]:
    found: list[tuple[str, int]] = []
    for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
        if isinstance(node, ast.Import):
            found += [(alias.name, node.lineno) for alias in node.names]
        elif isinstance(node, ast.ImportFrom):
            if node.level:  # a relative import stays inside the domain package
                continue
            found.append((node.module or "", node.lineno))
    return found


def _allowed(module: str) -> bool:
    top = module.split(".")[0]
    return top in sys.stdlib_module_names or module == "socra_server.domain" or module.startswith("socra_server.domain.")


def test_the_domain_package_has_modules_to_check():
    assert any(path.name == "spaced_repetition.py" for path in MODULES)


@pytest.mark.parametrize("path", MODULES, ids=lambda path: path.name)
def test_a_domain_module_imports_only_the_standard_library_and_the_domain(path):
    outside = [f"{module} (line {line})" for module, line in _imported_modules(path) if not _allowed(module)]

    assert outside == []
