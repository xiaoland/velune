#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
profile=dev
purpose=development
rebuild=false
admit=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      [[ $# -ge 2 ]] || { echo '缺少 --profile 的值' >&2; exit 2; }
      profile="$2"; shift 2 ;;
    --purpose)
      [[ $# -ge 2 ]] || { echo '缺少 --purpose 的值' >&2; exit 2; }
      purpose="$2"; shift 2 ;;
    --build-only) shift ;;
    --rebuild) rebuild=true; shift ;;
    --admit) admit=true; shift ;;
    *) echo '用法：scripts/build-macos.sh [--profile dev|release] [--purpose development|daily] [--rebuild] [--admit]' >&2; exit 2 ;;
  esac
done
[[ "$profile" == dev || "$profile" == release ]] || { echo 'profile 必须是 dev 或 release' >&2; exit 2; }
[[ "$purpose" == development || "$purpose" == daily ]] || { echo 'purpose 必须是 development 或 daily' >&2; exit 2; }
[[ "$(uname -s)" == Darwin ]] || { echo 'This script requires macOS + Xcode Command Line Tools.' >&2; exit 1; }
command -v cargo >/dev/null
command -v go >/dev/null
xcrun --find swiftc >/dev/null
if [[ "${VELUNE_BUILD_MANAGED:-}" != macos ]]; then
  reuse=(--reuse-macos-build)
  [[ "$rebuild" == true ]] && reuse+=(--rebuild)
  [[ "$admit" == true ]] && reuse+=(--admit)
  exec python3 scripts/build-support.py run --platform macos --profile "$profile" --purpose "$purpose" "${reuse[@]}" -- \
    bash scripts/build-macos.sh --profile "$profile" --purpose "$purpose"
fi
identity="${VELUNE_MACOS_SIGNING_SELECTOR:?缺少构建入口选定的 Mac 签名身份}"
identity_json=$(python3 scripts/macos_identity.py describe --purpose "$purpose" --profile "$profile" --root "$PWD")
app=$(printf '%s' "$identity_json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["bundlePath"])')
executable=$(printf '%s' "$identity_json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["executableName"])')
IFS=$'\t' read -r product_version version_core build_number < <(python3 scripts/version.py --format build-info)
app_base=$(dirname "$app")
result_base="$PWD/build-output/build-state/results/macos-$profile-$purpose"
stage_log="$result_base.stages.jsonl"
rust_receipt="$result_base.native.json"
publish_receipt="$result_base.native-publish.json"
mkdir -p "$(dirname "$stage_log")"
: > "$stage_log"
rm -f "$rust_receipt" "$publish_receipt"
current_stage=""
current_stage_started=0
monotonic() {
  python3 -c 'import time; print(time.monotonic())'
}
finish_stage() {
  local name="$1" status="$2" end
  end=$(monotonic)
  printf '{"name":"%s","start":%s,"end":%s,"status":"%s"}\n' "$name" "$current_stage_started" "$end" "$status" >> "$stage_log"
}
begin_stage() {
  current_stage="$1"
  current_stage_started=$(monotonic)
}
end_stage() {
  finish_stage "$current_stage" ok
  current_stage=""
}
trap 'if [[ -n "$current_stage" ]]; then finish_stage "$current_stage" failed; fi' EXIT
plan_field() {
  python3 - "$1" "$2" <<'PY'
import json,sys
try:
    value=json.loads(open(sys.argv[1]).read()).get(sys.argv[2])
except (OSError,ValueError):
    value=None
print('' if value is None else value)
PY
}
write_rust_receipt() {
  python3 - "$rust_cache_status" "$cache_key" "$cache_reason" "$cargo_started" <<'PY' | python3 scripts/build-support.py write "$rust_receipt"
import json,sys
print(json.dumps({'status':sys.argv[1],'key':sys.argv[2] or None,'reason':sys.argv[3],
                  'cargo_started':sys.argv[4]=='true'},sort_keys=True))
PY
}
begin_stage package_sign
hapi_tunwg=$(bash scripts/install-hapi-tunwg.sh)
end_stage
native_configuration=debug
[[ "$profile" == release ]] && native_configuration=release
bindings="$PWD/build-output/bindings/swift"
licenses="build-output/build-state/licenses/macos-$profile/rust-licenses.txt"
mkdir -p "$bindings" "$(dirname "$licenses")" "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks" "$app/Contents/Helpers"
begin_stage rust
native_plan="$result_base.native-plan.json"
python3 -B scripts/macos_native_cache.py prepare --profile "$profile" --purpose "$purpose" --plan-out "$native_plan" > /dev/null
cache_status=$(plan_field "$native_plan" status)
cache_key=$(plan_field "$native_plan" key)
cache_reason=$(plan_field "$native_plan" reason)
cache_library=$(plan_field "$native_plan" library)
cache_helper=$(plan_field "$native_plan" helper)
cache_generator=$(plan_field "$native_plan" generator)
cache_licenses=$(plan_field "$native_plan" licenses)
rust_cache_status="$cache_status"
if [[ "$cache_status" == hit ]]; then
  cargo_started=false
  native_library="$cache_library"
  helper_source="$cache_helper"
  write_rust_receipt
else
  cargo_started=true
  rust_cache_status="$cache_status"
  write_rust_receipt
  if [[ "${VELUNE_APPLE_REMOTE_BUILD:-}" == 1 && -n "${VELUNE_APPLE_REMOTE_HOST:-}" ]]; then
    python3 -B scripts/remote_apple.py macos
    native_library="build-output/apple-native/linked/libvelune_bindings.dylib"
    helper_source="build-output/apple-native/linked/velune"
  else
    cargo build --locked --profile "$profile" -p velune-bindings --lib -p velune-mcp --bin velune --features velune-mcp/stdio
    native_library="target/$native_configuration/libvelune_bindings.dylib"
    helper_source="target/$native_configuration/velune"
  fi
fi
[[ -f "$native_library" && -x "$helper_source" ]] || { echo 'Rust 原生产物不完整' >&2; exit 1; }
# Keep the helper from the selected native artifacts before later build steps can replace target/.
python3 scripts/build-support.py copy "$helper_source" "$app/Contents/Helpers/velune"
if [[ "$cache_status" == hit ]]; then
  [[ -f "$cache_licenses" ]] || { echo '缓存的 Rust 许可清单不完整' >&2; exit 1; }
  python3 scripts/build-support.py copy "$cache_licenses" "$licenses"
elif [[ "${VELUNE_APPLE_REMOTE_BUILD:-}" != 1 || -z "${VELUNE_APPLE_REMOTE_HOST:-}" ]]; then
  python3 -I scripts/android-licenses.py local-runtime,remote "$licenses" "$(rustc -vV | awk '/^host:/ {print $2}')"
fi
end_stage
cat <<'PLIST' | python3 scripts/macos_identity.py stamp --purpose "$purpose" --root "$PWD" | python3 scripts/build-support.py write "$app/Contents/Info.plist"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIconFile</key><string>Velune</string>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>CFBundleLocalizations</key><array><string>en</string><string>zh-Hans</string><string>zh-Hant</string></array>
<key>LSMinimumSystemVersion</key><string>15.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>UTExportedTypeDeclarations</key><array><dict>
<key>UTTypeIdentifier</key><string>local.velune.conversation-link</string>
<key>UTTypeDescription</key><string>Velune conversation link</string>
<key>UTTypeConformsTo</key><array><string>public.data</string></array>
</dict><dict>
<key>UTTypeIdentifier</key><string>local.velune.conversation-group</string>
<key>UTTypeDescription</key><string>Velune conversation list group</string>
<key>UTTypeConformsTo</key><array><string>public.data</string></array>
</dict></array>
</dict></plist>
PLIST
begin_stage package_sign
prepared="$PWD/build-output/build-state/prepared/macos-$profile/libvelune_bindings.dylib"
prepared_stamp="$PWD/build-output/build-state/prepared/macos-$profile/signature.json"
mkdir -p "$(dirname "$prepared")"
source_hash=$(python3 scripts/build-support.py sha256 --digest-only "$native_library")
prepared_hash=$(python3 scripts/build-support.py sha256 --digest-only "$prepared" 2>/dev/null || true)
prepared_is_current=$(python3 - "$prepared_stamp" "$source_hash" "$prepared_hash" <<'PY'
import json,os,sys
from pathlib import Path
try:
    stamp=json.loads(Path(sys.argv[1]).read_text())
except (OSError, ValueError):
    stamp={}
print('yes' if stamp.get('source_sha256') == sys.argv[2]
      and stamp.get('signing_identity') == os.environ['VELUNE_MACOS_SIGNING_SELECTOR']
      and stamp.get('prepared_sha256') == sys.argv[3]
      and sys.argv[3] else 'no')
PY
)
if [[ "$prepared_is_current" != yes ]]; then
  python3 scripts/build-support.py copy "$native_library" "$prepared"
  install_name_tool -id '@rpath/libvelune_bindings.dylib' "$prepared"
  codesign --force --sign "$identity" "$prepared"
  codesign --verify --strict "$prepared"
  prepared_hash=$(python3 scripts/build-support.py sha256 --digest-only "$prepared")
  python3 - "$source_hash" "$prepared_hash" <<'PY' | python3 scripts/build-support.py write "$prepared_stamp"
import json,os,sys
print(json.dumps({'source_sha256':sys.argv[1],
                  'signing_identity':os.environ['VELUNE_MACOS_SIGNING_SELECTOR'],
                  'prepared_sha256':sys.argv[2]},sort_keys=True))
PY
fi
end_stage
begin_stage bindgen
bindgen_args=(--library "$native_library" --language swift --out-dir "$bindings")
if [[ "$cache_status" == hit ]]; then
  [[ -x "$cache_generator" ]] || { echo '缓存的 bindings 生成器不可执行' >&2; exit 1; }
  bindgen_args+=(--generator "$cache_generator")
fi
python3 scripts/build-support.py bindgen "${bindgen_args[@]}"
python3 scripts/build-support.py copy "$prepared" "$app/Contents/Frameworks/libvelune_bindings.dylib"
mkdir -p build-output/swift-ffi build-output/swift-bindings
python3 scripts/build-support.py sync "$bindings" build-output/swift-bindings --include '*.swift' --prune
python3 scripts/build-support.py sync "$bindings" build-output/swift-ffi --include '*.h' --prune
{
  echo 'module VeluneBindingsFFI {'
  for header in build-output/swift-ffi/*.h; do echo "    header \"$(basename "$header")\""; done
  echo '    export *'
  echo '    use "Darwin"'
  echo '    use "_Builtin_stdbool"'
  echo '    use "_Builtin_stdint"'
  echo '}'
} | python3 scripts/build-support.py write build-output/swift-ffi/module.modulemap
end_stage
if [[ "$cargo_started" == true && -n "$cache_key" ]]; then
  if publish_result=$(python3 -B scripts/macos_native_cache.py publish --profile "$profile" --purpose "$purpose" --key "$cache_key" --volatile "$(plan_field "$native_plan" volatile)" --library "$native_library" --helper "$helper_source" --bindings "$bindings" --licenses "$licenses"); then
    printf '%s\n' "$publish_result" | python3 scripts/build-support.py write "$publish_receipt"
  else
    echo '原生产物缓存发布失败；本次应用包不受影响' >&2
  fi
fi
configuration=debug
if [[ "$profile" == release ]]; then configuration=release; fi
export VELUNE_MAC_BUILD_PURPOSE="$purpose"
swift_environment=(/usr/bin/env -u CODEX_TOOL_CALL_ID SWIFT_DETERMINISTIC_HASHING=1)
swift=(swift)
if [[ "$purpose" == development ]]; then
  swiftpm_bin="${VELUNE_MACOS_SWIFTPM_BIN:-}"
  if [[ -n "$swiftpm_bin" ]]; then
    swift_environment+=(SWIFT_EXEC="$(xcrun --find swiftc)" CC="$(xcrun --find clang)")
    swift=("$swiftpm_bin/swift")
  fi
fi
if [[ "$configuration" == debug && "$purpose" == development && -z "${XCBUILD_TOOL:-}" && -z "${XCODE_XCCONFIG_FILE:-}" ]]; then
  backend="$(xcode-select -p)/../SharedFrameworks/SwiftBuild.framework/Versions/A/Support/swbuild"
  if [[ -x "$backend" ]] && primary_checkout=$(git worktree list --porcelain 2>/dev/null | sed -n '1s/^worktree //p') &&
     [[ -d "$primary_checkout/app/mac" ]]; then
    swift_environment+=("VELUNE_SWBUILD=$backend" "VELUNE_MAC_CAS=$primary_checkout/build-output/macos-compilation-cache.noindex"
                        "XCBUILD_TOOL=$PWD/scripts/macos-swbuild.py")
  fi
fi
swift=("${swift_environment[@]}" "${swift[@]}")
swiftpm_version=$("${swift[@]}" package --version)
printf '%s\n' "$swiftpm_version"
begin_stage swift
"${swift[@]}" build --build-system xcode --arch "$(uname -m)" --configuration "$configuration" --product VeluneMac -j "${CARGO_BUILD_JOBS:-2}" --force-resolved-versions \
  -Xlinker -L -Xlinker "$(dirname "$prepared")" \
  -Xlinker -lvelune_bindings -Xlinker -rpath -Xlinker '@executable_path/../Frameworks'
swift_binary_directory=$("${swift[@]}" build --build-system xcode --arch "$(uname -m)" --configuration "$configuration" --product VeluneMac --show-bin-path)
python3 scripts/build-support.py copy "$swift_binary_directory/VeluneMac" "$app/Contents/MacOS/$executable"
xcrun swiftc -swift-version 6 -target "$(uname -m)-apple-macosx15.0" \
  app/mac/LocalQuit.swift scripts/quit-macos.swift -o "$app/Contents/Helpers/velune-quit"
end_stage
begin_stage package_sign
resources="$app/Contents/Resources"
for catalog in app/i18n/*.json; do
  python3 scripts/build-support.py copy "$catalog" "$resources/$(basename "$catalog")"
done
hapi_relay="$resources/HapiRelay"
iconset="build-output/build-state/icons/macos-$profile.iconset"
mkdir -p "$(dirname "$iconset")"
icon="$app_base/Velune.icns"
icon_inputs=$(find assets/brand scripts/render-app-icon.swift -type f -print0 | sort -z | xargs -0 shasum -a 256 | shasum -a 256 | awk '{print $1}')
icon_stamp="build-output/build-state/icons/macos-$profile.sha256"
if [[ "$(cat "$icon_stamp" 2>/dev/null || true)" != "$icon_inputs" || ! -f "$icon" ]]; then
  xcrun swift scripts/render-app-icon.swift assets/brand "$iconset"
  iconutil -c icns "$iconset" -o "$icon"
  printf '%s\n' "$icon_inputs" | python3 scripts/build-support.py write "$icon_stamp"
fi
python3 scripts/build-support.py stage-macos-resources "$resources" "$hapi_tunwg" "$licenses" "$icon"
python3 scripts/build-support.py stage-cloudflare-template "$resources/cloudflare-sandbox"
mkdir -p "$hapi_relay"
xcrun clang -arch "$(uname -m)" -mmacosx-version-min=15.0 -Os -Wall -Wextra -Werror \
  scripts/hapi-relay-supervisor.c -o "$hapi_relay/supervisor"
python3 - "$app/Contents/Info.plist" "$product_version" "$version_core" "$build_number" <<'PY' | python3 scripts/build-support.py write "$app/Contents/Info.plist"
import plistlib,sys
from pathlib import Path
plist=plistlib.loads(Path(sys.argv[1]).read_bytes())
version,version_core,build_number=sys.argv[2:]
plist['CFBundleVersion']=build_number
plist['CFBundleShortVersionString']=version_core
plist['VeluneDisplayVersion']=version
plist['CFBundleGetInfoString']=version
sys.stdout.buffer.write(plistlib.dumps(plist))
PY
python3 - "$profile" "$purpose" "$app/Contents/Info.plist" "$product_version" "$hapi_tunwg" "$swiftpm_version" <<'PY' | python3 scripts/build-support.py write "$resources/build-manifest.json"
import hashlib,json,os,platform,plistlib,re,subprocess,sys
from pathlib import Path
def cmd(*args): return subprocess.check_output(args,text=True).strip()
profile,purpose=sys.argv[1:3]
context=plistlib.loads(Path(sys.argv[3]).read_bytes())['VeluneExecutionContext']
version=sys.argv[4]
provenance=json.loads(cmd('python3','scripts/build-support.py','source-provenance'))
schema=int(re.search(r'const CURRENT_SCHEMA_VERSION: u32 = (\d+);', Path('packages/application/src/repository.rs').read_text()).group(1))
manifest={'source_commit':provenance['source_commit'],'dirty':provenance['dirty'],'lock_sha256':hashlib.sha256(Path('Cargo.lock').read_bytes()).hexdigest(),'bindings_version':'0.1.0','uniffi_version':'0.32.2','ui_version':version,'simulation':False,'control_transport':'uniffi','language_contract':'typed','config_schema_version':schema,'supported_modes':['conversation_projection','llm_gateway','runtime_instances','synthetic_preview'],'native_verified':False,'rust':cmd('rustc','--version'),'swift':cmd('xcrun','swiftc','--version'),'xcode':cmd('xcodebuild','-version'),'architecture':platform.machine(),'macos':platform.mac_ver()[0],'build_command':f'bash scripts/build-macos.sh --profile {profile} --purpose {purpose}','profile':profile,'purpose':purpose,'execution_context':context}
manifest['go']=cmd('go','version')
if os.environ.get('VELUNE_APPLE_REMOTE_BUILD') == '1' and os.environ.get('VELUNE_APPLE_REMOTE_IDENTITY'):
    native_toolchain=json.loads(os.environ['VELUNE_APPLE_REMOTE_IDENTITY'])
    manifest['native_toolchain']=native_toolchain
    manifest['rust']=native_toolchain['rust_go'].splitlines()[0]
    manifest['go']=native_toolchain['rust_go'].splitlines()[-1]
manifest['swiftpm']=sys.argv[6]
manifest['xurl_revision']=Path('build-output/runtime-support/xurl/REVISION').read_text().strip()
manifest['hapi_tunwg_revision']=Path(sys.argv[5]).parent.name
manifest['hapi_tunwg_sha256']=hashlib.sha256(Path(sys.argv[5]).read_bytes()).hexdigest()
manifest['relaykit_go_mod_sha256']=hashlib.sha256(Path('packages/ai-provider/relaykit-bridge/go.mod').read_bytes()).hexdigest()
manifest['relaykit_go_sum_sha256']=hashlib.sha256(Path('packages/ai-provider/relaykit-bridge/go.sum').read_bytes()).hexdigest()
print(json.dumps(manifest,ensure_ascii=False,indent=2))
PY
codesign --force --sign "$identity" "$app/Contents/Helpers/velune"
codesign --force --sign "$identity" "$app/Contents/Helpers/velune-quit"
codesign --force --sign "$identity" "$app/Contents/Resources/xurl/bin/xurl"
codesign --force --sign "$identity" "$hapi_relay/tunwg"
codesign --force --sign "$identity" "$hapi_relay/supervisor"
codesign --force --sign "$identity" "$app"
codesign --verify --deep --strict "$app"
python3 scripts/build-support.py sha256 "$app/Contents/MacOS/$executable" "$app/Contents/Frameworks/libvelune_bindings.dylib" | python3 scripts/build-support.py write "$app_base/binary-sha256.txt"
end_stage
printf '已构建：%s\n' "$app"
