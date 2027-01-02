"""CompilerLab transport is serialized by the caller. Device paths are private to the builder."""

import json
import re
import shutil
import subprocess
from pathlib import Path as P

from .device import pack


def rust_inputs(native, root, linker):
    jobs = {}
    inputs = set()
    for kind, rel in [('bindings', 'libvelune_bindings.dylib'), ('helper', 'rust-helper')]:
        data = json.loads((native / (kind + '.json')).read_text())
        inputs.update(data['files'])
        a = linker.copy()
        args = iter(data['arguments'])
        for arg in args:
            if arg in ['-arch', '-target', '-isysroot', '--sysroot']:
                next(args)
                continue
            if arg in [
                '-nodefaultlibs',
                '-nostartfiles',
                '-nostdlib',
                '-dynamiclib',
                '-dylib',
                '-m64',
            ] or arg.startswith(('-mmacosx', '-fuse-ld', '--sysroot=')):
                continue
            arg = (
                arg.replace('@VELUNE_INPUT@/', root + 'native/')
                .replace('@VELUNE_OUTPUT@', root + rel)
                .replace('@VELUNE_SDK@', a[a.index('-syslibroot') + 1])
            )
            a += arg[4:].split(',') if arg.startswith('-Wl,') else [arg]
        if kind == 'bindings':
            a += ['-dylib']
            if '-install_name' not in a:
                a += ['-install_name', '@rpath/libvelune_bindings.dylib']
        jobs[rel] = a
    for p in inputs:
        if (
            not (native / p).resolve().is_relative_to(native.resolve())
            or '..' in P(p).parts
            or P(p).is_absolute()
        ):
            raise ValueError(p)
    return [(native / p, 'native/' + p) for p in sorted(inputs)], jobs


class Compiler:
    def __init__(self, platform, profile, purpose, work, native, repo, kit, device):
        self.repo = repo
        self.kit = kit
        self.device = device
        self.mac = platform == 'macos'
        self.name = 'mac' if self.mac else 'ios'
        self.profile = profile
        self.purpose = purpose
        self.work = work
        self.native = native
        self.gen = work / 'generated'
        self.plan = kit.plan(self.name, profile, repo)
        self.dst = P('Managed') / self.name
        self.root = '$ROOT/' + str(self.dst) + '/'
        self.items = {}
        self.jobs = {}

    def send(self, items):
        for p, name in items:
            if not p.is_file() or P(name).is_absolute() or '..' in P(name).parts:
                raise ValueError(name)
        pack(self.work / 'inputs.gz', [(p, self.dst / name) for p, name in items])
        self.device.run(['prepare'], self.work / 'inputs.gz')

    def job(self, key, a):
        print(
            'iPad ·',
            key,
            '·',
            a.count('-primary-file') or len([x for x in a if x.endswith('.swift')]),
            flush=True,
        )
        try:
            self.device.run(a)
        finally:
            if (self.work / 'diagnostics.txt').exists():
                shutil.copy(self.work / 'diagnostics.txt', self.work / (key + '.log'))

    def fetch(self, name):
        dest = self.work / name
        self.device.get(str(self.dst / name), dest)
        dest.chmod(0o755)
        build = subprocess.check_output(['xcrun', 'vtool', '-show-build', dest], text=True)
        if ('platform MACOS' if self.mac else 'platform IOS') not in build:
            raise ValueError(build)
        return dest

    def rust(self):
        if self.mac:
            items, jobs = rust_inputs(self.native, self.root, self.plan["linker"])
            self.send(items)
            for name, args in jobs.items():
                self.job(name, args)
                self.fetch(name)
            return self.work / 'libvelune_bindings.dylib'
        lib = self.native / 'libvelune_bindings.a'
        self.send([(lib, lib.name)])
        return lib

    def bindgen(self, lib):
        self.gen.mkdir()
        subprocess.run(
            [
                self.kit.bindgen,
                'generate',
                '--language',
                'swift',
                '--library',
                lib,
                '--out-dir',
                self.gen,
                '--no-format',
            ],
            cwd=self.repo,
            check=True,
        )
        headers = sorted(self.gen.glob('*.h'))
        if not headers or len(headers) != len(list(self.gen.glob('*.swift'))):
            raise ValueError('绑定不完整')
        module = self.gen / 'module.modulemap'
        module.write_text(
            'module VeluneBindingsFFI {\n'
            + ''.join(f'    header "{p.name}"\n' for p in headers)
            + '    export *\n}\n'
        )
        for p in [*headers, module]:
            self.items['ffi/' + p.name] = p

    def source(self, p, name):
        if p.is_symlink() or not p.resolve().is_relative_to(self.repo) or '..' in P(name).parts:
            raise ValueError(p)
        text = self.kit.expanded(p)
        if text is not None:
            p = self.work / 'expanded' / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)
        if name in self.items and self.items[name] != p:
            raise ValueError(name)
        self.items[name] = p
        return self.root + name

    def sources(self, key):
        def files(folder, label, exclude=()):
            return [
                self.source(p, label + '/' + str(p.relative_to(folder)))
                for p in sorted(folder.rglob('*.swift'))
                if p.relative_to(folder).parts[0] not in exclude
            ]

        mac = self.repo / 'app/mac'
        if key == 'VeluneMac':
            return files(
                mac,
                'src',
                {
                    'Assets',
                    'Licenses',
                    'TranscriptModel',
                    'TranscriptRendering',
                    'WorkspaceModel',
                    'WorkspaceModelChecks',
                },
            )
        if key == 'VeluneBindings':
            return files(self.gen, 'bindings')
        if self.mac:
            sub = key[len('Velune') :]
            return files(mac / sub, sub)
        ios = self.repo / 'app/ios'
        pbx = (ios / 'Velune.xcodeproj/project.pbxproj').read_text()
        result = files(ios / 'Sources', 'src')
        for path in re.findall(r'sourcecode.swift;[^\n]*?path = "([^"]+)"', pbx):
            if 'ios-generated' not in path:
                result.append(self.source((ios / path).resolve(), 'shared/' + P(path).name))
        return result + files(self.gen, 'bindings') + self.plan.get('generated', [])

    def compile(self):
        root = self.root

        def resolve(args):
            return [arg.replace('$WORK/', root) for arg in args]

        link = resolve(self.plan['link'])
        for key, cmd in self.plan['modules'].items():
            if not key.isidentifier():
                raise ValueError(key)
            src = self.sources(key)
            if not src:
                raise ValueError('模块没有源码 ' + key)
            a = resolve(cmd)
            a[a.index('-o') : a.index('-o')] = src
            if self.profile == 'dev':
                a += ['-D', 'DEBUG', '-enable-testing']
            if self.mac:
                a += ['-package-name', 'velune', '-D', 'SWIFT_PACKAGE']
                if self.purpose == 'development' and key == 'VeluneMac':
                    a += ['-D', 'VELUNE_DEV_CHECKS']
            a += self.plan.get('extra_flags', {}).get(key, [])
            i = link.index(root + 'lib/' + key + '.o')
            if key not in ('VeluneBindings', 'Velune') or self.profile == 'dev':
                self.jobs[key] = a
                continue
            if self.mac:
                j = a.index('-emit-module-path')
                module = a[j + 1]
                del a[j : j + 2]
                emit = a.copy()
                emit[emit.index('-o') + 1] = module
                emit[emit.index('-emit-object')] = '-emit-module'
                self.jobs[key] = emit
            bind = [x for x in src if '/bindings/' in x]
            rest = [x for x in src if x not in bind]
            parts = {x: root + 'lib/part-' + str(j) + '.o' for j, x in enumerate(src)}
            link[i : i + 1] = list(parts.values())
            # Keep large generated bindings separate from application primaries.
            limit = self.plan['batch_size']
            if limit < 1:
                raise ValueError('无效的 Swift 分批大小')
            groups = [bind[1:], bind[:1]] + [rest[j : j + limit] for j in range(0, len(rest), limit)]
            for n, subset in enumerate(groups):
                if not subset:
                    continue
                batch = []
                for v in a:
                    if v in subset:
                        batch.append('-primary-file')
                    batch.append(v)
                j = batch.index('-o')
                batch[j : j + 2] = [arg for v in subset for arg in ('-o', parts[v])]
                self.jobs['batch-' + str(n)] = batch
        if self.mac:
            self.items['quit-macos.swift'] = self.repo / 'scripts/quit-macos.swift'
            self.jobs['quit'] = self.plan['quit_frontend'] + [
                '-parse-as-library',
                '-emit-object',
                '-module-name',
                'QuitMac',
                root + 'src/LocalQuit.swift',
                root + 'quit-macos.swift',
                '-o',
                root + 'lib/quit.o',
            ]
            self.jobs['quit-link'] = self.plan['linker'] + [root + 'lib/quit.o', '-o', root + 'velune-quit']
        self.items['lib/.directory'] = self.work / 'empty'
        (self.work / 'empty').touch()
        self.send([(p, n) for n, p in self.items.items()])
        for name, cmd in self.jobs.items():
            self.job(name, cmd)
        self.job('link', link)
        self.fetch('Velune')
        if self.mac:
            self.fetch('velune-quit')
