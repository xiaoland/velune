"""Claim a submission ID once, even across different Velune host processes."""
import json
import os
import pathlib
import sys
import tempfile

request = json.load(sys.stdin)
path = pathlib.Path(request['path'])
path.parent.mkdir(parents=True, exist_ok=True)
fd, temporary = tempfile.mkstemp(dir=path.parent)
try:
    with os.fdopen(fd, 'w') as file:
        json.dump(request['record'], file)
        file.flush()
        os.fsync(file.fileno())
    try:
        os.link(temporary, path)
    except FileExistsError:
        with path.open('r') as file:
            print(json.dumps({'created': False, 'record': json.load(file)}))
    else:
        print(json.dumps({'created': True, 'record': request['record']}))
finally:
    os.unlink(temporary)
