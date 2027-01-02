"""An isolated checkout for build-receipt and entry-point tests."""
import importlib.util
import tempfile
import unittest
from pathlib import Path

from admission_eval_fixture import inject_samples

spec = importlib.util.spec_from_file_location('support', Path(__file__).with_name('build-support.py'))
support = importlib.util.module_from_spec(spec)
spec.loader.exec_module(support)


class BuildSupportFixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='velune-build-support-')
        self.root = Path(self.temporary.name)

    def tearDown(self):
        self.temporary.cleanup()

    def copy_build_scripts(self, *extra):
        scripts = self.root / "scripts"
        scripts.mkdir()
        for name in ("build-support.py", "bindgen_cache.py", "build_files.py", "build_gate.py", "build_lock.py",
                     "build_inputs.py", "build_queue.py", "build_targets.py", "build_request.py", "build_source.py", "input_monitor.py", "macos_preflight.py",
                     "build_stages.py", "host_admission.py", "admission_policy.py", "admission_state.py", "macos_native_cache.py", "process_identity.py", "process_tree.py", "remote_android.py", "remote_apple.py", "remote_apple_worker.py", "remote_build_worker.py", "build_tree.py", "apple_link_inputs.py", "remote_build.py", "remote_cargo.py",
                     "version.py", "disk_footprint.py", "macos_build.py", "macos_identity.py",
                     "macos_slots.py", "macos_signing.py", *extra):
            (scripts / name).write_bytes((Path(support.__file__).parent / name).read_bytes())
        inject_samples(scripts)
        return scripts
