"""Host-only regression checks for iPad build inputs, plans and unsigned outputs."""

import gzip
import json
import runpy
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from ipad_builder.cache import Cache
from ipad_builder.compiler import Compiler, rust_inputs
from ipad_builder.device import pack

commands = runpy.run_path(str(Path(__file__).with_name("ipad-swift.py")))["commands"]


class BuilderTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()

    def test_ios_authorization_must_match_the_project_and_requested_team(self):
        from ipad_builder.package import IOS_BUNDLE_ID, ios_signing

        grants = {
            'application-identifier': 'TEAM.' + IOS_BUNDLE_ID,
            'com.apple.developer.team-identifier': 'TEAM',
            'get-task-allow': True,
            'irrelevant': True,
        }
        kit = SimpleNamespace(ios_credentials=lambda *_: (self.root / 'profile', grants, 'signer'))
        _, allowed, _ = ios_signing(kit, self.root, None, ['DEVELOPMENT_TEAM=TEAM'])
        self.assertNotIn('irrelevant', allowed)
        with self.assertRaises(ValueError):
            ios_signing(kit, self.root, None, ['DEVELOPMENT_TEAM=OTHER'])
        grants['application-identifier'] = 'TEAM.wrong'
        with self.assertRaises(ValueError):
            ios_signing(kit, self.root, None, [])

    def test_failed_verification_preserves_previous_app_and_receipt(self):
        import os

        from ipad_builder import package

        target = self.root / 'build-output/ios/Build/Products/Debug-iphoneos/Velune.app'
        target.mkdir(parents=True)
        (target / 'Velune').write_bytes(b'old')
        receipt = self.root / 'product'
        receipt.write_bytes(b'original')
        build = SimpleNamespace(repo=self.root, mac=False, profile='dev')
        with (
            patch.dict(
                os.environ,
                {'VELUNE_IOS_XCODE_PRODUCT': str(receipt), 'VELUNE_IOS_DERIVED_DATA': 'build-output/ios'},
            ),
            patch.object(package, 'ios', side_effect=lambda c, app, signing: app.mkdir()),
            patch.object(package.subprocess, 'run', side_effect=OSError('invalid signature')),
            self.assertRaisesRegex(OSError, 'invalid signature'),
        ):
            package.publish(build, None)
        self.assertEqual((target / 'Velune').read_bytes(), b'old')
        self.assertEqual(receipt.read_bytes(), b'original')

    def test_wire_format_and_unsafe_paths(self):
        src = self.root / 'input'
        src.write_bytes(b'abc')
        path = self.root / 'inputs.gz'
        pack(path, [(src, Path('dir/f'))])
        self.assertEqual(gzip.decompress(path.read_bytes()), b'\x05\0\0\0dir/f\x03\0\0\0abc\0\0\0\0')
        for key in ('../escape', '/absolute', 'a/../../escape'):
            with self.assertRaises(ValueError):
                pack(path, [(src, Path(key))])

    def test_standalone_keeps_sdk_and_separate_source_arguments(self):
        target = dict(frontend=['swift-frontend', '-sdk', '$ROOT/custom.sdk'], linker=['ld64.lld'])
        jobs, name = commands(target, 'Demo', ['one file.swift', 'two.swift'], 'dylib')
        self.assertIn('$ROOT/custom.sdk', jobs[0])
        self.assertIn('$ROOT/Standalone/one file.swift', jobs[0])
        self.assertIn(jobs[0][-1], jobs[1])
        self.assertTrue(jobs[1][-1].endswith('/' + name))
        self.assertIn('-dylib', jobs[1])
        self.assertEqual(len(commands(target, 'Demo', ['one.swift'], 'object')[0]), 1)
        with self.assertRaises(ValueError):
            commands(target, 'Demo', ['one.swift', 'one.swift'], 'object')

    def test_rust_replay_uses_selected_sdk_and_rejects_escape(self):
        data = dict(
            files=['one.o'],
            arguments=[
                '-arch',
                'arm64',
                '-Wl,-L,@VELUNE_SDK@',
                '@VELUNE_INPUT@/one.o',
                '-o',
                '@VELUNE_OUTPUT@',
            ],
        )
        linker = ['ld64.lld', '-syslibroot', '$ROOT/custom.sdk']
        for name in ('bindings', 'helper'):
            (self.root / (name + '.json')).write_text(json.dumps(data))
        _, jobs = rust_inputs(self.root, '$ROOT/test/', linker)
        self.assertEqual(
            jobs['rust-helper'],
            [*linker, '-L', '$ROOT/custom.sdk', '$ROOT/test/native/one.o', '-o', '$ROOT/test/rust-helper'],
        )
        data['files'] = ['../outside']
        (self.root / 'helper.json').write_text(json.dumps(data))
        with self.assertRaises(ValueError):
            rust_inputs(self.root, '$ROOT/test/', linker)

    def test_release_link_consumes_each_primary_once(self):
        plan = dict(
            modules={'Velune': ['swift-frontend', '-emit-object', '-o', '$WORK/lib/Velune.o']},
            link=['ld64.lld', '$WORK/lib/Velune.o', '-o', '$WORK/Velune'],
            batch_size=2,
        )
        kit = SimpleNamespace(plan=lambda *args: plan)
        c = Compiler('ios', 'release', 'iphoneos', self.root, None, self.root, kit, None)
        files = ['bindings/a.swift', 'bindings/b.swift', 'src/one.swift', 'src/two.swift', 'src/three.swift']
        c.sources = lambda key: files
        jobs = {}
        c.job = lambda key, args: jobs.update({key: args})
        c.send = lambda items: None
        c.fetch = lambda name: None
        c.compile()
        link = jobs.pop('link')
        primary = []
        outputs = []
        for args in jobs.values():
            primary.extend(args[i + 1] for i, x in enumerate(args) if x == '-primary-file')
            outputs.extend(args[i + 1] for i, x in enumerate(args) if x == '-o')
        self.assertCountEqual(primary, files)
        self.assertCountEqual(link[1:-2], outputs)
        self.assertEqual(len(set(outputs)), len(files))

    @patch('ipad_builder.cache.source_identity', return_value='same')
    def test_cache_rejects_changed_kit_and_modified_output(self, _):
        config = self.root / 'target.json'
        config.write_text('v1')
        args = (
            'ios',
            'dev',
            'iphoneos',
            self.root / 'native',
            self.root,
            SimpleNamespace(inputs=[], pins=config, bindgen=config),
        )
        cache = Cache(*args)
        cache.native.mkdir()
        for name in cache.names:
            cache.location(name, self.root).write_text(name)
        cache.store(self.root, {'host': 'test'})
        self.assertEqual(cache.read(self.root), {'host': 'test'})
        config.write_text('v2')
        self.assertIsNone(Cache(*args).read(self.root))
        config.write_text('v1')
        (cache.directory / 'Velune').write_text('modified')
        self.assertIsNone(cache.read(self.root))


if __name__ == "__main__":
    unittest.main()
