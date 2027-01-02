"""Canonical semantic identity for top-level platform build requests."""
from pathlib import Path

SCRIPT_REQUEST_NAMES = {"build-macos.sh", "build-ios.sh", "build-android.sh"}


def canonical_producer_command(command):
    normalized = list(command)
    if len(normalized) > 1 and Path(normalized[0]).name == "bash":
        script = Path(normalized[1])
        if script.name in SCRIPT_REQUEST_NAMES and script.parent.name == "scripts":
            normalized[1] = f"scripts/{script.name}"
    return normalized


def run_target(args, command):
    """Return the semantic target of a build-support run invocation.

    Admission transport flags are deliberately absent: --admit changes how the
    same build is queued, not what artifact is requested.
    """
    return {
        "platform": args.platform,
        "profile": args.profile,
        "purpose": args.purpose,
        "reuse_macos_build": bool(args.reuse_macos_build),
        "rebuild": bool(args.rebuild),
        "android_native_only": bool(args.android_native_only),
        "android_assemble_only": bool(args.android_assemble_only),
        "ios_sdk": args.ios_sdk,
        "ios_native_only": bool(args.ios_native_only),
        "command": canonical_producer_command(command),
    }


def _value_options(arguments, names):
    values = {name: None for name in names}
    flags = set()
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument in values:
            if index + 1 >= len(arguments):
                return None, None
            values[argument] = arguments[index + 1]
            index += 2
        elif argument.startswith("--"):
            flags.add(argument)
            index += 1
        else:
            return None, None
    return values, flags


def macos_request(script_arguments):
    values, flags = _value_options(script_arguments, ("--profile", "--purpose"))
    if values is None:
        return None
    unknown = flags - {"--build-only", "--rebuild", "--admit"}
    profile = values["--profile"] or "dev"
    purpose = values["--purpose"] or "development"
    if unknown or profile not in {"dev", "release"} or purpose not in {"development", "daily"}:
        return None
    command = ["bash", "scripts/build-macos.sh", "--profile", profile, "--purpose", purpose]
    return {
        "platform": "macos", "profile": profile, "purpose": purpose,
        "reuse_macos_build": True, "rebuild": "--rebuild" in flags,
        "android_native_only": False, "android_assemble_only": False,
        "ios_sdk": None, "ios_native_only": False, "command": command,
    }


def ios_request(script_arguments):
    sdk = "iphonesimulator"
    profile = "dev"
    xcode_arguments = []
    index = 0
    valid = True
    while index < len(script_arguments):
        argument = script_arguments[index]
        if argument in {"iphonesimulator", "iphoneos"}:
            sdk = argument
            index += 1
        elif argument == "--profile" and index + 1 < len(script_arguments):
            profile = script_arguments[index + 1]
            index += 2
        elif argument == "--":
            xcode_arguments.extend(script_arguments[index + 1:])
            break
        elif argument in {"-configuration"} or argument.startswith("CONFIGURATION="):
            valid = False
            break
        else:
            xcode_arguments.append(argument)
            index += 1
    if not valid or profile not in {"dev", "release"}:
        return None
    if any(argument == "-configuration" or argument.startswith("CONFIGURATION=") for argument in xcode_arguments):
        return None
    command = ["bash", "scripts/build-ios.sh", sdk, "--profile", profile, "--", *xcode_arguments]
    return {
        "platform": "ios", "profile": profile, "purpose": "development",
        "reuse_macos_build": False, "rebuild": False,
        "android_native_only": False, "android_assemble_only": False,
        "ios_sdk": sdk, "ios_native_only": False, "command": command,
    }


def android_request(script_arguments):
    allowed = {"--skip-native", "--assemble-only", "--isolated-eval", "--emulator", "--diagnostics"}
    profile = "dev"
    flags = []
    index = 0
    while index < len(script_arguments):
        argument = script_arguments[index]
        if argument == "--profile" and index + 1 < len(script_arguments):
            profile = script_arguments[index + 1]
            index += 2
        elif argument in allowed:
            flags.append(argument)
            index += 1
        else:
            return None
    if profile not in {"dev", "release"}:
        return None
    command = ["bash", "scripts/build-android.sh", "--profile", profile]
    for argument in ("--emulator", "--isolated-eval", "--skip-native", "--diagnostics", "--assemble-only"):
        if argument in flags:
            command.append(argument)
    return {
        "platform": "android", "profile": profile, "purpose": "development",
        "reuse_macos_build": False, "rebuild": False,
        "android_native_only": False, "android_assemble_only": "--assemble-only" in flags,
        "ios_sdk": None, "ios_native_only": False, "command": command,
    }


SCRIPT_REQUESTS = {
    "build-macos.sh": macos_request,
    "build-ios.sh": ios_request,
    "build-android.sh": android_request,
}


def script_request(command, scripts_dir):
    """Canonicalize a top-level platform script invocation from scripts_dir."""
    if not command:
        return None
    tool, *arguments = command
    if Path(tool).name == "bash" and arguments:
        script_text, script_arguments = arguments[0], arguments[1:]
    else:
        script_text, script_arguments = tool, arguments
    script = Path(script_text)
    parser = SCRIPT_REQUESTS.get(script.name)
    if parser is None:
        return None
    resolved = script.resolve()
    if resolved.parent.resolve() != Path(scripts_dir).resolve():
        return None
    target = parser(script_arguments)
    if target is None:
        return None
    return resolved.parent.parent, target


def receipt_file_name(target):
    """Name the build-support receipt for a canonical queued target."""
    platform = target.get("platform")
    if platform == "android" and target.get("android_native_only"):
        base = "android-native"
    elif platform == "android" and target.get("android_assemble_only"):
        base = "android-apk"
    elif platform == "ios":
        sdk = target.get("ios_sdk") or "iphonesimulator"
        if target.get("ios_native_only"):
            base = f"ios-native-{sdk}"
        else:
            base = "ios" if sdk == "iphonesimulator" else "ios-iphoneos"
    else:
        base = str(platform)
    if platform == "android" and "--emulator" in target.get("command", []):
        base += "-emulator"
    suffix = "-" + target.get("purpose", "development") if platform == "macos" else ""
    return f"{base}-{target.get('profile')}{suffix}.json"
