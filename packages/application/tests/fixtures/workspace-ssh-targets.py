#!/usr/bin/python3
import json
from pathlib import Path, PurePosixPath
import subprocess
import sys

root = Path(__file__).parent
destination, command = sys.argv[-2:]
assert destination in ('target-a', 'target-b')
guest = root / destination


def guest_path(value):
    relative = PurePosixPath(value).relative_to('/fixture')
    assert '..' not in relative.parts
    return str(guest / relative)


stream = sys.stdin.buffer
source = stream.read((root / 'bootstrap-source').stat().st_size)
request = json.loads(stream.read(int(stream.readline())))
if request['operation'] == 'mkdir':
    request['path'] = guest_path(request['path'])
else:
    assert request['operation'] == 'run_command'
    (guest / 'command-received').touch()
    request['cwd'] = guest_path(request['cwd'])
    request['roots'] = [guest_path(path) for path in request['roots']]
body = json.dumps(request).encode()
# Keep the transport open until completion, just as the workspace driver does.
with subprocess.Popen(['/bin/sh', '-c', command], stdin=subprocess.PIPE) as guest_process:
    guest_process.stdin.write(source + str(len(body)).encode() + b'\n' + body)
    guest_process.stdin.flush()
    sys.exit(guest_process.wait())
