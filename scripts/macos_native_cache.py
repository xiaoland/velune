#!/usr/bin/env python3
"""Shared, content-addressed pre-signing macOS Rust artifacts."""

import argparse
import json
import os
import platform
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # Xcode script phases run Python 3.9 and import this through build-support.
    tomllib = None

sys.path.insert(0, str(Path(__file__).resolve().parent))

from build_files import write
from build_inputs import (
    content_snapshot_identity,
    macos_native_environment_problem,
    macos_native_snapshot,
)
from build_lock import FileLock
from build_source import digest, snapshot_identity, source_provenance
from remote_build import ROOT, local_setting

SCHEMA = 1
DEFAULT_BUDGET_GIB = 10.0
LIBRARY = "libvelune_bindings.dylib"
HELPER = "velune"


def configured_cache_root(environment, cache, root, setting, directory):
    if cache is not None:
        return Path(cache)
    if configured := local_setting(setting, root, environment):
        path = Path(configured)
        return path if path.is_absolute() else None
    configured_volume = local_setting("VELUNE_BUILD_VOLUME", root, environment)
    volume = Path(configured_volume) if configured_volume else None
    return volume / ".dev-cache" / directory if volume and volume.is_absolute() and os.path.ismount(volume) else None


def cache_root(environment, cache=None, root=ROOT):
    return configured_cache_root(environment, cache, root, "VELUNE_MACOS_NATIVE_CACHE", "velune-macos-native")


def budget_bytes(environment):
    try:
        value = float(environment.get("VELUNE_MACOS_NATIVE_CACHE_BUDGET_GIB", str(DEFAULT_BUDGET_GIB)))
    except ValueError:
        value = DEFAULT_BUDGET_GIB
    return max(0, int(value * 1024 ** 3))


def run_text(command, environment):
    return subprocess.check_output(command, text=True, stderr=subprocess.DEVNULL, env=environment).strip()


def file_record(path, *, contents=True, logical_path=None):
    path = Path(path).resolve(strict=True)
    info = path.stat()
    record = [logical_path or str(path), info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns]
    if contents and stat.S_ISREG(info.st_mode):
        record.append(digest(path))
    return record


def tree_metadata(path):
    path = Path(path)
    if not path.is_dir():
        return ["missing"]
    result = {}
    root = os.fspath(path)
    for directory, folders, files in os.walk(root, followlinks=False):
        relative_base = os.path.relpath(directory, root)
        prefix = "" if relative_base == "." else relative_base + "/"
        for name in sorted(folders + files):
            item = os.path.join(directory, name)
            relative = prefix + name
            info = os.lstat(item)
            if stat.S_ISLNK(info.st_mode):
                result[relative] = ["link", os.readlink(item), info.st_ctime_ns]
            elif stat.S_ISDIR(info.st_mode):
                result[relative] = ["dir", info.st_ctime_ns]
            elif stat.S_ISREG(info.st_mode):
                result[relative] = ["file", digest(item), info.st_size, info.st_ino, info.st_mtime_ns, info.st_ctime_ns]
            else:
                result[relative] = ["other", info.st_mode, info.st_ctime_ns]
    return result


def command_tokens(value):
    if not value:
        return []
    try:
        return shlex.split(value)
    except ValueError:
        return [value]


def command_path(name_or_path, environment):
    tokens = command_tokens(name_or_path)
    if not tokens:
        return None
    executable = tokens[0]
    if os.sep in executable:
        return executable if Path(executable).is_file() else None
    return shutil.which(executable, path=environment.get("PATH"))


def run_combined(command, environment):
    result = subprocess.run(command, capture_output=True, text=True, env=environment)
    if result.returncode:
        raise subprocess.CalledProcessError(result.returncode, command, result.stdout, result.stderr)
    return (result.stdout + result.stderr).strip()


def command_version(executable, environment):
    for flag in ("--version", "-v"):
        try:
            return run_combined([executable, flag], environment)
        except (OSError, subprocess.SubprocessError):
            continue
    return ""


def xcrun_find(name, environment):
    if platform.system() != "Darwin":
        return None
    try:
        path = run_text(["xcrun", "--find", name], environment)
    except (OSError, subprocess.SubprocessError):
        return None
    return path if path and Path(path).is_file() else None


def scrub_credentials(value):
    if isinstance(value, dict):
        return {key: scrub_credentials(item) for key, item in value.items()
                if key not in {"token", "password", "secret", "credential-provider"}}
    if isinstance(value, list):
        return [scrub_credentials(item) for item in value]
    return value


CARGO_CONFIG_IGNORED_TABLES = {
    "alias", "cache", "doc", "future-incompat-report", "http", "install", "net", "term",
}
CARGO_CONFIG_IGNORED_BUILD_KEYS = {
    "dep-info-basedir", "frozen", "jobs", "offline", "pipelining", "target-dir", "verbose",
}
CARGO_CONFIG_TARGET_OUTPUT_KEYS = {"ar", "link-args", "linker", "rustflags"}
MBX_CONFIG_OUTPUT_KEYS = {
    "ar_determinism", "blaze", "build_script_execution", "cache_dir", "cc", "cc_store_path_specific",
    "eager_incremental", "incremental", "learned_incremental", "seed_incremental",
    "shared_incremental", "shared_incremental_any_path", "share_out_dir", "share_workspace_root",
    "wrap_existing_wrapper",
}


def cargo_config_relevant(data):
    result = {}
    for key, value in data.items():
        if key in CARGO_CONFIG_IGNORED_TABLES:
            continue
        if key == "build" and isinstance(value, dict):
            selected = {name: item for name, item in value.items() if name not in CARGO_CONFIG_IGNORED_BUILD_KEYS}
        elif key == "target" and isinstance(value, dict):
            selected = {}
            for target, settings in value.items():
                if isinstance(settings, dict):
                    picked = {name: item for name, item in settings.items() if name in CARGO_CONFIG_TARGET_OUTPUT_KEYS}
                    if picked:
                        selected[target] = picked
                else:
                    selected[target] = settings
        elif key in {"registry", "registries"}:
            selected = scrub_credentials(value)
        else:
            selected = value
        if selected not in ({}, []):
            result[key] = selected
    return result


def mbx_config_relevant(data):
    result = {key: data[key] for key in sorted(MBX_CONFIG_OUTPUT_KEYS) if key in data}
    if "linker" in data:
        result["linker"] = data["linker"]
    if isinstance(data.get("target"), dict) and "root" in data["target"]:
        result["target"] = {"root": data["target"]["root"]}
    return result


def collect_linker_values(value, in_linker=False):
    if isinstance(value, str):
        if in_linker and value not in {"auto", "system"}:
            yield value
    elif isinstance(value, dict):
        for key, item in value.items():
            yield from collect_linker_values(item, in_linker or key == "linker")
    elif isinstance(value, list):
        for item in value:
            yield from collect_linker_values(item, in_linker)


def add_toml_input(inputs, label, path, relevant):
    try:
        data = tomllib.loads(Path(path).read_text())
    except (OSError, ValueError, tomllib.TOMLDecodeError):
        inputs[label] = file_record(path, logical_path=label)
        return []
    selected = relevant(data)
    inputs[label] = ["toml", selected]
    return list(collect_linker_values(selected))


def merge_config(lower, higher):
    if isinstance(lower, dict) and isinstance(higher, dict):
        merged = dict(lower)
        for key, value in higher.items():
            merged[key] = merge_config(lower[key], value) if key in lower else value
        return merged
    if isinstance(lower, list) and isinstance(higher, list):
        return lower + higher
    return higher


def cargo_config_file(directory):
    plain = directory / ".cargo" / "config"
    if plain.is_file():
        return plain
    extended = directory / ".cargo" / "config.toml"
    return extended if extended.is_file() else None


def cargo_home_config_file(cargo_home):
    plain = cargo_home / "config"
    if plain.is_file():
        return plain
    extended = cargo_home / "config.toml"
    return extended if extended.is_file() else None


def cargo_config_paths(root, cargo_home):
    high_to_low = [path for directory in (root, *root.parents) if (path := cargo_config_file(directory))]
    low_to_high = list(reversed(high_to_low))
    if home_config := cargo_home_config_file(cargo_home):
        low_to_high.insert(0, home_config)
    return low_to_high


def add_cargo_config_input(inputs, root, environment):
    home = Path(environment.get("HOME") or Path.home())
    cargo_home = Path(environment.get("CARGO_HOME") or home / ".cargo")
    merged = {}
    invalid = []
    for path in cargo_config_paths(root, cargo_home):
        try:
            merged = merge_config(merged, tomllib.loads(path.read_text()))
        except (OSError, ValueError, tomllib.TOMLDecodeError):
            invalid.append(digest(path))
    selected = cargo_config_relevant(merged)
    if invalid:
        selected["invalid-files"] = sorted(invalid)
    if selected:
        inputs["config:cargo:effective"] = ["toml", selected]
    return list(collect_linker_values(selected))


def add_config_inputs(inputs, root, environment):
    if tomllib is None:
        raise ValueError("当前 Python 没有 tomllib，无法核验 Cargo 配置")
    linker_values = add_cargo_config_input(inputs, root, environment)
    home = Path(environment.get("HOME") or Path.home())
    if goenv := environment.get("GOENV"):
        if goenv == "off":
            inputs["config:go:<goenv>"] = ["disabled"]
        elif Path(goenv).is_file():
            inputs["config:go:<goenv>"] = file_record(goenv, logical_path="config:go:<goenv>")
    else:
        default_go_env = home / "Library/Application Support/go/env"
        if default_go_env.is_file():
            inputs["config:go:<goenv>"] = file_record(default_go_env, logical_path="config:go:<goenv>")

    home_mbx = home / "Library/Application Support/mbx/config.toml"
    for label, config in (("config:mbx:<mbx-home>/config.toml", home_mbx), ("config:mbx:<worktree>/.mbx.toml", root / ".mbx.toml")):
        if config.is_file():
            linker_values.extend(add_toml_input(inputs, label, config, mbx_config_relevant))
    return linker_values


def rust_linker_requests(environment):
    requests = {"ld"}
    for name, value in environment.items():
        if value and name.startswith("CARGO_TARGET_") and name.endswith("_LINKER"):
            requests.add(value)
    for name in ("RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
        value = environment.get(name) or ""
        separators = "\x1f" if "\x1f" in value else None
        tokens = value.split(separators) if separators else command_tokens(value)
        for index, token in enumerate(tokens):
            if token.startswith("-Clinker="):
                requests.add(token.split("=", 1)[1])
            elif token == "-C" and index + 1 < len(tokens) and tokens[index + 1].startswith("linker="):
                requests.add(tokens[index + 1].split("=", 1)[1])
    return requests


def system_toolchain_executable(path, name, environment):
    if path in ("/usr/bin/" + name, "/bin/" + name):
        return xcrun_find(name, environment) or path
    return path


def add_executable_input(inputs, label, path, environment, arguments=None):
    entry = {"executable": file_record(path, logical_path=label),
             "version": command_version(path, environment)}
    if arguments:
        entry["arguments"] = arguments
    inputs[label] = entry


def add_linker_inputs(inputs, requests, environment):
    for index, request in enumerate(sorted(filter(None, requests))):
        tokens = command_tokens(request)
        path = command_path(tokens[0], environment) if tokens else None
        label = f"tool:linker:{index}"
        if path is None:
            inputs[label] = ["unresolved", request]
            continue
        name = Path(tokens[0]).name
        actual = system_toolchain_executable(path, name, environment) if name in {"ld", "clang"} else path
        add_executable_input(inputs, label, actual, environment, tokens[1:])


def tool_inputs(root, environment):
    """Resolve the mutable host toolchain inputs that can affect the Rust artifacts."""
    inputs = {}
    errors = []
    cargo_path = command_path("cargo", environment)
    rustc_selector = environment.get("RUSTC") or environment.get("CARGO_BUILD_RUSTC") or "rustc"
    rustc_path = command_path(rustc_selector, environment)
    go_path = command_path(environment.get("GO") or "go", environment)
    clang_selector = environment.get("CC") or "clang"
    clang_path = command_path(clang_selector, environment) or command_path("cc", environment)
    for label, executable in (("cargo", cargo_path), ("rustc", rustc_path), ("go", go_path), ("clang", clang_path)):
        if executable is None:
            errors.append(f"找不到 {label}")
    if errors:
        raise ValueError("；".join(errors))

    inputs["tool:cargo-version"] = run_text([cargo_path, "-vV"], environment)
    rustc_version = run_text([rustc_path, "-vV"], environment)
    inputs["tool:rustc-version"] = rustc_version
    inputs["tool:rustc-arguments"] = command_tokens(rustc_selector)[1:]
    sysroot = Path(run_text([rustc_path, "--print", "sysroot"], environment))
    inputs["tool:rust-sysroot"] = str(sysroot)
    for name in ("rustc", "cargo"):
        candidate = sysroot / "bin" / name
        if candidate.is_file():
            inputs["tool:rust-toolchain:bin/" + name] = file_record(candidate, logical_path="rust-toolchain/bin/" + name)
    for pattern in ("librustc_driver*", "libLLVM*"):
        for library in sorted((sysroot / "lib").glob(pattern)):
            if library.is_file():
                inputs["tool:rust-toolchain:lib/" + library.name] = file_record(
                    library, logical_path="rust-toolchain/lib/" + library.name)
    host = next((line.split(":", 1)[1].strip() for line in rustc_version.splitlines() if line.startswith("host:")), "")
    if host:
        inputs["tool:rust-toolchain:stdlib"] = tree_metadata(sysroot / "lib/rustlib" / host / "lib")
        inputs["tool:rust-toolchain:rustlib-bin"] = tree_metadata(sysroot / "lib/rustlib" / host / "bin")

    inputs["tool:go-version"] = run_text([go_path, "version"], environment)
    goroot = Path(run_text([go_path, "env", "GOROOT"], environment))
    inputs["tool:go-root"] = str(goroot)
    go_binary = goroot / "bin/go"
    if go_binary.is_file():
        inputs["tool:go-binary"] = file_record(go_binary, logical_path="go/bin/go")
    inputs["tool:go-src"] = tree_metadata(goroot / "src")
    inputs["tool:go-tools"] = tree_metadata(goroot / "pkg/tool")

    clang_actual = system_toolchain_executable(clang_path, "clang", environment)
    inputs["tool:clang-version"] = run_text([clang_path, "--version"], environment)
    inputs["tool:clang"] = file_record(clang_actual, logical_path="tool:clang")
    inputs["tool:clang-arguments"] = command_tokens(clang_selector)[1:]
    if platform.system() == "Darwin":
        inputs["tool:sdk-build"] = run_text(["xcrun", "--sdk", "macosx", "--show-sdk-build-version"], environment)
        inputs["tool:sdk-version"] = run_text(["xcrun", "--sdk", "macosx", "--show-sdk-version"], environment)
        inputs["tool:xcodebuild-version"] = run_text(["xcodebuild", "-version"], environment)
    inputs["tool:machine"] = [platform.machine(), platform.system(), platform.release()]

    mbx = shutil.which("mbx", path=environment.get("PATH"))
    if mbx:
        inputs["tool:mbx"] = file_record(mbx, logical_path="tool:mbx")
    for directory in environment.get("PATH", "").split(os.pathsep):
        if not directory:
            continue
        pointer = (Path(directory) / "mbx-target")
        if pointer.is_file():
            selected = pointer.read_text().partition("\n")[0]
            if Path(selected).is_file():
                inputs["tool:mbx:selected"] = file_record(selected, logical_path="tool:mbx-target")
            break

    linker_requests = rust_linker_requests(environment)
    linker_requests.update(add_config_inputs(inputs, root, environment))
    add_linker_inputs(inputs, linker_requests, environment)
    return inputs


def native_inputs(root, profile, purpose, environment=None):
    environment = dict(os.environ if environment is None else environment)
    root = Path(root).resolve()
    snapshot = macos_native_snapshot(root, profile, purpose, environment)
    snapshot.update(tool_inputs(root, environment))
    return snapshot


def input_identities(snapshot):
    return {"semantic": content_snapshot_identity(snapshot), "volatile": snapshot_identity(snapshot)}


def enforce_pre_signing(path):
    if platform.system() != "Darwin":
        return
    result = subprocess.run(["codesign", "-dv", "--verbose=4", str(path)], capture_output=True, text=True)
    if result.returncode:
        raise ValueError(f"原生产物不是可校验的 Mach-O：{path}")
    if "Authority=" in result.stderr:
        raise ValueError(f"拒绝把已按工作树签名的产物写入共享缓存：{path}")


def clone_file(source, destination):
    source, destination = Path(source), Path(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".clone-", dir=destination.parent)
    os.close(fd)
    os.unlink(temporary)
    try:
        if platform.system() == "Darwin":
            subprocess.run(["/bin/cp", "-cp", str(source), temporary], check=True)
        else:
            shutil.copy2(source, temporary)
        os.replace(temporary, destination)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def payload_files(payload):
    files = {}
    for path in sorted(payload.rglob("*")):
        relative = path.relative_to(payload).as_posix()
        if path.is_symlink() or (path.exists() and not path.is_file() and not path.is_dir()):
            raise ValueError(f"缓存产物含不安全文件：{relative}")
        if path.is_file():
            info = path.stat()
            files[relative] = {"sha256": digest(path), "size": info.st_size, "mode": stat.S_IMODE(info.st_mode)}
    for required in (LIBRARY, HELPER, "rust-licenses.txt", "bindings"):
        if required not in files and not (payload / required).is_dir():
            raise ValueError(f"缓存产物缺少 {required}")
    if not any(name.startswith("bindings/") and name.endswith(".swift") for name in files):
        raise ValueError("缓存产物缺少 Swift bindings")
    if not any(name.startswith("bindings/.velune-bindgen/") for name in files):
        raise ValueError("缓存产物缺少 bindings 生成器")
    return files


def manifest_shape(entry, key=None):
    try:
        manifest = json.loads((entry / "manifest.json").read_text())
        if manifest.get("schema") != SCHEMA or not isinstance(manifest.get("files"), dict):
            return None
        if key is not None and manifest.get("key") != key:
            return None
        for expected in manifest["files"].values():
            if not isinstance(expected, dict) or not isinstance(expected.get("size"), int):
                return None
        return manifest
    except (OSError, ValueError, TypeError, AttributeError):
        return None


def manifest_valid(entry, key=None):
    try:
        manifest = manifest_shape(entry, key)
        if manifest is None:
            return None
        payload = entry / "payload"
        seen = set()
        for relative, expected in manifest["files"].items():
            path = Path(relative)
            if path.is_absolute() or ".." in path.parts:
                return None
            target = payload / relative
            if not target.is_file() or target.is_symlink():
                return None
            info = target.stat()
            if (info.st_size != expected.get("size") or stat.S_IMODE(info.st_mode) != expected.get("mode")
                    or digest(target) != expected.get("sha256")):
                return None
            seen.add(relative)
        actual = {path.relative_to(payload).as_posix() for path in payload.rglob("*") if path.is_file()}
        if actual != seen:
            return None
        return manifest
    except (OSError, ValueError, TypeError, AttributeError):
        return None


def clone_tree(source, destination):
    for path in sorted(Path(source).rglob("*")):
        if path.is_file():
            clone_file(path, Path(destination) / path.relative_to(source))


def tree_matches(manifest, directory):
    try:
        directory = Path(directory)
        actual = {path.relative_to(directory).as_posix() for path in directory.rglob("*") if path.is_file()}
        if actual != set(manifest["files"]):
            return False
        for relative, expected in manifest["files"].items():
            path = directory / relative
            if not path.is_file() or path.is_symlink():
                return False
            info = path.stat()
            if (stat.S_IMODE(info.st_mode) != expected.get("mode") or info.st_size != expected.get("size")
                    or digest(path) != expected.get("sha256")):
                return False
        return True
    except (OSError, KeyError, TypeError):
        return False


def replace_tree(source, destination):
    source, destination = Path(source), Path(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    backup = destination.with_name(destination.name + ".old")
    if backup.exists():
        shutil.rmtree(backup)
    if destination.exists():
        os.rename(destination, backup)
    try:
        os.rename(source, destination)
    except BaseException:
        if backup.exists() and not destination.exists():
            os.rename(backup, destination)
        raise
    if backup.exists():
        shutil.rmtree(backup)


def save_manifest(entry, manifest):
    write(Path(entry) / "manifest.json", (json.dumps(manifest, sort_keys=True, indent=2) + "\n").encode())


def entry_size(manifest):
    return sum(item.get("size", 0) for item in manifest.get("files", {}).values())


def evict(cache, budget, keep=None):
    entries = Path(cache) / "entries"
    rows = []
    total = 0
    if not entries.is_dir():
        return
    for entry in entries.iterdir():
        if not entry.is_dir():
            continue
        manifest = manifest_shape(entry)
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


def cleanup_staging(cache):
    staging = Path(cache) / ".staging"
    if staging.is_dir():
        for path in staging.iterdir():
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            else:
                path.unlink(missing_ok=True)


def output_plan(root, key):
    directory = Path(root) / "build-output/native-reuse" / key
    bindings = directory / "bindings"
    return {
        "directory": str(directory),
        "library": str(directory / LIBRARY),
        "helper": str(directory / HELPER),
        "bindings": str(bindings),
        "generator": str(bindings / ".velune-bindgen" / "velune-bindgen"),
        "licenses": str(directory / "rust-licenses.txt"),
    }


def disabled_plan(root, reason):
    return {"status": "disabled", "reason": reason, "key": None, "volatile": None,
            "cargo_started": True, **output_plan(root, "uncached")}


def cleanup_extractions(root, keep):
    directory = Path(root) / "build-output/native-reuse"
    if not directory.is_dir():
        return
    for path in directory.iterdir():
        if path.name != keep and path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)


def prepare(root, profile, purpose, environment=None, cache=None):
    root = Path(root).resolve()
    environment = dict(os.environ if environment is None else environment)
    cache = cache_root(environment, cache, root)
    if cache is None:
        return disabled_plan(root, "未配置共享缓存或缓存路径不是绝对路径")
    if problem := macos_native_environment_problem(environment):
        return disabled_plan(root, problem)
    try:
        inputs = native_inputs(root, profile, purpose, environment)
        identity = input_identities(inputs)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        return disabled_plan(root, f"无法核验原生构建输入：{error}")
    key = identity["semantic"]
    plan = {"key": key, "volatile": identity["volatile"], **output_plan(root, key)}
    entry = Path(cache) / "entries" / key
    try:
        with FileLock(Path(cache) / "cache.lock"):
            cleanup_staging(cache)
            manifest = manifest_valid(entry, key)
            if manifest is None:
                if entry.exists():
                    shutil.rmtree(entry)
                evict(cache, budget_bytes(environment))
                cleanup_extractions(root, key)
                return {"status": "miss", "reason": "没有可核验的完整缓存条目", "cargo_started": True, **plan}
            destination = Path(plan["directory"])
            if not tree_matches(manifest, destination):
                staging_parent = destination.parent
                staging_parent.mkdir(parents=True, exist_ok=True)
                with tempfile.TemporaryDirectory(prefix=".extract-", dir=staging_parent) as temporary:
                    clone_tree(entry / "payload", temporary)
                    replace_tree(temporary, destination)
            if not tree_matches(manifest, destination):
                return {"status": "miss", "reason": "缓存复制结果未通过校验", "cargo_started": True, **plan}
            manifest["last_used_at"] = time.time()
            save_manifest(entry, manifest)
            evict(cache, budget_bytes(environment), keep=key)
            cleanup_extractions(root, key)
            return {"status": "hit", "reason": "命中相同 Rust 输入的未签名产物", "cargo_started": False, **plan}
    except Exception as error:
        return {"status": "miss", "reason": f"缓存读取失败，退回 Cargo 构建：{error}", "cargo_started": True, **plan}


def publish(root, profile, purpose, key, volatile, library, helper, bindings, licenses, environment=None, cache=None):
    root = Path(root).resolve()
    environment = dict(os.environ if environment is None else environment)
    cache = cache_root(environment, cache, root)
    if cache is None:
        return {"status": "skipped", "reason": "未配置共享缓存或缓存路径不是绝对路径"}
    try:
        identity = input_identities(native_inputs(root, profile, purpose, environment))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        return {"status": "skipped", "reason": f"无法复核原生构建输入：{error}"}
    if identity["semantic"] != key or identity["volatile"] != volatile:
        return {"status": "skipped", "reason": "构建前后输入不一致，产物不入库"}
    try:
        enforce_pre_signing(library)
        enforce_pre_signing(helper)
    except (OSError, ValueError) as error:
        return {"status": "skipped", "reason": str(error)}
    entry = Path(cache) / "entries" / key
    try:
        with FileLock(Path(cache) / "cache.lock"):
            cleanup_staging(cache)
            existing = manifest_valid(entry, key)
            if existing is not None:
                existing["last_used_at"] = time.time()
                save_manifest(entry, existing)
                evict(cache, budget_bytes(environment), keep=key)
                if not entry.exists():
                    return {"status": "evicted", "reason": "条目超过缓存预算，未保留", "key": key}
                return {"status": "existing", "reason": "相同输入已由并发构建先入库", "key": key}
            if entry.exists():
                shutil.rmtree(entry)
            staging_root = Path(cache) / ".staging"
            staging_root.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(prefix="publish-", dir=staging_root) as temporary:
                staged = Path(temporary) / "entry"
                payload = staged / "payload"
                clone_file(library, payload / LIBRARY)
                clone_file(helper, payload / HELPER)
                clone_tree(bindings, payload / "bindings")
                clone_file(licenses, payload / "rust-licenses.txt")
                files = payload_files(payload)
                try:
                    provenance = source_provenance(root)
                except (OSError, ValueError, subprocess.SubprocessError):
                    provenance = {}
                manifest = {"schema": SCHEMA, "key": key, "profile": profile, "created_at": time.time(),
                            "last_used_at": time.time(), "files": files, "source": provenance}
                save_manifest(staged, manifest)
                if manifest_valid(staged, key) is None:
                    return {"status": "skipped", "reason": "入库前校验失败", "key": key}
                Path(cache, "entries").mkdir(parents=True, exist_ok=True)
                os.rename(staged, entry)
            evict(cache, budget_bytes(environment), keep=key)
            if not entry.exists():
                return {"status": "evicted", "reason": "条目超过缓存预算，未保留", "key": key}
            return {"status": "published", "reason": "未签名原生产物已入库", "key": key}
    except Exception as error:
        return {"status": "skipped", "reason": f"缓存写入失败，已跳过入库：{error}", "key": key}


def report(cache):
    cache = Path(cache)
    rows = []
    total = files = 0
    entries = cache / "entries"
    if entries.is_dir():
        for entry in entries.iterdir():
            manifest = manifest_valid(entry)
            size = entry_size(manifest) if manifest else sum(
                path.stat().st_size for path in entry.rglob("*") if path.is_file())
            count = len(manifest.get("files", {})) if manifest else len([p for p in entry.rglob("*") if p.is_file()])
            rows.append({"entry": entry.name, "bytes": size, "files": count, "valid": manifest is not None,
                         "last_used_at": manifest.get("last_used_at") if manifest else None})
            total += size
            files += count
    return {"path": str(cache), "entries": rows, "bytes": total, "files": files}


def main(argv=None):
    parser = argparse.ArgumentParser(description="Validate, publish and reuse unsigned macOS Rust artifacts.")
    sub = parser.add_subparsers(dest="action", required=True)
    prepare_parser = sub.add_parser("prepare")
    prepare_parser.add_argument("--root", type=Path, default=Path.cwd())
    prepare_parser.add_argument("--profile", choices=("dev", "release"), required=True)
    prepare_parser.add_argument("--purpose", choices=("development", "daily"), required=True)
    prepare_parser.add_argument("--cache", type=Path)
    prepare_parser.add_argument("--plan-out", type=Path)
    publish_parser = sub.add_parser("publish")
    publish_parser.add_argument("--root", type=Path, default=Path.cwd())
    publish_parser.add_argument("--profile", choices=("dev", "release"), required=True)
    publish_parser.add_argument("--purpose", choices=("development", "daily"), required=True)
    publish_parser.add_argument("--cache", type=Path)
    publish_parser.add_argument("--key", required=True)
    publish_parser.add_argument("--volatile", required=True)
    publish_parser.add_argument("--library", type=Path, required=True)
    publish_parser.add_argument("--helper", type=Path, required=True)
    publish_parser.add_argument("--bindings", type=Path, required=True)
    publish_parser.add_argument("--licenses", type=Path, required=True)
    report_parser = sub.add_parser("report")
    report_parser.add_argument("--cache", type=Path, default=None)
    args = parser.parse_args(argv)
    environment = dict(os.environ)
    try:
        if args.action == "prepare":
            result = prepare(args.root, args.profile, args.purpose, environment, args.cache)
        elif args.action == "publish":
            result = publish(args.root, args.profile, args.purpose, args.key, args.volatile, args.library, args.helper,
                             args.bindings, args.licenses, environment, args.cache)
        else:
            cache = args.cache or cache_root(environment)
            result = report(cache) if cache is not None else {"status": "disabled", "reason": "未配置共享缓存"}
        data = (json.dumps(result, ensure_ascii=False, sort_keys=True) + "\n").encode()
        if args.action == "prepare" and args.plan_out:
            write(args.plan_out, data)
        sys.stdout.buffer.write(data)
        return 0
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"macos-native-cache: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
