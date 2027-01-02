"""An isolated checkout for build-receipt and entry-point tests."""
import ast
import importlib.util
import tempfile
import unittest
from pathlib import Path

from admission_eval_fixture import inject_samples

spec = importlib.util.spec_from_file_location('support', Path(__file__).with_name('build-support.py'))
support = importlib.util.module_from_spec(spec)
spec.loader.exec_module(support)


def imported_scripts(entry):
    """The entry point and every sibling script it imports, so a new import cannot be missing from the isolated copy."""
    directory = Path(__file__).parent
    found, pending = set(), [entry]
    while pending:
        name = pending.pop()
        # Without build_disk.py an isolated run fails instead of reclaiming real worktrees.
        if name in found or name == "build_disk.py" or not (directory / name).is_file():
            continue
        found.add(name)
        for node in ast.walk(ast.parse((directory / name).read_text())):
            if isinstance(node, ast.Import):
                pending += [f"{alias.name}.py" for alias in node.names]
            elif isinstance(node, ast.ImportFrom) and node.module:
                pending.append(f"{node.module}.py")
    return sorted(found)


class BuildSupportFixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='velune-build-support-')
        self.root = Path(self.temporary.name)

    def tearDown(self):
        self.temporary.cleanup()

    def copy_build_scripts(self, *extra):
        scripts = self.root / "scripts"
        scripts.mkdir()
        for name in (*imported_scripts("build-support.py"), *extra):
            (scripts / name).write_bytes((Path(support.__file__).parent / name).read_bytes())
        inject_samples(scripts)
        return scripts
