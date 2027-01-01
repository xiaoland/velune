#!/usr/bin/env python3
import subprocess
import sys


def requires_rust(names):
    rust_files = {'Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml', 'clippy.toml', 'deny.toml', '.config/nextest.toml',
                  '.github/workflows/pr-checks.yml', 'scripts/ci-inputs.py',
                  'scripts/build-support.py', 'scripts/build_inputs.py', 'scripts/build_source.py',
                  'scripts/run-migrations.py'}
    rust_trees = ('packages/', 'tools/', 'third-party/', '.cargo/', 'tests/acceptance/',
                  'scripts/migrations/', 'models/')
    return any(
        name.endswith('.rs') or name in rust_files or name.endswith('/Cargo.toml')
        or name.startswith(rust_trees)
        for name in names
    )


def changed_paths(base):
    return subprocess.check_output(
        ['git', 'diff', '--name-only', '--no-renames', '-z', f'{base}...HEAD'], text=True,
    ).split('\0')


def main():
    base, output = sys.argv[1:]
    with open(output, 'a') as stream:
        stream.write(f'rust={str(requires_rust(changed_paths(base))).lower()}\n')


if __name__ == '__main__':
    main()
