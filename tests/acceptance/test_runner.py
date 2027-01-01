from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("acceptance_runner", HERE / "run.py")
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class RunnerTests(unittest.TestCase):
    def run_worker(self, payload: str | None, exit_code: int = 0):
        with tempfile.TemporaryDirectory(prefix="velune-runner-test-") as temporary:
            root = Path(temporary)
            cases = root / "cases"
            cases.mkdir()
            (cases / "synthetic.py").write_text("REQUIRES = ()\n")
            bindings = root / "bindings"
            bindings.mkdir()
            (bindings / "libvelune_bindings.so").write_bytes(b"not loaded by the synthetic worker")
            resources = root / "resources"
            resources.mkdir()
            worker = root / "worker.py"
            write = f"pathlib.Path(sys.argv[4]).write_text({payload!r})\n" if payload is not None else ""
            worker.write_text(f"import pathlib, sys\n{write}sys.exit({exit_code})\n")
            output = io.StringIO()
            with patch.object(runner, "__file__", str(worker)), \
                    patch.object(runner, "CASES", cases), \
                    patch.object(runner, "RESULTS", root / "results"), \
                    patch.object(sys, "argv", [str(HERE / "run.py"), "synthetic", "--bindings", str(bindings),
                                               "--resources", str(resources)]), \
                    contextlib.redirect_stdout(output):
                status = runner.main()
            manifests = list((root / "results").glob("*/manifest.json"))
            self.assertEqual(len(manifests), 1, output.getvalue())
            manifest = json.loads(manifests[0].read_text())
            normalized = json.loads((manifests[0].parent / "synthetic.json").read_text())
            self.assertEqual(manifest["cases"][0], normalized)
            return status, manifest["cases"][0], output.getvalue()

    def test_worker_exit_is_required_even_after_a_passed_result(self):
        valid = {"case": "synthetic", "status": "passed", "checks": {"saved": True}, "facts": {}}
        status, result, output = self.run_worker(json.dumps(valid), exit_code=7)
        self.assertEqual(status, 1, output)
        self.assertEqual(result["status"], "failed")
        self.assertEqual(result["worker_returncode"], 7)
        self.assertIn("worker exited with 7", result["error"])
        self.assertIn("FAIL synthetic", output)

    def test_unreadable_worker_results_still_publish_failures(self):
        valid = {"case": "synthetic", "status": "passed", "checks": {"saved": True}, "facts": {}}
        schema_error = "expected a case result with a known status and check records"
        cases = [
            (None, "no result"),
            ("{broken", "invalid result"),
            ("[]", schema_error),
            (json.dumps({**valid, "status": "unknown"}), schema_error),
            (json.dumps({**valid, "case": "different"}), schema_error),
            (json.dumps({**valid, "facts": []}), schema_error),
            (json.dumps({**valid, "checks": []}), schema_error),
            (json.dumps({key: value for key, value in valid.items() if key != "checks"}), schema_error),
            (json.dumps({**valid, "checks": {}}), "requires recorded successful checks"),
            (json.dumps({**valid, "checks": {"saved": False}}), "requires recorded successful checks"),
        ]
        with tempfile.TemporaryDirectory(prefix="velune-worker-results-") as temporary:
            path = Path(temporary) / "synthetic.json"
            for payload, diagnosis in cases:
                with self.subTest(payload=payload):
                    if payload is not None:
                        path.write_text(payload)
                    result = runner.worker_result("synthetic", path, 0, path.with_suffix(".log"))
                    self.assertEqual(result["status"], "failed")
                    self.assertIn(diagnosis, result["error"])
                    self.assertEqual(json.loads(path.read_text()), result)

    def test_case_failure_is_required_even_after_a_successful_worker_exit(self):
        failed = {"case": "synthetic", "status": "failed", "facts": {},
                  "checks": {}, "error": "target invariant failed"}
        status, result, output = self.run_worker(json.dumps(failed))
        self.assertEqual(status, 1, output)
        self.assertEqual(result["status"], "failed")
        self.assertIn("target invariant failed", result["error"])


class ProvenanceTests(unittest.TestCase):
    def test_existing_generation_receipt_rejects_a_partially_replaced_pair(self):
        sys.path.insert(0, str(HERE))
        from velune_acceptance import provenance

        with tempfile.TemporaryDirectory(prefix="velune-pair-test-") as temporary:
            directory = Path(temporary)
            library, module = directory / "libvelune_bindings.so", directory / "velune_bindings.py"
            library.write_bytes(b"original library")
            module.write_bytes(b"original generated module")
            receipt = {"inputs": {"library": hashlib.sha256(b"original library").hexdigest()},
                       "files": {module.name: hashlib.sha256(b"original generated module").hexdigest()}}
            (directory / ".velune-bindings.json").write_text(json.dumps(receipt))
            self.assertIsNotNone(provenance.generation_receipt(directory, library, {module.name: {}}))
            for changed in (library, module):
                with self.subTest(changed=changed.name):
                    original = changed.read_bytes()
                    changed.write_bytes(b"replacement from a different build")
                    with self.assertRaisesRegex(ValueError, "receipt does not match"):
                        provenance.generation_receipt(directory, library, {module.name: {}})
                    changed.write_bytes(original)

    def test_inputs_distinguish_bindings_helpers_and_case_source(self):
        sys.path.insert(0, str(HERE))
        from velune_acceptance import provenance

        with tempfile.TemporaryDirectory(prefix="velune-inputs-test-") as temporary:
            root = Path(temporary)
            bindings, resources, source = (root / name for name in ("bindings", "resources", "source"))
            for path in (bindings, resources, source / "cases", source / "velune_acceptance"):
                path.mkdir(parents=True)
            (bindings / "libvelune_bindings.so").write_bytes(b"synthetic-library")
            module = bindings / "velune_bindings.py"
            module.write_text("old generated module")
            helper = root / "actual-helper.py"
            helper.write_text("old helper")
            (resources / "helper.py").symlink_to(helper)
            (source / "run.py").write_text("synthetic runner")
            case = source / "cases" / "example.py"
            case.write_text("old case")
            before = provenance.capture(bindings, resources, source)
            self.assertEqual(before["resources"]["mode"], "explicit")
            self.assertEqual(before["resources"]["entries"]["bundle"]["path"], str(resources.resolve()))
            self.assertEqual(before["bindings"]["python_modules"]["velune_bindings.py"]["path"], str(module.resolve()))
            for changed, group in [(module, "bindings"), (helper, "resources"), (case, "acceptance")]:
                with self.subTest(group=group):
                    changed.write_text("changed input")
                    after = provenance.capture(bindings, resources, source)
                    self.assertNotEqual(before[group], after[group])
                    for other in {"bindings", "resources", "acceptance"} - {group}:
                        self.assertEqual(before[other], after[other])
                    before = after


class SuiteReceiptTests(unittest.TestCase):
    def test_each_selected_case_has_one_receipt(self):
        for directory_mode in (0o700, 0o500):
            with self.subTest(directory_mode=oct(directory_mode)), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                cases, bindings, resources, work = (root / name for name in ("cases", "bindings", "resources", "work"))
                for directory in (cases, bindings, resources, work):
                    directory.mkdir()
                selected = ["zeta", "alpha", "zeta"]
                for name in set(selected):
                    (cases / f"{name}.py").touch()
                (bindings / "libvelune_bindings.so").write_bytes(b"synthetic fingerprint only")
                worker = root / "worker.py"
                worker.write_text(
                    "import json, sys\n"
                    "from pathlib import Path\n"
                    "name, receipt = sys.argv[2], Path(sys.argv[4])\n"
                    "if receipt.exists():\n"
                    "    print(f'repeated {name}')\n"
                    "    sys.exit(0)\n"
                    "directory = Path(sys.argv[5]) / 'worker-state'\n"
                    "directory.mkdir()\n"
                    "(directory / 'state').touch()\n"
                    f"directory.chmod({directory_mode})\n"
                    "receipt.write_text(json.dumps(dict(case=name, status='passed', checks={'ran': True}, facts={})))\n"
                    "print(f'ran {name}')\n"
                )
                output = io.StringIO()
                args = [str(HERE / "run.py"), *selected, "--bindings", str(bindings), "--resources", str(resources)]
                with (
                    patch.object(runner, "__file__", str(worker)),
                    patch.object(runner, "CASES", cases),
                    patch.object(runner, "RESULTS", root / "results"),
                    patch.object(tempfile, "tempdir", str(work)),
                    patch.object(sys, "argv", args),
                    contextlib.redirect_stdout(output),
                ):
                    self.assertEqual(runner.main(), 0, output.getvalue())
                manifest, = (root / "results").glob("*/manifest.json")
                receipts = json.loads(manifest.read_text())["cases"]
                self.assertEqual([case["case"] for case in receipts], ["zeta", "alpha"])
                for receipt in receipts:
                    name = receipt["case"]
                    self.assertEqual(receipt, json.loads((manifest.parent / f"{name}.json").read_text()))
                    self.assertEqual((manifest.parent / f"{name}.log").read_text(), f"ran {name}\n")
                    self.assertEqual(receipt["checks"], {"ran": True})
                self.assertEqual(list(work.iterdir()), [])


class RunnerEntryPointTests(unittest.TestCase):
    def test_default_rejects_old_native_source_and_explicit_bindings_can_compare(self):
        payload = {"case": "synthetic", "status": "passed", "checks": {"ran": True}, "facts": {}}
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cases, bindings, resources = (root / name for name in ("cases", "bindings", "resources"))
            for directory in cases, bindings, resources:
                directory.mkdir()
            (cases / "synthetic.py").touch()
            library = bindings / "libvelune_bindings.so"
            module = bindings / "velune_bindings.py"
            library.write_bytes(b"synthetic library")
            module.write_text("synthetic module")
            receipt = {"inputs": {"library": hashlib.sha256(library.read_bytes()).hexdigest()},
                       "files": {module.name: hashlib.sha256(module.read_bytes()).hexdigest()},
                       "native_source": {"identity": "built"}}
            (bindings / ".velune-bindings.json").write_text(json.dumps(receipt))
            worker = root / "worker.py"
            worker.write_text(f"import pathlib, sys\npathlib.Path(sys.argv[4]).write_text({json.dumps(payload)!r})\n")
            args = [str(HERE / "run.py"), "synthetic", "--resources", str(resources)]
            stderr = io.StringIO()
            with (patch.object(runner, "__file__", str(worker)),
                  patch.object(runner, "CASES", cases),
                  patch.object(runner, "RESULTS", root / "results"),
                  patch.object(runner, "DEFAULT_BINDINGS", bindings),
                  patch.object(runner, "native_source", return_value='{"identity": "edited"}') as native_source,
                  contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(stderr)):
                with patch.object(sys, "argv", args), self.assertRaises(SystemExit) as error:
                    runner.main()
                self.assertEqual(error.exception.code, 2)
                self.assertIn("bindings are stale", stderr.getvalue())
                self.assertFalse((root / "results").exists())
                with patch.object(sys, "argv", [*args, "--bindings", str(bindings)]):
                    self.assertEqual(runner.main(), 0)
                native_source.assert_called_once_with()
                native_source.return_value = '{"identity": "built"}'
                with patch.object(sys, "argv", args):
                    self.assertEqual(runner.main(), 0)

    def test_unsupported_python_exits_before_build(self):
        stderr = io.StringIO()
        with (
            patch.object(sys, "version_info", (3, 9, 6)),
            patch.object(sys, "argv", [str(HERE / "run.py"), "--build"]),
            patch.object(runner, "build", side_effect=AssertionError("build started")) as build,
            contextlib.redirect_stderr(stderr),
            self.assertRaises(SystemExit) as error,
        ):
            runner.main()
        self.assertEqual(error.exception.code, 2)
        self.assertIn("requires Python 3.11 or newer", stderr.getvalue())
        build.assert_not_called()


if __name__ == "__main__":
    unittest.main()
