#!/usr/bin/env python3
import argparse
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STATE = ROOT / "build-output/build-state"
sys.path.insert(0, str(Path(__file__).resolve().parent))

import bindgen_cache
import build_gate
import build_queue
import build_request
import build_stages
import apple_builder
import macos_build
import process_tree
from build_files import copy, sync, write
from build_inputs import (
    CLOUDFLARE_TEMPLATE,
    CLOUDFLARE_TEMPLATE_ROOT_FILES,
    DESKTOP_RUNTIME_CRATES,
    MOBILE_BINDINGS,
    android_ndk,
    cloudflare_template_entry,
    managed_snapshot,
    native_source_identity,
    source_identity,
)
from build_lock import FileLock
from build_source import digest, snapshot_identity, source_provenance
from input_monitor import INPUT_WATCH_INTERVAL_S, InputWatch
from macos_signing import signing_identity


def stage_runtime_scripts(destination, prune=False):
    package = ROOT / "packages/agent-runtime"
    names = (package / "resource-scripts.txt").read_text().splitlines()
    destination = Path(destination)
    for name in names:
        copy(package / "resources" / name, destination / name)
    if prune:
        staged_names = {os.path.normcase(name) for name in names}
        for old in destination.iterdir():
            if (old.suffix in {".mjs", ".mts"} and os.path.normcase(old.name) not in staged_names
                    and (old.is_file() or old.is_symlink())):
                old.unlink()


def stage_cloudflare_template(destination):
    source = ROOT / CLOUDFLARE_TEMPLATE
    if not all((source / name).is_file() for name in CLOUDFLARE_TEMPLATE_ROOT_FILES):
        raise ValueError(f"Cloudflare Worker 模板不完整：{source}")

    def ignored(directory, names):
        base = Path(directory)
        return [name for name in names if (base / name).is_symlink() or not
                cloudflare_template_entry((base / name).relative_to(source), (base / name).is_dir())]

    if destination.exists():
        shutil.rmtree(destination)
    shutil.copytree(source, destination, ignore=ignored)


def stage_macos_resources(destination, tunwg, rust_licenses, icon):
    resources = Path(destination)
    third_party = resources / "ThirdParty"
    runtime = ROOT / "build-output/runtime-support"
    runtime_sources = ROOT / "packages/agent-runtime/runtime-support"
    licenses = ROOT / "app/mac/Licenses"

    copy(ROOT / "LICENSE", third_party / "LICENSE")
    stage_runtime_scripts(resources)
    sync(runtime / "node_modules", resources / "node_modules", prune=True)
    copy(runtime / "xurl/bin/xurl", resources / "xurl/bin/xurl")
    for name in ("LICENSE", "REVISION"):
        copy(runtime / "xurl" / name, resources / "xurl" / name)
        copy(runtime / "xurl" / name, third_party / "xurl" / name)
    copy(tunwg, resources / "HapiRelay/tunwg")
    sync(licenses / "Tunwg", third_party / "Tunwg", prune=True, includes=("*.txt", "*.md", "UPSTREAM.json"))

    notices = (ROOT / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8")
    notices += "\n\n## Runtime-support JavaScript dependencies\n\n"
    notices += (runtime_sources / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8")
    notices += """

## xURL

本应用包含 Xuanwo 与贡献者开发的官方 xURL CLI，未修改其源码。
来源：https://github.com/Xuanwo/xurl
许可证：Apache-2.0。完整许可证与固定源码提交见 xurl/。
"""
    write(third_party / "THIRD_PARTY_NOTICES.md", notices.encode("utf-8"))

    copy(rust_licenses, third_party / "rust-licenses.txt")
    copy(runtime_sources / "package-lock.json", third_party / "runtime-support-package-lock.json")
    copy(ROOT / "Package.resolved", third_party / "swift-package-resolved.json")
    sync(runtime_sources / "licenses", third_party / "licenses", prune=True)
    sync(licenses, third_party / "Swift", prune=True, includes=("*.txt", "NOTICE.md"))
    sync(licenses / "SwiftPackages", third_party / "Swift/SwiftPackages", prune=True, includes=("*.txt",))
    sync(licenses / "RelayKit", third_party / "RelayKit", prune=True, includes=("*.txt", "*.md"))
    relaykit = ROOT / "packages/ai-provider/relaykit-bridge"
    for name in ("go.mod", "go.sum"):
        copy(relaykit / name, third_party / "RelayKit" / name)
    sync(licenses / "Mermaid", third_party / "Mermaid", prune=True)
    sync(ROOT / "assets/brand", resources / "Brand", prune=True)
    sync(ROOT / "app/mac/Assets/Artifacts", resources / "Artifacts", prune=True)
    copy(icon, resources / "Velune.icns")


def bindgen_environment(environment):
    """Build uniffi_bindgen from the registry's physical Cargo home.

    Its askama templates locate askama.toml by joining the source path rustc sees with the
    crate directory the caching rustc wrapper resolves. A symlinked registry makes the two
    disagree and the generator fails to compile.
    """
    home = Path(environment.get("CARGO_HOME") or Path.home() / ".cargo").expanduser()
    physical = (home / "registry").resolve().parent
    if physical == home.resolve() or any((home / name).exists() for name in ("config", "config.toml")):
        return dict(environment)
    if (home / "git").exists() and (home / "git").resolve().parent != physical:
        return dict(environment)
    return {**environment, "CARGO_HOME": str(physical)}


def ensure_bindgen(output=None):

    tools = ROOT / "build-output/build-tools"
    generator = tools / "debug" / ("velune-bindgen.exe" if os.name == "nt" else "velune-bindgen")
    scoped = output / ".velune-bindgen" / generator.name if output is not None else generator
    with FileLock(STATE / "locks/bindgen.lock"):
        environment = bindgen_environment(os.environ)
        selected, status, key = bindgen_cache.ensure_generator(ROOT, scoped, environment)
        if status == "hit":
            print(f"bindgen-cache: hit {key[:12]}", file=sys.stderr)
        elif status not in {"uncached", "existing"}:
            print(f"bindgen-cache: {status}" + (f" {key[:12]}" if key else ""), file=sys.stderr)
        if output is not None and Path(selected).resolve() != scoped.resolve():
            copy(Path(selected).resolve(), scoped)
        return scoped if output is not None else Path(selected)


def binding_inputs(library, language, generator):
    return {
        "library": digest(library), "language": language,
        "generator": digest(generator), "support": digest(__file__),
        "config": {str(p.relative_to(ROOT)): digest(p) for p in sorted((ROOT / "packages").glob("*/uniffi.toml"))},
    }


def generated_valid(directory, stamp):
    return (bool(stamp.get("files"))
            and all((directory / name).is_file() and digest(directory / name) == value for name, value in stamp["files"].items())
            and all(Path(name).is_file() and digest(name) == value for name, value in stamp.get("artifacts", {}).items()))


def load_stamp(directory):
    try:
        value = json.loads((directory / ".velune-bindings.json").read_text())
        if not isinstance(value, dict) or not isinstance(value.get("files"), dict):
            return {}
        if any(Path(name).is_absolute() or ".." in Path(name).parts for name in value["files"]):
            return {}
        return value
    except (OSError, ValueError, TypeError):
        return {}


def bindings(args, verify=False):
    directory, library = Path(args.out_dir).resolve(), Path(args.library).resolve()
    old = load_stamp(directory)
    native_source = json.loads(args.native_source) if getattr(args, "native_source", None) else None
    android_profile = getattr(args, "android_profile", None)
    if android_profile:
        recorded = old.get("native_source")
        variant = recorded.get("variant") if isinstance(recorded, dict) else None
        if (not isinstance(variant, str) or ("android", variant) not in MOBILE_BINDINGS
                or recorded != native_source_identity(ROOT, "android", android_profile, variant)):
            raise ValueError(f"Android 原生产物与当前原生输入或 profile 不匹配，请先运行 "
                             f"scripts/build-android-native.sh --profile {android_profile}")
    if verify:
        generator = Path(args.generator or old.get("generator_path", ""))
        if not generator.is_file():
            raise ValueError("绑定生成工具不可用，请先执行原生构建")
    else:
        generator = Path(args.generator).resolve() if args.generator else ensure_bindgen(directory)
    inputs = binding_inputs(library, args.language, generator)
    artifacts = {str(Path(name).resolve()): digest(name) for name in (args.artifact or [])}
    requested_pair_matches = args.artifact is None or old.get("artifacts", {}) == artifacts
    pair_matches = old.get("inputs") == inputs and requested_pair_matches and generated_valid(directory, old)
    if pair_matches:
        if native_source is not None:
            record_bindings(directory, old, native_source)
        print(f"绑定保持：{directory}")
        return
    if verify:
        raise ValueError("原生库／绑定不是当前配套产物，请先执行原生构建")
    directory.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".velune-bindgen-", dir=directory.parent) as temporary:
        command = [str(generator)]
        if args.language != "cs":
            command += ["generate", "--language", args.language]
        command += ["--library", str(library), "--out-dir", temporary, "--no-format"]
        subprocess.run(command, cwd=ROOT, check=True)
        produced = {p.relative_to(temporary).as_posix(): digest(p) for p in Path(temporary).rglob("*") if p.is_file()}
        if not produced:
            raise ValueError("绑定生成器没有产生文件")
        for name in old.get("files", {}):
            if name not in produced:
                (directory / name).unlink(missing_ok=True)
        sync(temporary, directory)
        stamp = {"inputs": inputs, "generator_path": str(generator.resolve()), "files": produced, "artifacts": artifacts}
        record_bindings(directory, stamp, native_source)
        print(f"绑定已更新：{directory}")


def record_bindings(directory, stamp, native_source):
    if native_source is not None:
        if native_source != native_source_identity(ROOT, native_source["platform"], native_source["profile"], native_source["variant"]):
            raise ValueError("原生构建期间输入已变化，请重新请求构建")
        stamp["native_source"] = native_source
    write(directory / ".velune-bindings.json", (json.dumps(stamp, sort_keys=True, indent=2) + "\n").encode())


def check_remote_bindings():
    forbidden = {f"velune-{crate}" for crate in DESKTOP_RUNTIME_CRATES}
    remote = ["-p", "velune-bindings", "--no-default-features", "--features"]
    configurations = [
        ("remote host", [*remote, "remote"]),
        ("bindgen host", ["-p", "velune-build-tools"]),
        *((f"{platform} {variant}", [*remote, features, "--target", target])
          for (platform, variant), (target, features) in MOBILE_BINDINGS.items()),
    ]
    for name, args in configurations:
        tree = subprocess.check_output(["cargo", "tree", "--locked", "-e", "normal,build",
                                        "--prefix", "none", *args], cwd=ROOT, text=True)
        included = forbidden & {line.split()[0] for line in tree.splitlines() if line.strip()}
        if included:
            raise ValueError(f"{name} 引入了桌面运行时 crate：{', '.join(sorted(included))}")
        print(f"{name}：通过桌面运行时依赖检查")


def artifact_identity(platform, profile, purpose="development", android_native_only=False, *, emulator=False):
    if platform == "macos":
        return macos_build.artifact_identity(ROOT, profile, purpose)
    if platform == "android":
        abi = "x86_64" if emulator else "arm64-v8a"
        paths = [f"build-output/android-native/{abi}/libvelune_bindings.so"]
        if android_native_only:
            paths.append("build-output/android-bindings/.velune-bindings.json")
            return {path: digest(ROOT / path) for path in paths}
        apk, output_metadata = android_apk_output(profile)
        paths.extend(str(path.relative_to(ROOT)) for path in (apk, output_metadata))
    else:
        app = "build-output/windows-dev/Velune" if profile == "dev" else "build-output/windows/Velune"
        paths = [f"{app}/velune_bindings.dll", f"{app}/velune_relaykit.dll",
                 f"{app}/Velune.exe", f"{app}/Velune.dll"]
    return {p: digest(ROOT / p) for p in paths if (ROOT / p).is_file()}


def ios_artifact_identity(profile, sdk, xcode_product):
    configuration = "debug" if profile == "dev" else "release"
    target, _ = MOBILE_BINDINGS["ios", sdk]
    paths = [ROOT / f"build-output/cross-rust/{target}/{configuration}/libvelune_bindings.a"]
    bundle = None
    if xcode_product is None:
        paths.append(ROOT / "build-output/ios-generated/.velune-bindings.json")
    else:
        actual_sdk, executable, debug_library = xcode_product.read_text(encoding="utf-8").split("\0")
        products = [Path(executable)]
        if debug_library:
            products.append(Path(debug_library))
        if actual_sdk != sdk or not all(path.is_absolute() for path in products):
            raise ValueError("Xcode 回传的 SDK 或 iOS 可执行文件路径与构建请求不符")
        paths.extend(products)
        if sdk == "iphonesimulator" and profile == "dev":
            bundle = products[0].parent
    artifacts = {str(path.relative_to(ROOT) if path.is_relative_to(ROOT) else path): digest(path) for path in paths}
    return artifacts, bundle


def ios_simulator_app_identity(bundle):
    if bundle.suffix != ".app" or bundle.is_symlink() or not (bundle / "Info.plist").is_file():
        raise ValueError(f"未找到完整的 iOS 模拟器 App：{bundle}")
    resolved_bundle = bundle.resolve()
    snapshot = {}

    def collect(path):
        info = path.lstat()
        relative = path.relative_to(bundle).as_posix()
        mode = info.st_mode
        if stat.S_ISLNK(mode):
            content = os.readlink(path)
            if os.path.isabs(content) or not path.resolve().is_relative_to(resolved_bundle):
                raise ValueError(f"模拟器 App 的链接指向包外：{path}")
        elif stat.S_ISDIR(mode):
            content = None
            for child in path.iterdir():
                collect(child)
        elif stat.S_ISREG(mode):
            content = digest(path)
        else:
            raise ValueError(f"模拟器 App 含无法核验的文件：{path}")
        snapshot[relative] = [mode, content]

    collect(bundle)
    return snapshot_identity(snapshot)


def verify_ios_simulator_build():

    receipt_path = STATE / "results/ios-dev.json"
    with FileLock(STATE / "locks/ios.lock"):
        if not receipt_path.is_file():
            raise ValueError("缺少 iOS 模拟器 Debug 构建回执，请先运行 svc run build-ios")
        receipt = json.loads(receipt_path.read_text())
        source = source_identity(ROOT, "ios")
        if (receipt.get("exit_code") != 0 or not receipt.get("current")
                or receipt.get("sdk") != "iphonesimulator"
                or receipt.get("input_before") != source or receipt.get("input_after") != source):
            raise ValueError("最近一次 iOS 模拟器构建与当前输入不符，请重新运行 svc run build-ios")
        product = receipt.get("simulator_app")
        if product is None:
            raise ValueError("构建回执缺少完整包摘要，请重新运行 svc run build-ios")
        bundle = ROOT / product["path"]
        if ios_simulator_app_identity(bundle) != product["sha256"]:
            raise ValueError("iOS 模拟器包内容已变化，请重新运行 svc run build-ios")
        if source_identity(ROOT, "ios") != source:
            raise ValueError("核验期间 iOS 输入已变化，请重新运行 svc run build-ios")
        return bundle


def verify_macos_build(profile):
    receipt_path = STATE / "results" / f"macos-{profile}-development-success.json"
    with FileLock(STATE / "locks/macos.lock"):
        source = source_identity(ROOT, "macos")
        receipt = json.loads(receipt_path.read_text())
        if receipt["exit_code"] != 0 or not receipt["current"] or receipt["input_after"] != source:
            raise ValueError("Mac 构建回执与当前输入不符，请重新请求构建")
        build, manifest = macos_build.verify_macos_outputs(ROOT, profile, "development", receipt)
        if source_identity(ROOT, "macos") != source:
            raise ValueError("核验期间 Mac 源码已变化，请重新请求构建")
        return dict(build, source=manifest["source_commit"], buildReceipt=str(receipt_path))


def android_apk_output(profile, root=None, require_signing=None):
    if profile not in ("dev", "release"):
        raise ValueError("Android APK output profile must be dev or release")
    root = ROOT if root is None else Path(root)
    if require_signing is None:
        signing_names = ("ANDROID_RELEASE_KEYSTORE_PATH", "ANDROID_RELEASE_STORE_PASSWORD", "ANDROID_RELEASE_KEY_ALIAS", "ANDROID_RELEASE_KEY_PASSWORD")
        release_signing = (os.environ.get("VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING") == "true"
                           or all(os.environ.get(name) for name in signing_names))
    else:
        release_signing = require_signing
    variant = "debug" if profile == "dev" else "release"
    output_metadata = root / "app/android/app/build/outputs/apk" / variant / "output-metadata.json"
    try:
        metadata = json.loads(output_metadata.read_text())
        elements = metadata["elements"]
        if metadata.get("variantName") != variant or len(elements) != 1:
            raise ValueError("Android output-metadata must describe exactly one expected variant output")
        output_name = elements[0]["outputFile"]
    except (OSError, KeyError, TypeError, json.JSONDecodeError) as error:
        raise ValueError(f"missing or invalid Android output metadata: {output_metadata}") from error
    expected_name = "app-debug.apk" if profile == "dev" else (
        "app-release.apk" if release_signing else "app-release-unsigned.apk"
    )
    if output_name != expected_name:
        raise ValueError(
            f"Android output metadata names {output_name!r}, expected {expected_name!r} "
            "for the active signing mode"
        )
    apk = output_metadata.parent / output_name
    if not apk.is_file() or not apk.stat().st_size:
        raise ValueError(f"Android output metadata points to a missing or empty APK: {apk}")
    return apk, output_metadata


def queue_state_dir():
    return STATE / "queue"


class ProducerCanceled(Exception):
    def __init__(self, signum):
        super().__init__(f"producer canceled by signal {signum}")
        self.signum = signum
        self.exit_code = 128 + signum


def run_monitored_producer(command, environment, watch):
    # Keep the producer in this process's group: an external group SIGKILL
    # cannot run Python cleanup, but it still cannot leave the producer behind.
    # The input watcher uses process_tree to stop only this producer subtree.
    child = subprocess.Popen(command, cwd=ROOT, env=environment)
    interrupted = []

    def stop_producer(_changed):
        process_tree.terminate_process_tree(child, include_process_group=True)

    def cancel(signum, _frame):
        interrupted.append(signum)

    watch.add_callback(stop_producer)
    watch.start()
    previous = {sig: signal.signal(sig, cancel) for sig in (signal.SIGINT, signal.SIGTERM)}
    try:
        while True:
            if interrupted:
                process_tree.terminate_process_tree(child, interrupted[0], include_process_group=True)
                code = child.poll()
                if code is None:
                    code = -interrupted[0]
                break
            try:
                code = child.wait(timeout=0.2)
                break
            except subprocess.TimeoutExpired:
                pass
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)
        try:
            exception_active = sys.exc_info()[0] is not None
            group_cleanup = bool(interrupted or watch.changed or exception_active)
            process_tree.terminate_process_tree(child, include_process_group=group_cleanup)
        finally:
            watch.stop()
    if interrupted:
        raise ProducerCanceled(interrupted[0])
    return code


def reuse_probe(args, *, gated=False):
    queue_id = os.environ.get("VELUNE_BUILD_QUEUE_ID")
    if not queue_id:
        return run(args, gated=gated, reuse_only=True)
    state_dir = Path(os.environ.get("VELUNE_BUILD_QUEUE_DIR") or queue_state_dir())
    record = build_queue.load_request(state_dir, queue_id)
    if not record:
        print("构建队列记录缺失，未执行复用检查。", file=sys.stderr)
        return 1
    current_snapshot = managed_snapshot(ROOT, args.platform, args.profile, native_only=args.android_native_only)
    if snapshot_identity(current_snapshot) != record.get("identity"):
        build_queue.finish(state_dir, queue_id, "stale", exit_code=3, reason="input-changed-before-reuse")
        print("输入已在排队期间变化；未复用旧输入产物，请按当前输入重新请求。", file=sys.stderr)
        return 3
    saved = {name: os.environ.pop(name, None) for name in ("VELUNE_BUILD_QUEUE_ID", "VELUNE_BUILD_QUEUE_DIR")}
    try:
        code = run(args, gated=gated, reuse_only=True)
    finally:
        for name, value in saved.items():
            if value is not None:
                os.environ[name] = value
    if code == 0:
        build_queue.finish(state_dir, queue_id, "done", exit_code=0, reason="reused-before-admission")
    elif code == 3:
        build_queue.finish(state_dir, queue_id, "stale", exit_code=3, reason="input-changed-during-reuse")
    return code


def run(args, *, gated=False, reuse_only=False, remote_host=None):
    queue_id = os.environ.get("VELUNE_BUILD_QUEUE_ID")
    if not queue_id:
        try:
            return run_locked(args, gated=gated, reuse_only=reuse_only, remote_host=remote_host)
        except ProducerCanceled as error:
            return error.exit_code
    state_dir = Path(os.environ.get("VELUNE_BUILD_QUEUE_DIR") or queue_state_dir())
    record = build_queue.load_request(state_dir, queue_id)
    if not record:
        print("构建队列记录缺失，未执行构建。", file=sys.stderr)
        return 1
    current_snapshot = managed_snapshot(ROOT, args.platform, args.profile, native_only=args.android_native_only)
    current = snapshot_identity(current_snapshot)
    if current != record.get("identity"):
        build_queue.finish(state_dir, queue_id, "stale", exit_code=3, reason="input-changed-while-queued")
        print("输入已在排队期间变化；旧输入构建未执行，请按当前输入重新请求。", file=sys.stderr)
        return 3
    if not build_queue.claim(state_dir, queue_id):
        current_record = build_queue.load_request(state_dir, queue_id) or {}
        print(f"构建队列请求未进入执行（{current_record.get('state', 'unknown')}）。", file=sys.stderr)
        return current_record.get("exit") or 1
    initial_snapshot = current_snapshot
    try:
        code = run_locked(args, gated=gated, reuse_only=reuse_only, remote_host=remote_host,
                          initial_snapshot=initial_snapshot)
    except ProducerCanceled as error:
        build_queue.finish(state_dir, queue_id, "canceled", exit_code=error.exit_code, reason="owner-canceled")
        return error.exit_code
    except BaseException:
        build_queue.finish(state_dir, queue_id, "failed", exit_code=1, reason="runner-exception")
        raise
    if code is not None:
        state = "done" if code == 0 else "failed"
        reason = "input-changed-during-build" if code == 3 else None
        build_queue.finish(state_dir, queue_id, state, exit_code=code, reason=reason)
    return code


def run_locked(args, *, gated=False, reuse_only=False, remote_host=None, initial_snapshot=None):
    if args.purpose != "development" and args.platform != "macos":
        raise ValueError("--purpose 仅用于 Mac 构建")
    if args.android_native_only and args.platform != "android":
        raise ValueError("--android-native-only 仅用于 Android 构建")
    if args.android_assemble_only and args.platform != "android":
        raise ValueError("--android-assemble-only 仅用于 Android 构建")
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        raise ValueError("run需要构建命令")
    from remote_build import local_setting
    if not reuse_only and local_setting("VELUNE_BUILD_DISK_RECLAIM", ROOT) == "1":
        from build_disk import automatic
        automatic(ROOT)
    lock_started = time.monotonic()
    with FileLock(STATE / "locks" / f"{args.platform}.lock"), ExitStack() as temporary:
        lock_queue_seconds = time.monotonic() - lock_started
        started = time.time()
        input_started = time.monotonic()
        before_snapshot = initial_snapshot or managed_snapshot(ROOT, args.platform, args.profile, native_only=args.android_native_only)
        before = snapshot_identity(before_snapshot)
        input_check_seconds = time.monotonic() - input_started
        reuse_started = time.monotonic()
        environment = {**os.environ, "VELUNE_BUILD_MANAGED": args.platform}
        environment.pop("VELUNE_BUILD_QUEUE_ID", None)
        if gated:
            environment["VELUNE_BUILD_GATE"] = "1"
        else:
            environment.pop("VELUNE_BUILD_GATE", None)
        environment.setdefault("CARGO_BUILD_JOBS", "2")
        external = apple_builder.producer(ROOT, args, command, environment)
        if not external and args.platform == "macos" and environment.get("VELUNE_APPLE_REMOTE_BUILD") == "1":
            from remote_apple import prepare_environment
            prepare_environment(ROOT, args.profile, args.purpose, environment)
        if args.platform == "macos" and args.reuse_macos_build:
            environment["VELUNE_MACOS_SIGNING_SELECTOR"] = signing_identity(environment)
        if not external and args.platform == "macos" and args.purpose == "development" and args.reuse_macos_build:
            swiftpm = macos_build.local_macos_swiftpm(environment)
            environment["VELUNE_MACOS_SWIFTPM_BIN"] = str(swiftpm) if swiftpm is not None else ""
        purpose_suffix = "-" + args.purpose if args.platform == "macos" else ""
        xcode_product = None
        if args.android_native_only:
            target = "android-native"
        elif args.android_assemble_only:
            target = "android-apk"
        elif args.platform == "ios":
            if args.ios_native_only:
                target = f"ios-native-{args.ios_sdk}"
            else:
                target = "ios" if args.ios_sdk == "iphonesimulator" else "ios-iphoneos"
                directory = temporary.enter_context(tempfile.TemporaryDirectory(prefix=".ios-product-", dir=STATE))
                xcode_product = Path(directory) / "executable"
                environment["VELUNE_IOS_XCODE_PRODUCT"] = str(xcode_product)
        else:
            target = args.platform
        emulator = args.platform == "android" and "--emulator" in command
        if emulator:
            target += "-emulator"
        path = STATE / "results" / f"{target}-{args.profile}{purpose_suffix}.json"
        success_path = path.with_name(path.stem + "-success.json")
        preparation = 0
        if not external and args.platform == "macos" and args.reuse_macos_build and not reuse_only:
            preparation = macos_build.prepare_runtime_support(ROOT, environment)
        extra_inputs = None if external or preparation else macos_build.macos_build_inputs(ROOT, args, environment)
        if extra_inputs is not None and not args.rebuild:
            old = macos_build.reusable_macos_build(ROOT, success_path, args, command, before, extra_inputs, environment)
            if (old is not None and source_identity(ROOT, args.platform) == before
                    and macos_build.macos_build_inputs(ROOT, args, environment) == extra_inputs):
                from macos_identity import app_bundle_path, identity
                identity(ROOT, args.purpose, allocate=False, touch=True)
                reused = dict(old, reused=True, duration_seconds=round(time.time() - started, 3))
                reused["stages"] = build_stages.reuse_receipt(environment, input_check_seconds, time.monotonic() - reuse_started, lock_queue_seconds)
                reused["rust_cache"] = {"status": "reused-app", "key": None, "cargo_started": False,
                                        "reason": "整个已签名应用包通过现有回执复用，未进入 Rust 阶段"}
                write(path, (json.dumps(reused, indent=2, ensure_ascii=False) + "\n").encode())
                bundle = app_bundle_path(ROOT, args.profile, args.purpose)
                print(f"已复用当前 Mac {'日常包' if args.purpose == 'daily' else '开发包'}：{bundle}")
                return 0
        if reuse_only:
            return None
        if args.platform == "macos":
            for location in build_stages.paths(STATE, args.profile, args.purpose).values():
                location.unlink(missing_ok=True)
        watch_platform = "android-native" if args.android_native_only else args.platform
        watch = InputWatch(ROOT, watch_platform, before_snapshot, interval=INPUT_WATCH_INTERVAL_S)
        if remote_host:
            from remote_android import android_script, build
            watch.start()
            try:
                build(ROOT, remote_host, android_script(command), args.profile, environment=environment)
                producer_code = 0
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                print(f"远端 Android：{error}", file=sys.stderr)
                producer_code = 1
            finally:
                watch.stop()
        elif preparation:
            producer_code = preparation
        else:
            producer_code = run_monitored_producer(external or command, environment, watch)
        if watch.changed:
            producer_code = 3
            print("构建输入已变化，已提前停止本次构建；产物不作为当前源码结果。", file=sys.stderr)
        input_recheck_started = time.monotonic()
        after_snapshot = managed_snapshot(ROOT, args.platform, args.profile, native_only=args.android_native_only)
        after = snapshot_identity(after_snapshot)
        input_recheck_seconds = time.monotonic() - input_recheck_started
        code = producer_code
        if code == 0 and before != after:
            code = 3
            print("构建期间输入已变化；产物保留，本次不作为当前源码的通过结果。请重新请求构建。", file=sys.stderr)
        extra_after = macos_build.macos_build_inputs(ROOT, args, environment) if code == 0 and extra_inputs is not None else None
        if code == 0 and extra_inputs is not None and extra_after != extra_inputs:
            code = 3
            print("构建期间本地工具链、运行时或签名输入已变化，请重新请求构建。", file=sys.stderr)
        artifacts = {}
        artifact_error = None
        simulator_app = None
        if producer_code == 0:
            try:
                if args.platform == "ios":
                    artifacts, bundle = ios_artifact_identity(args.profile, args.ios_sdk, xcode_product)
                    if code == 0 and bundle is not None:
                        simulator_app = {"path": str(bundle), "sha256": ios_simulator_app_identity(bundle)}
                else:
                    artifacts = artifact_identity(args.platform, args.profile, args.purpose, args.android_native_only,
                                                  emulator=emulator)
            except (OSError, ValueError) as error:
                artifact_error = str(error)
                print(artifact_error, file=sys.stderr)
                if code == 0:
                    code = 1
        record = {"platform": args.platform, "profile": args.profile, "command": command,
                  "input_before": before, "input_after": after, "current": before == after and extra_inputs == extra_after,
                  "exit_code": code, "duration_seconds": round(time.time() - started, 3),
                  "artifacts": artifacts,
                  "changed_inputs": sorted(name for name in before_snapshot.keys() | after_snapshot.keys() if before_snapshot.get(name) != after_snapshot.get(name))}
        if artifact_error is not None:
            record["artifact_error"] = artifact_error
        if args.platform == "macos":
            record["purpose"] = args.purpose
            record["stages"], record["rust_cache"] = build_stages.macos_receipt(
                STATE, args.profile, args.purpose, environment, input_check_seconds, input_recheck_seconds, lock_queue_seconds)
        elif args.platform == "ios":
            record["sdk"] = args.ios_sdk
            if simulator_app is not None:
                record["simulator_app"] = simulator_app
        if code == 0 and extra_inputs is not None:
            record["macos_build_inputs"], _ = extra_inputs
        data = (json.dumps(record, indent=2, ensure_ascii=False) + "\n").encode()
        write(path, data)
        if code == 0:
            write(success_path, data)
        return code


def main():
    parser = argparse.ArgumentParser(description='Stable outputs and provenance for native build tools; compilation stays theirs.')
    actions = parser.add_subparsers(dest="action", required=True)
    p = actions.add_parser("copy"); p.add_argument("source"); p.add_argument("destination")
    p = actions.add_parser("sync"); p.add_argument("source"); p.add_argument("destination"); p.add_argument("--prune", action="store_true"); p.add_argument("--include", action="append", default=[])
    p = actions.add_parser("stage-runtime-scripts")
    p.add_argument("destination")
    p.add_argument("--prune", action="store_true")
    p = actions.add_parser("stage-macos-resources")
    p.add_argument("destination")
    p.add_argument("tunwg")
    p.add_argument("rust_licenses")
    p.add_argument("icon")
    p = actions.add_parser("stage-cloudflare-template")
    p.add_argument("destination", type=Path)
    p = actions.add_parser("write"); p.add_argument("path")
    p = actions.add_parser("sha256")
    p.add_argument("files", nargs="+")
    p.add_argument("--digest-only", action="store_true")
    actions.add_parser("source-provenance")
    actions.add_parser("check-remote-bindings")
    p = actions.add_parser("mobile-bindings-config")
    p.add_argument("platform", choices=("ios", "android"))
    p.add_argument("variant")
    p = actions.add_parser("verify-macos-build"); p.add_argument("--profile", choices=("dev", "release"), default="dev")
    actions.add_parser("verify-ios-simulator-build")
    actions.add_parser("android-ndk")
    p = actions.add_parser("native-source")
    p.add_argument("platform", choices=("android", "python"))
    p.add_argument("--profile", choices=("dev", "release"), default="dev")
    p.add_argument("--variant", choices=[v for p, v in MOBILE_BINDINGS if p == "android"], default="default")
    for name in ("bindgen", "verify-bindings"):
        p = actions.add_parser(name); p.add_argument("--library", required=True); p.add_argument("--language", choices=("swift", "kotlin", "python", "cs"), required=True); p.add_argument("--generator"); p.add_argument("--out-dir", required=True); p.add_argument("--artifact", action="append")
        if name == "bindgen":
            p.add_argument("--native-source")
        else:
            p.add_argument("--android-profile", choices=("dev", "release"))
    p = actions.add_parser("run")
    p.add_argument("--platform", choices=("macos", "ios", "android", "windows"), required=True)
    p.add_argument("--profile", choices=("dev", "release"), required=True)
    p.add_argument("--purpose", choices=("development", "daily"), default="development")
    p.add_argument("--reuse-macos-build", action="store_true")
    p.add_argument("--admit", action="store_true")
    p.add_argument("--rebuild", action="store_true")
    android_modes = p.add_mutually_exclusive_group()
    android_modes.add_argument("--android-native-only", action="store_true")
    android_modes.add_argument("--android-assemble-only", action="store_true")
    p.add_argument("--ios-sdk", choices=("iphonesimulator", "iphoneos"))
    p.add_argument("--ios-native-only", action="store_true")
    p.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    try:
        if args.action == "run" and args.platform == "android" and not args.android_native_only:
            from remote_android import android_script
            from remote_build import reachable_host
            command = args.command[1:] if args.command[:1] == ["--"] else args.command
            if android_script(command) is not None and (host := reachable_host()):
                return run(args, remote_host=host)
        ancestors = build_gate.current_ancestors() if args.action in ("run", "bindgen") else ()
        gated = build_gate.enabled(ancestors)
        if gated or (args.action == "run" and args.admit):
            label = f"build-{args.platform} --profile {args.profile}" if args.action == "run" else "cargo build bindgen"
            command = [sys.executable, "-B", str(Path(__file__).resolve()), *sys.argv[1:]]
            if not os.environ.get("VELUNE_ADMISSION_LEASE"):
                # Probe without installers or producers, release the worktree lock, then recheck inside the gate.
                dev_mac = (args.action == "run" and args.platform == "macos"
                           and args.profile == "dev" and args.purpose == "development")
                external = args.action == "run" and apple_builder.producer(ROOT, args, args.command, os.environ)
                if dev_mac and not external:
                    import remote_apple
                    remote_apple.prefer_remote(gated)
                    if args.reuse_macos_build and not args.rebuild and not os.environ.get("CI"):
                        probe = reuse_probe(args, gated=gated)
                        if probe in (0, 3):
                            return probe
                    remote_apple.prefetch()
                queue_record = None
                if args.action == "run" and not os.environ.get("VELUNE_BUILD_QUEUE_ID"):
                    queue_record, merged = build_request.queue_request_or_report(args, ROOT, queue_state_dir())
                    if merged is not None:
                        return merged
                memory_only = args.action == "bindgen"
                label = "build-macos" if dev_mac else label
                launcher = build_gate.admit(command, label + " (external)" if external else label,
                                            cost=0.5 if memory_only else None, memory_only=memory_only)
                if queue_record is not None:
                    return build_request.supervise_queued_launcher(launcher, queue_state_dir(), queue_record)
                os.execv(launcher[0], launcher)
        if args.action == "copy": copy(args.source, args.destination)
        elif args.action == "sync": sync(args.source, args.destination, args.prune, args.include)
        elif args.action == "stage-runtime-scripts": stage_runtime_scripts(args.destination, args.prune)
        elif args.action == "stage-macos-resources": stage_macos_resources(args.destination, args.tunwg, args.rust_licenses, args.icon)
        elif args.action == "stage-cloudflare-template": stage_cloudflare_template(args.destination)
        elif args.action == "write": write(args.path, sys.stdin.buffer.read())
        elif args.action == "sha256":
            for path in args.files:
                value = digest(path)
                if args.digest_only:
                    print(value)
                else:
                    escaped = path.replace("\\", "\\\\").replace("\n", "\\n")
                    prefix = "\\" if escaped != path else ""
                    print(f"{prefix}{value}  {escaped}")
        elif args.action == "source-provenance": print(json.dumps(source_provenance(ROOT), sort_keys=True))
        elif args.action == "check-remote-bindings": check_remote_bindings()
        elif args.action == "mobile-bindings-config":
            config = MOBILE_BINDINGS.get((args.platform, args.variant))
            if not config:
                raise ValueError(f"没有 {args.platform} {args.variant} 的移动端绑定配置")
            if args.platform == "android":
                config = (*config, "x86_64" if config[0].startswith("x86_64-") else "arm64-v8a")
            print(*config, sep="\t")
        elif args.action == "verify-macos-build": print(json.dumps(verify_macos_build(args.profile)))
        elif args.action == "verify-ios-simulator-build": print(verify_ios_simulator_build())
        elif args.action == "android-ndk": print(android_ndk())
        elif args.action == "native-source":
            print(json.dumps(native_source_identity(ROOT, args.platform, args.profile, args.variant), sort_keys=True))
        elif args.action in ("bindgen", "verify-bindings"): bindings(args, args.action == "verify-bindings")
        elif args.action == "run":
            if args.platform == "ios" and args.ios_sdk is None:
                parser.error("iOS 构建需要 --ios-sdk")
            if args.platform != "ios" and (args.ios_sdk is not None or args.ios_native_only):
                parser.error("--ios-sdk 和 --ios-native-only 仅用于 iOS 构建")
            return run(args, gated=gated)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"构建失败：{error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    sys.exit(main())
