#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

destination=/Applications/Velune.app
build=true
while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-build) build=false; shift ;;
    --destination)
      [[ $# -ge 2 && "$2" == /* ]] || { echo '--destination 需要绝对应用路径。' >&2; exit 2; }
      destination="$2"; shift 2 ;;
    *) echo '用法：scripts/reinstall-macos.sh [--skip-build] [--destination /absolute/Velune.app]' >&2; exit 2 ;;
  esac
done
[[ "$(uname -s)" == Darwin ]] || { echo '重装需要 macOS 与 Xcode 工具链。' >&2; exit 1; }

python3 scripts/macos_identity.py daily-home >/dev/null

if "$build"; then
  echo '重装阶段：构建新版'
  bash scripts/build-macos.sh --profile release --purpose daily
fi
app="$PWD/build-output/macos/Velune.app"
quit="$app/Contents/Helpers/velune-quit"
[[ -x "$quit" ]] || { echo '待安装产物缺少退出助手，请不带 --skip-build 重新运行。' >&2; exit 1; }
echo '重装阶段：验证日常安装准入与新版签名'
python3 scripts/install-macos.py "$app" --destination "$destination" --validate-only
identifier=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist")
echo '重装阶段：请求旧版正常退出'
"$quit" "$identifier" "$destination"
echo '重装阶段：安装新版'
python3 scripts/install-macos.py "$app" --destination "$destination"
echo '重装阶段：请求后台启动新版'
open -g "$destination"
if "$destination/Contents/Helpers/velune" mcp --check > /dev/null; then
  printf '已安装新版，后台宿主和本机 MCP 已就绪：%s\n' "$destination"
else
  printf '已安装新版，暂时无法确认本机 MCP 就绪：%s\n' "$destination" >&2
fi
