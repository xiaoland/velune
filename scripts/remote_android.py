#!/usr/bin/env python3
"""Run the Android build in an isolated Linux workspace over SSH."""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

from build_lock import FileLock
from remote_build import (
    ROOT,
    SIGNING_NAMES,
    RemoteError,
    prepared_source,
    reachable_host,
    worker,
)
from version import read_build_number

ANDROID = Path("app/android")
NATIVE_OUTPUTS = [Path("build-output") / name for name in ("android-bindings", "android-native", "android-licenses")]


def android_script(command, root=ROOT):
    if command and Path(command[0]).name in ("bash", "sh"):
        command = command[1:]
    if command and Path(command[0]).resolve() == root / "scripts/build-android.sh":
        return command[1:]
    return None


def remote_admission_command(command, root=ROOT):
    if command and Path(command[0]).name == "agent-build":
        command = command[1:]
    if not command:
        return None
    tool, *args = command
    python_args = args[1:] if args[:1] == ["-B"] else args
    reinstall = (Path(tool).name in ("python", "python3") and len(python_args) == 2
                 and Path(python_args[0]).resolve() == root / "scripts/reinstall-mobile.py"
                 and python_args[1] == "rt3")
    gradle = Path(tool).resolve() == root / ANDROID / "gradlew" and any(gradle_task(arg) in GRADLE_TASKS for arg in args)
    if (reinstall or gradle or android_script(command, root) is not None) and reachable_host(root):
        return command
    return None


def signing_mode(profile, environment):
    values = [bool(environment.get(name, "").strip()) for name in SIGNING_NAMES]
    official = environment.get("VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING") == "true"
    if any(values) and not all(values) or official and not all(values):
        raise RemoteError("Android 发行签名需要同时设置本机 keystore、alias 和两项口令。")
    return profile == "release" and official, profile == "release" and all(values)


def sign_apk(directory, environment):
    sdk = Path(environment.get("ANDROID_HOME") or environment.get("ANDROID_SDK_ROOT")
               or Path.home() / "Library/Android/sdk")
    versions = [path for path in (sdk / "build-tools").glob("*")
                if re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", path.name)
                and (path / "apksigner").is_file() and (path / "zipalign").is_file()]
    if not versions:
        raise RemoteError("Mac 缺少 Android SDK build-tools 的 apksigner 或 zipalign。")
    tools = max(versions, key=lambda path: tuple(map(int, path.name.split("."))))
    unsigned = directory / "app-release-unsigned.apk"
    aligned = directory / "aligned.apk"
    signed = directory / "app-release.apk"
    if subprocess.run([tools / "zipalign", "-c", "-P", "16", "4", unsigned],
                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
        subprocess.run([tools / "zipalign", "-P", "16", "4", unsigned, aligned], check=True)
    subprocess.run(
        [tools / "apksigner", "sign", "--ks-type", "PKCS12",
         "--ks", environment["ANDROID_RELEASE_KEYSTORE_PATH"],
         "--ks-key-alias", environment["ANDROID_RELEASE_KEY_ALIAS"],
         "--ks-pass", "env:ANDROID_RELEASE_STORE_PASSWORD",
         "--key-pass", "env:ANDROID_RELEASE_KEY_PASSWORD",
         "--out", signed, aligned if aligned.exists() else unsigned], env=environment, check=True,
    )
    unsigned.unlink()
    aligned.unlink(missing_ok=True)
    Path(f"{signed}.idsig").unlink(missing_ok=True)
    metadata = directory / "output-metadata.json"
    data = json.loads(metadata.read_text())
    data["elements"][0]["outputFile"] = signed.name
    metadata.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")


def output_paths(profile, assemble, tests, lint):
    variant = "debug" if profile == "dev" else "release"
    capitalized = variant.capitalize()
    app_build = ANDROID / "app/build"
    paths = list(NATIVE_OUTPUTS)
    if assemble:
        paths.append(app_build / "outputs/apk" / variant)
    if tests:
        test = "test" + capitalized + "UnitTest"
        paths.extend((app_build / "test-results" / test, app_build / "reports/tests" / test))
    if lint:
        paths.extend(ANDROID / module / "build/reports" / f"lint-results-{variant}.{extension}"
                     for module in ("app", "bindings") for extension in ("html", "xml", "txt", "sarif"))
    return paths


def build(root, host, arguments, profile, *, environment=None, identity=None, gradle_tasks=None):
    root = root.resolve()
    environment = dict(os.environ if environment is None else environment)
    official, signing = signing_mode(profile, environment)
    number = read_build_number(environment.get("VELUNE_BUILD_NUMBER", "1"))
    workspace = identity or root
    variant = "Debug" if profile == "dev" else "Release"
    if gradle_tasks is None:
        assemble = True
        tests = lint = "--assemble-only" not in arguments
        command = ["scripts/build-android.sh", *arguments]
    else:
        assemble = f":app:assemble{variant}" in gradle_tasks
        tests = f":app:test{variant}UnitTest" in gradle_tasks
        lint = f":app:lint{variant}" in gradle_tasks
        command = ["--gradle", profile, *gradle_tasks, *arguments]
    paths = output_paths(profile, assemble, tests, lint)

    from host_admission import command_environment
    tmp = command_environment().get("TMPDIR")
    with prepared_source(root, host, workspace, environment) as key, \
            tempfile.TemporaryDirectory(prefix="velune-android-products-", dir=tmp) as temporary:
        code = worker(host, "android", key, workspace.name, number, "true" if official else "false",
                      "true" if signing else "false", "true" if environment.get("CI") else "", *command)
        if code:
            raise RemoteError(f"远端 Android 构建失败（退出码 {code}，主机 {host}）。")
        archive = Path(temporary) / "outputs.tar"
        with archive.open("wb") as output:
            if code := worker(host, "collect", key, *paths, output=output):
                raise RemoteError(f"远端 Android 产物传输失败（退出码 {code}，主机 {host}）。")
        products = Path(temporary) / "products"
        with tarfile.open(archive) as bundle:
            bundle.extractall(products, filter="data")
        if assemble:
            apk = products / paths[len(NATIVE_OUTPUTS)]
            expected = "app-debug.apk" if profile == "dev" else "app-release-unsigned.apk"
            if not (apk / expected).is_file():
                raise RemoteError(f"远端缺少 APK：{expected}")
            if signing:
                sign_apk(apk, environment)
        for path in paths:
            source, target = products / path, root / path
            if source.exists():
                target.parent.mkdir(parents=True, exist_ok=True)
            if target.is_dir() and not target.is_symlink():
                shutil.rmtree(target)
            else:
                target.unlink(missing_ok=True)
            if source.exists():
                shutil.move(source, target)
        print(f"已取回 Android 产物 · {host} · {key}", flush=True)


GRADLE_TASKS = {f":app:{task}{variant}{suffix}"
                for variant in ("Debug", "Release")
                for task, suffix in (("assemble", ""), ("test", "UnitTest"), ("lint", ""))}


def gradle_task(arg):
    return arg if arg.startswith(":") else f":app:{arg}"


def gradle(root, host, args):
    tasks, options = [], []
    project = root / ANDROID
    while args:
        arg, *args = args
        if arg in ("-p", "--project-dir") and args and Path(args[0]).resolve() == project:
            args = args[1:]
        elif gradle_task(arg) in GRADLE_TASKS:
            tasks.append(gradle_task(arg))
        elif (arg in ("--no-daemon", "--console=plain", "--build-cache", "--no-build-cache", "--stacktrace",
                      "--offline", "--rerun-tasks", "-Pkotlin.compiler.execution.strategy=in-process")
              or re.fullmatch(r"--max-workers=[1-9][0-9]*", arg)):
            options.append(arg)
        else:
            raise RemoteError(f"远端 Android 不支持 Gradle 参数 {arg.partition('=')[0]}，请去掉后重试。")
    variant = "Release" if any("Release" in task for task in tasks) else "Debug"
    if any(variant not in task for task in tasks):
        raise RemoteError("远端 Gradle 每次接受一个变体，请分开执行。")
    profile = "dev" if variant == "Debug" else "release"
    with FileLock(root / "build-output/build-state/locks/android.lock"):
        build(root, host, options, profile, gradle_tasks=tasks)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("gradle",))
    parser.add_argument("arguments", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    route = any(gradle_task(arg) in GRADLE_TASKS for arg in args.arguments)
    if route and (host := reachable_host()):
        gradle(ROOT, host, args.arguments)
        return
    command = [str(ROOT / ANDROID / "gradlew"), *args.arguments]
    if any(not arg.startswith("-") for arg in args.arguments) and not os.environ.get("VELUNE_ADMISSION_LEASE"):
        from build_gate import admit
        command = admit(command, "build-android", cost=4)
    os.execve(command[0], command, {**os.environ, "VELUNE_GRADLE_LOCAL_ENTRY": "1"})


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"远端 Android：{error}")
