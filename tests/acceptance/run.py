#!/usr/bin/env python3
from __future__ import annotations

import argparse
import datetime
import importlib
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
CASES = HERE / "cases"
DEFAULT_BINDINGS = REPO / "build-output/acceptance/bindings"
RESULTS = REPO / "build-output/verification/acceptance"
TOOLS = ("codex", "claude", "pi", "node")


def discover() -> list[str]:
    return sorted(path.stem for path in CASES.glob("*.py") if not path.name.startswith("_"))


def git(*args: str) -> str:
    return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True, check=True).stdout.strip()


def tool_version(path: Path, search_path: str) -> str | None:
    with tempfile.TemporaryDirectory(prefix="velune-acceptance-version-") as home:
        try:
            done = subprocess.run([str(path), "--version"], capture_output=True, text=True, timeout=20,
                                  env={"HOME": home, "PATH": search_path})
        except (OSError, subprocess.TimeoutExpired):
            return None
    lines = [line.strip() for line in (done.stdout + "\n" + done.stderr).splitlines() if line.strip()]
    return next((line for line in lines if re.search(r"\d+\.\d+", line)), lines[0] if lines else None)


def native_source() -> str:
    return subprocess.check_output(
        [sys.executable, "scripts/build-support.py", "native-source", "python"], cwd=REPO, text=True).strip()


def build(out: Path) -> None:
    source = native_source()
    command = ["cargo", "build", "--locked", "-p", "velune-bindings", "--message-format=json-render-diagnostics"]
    libraries = set()
    with subprocess.Popen(command, cwd=REPO, stdout=subprocess.PIPE, text=True) as cargo:
        for line in cargo.stdout:
            if not line.startswith("{"):
                print(line, end="", flush=True)
                continue
            message = json.loads(line)
            if (message.get("reason") == "compiler-artifact"
                    and Path(message["manifest_path"]) == REPO / "packages/bindings/Cargo.toml"):
                libraries.update(Path(path) for path in message["filenames"]
                                 if Path(path).name in ("libvelune_bindings.dylib", "libvelune_bindings.so"))
        if cargo.wait():
            raise subprocess.CalledProcessError(cargo.returncode, command)
    if len(libraries) != 1:
        raise ValueError("cargo must report one host bindings library")
    library = libraries.pop()
    out.mkdir(parents=True, exist_ok=True)
    support = [sys.executable, "scripts/build-support.py"]
    subprocess.run([*support, "copy", str(library), str(out / library.name)], cwd=REPO, check=True)
    subprocess.run([*support, "bindgen", "--library", str(out / library.name),
                    "--language", "python", "--out-dir", str(out), "--artifact", str(out / library.name),
                    "--native-source", source], cwd=REPO, check=True)


def worker(name: str, config: dict, result_path: Path, root: Path) -> int:
    sys.path.insert(0, str(HERE))
    from velune_acceptance import Context, Skip, bindings, isolation

    result: dict = {"case": name, "status": "failed", "checks": {}, "facts": {}}
    started = time.monotonic()
    try:
        resources = Path(config["resources"]) if config["resources"] else None
        isolated = isolation.enter(root, resources)
        loaded = bindings.load(Path(config["bindings"]), root / "bindings", f"acceptance_{name}")
        ctx = Context(bindings=loaded, isolated=isolated, timeout=config["timeout"],
                      tools={key: Path(value) for key, value in config["tools"].items()})
        result["checks"], result["facts"] = ctx.checks, ctx.facts
        module = importlib.import_module(f"cases.{name}")
        missing = [tool for tool in getattr(module, "REQUIRES", ()) if tool not in ctx.tools]
        if missing:
            raise Skip("requires " + ", ".join(f"--{tool}" for tool in missing))
        module.run(ctx)
        result["status"] = "passed"
    except Skip as skipped:
        result["status"], result["reason"] = "skipped", str(skipped)
    except BaseException as error:
        result["error"] = f"{type(error).__name__}: {error}"
        result["traceback"] = traceback.format_exc()
    result["seconds"] = round(time.monotonic() - started, 2)
    result_path.write_text(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["status"] != "failed" else 1


def worker_result(name: str, path: Path, returncode: int, log: Path) -> dict:
    try:
        result = json.loads(path.read_text())
        if (not isinstance(result, dict) or result.get("case") != name
                or result.get("status") not in ("passed", "skipped", "failed")
                or not isinstance(result.get("checks"), dict)
                or not isinstance(result.get("facts"), dict)):
            raise ValueError("expected a case result with a known status and check records")
        checks = result["checks"]
        if result["status"] == "passed" and (not checks or any(value is not True for value in checks.values())):
            raise ValueError("passed case requires recorded successful checks")
    except FileNotFoundError:
        result = {"case": name, "status": "failed", "error": f"worker produced no result; see {log.name}"}
    except (OSError, ValueError) as error:
        result = {"case": name, "status": "failed", "error": f"worker produced an invalid result: {error}; see {log.name}"}
    result["worker_returncode"] = returncode
    if returncode != 0:
        result["status"] = "failed"
        detail = f"worker exited with {returncode}; see {log.name}"
        result["error"] = f"{result['error']}; {detail}" if result.get("error") else detail
    path.write_text(json.dumps(result, ensure_ascii=False, indent=2))
    return result


def main() -> int:
    if len(sys.argv) == 6 and sys.argv[1] == "_worker":
        return worker(sys.argv[2], json.loads(sys.argv[3]), Path(sys.argv[4]), Path(sys.argv[5]))
    parser = argparse.ArgumentParser(description='Run the replayable acceptance cases against one build of the bindings.\n\nEach case runs in its own process with a private HOME and Velune state, and\nthe run writes a manifest under build-output/verification/acceptance/. See\ntests/acceptance/README.md.\n')
    parser.add_argument("cases", nargs="*", help=f"cases to run (default: all of {', '.join(discover())})")
    parser.add_argument("--build", action="store_true", help="build the bindings library and Python modules first")
    parser.add_argument("--bindings", type=Path,
                        help="explicit bindings directory for comparison (default: current checkout bindings)")
    parser.add_argument("--resources", type=Path, help="a build's runtime resources (default: source helpers)")
    for tool in TOOLS:
        parser.add_argument(f"--{tool}", type=Path, help=f"absolute path of an installed {tool} CLI")
    parser.add_argument("--timeout", type=float, default=15.0, help="per-step timeout in seconds")
    parser.add_argument("--label", default="", help="free-form build label recorded in the manifest")
    args = parser.parse_args()
    if sys.version_info < (3, 11):
        parser.error("the acceptance runner requires Python 3.11 or newer")

    known = discover()
    unknown = sorted(set(args.cases) - set(known))
    if unknown:
        parser.error(f"unknown cases: {', '.join(unknown)}")
    directory = (args.bindings or DEFAULT_BINDINGS).expanduser().resolve()
    if args.build:
        build(directory)
    sys.path.insert(0, str(HERE))
    from velune_acceptance import provenance

    tools = {tool: str(getattr(args, tool).expanduser().resolve(strict=True))
             for tool in TOOLS if getattr(args, tool) is not None}
    tool_search_path = "/usr/bin:/bin"
    if "node" in tools:
        tool_search_path = os.pathsep.join((str(Path(tools["node"]).parent), tool_search_path))
    config = {"bindings": str(directory),
              "resources": str(args.resources.expanduser().resolve(strict=True)) if args.resources else None,
              "tools": tools, "timeout": args.timeout}
    try:
        inputs = provenance.capture(directory, Path(config["resources"]) if config["resources"] else None, HERE)
    except (OSError, ValueError) as error:
        parser.error(f"{error}; run tests/acceptance/run.py --build or supply a matching --bindings directory")
    if args.build or args.bindings is None:
        generation = inputs["bindings"]["generation"]
        if generation is None or generation["receipt"].get("native_source") != json.loads(native_source()):
            parser.error("bindings are stale for the current native inputs; run tests/acceptance/run.py --build")

    run_id = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ") + "-" + secrets.token_hex(3)
    out = RESULTS / run_id
    out.mkdir(parents=True)
    manifest = {
        "run": run_id,
        "source": {"head": git("rev-parse", "HEAD"), "dirty": bool(git("status", "--porcelain")), "label": args.label},
        "bindings_sha256": inputs["bindings"]["library"]["sha256"],
        "inputs": inputs,
        "tools": {tool: {"path": path, "version": tool_version(Path(path), tool_search_path)}
                  for tool, path in tools.items()},
        "cases": [],
    }
    for name in dict.fromkeys(args.cases or known):
        result_path = out / f"{name}.json"
        log_path = out / f"{name}.log"
        with tempfile.TemporaryDirectory(prefix=f"velune-acceptance-{name}-") as temporary, log_path.open("w") as log:
            root = Path(temporary).resolve()
            done = subprocess.run([sys.executable, "-I", str(Path(__file__).resolve()), "_worker", name,
                                   json.dumps(config), str(result_path), str(root)],
                                  cwd=HERE, stdout=log, stderr=subprocess.STDOUT,
                                  env={"PATH": os.environ.get("PATH", "")})
        result = worker_result(name, result_path, done.returncode, log_path)
        manifest["cases"].append({key: value for key, value in result.items() if key != "traceback"})
        mark = {"passed": "PASS", "skipped": "SKIP", "failed": "FAIL"}[result["status"]]
        print(f"{mark} {name}" + (f" — {result.get('reason') if mark == 'SKIP' else result.get('error')}" if mark != "PASS" else
                                  f" ({len(result.get('checks', {}))} checks, {result.get('seconds')}s)"))
    (out / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2))
    print(f"manifest: {out / 'manifest.json'}")
    return 1 if any(case["status"] == "failed" for case in manifest["cases"]) else 0


if __name__ == "__main__":
    sys.exit(main())
