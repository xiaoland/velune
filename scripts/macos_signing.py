"""Select a valid local Apple Development signing identity by its SHA-1 selector."""
import re
import subprocess

IDENTITIES = re.compile(r'^\s*\d+\)\s+([0-9A-F]{40})\s+"(Apple Development: [^"]+)"\s*$', re.MULTILINE)
REMEDY = ("请在 Xcode 的 Settings > Accounts > Manage Certificates 中确认本机有有效的 "
          "Apple Development 证书和对应私钥，再重新构建。")


def signing_identity(environment):
    override = environment.get("VELUNE_CODESIGN_IDENTITY", "").strip()
    if override == "-" and environment.get("CI") == "true" and environment.get("GITHUB_ACTIONS") == "true":
        return "-"
    if override and not re.fullmatch(r"[0-9A-Fa-f]{40}", override):
        raise ValueError("VELUNE_CODESIGN_IDENTITY 必须是有效 Apple Development 身份的 40 位 SHA-1")

    result = subprocess.run(["/usr/bin/security", "find-identity", "-v", "-p", "codesigning"],
                            capture_output=True, text=True)
    if result.returncode:
        raise ValueError("无法读取 macOS 钥匙串中的签名身份。" + REMEDY)
    identities = dict(IDENTITIES.findall(result.stdout))
    if override:
        if override.upper() in identities:
            return override.upper()
        raise ValueError("VELUNE_CODESIGN_IDENTITY 未匹配有效的 Apple Development 身份。" + REMEDY)
    if not identities:
        raise ValueError("找不到有效的 Apple Development 签名身份。" + REMEDY)
    # Keep the chosen subject stable across renewals even when other teams have valid identities.
    return min(identities, key=lambda selector: (identities[selector], selector))
