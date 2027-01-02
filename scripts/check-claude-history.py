#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RESOURCES = ROOT / 'packages/agent-runtime/resources'
SESSION = '00000000-0000-4000-8000-000000000001'


SOURCE = '\n'.join((RESOURCES / name).read_text() for name in (
    'claude_context.py', 'claude_summary.py', 'claude_pins.py', 'claude_background.py', 'claude_history.py'))


def message(id, parent, text, role='user', **extra):
    return dict(uuid=id, parentUuid=parent, type=role, message={'role': role, 'content': text}, **extra)


class ClaudeHistory(unittest.TestCase):
    def read(self, records, operation='read', other_sessions=None, **request_fields):
        with tempfile.TemporaryDirectory() as directory:
            for native_id, entries in {SESSION: records, **(other_sessions or {})}.items():
                path = Path(directory) / (native_id + '.jsonl')
                path.write_text(''.join(json.dumps(record) + '\n' for record in entries))
            source = SOURCE
            reader = Path(directory) / 'claude_history.py'
            reader.write_text(source, encoding='utf-8')
            result = subprocess.run([sys.executable, '-X', 'utf8', reader], input=json.dumps(dict(
                roots=[directory], runtimeId='synthetic', nativeId=SESSION, operation=operation, **request_fields)),
                encoding='utf-8', capture_output=True, check=True)
            return json.loads(result.stdout)

    def test_background_delta_ignores_unrelated_content_and_retains_partial_line(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / (SESSION + '.jsonl')
            reader = root / 'reader.py'
            reader.write_text(SOURCE)
            def read(cursor=None):
                request = dict(roots=[directory], home=directory, runtimeId='test', nativeId=SESSION,
                               operation='background_tasks', cursor=cursor)
                return json.loads(subprocess.check_output([sys.executable, reader],
                                  input=json.dumps(request), text=True))
            row = dict(type='attachment', sessionId=SESSION,
                       attachment=dict(type='task_status', taskId='bfixture', taskType='local_bash', status='running'))
            path.write_text(json.dumps(dict(row, sessionId='other')) + '\n' + json.dumps(row) + '\n')
            first = read()
            self.assertEqual([r['taskId'] for r in first['records']], ['bfixture'])
            with path.open('a') as file:
                file.write(json.dumps(dict(row, attachment=dict(row['attachment'], status='completed'))))
            unfinished = read(first['cursor'])
            self.assertFalse(unfinished['reset'])
            self.assertEqual(unfinished['records'], [])
            with path.open('a') as file:
                file.write('\n')
            finished = read(unfinished['cursor'])
            self.assertEqual([r['status'] for r in finished['records']], ['completed'])
            self.assertEqual(read(finished['cursor'])['records'], [])
            replaced = path.with_suffix('.new')
            replaced.write_text(json.dumps(row) + '\n')
            replaced.replace(path)
            self.assertTrue(read(finished['cursor'])['reset'])

    def test_background_task_stop_transport_keeps_correlation_and_errors(self):
        result = self.read([
            dict(type='assistant', sessionId=SESSION, message=dict(content=[
                dict(type='tool_use', id='toolu_stop', name='TaskStop', input=dict(task_id='bfixture')),
            ])),
            dict(type='user', sessionId=SESSION, message=dict(content=[
                dict(type='tool_result', tool_use_id='toolu_stop', is_error=True, content='synthetic error'),
            ]), toolUseResult=dict(task_id='bfixture', task_type='local_bash', message='synthetic')),
        ], 'background_tasks', home='/nonexistent')
        call, receipt = result['records']
        self.assertEqual(call['blocks'][0]['task_id'], 'bfixture')
        self.assertEqual(receipt['receipt']['task_type'], 'local_bash')
        self.assertTrue(receipt['blocks'][0]['is_error'])

    @unittest.skipUnless(os.name == 'posix', 'Claude uses POSIX output directories')
    def test_background_file_read_is_bounded_and_confined_to_this_session(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            reader = root / 'reader.py'
            reader.write_text(SOURCE)
            tasks = root / f'claude-{os.getuid()}' / 'project' / SESSION / 'tasks'
            tasks.mkdir(parents=True)
            output = tasks / 'bfixture.output'
            # The 64 KiB window starts in the middle of a UTF-8 character.
            tail = ('x' * 1023 + '\n') * 63 + '最新输出\n'
            output.write_bytes(b'a' * 100 + b'\xf0\x9f\x98\x80' +
                               b'b' * (65536 - len(tail.encode()) - 3) + b'\n' + tail.encode())
            outside = root / 'private'
            outside.write_text('must not read')
            (tasks / 'blink.output').symlink_to(outside)
            (tasks / 'bhard.output').hardlink_to(outside)
            os.mkfifo(tasks / 'bfifo.output')
            def read(path, task='bfixture', session=SESSION):
                request = dict(roots=[directory], home=directory, runtimeId='test', nativeId=session,
                               operation='background_output', path=str(path), project='project', taskId=task)
                return json.loads(subprocess.check_output([sys.executable, reader],
                                  input=json.dumps(request), text=True, timeout=5,
                                  env=dict(os.environ, CLAUDE_CODE_TMPDIR=directory)))
            value = read(output)
            self.assertTrue(value['truncated'])
            self.assertEqual(value['text'], tail)
            boundary = 'x' * 65535 + '\n'
            output.write_text('omitted\n' + boundary)
            self.assertEqual(read(output)['text'], boundary)
            output.write_text('x' * 66000)
            self.assertEqual(read(output)['text'], '')
            self.assertFalse(read(output, session='other')['available'])
            self.assertFalse(read(outside)['available'])
            for task in ('blink', 'bhard', 'bfifo'):
                self.assertFalse(read(tasks / (task + '.output'), task)['available'])

    def test_native_job_pin_requires_unique_session_and_respects_the_cli_lock(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            jobs = home / 'jobs'
            pins = jobs / 'pins.json'
            lock = jobs / 'pins.json.lock'
            job = jobs / 'one'
            job.mkdir(parents=True)
            (job / 'state.json').write_text(json.dumps(dict(sessionId=SESSION)))
            (job / 'order').write_text('1')
            pins.write_text('["unrelated","one"]')
            def run(operation, **params):
                return self.read([message('user', None, 'hello')], operation, home=directory, **params)
            self.assertTrue(run('index')['entries'][0]['nativePin'])
            self.assertTrue(run('set_pin', pinned=False)['changed'])
            self.assertFalse((job / 'order').exists())
            self.assertFalse(run('index')['entries'][0]['nativePin'])
            lock.mkdir()
            with self.assertRaises(subprocess.CalledProcessError):
                run('set_pin', pinned=True)
            self.assertTrue(lock.is_dir())
            lock.rmdir()
            second = jobs / 'two'
            second.mkdir()
            (second / 'state.json').write_text((job / 'state.json').read_text())
            self.assertNotIn('nativePin', run('index')['entries'][0])
            self.assertEqual(run('set_pin', pinned=True)['error']['code'], 'job_changed')
            self.assertEqual(json.loads(pins.read_text()), ['unrelated'])

    def test_incremental_summary_matches_full_history_and_rejects_stale_branches(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / (SESSION + '.jsonl')
            reader = Path(directory) / 'reader.py'
            reader.write_text(SOURCE)
            def call(operation, **params):
                request = dict(operation=operation, roots=[directory], nativeId=SESSION,
                               runtimeId='test', nativeIds=[SESSION], **params)
                return json.loads(subprocess.check_output([sys.executable, reader],
                                  input=json.dumps(request), text=True))
            def save(rows, mode='a'):
                with path.open(mode) as file:
                    for row in rows:
                        file.write(json.dumps(row) + '\n')
            def verify(seed=None, resumed=False):
                page = call('summaries', seeds={SESSION: seed} if seed else {})
                observation = page['observations'][SESSION]
                self.assertEqual(observation['resumed'], resumed)
                actual = page['sessions'][0]
                expected = call('read')['summary']
                # Activity belongs to the list. Compare a resumed cursor with a cold scan.
                expected['nativeActivity'] = call('summaries')['sessions'][0]['nativeActivity']
                # A resumed cursor keeps only the inferred initiator in the host.
                actual.setdefault('firstUserText', None)
                actual.setdefault('entrypoint', None)
                self.assertEqual(actual, expected)
                self.assertEqual(observation['revision'], call('index')['entries'][0]['revision'])
                self.assertNotIn('private-payload', json.dumps(page))
                return dict(summary=actual, cursor=observation['cursor'])
            save([message('u', None, 'initial', cwd='/example', timestamp='2026-01-01T00:00:00Z'),
                  message('a', 'u', 'private-payload'*3000, 'assistant')])
            first = verify()
            save([message('next', 'a', 'follow up', timestamp='2026-01-03T00:00:00Z'),
                  dict(type='custom-title', customTitle='my title')])
            second = verify(first, True)
            save([dict(type='ai-title', aiTitle='do not override')])
            third = verify(second, True)
            save([message('fork', None, 'new root')])
            fork = verify(third)
            save([message('fresh', None, 'truncated')], 'w')
            short = verify(fork)
            save([message('fresh', None, 'replacement'), message('last', 'fresh', 'grown')], 'w')
            verify(short)

    def test_list_uses_the_live_branch_without_returning_transcript_or_execution_data(self):
        records = [message('discarded', None, 'older branch'),
                   message('meta', None, 'hidden', isMeta=True),
                   message('u', 'meta', 'current\n\n[Velune 协作消息] fixture', cwd='/work',
                           timestamp='2026-12-21T00:00:00Z'),
                   message('a', 'u', [dict(type='tool_use', id='call', name='Read')], 'assistant'),
                   message('tool', 'a', [dict(type='tool_result', tool_use_id='call', content='z' * 1000000)]),
                   message('end', 'tool', 'done', 'assistant', timestamp='2026-12-21T01:00:00Z')]
        for title in ([], [dict(type='custom-title', customTitle='Named')]):
            data = records + title
            expected = self.read(data)['summary']
            rows = self.read(data, 'summaries', nativeIds=[SESSION])['sessions']
            self.assertEqual(expected['nativeActivity'], dict(contentAtUnixMs=1797814800000, failure=None))
            self.assertEqual(rows, [expected])
            self.assertEqual(rows[0]['firstUserText'], '\n\n[Velune 协作消息] fixture')

    def test_read_watermark_ignores_internal_records_after_reply(self):
        records = [
            message('u', None, 'question', timestamp='2026-12-21T00:00:00Z'),
            message('a', 'u', [dict(type='text', text='answer')], 'assistant',
                    timestamp='2026-12-21T01:00:00Z'),
            dict(type='api-request', timestamp='2026-12-21T02:00:00Z'),
            dict(type='host-row', timestamp='2026-12-21T03:00:00Z'),
            message('tool', 'a', [dict(type='tool_result', tool_use_id='call', content='result')],
                    timestamp='2026-12-21T04:00:00Z'),
            dict(type='system', subtype='away_summary', timestamp='2026-12-21T05:00:00Z'),
        ]
        shown = self.read(records)['summary']
        listed = self.read(records, 'summaries', nativeIds=[SESSION])['sessions'][0]
        self.assertEqual(shown.get('nativeActivity'), listed.get('nativeActivity'))
        self.assertEqual(shown['nativeActivity']['contentAtUnixMs'], 1797814800000)
        self.assertEqual(shown['contentVersion'], listed['contentVersion'])
        self.assertEqual(shown['contentVersion']['messageId'], 'a')
        self.assertEqual(shown['contentVersion']['sequence'], 2)

    def test_summary_uses_the_same_input_evidence_as_the_transcript(self):
        command = '<command-name>/compact</command-name>'
        interrupt = [dict(type='text', text='[Request interrupted by user]')]
        records = [
            message('hint', None, '<local-command-caveat>local</local-command-caveat>',
                    isMeta=True, promptId='cmd'),
            message('command', 'hint', command, promptId='cmd'),
            message('typed', 'command', interrupt, promptId='typed', promptSource='sdk',
                    timestamp='2026-12-21T00:00:00Z'),
            message('stop', 'typed', interrupt, promptId='typed', timestamp='2026-12-21T01:00:00Z'),
            message('resume', 'stop', '(no content)', promptSource='sdk', turnPosition='first',
                    turnAttributionKey='resume', timestamp='2026-12-21T02:00:00Z'),
        ]
        def summary():
            item = self.read(records, 'summaries', nativeIds=[SESSION])['sessions'][0]
            self.assertEqual(item['title'], self.read(records)['summary']['title'])
            return item['nativeActivity']['contentAtUnixMs']
        self.assertEqual(summary(), 1797811200000)
        records.extend([
            dict(type='attachment', uuid='row', parentUuid='resume', timestamp='2026-12-21T03:00:00Z',
                 attachment=dict(type='queued_command', commandMode='prompt', prompt='follow-up',
                                 delivery_id='delivery', source_uuid='queued')),
            message('tool', 'row', [dict(type='tool_result', tool_use_id='id', content='not an input')]),
        ])
        self.assertEqual(summary(), 1797822000000)
        records.append(dict(type='queue-operation', operation='remove', commandUuid='queued',
                            deliveryId='delivery', reason='cancelled'))
        self.assertEqual(summary(), 1797811200000)

    def test_replay_endpoint_must_be_unique_and_obey_queue_disposition(self):
        records = [message('u', None, 'question'),
                   dict(type='attachment', uuid='queued', parentUuid='u',
                        attachment=dict(type='queued_command', commandMode='prompt', prompt='cancelled',
                                        source_uuid='input', delivery_id='delivery')),
                   message('a', 'queued', 'answer', 'assistant'),
                   dict(type='queue-operation', operation='remove', commandUuid='input',
                        deliveryId='delivery', reason='cancelled')]
        prefix = self.read(records, 'export_context', throughMessageId='u', expectedEnd='a')
        self.assertEqual([m['content'][0]['text'] for m in prefix['messages']], ['question', 'answer'])
        records.append(message('a', 'u', 'different answer', 'assistant'))
        self.assertFalse(self.read(records, 'contains_replay_message', beforeMessageId='a',
                                   throughMessageId='u')['found'])

    def test_omitting_the_first_input_does_not_move_steers_into_a_previous_turn(self):
        def steer(key, parent):
            return dict(type='attachment', uuid='journal-' + key, parentUuid=parent,
                        attachment=dict(type='queued_command', commandMode='prompt',
                                        prompt='same', source_uuid=key, delivery_id=key))
        records = [message('u', None, 'previous'), message('a', 'u', 'answer', 'assistant'),
                   message('remove', 'a', 'remove'), steer('b', 'remove'), steer('c', 'journal-b'),
                   message('done', 'journal-c', 'new answer', 'assistant')]
        exported = self.read(records, 'export_context_without_many', withoutMessageIds=['remove'])
        self.assertEqual([(m['source_message_id'], m.get('purpose')) for m in exported['messages']
                          if 'source_message_id' in m], [('u', None), ('b', None), ('c', 'steer')])

    def test_preview_omits_a_session_continued_in_another_file(self):
        continued = '00000000-0000-4000-8000-000000000002'
        active = '00000000-0000-4000-8000-000000000003'
        records = [message('original', None, 'earlier prompt'),
                   dict(type='continued-in', continuedInSessionId=continued)]
        other_sessions = {continued: [message('current', None, 'continued conversation')],
                          active: [message('active', None, 'active conversation')]}
        preview = self.read(records, 'preview_index', other_sessions=other_sessions,
                            limit=2, included=[SESSION, continued], excluded=[SESSION, continued])
        summaries = {entry['nativeId']: entry for entry in preview['entries']}
        self.assertEqual(set(summaries), {continued, active})
        self.assertTrue(summaries[continued]['path'].endswith(continued + '.jsonl'))
        # The Rust cold-preview reader requires the summary beside the index entry.
        self.assertEqual(summaries[continued]['summary']['title']['text'], 'continued conversation')
        indexed = self.read(records, 'index', other_sessions=other_sessions)
        self.assertEqual({entry['nativeId'] for entry in indexed['entries']}, set(summaries))

    def test_turn_settings_follow_native_user_and_response_records(self):
        records = [
            message('u1', None, 'first', permissionMode='default'),
            dict(uuid='a1', parentUuid='u1', type='assistant', effort='high',
                 message=dict(model='first-model', content='first reply', stop_reason='end_turn')),
            message('u2', 'a1', 'second'),
            dict(uuid='a2', parentUuid='u2', type='assistant',
                 message=dict(model='second-model', content='second reply', stop_reason='end_turn')),
        ]
        settings = {msg['id']: msg['turn_settings']
                    for msg in self.read(records)['history']['messages'] if msg['role'] == 'user'}
        self.assertEqual(settings, {
            'u1': {'model': 'first-model', 'effort': 'high', 'permissionMode': 'default'},
            'u2': {'model': 'second-model'},
        })

    def test_context_model_and_prompt_cache_follow_main_responses(self):
        def reply(id, parent, model, minute, *, read=0, five=0, hour=0, response=None, **extra):
            return dict(uuid=id, parentUuid=parent, type='assistant',
                        timestamp=f'2026-01-01T00:{minute:02d}:00Z', **extra,
                        message=dict(id=response or id, model=model, content='answer',
                                     stop_reason='end_turn', usage=dict(input_tokens=10,
                                         output_tokens=4, cache_read_input_tokens=read,
                                         cache_creation_input_tokens=five+hour,
                                         cache_creation=dict(ephemeral_5m_input_tokens=five,
                                                             ephemeral_1h_input_tokens=hour))))
        model = 'claude-sonnet-4-5-20250929'
        records = [message('u', None, 'prompt'),
                   reply('a', 'u', model, 1, five=10, hour=20, response='r'),
                   reply('a2', 'a', model, 2, five=10, hour=20, response='r'),
                   reply('child', 'a2', 'child-model', 3, hour=10, isSidechain=True),
                   message('u2', 'a2', 'prompt'),
                   reply('b', 'u2', model, 4, read=20)]
        def usages(records):
            return [m['turn_usage'] for m in self.read(records)['history']['messages']
                    if 'turn_usage' in m]
        del records[2]['message']['usage']['cache_creation']
        first, second = usages(records)
        self.assertEqual(first['cacheWriteTokens'], 30)
        self.assertEqual(second['contextModel'], model)
        self.assertEqual(first['promptCache']['ttlSeconds'], 300)
        self.assertEqual(second['promptCache'], dict(ttlSeconds=300, expiresAtUnixMs=1767226140000))
        reset = dict(uuid='compact', parentUuid='b', type='system', subtype='compact_boundary',
                     compactMetadata=dict(postTokens=12, trigger='manual'))
        compacted = usages(records + [reset, message('summary', 'compact', 'summary', isCompactSummary=True)])
        self.assertEqual(compacted[-1]['contextTokens'], 12)
        self.assertIsNone(compacted[-1].get('promptCache'))
        switched = usages(records + [reply('c', 'b', 'other-model', 5, read=20)])
        self.assertEqual(switched[-1]['contextModel'], 'other-model')
        self.assertIsNone(switched[-1].get('promptCache'))
        hour = usages(records[:1] + [reply('hour', 'u', model, 1, hour=10)])
        self.assertEqual(hour[-1]['promptCache']['ttlSeconds'], 3600)

    def test_settled_usage_uses_a_complete_prompt_in_the_native_tail(self):
        records = [
            message('older', None, 'earlier prompt'),
            dict(type='progress', data='x' * 4096),
            message('current', 'older', 'prompt'),
            dict(uuid='reply', parentUuid='current', type='assistant', message=dict(
                id='response', model='synthetic', content='answer', stop_reason='end_turn', usage=dict(
                    input_tokens=10, output_tokens=4, cache_read_input_tokens=2, cache_creation_input_tokens=0))),
        ]
        usage = self.read(records, 'turn_usage', anchorId='current', tailBytes=1024)['usage']
        self.assertEqual(usage['outputTokens'], 4)
        self.assertEqual(usage, self.read(records)['history']['messages'][-2]['turn_usage'])
        self.assertIsNone(self.read(records, 'turn_usage', anchorId='older', tailBytes=1024)['usage'])
        del records[-1]['message']['stop_reason']
        self.assertIsNone(self.read(records, 'turn_usage', anchorId='current', tailBytes=1024)['usage'])

    def test_api_failure_preserves_login_reason_after_task_notification(self):
        records = [message('u', None, 'question'),
                   dict(uuid='a', parentUuid='u', type='assistant', message=dict(content='answer', stop_reason='end_turn')),
                   message('notification', 'a', '<task-notification><task-id>job</task-id><status>completed</status><summary>done</summary></task-notification>',
                           origin=dict(kind='task-notification'), promptSource='system'),
                   dict(uuid='error', parentUuid='notification', type='assistant', isApiErrorMessage=True,
                        error='authentication_failed', message=dict(content=[dict(type='text', text='Login expired · Please run /login')], stop_reason='stop_sequence')),
                   dict(uuid='duration', parentUuid='error', type='system', subtype='turn_duration', durationMs=2356)]
        history = self.read(records)['history']
        self.assertEqual(history['messages'][-1]['role'], 'system')
        self.assertEqual(history['messages'][-1]['blocks'], [
            dict(kind='runtimeFailure', detail='Login expired · Please run /login\nClaude Code 错误类型：authentication_failed', retry=None)])
        execution = history['executions']['records'][-1]
        self.assertEqual(execution['outcome'], 'failed')
        self.assertIn('error', execution['message_ids'])
        records[-2]['message']['content'] = []
        records[-2].pop('error')
        self.assertEqual(self.read(records)['history']['messages'][-1]['blocks'], [
            dict(kind='runtimeFailure', detail='Claude Code 执行失败（上游未提供错误详情）。', retry=None)])

    def test_api_failure_recovery_belongs_to_its_execution(self):
        records = [message('u', None, 'question'),
                   dict(uuid='error', parentUuid='u', type='assistant', isApiErrorMessage=True,
                        error='authentication_failed', message=dict(content=[], stop_reason='stop_sequence'))]
        recovered = records + [dict(uuid='answer', parentUuid='error', type='assistant',
                                    message=dict(content='recovered', stop_reason='end_turn'))]
        history = self.read(recovered)['history']
        self.assertEqual(history['messages'][1]['blocks'][0]['retry'], dict(kind='recovered'))
        self.assertEqual(history['executions']['records'][-1]['outcome'], 'completed')
        new_turn = records + [message('u2', 'error', 'next question'),
                              dict(uuid='answer', parentUuid='u2', type='assistant',
                                   message=dict(content='new answer', stop_reason='end_turn'))]
        history = self.read(new_turn)['history']
        self.assertIsNone(history['messages'][1]['blocks'][0]['retry'])
        self.assertEqual([e['outcome'] for e in history['executions']['records']], ['failed', 'completed'])

    def test_compaction_keeps_transcript_but_exports_only_effective_context(self):
        records = [message('u1', None, 'original question'), message('a1', 'u1', 'original answer', 'assistant'),
                   dict(uuid='b1', parentUuid=None, logicalParentUuid='a1', type='system', subtype='compact_boundary'),
                   message('s1', 'b1', 'summary one', isCompactSummary=True, isVisibleInTranscriptOnly=True),
                   message('u2', 's1', 'next question'), message('a2', 'u2', 'next answer', 'assistant'),
                   dict(uuid='b2', parentUuid=None, logicalParentUuid='a2', type='system', subtype='compact_boundary'),
                   message('s2', 'b2', 'summary two', isCompactSummary=True), message('u3', 's2', 'last question')]
        history = self.read(records)['history']
        self.assertEqual([m['id'] for m in history['messages']], ['u1', 'a1', 'b1', 'u2', 'a2', 'b2', 'u3'])
        self.assertEqual(history['title']['text'], 'original question')
        self.assertEqual([e['message_ids'][0] for e in history['executions']['records']], ['u1', 'u2', 'u3'])
        context = self.read(records, 'export_context')['messages']
        self.assertEqual([m['content'][0]['text'] for m in context], ['summary two', 'last question'])

    def test_compact_summary_is_detail_of_boundary_never_a_user_turn(self):
        records = [message('u', None, 'question'),
                   dict(uuid='b', parentUuid=None, logicalParentUuid='u', type='system', subtype='compact_boundary'),
                   message('s', 'b', 'native summary', isCompactSummary=True, isVisibleInTranscriptOnly=True)]
        history = self.read(records)['history']
        self.assertEqual([m['id'] for m in history['messages']], ['u', 'b'])
        self.assertEqual(history['messages'][-1]['blocks'], [dict(kind='contextCompaction', text='上下文已压缩\n\nnative summary')])
        self.assertEqual(len(history['executions']['records']), 1)

    def test_safety_meta_is_visible_and_not_a_new_turn_or_cancelled_success(self):
        records = [message('u', None, 'question', promptId='prompt', promptSource='human'),
                   message('a', 'u', 'partial', 'assistant'),
                   message('s', 'a', 'synthetic safety stop reason', isMeta=True, refusedMessageId='msg_refused', promptId='prompt'),
                   message('i', 's', [dict(type='text', text='[Request interrupted by user]')], promptId='prompt')]
        history = self.read(records)['history']
        self.assertEqual([m['id'] for m in history['messages']], ['u', 'a', 's'])
        self.assertEqual(history['messages'][-1]['role'], 'system')
        self.assertIn('synthetic safety stop reason', str(history['messages'][-1]['blocks']))
        self.assertEqual(history['executions']['records'][0]['outcome'], 'failed')
        self.assertEqual(len(history['executions']['records']), 1)
        shown = self.read(records)['summary']['contentVersion']
        listed = self.read(records, 'summaries', nativeIds=[SESSION])['sessions'][0]['contentVersion']
        self.assertEqual(shown, listed)
        self.assertEqual((shown['messageId'], shown['sequence']), ('s', 3))
        records.append(dict(uuid='a2', parentUuid='i', type='assistant', message=dict(content='safe answer', stop_reason='end_turn')))
        self.assertEqual(self.read(records)['history']['executions']['records'][0]['outcome'], 'completed')

    def test_branch_excludes_abandoned_messages(self):
        records = [message('u1', None, 'question'), message('a1', 'u1', 'answer', 'assistant'),
                   message('abandoned', 'a1', 'old branch'), message('replacement', 'a1', 'new branch'),
                   dict(uuid='b', parentUuid=None, logicalParentUuid='replacement', type='system', subtype='compact_boundary'),
                   message('s', 'b', 'summary', isCompactSummary=True)]
        self.assertEqual([m['id'] for m in self.read(records)['history']['messages']], ['u1', 'a1', 'replacement', 'b'])

    def test_retained_order_repairs_replayed_parent_links(self):
        records = [message('u', None, 'question'), message('a', 'u', 'answer', 'assistant'),
                   message('u2', 'a', 'next question'), message('a2', 'u2', 'next answer', 'assistant'),
                   dict(uuid='hook', parentUuid='a', type='system', subtype='stop_hook_summary'),
                   dict(uuid='b', parentUuid=None, logicalParentUuid='hook', type='system', subtype='compact_boundary',
                        compactMetadata=dict(preservedMessages=dict(allUuids=['u2', 'a2', 'hook']))),
                   message('s', 'b', 'summary', isCompactSummary=True)]
        self.assertEqual([m['id'] for m in self.read(records)['history']['messages']], ['u', 'a', 'u2', 'a2', 'b'])

    def test_compaction_updates_context_without_billing_summary_as_a_turn(self):
        records = [message('u', None, 'question'),
                   dict(uuid='a', parentUuid='u', type='assistant', message=dict(id='reply', model='test', content='answer', usage=dict(input_tokens=100, output_tokens=20, cache_read_input_tokens=0, cache_creation_input_tokens=0))),
                   dict(uuid='b', parentUuid=None, logicalParentUuid='a', type='system', subtype='compact_boundary', compactMetadata=dict(postTokens=15)),
                   message('s', 'b', 'summary', isCompactSummary=True)]
        usage = self.read(records)['history']['messages'][0]['turn_usage']
        self.assertEqual(usage['contextTokens'], 15)
        self.assertEqual(usage['inputTokens'], 100)
        self.assertEqual(usage['outputTokens'], 20)

    def test_missing_pre_compact_history_keeps_available_messages(self):
        records = [dict(uuid='b', parentUuid=None, logicalParentUuid='missing', type='system', subtype='compact_boundary'),
                   message('s', 'b', 'summary', isCompactSummary=True), message('u', 's', 'question')]
        self.assertEqual([m['id'] for m in self.read(records)['history']['messages']], ['b', 'u'])

    def test_two_auto_compactions_keep_execution_order_and_manual_is_separate(self):
        records = [message('u', None, 'question'), message('a1', 'u', 'working', 'assistant')]
        for index, parent in [(1, 'a1'), (2, 'a2')]:
            records.extend([
                dict(uuid=f'b{index}', parentUuid=None, logicalParentUuid=parent,
                     type='system', subtype='compact_boundary', compactMetadata=dict(trigger='auto')),
                message(f's{index}', f'b{index}', f'summary {index}', isCompactSummary=True),
                message(f'a{index + 1}', f's{index}', 'more work' if index == 1 else 'final answer', 'assistant')])
        records.extend([
            dict(uuid='manual', parentUuid=None, logicalParentUuid='a3', type='system',
                 subtype='compact_boundary', compactMetadata=dict(trigger='manual')),
            message('sm', 'manual', 'manual summary', isCompactSummary=True),
            message('u2', 'sm', 'next turn'), message('a4', 'u2', 'next answer', 'assistant')])
        history = self.read(records)['history']
        self.assertEqual([m['id'] for m in history['messages']],
                         ['u', 'a1', 'b1', 'a2', 'b2', 'a3', 'manual', 'u2', 'a4'])
        executions = history['executions']['records']
        self.assertEqual(executions[0]['message_ids'], ['u', 'a1', 'b1', 'a2', 'b2', 'a3'])
        self.assertEqual(executions[1]['kind'], 'ContextMaintenance')
        self.assertEqual(executions[1]['message_ids'], ['manual'])
        self.assertEqual(executions[2]['message_ids'], ['u2', 'a4'])

    def test_parallel_result_siblings_complete_their_original_rows(self):
        records = [message('u', None, 'question')]
        for index in (1, 2):
            records.append(dict(uuid=f'a{index}', parentUuid='u' if index == 1 else 'a1',
                                type='assistant', message=dict(id='api-batch', content=[
                                    dict(type='tool_use', id=f't{index}', name='Read', input={})])))
        for index in (1, 2):
            records.append(message(f'r{index}', f'a{index}', [
                dict(type='tool_result', tool_use_id=f't{index}', content=f'result {index}')]))
        records.append(message('answer', 'r2', 'answer', 'assistant'))
        history = self.read(records)['history']
        self.assertEqual([m['id'] for m in history['messages']], ['u', 'a1', 'a2', 'answer'])
        tools = [b for m in history['messages'] for b in m['blocks'] if b['kind'] == 'tool']
        self.assertEqual([(b['tool_id'], b['state'], b['output']) for b in tools],
                         [('t1', 'completed', 'result 1'), ('t2', 'completed', 'result 2')])

    def test_tool_results_describe_screenshots_instead_of_carrying_their_base64(self):
        for case in json.loads((RESOURCES / 'claude_tool_output.json').read_text()):
            history = self.read([
                message('u', None, 'question'),
                message('a', 'u', [dict(type='tool_use', id='t', name='Shot', input={})], 'assistant'),
                message('r', 'a', [dict(type='tool_result', tool_use_id='t', content=case['content'])]),
            ])['history']
            tools = [b for m in history['messages'] for b in m['blocks'] if b['kind'] == 'tool']
            self.assertEqual([b['output'] for b in tools], [case['output']])


if __name__ == '__main__':
    unittest.main()
