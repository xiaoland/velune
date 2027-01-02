#!/usr/bin/env python3
import contextlib
import fcntl
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path as P

import remote_apple
from build_inputs import source_identity
from ipad_builder.cache import Cache
from ipad_builder.compiler import Compiler
from ipad_builder.device import Device
from ipad_builder.package import ios_signing, publish
from ipad_builder.resources import verify
from remote_build import reachable_host

repo = P.cwd().resolve()


def load_kit():
    path = P(os.environ.get('VELUNE_IPAD_KIT', ''))
    if not path.is_absolute() or not (path / 'kit.py').is_file():
        raise ValueError('请将 VELUNE_IPAD_KIT 设为包含 kit.py 的可信绝对目录')
    sys.path.insert(0, str(path))
    import kit

    if not hasattr(kit, 'pins') or not hasattr(kit, 'assets'):
        raise ValueError('请按 scripts/ipad_builder/README.md 更新本机 kit.py 的资源和签名配置')
    return kit


def log_stage(name, start, status):
    if platform == 'macos':
        log = repo / 'build-output/build-state/results' / f'macos-{profile}-{purpose}.stages.jsonl'
        log.parent.mkdir(exist_ok=True, parents=True)
        with log.open('a') as f:
            print(json.dumps(dict(name=name, start=start, end=time.monotonic(), status=status)), file=f)


@contextlib.contextmanager
def stage(name):
    print('Velune ·', platform, profile, purpose, '·', name, flush=True)
    t = time.monotonic()
    try:
        yield
    except BaseException:
        log_stage(name, t, 'failed')
        raise
    else:
        log_stage(name, t, 'ok')


def build():
    if platform not in ('macos', 'ios') or os.environ.get('VELUNE_BUILD_MANAGED') != platform:
        raise ValueError('请从项目构建入口运行')
    ios = platform == 'ios'
    if profile not in ('dev', 'release') or purpose not in (
        ('iphoneos',) if ios else ('development', 'daily')
    ):
        raise ValueError('不支持的构建目标')
    kit = load_kit()
    verify(repo, not ios, kit.pins)
    if not ios:
        from build_stages import paths

        receipts = paths(repo / 'build-output/build-state', profile, purpose)
        for key in ('log', 'rust', 'plan', 'publish'):
            receipts[key].unlink(missing_ok=True)

        def native_status(hit):
            receipts['rust'].parent.mkdir(exist_ok=True, parents=True)
            receipts['rust'].write_text(
                json.dumps(
                    dict(
                        status='hit' if hit else 'external',
                        key=cache.stamp,
                        cargo_started=not hit,
                        reason='复用已核验的 iPad 产物' if hit else 'Linux Cargo',
                    )
                )
            )

    if not ios and purpose == 'daily' and profile != 'release':
        raise ValueError('日常版需要 release')
    target = 'aarch64-apple-ios' if ios else 'aarch64-apple-darwin'
    out = repo / 'build-output'
    before = source_identity(repo, platform)
    native = out / 'apple-native' / (platform + '-' + profile)
    out.mkdir(exist_ok=True)
    cache = Cache(platform, profile, purpose, native, repo, kit)
    with kit.lock.open('a') as lock, tempfile.TemporaryDirectory(dir=out, prefix='.compilerlab-') as tmp:
        work = P(tmp)
        try:
            device = Device(kit.device_id(repo), kit.app, work)
            signing = ios_signing(kit, repo, device, extra) if ios else None
            c = Compiler(platform, profile, purpose, work, native, repo, kit, device)
            c.toolchain = None if '--rebuild' in extra else cache.read(work)
            if c.toolchain:
                if not ios:
                    native_status(True)
                print('复用已核验的 iPad 编译结果', flush=True)
            else:
                with stage('rust'):
                    host = reachable_host(repo, remote_apple.APPLE_START_FREE_BYTES)
                    if not host:
                        raise ValueError('需要远端 Linux 构建主机')
                    c.toolchain = json.loads(remote_apple.toolchain_identity(repo, host))
                    if not ios:
                        native_status(False)
                    remote_apple.fetch(repo, host, target, native, os.environ, profile)
                print('等待 iPad 空闲', flush=True)
                fcntl.flock(lock, fcntl.LOCK_EX)
                with stage('rust'):
                    library = c.rust()
                with stage('bindgen'):
                    c.bindgen(library)
                with stage('swift'):
                    c.compile()
                fcntl.flock(lock, fcntl.LOCK_UN)
                cache.store(work, c.toolchain)
            if before != source_identity(repo, platform):
                raise ValueError('源码变化，停止发布')
            with stage('package_sign'):
                publish(c, signing)
        finally:
            log = out / 'build-state/compilerlab' / (platform + '-' + profile + '-' + purpose)
            log.mkdir(exist_ok=True, parents=True)
            for p in work.glob('*.log'):
                shutil.copyfile(p, log / p.name)
            print('诊断目录', log, flush=True)


if __name__ == '__main__':
    try:
        platform, profile, purpose, *extra = sys.argv[1:]
        build()
    except (OSError, ValueError, ImportError, KeyError, subprocess.SubprocessError) as e:
        sys.exit('iPad 构建失败 ' + str(e))
