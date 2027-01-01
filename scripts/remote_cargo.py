"""Select Linux Cargo verification before entering the Mac build gate."""

import argparse
import fnmatch
import os
import platform
import shlex
import subprocess
import sys
from pathlib import Path

from remote_build import ROOT, SSH, prepared_source, reachable_host, supervised, worker

VERIFICATION = {"test", "check", "clippy", "t", "c", "nextest"}
# `cargo nextest self ...` and `show-config` manage the tool, not the worktree.
NEXTEST_SUBCOMMANDS = {"run", "r", "list"}
# Cargo's target dependency sections and cfg-gated tests do not make a package
# macOS-only. Register packages that require macOS even for ordinary verification.
MACOS_ONLY_PACKAGES = frozenset()
# These xtasks only read the source, except that --update rewrites this one file.
REMOTE_XTASKS = {"graph", "wire-contract"}
WIRE_SNAPSHOT = "packages/remote/application-wire.json"
LOCAL_OPTIONS = {"--target", "--target-dir", "--artifact-dir", "--out-dir", "--config",
                 "--no-run", "--fix", "--build-plan", "--unit-graph",
                 "-h", "--help", "-V", "--version", "--list"}
LOCAL_ENV = {"CARGO_BUILD_TARGET", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR",
             "CARGO_BUILD_RUSTFLAGS", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTDOCFLAGS",
             "RUSTUP_TOOLCHAIN", "RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "SDKROOT"}


def cargo_arguments(command, root, cwd, environment):
    if not command or Path(command[0]).name != "cargo" or not cwd.is_relative_to(root):
        return None
    if any(value and (name in LOCAL_ENV or name.startswith(("CARGO_TARGET_", "VELUNE_TEST_", "VELUNE_LIVE_")))
           for name, value in environment.items()):
        return None
    args = command[1:]
    options = list(args)
    if options and options[0].startswith("+"):
        options.pop(0)
    while options and options[0] in ("-v", "-vv", "--verbose", "-q", "--quiet", "--locked", "--offline", "--frozen"):
        options.pop(0)
    subcommand = options.pop(0) if options else None
    if subcommand == "xtask":
        return args if options and options[0] in REMOTE_XTASKS else None
    if subcommand not in VERIFICATION:
        return None
    if subcommand == "nextest" and (not options or options.pop(0) not in NEXTEST_SUBCOMMANDS):
        return None

    packages = []
    while options:
        option, *options = options
        if option == "--":
            break
        flag, equals, value = option.partition("=")
        if flag in LOCAL_OPTIONS or flag.startswith("-Z"):
            return None
        if flag in ("--manifest-path", "--package", "-p", "--jobs", "-j") and not equals:
            if not options:
                return None
            value, *options = options
        if flag == "--manifest-path":
            path = Path(value)
            if path.is_absolute() or not (cwd / path).resolve().is_relative_to(root):
                return None
        if flag in ("--package", "-p"):
            packages.append(value)
        elif option.startswith("-p") and not option.startswith("--"):
            packages.append(option[2:])
    if MACOS_ONLY_PACKAGES and (not packages or any(arg in args for arg in ("--workspace", "--all"))
            or any(fnmatch.fnmatchcase(name, spec.split("@", 1)[0])
                   for name in MACOS_ONLY_PACKAGES for spec in packages)):
        return None
    return args


def configured_target(cwd, environment):
    try:
        import tomllib
    except ModuleNotFoundError:
        # Xcode's Python can run local builds, but cannot inspect Cargo's TOML for routing.
        return True
    cargo_home = Path(environment.get("CARGO_HOME", Path.home() / ".cargo")).expanduser()
    folders = [cargo_home, *(parent / ".cargo" for parent in (cwd, *cwd.parents))]
    for folder in dict.fromkeys(folders):
        for name in ("config", "config.toml"):
            path = folder / name
            try:
                with path.open("rb") as source:
                    build = tomllib.load(source).get("build", {})
            except FileNotFoundError:
                continue
            except (OSError, ValueError):
                # Keep Cargo's own diagnostics for local configuration that cannot be read.
                return True
            if not isinstance(build, dict) or {"target", "target-dir", "build-dir"}.intersection(build):
                return True
            # Cargo prefers the extensionless name if both exist.
            break
    return False


def remote_command(command, root=ROOT):
    if platform.system() != "Darwin" or any(os.environ.get(name) for name in
                                           ("VELUNE_ADMISSION_LEASE", "VELUNE_BUILD_MANAGED")):
        return None
    if command and Path(command[0]).name == "agent-build":
        command = command[1:]
    if command and Path(command[0]).resolve() == root / "scripts/admit":
        from host_admission import run_arguments
        parser = argparse.ArgumentParser(prog="scripts/admit")
        run_arguments(parser)
        admission = parser.parse_args(command[1:])
        if admission.user_priority or admission.gate_start is not None:
            return None
        command = admission.command
        if command[:1] == ["--"]:
            command = command[1:]
    cwd = Path.cwd().resolve()
    args = cargo_arguments(command, root, cwd, os.environ)
    if args is not None and not configured_target(cwd, os.environ) and (host := reachable_host(root)):
        return [sys.executable, "-B", str(root / "scripts/remote_cargo.py"), host, *args]
    return None


def main():
    host, *args = sys.argv[1:]
    cwd = Path.cwd().resolve().relative_to(ROOT)
    with prepared_source(ROOT, host, ROOT, os.environ) as key:
        code = worker(host, "cargo", key, ROOT.name, cwd, *args)
        if code == 0 and {"xtask", "wire-contract", "--update"}.issubset(args):
            code = supervised(["rsync", "-c", "-e", shlex.join(SSH),
                               f"{host}:velune-remote/worktrees/{key}/source/{WIRE_SNAPSHOT}",
                               str(ROOT / WIRE_SNAPSHOT)])
        return code


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"远端 Cargo：{error}")
