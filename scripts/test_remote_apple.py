"""Apple cross-build regression checks which need no compiler or Apple SDK."""
import importlib.util
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import apple_cross_cc
import apple_link_inputs
import macos_build
import remote_apple
import remote_apple_worker
from build_inputs import content_snapshot_identity, macos_native_snapshot
from remote_build import HostUnreachable, source_files


class AppleRemoteTests(unittest.TestCase):
    def test_development_route_uses_selected_remote_and_keeps_release_local(self):
        env = {remote_apple.ENABLE: "1"}
        with patch.object(remote_apple, "configured_hosts", return_value=("builder",)), \
                patch.object(remote_apple, "reachable_host", return_value="builder"), \
                patch.object(remote_apple, "toolchain_identity", return_value="toolchain"):
            remote_apple.prepare_environment(Path.cwd(), "dev", "development", env)
            self.assertEqual(env, {remote_apple.ENABLE: "1", remote_apple.HOST: "builder", remote_apple.IDENTITY: "toolchain"})
            remote_apple.prepare_environment(Path.cwd(), "release", "daily", env)
            self.assertEqual(env, {remote_apple.ENABLE: "1"})

    def test_default_route_does_not_contact_remote(self):
        env = {remote_apple.HOST: "stale", remote_apple.IDENTITY: "stale"}
        with patch.object(remote_apple, "configured_hosts") as hosts:
            remote_apple.prepare_environment(Path.cwd(), "dev", "development", env)
            hosts.assert_not_called()
        self.assertEqual(env, {})

    def test_outage_does_not_select_local_compilation(self):
        with patch.object(remote_apple, "configured_hosts", return_value=("builder",)), \
                patch.object(remote_apple, "reachable_host", side_effect=HostUnreachable("offline")):
            with self.assertRaises(HostUnreachable):
                remote_apple.prepare_environment(Path.cwd(), "dev", "development", {remote_apple.ENABLE: "1"})

    def test_remote_queue_finishes_before_mac_admission(self):
        # A build once held 4 GiB of Mac admission through a 29 minute remote queue.
        spec = importlib.util.spec_from_file_location("build_support_under_test", Path(__file__).with_name("build-support.py"))
        support = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(support)
        order = []

        def admit(*_args, **_kwargs):
            order.append("admit")
            raise ValueError("stop before launching")

        command = ["build-support.py", "run", "--platform", "macos", "--profile", "dev", "--purpose", "development",
                   "--reuse-macos-build", "--admit", "--", "true"]
        with patch.dict(support.os.environ, {remote_apple.ENABLE: "1"}), patch.object(support.sys, "argv", command), \
                patch.object(support, "reuse_probe", return_value=1), \
                patch.object(support.build_request, "queue_request_or_report", return_value=(None, None)), \
                patch.object(support.build_gate, "admit", side_effect=admit), \
                patch.object(remote_apple, "prefetch", side_effect=lambda: order.append("remote")):
            for name in ("VELUNE_ADMISSION_LEASE", "CI"):
                support.os.environ.pop(name, None)
            support.main()
        self.assertEqual(order, ["remote", "admit"])

    def test_admitted_build_does_not_need_the_remote_again(self):
        # Products were already on the Mac when a network blip failed an admitted build.
        identity = json.dumps({"host": "builder"})
        env = {remote_apple.ENABLE: "1", remote_apple.VERIFIED: identity}
        with patch.object(remote_apple, "reachable_host", side_effect=HostUnreachable("offline")):
            remote_apple.prepare_environment(Path.cwd(), "dev", "development", env)
        self.assertEqual((env[remote_apple.HOST], env[remote_apple.IDENTITY]), ("builder", identity))

    def test_prefetched_products_are_reused_only_for_unchanged_inputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "packages/application/src/lib.rs"
            source.parent.mkdir(parents=True)
            source.write_text("old")
            directory = root / "build-output/apple-native/key/target"
            directory.mkdir(parents=True)
            remote_apple.prefetch_receipt(directory).write_text(remote_apple.native_identity(root, {}))
            self.assertTrue(remote_apple.prefetched(root, directory, {}))
            source.write_text("new")
            self.assertFalse(remote_apple.prefetched(root, directory, {}))

    def test_agents_compile_remotely_unless_told_otherwise(self):
        for gated, hosts, explicit, expected in ((True, ("builder",), None, "1"), (False, ("builder",), None, None),
                                                 (True, (), None, None), (True, ("builder",), "0", "0")):
            with patch.dict(remote_apple.os.environ), patch.object(remote_apple, "configured_hosts", return_value=hosts):
                remote_apple.os.environ.pop(remote_apple.ENABLE, None)
                if explicit:
                    remote_apple.os.environ[remote_apple.ENABLE] = explicit
                remote_apple.prefer_remote(gated)
                self.assertEqual(remote_apple.os.environ.get(remote_apple.ENABLE), expected)

    def test_cross_toolchains_cannot_share_local_native_cache_key(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            def key(identity=None):
                env = {} if identity is None else {remote_apple.ENABLE: "1", remote_apple.IDENTITY: identity}
                return content_snapshot_identity(macos_native_snapshot(root, "dev", "development", env))
            self.assertEqual(len({key(), key("builder-a/rust1/zig1"), key("builder-a/rust2/zig1"),
                                  key("builder-b/rust1/zig1")}), 4)

    def test_app_reuse_checks_remote_identity_and_local_swift_toolchain(self):
        identity = {"host": "builder", "rust_go": "rustc 1.99.0\ngo version linux/amd64\n"}
        manifest = {"architecture": "arm64", "macos": "15.0", "native_toolchain": identity,
                    "swift": "swift version", "xcode": "Xcode version"}
        env = {remote_apple.ENABLE: "1", remote_apple.IDENTITY: json.dumps(identity)}
        with patch.object(macos_build.platform, "machine", return_value="arm64"), \
                patch.object(macos_build.platform, "mac_ver", return_value=("15.0", (), "")), \
                patch.object(macos_build.subprocess, "check_output", side_effect=["swift version", "Xcode version"]) as tool:
            self.assertTrue(macos_build.macos_build_toolchain_matches(manifest, env))
            self.assertFalse(macos_build.macos_build_toolchain_matches(manifest, {}))
            self.assertEqual(tool.call_count, 2)

    def test_work_records_are_never_synced_as_build_inputs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            for directory in (".work", ".personal", "tasks", "tmp"):
                (root / directory).mkdir()
                (root / directory / "report.md").write_text("local task evidence")
            (root / "svc.local.json").write_text("local tasks")
            (root / "docs").mkdir()
            (root / "docs/AGENTS.local.md").write_text("personal instructions")
            (root / ".svc.env.local").write_text("DEVICE=private")
            subprocess.run(["git", "add", "-f", "."], cwd=root, check=True)
            (root / "Cargo.toml").write_text("source")
            self.assertEqual([path.as_posix() for path, _ in source_files(root, {})], ["Cargo.toml"])

    def test_remote_disk_guard_stops_before_compilation_at_floor(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with patch.object(remote_apple_worker.shutil, "disk_usage") as disk, \
                    patch.object(remote_apple_worker.subprocess, "Popen") as run:
                disk.return_value.free = remote_apple_worker.low_free(root) - 1
                with self.assertRaises(RuntimeError):
                    remote_apple_worker.run(["cargo", "build"], disk_root=root)
                run.assert_not_called()

    def test_start_space_reserves_room_above_shared_floor(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "min-free-gib").write_text("8")
            with patch.object(remote_apple_worker.shutil, "disk_usage") as disk:
                disk.return_value.free = remote_apple_worker.APPLE_START_FREE_BYTES - 1
                remote_apple_worker.check_space(root)
                with self.assertRaises(RuntimeError):
                    remote_apple_worker.check_start_space(root)
                disk.return_value.free = remote_apple_worker.APPLE_START_FREE_BYTES
                remote_apple_worker.check_start_space(root)

    def test_missing_standard_library_repairs_stale_registration(self):
        target = "aarch64-apple-darwin"
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            rustlib = root / "lib/rustlib"
            rustlib.mkdir(parents=True)
            manifest = rustlib / f"manifest-rust-std-{target}"

            def rustup(args, **_kwargs):
                if args[2] == "remove":
                    self.assertEqual(manifest.read_bytes(), b"")
                    manifest.unlink()
                else:
                    library = rustlib / target / "lib"
                    library.mkdir(parents=True)
                    (library / "libstd-test.rlib").touch()
                    manifest.write_text(f"file:lib/rustlib/{target}/lib/libstd-test.rlib\n")

            with patch.object(remote_apple_worker, "output", side_effect=[str(root), target]), \
                    patch.object(remote_apple_worker, "run", side_effect=rustup):
                self.assertEqual(remote_apple_worker.ensure_rust_target(root, "1.99.0", target), str(root))
            self.assertTrue(manifest.read_text())

    def test_cached_zig_is_checked_and_reused(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            zig = root / "apple-tools" / f"zig-x86_64-linux-{remote_apple_worker.ZIG_VERSION}" / "zig"
            zig.parent.mkdir(parents=True)
            zig.touch()
            with patch.object(remote_apple_worker.platform, "machine", return_value="x86_64"), \
                    patch.object(remote_apple_worker, "output", return_value=remote_apple_worker.ZIG_VERSION) as version:
                self.assertEqual(remote_apple_worker.ensure_zig(root), zig)
                version.assert_called_once_with([zig, "version"])

    def test_compiler_flags_do_not_forward_sdk_or_conflicting_target(self):
        self.assertEqual(apple_cross_cc.arguments(["-arch", "arm64", "-isysroot", "/fake-sdk", "--target=bad",
                                                  "-mmacosx-version-min=11.0", "-c", "file.c"]), ["-c", "file.c"])

    def test_links_preserve_export_list_and_relocate_inputs_without_sdk(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            target, temp, sdk, destination = (root / name for name in ("target", "temp", "sdk", "received"))
            for path in (target, temp, sdk, destination):
                path.mkdir()
            library = target / "libdependency.rlib"
            library.write_bytes(b"compiled Rust dependency")
            symbols = temp / "exports"
            symbols.write_text("_uniffi_entry\n")
            object_file = temp / "symbols.o"
            object_file.write_bytes(b"compiled object")
            native = target / "libnative.a"
            native.write_bytes(b"compiled Go archive")
            output = target / "libvelune_bindings-test.dylib"
            args = ["-arch", "arm64", "-o", str(output), str(object_file), str(library), "-L" + str(target),
                    "-lnative", "-Wl,-exported_symbols_list," + str(symbols), "-isysroot", str(sdk),
                    "-framework", "Security"]
            apple_link_inputs.capture(args, destination, [("target", target), ("temporary", temp)], sdk)
            manifest = json.loads((destination / "bindings.json").read_text())
            self.assertEqual(set(manifest["files"]), {"target/libdependency.rlib", "target/libnative.a",
                                                    "temporary-bindings/exports", "temporary-bindings/symbols.o"})
            self.assertNotIn(str(root), json.dumps(manifest))
            self.assertEqual((destination / "temporary-bindings/exports").read_text(), "_uniffi_entry\n")
            self.assertEqual((destination / "target/libdependency.rlib").stat().st_ino, library.stat().st_ino)
            self.assertIn("-framework", manifest["arguments"])
            self.assertFalse((destination / "sdk").exists())
            # A missing archive must stop before clang can consume a stale partial transfer.
            (destination / "target/libnative.a").unlink()
            with patch.object(apple_link_inputs.subprocess, "run") as run:
                with self.assertRaises(ValueError):
                    apple_link_inputs.replay(destination, "bindings", root / "final.dylib", sdk)
                run.assert_not_called()

    def test_unexpected_external_link_input_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            target, sdk, destination = (root / name for name in ("target", "sdk", "destination"))
            for path in (target, sdk, destination):
                path.mkdir()
            outside = sdk / "framework.tbd"
            outside.write_text("SDK file")
            with self.assertRaises(ValueError):
                apple_link_inputs.capture(["-o", str(target / "velune-test"), str(outside)],
                                          destination, [("target", target)], sdk)


if __name__ == "__main__":
    unittest.main()
