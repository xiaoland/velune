#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from collections import deque
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests/acceptance"))
from velune_acceptance.responses import ResponsesProvider, Stage

STATE = ROOT / "target/mock-provider"
DEFAULT_PORT = 18765
MODEL = "mock-model"
RUNTIME_ID = "mock-codex"


def reply_for(prompt: str) -> str:
    preview = prompt.strip().replace("\n", " ")[:120]
    return (f"Mock reply to: {preview}\n\n"
            "This answer comes from the local mock provider, streamed in small pieces so the "
            "turn stays visibly running for a few seconds.\n\n"
            "- Return sends, or queues while a turn runs\n"
            "- ⌘Return steers the running turn\n"
            "- Stop ends the turn mid-stream\n\n"
            "```swift\nlet provider = \"mock\"\nprint(provider)\n```\n\n"
            "| Marker | Effect |\n| --- | --- |\n| [hold] | wait for release |\n| [fail] | upstream error |\n")


class Service:
    def __init__(self, port: int, delay: float, hold: float):
        self.held: list[Stage] = []
        self.log: deque[dict] = deque(maxlen=200)
        self.lock = threading.Lock()
        self.provider = ResponsesProvider(MODEL, hold, port=port, fallback=self.fallback,
                                          chunk_delay=delay, observe=self.observe, control=self.control)
        self.delay = delay

    def observe(self, entry: dict) -> None:
        with self.lock:
            self.log.append(dict(entry, at=time.time()))

    def fallback(self, request: str) -> Stage:
        text = request
        try:
            content = json.loads(request).get("content")
            if isinstance(content, list):
                text = " ".join(part.get("text", "") for part in content if isinstance(part, dict))
            elif isinstance(content, str):
                text = content
        except (ValueError, AttributeError):
            pass
        stage = Stage(text, None if "[fail]" in text else reply_for(text))
        if "[hold]" in text:
            with self.lock:
                self.held.append(stage)
        else:
            stage.released.set()
        return stage

    def control(self, method: str, path: str, _body: bytes | None):
        if path == "/control/health":
            return 200, {"ok": True, "model": MODEL, "delay": self.delay, "held": self.waiting()}
        if path == "/control/requests":
            with self.lock:
                return 200, list(self.log)
        if path == "/control/release" and method == "POST":
            with self.lock:
                released = [stage for stage in self.held if not stage.released.is_set()]
                self.held.clear()
            for stage in released:
                stage.released.set()
            return 200, {"released": len(released)}
        return 404, {"error": "unknown control path"}

    def waiting(self) -> int:
        with self.lock:
            return sum(not stage.released.is_set() for stage in self.held)


def control_url(port: int, path: str) -> str:
    return f"http://127.0.0.1:{port}/control/{path}"


def call(port: int, path: str, method: str = "GET"):
    request = urllib.request.Request(control_url(port, path), method=method, data=b"" if method == "POST" else None)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=3) as response:
        return json.loads(response.read())


def serve(args) -> int:
    service = Service(args.port, args.delay, args.hold)
    print(json.dumps({"baseUrl": service.provider.base_url, "model": MODEL}), flush=True)
    stop = threading.Event()
    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    signal.signal(signal.SIGINT, lambda *_: stop.set())
    stop.wait()
    service.provider.close()
    return 0


def pid_file(port: int) -> Path:
    return STATE / f"{port}.pid"


def running_pid(port: int) -> int | None:
    path = pid_file(port)
    try:
        pid = int(path.read_text())
        os.kill(pid, 0)
    except (OSError, ValueError):
        return None
    try:
        call(port, "health")
    except OSError:
        return None
    return pid


def health(port: int) -> dict | None:
    try:
        return call(port, "health")
    except OSError:
        return None


def start(args) -> int:
    if (answer := health(args.port)) is not None:
        print(json.dumps(answer))
        return 0
    STATE.mkdir(parents=True, exist_ok=True)
    log = (STATE / f"{args.port}.log").open("a")
    process = subprocess.Popen([sys.executable, str(Path(__file__).resolve()), "serve", "--port", str(args.port),
                                "--delay", str(args.delay), "--hold", str(args.hold)],
                               stdout=log, stderr=log, stdin=subprocess.DEVNULL, start_new_session=True)
    pid_file(args.port).write_text(str(process.pid))
    for _ in range(50):
        try:
            print(json.dumps(call(args.port, "health")))
            return 0
        except OSError:
            time.sleep(0.1)
    print("mock provider did not become ready", file=sys.stderr)
    return 1


def status(args) -> int:
    if (answer := health(args.port)) is None:
        print("not running", file=sys.stderr)
        return 1
    print(json.dumps(answer))
    return 0


def stop(args) -> int:
    pid = running_pid(args.port)
    if pid:
        os.kill(pid, signal.SIGTERM)
    pid_file(args.port).unlink(missing_ok=True)
    return 0


def codex_config(port: int) -> str:
    return f'''model = "{MODEL}"
model_provider = "mock"
approval_policy = "never"
sandbox_mode = "read-only"
model_post_turn_compact_threshold_percent = 0
[model_providers.mock]
name = "Local mock provider"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
experimental_bearer_token = "mock-provider-token"
requires_openai_auth = false
[features]
responses_websockets = false
responses_websockets_v2 = false
hooks = false
goals = false
plugins = false
apps = false
memories = false
shell_snapshot = false
'''


def attach(args) -> int:
    home = Path(args.home).resolve()
    if not (home / ".velune-development.json").exists():
        print("refusing: attach only to a marked development home", file=sys.stderr)
        return 1
    if not args.node or not Path(args.node).is_absolute():
        print("an absolute --node path is required", file=sys.stderr)
        return 1
    codex_home = home / "mock-provider" / "codex"
    codex_home.mkdir(parents=True, exist_ok=True)
    (codex_home / "config.toml").write_text(codex_config(args.port))
    from velune_acceptance import bindings, isolation
    loaded = bindings.load(Path(args.bindings), Path(tempfile.mkdtemp()) / "load", "velune_mock_bindings")
    api, conversation = loaded.application_api, loaded.conversation
    resources = isolation.resources(Path(tempfile.mkdtemp()), None)
    options = loaded.bindings.BindingOptions(home_directory=str(home), resources_directory=str(resources))
    app = loaded.bindings.VeluneApplication.open(options)
    try:
        runtime = api.RuntimeInstance(id=RUNTIME_ID, name="Mock Codex", enabled=True,
            type_id=conversation.RuntimeKind.CODEX166, gateway_id=args.gateway,
            settings={"binary": args.codex, "agentDir": str(codex_home), "nodeBinary": args.node})
        harness = home / "harness-user"
        harness.mkdir(exist_ok=True)
        execution = api.RuntimeExecution(transport=api.RuntimeTransport.LOCAL(),
            home=api.RuntimeHome.EXISTING(path=str(harness)), remote_resources_directory=None)
        app.upsert_runtime_with_execution(runtime, execution)
    finally:
        app.shutdown()
    print(json.dumps({"runtime": RUNTIME_ID, "codexHome": str(codex_home), "port": args.port}))
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description='A loopback model provider for interactive development.\n\nIt speaks the OpenAI Responses stream used by Codex. Every prompt gets a\nsynthetic Markdown reply streamed in deltas, so running, queue, steer and\nstop are observable from any client. Markers in a prompt change the turn:\n\n  [hold]  keep the request open until `release` (or the hold timeout)\n  [fail]  answer with an upstream error\n\n`attach` registers a Codex runtime that uses this provider in a stopped\ndevelopment `VELUNE_HOME`, through the real application API. Nothing here\nreads real credentials or calls a real provider.\n', formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("serve", "start", "status", "stop", "release", "requests", "attach"):
        command = commands.add_parser(name)
        command.add_argument("--port", type=int, default=DEFAULT_PORT)
        if name in ("serve", "start"):
            command.add_argument("--delay", type=float, default=0.08, help="seconds between streamed text deltas")
            command.add_argument("--hold", type=float, default=300, help="longest a [hold] request waits")
        if name == "attach":
            command.add_argument("--home", required=True, help="a stopped, marked development VELUNE_HOME")
            command.add_argument("--codex", required=True, help="absolute path to the Codex CLI")
            command.add_argument("--node", default=shutil.which("node"), help="absolute path to Node")
            command.add_argument("--gateway", default="default")
            command.add_argument("--bindings", default=str(ROOT / "build-output/acceptance/bindings"))
    args = parser.parse_args()
    if args.command == "release":
        print(json.dumps(call(args.port, "release", "POST")))
        return 0
    if args.command == "requests":
        print(json.dumps(call(args.port, "requests"), ensure_ascii=False, indent=1))
        return 0
    return {"serve": serve, "start": start, "status": status, "stop": stop, "attach": attach}[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
