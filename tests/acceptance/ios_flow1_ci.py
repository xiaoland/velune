#!/usr/bin/env python3
"""Run the positive case and both negative controls on fresh iPad simulators."""
import argparse
import json
import plistlib
import subprocess
import sys
import time
from pathlib import Path

from ios_flow1 import FIXTURE, complete

HERE = Path(__file__).resolve().parent


def simctl(*args, timeout=60):
    return subprocess.check_output(["xcrun", "simctl", *args], text=True, stderr=subprocess.PIPE, timeout=timeout).strip()


def version(text):
    return tuple(map(int, text.split(".")))


def simulator_spec():
    # Device identifiers vary with the runtime (M4 iPads carry a memory suffix), so
    # both come from what this host offers for the selected SDK's major version.
    sdk = version(subprocess.check_output(["xcrun", "--sdk", "iphonesimulator", "--show-sdk-version"], text=True).strip())
    runtimes = [entry for entry in json.loads(simctl("list", "runtimes", "-j"))["runtimes"]
                if entry["isAvailable"] and ".SimRuntime.iOS-" in entry["identifier"] and version(entry["version"])[0] == sdk[0]]
    if not runtimes:
        raise ValueError("no iOS simulator runtime matches the selected SDK")
    runtime = max(runtimes, key=lambda entry: version(entry["version"]))
    ipads = [entry for entry in runtime["supportedDeviceTypes"] if entry["productFamily"] == "iPad"]
    device = next((entry for entry in ipads if entry["name"].startswith("iPad Pro 13-inch")), ipads[0])
    return device["identifier"], runtime["identifier"]


def boot(device):
    # The first boot of a new device migrates its data and took nearly four minutes on a hosted runner.
    simctl("boot", device)
    simctl("bootstatus", device, "-b", timeout=600)


def simulator_failure(error):
    # simctl names only the runner's own simulators; its launch arguments hold no invitation.
    if not isinstance(error, (subprocess.CalledProcessError, subprocess.TimeoutExpired)) or error.cmd[:2] != ["xcrun", "simctl"]:
        return {}
    if isinstance(error, subprocess.TimeoutExpired):
        return {"command": error.cmd[2], "timeoutSeconds": error.timeout}
    return {"command": error.cmd[2], "exitCode": error.returncode, "detail": (error.stderr or "").strip()[:400]}


def screenshot_contains(path, fixture):
    # Vision runs on the runner; recognized text stays private. Normalize line
    # wrapping and punctuation, but require every character of each text block.
    lines = json.loads(subprocess.check_output(["swift", str(HERE / "ios_flow1_ocr.swift"), str(path)],
                                               stderr=subprocess.PIPE, timeout=60))
    def normalized(text):
        return "".join(character.casefold() for character in text if character.isalnum())
    recognized = normalized(" ".join(lines))
    return all(normalized(text) in recognized for text in [fixture["prompt"], *fixture["reply_texts"]])


def scenario(args, fault, app_id):
    output = args.output / fault
    output.mkdir(parents=True, exist_ok=True)
    device = args.simulator
    try:
        # Reinstalling gives each scenario an empty app container without another boot.
        # The flow itself rejects a container that still holds contacts.
        subprocess.run(["xcrun", "simctl", "uninstall", device, app_id], stderr=subprocess.DEVNULL, timeout=60)
        simctl("install", device, str(args.app), timeout=180)
        simctl("launch", device, app_id, "--acceptance", "--acceptance-local-network", timeout=180)
        # Wait for the app's hook to be registered before the first notification.
        container = Path(simctl("get_app_container", device, app_id, "data"))
        deadline = time.monotonic() + 120
        log = container / "Documents/acceptance/log.txt"
        while not log.is_file() or " ready" not in log.read_text():
            if time.monotonic() >= deadline:
                raise TimeoutError("acceptance hook startup")
            time.sleep(0.5)
        with (args.scratch / f"{fault}.log").open("w") as private_log:
            result = subprocess.run([sys.executable, str(HERE / "ios_flow1.py"), "--simulator", device,
                "--app-id", app_id, "--bindings", str(args.bindings), "--codex", str(args.codex),
                "--output", str(output), "--scratch", str(args.scratch), "--fault", fault],
                stdout=private_log, stderr=private_log, timeout=720)
        report = json.loads((output / "result.json").read_text())
        fixture = json.loads(FIXTURE.read_text())
        print(json.dumps(report, ensure_ascii=False), flush=True)
        host = report.get("host", {})
        ipad = json.loads((output / "ipad.json").read_text())
        if not (output / "ipad.png").is_file():
            return False
        if fault == "none":
            if not (result.returncode == 0 and report["passed"]):
                return False
            screenshot_passed = screenshot_contains(output / "ipad.png", fixture)
            (output / "screenshot.json").write_text(json.dumps({"containsFullPromptAndReply": screenshot_passed}))
            print(f"screenshot contains full prompt and reply: {screenshot_passed}", flush=True)
            return screenshot_passed
        if result.returncode != 1 or report["passed"]:
            return False
        if fault == "partial":
            reply = fixture["exchanges"][0]["text"]
            partial = {**fixture, "reply_texts": [reply[:len(reply) // 2]]}
            conversation = host.get("conversation") or {}
            return (report["phase"] == "complete reply" and report["reason"] == "complete reply missing from iPad or host"
                    and host.get("modelRequests") == {"turn": 1} and host.get("unmatchedRequests") == 0
                    and conversation.get("runState") == "IDLE"
                    and ipad.get("runState") == "idle" and complete(conversation.get("transcript", []), partial)
                    and complete(ipad.get("transcript", []), partial))
        return (report["phase"] == "pairing" and report["reason"] == "pairing not approved"
                and host.get("pairingPhases") == ["AWAITING_APPROVAL"] and host.get("contacts") == 0
                and not host.get("modelRequests") and ipad.get("sessionHosts") == 0
                and ipad.get("pairings") == ["awaitingApproval"])
    except (OSError, ValueError, subprocess.SubprocessError, TimeoutError, KeyError) as error:
        # Never print subprocess arguments, raw errors, or log content.
        report = {"passed": False, "phase": "simulator orchestration", "reason": type(error).__name__, "fault": fault, **simulator_failure(error)}
        (output / "orchestration.json").write_text(json.dumps(report))
        print(json.dumps(report), flush=True)
        return False
    finally:
        # The simulator has no user account. The flow enters the invitation through
        # the debug hook, without opening its UI.
        if not (output / "ipad.png").is_file():
            try:
                simctl("io", device, "screenshot", str(output / "ipad.png"))
            except (OSError, subprocess.SubprocessError):
                print(f"{fault}: screenshot unavailable", flush=True)


def prepare_simulator():
    """Creates the flow's simulator and completes its slow first boot, so an unusable host fails before the long builds."""
    try:
        device = simctl("create", "Velune Flow 1", *simulator_spec())
        boot(device)
        simctl("shutdown", device)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(json.dumps({"reason": type(error).__name__, **simulator_failure(error)}), file=sys.stderr, flush=True)
        return 1
    print(device)
    return 0


def main():
    if sys.argv[1:] == ["--prepare-simulator"]:
        return prepare_simulator()
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("app", "bindings", "codex", "output", "scratch"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--simulator", required=True, help="device printed by --prepare-simulator")
    args = parser.parse_args()
    args.scratch.mkdir(parents=True, exist_ok=True)
    args.output.mkdir(parents=True, exist_ok=True)
    app_id = plistlib.loads((args.app / "Info.plist").read_bytes())["CFBundleIdentifier"]
    boot(args.simulator)
    outcomes = {fault: scenario(args, fault, app_id) for fault in ("none", "partial", "unapproved")}
    print(json.dumps(outcomes), flush=True)
    return 0 if all(outcomes.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
