#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(xcrun --sdk macosx --show-sdk-path)
ios="$sdk/System/iOSSupport"
parent="${TMPDIR:-/tmp}/velune-checks/$(basename "$PWD")"
mkdir -p "$parent"
scratch=$(mktemp -d "$parent/ios-transcript-text.XXXXXX")
trap 'if [[ -f "$scratch/check-text" ]]; then unlink "$scratch/check-text"; fi; rmdir "$scratch"' EXIT
sources=app/ios/Sources/Conversation/Transcript
xcrun --sdk macosx swiftc -target "$(uname -m)-apple-ios18.0-macabi" -sdk "$sdk" \
    -F "$ios/System/Library/Frameworks" -I "$ios/usr/include" -L "$ios/usr/lib/swift" -L "$ios/usr/lib" \
    "$sources/TranscriptTextUpdate.swift" "$sources/TranscriptSelectableText.swift" \
    "$sources/TranscriptMarkdownModel.swift" "$sources/TranscriptMarkdownRendering.swift" \
    "$sources/MarkdownText.swift" "$sources/TranscriptMarkdownTableView.swift" \
    scripts/check-ios-transcript-text.swift -o "$scratch/check-text"
"$scratch/check-text"
