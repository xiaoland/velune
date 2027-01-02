#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(xcrun --sdk macosx --show-sdk-path)
ios="$sdk/System/iOSSupport"
parent="${TMPDIR:-/tmp}/velune-checks/$(basename "$PWD")"
mkdir -p "$parent"
scratch=$(mktemp -d "$parent/ios-message-bubble.XXXXXX")
trap 'if [[ -f "$scratch/check-message-bubble" ]]; then unlink "$scratch/check-message-bubble"; fi; rmdir "$scratch"' EXIT
sources=app/ios/Sources/Conversation/Transcript
xcrun --sdk macosx swiftc -parse-as-library -target "$(uname -m)-apple-ios18.0-macabi" -sdk "$sdk" \
    -F "$ios/System/Library/Frameworks" -I "$ios/usr/include" -L "$ios/usr/lib/swift" -L "$ios/usr/lib" \
    "$sources/TranscriptTextUpdate.swift" "$sources/TranscriptSelectableText.swift" \
    "$sources/MessageBubble.swift" scripts/check-ios-message-bubble.swift -o "$scratch/check-message-bubble"
"$scratch/check-message-bubble"
