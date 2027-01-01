#!/usr/bin/env python3
"""Seed a Velune development instance home with repeatable acceptance data.

Writes only below HOME (a development instance home that carries the
.velune-development.json marker and lives under ~/.velune-dev or a temp dir).
It never reads or writes the daily instance or the real ~/.claude and ~/.codex:
all native histories go to HOME/harness-user/{.claude,.codex}, which the dev
launcher already exports as CLAUDE_CONFIG_DIR / CODEX_HOME.

Run with the instance stopped:  python3 -B scripts/seed-dev-acceptance.py HOME [--window x,y,w,h]
"""
import argparse
import json
import os
import shutil
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

NOW = datetime(2026, 12, 24, 12, 0, 0, tzinfo=timezone.utc)


def stamp(minutes):
    return (NOW + timedelta(minutes=minutes)).strftime('%Y-%m-%dT%H:%M:%S.000Z')


def jsonl(path, records):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(''.join(json.dumps(r, ensure_ascii=False) + '\n' for r in records), encoding='utf-8')


def executable(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding='utf-8')
    path.chmod(0o755)


class Claude:
    """Builds one native Claude Code transcript (user / assistant / tool_result records)."""

    def __init__(self, session, cwd, entrypoint, start):
        self.session, self.cwd, self.entrypoint = session, cwd, entrypoint
        self.records, self.parent, self.clock, self.counter = [], None, start, 0

    def _add(self, kind, message, **extra):
        self.counter += 1
        self.clock += 1
        uuid = f'{self.session[:8]}-{self.counter:04d}'
        record = {'type': kind, 'uuid': uuid, 'parentUuid': self.parent, 'sessionId': self.session,
                  'cwd': self.cwd, 'timestamp': stamp(self.clock), 'message': message, **extra}
        if self.entrypoint:
            record['entrypoint'] = self.entrypoint
        self.records.append(record)
        self.parent = uuid
        return uuid

    def user(self, text):
        self._add('user', {'role': 'user', 'content': text})

    def assistant(self, blocks, stop='end_turn'):
        self._add('assistant', {'id': f'msg_{self.session[:6]}_{self.counter}', 'role': 'assistant',
                                'model': 'claude-sonnet-4-5', 'content': blocks, 'stop_reason': stop,
                                'usage': {'input_tokens': 120, 'output_tokens': 40,
                                          'cache_read_input_tokens': 0, 'cache_creation_input_tokens': 0}})

    def tools(self, calls, note):
        """One assistant message with several tool calls, then their results."""
        blocks = [{'type': 'text', 'text': note}] + [
            {'type': 'tool_use', 'id': call_id, 'name': name, 'input': arguments}
            for call_id, name, arguments, _ in calls]
        self.assistant(blocks, stop='tool_use')
        for call_id, _, _, result in calls:
            self._add('user', {'role': 'user', 'content': [
                {'type': 'tool_result', 'tool_use_id': call_id, 'content': result}]})

    def api_failure(self, text):
        self._add('assistant', {'id': 'msg_fail', 'role': 'assistant', 'model': '<synthetic>',
                                'content': [{'type': 'text', 'text': text}], 'stop_reason': 'stop_sequence'},
                  error='rate_limit', isApiErrorMessage=True)


def background_session(cwd):
    """中文强调样例，加上后台 shell（完成、被停止、无结束记录）和转入后台的 MCP 调用。"""
    chat = Claude('88888888-aaaa-4000-8000-000000000008', cwd, 'cli', 200)
    chat.user('核对正文格式和后台任务')
    chat.assistant([{'type': 'text', 'text': '\n'.join((
        '**`build.sh`**已更新，**注意:**先看日志，**foo()**返回值不变，完成**100%**了，~~旧步骤。~~已删。', '',
        '- **检查(三端)**均通过', '- 步骤如下：', '', '  ```sh', '  echo "**原样**"', '  ```', '',
        '> 引用里的*`x`*也生效'))}])

    def notify(task, call, status, summary, result=''):
        body = (f'<task-notification>\n<task-id>{task}</task-id>\n<tool-use-id>{call}</tool-use-id>\n'
                f'<status>{status}</status>\n<summary>{summary}</summary>\n{result}</task-notification>')
        chat.records.append({'type': 'queue-operation', 'operation': 'enqueue', 'sessionId': chat.session,
                             'timestamp': stamp(chat.clock), 'content': body})

    def call(name, call_id, arguments, text, receipt):
        chat.assistant([{'type': 'tool_use', 'id': call_id, 'name': name, 'input': arguments}], stop='tool_use')
        chat._add('user', {'role': 'user', 'content': [
            {'type': 'tool_result', 'tool_use_id': call_id, 'content': text}]}, toolUseResult=receipt)

    for task, title in (('bseed1', '构建安装包'), ('bseed2', '监听日志'), ('bseed3', '等待部署')):
        call('Bash', f'call-{task}', {'command': 'sleep 60', 'description': title, 'run_in_background': True},
             f'Command running in background with ID: {task}.', {'backgroundTaskId': task})
    notify('bseed1', 'call-bseed1', 'completed', 'Background command "构建安装包" completed (exit code 0)')
    call('TaskStop', 'call-stop', {'task_id': 'bseed2'}, 'Successfully stopped task: bseed2',
         {'message': 'Successfully stopped task: bseed2', 'task_id': 'bseed2', 'task_type': 'local_bash',
          'command': 'sleep 60'})
    moved = ('MCP tool "probe/deploy" is still running after 1s. It was moved to the background as task kseed4 '
             'and keeps running; you will receive a notification.')
    call('mcp__probe__deploy', 'call-kseed4', {}, [{'type': 'text', 'text': moved}], [{'type': 'text', 'text': moved}])
    notify('kseed4', 'call-kseed4', 'completed', 'MCP task kseed4 (probe/deploy) completed.',
           '<result>\n部署检查完成，没有发现问题。\n</result>\n')
    chat.assistant([{'type': 'text', 'text': '后台任务已核对。'}])
    return chat


def claude_sessions(projects, cwd):
    """Return {relative path: records} for the Claude history."""
    files = {}
    slug = lambda path: str(path).replace('/', '-')

    def put(name, cwd_, builder):
        files[f'{slug(cwd_)}/{name}.jsonl'] = builder.records

    alpha, beta = cwd['alpha'], cwd['beta']
    # 1. interactive (human) session with several tool groups
    c = Claude('11111111-aaaa-4000-8000-000000000001', alpha, 'cli', 0)
    c.user('梳理 alpha 项目的构建脚本并修一处路径错误')
    c.tools([('t1', 'Read', {'file_path': f'{alpha}/build.sh'}, 'echo build'),
             ('t2', 'Grep', {'pattern': 'build', 'path': alpha}, 'build.sh:1:echo build')], '先读脚本和相关引用。')
    c.tools([('t3', 'Bash', {'command': 'ls -la'}, 'total 8\nbuild.sh'),
             ('t4', 'Bash', {'command': 'sh build.sh'}, 'build'),
             ('t5', 'Bash', {'command': 'git status --short'}, ' M build.sh')], '运行并检查状态。')
    c.tools([('t6', 'Edit', {'file_path': f'{alpha}/build.sh', 'old_string': 'build', 'new_string': 'build --ok'}, 'edited')],
            '修正路径。')
    c.tools([('t7', 'Bash', {'command': 'sh build.sh'}, 'build --ok'),
             ('t8', 'Bash', {'command': 'git diff --stat'}, ' build.sh | 2 +-')], '再次验证。')
    c.assistant([{'type': 'text', 'text': '已修复并验证：构建脚本现在输出 build --ok。'}])
    put(c.session, alpha, c)
    # 2. session with a sub-agent (finished) and one still running
    c = Claude('22222222-aaaa-4000-8000-000000000002', alpha, 'cli', 30)
    c.user('并行调查两个模块')
    c.assistant([{'type': 'text', 'text': '分派两个子 Agent。'},
                 {'type': 'tool_use', 'id': 'ta1', 'name': 'Agent',
                  'input': {'description': '审阅解析模块', 'subagent_type': 'general-purpose', 'prompt': '审阅解析模块'}},
                 {'type': 'tool_use', 'id': 'ta2', 'name': 'Agent',
                  'input': {'description': '审阅渲染模块', 'subagent_type': 'general-purpose', 'prompt': '审阅渲染模块'}},
                 {'type': 'tool_use', 'id': 'ta3', 'name': 'Agent',
                  'input': {'description': '核对存储模块', 'subagent_type': 'general-purpose', 'prompt': '核对存储模块'}}],
                stop='tool_use')
    c._add('user', {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': 'ta1', 'content': '解析模块无问题'}]},
           toolUseResult={'agentId': 'sub1', 'status': 'completed'})
    for call, agent, text in (('ta2', 'sub2', '渲染模块审阅中'), ('ta3', 'sub3', '子 Agent 出错')):
        c._add('user', {'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': call, 'content': text}]},
               toolUseResult={'agentId': agent, 'status': 'completed'})
    put(c.session, alpha, c)
    # 协作 Agent 面板：完成（有 token）、无 token 记录、失败（显示原因）。
    for agent, done, name, text in (('sub1', True, '审阅解析模块', '解析模块无问题'),
                                    ('sub2', False, '审阅渲染模块', '渲染模块审阅中'),
                                    ('sub3', True, '核对存储模块', None)):
        sub = Claude(c.session, alpha, 'cli', 31)
        sub.user(name)
        if agent == 'sub3':
            sub.api_failure('Claude AI usage limit reached. Please retry later.')
        else:
            sub.assistant([{'type': 'text', 'text': text}])
        if agent == 'sub2':
            del sub.records[-1]['message']['usage']
        for record in sub.records:
            record.update(isSidechain=True, agentId=agent)
        files[f'{slug(alpha)}/{c.session}/subagents/agent-{agent}.jsonl'] = sub.records
        files[f'{slug(alpha)}/{c.session}/subagents/agent-{agent}.meta.json'] = (
            {'agentType': 'general-purpose', 'description': name, **({'finished': True} if done else {})})
    # 3. ambiguous origin: SDK launch (no human evidence) in another project
    c = Claude('33333333-aaaa-4000-8000-000000000003', beta, 'sdk-cli', 60)
    c.user('脚本发起：汇总 beta 的变更日志')
    c.assistant([{'type': 'text', 'text': '已汇总。'}])
    put(c.session, beta, c)
    # 4. a conversation whose last turn failed with an API error
    c = Claude('44444444-aaaa-4000-8000-000000000004', beta, 'cli', 90)
    c.user('检查 beta 的依赖更新')
    c.api_failure('Claude AI usage limit reached. Please retry later.')
    put(c.session, beta, c)
    # 5. plain human conversation in beta
    c = Claude('55555555-aaaa-4000-8000-000000000005', beta, 'cli', 120)
    c.user('beta 的发布流程是什么？')
    c.assistant([{'type': 'text', 'text': '先打标签，再触发流水线。'}])
    put(c.session, beta, c)
    return files


def codex_rollout(session, cwd, originator, source, start, prompt, reply, limits=None):
    records = [{'timestamp': stamp(start), 'type': 'session_meta', 'payload': {
        'id': session, 'timestamp': stamp(start), 'cwd': cwd, 'originator': originator, 'source': source,
        'cli_version': '0.166.0', 'model_provider': 'openai'}},
        {'timestamp': stamp(start + 1), 'type': 'event_msg', 'payload': {'type': 'user_message', 'message': prompt}},
        {'timestamp': stamp(start + 1), 'type': 'response_item', 'payload': {
            'type': 'message', 'role': 'user', 'content': [{'type': 'input_text', 'text': prompt}]}},
        {'timestamp': stamp(start + 2), 'type': 'response_item', 'payload': {
            'type': 'message', 'role': 'assistant', 'content': [{'type': 'output_text', 'text': reply}]}}]
    if originator == 'acpsub':
        records[0]['payload']['thread_source'] = 'agent_created_thread'
    if limits:
        records.append({'timestamp': stamp(start + 3), 'type': 'event_msg', 'payload': {
            'type': 'token_count', 'info': None, 'rate_limits': limits}})
    return records


def codex_sessions(cwd):
    reset = int((NOW + timedelta(days=2)).timestamp())
    limits = {'primary': {'used_percent': 100.0, 'window_minutes': 300, 'resets_at': reset},
              'secondary': {'used_percent': 0.0, 'window_minutes': 10080, 'resets_at': reset}}
    gamma = cwd['gamma']
    rows = [
        ('aaaaaaaa-0000-4000-8000-000000000001', 'codex_cli_rs', 'cli', 150, '用 Codex 整理 gamma 的接口', '已整理接口清单。', limits),
        ('aaaaaaaa-0000-4000-8000-000000000002', 'codex_exec', 'exec', 160, '自动化：批量改名', '已完成批量改名。', None),
        ('aaaaaaaa-0000-4000-8000-000000000004', 'acpsub', 'vscode', 180, 'acpsub：整理 gamma 的发布说明', '已整理发布说明。', None),
        ('aaaaaaaa-0000-4000-8000-000000000003', 'codex_cli_rs', {'subagent': {'thread_spawn': {
            'parent_thread_id': 'aaaaaaaa-0000-4000-8000-000000000001', 'depth': 1}}}, 170, '子任务：核对接口', '核对完成。', None),
    ]
    return {f'2026/12/24/rollout-2026-12-24T12-00-00-{row[0]}.jsonl':
            codex_rollout(row[0], gamma, row[1], row[2], row[3], row[4], row[5], row[6]) for row in rows}


def codex_wrapper(path):
    """Codex 替身：版本探测报告受支持的 0.166.0，其余交给本机真实 codex（app-server 读取种子 CODEX_HOME）。"""
    # Homebrew 更新后的 codex 带隔离标记，首次运行前会一直等 Gatekeeper 确认；优先用日常版使用的内置 codex。
    bundled = '/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex'
    real = bundled if os.path.exists(bundled) else shutil.which('codex') or '/opt/homebrew/bin/codex'
    executable(path, f"#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'codex-cli 0.166.0'; exit 0; }}\nexec {real} \"$@\"\n")


def quota_claude(path):
    """Claude 替身：版本探测、initialize 模型目录、额度读取（五小时 0%、七天 100%），其余控制请求回成功。

    发送含「演示协作 Agent」的消息后保持这一轮运行，推出三个子代理：一个运行中（有当前步骤和
    token）、一个运行中但没有 token、一个等待批准。停止这一轮即结束演示。
    其他消息立即完成一轮并写入会话文件，回答里列出收到的模型和强度，用来核对发送、编辑与重发。
    """
    reset = (NOW + timedelta(days=2)).strftime('%Y-%m-%dT%H:%M:%S+00:00')
    quota = {'rate_limits_available': True, 'session': {'total_cost_usd': 0, 'model_usage': {}},
             'rate_limits': {'five_hour': {'utilization': 0, 'resets_at': reset},
                             'seven_day': {'utilization': 100, 'resets_at': reset}}}
    models = [{'value': 'default', 'displayName': 'Default', 'supportsEffort': True,
               'supportedEffortLevels': ['low', 'medium', 'high']},
              {'value': 'sonnet', 'displayName': 'Sonnet', 'supportsEffort': True,
               'supportedEffortLevels': ['low', 'medium', 'high']}]
    script = f'''#!/usr/bin/env python3
import glob, json, os, sys, time, uuid
if '--version' in sys.argv:
    print('2.1.286 (Claude Code)'); sys.exit(0)
QUOTA = json.loads({json.dumps(json.dumps(quota))})
MODELS = json.loads({json.dumps(json.dumps(models))})
session = next((sys.argv[i + 1] for i, a in enumerate(sys.argv[:-1]) if a in ('--resume', '--session-id')), '')
def emit(record):
    print(json.dumps(record, ensure_ascii=False), flush=True)


def demo(frame):
    emit({{'type': 'system', 'subtype': 'init', 'session_id': session, 'permissionMode': 'default'}})
    emit({{'type': 'command_lifecycle', 'command_uuid': frame.get('uuid'), 'state': 'started', 'session_id': session}})
    emit(dict(frame, isReplay=True, session_id=session))
    emit({{'type': 'system', 'subtype': 'session_state_changed', 'state': 'running'}})
    agents = [('demo-edit', '收口列表修复', 182000), ('demo-think', '审查退避逻辑', None),
              ('demo-wait', '检查 Android 截图', 31000)]
    now = time.strftime('%Y-%m-%dT%H:%M:%S.000Z', time.gmtime())
    projects = os.environ.get('CLAUDE_CONFIG_DIR', '')
    for parent in glob.glob(os.path.join(projects, 'projects', '*', session + '.jsonl')):
        folder = os.path.join(parent[:-6], 'subagents')
        os.makedirs(folder, exist_ok=True)
        for task, title, _ in agents:
            with open(os.path.join(folder, f'agent-{{task}}.jsonl'), 'w', encoding='utf-8') as out:
                out.write(json.dumps({{'type': 'user', 'uuid': task + '-1', 'parentUuid': None, 'sessionId': session,
                                      'isSidechain': True, 'agentId': task, 'cwd': os.getcwd(), 'timestamp': now,
                                      'message': {{'role': 'user', 'content': title}}}}, ensure_ascii=False) + '\\n')
            with open(os.path.join(folder, f'agent-{{task}}.meta.json'), 'w', encoding='utf-8') as out:
                json.dump({{'agentType': 'general-purpose', 'description': title}}, out, ensure_ascii=False)
    emit({{'type': 'assistant', 'uuid': 'demo-launch', 'session_id': session, 'parent_tool_use_id': None,
          'message': {{'id': 'msg_demo', 'role': 'assistant', 'content': [
              {{'type': 'tool_use', 'id': 'tool-' + task, 'name': 'Task', 'input': {{'description': title}}}}
              for task, title, _ in agents]}}}})
    for task, title, tokens in agents:
        emit({{'type': 'system', 'subtype': 'task_started', 'task_type': 'local_agent', 'task_id': task,
              'tool_use_id': 'tool-' + task, 'description': title, 'session_id': session}})
        if tokens:
            emit({{'type': 'system', 'subtype': 'task_progress', 'task_id': task, 'tool_use_id': 'tool-' + task,
                  'description': title, 'usage': {{'total_tokens': tokens}}, 'session_id': session}})
    steps = [('demo-edit', {{'type': 'tool_use', 'id': 'step-edit', 'name': 'Edit',
                            'input': {{'file_path': 'SessionListSnapshot.swift'}}}}),
             ('demo-think', {{'type': 'thinking', 'thinking': '比对两处退避逻辑'}})]
    for task, block in steps:
        emit({{'type': 'assistant', 'uuid': task + '-step', 'session_id': session, 'parent_tool_use_id': 'tool-' + task,
              'message': {{'id': 'msg_' + task, 'role': 'assistant', 'content': [block]}}}})
    emit({{'type': 'control_request', 'request_id': 'demo-approval', 'request': {{
        'subtype': 'can_use_tool', 'tool_name': 'Bash', 'agent_id': 'demo-wait',
        'input': {{'command': 'adb screenrecord'}}}}}})


def argument(name):
    return next((sys.argv[i + 1] for i, a in enumerate(sys.argv[:-1]) if a == name), '未指定')


def session_file():
    root = os.path.join(os.environ.get('CLAUDE_CONFIG_DIR') or os.path.expanduser('~/.claude'), 'projects')
    found = glob.glob(os.path.join(root, '*', session + '.jsonl'))
    if found:
        return found[0]
    folder = os.path.join(root, ''.join(c if c.isalnum() else '-' for c in os.getcwd()))
    os.makedirs(folder, exist_ok=True)
    return os.path.join(folder, session + '.jsonl')


def turn(frame):
    path = session_file()
    records = []
    if os.path.exists(path):
        with open(path, encoding='utf-8') as source:
            records = [json.loads(l) for l in source if l.strip()]
    parent = next((r['uuid'] for r in reversed(records) if r.get('uuid')), None)
    # 真 Claude 恢复会话时，没有 --model 就沿用会话最后使用的模型。
    model = argument('--model')
    if model == '未指定':
        model = next((r['message']['model'] for r in reversed(records) if r.get('type') == 'assistant'), model)
    asked = frame.get('uuid') or str(uuid.uuid4())
    answered = str(uuid.uuid4())
    text = f"已收到。模型 {{model}}，强度 {{argument('--effort')}}"
    message = {{'id': 'msg_' + answered, 'role': 'assistant', 'model': model, 'stop_reason': 'end_turn',
               'content': [{{'type': 'text', 'text': text}}],
               'usage': {{'input_tokens': 120, 'output_tokens': 40}}}}
    common = {{'sessionId': session, 'cwd': os.getcwd(), 'entrypoint': 'sdk-cli',
              'timestamp': time.strftime('%Y-%m-%dT%H:%M:%S.000Z', time.gmtime())}}
    with open(path, 'a', encoding='utf-8') as out:
        for record in (dict(common, type='user', uuid=asked, parentUuid=parent, message=frame['message']),
                       dict(common, type='assistant', uuid=answered, parentUuid=asked, message=message)):
            out.write(json.dumps(record, ensure_ascii=False) + '\\n')
    emit({{'type': 'system', 'subtype': 'init', 'session_id': session, 'permissionMode': 'default'}})
    emit({{'type': 'command_lifecycle', 'command_uuid': asked, 'state': 'started', 'session_id': session}})
    emit(dict(frame, isReplay=True, session_id=session))
    emit({{'type': 'system', 'subtype': 'session_state_changed', 'state': 'running'}})
    emit({{'type': 'assistant', 'uuid': answered, 'session_id': session, 'parent_tool_use_id': None, 'message': message}})
    emit({{'type': 'command_lifecycle', 'command_uuid': asked, 'state': 'completed', 'session_id': session}})
    emit({{'type': 'result', 'subtype': 'success', 'is_error': False, 'session_id': session, 'result': text}})
    emit({{'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'}})


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except ValueError:
        continue
    if frame.get('type') == 'user' and '演示协作 Agent' in json.dumps(frame, ensure_ascii=False):
        demo(frame)
        continue
    if frame.get('type') == 'user':
        turn(frame)
        continue
    if frame.get('type') != 'control_request':
        continue
    request = frame.get('request') or {{}}
    rid = frame.get('request_id')
    subtype = request.get('subtype')
    if rid == 'quota' or 'usage' in str(subtype) or 'quota' in str(subtype):
        body = QUOTA
    elif subtype == 'initialize':
        body = {{'models': MODELS, 'session_state': 'idle'}}
    else:
        body = {{}}
    emit({{'type': 'control_response', 'response': {{'subtype': 'success', 'request_id': rid, 'response': body}}}})
    if subtype == 'interrupt':
        emit({{'type': 'result', 'subtype': 'success', 'is_error': False, 'session_id': session}})
        emit({{'type': 'system', 'subtype': 'session_state_changed', 'state': 'idle'}})
'''
    executable(path, script)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('home', type=Path)
    parser.add_argument('--window', help='x,y,宽,高: 开发实例窗口在主显示器上的位置')
    arguments = parser.parse_args()
    home = arguments.home.expanduser().resolve()
    if not (home / '.velune-development.json').is_file():
        sys.exit(f'{home} 不是开发实例状态目录（缺少 .velune-development.json）')
    if home in (Path.home(), Path.home() / '.velune') or '.velune-dev' not in home.parts and 'tmp' not in home.parts:
        sys.exit('只写入隔离开发实例，拒绝该目录')
    if (home / 'runtime.lock').exists() and os.system(f'lsof "{home}/runtime.lock" >/dev/null 2>&1') == 0:
        sys.exit('实例仍在运行，请先 svc dev stop macos-dev')
    harness = home / 'harness-user'
    claude_dir, codex_dir = harness / '.claude', harness / '.codex'
    for directory in (claude_dir / 'projects', codex_dir / 'sessions'):
        shutil.rmtree(directory, ignore_errors=True)
    cwd = {name: str(home / 'projects' / name) for name in ('alpha', 'beta', 'gamma')}
    for path in cwd.values():
        Path(path).mkdir(parents=True, exist_ok=True)
    for relative, content in claude_sessions(claude_dir, cwd).items():
        target = claude_dir / 'projects' / relative
        if relative.endswith('.jsonl'):
            jsonl(target, content)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(json.dumps(content), encoding='utf-8')
    for relative, content in codex_sessions(cwd).items():
        jsonl(codex_dir / 'sessions' / relative, content)
    claude_bin, node_bin, codex_bin = home / 'seed-bin/claude', home / 'seed-bin/node', home / 'seed-bin/codex'
    quota_claude(claude_bin)
    # 历史读取器是 Python 脚本；替身对版本探测回答受支持的 Node，其余交给系统 Python（与 Mac 检查夹具一致）。
    executable(node_bin, '#!/bin/sh\n[ "$1" = --version ] && { echo v24.0.0; exit 0; }\nexec /usr/bin/python3 "$@"\n')
    # 第四个项目 delta：另一个工作目录，让项目分组不止三个。
    delta = home / 'projects' / 'delta'
    delta.mkdir(parents=True, exist_ok=True)
    extra = Claude('66666666-aaaa-4000-8000-000000000006', str(delta), 'cli', 40)
    extra.user('核对 delta 的发布清单')
    extra.assistant([{'type': 'text', 'text': '清单已核对，没有遗漏。'}])
    jsonl(claude_dir / 'projects' / str(delta).replace('/', '-') / f'{extra.session}.jsonl', extra.records)
    # 一轮中多次正式回答：每段回答前的工作各自折叠，回答保持展开。
    answers = Claude('77777777-aaaa-4000-8000-000000000007', str(delta), 'cli', 150)
    answers.user('检查发布流程，有结论就先告诉我')
    for index, conclusion in enumerate(('第一段结论：发布脚本缺少版本校验，正在补上。',
                                        '第二段结论：校验已补上，接着核对安装包。',
                                        '第三段结论：安装包核对完成，可以发布。'), 1):
        answers.tools([(f'a{index}r', 'Read', {'file_path': f'{delta}/release.sh'}, 'release'),
                       (f'a{index}b', 'Bash', {'command': f'sh release.sh --step {index}'}, f'step {index} ok')],
                      f'处理第 {index} 步。')
        answers.assistant([{'type': 'text', 'text': conclusion}])
    jsonl(claude_dir / 'projects' / str(delta).replace('/', '-') / f'{answers.session}.jsonl', answers.records)
    background = background_session(str(delta))
    jsonl(claude_dir / 'projects' / str(delta).replace('/', '-') / f'{background.session}.jsonl', background.records)
    codex_wrapper(codex_bin)
    binding = {'kind': 'bound', 'runtimeId': 'local', 'home': {'kind': 'existing', 'path': str(harness)}}
    config = {'schemaVersion': 13, 'gateways': [{'id': 'default', 'name': '默认', 'providers': []}],
              'agentRuntimes': [], 'agentHarnesses': [
                  {'id': 'claude', 'name': 'Claude Code', 'enabled': True, 'typeId': 'claude-code-2.1', 'gatewayId': 'default',
                   'runtimeBinding': binding, 'settings': {'binary': str(claude_bin), 'nodeBinary': str(node_bin), 'agentDir': str(claude_dir)}},
                  {'id': 'codex', 'name': 'Codex', 'enabled': True, 'typeId': 'codex-0.166', 'gatewayId': 'default',
                   'runtimeBinding': binding, 'settings': {'binary': str(codex_bin), 'nodeBinary': str(node_bin), 'agentDir': str(codex_dir)}}],
              'modelTemplates': [], 'conversationBrowserGroupLimit': 20, 'conversationBrowserTotalLimit': 200,
              'outlinePresentation': 'popover', 'linkedConversationOpening': 'currentTab', 'usageDisplay': 'used',
              'contextUsageDisplay': 'used', 'statusLine': ['contextUsage'],
              'conversationBrowserPreferences': {'grouping': 'none',
                                                 'runtimeId': None, 'project': 'all', 'collapsed': [],
                                                 'groupSort': 'activity', 'groupOrder': []}}
    default = home / 'generic-config.json'
    default.write_text(json.dumps(config, ensure_ascii=False, indent=2), encoding='utf-8')
    default.chmod(0o600)
    # 项目归属：把种子工作目录登记为项目，窗口默认的“我的项目”范围才会列出它们。
    folders = [*cwd.values(), str(delta)]
    organization = home / 'conversation-organization.json'
    saved = json.loads(organization.read_text(encoding='utf-8')) if organization.is_file() else {'schemaVersion': 4, 'organization': {'readBaselineUnixMs': 0, 'conversations': []}}
    body = saved['organization']
    body.setdefault('conversations', [])
    # 项目库只在首次启动时从归属文件导入，种子需要它重新导入。
    (home / 'project-library.json').unlink(missing_ok=True)
    body['projects'] = [{'primaryFolder': folder, 'name': Path(folder).name} for folder in folders]
    body['legacyProjectScope'] = {'folders': folders, 'conversations': []}
    organization.write_text(json.dumps(saved, ensure_ascii=False, indent=2), encoding='utf-8')
    # 资源库：一条指令模板，加一条只对 alpha 项目生效的装配规则。
    (home / 'resource-templates.json').write_text(json.dumps({'schemaVersion': 1, 'templates': [{
        'id': 'seed-template-style', 'name': '提交说明约定',
        'content': {'kind': 'instructions', 'body': '提交说明用一句中文概括改动，不超过 50 字。'}}]},
        ensure_ascii=False, indent=2), encoding='utf-8')
    (home / 'resource-bindings.json').write_text(json.dumps({'schemaVersion': 1, 'bindings': []}), encoding='utf-8')
    (home / 'assembly-rules.json').write_text(json.dumps({'schemaVersion': 1, 'rules': [{
        'id': 'seed-rule-alpha', 'name': 'alpha 项目启用提交说明约定',
        'condition': {'project': cwd['alpha']}, 'effect': 'enable',
        'templateIds': ['seed-template-style']}]}, ensure_ascii=False, indent=2), encoding='utf-8')
    if arguments.window:
        (home / 'dev-window-frame').write_text(arguments.window, encoding='utf-8')
    print(f'seeded {home}: claude 5 sessions (1 with tool groups, 1 with sub-agents, 1 failed, 1 sdk), codex 3 rollouts'
          '\n在任一种子 Claude 会话发送「演示协作 Agent」可得到运行中和等待批准的子代理')


if __name__ == '__main__':
    main()
