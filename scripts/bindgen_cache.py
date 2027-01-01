"""Cross-worktree cache for the small UniFFI binding generator.

The cache key covers the generator crate, the workspace lockfile, the Rust
toolchain and output-changing cargo configuration.  Entries are atomic,
digest-verified and evicted by a small byte budget.  This cache deliberately
does not use the host-wide build lock; callers remain responsible for memory
admission around compilation or execution.
"""
import hashlib
import json
import os
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from build_inputs import content_snapshot_identity, macos_native_environment_problem, macos_native_output_environment
from build_lock import FileLock
from build_source import digest, source_provenance
from macos_native_cache import (
    add_config_inputs,
    add_linker_inputs,
    clone_file,
    command_path,
    command_tokens,
    file_record,
    run_text,
    rust_linker_requests,
    system_toolchain_executable,
    tree_metadata,
    write,
)

SCHEMA = 1
DEFAULT_CACHE = Path("/Volumes/WorkSSD/.dev-cache/velune-bindgen")
DEFAULT_BUDGET_GIB = 1.0
GENERATOR = "velune-bindgen.exe" if os.name == "nt" else "velune-bindgen"
TOOL_ENV_NAMES = ("CARGO_HOME", "RUSTC", "CARGO_BUILD_RUSTC")


def cache_root(environment, cache=None):
    if cache is not None:
        return Path(cache)
    if configured := environment.get("VELUNE_BINDGEN_CACHE"):
        path = Path(configured)
        return path if path.is_absolute() else None
    return DEFAULT_CACHE if os.path.ismount("/Volumes/WorkSSD") else None


def budget_bytes(environment):
    try:
        value = float(environment.get("VELUNE_BINDGEN_CACHE_BUDGET_GIB", str(DEFAULT_BUDGET_GIB)))
    except ValueError:
        value = DEFAULT_BUDGET_GIB
    return max(0, int(value * 1024 ** 3))


def physical_cargo_home(environment):
    home = Path(environment.get("CARGO_HOME") or Path.home() / ".cargo").expanduser()
    try:
        return str((home / "registry").resolve().parent)
    except OSError:
        return str(home)


def add_tool_inputs(inputs, environment):
    cargo_path = command_path("cargo", environment)
    rustc_selector = environment.get("RUSTC") or environment.get("CARGO_BUILD_RUSTC") or "rustc"
    rustc_path = command_path(rustc_selector, environment)
    clang_selector = environment.get("CC") or "clang"
    clang_path = command_path(clang_selector, environment) or command_path("cc", environment)
    missing = [name for name, path in (("cargo", cargo_path), ("rustc", rustc_path), ("clang", clang_path)) if path is None]
    if missing:
        raise ValueError("找不到 " + "、".join(missing))
    inputs["tool:cargo-version"] = run_text([cargo_path, "-vV"], environment)
    rustc_version = run_text([rustc_path, "-vV"], environment)
    inputs["tool:rustc-version"] = rustc_version
    inputs["tool:rustc-arguments"] = command_tokens(rustc_selector)[1:]
    sysroot = Path(run_text([rustc_path, "--print", "sysroot"], environment))
    for name, path in (("cargo", cargo_path), ("rustc", rustc_path)):
        inputs[f"tool:{name}"] = file_record(path, logical_path=f"tool:{name}")
    for name in ("rustc", "cargo"):
        candidate = sysroot / "bin" / name
        if candidate.is_file() and Path(candidate).resolve() not in {Path(cargo_path).resolve(), Path(rustc_path).resolve()}:
            inputs["tool:rust-toolchain:bin/" + name] = file_record(candidate, logical_path="rust-toolchain/bin/" + name)
    clang_actual = system_toolchain_executable(clang_path, "clang", environment)
    inputs["tool:clang-version"] = run_text([clang_path, "--version"], environment)
    inputs["tool:clang"] = file_record(clang_actual, logical_path="tool:clang")
    inputs["tool:clang-arguments"] = command_tokens(clang_selector)[1:]
    if platform.system() == "Darwin":
        inputs["tool:sdk-build"] = run_text(["xcrun", "--sdk", "macosx", "--show-sdk-build-version"], environment)
        inputs["tool:sdk-version"] = run_text(["xcrun", "--sdk", "macosx", "--show-sdk-version"], environment)
        inputs["tool:xcodebuild-version"] = run_text(["xcodebuild", "-version"], environment)
    inputs["tool:machine"] = [platform.machine(), platform.system(), platform.release()]
    if mbx := shutil.which("mbx", path=environment.get("PATH")):
        inputs["tool:mbx"] = file_record(mbx, logical_path="tool:mbx")


def generator_inputs(root, environment):
    root = Path(root).resolve()
    inputs = {
        "config": {
            "schema": SCHEMA,
            "cargo": ["build", "--locked", "--target-dir", "build-output/build-tools",
                      "-p", "velune-build-tools", "--bin", "velune-bindgen"],
            "artifact": GENERATOR,
        },
        "source:tools/bindgen": tree_metadata(root / "tools/bindgen"),
        "source:scripts/bindgen_cache.py": file_record(Path(__file__), logical_path="scripts/bindgen_cache.py"),
    }
    for relative in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
        inputs["source:" + relative] = file_record(root / relative, logical_path=relative)
    for name, value in macos_native_output_environment("dev", environment).items():
        inputs["env:" + name] = hashlib.sha256(value.encode()).hexdigest()
    for name in TOOL_ENV_NAMES:
        if environment.get(name):
            inputs["env:" + name] = hashlib.sha256(environment[name].encode()).hexdigest()
    inputs["env:CARGO_HOME_PHYSICAL"] = physical_cargo_home(environment)
    add_tool_inputs(inputs, environment)
    linker_requests = rust_linker_requests(environment)
    linker_requests.add("cc")
    linker_requests.update(add_config_inputs(inputs, root, environment))
    add_linker_inputs(inputs, linker_requests, environment)
    return inputs


def generator_key(root, environment):
    return content_snapshot_identity(generator_inputs(root, environment))


def manifest_path(entry):
    return Path(entry) / "manifest.json"


def binary_path(entry):
    return Path(entry) / GENERATOR


def manifest_valid(entry, key=None):
    try:
        entry = Path(entry)
        manifest = json.loads(manifest_path(entry).read_text())
        if manifest.get("schema") != SCHEMA or (key is not None and manifest.get("key") != key):
            return None
        binary = binary_path(entry)
        expected = manifest.get("file")
        if not binary.is_file() or binary.is_symlink() or not isinstance(expected, dict):
            return None
        info = binary.stat()
        if (info.st_size != expected.get("size") or stat.S_IMODE(info.st_mode) != expected.get("mode")
                or digest(binary) != expected.get("sha256")):
            return None
        extra = [path for path in entry.iterdir() if path.name not in {"manifest.json", GENERATOR}]
        return None if extra else manifest
    except (OSError, ValueError, TypeError, AttributeError):
        return None


def save_manifest(entry, manifest):
    write(manifest_path(entry), (json.dumps(manifest, sort_keys=True, indent=2) + "\n").encode())


def install_generator(entry, destination):
    destination = Path(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    clone_file(binary_path(entry), destination)
    os.chmod(destination, 0o755)
    return destination


def entry_size(manifest):
    return int(manifest.get("file", {}).get("size", 0))


def evict_bindgen(cache, budget, keep=None):
    entries = Path(cache) / "entries"
    rows = []
    total = 0
    if not entries.is_dir():
        return
    for entry in entries.iterdir():
        if not entry.is_dir():
            continue
        manifest = manifest_valid(entry)
        if manifest is None:
            shutil.rmtree(entry)
            continue
        size = entry_size(manifest)
        total += size
        rows.append((manifest.get("last_used_at", manifest.get("created_at", 0)), size, entry))
    rows.sort(key=lambda row: (row[0], row[2].name == keep))
    for _, size, entry in rows:
        if total <= budget:
            break
        shutil.rmtree(entry)
        total -= size


def cleanup_bindgen_staging(cache, older_than=3600.0):
    staging = Path(cache) / ".staging"
    if not staging.is_dir():
        return
    cutoff = time.time() - older_than
    for path in staging.iterdir():
        try:
            if path.stat().st_mtime > cutoff:
                continue
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            else:
                path.unlink(missing_ok=True)
        except OSError:
            pass


def lookup(cache, key, destination):
    entry = Path(cache) / "entries" / key
    manifest = manifest_valid(entry, key)
    if manifest is None:
        return None
    install_generator(entry, destination)
    if digest(destination) != manifest["file"]["sha256"]:
        raise ValueError("bindgen 缓存复制结果未通过校验")
    manifest["last_used_at"] = time.time()
    save_manifest(entry, manifest)
    return manifest


def build_local(root, environment):
    command = ["cargo", "build", "--locked", "--target-dir", "build-output/build-tools",
               "-p", "velune-build-tools", "--bin", "velune-bindgen",
               "-j", environment.get("CARGO_BUILD_JOBS", "2")]
    subprocess.run(command, cwd=root, check=True, env=environment)
    generator = Path(root) / "build-output/build-tools/debug" / GENERATOR
    if not generator.is_file():
        raise ValueError(f"Cargo 没有产出 {GENERATOR}")
    return generator


def publish(root, cache, key, generator, environment):
    entry = Path(cache) / "entries" / key
    existing = manifest_valid(entry, key)
    if existing is not None:
        existing["last_used_at"] = time.time()
        save_manifest(entry, existing)
        return "existing"
    if entry.exists():
        shutil.rmtree(entry)
    staging_root = Path(cache) / ".staging"
    staging_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="publish-", dir=staging_root) as temporary:
        staged = Path(temporary) / "entry"
        clone_file(generator, binary_path(staged))
        os.chmod(binary_path(staged), 0o755)
        info = binary_path(staged).stat()
        try:
            provenance = source_provenance(root)
        except (OSError, ValueError, subprocess.SubprocessError):
            provenance = {}
        manifest = {"schema": SCHEMA, "key": key, "created_at": time.time(), "last_used_at": time.time(),
                    "file": {"sha256": digest(binary_path(staged)), "size": info.st_size, "mode": stat.S_IMODE(info.st_mode)},
                    "source": provenance}
        save_manifest(staged, manifest)
        if manifest_valid(staged, key) is None:
            raise ValueError("bindgen 入库前校验失败")
        (Path(cache) / "entries").mkdir(parents=True, exist_ok=True)
        os.rename(staged, entry)
    return "published"


def try_evict(cache, budget, keep=None):
    try:
        evict_bindgen(cache, budget, keep=keep)
    except OSError as error:
        print(f"bindgen-cache: 回收失败，保留本次生成器继续使用：{error}", file=sys.stderr)


def ensure_generator(root, destination, environment=None, cache=None):
    """Return (generator_path, status, key), compiling only on a verified miss."""
    root = Path(root).resolve()
    environment = dict(os.environ if environment is None else environment)
    cache = cache_root(environment, cache)
    if cache is None:
        return build_local(root, environment), "uncached", None
    if problem := macos_native_environment_problem(environment):
        print(f"bindgen-cache: {problem}，退回工作树内构建", file=sys.stderr)
        return build_local(root, environment), "uncached", None
    try:
        key = generator_key(root, environment)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"bindgen-cache: 无法核验输入，退回工作树内构建：{error}", file=sys.stderr)
        return build_local(root, environment), "uncached", None
    destination = Path(destination)
    with FileLock(Path(cache) / "locks" / f"{key}.lock"):
        cleanup_bindgen_staging(cache)
        try:
            if lookup(cache, key, destination) is not None:
                try_evict(cache, budget_bytes(environment), keep=key)
                return destination, "hit", key
        except (OSError, ValueError) as error:
            print(f"bindgen-cache: 缓存读取失败，重新编译：{error}", file=sys.stderr)
        before = generator_key(root, environment)
        if before != key:
            raise ValueError("bindgen 输入在编译前已变化")
        built = build_local(root, environment)
        after = generator_key(root, environment)
        if after != key:
            raise ValueError("bindgen 输入在编译期间已变化")
        try:
            status = publish(root, cache, key, built, environment)
        except (OSError, ValueError) as error:
            print(f"bindgen-cache: 入库失败，使用本次编译的生成器：{error}", file=sys.stderr)
            return built, "publish-failed", key
        try:
            install_generator(Path(cache) / "entries" / key, destination)
        except (OSError, ValueError) as error:
            print(f"bindgen-cache: 缓存安装失败，使用本次编译的生成器：{error}", file=sys.stderr)
            return built, status + "-install-failed", key
        try_evict(cache, budget_bytes(environment), keep=key)
        if not (Path(cache) / "entries" / key).exists():
            return destination, "evicted", key
        return destination, status, key


def report(cache):
    cache = Path(cache)
    rows = []
    entries = cache / "entries"
    if entries.is_dir():
        for entry in entries.iterdir():
            manifest = manifest_valid(entry)
            rows.append({"entry": entry.name, "valid": manifest is not None,
                         "bytes": entry_size(manifest) if manifest else 0,
                         "last_used_at": manifest.get("last_used_at") if manifest else None})
    return {"path": str(cache), "entries": rows, "bytes": sum(row["bytes"] for row in rows)}
