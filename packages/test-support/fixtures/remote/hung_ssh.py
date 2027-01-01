#!/usr/bin/env python3
import os, pathlib, sys, time
assert '-T' in sys.argv and 'BatchMode=yes' in sys.argv
request = sys.stdin.buffer.read()
if b'"argv":["printenv","HOME"]' in request:
    operation = 'home'
elif b'"operation":"is_directory"' in request:
    operation = 'cwd'
else:
    sys.exit(2)
with (pathlib.Path(os.environ['VELUNE_HUNG_REMOTE_TEST_ROOT']) / (operation + '-wire')).open('a') as wire:
    wire.write('started\n')
release = pathlib.Path(os.environ['VELUNE_HUNG_REMOTE_TEST_ROOT']) / 'release'
while not release.exists():
    time.sleep(0.02)
sys.exit(2)
