#!/usr/bin/env python3
import argparse
import hashlib
import json
import os
import plistlib
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
from xml.parsers.expat import ExpatError

APP = "app.velune.ios"
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEPLOYMENT_PROBE_TIMEOUT = "5"


def devicectl(*args, check=True):
    result = subprocess.run(["xcrun", "devicectl", *args], capture_output=True, text=True)
    if check and result.returncode:
        sys.stderr.write(result.stdout + result.stderr)
        raise SystemExit(f"devicectl {' '.join(args[:3])} 失败")
    return result


def connected_devices():
    with tempfile.TemporaryDirectory() as directory:
        path = os.path.join(directory, "devices.json")
        devicectl("list", "devices", "--json-output", path, "-q")
        with open(path) as file:
            devices = json.load(file)["result"]["devices"]
    found = []
    for device in devices:
        hardware = device.get("hardwareProperties", {})
        if hardware.get("platform") != "iOS" or hardware.get("reality") != "physical":
            continue
        found.append({
            "identifier": device["identifier"],
            "udid": hardware.get("udid", ""),
            "name": device.get("deviceProperties", {}).get("name", ""),
            "model": hardware.get("marketingName", ""),
            "paired": device.get("connectionProperties", {}).get("pairingState") == "paired",
            "tunnel": device.get("connectionProperties", {}).get("tunnelState", ""),
        })
    return found


def resolve_device(requested):
    requested = requested or os.environ.get("VELUNE_IOS_DEVICE")
    devices = connected_devices()
    if requested:
        matches = [device for device in devices
                   if requested in (device["identifier"], device["udid"], device["name"])]
        if len(matches) == 1:
            return matches[0]
        if matches:
            raise SystemExit(f"有多台设备匹配 {requested}，请用唯一的 identifier 或 UDID 指定")
        raise SystemExit(f"找不到设备 {requested}；用 devices 子命令查看可用设备")
    paired = [device for device in devices if device["paired"]]
    if len(paired) != 1:
        raise SystemExit(f"已配对的真机有 {len(paired)} 台；用 --device 或 VELUNE_IOS_DEVICE 指定")
    return paired[0]


def prepare_install_bundle(product, directory):
    product = Path(product).resolve(strict=True)
    library_name = "Velune.debug.dylib"
    library = product / library_name
    if not library.is_file() or library.is_symlink():
        return product

    directory = Path(directory)
    staged = directory / product.name

    def run(*command):
        result = subprocess.run(command, capture_output=True, text=True)
        if result.returncode:
            sys.stderr.write(result.stderr or result.stdout)
            raise SystemExit(f"无法运行 {command[0]} 以准备 iOS 部署包")
        return result.stdout

    run("cp", "-cR", product, staged)
    run("codesign", "--verify", "--deep", "--strict", staged)
    certificate_prefix = directory / "signer-"
    run("codesign", "-d", f"--extract-certificates={certificate_prefix}", staged)
    leaf = directory / "signer-0"
    if not leaf.is_file():
        return product
    signer = hashlib.sha1(leaf.read_bytes()).hexdigest().upper()
    identities = run("security", "find-identity", "-v", "-p", "codesigning")
    if signer not in identities.split():
        return product

    staged_library = staged / library_name
    if not staged_library.is_file() or staged_library.is_symlink():
        return product
    run("xcrun", "strip", "-S", "-x", staged_library)
    signing = ("codesign", "--force", "--sign", signer, "--timestamp=none")
    run(*signing, staged_library)
    run(*signing, "--preserve-metadata=identifier,entitlements,requirements,flags", staged)
    run("codesign", "--verify", "--deep", "--strict", staged)
    return staged


def signed_bundle_identity(bundle, app=APP):
    try:
        with (bundle / "Info.plist").open("rb") as file:
            info = plistlib.load(file)
        executable = info["CFBundleExecutable"]
        if info["CFBundleIdentifier"] != app or Path(executable).name != executable:
            return None

        envelope = bundle / "_CodeSignature/CodeResources"
        data = envelope.read_bytes()
        sealed = plistlib.loads(data)["files2"]
        if not isinstance(sealed, dict) or any(
            not isinstance(entry, dict) or not isinstance(entry.get("hash2"), bytes)
            or len(entry["hash2"]) != hashlib.sha256().digest_size
            for entry in sealed.values()
        ):
            return None
        executable_digest = hashlib.sha256()
        with (bundle / executable).open("rb") as file:
            for block in iter(lambda: file.read(1024 * 1024), b""):
                executable_digest.update(block)
        return [executable_digest.hexdigest(), hashlib.sha256(data).hexdigest()]
    except (OSError, KeyError, TypeError, ValueError, ExpatError, plistlib.InvalidFileException):
        return None


def read_deployment_receipt(path):
    try:
        receipt = json.loads(path.read_text())
        return receipt if isinstance(receipt, dict) else {}
    except (OSError, ValueError):
        return {}


def check_provisioning_profile(product, device):
    embedded = product / "embedded.mobileprovision"
    if not embedded.is_file():
        return
    decoded = subprocess.run(["security", "cms", "-D", "-i", embedded], capture_output=True)
    try:
        profile = plistlib.loads(decoded.stdout) if decoded.returncode == 0 else {}
        expires = profile["ExpirationDate"]
        devices = profile.get("ProvisionedDevices")
        if not isinstance(expires, datetime) or (devices is not None and not isinstance(devices, list)):
            raise ValueError("invalid provisioning profile fields")
    except (KeyError, TypeError, ValueError, ExpatError, plistlib.InvalidFileException) as error:
        raise SystemExit("无法读取待安装 App 的描述文件。请用 Xcode 重新签名构建。") from error
    if expires <= datetime.now(timezone.utc).replace(tzinfo=None):
        raise SystemExit(f"待安装 App 的描述文件已过期（{expires:%Y-%m-%d %H:%M} UTC）。请重新签名构建。")
    if devices is not None and device["udid"] not in devices:
        raise SystemExit("待安装 App 的描述文件未包含这台设备。请为目标设备重新签名构建。")


def save_deployment_receipt(path, directory, source, installed):
    if not source or not installed:
        return
    try:
        pending = Path(directory) / "deployment.json"
        pending.write_text(json.dumps({"source": source, "installed": installed}))
        pending.replace(path)
    except OSError:
        pass


def launch_denied_by_security(path):
    try:
        error = json.loads(path.read_text()).get("error")
        while isinstance(error, dict):
            if (error.get("domain"), error.get("code")) == ("FBSOpenApplicationErrorDomain", 3):
                return True
            error = error.get("userInfo", {}).get("NSUnderlyingError", {}).get("error")
    except (OSError, ValueError, AttributeError):
        return False
    return False


def launch_matching_install(device, expected, directory, app):
    if not isinstance(expected, list) or len(expected) != 2 or not all(isinstance(part, str) for part in expected):
        return False
    nonce = secrets.token_hex(16)
    outcome = Path(directory) / "launch-result.json"
    result = devicectl(
        "device", "process", "launch", "--device", device["identifier"], "--terminate-existing",
        "--environment-variables", json.dumps({"VELUNE_ACCEPTANCE_DEPLOYMENT_NONCE": nonce}),
        "--timeout", DEPLOYMENT_PROBE_TIMEOUT, "--json-output", str(outcome), "-q", app, "--acceptance", check=False,
    )
    if result.returncode:
        if launch_denied_by_security(outcome):
            sys.stderr.write(result.stdout + result.stderr)
            raise SystemExit(f"设备拒绝启动 {app}。请核对开发者信任、签名及权限，再重试启动。")
        return False

    for attempt in range(3):
        if attempt:
            time.sleep(0.5)
        destination = Path(directory) / f"deployment-proof-{attempt}.txt"
        result = devicectl(
            "device", "copy", "from", "--device", device["identifier"], "--domain-type", "appDataContainer",
            "--domain-identifier", app, "--source", "Documents/acceptance/deployment-proof.txt",
            "--destination", str(destination), "--timeout", DEPLOYMENT_PROBE_TIMEOUT, "-q", check=False,
        )
        if result.returncode:
            continue
        try:
            proof = destination.read_text().splitlines()
        except (OSError, ValueError):
            continue
        if proof[:1] == [nonce]:
            return proof[1:] == [app, *expected]
    return False


def deploy(args):
    device = resolve_device(args.device)
    if device["tunnel"] == "unavailable":
        raise SystemExit(f"设备 {device['name']} 当前不可用；连接后重新运行 deploy")
    app = args.app_id
    if not args.no_build:
        team = args.team or os.environ.get("VELUNE_IOS_TEAM")
        if not team:
            raise SystemExit("设备构建需要签名团队：--team 或 VELUNE_IOS_TEAM")
        environment = dict(os.environ, VELUNE_IOS_DEVICE_ID=device["udid"])
        build = subprocess.run(["bash", "scripts/build-ios.sh", "iphoneos", f"DEVELOPMENT_TEAM={team}",
                                f"PRODUCT_BUNDLE_IDENTIFIER={app}",
                                "-allowProvisioningUpdates", "-allowProvisioningDeviceRegistration"],
                               cwd=ROOT, env=environment)
        if build.returncode:
            raise SystemExit(build.returncode)
    derived_data = Path(ROOT) / (os.environ.get("VELUNE_IOS_DERIVED_DATA") or "build-output/ios")
    product = derived_data / "Build/Products/Debug-iphoneos/Velune.app"
    if not product.is_dir():
        raise SystemExit(f"找不到待安装的 App {product}，请先构建")
    try:
        identifier = plistlib.loads((product / "Info.plist").read_bytes())["CFBundleIdentifier"]
    except (OSError, KeyError, TypeError, ValueError, ExpatError, plistlib.InvalidFileException) as error:
        raise SystemExit(f"无法读取待安装 App 的标识：{product}") from error
    if identifier != app:
        raise SystemExit(f"待安装 App 标识为 {identifier}，本次指定 {app}")
    check_provisioning_profile(product, device)
    with tempfile.TemporaryDirectory(prefix=".velune-deploy-", dir=product.parent) as directory:
        identity = device["identifier"] if app == APP else f"{device['identifier']}:{app}"
        receipt_key = hashlib.sha256(identity.encode()).hexdigest()[:32]
        receipt_path = product.parent / f".velune-install-{receipt_key}.json"
        receipt = read_deployment_receipt(receipt_path)
        source = signed_bundle_identity(product, app)
        if source and source == receipt.get("source") and not args.force_install:
            valid = subprocess.run(["codesign", "--verify", "--deep", "--strict", product], capture_output=True)
            if (valid.returncode == 0
                    and launch_matching_install(device, receipt.get("installed"), directory, app)
                    and signed_bundle_identity(product, app) == source):
                print(f"{device['name']} 已安装相同签名构建，已以 --acceptance 启动")
                return

        bundle = prepare_install_bundle(product, directory)
        installed = signed_bundle_identity(bundle, app)
        devicectl("device", "install", "app", "--device", device["identifier"], str(bundle), "-q")
        if signed_bundle_identity(product, app) == source:
            save_deployment_receipt(receipt_path, directory, source, installed)
        launch(device, app)
    print(f"已部署到 {device['name']}，以 --acceptance 启动")


def simctl(*args):
    return subprocess.check_output(["xcrun", "simctl", *args], text=True, stderr=subprocess.PIPE, timeout=30).strip()


def simulator(device):
    return {"identifier": device, "simulator": True}


def simulator_file(device, app, relative):
    return Path(simctl("get_app_container", device["identifier"], app, "data")) / relative


def launch(device, app):
    if device.get("simulator"):
        simctl("launch", "--terminate-running-process", device["identifier"], app, "--acceptance", "--acceptance-local-network")
        return
    devicectl("device", "process", "launch", "--device", device["identifier"],
              "--terminate-existing", app, "--acceptance", "-q")


def copy_from(device, source, destination, app):
    if device.get("simulator"):
        path = simulator_file(device, app, source)
        if not path.is_file():
            return False
        shutil.copyfile(path, destination)
        return True
    for _ in range(3):
        if devicectl("device", "copy", "from", "--device", device["identifier"], "--domain-type", "appDataContainer",
                     "--domain-identifier", app, "--source", source, "--destination", destination, "-q",
                     check=False).returncode == 0:
            return True
        time.sleep(1)
    return False


def finished_runs(path):
    if not os.path.exists(path):
        return 0
    with open(path) as file:
        return sum(1 for line in file if line.rstrip().endswith(" done"))


def run(args):
    device = simulator(args.simulator) if getattr(args, "simulator", None) else resolve_device(args.device)
    app = args.app_id
    text = args.steps
    if text.startswith("@"):
        with open(text[1:]) as file:
            text = file.read()
    steps = json.loads(text)
    if not isinstance(steps, list):
        raise SystemExit("步骤须为 JSON 数组")
    os.makedirs(args.out, exist_ok=True)
    log = os.path.join(args.out, "log.txt")
    copy_from(device, "Documents/acceptance/log.txt", log, app)
    before = finished_runs(log)
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as file:
        json.dump(steps, file)
        request = file.name
    try:
        if device.get("simulator"):
            destination = simulator_file(device, app, "Documents/acceptance/request.json")
            destination.parent.mkdir(parents=True, exist_ok=True)
            pending = destination.with_suffix(".tmp")
            shutil.copyfile(request, pending)
            pending.replace(destination)
        else:
            devicectl("device", "copy", "to", "--device", device["identifier"], "--domain-type", "appDataContainer",
                  "--domain-identifier", app, "--source", request, "--destination", "Documents/acceptance/request.json", "-q")
    finally:
        os.unlink(request)
    if device.get("simulator"):
        simctl("spawn", device["identifier"], "notifyutil", "-p", app + ".acceptance")
    else:
        devicectl("device", "notification", "post", "--device", device["identifier"], "--name", app + ".acceptance", "-q")
    budget = args.timeout or 30 + sum(step.get("seconds", 1) for step in steps if step.get("op") == "wait") + len(steps)
    deadline = time.monotonic() + budget
    while True:
        time.sleep(1)
        if copy_from(device, "Documents/acceptance/log.txt", log, app) and finished_runs(log) > before:
            break
        if time.monotonic() > deadline:
            raise SystemExit(f"{budget:.0f} 秒内未完成。息屏或切到后台的 App 收不到通知：用 launch 子命令重启到前台后重试；日志 {log}")
    with open(log) as file:
        lines = file.read().splitlines()
    done = [index for index, line in enumerate(lines) if line.endswith(" done")]
    run_lines = lines[done[before - 1] + 1 if before else 0:done[before] + 1]
    print("\n".join(run_lines))
    written = Counter(line.partition(" ")[2] for line in run_lines)
    for step in steps:
        if step.get("op") == "snapshot":
            name = step.get("name") or "shot"
            # One file per visible window: name.png, or name-0.png, name-1.png, ...
            if not copy_from(device, f"Documents/acceptance/{name}.png", os.path.join(args.out, f"{name}.png"), app):
                for index in range(4):
                    copy_from(device, f"Documents/acceptance/{name}-{index}.png", os.path.join(args.out, f"{name}-{index}.png"), app)
        elif step.get("op") == "dump":
            name = step.get("name") or "state"
            receipt = f"dump {name}"
            if not written[receipt]:
                raise SystemExit(f"本轮驱动未写出 {name}.json，见 {log}")
            written[receipt] -= 1
            if not copy_from(device, f"Documents/acceptance/{name}.json", os.path.join(args.out, f"{name}.json"), app):
                raise SystemExit(f"无法取回本轮 {name}.json")


def app_identifier(value):
    if not re.fullmatch(r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+", value):
        raise argparse.ArgumentTypeError("App 标识必须是形如 com.example.app 的 Bundle ID")
    return value


def main():
    parser = argparse.ArgumentParser(description='Drive a Debug Velune build on a real iPad/iPhone or a booted simulator through its acceptance hook.\n\n  ios-acceptance.py devices\n  ios-acceptance.py deploy [--device ID] [--app-id ID] [--team TEAM] [--no-build] [--force-install]\n  ios-acceptance.py run OUT_DIR STEPS [--device ID | --simulator UDID] [--app-id ID] [--timeout SECONDS]\n\nSTEPS is a JSON array, or @path to a file holding one. The hook exists only in\nDebug builds launched with `--acceptance`.\n', formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("devices", help="列出连接的真机")
    deploy_parser = commands.add_parser("deploy", help="构建 Debug 并以 --acceptance 启动，设备确认已有相同签名包时沿用")
    deploy_parser.add_argument("--device")
    deploy_parser.add_argument("--team")
    deploy_parser.add_argument("--no-build", action="store_true", help="使用已有构建产物")
    deploy_parser.add_argument("--force-install", action="store_true", help="重新安装，即使设备已有相同签名包")
    launch_parser = commands.add_parser("launch", help="以 --acceptance 重启已安装的 App")
    launch_target = launch_parser.add_mutually_exclusive_group()
    launch_target.add_argument("--device")
    launch_target.add_argument("--simulator", help="已启动的模拟器 UDID")
    run_parser = commands.add_parser("run", help="执行一组验收步骤并取回截图与状态")
    run_parser.add_argument("out")
    run_parser.add_argument("steps")
    run_target = run_parser.add_mutually_exclusive_group()
    run_target.add_argument("--device")
    run_target.add_argument("--simulator", help="已启动的模拟器 UDID")
    run_parser.add_argument("--timeout", type=float)
    for command in (deploy_parser, launch_parser, run_parser):
        command.add_argument("--app-id", type=app_identifier, default=APP, help="使用独立的验收 App 标识")
    args = parser.parse_args()
    if args.command == "devices":
        for device in connected_devices():
            print(f"{device['identifier']}  {device['udid']}  {device['name']} ({device['model']})  "
                  f"{'paired' if device['paired'] else 'unpaired'} {device['tunnel']}")
    elif args.command == "deploy":
        deploy(args)
    elif args.command == "launch":
        launch(simulator(args.simulator) if args.simulator else resolve_device(args.device), args.app_id)
    else:
        run(args)


if __name__ == "__main__":
    main()
