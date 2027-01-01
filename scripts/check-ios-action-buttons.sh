#!/bin/bash
# Usage: agent-build scripts/check-ios-action-buttons.sh [capture-directory]
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(xcrun --sdk macosx --show-sdk-path)
ios="$sdk/System/iOSSupport"
scratch=$(mktemp -d "${TMPDIR:?}/velune-ios-actions.XXXXXX")
trap 'if [[ -f "$scratch/check-actions" ]]; then unlink "$scratch/check-actions"; fi; rmdir "$scratch"' EXIT
sources=app/ios/Sources
xcrun --sdk macosx swiftc -target "$(uname -m)-apple-ios18.0-macabi" -sdk "$sdk" \
    -F "$ios/System/Library/Frameworks" -I "$ios/usr/include" -L "$ios/usr/lib/swift" -L "$ios/usr/lib" \
    "$sources/Controls/WorkspacePointer.swift" "$sources/Controls/Glass.swift" \
    "$sources/Controls/WorkspaceIconHover.swift" "$sources/Conversation/Transcript/MessageActionRow.swift" \
    "$sources/Workspace/Docks/ToolHeaderView.swift" "$sources/Sidebar/SidebarDockControls.swift" \
    "$sources/Settings/WorkspaceToolbarSettings.swift" \
    scripts/check-ios-action-buttons.swift -o "$scratch/check-actions"
"$scratch/check-actions" "$@"
