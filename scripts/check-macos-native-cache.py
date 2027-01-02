#!/usr/bin/env python3
"""Synthetic checks for the shared macOS native artifact cache."""
import json
import multiprocessing
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import macos_native_cache
from build_inputs import content_snapshot_identity


def write(path, data, mode=None):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else data.encode())
    if mode is not None:
        path.chmod(mode)


class NativeCacheFixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="velune-native-cache-check-")
        self.base = Path(self.temporary.name)
        self.cache = self.base / "shared-cache"
        self.root = self.base / "tree-a"
        self.make_tree(self.root)
        self.environment = {
            "PATH": str((self.root / "scripts/admission-bin").resolve()) + ":/usr/bin:/bin",
            "HOME": str(self.base / "home"),
        }
        self.real_tool_inputs = macos_native_cache.tool_inputs
        tool = patch.object(macos_native_cache, "tool_inputs", return_value={"tool:test": ["fixed"]})
        tool.start()
        self.addCleanup(tool.stop)
        unsigned = patch.object(macos_native_cache, "enforce_pre_signing", return_value=None)
        unsigned.start()
        self.addCleanup(unsigned.stop)

    def tearDown(self):
        self.temporary.cleanup()

    def make_tree(self, root):
        root.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "init", "-q", str(root)], check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                        "commit", "--allow-empty", "-qm", "baseline"], cwd=root, check=True)
        files = {
            "Cargo.toml": "[workspace]\nmembers=[]\n",
            "Cargo.lock": "version = 4\n",
            "rust-toolchain.toml": "[toolchain]\nchannel='test'\n",
            ".cargo/config.toml": "[build]\njobs=2\n",
            "packages/bindings/Cargo.toml": "[package]\nname='velune-bindings'\n",
            "packages/bindings/src/lib.rs": "pub fn before() {}\n",
            "packages/mcp/src/lib.rs": "pub fn mcp() {}\n",
            "third-party/iroh/src/lib.rs": "pub fn patched() {}\n",
            "scripts/build-support.py": "# support\n",
            "scripts/build_inputs.py": "# inputs\n",
            "scripts/build_source.py": "# source\n",
            "scripts/build-macos.sh": "# mac build\n",
            "scripts/macos_native_cache.py": "# cache\n",
            "scripts/admission-bin/mktemp": "# mktemp\n",
            "app/mac/Probe.swift": "let probe = 1\n",
        }
        for relative, data in files.items():
            write(root / relative, data)
        return files

    def env_for(self, root):
        return {**self.environment,
                "PATH": str((root / "scripts/admission-bin").resolve()) + ":/usr/bin:/bin"}

    def identities(self, root=None, environment=None, profile="dev", purpose="development"):
        root = root or self.root
        environment = self.env_for(root) if environment is None else environment
        snapshot = macos_native_cache.native_inputs(root, profile, purpose, environment)
        self.assertIsNotNone(snapshot)
        return macos_native_cache.input_identities(snapshot)

    def key(self, **kwargs):
        return self.identities(**kwargs)["semantic"]

    def key_with_real_tools(self, environment):
        with patch.object(macos_native_cache, "tool_inputs", new=self.real_tool_inputs):
            return self.identities(environment=environment)["semantic"]

    def artifacts(self, root, variant=b"first"):
        library = root / "out/libvelune_bindings.dylib"
        helper = root / "out/velune"
        bindings = root / "out/bindings"
        write(library, b"library-" + variant, 0o755)
        write(helper, b"helper-" + variant, 0o755)
        write(bindings / "Probe.swift", b"interface-" + variant)
        write(bindings / "ProbeFFI.h", b"header-" + variant)
        write(bindings / ".velune-bindgen/velune-bindgen", b"generator-" + variant, 0o755)
        stamp = {"files": {}, "inputs": {}, "generator_path": str(bindings / ".velune-bindgen/velune-bindgen")}
        write(bindings / ".velune-bindings.json", json.dumps(stamp))
        licenses = root / "out/rust-licenses.txt"
        write(licenses, b"licenses-" + variant)
        return library, helper, bindings, licenses

    def publish(self, root=None, variant=b"first", environment=None):
        root = root or self.root
        identity = self.identities(root, environment)
        library, helper, bindings, licenses = self.artifacts(root, variant)
        return macos_native_cache.publish(
            root, "dev", "development", identity["semantic"], identity["volatile"], library, helper, bindings, licenses,
            environment=self.env_for(root) if environment is None else environment,
            cache=self.cache,
        ), identity

    def prepare(self, root=None, environment=None):
        return macos_native_cache.prepare(
            root or self.root, "dev", "development",
            environment=self.env_for(root or self.root) if environment is None else environment,
            cache=self.cache,
        )


def executable(path, text):
    write(path, text, 0o755)


def fake_toolchain(root, *, ld_project="ld-1"):
    shim = root / "shim"
    sysroot = root / "sysroot"
    goroot = root / "goroot"
    write(sysroot / "bin/cargo", "cargo-binary")
    write(sysroot / "bin/rustc", "rustc-binary")
    write(sysroot / "lib/librustc_driver-test.dylib", "driver")
    write(sysroot / "lib/rustlib/test-host/lib/libstd-test.rlib", "std")
    write(goroot / "src/runtime/runtime.go", "package runtime\n")
    write(goroot / "pkg/tool/compile", "go-compile")
    executable(shim / "cargo", "#!/bin/sh\nprintf 'cargo 1.0\\nhost: test-host\\n'\n")
    executable(shim / "rustc", f'#!/bin/sh\nif [ "$1" = "--print" ]; then printf "%s\\n" "{sysroot}"; else printf "rustc 1.0\\nhost: test-host\\n"; fi\n')
    executable(shim / "go", f'#!/bin/sh\nif [ "$1" = "version" ]; then printf "go version go1.0 test/host\\n"; elif [ "$1" = "env" ]; then printf "%s\\n" "{goroot}"; fi\n')
    executable(shim / "clang", "#!/bin/sh\nprintf 'fake clang 1.0\\n'\n")
    executable(shim / "ld", f"#!/bin/sh\nprintf '@(#)PROGRAM:ld PROJECT:{ld_project}\\n'\n")
    executable(shim / "xcrun", "#!/bin/sh\nprintf 'test-sdk\\n'\n")
    executable(shim / "xcodebuild", "#!/bin/sh\nprintf 'Xcode test\\n'\n")
    return shim


class NativeCacheChecks(NativeCacheFixture):
    def test_unrelated_path_and_environment_do_not_change_semantic_key(self):
        before = self.key()
        path = self.environment["PATH"]
        for label, changed_path in [
            ("trailing empty entry", path + ":"),
            ("extra empty directory", path + ":" + str(self.base / "empty-dir")),
            ("reordered equivalent system dirs", str((self.root / "scripts/admission-bin").resolve()) + ":/bin:/usr/bin"),
        ]:
            with self.subTest(path=label):
                self.assertEqual(before, self.key(environment={**self.environment, "PATH": changed_path}))
        for name in ("RUST_BACKTRACE", "RUST_LOG", "CARGO_TERM_COLOR", "MBX_GC_MAX_SIZE", "MBX_TARGET_MAX_SIZE"):
            with self.subTest(environment=name):
                self.assertEqual(before, self.key(environment={**self.environment, name: "1"}))

    def test_cargo_shims_with_same_selected_toolchain_have_one_key(self):
        tool_root = self.base / "shared-fake-tool"
        first_shim = fake_toolchain(tool_root)
        second_shim = self.base / "second-cargo-shim"
        write(second_shim / "cargo", (first_shim / "cargo").read_text() + "# a different shim body\n", 0o755)
        base_environment = {"HOME": self.environment["HOME"]}
        first_environment = {**base_environment, "PATH": str(first_shim) + ":/usr/bin:/bin"}
        second_environment = {**base_environment, "PATH": str(second_shim) + ":" + str(first_shim) + ":/usr/bin:/bin:",
                              "RUSTUP_TOOLCHAIN": "another-selector", "RUSTC": "rustc", "GO": "go"}
        first = self.key_with_real_tools(first_environment)
        second = self.key_with_real_tools(second_environment)
        self.assertEqual(first, second)

    def test_resolved_rust_go_clang_and_linker_change_the_key(self):
        tool_root = self.base / "mutable-fake-tool"
        shim = fake_toolchain(tool_root)
        environment = {"HOME": self.environment["HOME"], "PATH": str(shim) + ":/usr/bin:/bin"}
        before = self.key_with_real_tools(environment)
        driver = tool_root / "sysroot/lib/librustc_driver-test.dylib"
        original_driver = driver.read_bytes()
        write(driver, "different driver")
        changed = self.key_with_real_tools(environment)
        self.assertNotEqual(before, changed)
        write(driver, original_driver)

        go = shim / "go"
        original_go = go.read_text()
        write(go, original_go.replace("go1.0", "go1.1"), 0o755)
        self.assertNotEqual(before, self.key_with_real_tools(environment))
        write(go, original_go, 0o755)

        clang = shim / "clang"
        original_clang = clang.read_text()
        write(clang, original_clang.replace("clang 1.0", "clang 1.1"), 0o755)
        self.assertNotEqual(before, self.key_with_real_tools(environment))
        write(clang, original_clang, 0o755)

        ld = shim / "ld"
        original_ld = ld.read_text()
        write(ld, original_ld.replace("ld-1", "ld-2"), 0o755)
        self.assertNotEqual(before, self.key_with_real_tools(environment))

    def test_mbx_quota_settings_do_not_change_key_but_output_settings_do(self):
        config = self.base / "home/Library/Application Support/mbx/config.toml"
        write(config, "[gc]\nmax_size='1GiB'\n")
        shim = fake_toolchain(self.base / "mbx-fake-tool")
        environment = {**self.environment, "PATH": str(shim) + ":/usr/bin:/bin"}
        before = self.key_with_real_tools(environment)
        write(config, "[gc]\nmax_size='2GiB'\nmax_total_size='20GiB'\n[target]\nmax_size='10GiB'\n")
        self.assertEqual(before, self.key_with_real_tools(environment))
        output_path_environment = {**environment, "MBX_CACHE_DIR": str(self.base / "other-mbx-cache")}
        self.assertNotEqual(before, self.key_with_real_tools(output_path_environment), "共享 OUT_DIR 所在缓存目录会影响产物路径")
        write(config, "[gc]\nmax_size='2GiB'\ncache_dir='/tmp/mbx-other'\n[target]\nroot='/tmp/mbx-targets'\n")
        self.assertNotEqual(before, self.key_with_real_tools(environment), "mbx 输出位置设置会影响产物路径")
        write(config, "[gc]\nmax_size='2GiB'\n[linker]\ndefault='lld'\n")
        self.assertNotEqual(before, self.key_with_real_tools(environment))
        executable(shim / "lld", "#!/bin/sh\nprintf 'lld 1.0\\n'\n")
        configured = self.key_with_real_tools(environment)
        write(shim / "lld", "#!/bin/sh\nprintf 'lld 2.0\\n'\n", 0o755)
        self.assertNotEqual(configured, self.key_with_real_tools(environment), "mbx 选择的不同链接器必须改变键")

    def test_native_publish_precedes_swift_compile_in_build_script(self):
        script = (Path(__file__).parent / "build-macos.sh").read_text()
        publish = script.index("macos_native_cache.py publish")
        swift_compile = script.index('"${swift[@]}" build')
        bindgen = script.index('build-support.py bindgen')
        self.assertLess(bindgen, publish, "bindings 完成后才具备可入库的完整原生产物")
        self.assertLess(publish, swift_compile, "Rust 产物必须先于 Swift 编译入库，Swift 失败重试才能命中")
        published, _ = self.publish()
        self.assertIn(published["status"], ("published", "existing"))
        retry = self.prepare()
        self.assertEqual(retry["status"], "hit", "Swift 失败后的重试应直接命中已入库原生产物")
        self.assertFalse(retry["cargo_started"])

    def test_eviction_does_not_hash_unrelated_entries_during_prepare(self):
        first, first_identity = self.publish(variant=b"first")
        self.assertIn(first["status"], ("published", "existing"))
        write(self.root / "packages/bindings/src/lib.rs", "pub fn second_input() {}\n")
        second, _ = self.publish(variant=b"second")
        self.assertIn(second["status"], ("published", "existing"))
        first_payload = (self.cache / "entries" / first_identity["semantic"] / "payload").resolve()
        original_digest = macos_native_cache.digest
        hashed = []
        def recording_digest(path):
            hashed.append(Path(path).resolve())
            return original_digest(path)
        with patch.object(macos_native_cache, "digest", side_effect=recording_digest):
            plan = self.prepare()
        self.assertEqual(plan["status"], "hit")
        self.assertFalse(any(first_payload in path.parents or path == first_payload for path in hashed),
                         "prepare 只需要完整核验即将使用的条目")

    def test_cache_lock_io_failures_fall_back_to_cargo(self):
        with patch.object(macos_native_cache, "FileLock", side_effect=OSError("lock failed")):
            plan = self.prepare()
            self.assertEqual(plan["status"], "miss")
            self.assertTrue(plan["cargo_started"])
            identity = self.identities()
            library, helper, bindings, licenses = self.artifacts(self.root)
            result = macos_native_cache.publish(
                self.root, "dev", "development", identity["semantic"], identity["volatile"], library, helper, bindings, licenses,
                environment=self.environment, cache=self.cache,
            )
            self.assertEqual(result["status"], "skipped")

    def test_configured_shared_cache_uses_worktree_settings(self):
        from bindgen_cache import cache_root as bindgen_root

        settings = self.root / ".svc.env.local"
        settings.write_text(f"VELUNE_BUILD_VOLUME={self.base}\n")
        with patch.object(macos_native_cache.os.path, "ismount", return_value=True):
            self.assertEqual(macos_native_cache.cache_root({}, root=self.root),
                             self.base / ".dev-cache/velune-macos-native")
            self.assertEqual(bindgen_root({}, root=self.root), self.base / ".dev-cache/velune-bindgen")
        with patch.object(macos_native_cache.os.path, "ismount", return_value=False):
            self.assertIsNone(bindgen_root({}, root=self.root))
        self.assertEqual(bindgen_root({"VELUNE_BINDGEN_CACHE": str(self.cache)}, root=self.root), self.cache)
        self.assertIsNone(bindgen_root({"VELUNE_BINDGEN_CACHE": "relative"}, root=self.root))

    def test_default_budget_is_ten_gib(self):
        self.assertEqual(macos_native_cache.DEFAULT_BUDGET_GIB, 10.0)

    def test_toolchain_and_cargo_config_are_keyed_by_effective_output(self):
        shim = fake_toolchain(self.base / "config-fake-tool")
        environment = {**self.environment, "PATH": str(shim) + ":/usr/bin:/bin"}
        before = self.key_with_real_tools(environment)
        toolchain = self.root / "rust-toolchain.toml"
        write(toolchain, "# only a comment\n" + toolchain.read_text())
        self.assertEqual(before, self.key_with_real_tools(environment), "工具链选择器的注释不应改变已解析工具链键")
        config = self.root / ".cargo/config.toml"
        write(config, "[build]\njobs=1\n")
        self.assertEqual(before, self.key_with_real_tools(environment), "并行度不影响产物，不应改变键")
        write(config, "[build]\nrustflags=['-Cdebuginfo=2']\n")
        self.assertNotEqual(before, self.key_with_real_tools(environment), "rustflags 会影响产物，必须改变键")

    def test_overridden_cargo_config_scalars_do_not_change_effective_key(self):
        shim = fake_toolchain(self.base / "merged-config-fake-tool")
        environment = {**self.environment, "PATH": str(shim) + ":/usr/bin:/bin"}
        home_config = self.base / "home/.cargo/config.toml"
        write(home_config, "[build]\nincremental=true\n")
        write(self.root / ".cargo/config.toml", "[build]\nincremental=false\n")
        before = self.key_with_real_tools(environment)
        write(home_config, "[build]\nincremental=false\njobs=8\n")
        self.assertEqual(before, self.key_with_real_tools(environment), "被项目配置覆盖的标量不应改变有效配置键")
        write(self.root / ".cargo/config.toml", "[build]\nincremental=true\n")
        self.assertNotEqual(before, self.key_with_real_tools(environment), "项目有效标量变化必须改变键")

    def test_custom_cargo_home_config_is_an_effective_input(self):
        cargo_home = self.base / "custom-cargo-home"
        write(cargo_home / "config.toml", "[build]\nrustflags=['-Cdebuginfo=2']\n")
        environment = {**self.environment, "CARGO_HOME": str(cargo_home)}
        inputs = {}
        macos_native_cache.add_config_inputs(inputs, self.root, environment)
        self.assertIn("config:cargo:effective", inputs)

    def test_content_identity_ignores_file_record_inode_and_time(self):
        before = {"config": ["<worktree>/.cargo/config.toml", 1, 10, 20, 30, "a" * 64]}
        after = {"config": ["<worktree>/.cargo/config.toml", 99, 10, 80, 90, "a" * 64]}
        changed = {"config": ["<worktree>/.cargo/config.toml", 99, 10, 80, 90, "b" * 64]}
        self.assertEqual(content_snapshot_identity(before), content_snapshot_identity(after))
        self.assertNotEqual(content_snapshot_identity(before), content_snapshot_identity(changed))

    def test_effective_cargo_config_does_not_depend_on_worktree_location(self):
        nested = self.base / "elsewhere/deep/tree"
        nested.mkdir(parents=True)
        config = "[build]\nrustflags=['-Cdebuginfo=2']\n"
        write(self.root / ".cargo/config.toml", config)
        write(nested / ".cargo/config.toml", config)
        environment = {"HOME": str(self.base / "home"), "PATH": self.environment["PATH"]}
        first, second = {}, {}
        macos_native_cache.add_config_inputs(first, self.root, environment)
        macos_native_cache.add_config_inputs(second, nested, environment)
        self.assertEqual(first, second)
        self.assertIn("config:cargo:effective", first)

    def test_cross_worktree_semantic_key_ignores_inode_and_swift_but_not_rust(self):
        other = self.base / "tree-b"
        shutil.copytree(self.root, other, symlinks=True, ignore=shutil.ignore_patterns(".git"))
        subprocess.run(["git", "init", "-q", str(other)], check=True)
        first = self.identities(self.root)
        second = self.identities(other)
        self.assertEqual(first["semantic"], second["semantic"])
        self.assertNotEqual(first["volatile"], second["volatile"], "内容键不能把工作树元数据当作语义输入")

        write(other / "app/mac/Probe.swift", "let probe = 2\n")
        self.assertEqual(first["semantic"], self.identities(other)["semantic"], "只改 Swift 不应重编 Rust")
        write(other / "packages/bindings/src/lib.rs", "pub fn after() {}\n")
        self.assertNotEqual(first["semantic"], self.identities(other)["semantic"])

    def test_declared_inputs_invalidate_the_key(self):
        before = self.key()
        mutations = [
            ("untracked Rust source", lambda: write(self.root / "packages/bindings/src/new.rs", "pub fn new() {}\n")),
            ("Cargo.lock", lambda: write(self.root / "Cargo.lock", "version = 5\n")),
            ("third-party patch", lambda: write(self.root / "third-party/iroh/src/lib.rs", "pub fn changed() {}\n")),
            ("build script", lambda: write(self.root / "scripts/build-macos.sh", "# changed\n")),
            ("cache implementation", lambda: write(self.root / "scripts/macos_native_cache.py", "# changed\n")),
            ("bindings manifest", lambda: write(self.root / "packages/bindings/Cargo.toml", "[package]\nname='changed'\n")),
        ]
        for label, mutate in mutations:
            with self.subTest(input=label):
                changed = []
                for path in sorted(self.root.rglob("*")):
                    if ".git" not in path.parts and path.is_file():
                        changed.append((path, path.read_bytes()))
                try:
                    mutate()
                    self.assertNotEqual(before, self.key(), f"{label} 变化必须使 Rust 缓存失效")
                finally:
                    for path, data in changed:
                        path.write_bytes(data)
                    for path in self.root.rglob("*"):
                        if ".git" not in path.parts and path.is_file() and path not in {item[0] for item in changed}:
                            path.unlink()

    def test_profile_and_build_environment_invalidate_the_key(self):
        before = self.key()
        self.assertNotEqual(before, self.key(profile="release"))
        self.assertNotEqual(before, self.key(purpose="daily"))
        for name, value in [
            ("RUSTFLAGS", "-Cdebuginfo=2"),
            ("CARGO_ENCODED_RUSTFLAGS", "-Cdebuginfo=2"),
            ("CARGO_INCREMENTAL", "1"),
            ("CARGO_PROFILE_DEV_OPT_LEVEL", "1"),
            ("CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER", "clang"),
            ("MACOSX_DEPLOYMENT_TARGET", "15.0"),
            ("CGO_CFLAGS", "-DCHANGED=1"),
            ("CGO_LDFLAGS", "-L/changed"),
        ]:
            with self.subTest(environment=name):
                self.assertNotEqual(before, self.key(environment={**self.environment, name: value}))

    def test_safe_job_control_environment_does_not_change_key_but_unsafe_overrides_disable_cache(self):
        before = self.key()
        for name in ("CARGO_BUILD_JOBS", "GOBIN", "RUST_LOG", "TMPDIR"):
            with self.subTest(safe_environment=name):
                self.assertEqual(before, self.key(environment={**self.environment, name: "changed"}))
        for name in ("CARGO_SOURCE_CRATES_IO", "DYLD_LIBRARY_PATH", "GOFLAGS"):
            with self.subTest(unsafe_environment=name):
                result = self.prepare(environment={**self.environment, name: "changed"})
                self.assertEqual(result["status"], "disabled")
                self.assertIn(name, result["reason"])

    def test_negative_control_shows_the_coverage_check_catches_an_omitted_input(self):
        changed_environment = {**self.environment, "RUSTFLAGS": "-Cdebuginfo=2"}
        complete_before = macos_native_cache.native_inputs(self.root, "dev", "development", self.environment)
        complete_after = macos_native_cache.native_inputs(self.root, "dev", "development", changed_environment)
        self.assertNotEqual(content_snapshot_identity(complete_before), content_snapshot_identity(complete_after))
        incomplete_before = dict(complete_before)
        incomplete_after = dict(complete_after)
        incomplete_before.pop("env:RUSTFLAGS", None)
        incomplete_after.pop("env:RUSTFLAGS", None)
        self.assertEqual(
            content_snapshot_identity(incomplete_before),
            content_snapshot_identity(incomplete_after),
            "故意漏掉 RUSTFLAGS 时会产生错误复用；上面的完整性比较必须能拦下这种情况",
        )

    def test_publish_then_other_worktree_hits_without_cargo(self):
        result, identity = self.publish()
        self.assertIn(result["status"], ("published", "existing"))
        other = self.base / "consumer"
        shutil.copytree(self.root, other, symlinks=True, ignore=shutil.ignore_patterns(".git", "out"))
        subprocess.run(["git", "init", "-q", str(other)], check=True)
        plan = self.prepare(other)
        self.assertEqual(plan["status"], "hit")
        self.assertEqual(plan["key"], identity["semantic"])
        self.assertFalse(plan["cargo_started"])
        self.assertEqual(Path(plan["library"]).read_bytes(), b"library-first")
        self.assertEqual(Path(plan["helper"]).read_bytes(), b"helper-first")
        self.assertEqual(Path(plan["bindings"], "Probe.swift").read_bytes(), b"interface-first")
        self.assertTrue(os.access(plan["generator"], os.X_OK))

    def test_corrupt_and_incomplete_entries_are_never_used(self):
        result, _ = self.publish()
        self.assertIn(result["status"], ("published", "existing"))
        entries = sorted((self.cache / "entries").iterdir())
        self.assertEqual(len(entries), 1)
        payload = entries[0] / "payload"
        (payload / "libvelune_bindings.dylib").write_bytes(b"damaged")
        plan = self.prepare()
        self.assertEqual(plan["status"], "miss")
        self.assertNotEqual(Path(plan["library"]).read_bytes() if Path(plan["library"]).exists() else b"", b"damaged")

        result, _ = self.publish(variant=b"second")
        self.assertIn(result["status"], ("published", "existing"))
        entries = sorted((self.cache / "entries").iterdir())
        payload = entries[0] / "payload"
        (payload / "bindings/Probe.swift").write_bytes(b"damaged interface")
        plan = self.prepare()
        self.assertEqual(plan["status"], "miss")

        incomplete = self.cache / "entries" / "incomplete"
        (incomplete / "payload").mkdir(parents=True)
        self.assertEqual(self.prepare()["status"], "miss")

    def test_interrupted_staging_is_removed_and_never_used(self):
        staging = self.cache / ".staging/publish-interrupted/entry/payload"
        write(staging / "libvelune_bindings.dylib", b"interrupted", 0o755)
        write(staging / "manifest.json", json.dumps({"schema": 1, "key": "interrupted", "files": {}}))
        plan = self.prepare()
        self.assertEqual(plan["status"], "miss")
        self.assertFalse(list((self.cache / ".staging").iterdir()) if (self.cache / ".staging").exists() else [])
        self.assertNotEqual(plan["key"], "interrupted")

    def test_changed_inputs_even_when_restored_are_not_published(self):
        identity = self.identities()
        library, helper, bindings, licenses = self.artifacts(self.root)
        source = self.root / "packages/bindings/src/lib.rs"
        original = source.read_bytes()
        source.write_bytes(b"pub fn temporary() {}\n")
        source.write_bytes(original)
        result = macos_native_cache.publish(
            self.root, "dev", "development", identity["semantic"], identity["volatile"], library, helper, bindings, licenses,
            environment=self.environment, cache=self.cache,
        )
        self.assertEqual(result["status"], "skipped")
        self.assertIn("输入", result["reason"])
        self.assertFalse((self.cache / "entries").exists())

    def test_concurrent_publish_keeps_one_complete_winner(self):
        root_b = self.base / "producer-b"
        shutil.copytree(self.root, root_b, symlinks=True, ignore=shutil.ignore_patterns(".git", "out"))
        subprocess.run(["git", "init", "-q", str(root_b)], check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                        "commit", "--allow-empty", "-qm", "baseline"], cwd=root_b, check=True)

        def worker(root, variant, queue):
            try:
                result, _ = self.publish(root, variant)
                queue.put(result["status"])
            except BaseException as error:
                queue.put(type(error).__name__ + ":" + str(error))

        context = multiprocessing.get_context("fork")
        queue = context.Queue()
        processes = [context.Process(target=worker, args=(self.root, b"first", queue)),
                     context.Process(target=worker, args=(root_b, b"second", queue))]
        for process in processes:
            process.start()
        for process in processes:
            process.join(30)
        self.assertTrue(all(process.exitcode == 0 for process in processes))
        statuses = sorted(queue.get() for _ in processes)
        self.assertEqual(statuses, ["existing", "published"])
        plan = self.prepare()
        self.assertEqual(plan["status"], "hit")
        self.assertIn(Path(plan["library"]).read_bytes(), (b"library-first", b"library-second"))

    def test_budget_evicts_least_recently_used_complete_entries(self):
        first, first_identity = self.publish(variant=b"first")
        self.assertIn(first["status"], ("published", "existing"))
        first_size = macos_native_cache.report(self.cache)["bytes"]
        self.assertGreater(first_size, 0)
        budget = first_size * 1.5 / 1024 ** 3
        budget_environment = {**self.environment, "VELUNE_MACOS_NATIVE_CACHE_BUDGET_GIB": str(budget)}
        time.sleep(0.01)
        write(self.root / "packages/bindings/src/lib.rs", "pub fn second_input() {}\n")
        second, second_identity = self.publish(variant=b"second", environment=budget_environment)
        self.assertIn(second["status"], ("published", "existing"))
        self.assertNotEqual(first_identity["semantic"], second_identity["semantic"])
        entries = list((self.cache / "entries").iterdir()) if (self.cache / "entries").exists() else []
        self.assertEqual([entry.name for entry in entries], [second_identity["semantic"]])
        self.assertLessEqual(macos_native_cache.report(self.cache)["bytes"], int(budget * 1024 ** 3))

    def test_single_entry_larger_than_budget_is_not_retained(self):
        budget_environment = {**self.environment, "VELUNE_MACOS_NATIVE_CACHE_BUDGET_GIB": "0.000000001"}
        result, _ = self.publish(environment=budget_environment)
        self.assertEqual(result["status"], "evicted")
        entries = list((self.cache / "entries").iterdir()) if (self.cache / "entries").exists() else []
        self.assertEqual(entries, [])
        self.assertLessEqual(macos_native_cache.report(self.cache)["bytes"], 1)


if __name__ == "__main__":
    unittest.main()
