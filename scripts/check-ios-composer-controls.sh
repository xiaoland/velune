#!/bin/bash
# Usage: agent-build scripts/check-ios-composer-controls.sh [capture-directory]
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(xcrun --sdk macosx --show-sdk-path)
ios="$sdk/System/iOSSupport"
parent="${TMPDIR:-/tmp}/velune-checks/$(basename "$PWD")"
mkdir -p "$parent"
scratch=$(mktemp -d "$parent/ios-composer-controls.XXXXXX")
trap 'if [[ -f "$scratch/check-composer-controls" ]]; then unlink "$scratch/check-composer-controls"; fi; rmdir "$scratch"' EXIT
xcrun --sdk macosx swiftc -parse-as-library -target "$(uname -m)-apple-ios18.0-macabi" -sdk "$sdk" \
    -F "$ios/System/Library/Frameworks" -I "$ios/usr/include" -L "$ios/usr/lib/swift" -L "$ios/usr/lib" \
    app/ios/Sources/Conversation/Composer/ComposerControl.swift \
    app/ios/Sources/Conversation/Composer/ComposerTextView.swift \
    scripts/check-ios-composer-controls.swift -o "$scratch/check-composer-controls"
"$scratch/check-composer-controls" "$@"
