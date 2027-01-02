"""Optional external producer for managed Mac and physical iOS application builds."""
import os
import subprocess
from pathlib import Path


def producer(root, args, command, environment):
    if command[:1] == ["--"]:
        command = command[1:]
    if environment.get("CI") or not command or command[0] != "bash":
        return None
    if args.platform == "macos" and args.reuse_macos_build:
        target = args.purpose
    elif args.platform == "ios" and args.ios_sdk == "iphoneos" and not args.ios_native_only:
        target = args.ios_sdk
    else:
        return None
    script = root / "scripts" / f"build-{args.platform}.sh"
    if len(command) < 2 or (root / command[1]).resolve() != script:
        return None
    path = environment.get("VELUNE_APPLE_BUILDER")
    if path is None and (root / ".git").exists():
        result = subprocess.run(["git", "config", "--local", "--get", "velune.appleBuilder"],
                                cwd=root, capture_output=True, text=True)
        if result.returncode not in (0, 1):
            raise ValueError("无法读取 Apple 构建器配置")
        path = result.stdout.strip()
    if not path:
        return None
    if not Path(path).is_absolute() or not Path(path).is_file() or not os.access(path, os.X_OK):
        raise ValueError("Apple 构建器需要可执行文件的绝对路径")
    extra = command[command.index("--") + 1:] if "--" in command else []
    if args.platform == "macos" and args.rebuild:
        extra = ["--rebuild"]
    return [path, args.platform, args.profile, target, *extra]


def admission_label(command, label):
    """Keep external transfer and packaging peaks separate from native compiler peaks."""
    from types import SimpleNamespace

    from build_targets import script_request
    request = script_request(command, Path(__file__).resolve().parent)
    if request:
        root, target = request
        if producer(root, SimpleNamespace(**target), target["command"], os.environ):
            return label + " (external)"
    return label
