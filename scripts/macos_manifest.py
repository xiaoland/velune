"""Mac build provenance shared by SwiftPM and the iPad frontend."""

import json
import os
import platform
import plistlib
import re
import subprocess
import sys
from pathlib import Path

from build_source import digest, source_provenance


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def manifest(repo, info, profile, purpose, tunwg, *, swift, swiftpm, build_command, native=None):
    provenance = source_provenance(repo)
    versions = dict(
        re.findall(
            r'^name = "(velune-bindings|uniffi)"\nversion = "([^"]+)"',
            (repo / 'Cargo.lock').read_text(),
            re.MULTILINE,
        )
    )
    schema = re.search(
        r'const CURRENT_SCHEMA_VERSION: u32 = (\d+);',
        (repo / 'packages/application/src/repository.rs').read_text(),
    )
    if not schema:
        raise ValueError('未找到配置版本')
    result = dict(
        source_commit=provenance['source_commit'],
        dirty=provenance['dirty'],
        lock_sha256=digest(repo / 'Cargo.lock'),
        bindings_version=versions['velune-bindings'],
        uniffi_version=versions['uniffi'],
        ui_version=info['VeluneDisplayVersion'],
        simulation=False,
        control_transport='uniffi',
        language_contract='typed',
        config_schema_version=int(schema[1]),
        supported_modes=['conversation_projection', 'llm_gateway', 'runtime_instances', 'synthetic_preview'],
        native_verified=False,
        swift=swift,
        swiftpm=swiftpm,
        xcode=command('xcodebuild', '-version'),
        architecture=platform.machine(),
        macos=platform.mac_ver()[0],
        build_command=build_command,
        profile=profile,
        purpose=purpose,
        execution_context=info['VeluneExecutionContext'],
        xurl_revision=(repo / 'build-output/runtime-support/xurl/REVISION').read_text().strip(),
        hapi_tunwg_revision=tunwg.parent.name,
        hapi_tunwg_sha256=digest(tunwg),
    )
    if native is None:
        result.update(rust=command('rustc', '--version'), go=command('go', 'version'))
    else:
        versions = native['rust_go'].splitlines()
        result.update(
            native_toolchain=native,
            rust=versions[0],
            go=versions[-1],
        )
    for ext in ('mod', 'sum'):
        result[f'relaykit_go_{ext}_sha256'] = digest(repo / f'packages/ai-provider/relaykit-bridge/go.{ext}')
    return result


if __name__ == '__main__':
    profile, purpose, plist, tunwg, swiftpm = sys.argv[1:]
    native = None
    if os.environ.get('VELUNE_APPLE_REMOTE_BUILD') == '1' and os.environ.get('VELUNE_APPLE_REMOTE_IDENTITY'):
        native = json.loads(os.environ['VELUNE_APPLE_REMOTE_IDENTITY'])
    data = manifest(
        Path.cwd(),
        plistlib.loads(Path(plist).read_bytes()),
        profile,
        purpose,
        Path(tunwg),
        swift=command('xcrun', 'swiftc', '--version'),
        swiftpm=swiftpm,
        native=native,
        build_command=f'bash scripts/build-macos.sh --profile {profile} --purpose {purpose}',
    )
    print(json.dumps(data, ensure_ascii=False, indent=2))
