"""Validate the parent runner with a real, synthetic child process."""
import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("acceptance_runner", HERE / "run.py")
runner = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runner)


class RunnerTests(unittest.TestCase):
    def run_worker(self, *, status="passed", checks=None, exit_code=0):
        with tempfile.TemporaryDirectory(prefix="velune-runner-test-") as temporary:
            root = Path(temporary)
            cases = root / "cases"
            cases.mkdir()
            (cases / "synthetic.py").touch()
            bindings = root / "bindings"
            bindings.mkdir()
            (bindings / "libvelune_bindings.so").write_bytes(b"synthetic fingerprint only")
            result = {"case": "synthetic", "status": status, "checks": checks, "facts": {}}
            worker = root / "worker.py"
            worker.write_text(
                "import pathlib, sys\n"
                f"pathlib.Path(sys.argv[4]).write_text({json.dumps(result)!r})\n"
                f"raise SystemExit({exit_code})\n"
            )
            captured = io.StringIO()
            with (
                patch.object(runner, "__file__", str(worker)),
                patch.object(runner, "CASES", cases),
                patch.object(runner, "RESULTS", root / "results"),
                patch.object(sys, "argv", [str(HERE / "run.py"), "synthetic", "--bindings", str(bindings)]),
                contextlib.redirect_stdout(captured),
            ):
                code = runner.main()
            manifest, = (root / "results").glob("*/manifest.json")
            result = json.loads(manifest.read_text())["cases"][0]
            self.assertEqual(result, json.loads((manifest.parent / "synthetic.json").read_text()))
            return code, result, captured.getvalue()

    def test_nonzero_exit_overrides_passed_result(self):
        code, result, output = self.run_worker(checks={"saved": True}, exit_code=7)
        self.assertEqual(code, 1)
        self.assertEqual(result["status"], "failed")
        self.assertIn("worker exited with 7", result["error"])
        self.assertIn("FAIL synthetic", output)

    def test_pass_requires_successful_checks(self):
        for checks in (None, {}, {"saved": False}):
            with self.subTest(checks=checks):
                code, result, output = self.run_worker(checks=checks)
                self.assertEqual(code, 1)
                self.assertEqual(result["status"], "failed")
                self.assertIn("FAIL synthetic", output)

    def test_pass_and_skip_keep_their_status(self):
        for status, checks in (("passed", {"saved": True}), ("skipped", {})):
            with self.subTest(status=status):
                code, result, _ = self.run_worker(status=status, checks=checks)
                self.assertEqual(code, 0)
                self.assertEqual(result["status"], status)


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
