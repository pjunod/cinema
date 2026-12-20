"""Scripts that load a sibling script as a module must register it first.

dataclasses (and typing introspection) resolve string annotations through
sys.modules[cls.__module__]. Depending on the Python version, a module run
with exec_module() without being in sys.modules makes any @dataclass in it
fail: paperwork hit it on 3.12, and `make docker-up` hit it on Debian's 3.14
("'NoneType' object has no attribute '__dict__'") when plurxd-variant loaded
validate-docker-startup-budget. The guard is static so it holds on every
Python CI runs.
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
                text = path.read_text(encoding="utf-8")
            except (UnicodeDecodeError, OSError):
                continue
            if path.suffix == ".py" or (text.startswith("#!") and "python3" in text.split("\n", 1)[0]):
                if "exec_module(" in text:
                    found.append(path)
    return found


def unregistered_exec_modules(path: Path) -> list[int]:
    """Line numbers of `<loader>.exec_module(module)` not directly preceded by `sys.modules[...] = module`."""
    tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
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
                and len(statement.value.args) == 1
            ):
                continue
            module = ast.unparse(statement.value.args[0])
            previous = body[index - 1] if index else None
            registered = (
                isinstance(previous, ast.Assign)
                and len(previous.targets) == 1
                and isinstance(previous.targets[0], ast.Subscript)
                and ast.unparse(previous.targets[0].value) == "sys.modules"
                and ast.unparse(previous.value) == module
            )
            if not registered:
                problems.append(statement.lineno)
    return problems


def imports_sys_at_module_scope(path: Path) -> bool:
    tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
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

    def test_nothing_uses_the_removed_load_module_api(self) -> None:
        # SourceFileLoader.load_module() is gone in Python 3.15; use
        # module_from_spec + sys.modules registration + exec_module instead.
        users = []
        for directory in ("scripts", "deploy", "tests", "tools", "clients"):
            for path in sorted((ROOT / directory).rglob("*")):
                if not path.is_file() or "__pycache__" in path.parts or path == Path(__file__).resolve():
                    continue
                try:
                    text = path.read_text(encoding="utf-8")
                except (UnicodeDecodeError, OSError):
                    continue
                if ").load_module(" in text:
                    users.append(str(path.relative_to(ROOT)))
        self.assertEqual(users, [], "replace load_module() with module_from_spec + exec_module")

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
