"""Real-menu control journey against an isolated Codex writer."""

import fcntl
import json
import os
import subprocess
import sys
import time
import urllib.parse
import uuid
from pathlib import Path

from build_source import digest
from macos_identity import validate_bundle


def run_session_control(app, output, receipt):
    if os.environ.get('GITHUB_ACTIONS') != 'true':
        raise RuntimeError('Session control requires an isolated GitHub macOS runner desktop')
    if receipt['offlineSandbox']:
        raise RuntimeError('Session control requires the runner desktop network permission dialog')
    context = validate_bundle(app, purpose='development')
    for key, path in (
        ('executableSHA256', app / 'Contents/MacOS' / context['executable']),
        ('bindingsSHA256', app / 'Contents/Frameworks/libvelune_bindings.dylib'),
    ):
        receipt[key] = digest(path)
    receipt['backgroundOnly'] = False
    scripts = Path(__file__).resolve().parent
    subprocess.run(['xcrun', 'swiftc', str(scripts / 'macos-session-control-ui.swift'), '-o', str(output / 'ui')], check=True)
    result = subprocess.run([sys.executable, '-B', str(scripts / 'check-macos-session-control.py'), str(output), str(app), receipt['check']])
    receipt['exitCode'] = result.returncode


def exercise_control(ready, home, out, proc, ui, shot, wait, app, scope):
    target = 'SOCKET-TARGET'
    other = 'FIXTURE-OTHER-SESSION'
    original_owner = ready['pid']
    proof = out / 'control-proof.jsonl'

    def lock(label):
        path = home / 'thread-writer-locks' / (ready['threads'][label] + '.lock')
        result = subprocess.run(['/usr/sbin/lsof', '-t', str(path)], capture_output=True, text=True)
        holders = sorted({int(line) for line in result.stdout.splitlines() if line.isdigit()})
        held = False
        if path.exists():
            with path.open('rb') as file:
                try:
                    fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    fcntl.flock(file, fcntl.LOCK_UN)
                except BlockingIOError:
                    held = True
        return {'label': label, 'exists': path.exists(), 'held': held, 'pids': holders}

    def checkpoint(name):
        sample = {
            'stage': name,
            'target': lock(target),
            'other': lock(other),
            'original_owner_alive': subprocess.run(
                ['ps', '-p', str(original_owner)], stdout=subprocess.DEVNULL
            ).returncode
            == 0,
        }
        with proof.open('a') as file:
            file.write(json.dumps(sample) + '\n')
        print(json.dumps(sample), flush=True)
        shot(name)
        return sample

    def visible_menu(tree, title):
        for line in tree.splitlines():
            cols = line.split('\t')
            if len(cols) >= 7 and cols[:2] == ['AXMenuItem', title] and cols[5] not in ('', '0.0,768.0'):
                return cols[6] in ('1', 'true', 'YES')
        return False

    def row_present(label):
        return any(label in line and 'session-list-row' in line for line in ui('dump').stdout.splitlines())

    def select(label, link=False):
        ui('escape')
        if link:
            query = urllib.parse.urlencode({'runtime': 'ci-codex', 'id': 'ci-codex:' + ready['threads'][label]})
            subprocess.run(['open', '-a', str(app), f'velune-dev-{scope}://conversation?{query}'], check=True)
        else:
            click = ui('row', label)
            (out / ('row-' + label + '-click.txt')).write_text(click.stdout)
            click.check_returncode()
        def opened():
            return any(line.startswith('AXWindow\t') and label in line for line in ui('dump').stdout.splitlines())
        if not link:
            try:
                wait(opened, 5)
            except TimeoutError:
                ui('open-selected').check_returncode()
        wait(opened, 40)

    def open_enabled(title):
        ui('escape')
        ui('menu', 'Conversations').check_returncode()
        time.sleep(0.7)
        return visible_menu(ui('dump').stdout, title)

    def automatic_menu(tag):
        start = time.monotonic()
        shot(tag + '-opened')
        try:
            wait(lambda: open_enabled('Take Over Conversation'), 30)
        except TimeoutError:
            shot(tag + '-missing')
            result = False
        else:
            shot(tag + '-automatic-menu')
            result = True
        ui('escape')
        with (out / 'automatic-menu.jsonl').open('a') as file:
            file.write(json.dumps({'stage': tag, 'available': result, 'elapsed': time.monotonic() - start}) + '\n')
        return result

    def filter_item(title, tag, hover=False):
        shot(tag)
        action = 'hover' if hover else 'item'
        result = ui(action, title)
        if result.returncode != 0:
            result = ui('screen-text', str(out / (tag + '.png')), title, action)
        (out / (tag + '-click.txt')).write_text(result.stdout)
        result.check_returncode()
        time.sleep(1)

    def command(title, tag):
        try:
            wait(lambda: open_enabled(title), 30)
        except TimeoutError as error:
            shot(tag + '-missing')
            raise RuntimeError('expected enabled real menu item: ' + title) from error
        shot(tag + '-menu')
        click = ui('item', title)
        (out / (tag + '-click.txt')).write_text(click.stdout)
        click.check_returncode()
        time.sleep(1)
        # Only process-level takeover can present a sheet. Never confirm that
        # destructive action in this session-level control test.
        if 'End Process and Take Over' in ui('dump').stdout:
            shot(tag + '-unexpected-process-sheet')
            raise RuntimeError('session-specific takeover unavailable; process confirmation shown')

    def taken(label):
        info = lock(label)
        return info['held'] and bool(info['pids']) and original_owner not in info['pids']

    ui('escape')
    before = checkpoint('takeover-lock-before-selection')
    assert before['target']['held'] and original_owner in before['target']['pids'], before
    assert before['other']['held'] and original_owner in before['other']['pids'], before
    shot('default-initiator-filter')
    assert not row_present(target) and not row_present(other), 'exec fixture unexpectedly visible with default Human filter'
    select(target, link=True)
    linked_automatic = automatic_menu('linked-target')
    ui('left', 'conversation-list-filter').check_returncode()
    time.sleep(1)
    filter_item('Started By', 'initiator-filter', hover=True)
    filter_item('All', 'initiator-options')
    wait(lambda: row_present(target) and row_present(other), 45)
    shot('all-initiators-rows')
    select(other)
    other_automatic = automatic_menu('row-other')
    select(target)
    row_automatic = automatic_menu('row-target')
    shot('takeover-before')
    if not row_automatic:
        # Diagnostic only. A manual refresh never satisfies the automatic check.
        ui('left', 'conversation-toolbar-reload').check_returncode()
        time.sleep(4)
        shot('takeover-after-refresh')
    command('Take Over Conversation', 'takeover')
    wait(lambda: taken(target), 30)
    after = checkpoint('takeover-after')
    assert after['original_owner_alive'] and after['other'] == before['other'], after
    assert 'Controlled by Codex' not in ui('dump').stdout
    message = 'CI_TAKEOVER_SEND_' + uuid.uuid4().hex[:12]
    ui('input', 'Message').check_returncode()
    ui('paste', message).check_returncode()
    time.sleep(1)
    shot('takeover-ready-to-send')
    assert any(
        line.startswith('AXButton\tSend\t') and '\tcomposer-submit\t' in line and line.split('\t')[6] == '1'
        for line in ui('dump').stdout.splitlines()
    )
    ui('left', 'composer-submit').check_returncode()
    requests = home.parents[2] / 'requests.jsonl'

    def sent():
        matches = []
        for line in requests.read_text().splitlines():
            body = json.loads(line)['body']
            users = [i for i in body.get('input', []) if i.get('role') == 'user']
            if users and any(c.get('text') == message for c in users[-1].get('content', [])):
                matches.append(body.get('model'))
        return matches

    wait(sent, 45)
    assert sent() == ['gpt-6.1-sol']
    time.sleep(3)
    shot('takeover-send-completed')

    select(other, link=True)
    command('Take Over Conversation', 'takeover-other')
    wait(lambda: taken(other), 30)
    select(target, link=True)
    before = checkpoint('release-before')
    assert before['target']['held'] and before['other']['held'], before
    command('Release Control', 'release')
    wait(lambda: not lock(target)['held'] and not lock(target)['pids'], 30)
    after = checkpoint('release-after')
    assert after['other'] == before['other'], after
    # The product's read-only state exposes the Resume in Velune menu item.
    ui('menu', 'Conversations').check_returncode()
    time.sleep(1)
    shot('release-readonly-menu')
    assert visible_menu(ui('dump').stdout, 'Resume in Velune')
    ui('escape')

    assert linked_automatic and other_automatic and row_automatic, 'takeover menu required manual refresh or a second selection'
