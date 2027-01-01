#!/bin/bash
# Android-specific build steps. The remote worker owns SSH, locks and cleanup.
set -euo pipefail
root=$1
build_number=$2 official=$3 sign_here=$4 ci=$5
shift 5
jobs=$CARGO_BUILD_JOBS
export ANDROID_HOME="$root/android-sdk"
if [[ ! -d "$ANDROID_HOME" ]]; then
  ANDROID_HOME="$VELUNE_REMOTE_ACCOUNT_HOME/Android/Sdk"
fi
export JAVA_HOME
if [[ -x "$root/jdk-21/bin/javac" ]]; then
  JAVA_HOME="$root/jdk-21"
else
  JAVA_HOME=$(dirname "$(dirname "$(readlink -f /usr/bin/java)")")
fi
if [[ ! -x "$JAVA_HOME/bin/javac" ]]; then
  echo "远端缺少完整 JDK（javac）。请在 $root/jdk-21 放置 JDK 21，或安装主机 Java 开发工具链。" >&2
  exit 1
fi
export ANDROID_USER_HOME="$root/android-user"
export GRADLE_USER_HOME="$root/gradle"
export XDG_CACHE_HOME="$root/cache" XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" XDG_RUNTIME_DIR="$root/runtime"
export JAVA_TOOL_OPTIONS="-Duser.home=$HOME -Djava.io.tmpdir=$TMPDIR"
mkdir -p "$HOME" "$TMPDIR" "$ANDROID_USER_HOME" "$CARGO_HOME" "$GRADLE_USER_HOME" "$XDG_RUNTIME_DIR"
# Keep Gradle and Kotlin compilation inside this job's memory scope.
export VELUNE_BUILD_MANAGED=android VELUNE_BUILD_GATE=1
export VELUNE_BUILD_NUMBER="$build_number" VELUNE_BUILD_JOBS="$jobs" CARGO_BUILD_JOBS="$jobs"
export VELUNE_REQUIRE_ANDROID_RELEASE_SIGNING="$official" VELUNE_ANDROID_SIGN_ON_MAC="$sign_here"
export CI="$ci"
unset ANDROID_SDK_ROOT ANDROID_NDK_HOME ANDROID_NDK_ROOT ANDROID_NDK_VERSION
unset ANDROID_RELEASE_KEYSTORE_PATH ANDROID_RELEASE_STORE_PASSWORD ANDROID_RELEASE_KEY_ALIAS ANDROID_RELEASE_KEY_PASSWORD
python3 -B scripts/build-support.py source-provenance
if [[ "$1" == --gradle ]]; then
  shift
  profile=$1
  shift
  bash scripts/build-android-native.sh --profile "$profile"
  if [[ "$profile" == dev && -z "$CI" ]]; then
    python3 -B scripts/android_lint_metadata.py seed
  fi
  env 'ORG_GRADLE_PROJECT_android.builder.sdkDownload=false' app/android/gradlew -p app/android \
    --console=plain --max-workers="$jobs" --no-daemon -Pkotlin.compiler.execution.strategy=in-process "$@"
  if [[ "$profile" == dev && -z "$CI" ]]; then
    python3 -B scripts/android_lint_metadata.py store
  fi
else
  env 'ORG_GRADLE_PROJECT_android.builder.sdkDownload=false' bash "$@"
fi
