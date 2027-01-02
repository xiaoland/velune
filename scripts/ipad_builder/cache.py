"""Only reuse validated unsigned outputs for the same worktree, build mode and inputs."""

import json
import shutil
import tempfile
from pathlib import Path as P

from build_inputs import source_identity
from build_source import digest, snapshot_identity

here = P(__file__).resolve().parent
driver = here.parents[1]


def key(platform, profile, purpose, repo, kit):
    inputs = [here.parent / 'build-ipad.py', *here.glob('*.py'), *kit.inputs, kit.pins, kit.bindgen]
    inputs.extend(
        driver / 'scripts' / name
        for name in [
            'macos_manifest.py',
            'macos-info.plist',
            'ios_licenses.py',
            'remote_apple.py',
            'remote_build.py',
            'remote_apple_worker.py',
            'apple_cross_cc.py',
            'apple_link_inputs.py',
            'build_inputs.py',
        ]
    )
    return snapshot_identity(
        dict(
            source=source_identity(repo, platform),
            platform=platform,
            profile=profile,
            purpose=purpose,
            tools={str(p): digest(p) for p in inputs},
        )
    )


class Cache:
    def __init__(self, platform, profile, purpose, native, repo, kit):
        self.args = (platform, profile, purpose, repo, kit)
        self.directory = native.with_name(native.name + '-' + purpose + '-compiled')
        self.native = native
        self.stamp = key(*self.args)
        self.names = ['Velune', 'rust-licenses.txt'] + (
            ['rust-helper', 'libvelune_bindings.dylib', 'velune-quit']
            if platform == 'macos'
            else ['libvelune_bindings.a']
        )

    def location(self, name, work):
        return (self.native if name in ('rust-licenses.txt', 'libvelune_bindings.a') else work) / name

    def read(self, work):
        d = self.directory
        try:
            data = json.loads((d / 'receipt.json').read_text())
            if data['key'] != self.stamp:
                return
            for name in self.names:
                p = self.location(name, d)
                if p.is_symlink() or digest(p) != data['outputs'][name]:
                    return
            for name in self.names:
                p = self.location(name, d)
                if p.parent == d:
                    shutil.copy(p, work / name)
            return data['toolchain']
        except (OSError, KeyError, ValueError):
            return

    def store(self, work, toolchain):
        if key(*self.args) != self.stamp:
            raise ValueError('构建输入变化')
        d = self.directory
        d.mkdir(exist_ok=True)
        if d.is_symlink():
            raise ValueError(d)
        with tempfile.TemporaryDirectory(dir=d.parent) as temp:
            temp = P(temp)
            outputs = {}
            for name in self.names:
                p = self.location(name, work)
                outputs[name] = digest(p)
                if p.parent == work:
                    shutil.copy(p, temp / name)
            (temp / 'receipt.json').write_text(
                json.dumps(dict(key=self.stamp, outputs=outputs, toolchain=toolchain))
            )
            for p in temp.iterdir():
                p.replace(d / p.name)
