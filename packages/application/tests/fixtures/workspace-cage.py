#!/usr/bin/env python3
import json, sys
from pathlib import Path
root = Path(__file__).parent
state = root / 'projects.json'
projects = json.loads(state.read_text())
args = sys.argv[1:]
data = {}
status = 'completed'
if args == ['agent','capabilities']:
    data['operations'] = [dict(name='project.' + verb, mutates=True)
                          for verb in ('save', 'remove', 'refresh')]
elif args == ['agent','request','GET','/api/mobile/cli/projects']:
    data['body'] = dict(projects=projects)
elif args[:2] == ['agent','call'] and args[3:] == ['--input','-']:
    body = json.load(sys.stdin)
    with (root/'mutations').open('a') as log:
        print(args[2], file=log)
    if args[2] == 'project.save':
        if (root/'approval').exists():
            status = 'user_action_required'
        else:
            assert body['workspace'] == projects[0]['path']
            projects = [dict(path=body['folders'][0], name=body['name'], folders=body['folders'])]
    elif args[2] == 'project.refresh':
        assert body == {}
        projects[0]['name'] = 'Refreshed'
    else:
        assert args[2] == 'project.remove'
        assert body == dict(workspace=projects[0]['path'])
        projects = []
    state.write_text(json.dumps(projects))
elif args[:3] == ['run', '--workdir', '/']:
    import os
    os.execvp(args[3], args[3:])
else:
    sys.exit(2)
print(json.dumps(dict(protocol=1,status=status,data=data)))
