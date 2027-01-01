#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
node -e 'const [major,minor]=process.versions.node.split(".").map(Number); if (major < 22 || (major === 22 && minor < 18)) { console.error("huihua requires Node 22.18+"); process.exit(1); }'
runtime="$PWD/build-output/runtime-support"
mkdir -p "$runtime"
cp packages/agent-runtime/runtime-support/package{,-lock}.json "$runtime/"
npm ci --prefix "$runtime" --ignore-scripts --omit=dev --no-audit --no-fund
sdk="$runtime/node_modules/@neta-art/cohub"
find "$sdk" -type f \
  \( -name '*.map' -o -name '*.d.ts' -o -name '*.d.mts' -o -name '*.d.cts' -o -name '*.md' \) \
  ! -iname 'license*' ! -iname 'notice*' -delete
cp packages/agent-runtime/resources/cohub_sdk.mjs "$runtime/"
if [[ -n "${VELUNE_COHUB_NODE24:-}" ]]; then
  "$VELUNE_COHUB_NODE24" packages/agent-runtime/runtime-support/cohub-contract.mjs "$runtime" packages/agent-runtime/runtime-support
fi
cp -R packages/agent-runtime/runtime-support/licenses "$runtime/"
cp packages/agent-runtime/runtime-support/THIRD_PARTY_NOTICES.md "$runtime/"
printf 'Installed isolated history reader dependencies in %s\n' "$runtime"
