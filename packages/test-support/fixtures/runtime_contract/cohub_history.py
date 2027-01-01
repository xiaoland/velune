import json
from pathlib import Path
import sys

root = Path(__file__).parent

def dispatch(request):
    operation = request['operation']
    runtime = request.get('runtimeId', 'synthetic')
    native = request.get('nativeId', 'space/older')
    summary = {'id': f'{runtime}:{native}', 'runtimeId': runtime,
               'title': {'source': 'native', 'text': 'Cloud session'}}
    with (root / 'history-calls').open('a') as log:
        print(operation, native, file=log)

    if operation == 'list':
        result = {'projects': [], 'assignments': {}, 'conversations': [summary]}
    elif operation == 'list_active':
        result = {'activeConversationIds': []}
    elif operation == 'summary':
        result = {'summary': summary}
    elif operation == 'models':
        result = {'models': [{'id': 'synthetic-model', 'name': 'Synthetic',
                              'reasoningEfforts': ['medium', 'high'], 'isDefault': True}]}
    elif operation in ('read', 'read_page'):
        path = root / 'published'
        messages = []
        if path.exists():
            snapshot = json.loads(path.read_text())
            assert native == snapshot['nativeId']
            messages = snapshot['messages']
        result = {'summary': summary, 'history': {'nativeId': native, 'title': summary['title'],
                                                 'messages': messages}}
    else:
        raise AssertionError(operation)
    return result


def emit(frame):
    print(json.dumps(frame), flush=True)


if "--serve" in sys.argv:
    emit({"type": "ready", "protocol": 1})
    for line in sys.stdin:
        frame = json.loads(line)
        emit({"id": frame["id"], "ok": True, "data": dispatch(frame["request"])})
else:
    emit(dispatch(json.load(sys.stdin)))
