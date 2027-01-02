import gzip
import json
import shutil
import signal
import struct
import subprocess
from pathlib import Path


def pack(filename, items):
    total = 0
    with gzip.open(filename, 'wb', compresslevel=2) as f:
        for p, dst in items:
            if not dst.parts or dst.is_absolute() or '..' in dst.parts or len(str(dst).encode()) >= 65536:
                raise ValueError(dst)
            size = p.stat().st_size
            if size >= 2**32:
                raise ValueError(f'单个文件须小于 4 GiB {p}')
            b = str(dst).encode()
            f.write(struct.pack('<I', len(b)) + b + struct.pack('<I', size))
            with p.open('rb') as source:
                shutil.copyfileobj(source, f, 1024 * 1024)
            total += size
        f.write(bytes(4))
    print(len(items), 'files', total, 'bytes', Path(filename).stat().st_size, 'compressed', flush=True)


class Device:
    def __init__(self, device, app, work):
        if not device or not app:
            raise ValueError('未指定 iPad 或构建器应用')
        self.device = device
        self.app = app
        self.work = work

    def cmd(self, *args):
        return ['xcrun', 'devicectl', 'device', *args, '--device', self.device]

    def transfer(self, direction, src, dst):
        subprocess.run(
            [
                *self.cmd('copy', direction),
                '--domain-type',
                'appDataContainer',
                '--domain-identifier',
                self.app,
                '--source',
                src,
                '--destination',
                dst,
                '--quiet',
                '--timeout',
                '300',
            ],
            check=True,
        )

    def send(self, file, name):
        self.transfer('to', str(file), 'Documents/' + name)

    def get(self, name, path):
        self.transfer('from', 'Documents/' + name, str(self.work / path))

    def run(self, args, payload=None):
        if not args or args[0] not in ('prepare', 'swift-frontend', 'ld64.lld'):
            raise ValueError('不支持的设备任务')
        (self.work / 'diagnostics.txt').unlink(missing_ok=True)
        (self.work / 'job.json').write_text(json.dumps(args))
        if payload:
            self.send(payload, 'payload.gz')
        self.send(self.work / 'job.json', 'job.json')
        p = subprocess.Popen(
            [
                *self.cmd('process', 'launch'),
                '--terminate-existing',
                '--console',
                '--timeout',
                '5400',
                self.app,
                '--',
                '--lab-job',
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            for line in p.stdout:
                print(line, end='', flush=True)
                if 'LAB_DONE ' in line:
                    p.send_signal(signal.SIGINT)
                    p.wait(timeout=12)
                    self.get('status.txt', 'status.txt')
                    self.get('diagnostics.txt', 'diagnostics.txt')
                    status = (self.work / 'status.txt').read_text().strip()
                    if status != line.partition('LAB_DONE ')[2].strip() or ' · 0 · ' not in status:
                        print((self.work / 'diagnostics.txt').read_text(errors='replace')[-2200:])
                        raise ValueError('iPad 任务失败 ' + status)
                    return
            self.get('diagnostics.txt', 'diagnostics.txt')
            print((self.work / 'diagnostics.txt').read_text(errors='replace')[-2200:])
            raise ValueError('iPad 任务提前退出')
        finally:
            if p.poll() is None:
                p.kill()
            p.wait()
            p.stdout.close()
