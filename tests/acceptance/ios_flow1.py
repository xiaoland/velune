#!/usr/bin/env python3
"""Drive a fresh iPad app and a local Codex host, or probe the host via bindings.

Only allowlisted diagnostic fields leave the private scratch directory.
"""
from __future__ import annotations

import argparse
import importlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from uuid import uuid4

from cases.codex_conversation_lifecycle import MODEL, RUNTIME, codex_config
from velune_acceptance import bindings, isolation
from velune_acceptance.responses import ResponsesProvider

HERE = Path(__file__).resolve().parent
FIXTURE = HERE / "fixtures/ios_flow1.json"
HOST_NAME = "Flow 1 host"


class FlowFailure(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise FlowFailure(reason)


def wait(label, predicate, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.3)
    raise FlowFailure(label)


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")


def transcript(messages):
    return [{"role": message.role.name.lower(), "completed": message.completed,
             "texts": [block.text for block in message.blocks if block.is_text()]}
            for message in messages]


def complete(rows, fixture):
    users = [text for row in rows if row["role"] == "user" for text in row["texts"]]
    replies = [text for row in rows if row["role"] == "assistant" for text in row["texts"]]
    return (users == [fixture["prompt"]] and replies == fixture["reply_texts"]
            and all(row["completed"] for row in rows if row["role"] in ("user", "assistant")))


def visible_complete(state, fixture):
    model = state.get("model", {})
    rows = model.get("transcript", [])
    panes = state.get("ui", {}).get("panes", [])
    visible = {item.get("messageID") for pane in panes if pane.get("focused")
               for item in pane.get("conversation", {}).get("transcript", {}).get("visibleItems", [])}
    return (model.get("runState") == "idle" and not model.get("isNew")
            and complete(rows, fixture)
            and all(row["id"] in visible for row in rows if row["texts"] and row["role"] in ("user", "assistant")))


def safe_rows(rows, fixture):
    # The fixture and its deliberate truncated reply are public. Never export arbitrary text.
    allowed = [fixture["prompt"], *fixture["reply_texts"]]
    return [{"role": row["role"] if row["role"] in ("user", "assistant", "tool", "system", "client") else "other",
             "completed": bool(row["completed"]),
             "texts": [text if any(value.startswith(text) for value in allowed) else "[redacted]"
                       for text in row["texts"]]} for row in rows]


class Host:
    def __init__(self, args, root, fixture):
        self.fixture = fixture
        self.isolated = isolation.enter(root, None)
        self.b = bindings.load(args.bindings, root / "ffi", "flow1_bindings")
        self.remote = importlib.import_module("flow1_bindings.velune_remote")
        self.provider = ResponsesProvider(MODEL, chunk_delay=0.03, replay_events=self.events)
        reply = fixture["exchanges"][0].get("text", "")
        if args.fault == "partial":
            require(bool(reply), "partial fault requires a text fixture")
            reply = reply[:len(reply) // 2]
        self.provider.stage("turn", fixture["prompt"], reply)
        codex = self.isolated.dir("codex")
        (codex / "config.toml").write_text(codex_config(self.provider))
        native, api = self.b.bindings, self.b.application_api
        self.app = native.VeluneApplication.open(native.BindingOptions(
            home_directory=str(self.isolated.state), resources_directory=str(self.isolated.resources)))
        runtime = api.RuntimeInstance(id=RUNTIME, name="Flow 1 Codex", enabled=True,
            type_id=self.b.conversation.RuntimeKind.CODEX166, gateway_id="default",
            settings={"binary": str(args.codex), "agentDir": str(codex), "nodeBinary": "/usr/bin/false"})
        execution = api.RuntimeExecution(transport=api.RuntimeTransport.LOCAL(),
            home=api.RuntimeHome.EXISTING(path=str(self.isolated.home)), remote_resources_directory=None)
        self.app.upsert_runtime_with_execution(runtime, execution)
        self.endpoint = self.open_endpoint(root, HOST_NAME, args.bind, self.app)
        self.identity = self.endpoint.descriptor().endpoint_id
        self.last = None
        self.controller_state = {}
        self.network_at_verdict = None

    def events(self, name, count):
        exchanges = self.fixture["exchanges"]
        if count <= len(exchanges):
            return exchanges[count - 1].get("events")
        return None

    def open_endpoint(self, root, name, address, app=None):
        remote = self.remote
        return self.b.bindings.VeluneRemoteEndpoint.open(self.b.bindings.BindingRemoteOptions(
            identity_file=str(root / "identity"), state_file=str(root / "network.json"), device_name=name,
            relay=remote.RelayConfig(built_in=False, urls=[]), discovery=remote.DiscoveryConfig.NONE(),
            path_policy=remote.PathPolicy.AUTOMATIC, bind_addresses=[address], request_timeout_ms=5000), app)

    def pending(self):
        return next((item for item in self.endpoint.read_state().incoming_pairings
                     if item.phase.name == "AWAITING_APPROVAL"), None)

    def read(self, key):
        if key:
            self.last = self.app.snapshot(RUNTIME, key).snapshot
        return self.last

    def diagnostic(self):
        state = self.network_at_verdict or self.endpoint.read_state()
        if self.last is None:
            conversations = self.app.list().conversations
            if len(conversations) == 1:
                self.read(conversations[0].conversation.id)
        return {"pairingPhases": [item.phase.name for item in state.incoming_pairings],
                "contacts": len(state.contacts), "modelRequests": dict(self.provider.calls),
                "unmatchedRequests": len(self.provider.unmatched), "titleRequests": self.provider.title_requests,
                "bindingController": self.controller_state,
                "conversation": None if self.last is None else {
                    "runState": self.last.run_state.name,
                    "transcript": safe_rows(transcript(self.last.messages), self.fixture)}}

    def close(self):
        try:
            self.endpoint.shutdown()
            self.app.shutdown_stopping_work()
        finally:
            self.provider.close()


class IPad:
    def __init__(self, args, root, environment):
        self.args, self.root, self.environment = args, root, environment
        self.state = {}
        self.serial = 0
        self.screenshot = None

    def drive(self, *steps, screenshot=False):
        self.serial += 1
        out = self.root / str(self.serial)
        out.mkdir()
        request = out / "steps.json"
        steps = [*steps, {"op": "dump", "name": "state"}]
        if screenshot:
            steps.append({"op": "snapshot", "name": f"screen-{self.serial}"})
        write_json(request, steps)
        selector = ["--simulator", self.args.simulator] if self.args.simulator else ["--device", self.args.device]
        with (out / "driver.log").open("w") as log:
            result = subprocess.run([sys.executable, str(isolation.REPO / "scripts/ios-acceptance.py"), "run", str(out),
                "@" + str(request), *selector, "--app-id", self.args.app_id, "--timeout", "15"],
                env=self.environment, stdout=log, stderr=log, timeout=35)
        require(result.returncode == 0, "iPad acceptance step failed")
        self.state = json.loads((out / "state.json").read_text())
        self.screenshot = next(iter(sorted(out.glob("screen*.png"))), None)
        return (out / "driver.log").read_text()

    def poll(self, label, predicate, timeout):
        def check():
            try:
                self.drive()
            except FlowFailure:
                return False
            return predicate(self.state)
        return wait(label, check, timeout)

    def diagnostic(self, fixture):
        model = self.state.get("model", {})
        phases = ("awaitingReady", "awaitingApproval", "granted", "rejected", "expired", "disconnected")
        return {"contacts": len(self.state.get("contacts", [])),
                "sessionHosts": len(self.state.get("sessionHosts", [])),
                "pairings": [phase if phase in phases else "unknown" for phase in self.state.get("pairingPhases", [])],
                "controllers": len(self.state.get("controllers", [])),
                "isNew": model.get("isNew"), "running": model.get("running"), "canSend": model.get("canSend"),
                "runState": model.get("runState") if model.get("runState") in ("idle", "running", "failed", "stopping", "elsewhere") else None,
                "visibleComplete": visible_complete(self.state, fixture),
                "hasFailure": bool(model.get("failure")), "messages": model.get("messages"),
                "transcript": safe_rows(model.get("transcript", []), fixture)}


def step(op, **fields):
    return {"op": op, **fields}


def run_ipad(args, host, ipad, phase):
    phase[0] = "pairing"
    ipad.poll("iPad not ready", lambda s: s.get("network") not in (None, "nil"), args.timeout)
    require(not ipad.state["contacts"], "iPad must start with a fresh isolated app")
    invitation = host.endpoint.create_invitation(120)
    ipad.drive(step("pair", text=invitation.encoded))
    pending = wait("host did not receive pairing", host.pending, args.timeout)
    receipt = ipad.drive(step("pair-check", name=host.identity, text=pending.verification_code))
    require("pair-check match=true" in receipt, "pairing verification did not match")
    if args.fault != "unapproved":
        require(host.endpoint.approve_pairing(pending.attempt_id, pending.peer_id).phase.name == "GRANTED",
                "host did not grant pairing")
    ipad.poll("pairing not approved", lambda s: HOST_NAME in s.get("sessionHosts", []) and "granted" in s.get("pairingPhases", []), args.timeout)
    phase[0] = "new conversation"
    ipad.poll("iPad workspace did not open", lambda s: s.get("ui", {}).get("screen") == "workspace", args.timeout)
    ipad.drive(step("peer", text=host.identity), step("list-refresh"))
    ipad.poll("host runtime list did not load", lambda s: any("loaded=true failed=false" in item for item in s.get("listDevices", [])), args.timeout)
    ipad.drive(step("command", name="newConversation"))
    ipad.poll("new conversation did not open", lambda s: s.get("model", {}).get("isNew") is True, args.timeout)
    require(not host.app.list().conversations, "host already has a conversation before iPad send")
    ipad.drive(step("runtime", text=RUNTIME), step("command", name="focusComposer"), step("text", text=host.fixture["prompt"]))
    phase[0] = "send"
    def ready_to_send(state):
        model = state.get("model", {})
        return (model.get("canSend") is True and model.get("runtime") == RUNTIME
                and model.get("draft") == host.fixture["prompt"])
    ipad.poll("iPad composer cannot send", ready_to_send, args.timeout)
    receipt = ipad.drive(step("send"))
    require("send button taken=true" in receipt, "iPad send button was unavailable")
    phase[0] = "complete reply"
    def settle():
        ipad.drive()
        key = ipad.state.get("model", {}).get("conversationID")
        snapshot = host.read(key)
        return (snapshot is not None and snapshot.run_state.name == "IDLE"
                and complete(transcript(snapshot.messages), host.fixture) and visible_complete(ipad.state, host.fixture))
    wait("complete reply missing from iPad or host", settle, args.timeout)
    ipad.drive(screenshot=True)
    require(visible_complete(ipad.state, host.fixture) and ipad.screenshot, "final iPad transcript or screenshot missing")


def run_binding(args, host, phase):
    phase[0] = "pairing"
    controller = host.open_endpoint(host.isolated.dir("controller"), "Flow 1 controller", "127.0.0.1:0")
    try:
        controller.begin_pairing(host.endpoint.create_invitation(120).encoded)
        pending = wait("host did not receive pairing", host.pending, args.timeout)
        state = controller.pairing_status(host.identity)
        require(state.verification_code == pending.verification_code and bool(state.verification_code), "verification mismatch")
        if args.fault != "unapproved":
            host.endpoint.approve_pairing(pending.attempt_id, pending.peer_id)
        wait("pairing not approved", lambda: controller.pairing_status(host.identity).phase.name == "GRANTED", args.timeout)
        phase[0] = "new conversation"
        target = controller.connect(host.identity, str(uuid4()))
        controller.set_controller_activity(host.identity, True, True)
        model = host.b.conversation.ModelSelection.NATIVE(provider_id="synthetic", model_id=MODEL)
        created = target.create_conversation(RUNTIME, str(host.isolated.project), model).snapshot
        key = created.conversation.id
        phase[0] = "send"
        turn = host.b.application_api.ComposedTurn(text=host.fixture["prompt"], effort=None, permission_mode=None, attachments=[])
        target.send_turn(RUNTIME, key, RUNTIME, None, turn, submission_id="flow1")
        phase[0] = "complete reply"
        def settle():
            server = host.read(key)
            client = target.snapshot(RUNTIME, key).snapshot
            if client:
                host.controller_state["conversation"] = {"runState": client.run_state.name,
                    "transcript": safe_rows(transcript(client.messages), host.fixture)}
            return (server is not None and client is not None and server.run_state.name == client.run_state.name == "IDLE"
                    and complete(transcript(server.messages), host.fixture) and complete(transcript(client.messages), host.fixture))
        wait("complete reply missing from controller or host", settle, args.timeout)
    finally:
        try:
            contacts = controller.read_state().contacts
            host.controller_state.update(pairing=controller.pairing_status(host.identity).phase.name,
                                         contacts=len(contacts), sessionHosts=sum(contact.hosts_sessions for contact in contacts))
            host.network_at_verdict = host.endpoint.read_state()
        finally:
            controller.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bindings", type=Path, required=True)
    parser.add_argument("--codex", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--bind", default="127.0.0.1:0")
    parser.add_argument("--app-id", default="app.velune.ios")
    parser.add_argument("--fault", choices=("none", "partial", "unapproved"), default="none")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--simulator")
    mode.add_argument("--device")
    mode.add_argument("--binding-controller", action="store_true")
    args = parser.parse_args()
    args.bindings, args.codex, args.output, args.scratch = (path.resolve() for path in (args.bindings, args.codex, args.output, args.scratch))
    args.output.mkdir(parents=True, exist_ok=True)
    args.scratch.mkdir(parents=True, exist_ok=True)
    fixture = json.loads(FIXTURE.read_text())
    # Only the iOS transport needs the real simulator user's HOME and Xcode selection.
    environment = {key: os.environ[key] for key in ("HOME", "PATH", "TMPDIR", "DEVELOPER_DIR") if key in os.environ}
    phase = ["host startup"]
    host = ipad = None
    success = False
    reason = "unexpected error"
    with tempfile.TemporaryDirectory(dir=args.scratch, prefix="flow1-") as temporary:
        root = Path(temporary)
        try:
            host = Host(args, root, fixture)
            if args.binding_controller:
                run_binding(args, host, phase)
            else:
                ipad = IPad(args, root, environment)
                run_ipad(args, host, ipad, phase)
            phase[0] = "request count"
            require(dict(host.provider.calls) == {"turn": len(fixture["exchanges"])} and not host.provider.unmatched,
                    "unexpected model request count")
            require(len(host.app.list().conversations) == 1, "expected exactly one host conversation")
            success, reason = True, "complete"
        except FlowFailure as error:
            reason = str(error)
        except Exception as error:
            reason = type(error).__name__
        finally:
            report = {"passed": success, "phase": phase[0], "reason": reason, "fault": args.fault}
            if host:
                try:
                    report["host"] = host.diagnostic()
                except Exception:
                    report["host"] = {"diagnosticUnavailable": True}
            if ipad:
                # Only the fresh device landing page or workspace may be published.
                # Pairing via the hook does not present the invitation or verification sheet.
                if not success:
                    try:
                        ipad.drive(screenshot=True)
                    except Exception:
                        pass
                write_json(args.output / "ipad.json", ipad.diagnostic(fixture))
                ui = ipad.state.get("ui", {})
                if (ipad.screenshot and ui.get("screen") in ("devices", "workspace")
                        and not ui.get("presentations") and not ui.get("alert")
                        and not ui.get("settingsCategories")):
                    shutil.copyfile(ipad.screenshot, args.output / "ipad.png")
            write_json(args.output / "result.json", report)
            print(json.dumps(report, ensure_ascii=False), flush=True)
            if host:
                host.close()
    return 0 if success else 1


if __name__ == "__main__":
    sys.exit(main())
