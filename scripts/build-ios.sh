#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=iphonesimulator
profile=dev
xcode_arguments=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    iphonesimulator|iphoneos) sdk="$1"; shift ;;
    --profile) [[ $# -ge 2 ]] || { echo '--profile 需要 dev 或 release。' >&2; exit 1; }; profile="$2"; shift 2 ;;
    --) shift; xcode_arguments+=("$@"); break ;;
    -configuration|CONFIGURATION=*) echo '请用 --profile dev|release 选择一致的 App／Rust 配置。' >&2; exit 1 ;;
    *) xcode_arguments+=("$1"); shift ;;
  esac
done
architecture_override=false
for argument in ${xcode_arguments[@]+"${xcode_arguments[@]}"}; do
  case "$argument" in
    -configuration|CONFIGURATION=*) echo '请用 --profile dev|release 选择一致的 App／Rust 配置。' >&2; exit 1 ;;
    ARCHS=*) architecture_override=true ;;
  esac
done
case "$profile" in
  dev) configuration=Debug ;;
  release) configuration=Release ;;
  *) echo '用法：scripts/build-ios.sh [iphonesimulator|iphoneos] [--profile dev|release] [xcodebuild 参数]' >&2; exit 1 ;;
esac
if [[ "${VELUNE_BUILD_MANAGED:-}" != ios ]]; then
  exec python3 scripts/build-support.py run --platform ios --profile "$profile" --ios-sdk "$sdk" -- bash "$0" "$sdk" --profile "$profile" -- ${xcode_arguments[@]+"${xcode_arguments[@]}"}
fi
case "$sdk" in
  iphonesimulator) destination='generic/platform=iOS Simulator'; signing=CODE_SIGNING_ALLOWED=NO ;;
  iphoneos) destination='generic/platform=iOS'; signing=CODE_SIGN_STYLE=Automatic ;;
esac
if [[ -n "${VELUNE_IOS_DEVICE_ID:-}" && "$sdk" == iphoneos ]]; then
  destination="id=$VELUNE_IOS_DEVICE_ID"
fi
if [[ "$sdk" == iphonesimulator && "$profile" == dev && "$(uname -m)" == arm64 ]]; then
  if [[ "$architecture_override" == false ]]; then
    xcode_arguments=(ARCHS=arm64 ${xcode_arguments[@]+"${xcode_arguments[@]}"})
  fi
  if primary_checkout=$(git worktree list --porcelain 2>/dev/null | sed -n '1s/^worktree //p') &&
     [[ -d "$primary_checkout/app/ios/Velune.xcodeproj" ]]; then
    source_mapping="\"$(pwd -P)=/^velune\""
    xcode_arguments=(
      COMPILATION_CACHE_ENABLE_CACHING=YES
      "COMPILATION_CACHE_CAS_PATH=$primary_checkout/build-output/ios-compilation-cache.noindex"
      CLANG_ENABLE_PREFIX_MAPPING=YES
      "CLANG_OTHER_PREFIX_MAPPINGS=$source_mapping"
      SWIFT_ENABLE_COMPILE_CACHE=NO
      ${xcode_arguments[@]+"${xcode_arguments[@]}"}
    )
  fi
fi
xcodebuild -project app/ios/Velune.xcodeproj -scheme Velune -configuration "$configuration" \
  -sdk "$sdk" -destination "$destination" -derivedDataPath "${VELUNE_IOS_DERIVED_DATA:-build-output/ios}" \
  -jobs "${VELUNE_BUILD_JOBS:-2}" "$signing" ${xcode_arguments[@]+"${xcode_arguments[@]}"} build
