"""Stage, sign and publish Velune from validated iPad compiler outputs."""

import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path as P

from build_source import digest
from ios_licenses import swift_licenses
from macos_identity import app_bundle_path, validate_bundle
from macos_identity import stamp as identify
from macos_manifest import manifest
from macos_signing import signing_identity

IOS_BUNDLE_ID = 'app.velune.ios'


def ios_signing(kit, repo, device, extra):
    profile, entitlements, identity = kit.ios_credentials(repo, device, IOS_BUNDLE_ID)
    team = entitlements['com.apple.developer.team-identifier']
    if entitlements['application-identifier'] != team + '.' + IOS_BUNDLE_ID:
        raise ValueError('描述文件与目标应用不匹配')
    allowed = {
        '-quiet',
        '-allowProvisioningUpdates',
        'ARCHS=arm64',
        'CODE_SIGN_STYLE=Automatic',
        'PRODUCT_BUNDLE_IDENTIFIER=' + IOS_BUNDLE_ID,
        'DEVELOPMENT_TEAM=' + team,
    }
    for arg in extra:
        if arg not in allowed:
            raise ValueError('此构建器不支持该 Xcode 参数 ' + arg)
    return (
        profile,
        {
            k: entitlements[k]
            for k in ('application-identifier', 'com.apple.developer.team-identifier', 'get-task-allow')
        },
        identity,
    )


def script(repo, *args):
    subprocess.run([sys.executable, '-B', 'scripts/build-support.py', *args], cwd=repo, check=True)


def sign(path, identity, *extra):
    subprocess.run(['codesign', '--force', '--sign', identity, '--timestamp=none', *extra, path], check=True)


def stamp(repo, path):
    display, core, number = (
        subprocess.check_output(
            [sys.executable, '-B', 'scripts/version.py', '--format', 'build-info'], cwd=repo, text=True
        )
        .strip()
        .split('\t')
    )
    info = plistlib.loads(path.read_bytes())
    info.update(CFBundleShortVersionString=core, CFBundleVersion=number, VeluneDisplayVersion=display)
    return info


def mac(c, app):
    repo, assets = c.repo, c.kit.assets
    info = identify(stamp(repo, P(__file__).resolve().parents[1] / 'macos-info.plist'), repo, c.purpose)
    info['CFBundleGetInfoString'] = info['VeluneDisplayVersion']
    contents = app / 'Contents'
    res = contents / 'Resources'
    res.mkdir(parents=True)
    (contents / 'Info.plist').write_bytes(plistlib.dumps(info))
    runtime = repo / 'build-output/runtime-support'
    if not runtime.exists():
        shutil.copytree(assets / 'runtime', runtime, symlinks=True)
    for name in ['package.json', 'package-lock.json']:
        if digest(runtime / name) != digest(repo / 'packages/agent-runtime/runtime-support' / name):
            raise ValueError('运行时依赖锁文件变化，需要更新缓存')
    tunwg = P(subprocess.check_output(['bash', 'scripts/install-hapi-tunwg.sh'], cwd=repo, text=True).strip())
    script(repo, 'stage-macos-resources', res, tunwg, c.native / 'rust-licenses.txt', assets / 'Velune.icns')
    script(repo, 'stage-cloudflare-template', res / 'cloudflare-sandbox')
    for p in (repo / 'app/i18n').glob('*.json'):
        shutil.copyfile(p, res / p.name)
    binaries = {
        'Helpers/velune': c.work / 'rust-helper',
        'Helpers/velune-quit': c.work / 'velune-quit',
        'Frameworks/libvelune_bindings.dylib': c.work / 'libvelune_bindings.dylib',
        'Resources/HapiRelay/supervisor': assets / 'supervisor',
        'MacOS/' + info['CFBundleExecutable']: c.work / 'Velune',
    }
    for name, p in binaries.items():
        q = contents / name
        q.parent.mkdir(exist_ok=True, parents=True)
        shutil.copy(p, q)
    m = manifest(
        repo,
        info,
        c.profile,
        c.purpose,
        tunwg,
        swift=c.kit.swift_version,
        swiftpm=c.kit.swiftpm_version,
        native={key: value for key, value in c.toolchain.items() if key != 'host'},
        build_command='Linux Cargo, iPad Swift + ld64.lld, macOS codesign',
    )
    (res / 'build-manifest.json').write_text(json.dumps(m, indent=2))
    identity = os.environ.get('VELUNE_MACOS_SIGNING_SELECTOR') or signing_identity(os.environ)
    for name in [*binaries, 'Resources/xurl/bin/xurl', 'Resources/HapiRelay/tunwg']:
        p = contents / name
        p.chmod(0o755)
        if not name.startswith('MacOS/'):
            sign(p, identity)
    sign(app, identity)
    validate_bundle(app, c.purpose)


def ios(c, app, signing):
    repo, assets = c.repo, c.kit.assets
    profile, entitlements, identity = signing
    shutil.copytree(assets / 'ios', app)
    info = stamp(repo, app / 'Info.plist')
    if info['CFBundleIdentifier'] != IOS_BUNDLE_ID:
        raise ValueError('iOS 包标识异常')
    (app / 'Info.plist').write_bytes(plistlib.dumps(info, fmt=plistlib.FMT_BINARY))
    for p in [*(repo / 'app/i18n').glob('*.json'), c.native / 'rust-licenses.txt']:
        shutil.copyfile(p, app / p.name)
    for p in (repo / 'app/ios').glob('*.lproj/InfoPlist.strings'):
        shutil.copyfile(p, app / p.parent.name / p.name)
    shutil.copyfile(repo / 'LICENSE', app / 'project-license.txt')
    (app / 'swift-licenses.txt').write_bytes(swift_licenses(repo))
    shutil.copy(c.work / 'Velune', app / 'Velune')
    shutil.copyfile(profile, app / 'embedded.mobileprovision')
    ent = c.work / 'entitlements.plist'
    ent.write_bytes(plistlib.dumps(entitlements))
    for p in (app / 'Frameworks').glob('*.dylib'):
        sign(p, identity)
    sign(app, identity, '--generate-entitlement-der', '--entitlements', ent)


def publish(c, signing):
    repo = c.repo
    if c.mac:
        target = app_bundle_path(repo, c.profile, c.purpose)
    else:
        conf = 'Debug' if c.profile == 'dev' else 'Release'
        receipt = P(os.environ['VELUNE_IOS_XCODE_PRODUCT'])
        derived = P(os.environ.get('VELUNE_IOS_DERIVED_DATA', 'build-output/ios'))
        target = (repo / derived / 'Build/Products' / (conf + '-iphoneos') / 'Velune.app').absolute()
        if not target.resolve().is_relative_to(repo / 'build-output'):
            raise ValueError('iOS 输出必须位于当前工作树 build-output')
    target.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=target.parent, prefix='.apple-') as tmp:
        app = P(tmp) / target.name
        if c.mac:
            mac(c, app)
        else:
            ios(c, app, signing)
        subprocess.run(['codesign', '--verify', '--deep', '--strict', app], check=True)
        backup = P(tmp) / 'old'
        if target.is_symlink():
            raise ValueError(target)
        if target.exists():
            target.rename(backup)
        try:
            app.rename(target)
        except BaseException:
            if backup.exists():
                backup.rename(target)
            raise
    if c.mac:
        paths = [
            target
            / 'Contents/MacOS'
            / plistlib.loads((target / 'Contents/Info.plist').read_bytes())['CFBundleExecutable'],
            target / 'Contents/Frameworks/libvelune_bindings.dylib',
        ]
        (target.parent / 'binary-sha256.txt').write_bytes(
            subprocess.check_output(
                [sys.executable, '-B', 'scripts/build-support.py', 'sha256', *paths], cwd=repo
            )
        )
    else:
        directory = (
            repo
            / 'build-output/cross-rust/aarch64-apple-ios'
            / ('debug' if c.profile == 'dev' else 'release')
        )
        directory.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(c.native / 'libvelune_bindings.a', directory / 'libvelune_bindings.a')
        receipt.write_bytes(b'iphoneos\0' + os.fsencode(target / 'Velune') + b'\0')
    print('已验签', target, flush=True)
