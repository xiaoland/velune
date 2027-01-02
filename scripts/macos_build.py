
import json
import os
import platform
import plistlib
import shutil
import stat
import subprocess
import sys
from pathlib import Path

from build_source import digest, is_git_checkout, snapshot_identity, source_provenance


def artifact_identity(root, profile, purpose):
    from macos_identity import app_bundle_path
    bundle = app_bundle_path(root, profile, purpose)
    info_path = bundle / "Contents/Info.plist"
    paths = [str(info_path.relative_to(root)),
             str((bundle / "Contents/Frameworks/libvelune_bindings.dylib").relative_to(root)),
             str((bundle / "Contents/Resources/build-manifest.json").relative_to(root)),
             str((bundle.parent / "binary-sha256.txt").relative_to(root))]
    if info_path.is_file():
        executable = plistlib.loads(info_path.read_bytes()).get("CFBundleExecutable")
        if isinstance(executable, str) and executable and Path(executable).name == executable:
            paths.append(str((bundle / "Contents/MacOS" / executable).relative_to(root)))
    return {path: digest(root / path) for path in paths if (root / path).is_file()}


def verify_macos_signature(bundle, certificate=None):
    command = ["/usr/bin/codesign", "--verify", "--deep", "--strict"]
    if certificate is not None:
        command.append(f'-R=certificate leaf = H"{certificate}"')
    result = subprocess.run([*command, str(bundle)], capture_output=True, text=True)
    if result.returncode:
        raise ValueError(f"Mac 构建包签名校验失败：{result.stderr.strip()}")


def verify_macos_outputs(root, profile, purpose, receipt, certificate=None):
    from macos_identity import app_bundle_path, identity, validate_bundle

    bundle = app_bundle_path(root, profile, purpose)
    context = validate_bundle(bundle, purpose=purpose)
    if context != identity(root, purpose, allocate=False)["context"]:
        raise ValueError("Mac 构建包的身份与当前用途或工作树不符")

    artifacts = artifact_identity(root, profile, purpose)
    executable = str((bundle / "Contents/MacOS" / context["executable"]).relative_to(root))
    bindings = str((bundle / "Contents/Frameworks/libvelune_bindings.dylib").relative_to(root))
    manifest_path = bundle / "Contents/Resources/build-manifest.json"
    if not {executable, bindings, str(manifest_path.relative_to(root))} <= artifacts.keys() or artifacts != receipt["artifacts"]:
        raise ValueError("Mac 构建包产物与构建回执不符，请重新请求构建")
    manifest = json.loads(manifest_path.read_text())
    provenance = source_provenance(root)
    if (manifest["execution_context"] != context or manifest["profile"] != profile
            or manifest["purpose"] != purpose
            or any(manifest[key] != provenance[key] for key in ("source_commit", "dirty"))):
        raise ValueError("Mac 构建包的构建来源与当前工作树不符，请重新请求构建")
    verify_macos_signature(bundle, certificate)
    build = {
        "app": str(bundle),
        "executableSHA256": artifacts[executable],
        "bindingsSHA256": artifacts[bindings],
    }
    return build, manifest


def local_macos_swiftpm(environment):
    if any(environment.get(name) for name in ("CI", "TOOLCHAINS", "SWIFT_EXEC", "SWIFT_EXEC_MANIFEST", "XCBUILD_TOOL", "CC", "CXX")):
        return None
    selection = Path.home() / ".config/velune/macos-swiftpm"
    if not selection.exists() and not selection.is_symlink():
        return None
    bin_dir = selection.resolve(strict=True) / "usr/bin"
    for name in ("swift", "swift-package", "swift-build"):
        path = bin_dir / name
        if not path.is_file() or not os.access(path, os.X_OK):
            raise ValueError(f"本机 SwiftPM 工具链缺少可执行文件：{path}")
    return bin_dir


def npm_runtime_matches(root):
    sources = root / "packages/agent-runtime/runtime-support"
    runtime = root / "build-output/runtime-support"
    try:
        if not (runtime / "THIRD_PARTY_NOTICES.md").is_file():
            return False
        for name in ("package.json", "package-lock.json"):
            if (runtime / name).read_bytes() != (sources / name).read_bytes():
                return False
        expected = json.loads((sources / "package-lock.json").read_text())["packages"]
        installed = json.loads((runtime / "node_modules/.package-lock.json").read_text())["packages"]
        if installed.keys() - expected.keys():
            return False
        for path, package in expected.items():
            if not path or package.get("dev") or (package.get("optional") and path not in installed):
                continue
            if any(installed[path].get(key) != package.get(key) for key in ("version", "resolved", "integrity")):
                return False
            manifest = json.loads((runtime / path / "package.json").read_text())
            if manifest["version"] != package["version"]:
                return False
        return True
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return False


def prepare_runtime_support(root, environment):
    if not npm_runtime_matches(root):
        install = subprocess.run(["bash", "scripts/install-runtime-support.sh"], cwd=root, env=environment)
        if install.returncode:
            return install.returncode
    return subprocess.run([sys.executable, "scripts/install-xurl.py", "--ensure"],
                          cwd=root, env=environment).returncode


def macos_build_inputs(root, args, environment):
    if (args.platform != "macos" or not args.reuse_macos_build or sys.platform != "darwin"
            or environment.get("CI") or (args.profile, args.purpose) not in (("dev", "development"), ("release", "daily"))):
        return None
    certificate = environment["VELUNE_MACOS_SIGNING_SELECTOR"]
    overrides = ("CC", "CXX", "CPPFLAGS", "CFLAGS", "CXXFLAGS", "LDFLAGS", "GO", "SDKROOT",
                 "CPATH", "LIBRARY_PATH", "TOOLCHAINS", "SWIFT_EXEC", "SWIFT_EXEC_MANIFEST", "MACOSX_DEPLOYMENT_TARGET",
                 "CARGO_ENCODED_RUSTFLAGS", "CARGO_INCREMENTAL", "XCBUILD_TOOL", "XCODE_XCCONFIG_FILE", "BASH_ENV",
                 "GOARCH", "GOOS", "GOEXPERIMENT", "GOTOOLCHAIN", "SWIFT_DETERMINISTIC_HASHING")
    prefixes = ("CARGO_BUILD_", "CARGO_PROFILE_", "CARGO_TARGET_", "CARGO_SOURCE_", "RUSTFLAGS",
                "RUSTC", "CC_", "CXX_", "CGO_", "GOFLAGS", "GOENV", "DYLD_", "SWIFTPM_")
    if any(value and name != "CARGO_BUILD_JOBS" and (name in overrides or name.startswith(prefixes))
           for name, value in environment.items()):
        return None
    try:
        if not is_git_checkout(root):
            return None
        home = Path.home()
        cargo_home = Path(environment.get("CARGO_HOME") or home / ".cargo")
        if any((directory / name).exists() for directory in
               [cargo_home, *(parent / ".cargo" for parent in root.parents)] for name in ("config", "config.toml")):
            return None
        if (home / "Library/Application Support/go/env").exists():
            return None
        swift_configs = (root / ".swiftpm/configuration", home / ".swiftpm/configuration",
                         home / "Library/org.swift.swiftpm/configuration")
        if any((directory / name).exists() for directory in swift_configs for name in ("mirrors.json", "registries.json")):
            return None
        swift_state = root / ".build/workspace-state.json"
        if swift_state.is_file():
            dependencies = json.loads(swift_state.read_text())["object"]["dependencies"]
            if any(item["state"]["name"] != "sourceControlCheckout" for item in dependencies):
                return None

        runtime = root / "build-output/runtime-support"
        modules = runtime / "node_modules"
        if (not (modules / "huihua").is_dir()
                or not os.access(runtime / "xurl/bin/xurl", os.X_OK)):
            return None
        inputs = {**source_provenance(root), "sdk": subprocess.check_output(
            ["xcrun", "--sdk", "macosx", "--show-sdk-build-version"], text=True, stderr=subprocess.DEVNULL,
        ).strip()}
        inputs["signing_certificate"] = certificate
        if environment.get("VELUNE_APPLE_REMOTE_BUILD") == "1" and environment.get("VELUNE_APPLE_REMOTE_IDENTITY"):
            inputs["apple_remote_toolchain"] = environment["VELUNE_APPLE_REMOTE_IDENTITY"]
        # Admission prepends its own forwarding directory; a build and its pre-admission probe are otherwise alike.
        gate = str(Path(__file__).resolve().parent / "admission-bin")
        search_path = os.pathsep.join(part for part in environment.get("PATH", "").split(os.pathsep) if part != gate)
        inputs["env:PATH"] = search_path
        for name in ("CARGO_BUILD_JOBS", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "DEVELOPER_DIR"):
            inputs["env:" + name] = environment.get(name, "")
        tools = ("cargo", "rustc", "go", "swift", "xcrun", "xcodebuild", "codesign")
        executables = {name: shutil.which(name, path=search_path) for name in tools}
        if not all(executables.values()):
            return None
        # mise exports the selected Go installation even for an unmodified toolchain.
        if goroot := environment.get("GOROOT"):
            default = subprocess.check_output([executables["go"], "env", "GOROOT"], text=True,
                                              env={k: v for k, v in environment.items() if k != "GOROOT"},
                                              stderr=subprocess.DEVNULL).strip()
            if goroot != default:
                return None
            executables["go:toolchain"] = Path(goroot) / "bin/go"
        swiftpm = environment.get("VELUNE_MACOS_SWIFTPM_BIN") if args.purpose == "development" else None
        if swiftpm:
            for name in ("swift", "swift-package", "swift-build"):
                executables[f"local-swiftpm:{name}"] = Path(swiftpm) / name
            for name in ("swiftc", "clang"):
                executables[name] = subprocess.check_output(
                    ["xcrun", "--find", name], text=True, stderr=subprocess.DEVNULL,
                ).strip()
        mbx = shutil.which("mbx", path=search_path)
        mbx_pointer = Path(executables["cargo"]).resolve(strict=True).with_name("mbx-target")
        if mbx:
            executables["mbx"] = mbx
        if mbx_pointer.is_file():
            selected_mbx = mbx_pointer.read_text().partition("\n")[0]
            inputs["mbx:shim-target"] = selected_mbx
            if Path(selected_mbx).is_absolute() and os.access(selected_mbx, os.X_OK):
                executables["mbx:shim"] = selected_mbx
        if mbx or mbx_pointer.is_file():
            inputs.update(("env:" + name, value) for name, value in environment.items() if name.startswith("MBX_"))
            for config in (home / "Library/Application Support/mbx/config.toml", root / ".mbx.toml"):
                if config.is_file():
                    inputs[str(config)] = [digest(config), config.stat().st_ctime_ns]
        for name, executable in executables.items():
            path = Path(executable).resolve(strict=True)
            info = path.stat()
            inputs["tool:" + name] = [str(path), info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns]
        # A pre-admission hit must cover the runtime state established by the installers.
        runtime_files = [runtime / name for name in ("package.json", "package-lock.json", "THIRD_PARTY_NOTICES.md",
                                                    "xurl/bin/xurl", "xurl/REVISION", "xurl/LICENSE", "xurl/.macos-build.json")]
        def raise_walk_error(error):
            raise error

        for directory, folders, files in os.walk(modules, onerror=raise_walk_error):
            base = Path(directory)
            if any((base / name).is_symlink() for name in folders):
                return None
            runtime_files.extend(base / name for name in files)
        if modules.resolve() != modules or runtime.resolve() != runtime:
            return None
        for path in runtime_files:
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode) or path.resolve() != path:
                return None
            inputs[str(path.relative_to(runtime))] = [digest(path), info.st_mode, info.st_ctime_ns]
        return snapshot_identity(inputs), certificate
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError):
        return None


def macos_build_toolchain_matches(manifest, environment=None):
    if manifest["architecture"] != platform.machine() or manifest["macos"] != platform.mac_ver()[0]:
        return False
    environment = os.environ if environment is None else environment
    remote_identity = (environment.get("VELUNE_APPLE_REMOTE_IDENTITY")
                       if environment.get("VELUNE_APPLE_REMOTE_BUILD") == "1" else None)
    if manifest.get("native_toolchain") != (json.loads(remote_identity) if remote_identity else None):
        return False
    tools = [("swift", ["xcrun", "swiftc", "--version"]), ("xcode", ["xcodebuild", "-version"])]
    if not remote_identity:
        tools[:0] = [("rust", ["rustc", "--version"]), ("go", ["go", "version"])]
    for key, argv in tools:
        if subprocess.check_output(argv, text=True, stderr=subprocess.DEVNULL).strip() != manifest[key]:
            return False
    return True


def reusable_macos_build(root, success_path, args, command, source, extra_inputs, environment=None):
    input_digest, certificate = extra_inputs
    try:
        record = json.loads(success_path.read_text())
        if (record.get("macos_build_inputs") != input_digest or record.get("command") != command
                or record.get("exit_code") != 0 or not record.get("current")
                or record.get("profile") != args.profile or record.get("purpose") != args.purpose
                or record.get("input_before") != source or record.get("input_after") != source):
            return None
        _, manifest = verify_macos_outputs(root, args.profile, args.purpose, record, certificate)
        if macos_build_toolchain_matches(manifest, environment):
            return record
    except (OSError, ValueError, AttributeError, KeyError, TypeError, subprocess.CalledProcessError):
        pass
    return None
