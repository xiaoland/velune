#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
variant=default
emulator=false
profile=dev
while [[ $# -gt 0 ]]; do
  case "$1" in
    --emulator) emulator=true; shift ;;
    --diagnostics) variant=diagnostics; shift ;;
    --profile) [[ $# -ge 2 ]] || { echo '--profile 需要 dev 或 release。' >&2; exit 1; }; profile="$2"; shift 2 ;;
    *) echo '用法：scripts/build-android-native.sh [--profile dev|release] [--diagnostics] [--emulator]' >&2; exit 1 ;;
  esac
done
if [[ "$emulator" == true && "$profile" != dev ]]; then
  echo '--emulator 仅支持 dev 构建。' >&2
  exit 1
fi
case "$profile" in
  dev) output_profile=debug ;;
  release) output_profile=release ;;
  *) echo '--profile 需要 dev 或 release。' >&2; exit 1 ;;
esac
if [[ "${VELUNE_BUILD_MANAGED:-}" != android ]]; then
  arguments=(--profile "$profile")
  [[ "$emulator" == false ]] || arguments+=(--emulator)
  [[ "$variant" != diagnostics ]] || arguments+=(--diagnostics)
  exec python3 scripts/build-support.py run --platform android --profile "$profile" --android-native-only -- bash "$0" "${arguments[@]}"
fi
if [[ "$emulator" == true ]]; then
  if [[ "$variant" == diagnostics ]]; then variant=emulator-diagnostics; else variant=emulator; fi
fi
IFS=$'\t' read -r rust_target features abi < <(python3 scripts/build-support.py mobile-bindings-config android "$variant")

ndk=$(python3 scripts/build-support.py android-ndk)
native_source=$(python3 scripts/build-support.py native-source android --profile "$profile" --variant "$variant")
case "$(uname -s)" in
  Darwin) host_tag=darwin-x86_64 ;;
  Linux) host_tag=linux-x86_64 ;;
  *) echo '需要 macOS 或 Linux 上的 Android NDK。' >&2; exit 1 ;;
esac
toolchain="$ndk/toolchains/llvm/prebuilt/$host_tag/bin"
compiler="$toolchain/${rust_target}28-clang"
[[ -x "$compiler" ]] || { echo "找不到 API 28 的 $abi NDK 编译器：$compiler" >&2; exit 1; }
rustup target list --installed | grep -Fxq "$rust_target" || {
  echo "请先运行 rustup target add $rust_target。" >&2
  exit 1
}

target_key=${rust_target//-/_}
export "CC_$target_key=$compiler"
export "AR_$target_key=$toolchain/llvm-ar"
export "CARGO_TARGET_$(printf '%s' "$target_key" | tr '[:lower:]' '[:upper:]')_LINKER=$compiler"
cargo build --locked --profile "$profile" --target-dir build-output/cross-rust -p velune-bindings --lib \
  --target "$rust_target" --no-default-features --features "$features" -j "${VELUNE_BUILD_JOBS:-2}"

bindings="$PWD/build-output/android-bindings"
native="$PWD/build-output/android-native/$abi"
mkdir -p "$native"
workspace=$(mktemp -d "${TMPDIR:-/tmp}/velune-android-native.XXXXXX")
trap 'rm -rf "$workspace"' EXIT
cp "build-output/cross-rust/$rust_target/$output_profile/libvelune_bindings.so" "$workspace/libvelune_bindings.so"
"$toolchain/llvm-strip" --strip-unneeded "$workspace/libvelune_bindings.so"
python3 scripts/build-support.py copy "$workspace/libvelune_bindings.so" "$native/libvelune_bindings.so"
python3 -I scripts/android-licenses.py "$features" "$workspace/rust-licenses.txt" "$rust_target"
python3 scripts/build-support.py copy "$workspace/rust-licenses.txt" build-output/android-licenses/rust-licenses.txt
python3 scripts/build-support.py copy LICENSE build-output/android-licenses/LICENSE

verifier_version=$(awk '/name = "rustls-platform-verifier-android"/ { getline; gsub(/"/, "", $3); print $3 }' Cargo.lock)
[[ "$verifier_version" == 0.2.0 ]] || {
  echo 'rustls Android 组件版本已变化，请同步构建脚本中的 AAR 与 SHA256。' >&2
  exit 1
}
verifier="$PWD/build-output/android-native/rustls-platform-verifier-$verifier_version.aar"
verifier_sha256=aa021794230fbc2f0be355999e2cf67398dd563de066a2e17001ffbd0b69101b
verified_aar() {
  [[ -f "$1" ]] && printf '%s  %s\n' "$verifier_sha256" "$1" | shasum -a 256 --check --status
}
# The remote worker shares XDG_CACHE_HOME across short-lived build trees.
if ! verified_aar "$verifier"; then
  cached="${XDG_CACHE_HOME:-$HOME/.cache}/velune/android/${verifier##*/}"
  if ! verified_aar "$cached"; then
    mkdir -p "$(dirname "$cached")"
    curl --fail --location --silent --show-error --retry 2 --retry-all-errors --connect-timeout 15 \
      "https://github.com/rustls/rustls-platform-verifier/raw/maven-archive/android-release-support/maven/org/rustls/rustls-platform-verifier/$verifier_version/rustls-platform-verifier-$verifier_version.aar" \
      --output "$workspace/verifier.aar"
    verified_aar "$workspace/verifier.aar" || { echo 'rustls Android AAR 校验失败。' >&2; exit 1; }
    python3 scripts/build-support.py copy "$workspace/verifier.aar" "$cached"
  fi
  python3 scripts/build-support.py copy "$cached" "$verifier"
  verified_aar "$verifier"
fi
python3 scripts/build-support.py bindgen \
  --library "build-output/cross-rust/$rust_target/$output_profile/libvelune_bindings.so" \
  --language kotlin --out-dir "$bindings" --native-source "$native_source" --artifact "$native/libvelune_bindings.so" \
  --artifact build-output/android-licenses/rust-licenses.txt \
  --artifact build-output/android-licenses/LICENSE --artifact "$verifier"
printf '已构建：%s\nKotlin 绑定：%s\n' "$native/libvelune_bindings.so" "$bindings"
