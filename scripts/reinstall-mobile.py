#!/usr/bin/env python3
"""Build local develop and replace an explicitly configured daily mobile app."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path

from build_lock import FileLock
from remote_build import local_setting
from version import ANDROID_MAX_VERSION_CODE

ROOT = Path(__file__).resolve().parents[1]
IPAD_APP = "app.velune.ios"
RT3_APP = "app.velune.android"


class ReinstallError(Exception):
    pass


def run(command, failure, *, timeout=30, **kwargs):
    try:
        return subprocess.run(command, check=True, capture_output=True, timeout=timeout, **kwargs).stdout
    except (OSError, subprocess.SubprocessError):
        raise ReinstallError(failure) from None


def git(*args):
    return run(["git", "-C", ROOT, *args], f"Git {args[0]} 失败，请检查本机工作树。", timeout=None, text=True).strip()


@contextmanager
def develop_checkout(revision, scratch):
    if git("rev-parse", "HEAD") == revision and not git("status", "--porcelain"):
        yield ROOT
        return
    checkout = scratch / "develop"
    git("worktree", "add", "--detach", str(checkout), revision)
    try:
        yield checkout
    finally:
        git("worktree", "remove", "--force", str(checkout))


def required_setting(name):
    value = local_setting(name, ROOT)
    if not value:
        raise ReinstallError(f"请在主检出的 .svc.env.local 配置 {name}，然后重试。")
    return value


def device_path(url):
    path = url.removeprefix("file://")
    return path.removeprefix("/private") if path.startswith("/private/var/") else path


def next_build(installed):
    number = int(installed or "0") + 1
    if not 1 <= number <= ANDROID_MAX_VERSION_CODE:
        raise ReinstallError("已装构建号达到当前工具链上限，请核对设备版本与发行构建号。")
    return number


def verify_increase(installed, build):
    if installed is not None and build <= int(installed):
        raise ReinstallError(f"设备已有构建 {installed}，本次构建 {build} 已倒退或重复。请重新运行重装任务。")


def build_versions(source, number):
    return run(
        [sys.executable, "scripts/version.py", "--format", "build-info", "--build-number", str(number)],
        "无法读取 develop 的产品版本，请检查 version.txt。", cwd=source, text=True,
    ).split()


class IPad:
    def __init__(self, scratch, ledger):
        self.device = required_setting("VELUNE_DAILY_IPAD_DEVICE")
        self.team = required_setting("VELUNE_DAILY_IPAD_TEAM")
        self.scratch = scratch
        self.ledger = ledger

    def device_result(self, section, verb, *args, failure, timeout=30):
        result = self.scratch / "coredevice.json"
        result.unlink(missing_ok=True)
        run(["xcrun", "devicectl", "device", section, verb, "--device", self.device,
             "--timeout", str(timeout), "--json-output", result, "-q", *args],
            failure, timeout=timeout + 5)
        try:
            return json.loads(result.read_text())["result"]
        except (OSError, KeyError, ValueError):
            raise ReinstallError(failure) from None

    def check_device(self):
        details = self.device_result("info", "details", failure=(
            "无法连接 iPad。请打开 iPad 的 Wi-Fi，检查 Xcode 配对或 RoamRun 桥接，再重试。"))
        hardware = details["hardwareProperties"]
        if hardware["deviceType"] != "iPad" or hardware["reality"] != "physical":
            raise ReinstallError("已配置的目标不是 iPad 真机，请核对 VELUNE_DAILY_IPAD_DEVICE。")
        state = self.device_result("info", "lockState", failure="无法读取 iPad 锁屏状态，请连接并解锁 iPad。")
        if state["passcodeRequired"] or not state["unlockedSinceBoot"]:
            raise ReinstallError("iPad 已锁屏，请解锁并保持横向，再重试。")
        return hardware["udid"]

    def recorded(self, udid):
        try:
            record = json.loads(self.ledger.read_text())
        except FileNotFoundError:
            return None, None
        if record.get("udid") != udid or not re.fullmatch(r"[0-9]+", str(record.get("build"))):
            return None, None
        return record.get("version"), str(record["build"])

    def installed(self, udid):
        """Return the installed version and build, and whether CoreDevice itself reported them."""
        apps = self.device_result("info", "apps", "--include-all-apps", failure=(
            "无法读取 iPad 应用版本。请解锁 iPad，检查 Xcode 配对或 RoamRun 桥接后重试。"))["apps"]
        if not apps:
            # Over RoamRun, Xcode 26.2 returns an empty app list for iPadOS 27. A USB-only tool would defeat the
            # wireless bridge, so this task's own record of what it installed keeps build numbers increasing.
            return *self.recorded(udid), False
        app = next((app for app in apps if app["bundleIdentifier"] == IPAD_APP), {})
        if not app:
            return None, None, True
        version, build = app.get("version"), app.get("bundleVersion")
        if not version or not re.fullmatch(r"[0-9]+", str(build)):
            raise ReinstallError("iPad 已装构建号无法识别，请在 Xcode 设备窗口核对日常版。")
        return version, str(build), True

    def verify_profile(self, app, udid):
        fix = "请在 Xcode 的 Apple 账号中检查日常团队的开发证书，再用自动签名刷新描述文件。"
        decoded = run(["security", "cms", "-D", "-i", app / "embedded.mobileprovision"],
                      f"无法读取 iPad 开发描述文件。{fix}")
        profile = plistlib.loads(decoded)
        expires = profile["ExpirationDate"]
        if expires <= datetime.now(timezone.utc).replace(tzinfo=None):
            raise ReinstallError(f"iPad 开发描述文件已于 {expires:%Y-%m-%d %H:%M} UTC 过期。{fix}")
        if (profile["Entitlements"]["application-identifier"] != f"{self.team}.{IPAD_APP}"
                or udid not in profile.get("ProvisionedDevices", [])):
            raise ReinstallError(f"iPad 描述文件未授权指定团队、日常包或设备。{fix}")
        run(["codesign", "--verify", "--deep", "--strict", app], f"iPad App 签名验证失败。{fix}")

    def reinstall(self, revision):
        udid = self.check_device()
        _, installed, _ = self.installed(udid)
        number = next_build(installed)
        with develop_checkout(revision, self.scratch) as source:
            display_version, version, build = build_versions(source, number)
            derived = source / "build-output/ios-daily"
            print(f"构建 iPad 日常版 {version} ({build}) · {revision[:12]}", flush=True)
            result = subprocess.run(
                ["bash", "scripts/build-ios.sh", "iphoneos", "--profile", "release", "--",
                 f"DEVELOPMENT_TEAM={self.team}", f"PRODUCT_BUNDLE_IDENTIFIER={IPAD_APP}",
                 "-quiet", "-allowProvisioningUpdates"],
                cwd=source, env={**os.environ, "VELUNE_BUILD_NUMBER": build,
                                 "VELUNE_IOS_DEVICE_ID": udid, "VELUNE_IOS_DERIVED_DATA": str(derived)},
            )
            if result.returncode:
                raise ReinstallError("iPad 构建失败。请查看上方 Xcode 错误；如果涉及签名或过期描述文件，"
                                     "请在 Xcode 重新登录 Apple 账号并刷新日常团队的自动签名。")
            app = derived / "Build/Products/Release-iphoneos/Velune.app"
            info = plistlib.loads((app / "Info.plist").read_bytes())
            if (info.get("CFBundleIdentifier"), info.get("CFBundleShortVersionString"),
                    info.get("VeluneDisplayVersion"), str(info.get("CFBundleVersion"))) != (
                        IPAD_APP, version, display_version, build):
                raise ReinstallError("iPad 构建产物的包标识或版本不匹配，请重新构建。")
            self.verify_profile(app, udid)
            self.check_device()
            verify_increase(self.installed(udid)[1], number)
            print(f"覆盖安装 iPad 日常版 {version} ({build})", flush=True)
            # A full release transfer over RoamRun can take more than three minutes.
            receipt = self.device_result("install", "app", str(app), timeout=600, failure=(
                "iPad 覆盖安装失败。请确认已连接并解锁设备，核对 Apple 团队及描述文件后重试。"))
            *reported, observed = self.installed(udid)
            if observed and tuple(reported) != (version, build):
                raise ReinstallError("iPad 已返回安装成功，但设备报告的版本与构建不符。请在 Xcode 核对。")
            launch = self.device_result("process", "launch", IPAD_APP, failure=(
                "iPad 版本已更新，但启动失败。请解锁 iPad、确认开发者信任与描述文件，并打开 Velune。"))
            processes = self.device_result("info", "processes", failure=(
                "iPad 版本已更新并请求启动，但无法回读进程。请连接已解锁的 iPad 并确认 Velune 能启动。"))
            pid = launch.get("process", {}).get("processIdentifier")
            running = next((process for process in processes["runningProcesses"]
                            if pid and process["processIdentifier"] == pid), None)
            if not running:
                raise ReinstallError("iPad 版本已更新，但 Velune 启动后未保持运行。请查看 Xcode 设备日志。")
            if not observed:
                # Without app metadata, the launched process must run from the bundle this install created.
                bundles = [device_path(item.get("installationURL", "")).rstrip("/") + "/"
                           for item in receipt.get("installedApplications", []) if item.get("bundleID") == IPAD_APP]
                if len(bundles) != 1 or not device_path(running.get("executable", "")).startswith(bundles[0]):
                    raise ReinstallError("iPad 已返回安装成功，但无法确认运行的是本次安装的 Velune。请在 Xcode 核对。")
            self.ledger.write_text(json.dumps({"udid": udid, "version": version, "build": build}) + "\n")
        print(f"iPad 日常版 {version} ({build}) 已原位安装并启动。")


class RT3:
    def __init__(self):
        self.serial = required_setting("VELUNE_DAILY_RT3_ADB")
        sdk = Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
                   or Path.home() / "Library/Android/sdk")
        self.adb_path = sdk / "platform-tools/adb"
        tools = [path for path in (sdk / "build-tools").glob("*") if re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", path.name)
                 and (path / "apksigner").is_file() and (path / "aapt2").is_file()]
        if not (self.adb_path.is_file() and tools):
            raise ReinstallError("缺少 Android SDK 的 platform-tools 或 build-tools，请在 SDK Manager 安装。")
        self.tools = max(tools, key=lambda path: tuple(map(int, path.name.split("."))))

    def adb(self, *args, failure="无法连接 RT3。请打开 USB／无线调试并授权这台 Mac，再重试。", timeout=25):
        return run([self.adb_path, "-s", self.serial, *args], failure, timeout=timeout, text=True).strip()

    def probe(self, command):
        try:
            return subprocess.run([self.adb_path, *command], capture_output=True, text=True, timeout=25)
        except subprocess.TimeoutExpired:
            return subprocess.CompletedProcess(command, 1, "", "adb 超时")

    def check_device(self):
        # adb keeps listing a dropped wireless link as "device", so only a real shell command proves it works.
        identify = ("-s", self.serial, "shell", "getprop", "ro.product.device")
        result = self.probe(identify)
        if result.returncode and ":" in self.serial:
            self.probe(("disconnect", self.serial))
            self.probe(("connect", self.serial))
            result = self.probe(identify)
        if result.returncode:
            raise ReinstallError(f"无法连接 RT3（{self.serial}）：{result.stderr.strip()}。"
                                 "请解锁 RT3、开启 USB／无线调试并允许这台 Mac 访问，再重试。")
        if result.stdout.strip() != "peridot":
            raise ReinstallError("ADB 目标不是 Redmi Turbo 3（peridot）。请检查 VELUNE_DAILY_RT3_ADB。")

    def installed(self):
        package = self.adb("shell", "dumpsys", "package", RT3_APP)
        if package == f"Unable to find package: {RT3_APP}":
            return None, None
        build = re.search(r"(?m)^\s*versionCode=([0-9]+)\b", package)
        version = re.search(r"(?m)^\s*versionName=(\S+)\s*$", package)
        if build is None or version is None:
            raise ReinstallError("无法读取 RT3 日常版版本。请用 ADB 核对 app.velune.android 的安装状态。")
        return version[1], build[1]

    def signing(self):
        path = Path(required_setting("VELUNE_DAILY_ANDROID_SIGNING_DIR")).expanduser().resolve()
        keystore = path / "android-release.p12"
        try:
            values = json.loads((path / "android-release.json").read_text())
            fields = {"ANDROID_RELEASE_KEY_ALIAS": values["alias"],
                      "ANDROID_RELEASE_STORE_PASSWORD": values["storePassword"],
                      "ANDROID_RELEASE_KEY_PASSWORD": values["keyPassword"]}
            cert = (path / "android-release-cert.der").read_bytes()
            if not (keystore.stat().st_size and cert and
                    all(isinstance(value, str) and value.strip() for value in fields.values())):
                raise ValueError()
        except (OSError, ValueError, TypeError, KeyError):
            raise ReinstallError("RT3 发行签名材料缺失或无效。请检查本机签名目录的 p12、JSON 和 DER 文件。") from None
        return {**fields, "ANDROID_RELEASE_KEYSTORE_PATH": str(keystore),
                "VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING": "true"}, hashlib.sha256(cert).hexdigest()

    def verify_apk(self, apk, expected_cert, build, version):
        badging = run([self.tools / "aapt2", "dump", "badging", apk],
                      "无法读取发行 APK 的包名和版本，请重新构建。", text=True)
        package = re.search(r"(?m)^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'", badging)
        if package is None or package.groups() != (RT3_APP, build, version):
            raise ReinstallError("RT3 APK 的包名或版本不匹配，请检查发行构建配置。")
        launcher = re.search(r"(?m)^launchable-activity: name='([A-Za-z_][A-Za-z0-9_.]*)'", badging)
        if launcher is None:
            raise ReinstallError("RT3 APK 缺少可启动入口，请检查发行构建的 AndroidManifest.xml。")
        signature = run([self.tools / "apksigner", "verify", "--print-certs", apk],
                        "RT3 APK 的签名验证失败，请检查发行签名材料。", text=True)
        digests = re.findall(
            r"(?m)^(?:Signer #\d+|V[\d.]+ Signer(?: #\d+)?:) certificate SHA-256 digest: ([a-fA-F0-9]{64})\s*$",
            signature,
        )
        if not digests:
            raise ReinstallError("无法读取 apksigner 报告的签名证书指纹，请检查 Android SDK build-tools。")
        if {digest.lower() for digest in digests} != {expected_cert}:
            raise ReinstallError("RT3 APK 的证书与本机发行证书不符，请恢复原发行签名材料。")
        return f"{RT3_APP}/{launcher[1]}"

    def install(self, apk):
        failure = "RT3 覆盖安装失败。请保持设备在线、解锁，并确认系统允许 USB 调试安装。"
        try:
            result = subprocess.run([self.adb_path, "-s", self.serial, "install", "-r", apk],
                                    capture_output=True, text=True, timeout=240)
        except (OSError, subprocess.TimeoutExpired):
            raise ReinstallError(failure) from None
        if result.returncode or "Success" not in result.stdout.splitlines():
            detail = result.stderr + result.stdout
            if "INSTALL_FAILED_VERSION_DOWNGRADE" in detail:
                raise ReinstallError("RT3 拒绝版本倒退。请重新运行任务，以读取设备最新构建号。")
            if "INSTALL_FAILED_UPDATE_INCOMPATIBLE" in detail:
                raise ReinstallError("RT3 现有应用的签名与新版不同。请恢复签发已装版本的发行签名材料。")
            raise ReinstallError(failure)

    def build_apk(self, source, signing, number):
        from remote_android import build
        from remote_build import RemoteError, reachable_host

        arguments = ["--profile", "release", "--assemble-only"]
        try:
            host = reachable_host(ROOT)
            environment = {**os.environ, **signing, "VELUNE_BUILD_NUMBER": number}
            if host:
                # Daily builds keep their remote cache even when develop is checked out in a scratch worktree.
                common = Path(git("rev-parse", "--path-format=absolute", "--git-common-dir"))
                with FileLock(source / "build-output/build-state/locks/android.lock"):
                    build(source, host, arguments, "release", environment=environment,
                          identity=common.parent / ".velune-reinstall-rt3")
        except (OSError, RemoteError, subprocess.SubprocessError) as error:
            raise ReinstallError(f"RT3 远端发行构建失败。{error}") from None
        if not host:
            command = ["bash", "scripts/build-android.sh", *arguments]
            result = subprocess.run(command,
                                    cwd=source, env=environment, capture_output=True)
            if result.returncode:
                output = (result.stdout + result.stderr).lower()
                if any(hint in output for hint in (b"keystore", b"signingconfig", b"signing material")):
                    raise ReinstallError("RT3 发行签名构建失败。请检查原发行 keystore、alias 和口令。")
                raise ReinstallError(f"RT3 发行构建失败（退出码 {result.returncode}）。"
                                     "请先用 build-android 检查 Android 工具链和构建错误，再重试。")
        return source / "app/android/app/build/outputs/apk/release/app-release.apk"

    def reinstall(self, revision, scratch):
        self.check_device()
        _, installed = self.installed()
        number = next_build(installed)
        signing, cert = self.signing()
        with develop_checkout(revision, scratch) as source:
            version, _, build = build_versions(source, number)
            print(f"构建并签名 RT3 日常版 {version} ({build}) · {revision[:12]}", flush=True)
            built = self.build_apk(source, signing, build)
            apk = scratch / "Velune.apk"
            shutil.copyfile(built, apk)
            launcher = self.verify_apk(apk, cert, build, version)
            self.check_device()
            verify_increase(self.installed()[1], number)
            print(f"覆盖安装 RT3 日常版 {version} ({build})", flush=True)
            self.install(apk)
            if self.installed() != (version, build):
                raise ReinstallError("RT3 已返回安装成功，但设备报告的版本与构建不符。请用 ADB 核对。")
            location = self.adb("shell", "pm", "path", RT3_APP)
            paths = re.findall(r"(?m)^package:(/[a-zA-Z0-9_./=~-]+/base\.apk)$", location)
            if len(paths) != 1:
                raise ReinstallError("无法定位 RT3 已安装的 APK，未能核验其发行证书。")
            output = self.adb("shell", "sha256sum", paths[0])
            with apk.open("rb") as apk_file:
                expected = hashlib.file_digest(apk_file, "sha256").hexdigest()
            if output.split()[:1] != [expected]:
                raise ReinstallError("RT3 已安装 APK 与通过发行证书验证的构建不符。请检查设备。")
            failure = "RT3 版本及证书已验证，但应用未启动。请解锁 RT3 并打开 Velune。"
            activity = self.adb("shell", "am", "start", "-W", "-n", launcher, failure=failure)
            if "Status: ok" not in activity.splitlines() or not self.adb("shell", "pidof", RT3_APP, failure=failure):
                raise ReinstallError(failure)
        print(f"RT3 日常版 {version} ({build}) 已原位安装并启动，证书 SHA-256 {cert}。")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=("ipad", "rt3"))
    args = parser.parse_args()
    try:
        common = Path(git("rev-parse", "--path-format=absolute", "--git-common-dir"))
        with FileLock(common / f"reinstall-{args.target}.lock"), tempfile.TemporaryDirectory(
                prefix=f"reinstall-{args.target}-") as temporary:
            scratch = Path(temporary)
            revision = git("rev-parse", "--verify", "refs/heads/develop^{commit}")
            if args.target == "ipad":
                IPad(scratch, common / "daily-ipad.json").reinstall(revision)
            else:
                RT3().reinstall(revision, scratch)
    except ReinstallError as error:
        print(error, file=sys.stderr)
        return 1
    except (OSError, TypeError, KeyError, ValueError, subprocess.SubprocessError):
        print("重装任务无法读取本机配置、设备回执或构建产物。请检查对应工具链后重试。", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
