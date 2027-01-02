#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(xcrun --sdk macosx --show-sdk-path)
ios="$sdk/System/iOSSupport"
parent="${TMPDIR:-/tmp}/velune-checks/$(basename "$PWD")"
mkdir -p "$parent"
scratch=$(mktemp -d "$parent/ios-interaction-reply.XXXXXX")
trap 'if [[ -f "$scratch/check-ios-interaction-reply" ]]; then unlink "$scratch/check-ios-interaction-reply"; fi; rmdir "$scratch"' EXIT
xcrun --sdk macosx swiftc -parse-as-library -target "$(uname -m)-apple-ios18.0-macabi" -sdk "$sdk" \
    -F "$ios/System/Library/Frameworks" -I "$ios/usr/include" -L "$ios/usr/lib/swift" -L "$ios/usr/lib" \
    scripts/check-ios-interaction-reply.swift app/ios/Sources/Conversation/InteractionReplyFlight.swift \
    -o "$scratch/check-ios-interaction-reply"
"$scratch/check-ios-interaction-reply"
