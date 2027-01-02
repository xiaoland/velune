import hashlib
import json
from pathlib import Path as P


def snapshot(root, mac):
    paths = (
        [
            'Package.resolved',
            'assets/brand',
            'scripts/hapi-relay-supervisor.c',
            'scripts/render-app-icon.swift',
            'scripts/install-hapi-tunwg.sh',
        ]
        if mac
        else [
            'app/ios/Info.plist',
            'app/ios/Assets.xcassets',
            'app/ios/Velune.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved',
        ]
    )
    result = {}
    for rel in paths:
        path = root / rel
        for p in sorted(path.rglob('*')) if path.is_dir() else [path]:
            if p.name == 'Package.resolved' and not mac:
                for pin in json.loads(p.read_text())['pins']:
                    result['pin/' + pin['identity']] = pin
                continue
            if p.is_file() and p.name != '.DS_Store':
                result[str(p.relative_to(root))] = hashlib.sha256(p.read_bytes()).hexdigest()
    if mac:
        result['packages'] = [
            line.strip() for line in (root / 'Package.swift').read_text().splitlines() if '.package(' in line
        ]
        result['xurl'] = next(
            line
            for line in (root / 'scripts/install-xurl.py').read_text().splitlines()
            if line.startswith('REVISION = ')
        )
    return result


def verify(root, mac, pins):
    wanted = json.loads(pins.read_text())['mac' if mac else 'ios']
    got = snapshot(root, mac)
    if not mac and 'pin/swift-markdown' not in got:
        wanted.pop('pin/swift-markdown', None)
    changes = [k for k in wanted.keys() | got.keys() if wanted.get(k) != got.get(k)]
    if changes:
        raise ValueError('需更新预构建依赖或资源 ' + ', '.join(changes[:5]))


if __name__ == '__main__':
    print(json.dumps(dict(mac=snapshot(P.cwd(), True), ios=snapshot(P.cwd(), False)), indent=2))
