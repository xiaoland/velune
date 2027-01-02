#!/usr/bin/env python3
"""Keep machine-specific paths and network addresses out of shared source."""

import ipaddress
import re
import subprocess
import sys
from pathlib import Path

from build_source import local_only_path

ROOT = Path(__file__).resolve().parents[1]
HOME = re.compile(r'(?<![\w/])/(?:Users|home)/([\w.-]+)|(?i:[a-z]:\\+Users\\+)([\w.-]+)')
VOLUME = re.compile(r'(?<![\w/])/Volumes/[^\s\'"`/]+')
LOCAL_URL = re.compile(r"(?i)(?:https?://|ssh://|@)(?:[a-z0-9][a-z0-9-]*\.)+(?:local|lan)(?![\w.-])")
LOCAL_HOST = re.compile(r"(?<![\w.-])(?:[a-zA-Z0-9][a-zA-Z0-9-]*\.)+localhost(?![\w.-])")
ADDRESS = re.compile(r'(?<![\w.])(?:\d{1,3}\.){3}\d{1,3}(?![\w.])')
PRIVATE_NETWORKS = tuple(map(ipaddress.ip_network, ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16', '100.64.0.0/10')))
# These account names are deliberate synthetic inputs, limited to test/preview files.
FIXTURE_ACCOUNTS = {'a', 'agent', 'alice', 'demo', 'example', 'existing', 'guest', 'managed', 'me',
                    'private', 'sandbox', 'solo', 'someone', 'synthetic', 'team', 'user'}
EMBEDDED_TESTS = {
    'packages/application/src/local/runtime_execution.rs',
    'packages/application/src/trajectory.rs',
    'packages/conversation/src/failure_text.rs',
    'packages/remote/src/port_forward/target.rs',
}


def fixture(path):
    name = Path(path).name.lower()
    parts = set(Path(path).parts)
    return (path in EMBEDDED_TESTS or bool(parts & {'tests', 'test', 'Checks', 'preview', 'mesh_acceptance'})
            or name.startswith(('check-', 'test_')) or name.endswith(('_tests.rs', 'tests.rs', 'preview.swift')))


def violations(path, line):
    for match in HOME.finditer(line):
        account = match[1] or match[2]
        if fixture(path) and account in FIXTURE_ACCOUNTS:
            continue
        if path == 'services/cloudflare-sandbox/Dockerfile' and match[0] == '/home/node':
            continue  # The image declares this account.
        yield '绝对用户目录'
    for match in VOLUME.finditer(line):
        if path == 'packages/application/src/trajectory.rs' and match[0] in ('/Volumes/disk', '/Volumes/Work', '/Volumes/a'):
            continue  # Synthetic path-redaction inputs.
        yield '外置卷绝对路径'
    if LOCAL_HOST.search(line) or LOCAL_URL.search(line):
        yield "本地网络主机名"
    for match in ADDRESS.finditer(line):
        try:
            address = ipaddress.ip_address(match[0])
        except ValueError:
            continue  # Version numbers may look like IPv4 addresses.
        if any(address in network for network in PRIVATE_NETWORKS):
            if path == 'packages/remote/src/port_forward/target.rs' and match[0] in ('192.168.1.1', '10.0.2.2'):
                continue  # The test rejects private targets.
            yield '内网 IPv4 地址'


def main():
    names = subprocess.check_output(['git', 'ls-files', '-co', '--exclude-standard', '-z'], cwd=ROOT)
    errors = []
    for name in sorted(set(names.decode().split('\0'))):
        if local_only_path(name):
            errors.append(f'{name}: 本地配置或任务资料不能提交')
            continue
        if not name or name.startswith('third-party/') or name in {'scripts/check-personal-config.py', 'app/mac/Assets/Artifacts/mermaid.min.js'}:
            continue
        path = ROOT / name
        if path.is_symlink() or not path.is_file():
            continue
        content = path.read_bytes()
        if b'\0' in content:
            continue
        try:
            lines = content.decode('utf-8').splitlines()
        except UnicodeDecodeError:
            continue
        for number, line in enumerate(lines, 1):
            errors.extend(f'{name}:{number}: {reason}（请使用本地配置或中性示例）' for reason in violations(name, line))
    for error in errors:
        print(error, file=sys.stderr)
    return bool(errors)


if __name__ == '__main__':
    sys.exit(main())
