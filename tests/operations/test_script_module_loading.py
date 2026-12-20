"""Scripts that load a sibling script as a module must register it first.

Python 3.14's dataclasses (and typing introspection) resolve string
annotations through sys.modules[cls.__module__]. A module executed with
loader.exec_module() without being in sys.modules makes any @dataclass in it
fail with "'NoneType' object has no attribute '__dict__'", which broke
`make docker-up` on Debian's Python 3.14 when plurxd-variant loaded
validate-docker-startup-budget.
"""

from __future__ import annotations

import ast
import importlib.machinery
import importlib.util
from pathlib import Path
import sys
import unittest


ROOT = Path(__file__).resolve().parents[2]


def python_scripts() -> list[Path]:
    found = []
    for directory in ("scripts", "deploy"):
        for path in sorted((ROOT / directory).rglob("*")):
            if not path.is_file() or "__pycache__" in path.parts:
                continue
            try:
                text = path.read_text()
            except (UnicodeDecodeError, OSError):
                continue
            if path.suffix == ".py" or text.startswith("#!/usr/bin/env python3"):
                if "exec_module(" in text:
                    found.append(path)
    return found


def unregistered_exec_modules(path: Path) -> list[int]:
    """Line numbers of `loader.exec_module(name)` not preceded by sys.modules registration."""
    tree = ast.parse(path.read_text(), filename=str(path))
    problems = []
    for node in ast.walk(tree):
        body = getattr(node, "body", None)
        if not isinstance(body, list):
            continue
        for index, statement in enumerate(body):
            if not (
                isinstance(statement, ast.Expr)
                and isinstance(statement.value, ast.Call)
                and isinstance(statement.value.func, ast.Attribute)
                and statement.value.func.attr == "exec_module"
                and ast.unparse(statement.value.func.value).endswith("loader")
            ):
                continue
            previous = body[index - 1] if index else None
            registered = (
                isinstance(previous, ast.Assign)
                and len(previous.targets) == 1
                and isinstance(previous.targets[0], ast.Subscript)
                and ast.unparse(previous.targets[0].value) == "sys.modules"
            )
            if not registered:
                problems.append(statement.lineno)
    return problems


def imports_sys_at_module_scope(path: Path) -> bool:
    tree = ast.parse(path.read_text(), filename=str(path))
    return any(
        isinstance(node, ast.Import) and any(alias.name == "sys" and alias.asname is None for alias in node.names)
        for node in tree.body
    )


class ScriptModuleLoadingTests(unittest.TestCase):
    def test_every_loaded_script_is_registered_before_exec(self) -> None:
        problems = {
            str(path.relative_to(ROOT)): lines
            for path in python_scripts()
            if (lines := unregistered_exec_modules(path))
        }
        self.assertEqual(problems, {}, "register the module in sys.modules before loader.exec_module()")

    def test_every_loading_script_imports_sys_at_module_scope(self) -> None:
        missing = [str(path.relative_to(ROOT)) for path in python_scripts() if not imports_sys_at_module_scope(path)]
        self.assertEqual(missing, [], "these scripts register modules in sys.modules but never import sys at module scope")

    def test_variant_loads_startup_budget(self) -> None:
        loader = importlib.machinery.SourceFileLoader("plurxd_variant_under_test", str(ROOT / "scripts/plurxd-variant"))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        sys.modules[module.__name__] = module
        try:
            loader.exec_module(module)
            budget = module.budget_module()
        finally:
            sys.modules.pop(module.__name__, None)
            sys.modules.pop("validate_docker_startup_budget", None)
        self.assertTrue(hasattr(budget, "main"))


if __name__ == "__main__":
    unittest.main()
