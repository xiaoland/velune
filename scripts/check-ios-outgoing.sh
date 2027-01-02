#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(xcrun --sdk macosx --show-sdk-path)
ios="$sdk/System/iOSSupport"
parent="${TMPDIR:-/tmp}/velune-checks/$(basename "$PWD")"
mkdir -p "$parent"
scratch=$(mktemp -d "$parent/ios-outgoing.XXXXXX")
trap 'if [[ -f "$scratch/check-ios-outgoing" ]]; then unlink "$scratch/check-ios-outgoing"; fi; rmdir "$scratch"' EXIT
xcrun --sdk macosx swiftc -parse-as-library -target "$(uname -m)-apple-ios18.0-macabi" -sdk "$sdk" \
    -F "$ios/System/Library/Frameworks" -I "$ios/usr/include" -L "$ios/usr/lib/swift" -L "$ios/usr/lib" \
    scripts/check-ios-outgoing.swift app/ios/Sources/Conversation/Composer/OutgoingMessage.swift \
    -o "$scratch/check-ios-outgoing"
"$scratch/check-ios-outgoing"
