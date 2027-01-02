"""Exercise both real composer delivery paths against two isolated applications."""

import json
import os
import plistlib
import shutil
import signal
import socket
import subprocess
import time
import uuid

from build_source import digest
from macos_identity import prepare_development_home, validate_bundle, worktree_scope
from macos_slots import BUNDLE_IDS


def exercise_remote(app, root, state, out, host, fixture, wait, host_ui, host_shot):
    controller_state = root / 'controller'
    host_context = validate_bundle(app, purpose='development')
    # Separate the controller's OS preferences and URL identity as well as its
    # Velune database. Both copies contain the same compiled application code.
    controller_app = root / 'Controller CI.app'
    subprocess.run(['ditto', str(app), str(controller_app)], check=True)
    info_path = controller_app / 'Contents/Info.plist'
    info = plistlib.loads(info_path.read_bytes())
    bundle_id = next(value for value in BUNDLE_IDS if value != host_context['bundleIdentifier'])
    scope = worktree_scope(controller_state)
    info.update(
        CFBundleIdentifier=bundle_id,
        CFBundleName='Velune Controller CI',
        CFBundleDisplayName='Velune Controller CI',
        VeluneExecutionContext={**host_context, 'bundleIdentifier': bundle_id, 'scope': scope},
        CFBundleURLTypes=[
            {'CFBundleURLName': bundle_id + '.conversation', 'CFBundleURLSchemes': ['velune-dev-' + scope]}
        ],
    )
    info_path.write_bytes(plistlib.dumps(info))
    executable = controller_app / 'Contents/MacOS/VeluneDev'
    assert digest(executable) == digest(app / 'Contents/MacOS/VeluneDev')
    assert digest(controller_app / 'Contents/Frameworks/libvelune_bindings.dylib') == digest(
        app / 'Contents/Frameworks/libvelune_bindings.dylib'
    )
    subprocess.run(['/usr/bin/codesign', '--force', '--timestamp=none', '--sign', '-', str(controller_app)], check=True)
    validate_bundle(controller_app, purpose='development')
    prepare_development_home(controller_state, scope)
    controller_home = controller_state / 'harness-user'
    controller_home.mkdir()
    env = {key: os.environ[key] for key in ('PATH', 'LANG', 'LC_ALL') if key in os.environ}
    env.update(
        HOME=str(controller_home),
        CFFIXED_USER_HOME=str(controller_home),
        VELUNE_HOME=str(controller_state),
        CODEX_HOME=str(controller_home / '.codex'),
    )
    controller = None
    proof = out / 'remote-proof.jsonl'

    def record(stage, **details):
        row = {'stage': stage, **details}
        with proof.open('a') as file:
            file.write(json.dumps(row, ensure_ascii=False) + '\n')
        print(json.dumps(row, ensure_ascii=False), flush=True)

    def rpc(directory, command, **params):
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(65)
            client.connect(str(directory / 'remote/cli/control.sock'))
            client.sendall((json.dumps({'command': command, **params}) + '\n').encode())
            response = json.loads(client.makefile('rb').readline())
        if not response['ok']:
            raise RuntimeError(f'local control {command} failed: {response}')
        return response['result']

    def status(directory):
        try:
            return rpc(directory, 'status')
        except (OSError, ValueError):
            return None

    def ui(*args):
        return subprocess.run([str(out / 'ui'), str(controller.pid), *args], text=True, capture_output=True)

    def shot(name):
        subprocess.run(['screencapture', '-x', str(out / (name + '.png'))], check=True)
        (out / (name + '.ax.txt')).write_text(ui('dump').stdout)

    def permit_network():
        panel = out / 'remote-network-check.png'
        subprocess.run(['screencapture', '-x', str(panel)], check=True)
        result = subprocess.run(
            [str(out / 'ui'), 'front', 'allow-network-screenshot', str(panel)], text=True, capture_output=True
        )
        with (out / 'controller-permission.log').open('a') as log:
            log.write(result.stdout + result.stderr + '\n')
        if result.returncode == 0:
            shutil.copyfile(panel, out / 'remote-network-permission.png')
            time.sleep(2)
            shot('remote-network-approved')

    def fixture_command(cmd):
        fixture.stdin.write(json.dumps({'cmd': cmd}) + '\n')
        fixture.stdin.flush()

    def request_matches(text):
        matches = []
        path = root / 'requests.jsonl'
        if not path.exists():
            return matches
        for line in path.read_text().splitlines():
            try:
                body = json.loads(line)['body']
            except json.JSONDecodeError:
                # The provider may be appending its current request.
                continue
            users = [item for item in body.get('input', []) if item.get('role') == 'user']
            if not users:
                continue
            payload = ''.join(c.get('text', '') for c in users[-1].get('content', []) if isinstance(c, dict))
            if payload == text:
                matches.append({'model': body.get('model'), 'reasoning': body.get('reasoning'), 'message': users[-1]})
        return matches

    outbox_path = controller_state / 'remote/remote-state.json.outbox'

    def outbox():
        try:
            return json.loads(outbox_path.read_text())
        except FileNotFoundError:
            return []

    stopped = False
    try:
        # Create a Velune-owned target through its real composer so remote
        # delivery can be tested even if external takeover is unavailable.
        seed = 'CI_REMOTE_SEED_' + uuid.uuid4().hex[:12]
        host_ui('activate').check_returncode()
        time.sleep(1)
        host_ui('escape')
        host_shot('remote-host-before-new')
        create = host_ui('left', 'conversation-new-conversation')
        (out / 'remote-host-new-click.txt').write_text(create.stdout)
        create.check_returncode()
        time.sleep(2)
        host_shot('remote-host-new')
        wait(lambda: 'AXWindow\tNew Conversation\t' in host_ui('dump').stdout, 15)
        host_ui('input', 'Message').check_returncode()
        host_ui('paste', seed).check_returncode()
        time.sleep(1)
        host_shot('remote-host-seed-draft')
        host_ui('left', 'composer-submit').check_returncode()
        wait(lambda: request_matches(seed), 60)
        time.sleep(4)
        host_shot('remote-host-seed-sent')
        record('host-seed', text=seed, requests=request_matches(seed))
        wait(
            lambda: any(seed in line and 'session-list-row' in line for line in host_ui('dump').stdout.splitlines()), 30
        )
        record(
            'controller-bundle',
            host_bundle=host_context['bundleIdentifier'],
            controller_bundle=bundle_id,
            source_executableSHA256=digest(app / 'Contents/MacOS/VeluneDev'),
            source_bindingsSHA256=digest(app / 'Contents/Frameworks/libvelune_bindings.dylib'),
        )
        controller = subprocess.Popen(
            [str(executable), '-AppleLanguages', '(en)'],
            env=env,
            stdout=(out / 'controller.log').open('w'),
            stderr=subprocess.STDOUT,
        )
        host_state = wait(lambda: status(state), 30)
        record('host-endpoint', status=host_state)

        def controller_ready():
            if controller.poll() is not None:
                raise RuntimeError(
                    f'controller exited {controller.returncode}: ' + (out / 'controller.log').read_text()
                )
            permit_network()
            return status(controller_state)

        controller_initial = wait(controller_ready, 45)
        record('controller-endpoint', status=controller_initial)
        host_id = host_state['device_id']
        controller_id = controller_initial['device_id']
        assert host_id != controller_id
        offer = rpc(state, 'invite')['invitation']
        rpc(controller_state, 'begin', invitation=offer)
        pairing = wait(
            lambda: next(
                (
                    p
                    for p in status(state)['incoming_pairings']
                    if p['peer_id'] == controller_id and p['phase'] == 'awaitingApproval'
                ),
                None,
            ),
            60,
        )
        rpc(state, 'approve', attempt=pairing['attempt_id'], peer=controller_id, code=pairing['verification_code'])
        contact = wait(
            lambda: next(
                (c for c in status(controller_state)['contacts'] if c['peer_id'] == host_id and c['hosts_sessions']),
                None,
            ),
            60,
        )
        record('paired', host_id=host_id, controller_id=controller_id, hosts_sessions=contact['hosts_sessions'])

        def connection():
            current = status(controller_state)
            if current:
                return next((c for c in current['controllers'] if c['peer_id'] == host_id), None)

        def connected():
            c = connection()
            return c if c and c['phase'] == 'connected' else None

        rpc(controller_state, 'connect', peer=host_id)
        wait(connected, 65)
        ui('activate').check_returncode()
        try:
            wait(lambda: seed in ui('dump').stdout, 45)
        except TimeoutError:
            shot('remote-target-missing')
            raise
        click = ui('row', seed)
        (out / 'remote-target-click.txt').write_text(click.stdout)
        click.check_returncode()
        time.sleep(2)
        shot('remote-target-clicked')
        # The table's genuine keyboard command also opens the selected row.
        # This avoids treating a selection-only synthesized click as an open.
        if f'AXWindow\t{seed}\t' not in ui('dump').stdout:
            ui('open-selected').check_returncode()
            time.sleep(2)
            shot('remote-target-key-open')

        def target_open():
            permit_network()
            tree = ui('dump').stdout
            return (
                f'AXWindow\t{seed}\t' in tree
                and 'fixture reply: queued message completed' in tree
                and 'Opening the target conversation' not in tree
            )

        try:
            wait(target_open, 45)
        except TimeoutError:
            shot('remote-target-still-opening')
            raise
        shot('remote-connected')
        record('remote-target-open', status=wait(connected, 30))

        def prepare_draft(text):
            ui('input', 'Message').check_returncode()
            ui('paste', text).check_returncode()
            time.sleep(1)

        def ready_to_submit(wanted):
            tree = ui('dump').stdout
            button = next((line.split('\t') for line in tree.splitlines() if '\tcomposer-submit\t' in line), None)
            return button and button[6] in ('1', 'true', 'YES') and (not wanted or wanted.lower() in button[1].lower())

        def send(text, wanted, prepared=False):
            if not prepared:
                prepare_draft(text)
            wait(lambda: ready_to_submit(wanted), 15)
            shot('composer-' + text.split()[0])
            ui('left', 'composer-submit').check_returncode()

        def disconnect(tag):
            nonlocal stopped
            before = wait(connected, 30)
            record(tag + '-connected', status=before)
            os.kill(host.pid, signal.SIGSTOP)
            stopped = True

            def offline():
                c = connection()
                return c if c and c['phase'] not in ('connected', 'blocked') else None

            after = wait(offline, 100)
            process_state = subprocess.check_output(['ps', '-p', str(host.pid), '-o', 'state='], text=True).strip()
            assert process_state.startswith('T'), process_state
            record(
                tag + '-disconnected',
                status=after,
                host_process=process_state,
            )
            shot(tag + '-disconnected')

        def reconnect(tag):
            nonlocal stopped
            os.kill(host.pid, signal.SIGCONT)
            stopped = False
            c = wait(connected, 90)
            record(tag + '-reconnected', status=c)

        def deferred(text, expected, tag, prepared=False):
            assert not request_matches(text)
            send(text, 'Queue' if expected == 'editSendQueue' else None, prepared)
            item = wait(lambda: next((e for e in outbox() if text in json.dumps(e, ensure_ascii=False)), None), 15)
            assert item['command']['command'] == expected and item['phase'] in ('Waiting', 'Retrying'), item
            assert not request_matches(text)
            record(tag + '-outbox', entry=item)
            shot(tag + '-pending')
            return item

        def complete(text, item, tag):
            wait(lambda: request_matches(text), 90)
            wait(lambda: not any(e['id'] == item['id'] for e in outbox()), 90)
            time.sleep(5)
            matches = request_matches(text)
            assert len(matches) == 1, matches
            command = item['command']['parameters']
            params = command.get('operation', command)
            turn = params['turn']
            assert turn['text'] == text
            assert params.get('sourceRuntimeId', params.get('source_runtime_id')) == 'ci-codex'
            assert params.get('targetRuntimeId', params.get('target_runtime_id')) == 'ci-codex'
            assert matches[0]['model'] == 'gpt-6.1-sol'
            assert matches[0]['reasoning']['effort'] == (turn.get('effort') or 'low'), (turn, matches)

            # A paginated Codex history need not emit legacy rollout events.
            # Check the real loaded transcript as well as the provider and outbox.
            def occurrences():
                return sum(
                    len(fields) > 4 and fields[0] == 'AXTextArea' and fields[4] == text
                    for fields in (line.split('\t') for line in ui('dump').stdout.splitlines())
                )

            wait(occurrences, 30)
            assert occurrences() == 1
            record(
                tag + '-delivered',
                requests=matches,
                turn=turn,
                selection=params.get('selection'),
                transcript_occurrences=1,
                outbox_cleared=True,
            )
            shot(tag + '-delivered')

        nonce = uuid.uuid4().hex[:12]
        idle_text = f'CI_IDLE_{nonce} 完整文字 idle / 42'
        disconnect('send')
        item = deferred(idle_text, 'sendTurn', 'send')
        reconnect('send')
        complete(idle_text, item, 'send')
        fixture_command('block_enable')
        time.sleep(1)
        send('BLOCK_FOR_ACCEPTANCE', 'Send')
        wait(lambda: request_matches('BLOCK_FOR_ACCEPTANCE'), 60)
        # Verify the actual Queue action while the host's provider is blocked.
        busy_text = f'CI_QUEUE_{nonce} 完整文字 queue / 79'
        prepare_draft(busy_text)
        wait(lambda: ready_to_submit('Queue'), 30)
        shot('queue-busy-draft')
        disconnect('queue')
        item = deferred(busy_text, 'editSendQueue', 'queue', prepared=True)
        reconnect('queue')
        wait(lambda: not any(e['id'] == item['id'] for e in outbox()), 60)
        assert not request_matches(busy_text)
        record('queue-host-accepted', outbox_cleared=True, provider_requests=[])
        shot('queue-host-accepted')
        fixture_command('block_release')
        complete(busy_text, item, 'queue')
    finally:
        if stopped:
            os.kill(host.pid, signal.SIGCONT)
        fixture_command('block_release')
        if controller:
            (out / 'controller-files.txt').write_text(
                '\n'.join(str(p.relative_to(controller_state)) for p in controller_state.rglob('*'))
            )
            for path in controller_state.glob('logs/*.jsonl'):
                shutil.copyfile(path, out / ('controller-' + path.name))
            if controller.poll() is None:
                for label, directory in [('host', state), ('controller', controller_state)]:
                    try:
                        snapshot = status(directory)
                        (out / (label + '-final-status.json')).write_text(json.dumps(snapshot, indent=2))
                    except Exception as error:
                        (out / (label + '-status-error.txt')).write_text(str(error))
                shot('remote-final')
        if controller and controller.poll() is None:
            controller.terminate()
            try:
                controller.wait(timeout=10)
            except subprocess.TimeoutExpired:
                controller.kill()
                controller.wait()
