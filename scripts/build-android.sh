#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
emulator=false
profile=dev
skip_native=false
diagnostics=false
assemble_only=false
isolated_eval=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-native) skip_native=true; shift ;;
    --assemble-only) assemble_only=true; shift ;;
    --isolated-eval) isolated_eval=true; shift ;;
    --emulator) emulator=true; shift ;;
    --diagnostics) diagnostics=true; shift ;;
    --profile) [[ $# -ge 2 ]] || { echo '--profile 需要 dev 或 release。' >&2; exit 1; }; profile="$2"; shift 2 ;;
    *) echo '用法：scripts/build-android.sh [--profile dev|release] [--diagnostics] [--emulator] [--skip-native] [--assemble-only] [--isolated-eval]' >&2; exit 1 ;;
  esac
done
if [[ "$emulator" == true && "$profile" != dev ]]; then
  echo '--emulator 仅支持 dev 构建。' >&2
  exit 1
fi
if [[ "$isolated_eval" == true ]]; then
  if [[ "$profile" != release || "${VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING:-}" == true ||
        "${VELUNE_ANDROID_SIGN_ON_MAC:-}" == true || -n "${ANDROID_RELEASE_KEYSTORE_PATH:-}" ]]; then
    echo '隔离验收只能构建未签名的 Release 包，请移除发行签名配置。' >&2
    exit 1
  fi
fi
if [[ "$skip_native" == true && "$diagnostics" == true ]]; then
  echo '--skip-native 沿用已有 native 特性；请去掉 --diagnostics，或执行正常构建以选择诊断配置。' >&2
  exit 1
fi
case "$profile" in
  dev) output_profile=debug; variant=Debug; apk=debug/app-debug.apk ;;
  release) output_profile=release; variant=Release; apk=release/app-release-unsigned.apk ;;
  *) echo '--profile 需要 dev 或 release。' >&2; exit 1 ;;
esac
if [[ "$profile" == release && "${VELUNE_ANDROID_SIGN_ON_MAC:-false}" != true ]]; then
  signing_material=true
  for name in ANDROID_RELEASE_KEYSTORE_PATH ANDROID_RELEASE_STORE_PASSWORD ANDROID_RELEASE_KEY_ALIAS ANDROID_RELEASE_KEY_PASSWORD; do
    [[ -n "${!name:-}" ]] || signing_material=false
  done
  if [[ "${VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING:-}" == true || "$signing_material" == true ]]; then
    apk=release/app-release.apk
  fi
fi
if [[ "${VELUNE_BUILD_MANAGED:-}" != android ]]; then
  arguments=(--profile "$profile")
  [[ "$emulator" == false ]] || arguments+=(--emulator)
  [[ "$isolated_eval" == false ]] || arguments+=(--isolated-eval)
  [[ "$skip_native" == false ]] || arguments+=(--skip-native)
  [[ "$diagnostics" == false ]] || arguments+=(--diagnostics)
  manager_arguments=(run --platform android --profile "$profile")
  if [[ "$assemble_only" == true ]]; then
    arguments+=(--assemble-only)
    manager_arguments+=(--android-assemble-only)
  fi
  exec python3 scripts/build-support.py "${manager_arguments[@]}" -- bash "$0" "${arguments[@]}"
fi
python3 scripts/version.py --format build-info >/dev/null
if [[ -z "${JAVA_HOME:-}" && "$(uname -s)" == Darwin ]]; then
  export JAVA_HOME
  JAVA_HOME=$(/usr/libexec/java_home -v 17)
fi
if [[ -z "${ANDROID_HOME:-}" ]]; then
  export ANDROID_HOME="${ANDROID_SDK_ROOT:-}"
  if [[ -z "$ANDROID_HOME" ]]; then
    case "$(uname -s)" in
      Darwin) export ANDROID_HOME="$HOME/Library/Android/sdk" ;;
      Linux) export ANDROID_HOME="$HOME/Android/Sdk" ;;
    esac
  fi
fi
[[ -d "${ANDROID_HOME:-}" ]] || { echo '请设置 ANDROID_HOME 指向 Android SDK。' >&2; exit 1; }
native_variant=default
[[ "$emulator" == false ]] || native_variant=emulator
IFS=$'\t' read -r rust_target _ abi < <(python3 scripts/build-support.py mobile-bindings-config android "$native_variant")
if [[ "$skip_native" == false ]]; then
  arguments=(--profile "$profile")
  [[ "$emulator" == false ]] || arguments+=(--emulator)
  [[ "$diagnostics" == false ]] || arguments+=(--diagnostics)
  bash scripts/build-android-native.sh "${arguments[@]}"
else
  python3 scripts/build-support.py verify-bindings \
    --library "build-output/cross-rust/$rust_target/$output_profile/libvelune_bindings.so" \
    --language kotlin --out-dir build-output/android-bindings --android-profile "$profile" \
    --artifact "build-output/android-native/$abi/libvelune_bindings.so" \
    --artifact build-output/android-native/rustls-platform-verifier-0.2.0.aar \
    --artifact build-output/android-licenses/rust-licenses.txt --artifact build-output/android-licenses/LICENSE
fi
for artifact in build-output/android-bindings/app/velune/bindings/velune_bindings.kt "build-output/android-native/$abi/libvelune_bindings.so" build-output/android-native/rustls-platform-verifier-0.2.0.aar build-output/android-licenses/rust-licenses.txt; do
  [[ -f "$artifact" ]] || { echo "缺少构建产物：$artifact；请先运行 scripts/build-android-native.sh。" >&2; exit 1; }
done
tasks=(":app:assemble$variant")
gradle_options=(--console=plain --max-workers="${VELUNE_BUILD_JOBS:-2}")
[[ "$emulator" == false ]] || gradle_options+=(-PveluneEmulator=true)
[[ "$isolated_eval" == false ]] || gradle_options+=(-PveluneApplicationId=app.velune.eval)
if [[ "${VELUNE_BUILD_GATE:-}" == 1 ]]; then
  gradle_options+=(--no-daemon -Pkotlin.compiler.execution.strategy=in-process)
fi
local_debug=false
if [[ "$profile" == dev && -z "${CI:-}" ]]; then
  local_debug=true
  gradle_options+=(--build-cache)
fi
if [[ "$assemble_only" == false ]]; then
  tasks+=(":app:test${variant}UnitTest" ":app:lint$variant")
  if [[ "$local_debug" == true ]]; then
    python3 scripts/android_lint_metadata.py seed
  fi
fi
app/android/gradlew -p app/android "${tasks[@]}" "${gradle_options[@]}"
if [[ "$assemble_only" == false && "$local_debug" == true ]]; then
  python3 scripts/android_lint_metadata.py store
fi
[[ -s "app/android/app/build/outputs/apk/$apk" ]] || { echo "缺少当前变体 APK：app/android/app/build/outputs/apk/$apk" >&2; exit 1; }
printf '已构建：%s/app/android/app/build/outputs/apk/%s\n' "$PWD" "$apk"
