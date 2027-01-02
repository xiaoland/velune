DETACHED_IDLE_SECONDS = CLAUDE_WAKEUP_POLICY["idle_seconds"]
DETACHED_LINE_BYTES = 128 * 1024 * 1024
DETACHED_REPLAY_BYTES = 192 * 1024 * 1024
DETACHED_STDOUT_BYTES = 128 * 1024 * 1024
DETACHED_RETENTION_SECONDS = 120
DETACHED_FLUSH_IDLE_SECONDS = 5
DETACHED_CHUNK = 64 * 1024


def claude_other_owner(config, session_id, own_pid):
    try:
        entries = os.scandir(os.path.join(config, "sessions"))
    except OSError:
        return False
    with entries:
        for entry in entries:
            try:
                if not entry.name.endswith(".json") or not entry.name[:-5].isdigit():
                    continue
                pid = int(entry.name[:-5])
                if pid == own_pid:
                    continue
                with open(entry.path, "rb") as file:
                    record = json.loads(file.read(64 * 1024))
                if record.get("pid") != pid or record.get("sessionId") != session_id:
                    continue
                with open(f"/proc/{pid}/stat") as file:
                    start = file.read().rsplit(")", 1)[1].split()[19]
                if record.get("procStart") == start:
                    return True
            except (OSError, ValueError, IndexError, AttributeError):
                continue
    return False


def detached_status(status, cursor=0, head=0, meta=None):
    result = dict(meta or {})
    result.update(status=status, cursor=cursor, head=head, owned=meta is not None)
    if meta is None:
        result.update(state="missing", exit_code=None, guest_id=None)
    return result


def json_record(value):
    return json.dumps(value, separators=(",", ":")).encode("ascii") + b"\n"


def replace_private(path, records):
    with tempfile.NamedTemporaryFile(prefix=".velune-", dir=".", delete=False) as file:
        name = file.name
        try:
            file.writelines(records)
            file.flush()
            os.replace(name, path)
        finally:
            if os.path.exists(name):
                os.unlink(name)


def read_meta():
    with open("meta.json", encoding="utf-8", opener=private_file) as file:
        return json.load(file)


def private_directory(path):
    os.makedirs(path, mode=0o700, exist_ok=True)
    private_directory_existing(path)


def detached_identity(request):
    identifier = request["id"]
    if not isinstance(identifier, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", identifier):
        raise ValueError("invalid detached id")
    identity = {key: request[key] for key in ("generation", "session_id")}
    for value in identity.values():
        if not isinstance(value, str) or not 0 < len(value) <= 512 or not value.isprintable():
            raise ValueError("invalid detached identity")
    cursor = request.get("cursor", 0)
    if type(cursor) is not int or not 0 <= cursor < 2**64:
        raise ValueError("invalid detached cursor")
    return identifier, identity, cursor


def open_directory(path):
    return os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)


def prune_detached(keep):
    for item in os.scandir("."):
        if item.name == keep or not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", item.name):
            continue
        if not item.is_dir(follow_symlinks=False):
            continue
        try:
            record_fd = open_directory(item.name)
        except (FileNotFoundError, NotADirectoryError):
            continue
        try:
            try:
                fcntl.flock(record_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                continue
            try:
                with open(os.path.join(item.name, "meta.json"), encoding="utf-8",
                          opener=private_file) as file:
                    metadata = json.load(file)
            except (OSError, ValueError):
                continue
            if (not isinstance(metadata, dict) or metadata.get("handle_id") != item.name
                    or metadata.get("state") != "exited"):
                continue
            exited_at = metadata.get("exited_at")
            if (type(exited_at) in (int, float) and exited_at > 0
                    and time.time() - exited_at >= DETACHED_RETENTION_SECONDS):
                shutil.rmtree(item.name)
        finally:
            os.close(record_fd)


def guard_harness(request, control, boot_fd, record_fd,
                  child_input, child_output, child_error):
    os.close(boot_fd)
    os.close(record_fd)
    signal.signal(signal.SIGHUP, lambda *_: None)
    signal.signal(signal.SIGTERM, lambda *_: None)
    child = None
    try:
        environment, cwd = launch_options(request)
        environment["CLAUDE_CODE_BG_TASKS_REPORT_RUNNING"] = "0"
        child = subprocess.Popen(request["argv"], env=environment, cwd=cwd,
                                 stdin=child_input, stdout=child_output, stderr=child_error,
                                 start_new_session=True)
        for fd in (child_input, child_output, child_error):
            os.close(fd)
        if os.getpgid(child.pid) != child.pid:
            raise RuntimeError("detached harness does not own its process group")
        control.sendall(str(child.pid).encode("ascii") + b"\n")
        while not child_exited(child):
            ready, _, _ = select.select([control], [], [], 0.05)
            if ready:
                break
    finally:
        if child is not None:
            terminate_group(child)
            try:
                control.sendall(str(child.returncode).encode("ascii") + b"\n")
            except BrokenPipeError:
                pass


def start_guard(request, boot_fd, record_fd):
    prefix = memoryview(base64.b64decode(request.pop("stdin_prefix", ""), validate=True))
    supervisor, guard = socket.socketpair()
    input_read, input_write = os.pipe()
    output_read, output_write = os.pipe()
    error_read, error_write = os.pipe()
    pid = os.fork()
    if pid == 0:
        del prefix
        supervisor.close()
        for fd in (input_write, output_read, error_read):
            os.close(fd)
        try:
            guard_harness(request, guard, boot_fd, record_fd,
                          input_read, output_write, error_write)
        finally:
            os._exit(0)
    guard.close()
    for fd in (input_read, output_write, error_write):
        os.close(fd)
    supervisor.settimeout(5)
    ready = bytearray()
    while len(ready) < 24:
        byte = supervisor.recv(1)
        if not byte or byte == b"\n":
            break
        ready.extend(byte)
    if byte != b"\n" or not ready.isdigit():
        supervisor.close()
        os.waitpid(pid, 0)
        raise RuntimeError("detached harness failed to start")
    # Private startup input goes straight to the child, before any peer
    # connects. It must never enter the reconnectable protocol transcript.
    try:
        while prefix:
            prefix = prefix[os.write(input_write, prefix):]
    except BaseException:
        supervisor.close()
        os.waitpid(pid, 0)
        raise
    supervisor.setblocking(False)
    for fd in (input_write, output_read, error_read):
        os.set_blocking(fd, False)
    return pid, int(ready), supervisor, input_write, {output_read: "stdout", error_read: "stderr"}


def supports_task_followup(version):
    match = re.fullmatch(r"([0-9]{1,9})\.([0-9]{1,9})\.([0-9]{1,9})(-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", version)
    if match is None:
        return False
    core = tuple(map(int, match.groups()[:3]))
    minimum = (2, 1, 327)
    return core > minimum or (core == minimum and match.group(4) is None)


class DetachedSupervisor:
    def __init__(self, listener, meta, guard, child_input, outputs, idle_timeout, config):
        self.listener = listener
        self.meta = meta
        self.idle_timeout = idle_timeout
        self.config = config
        self.next_owner_check = time.monotonic()
        self.guard = guard
        self.child_input = child_input
        self.outputs = outputs
        self.pending = {}
        self.client = None
        self.cursor = 0
        self.head = 0
        self.replay = []
        self.replay_bytes = 0
        self.outgoing = b""
        self.input_buffer = bytearray()
        self.input_ready = False
        self.writing = b""
        self.written = 0
        self.stdout_line = bytearray()
        self.skip_stdout_line = False
        self.session_state = "idle"
        self.background = {}
        self.background_followup_capable = False
        self.background_runs = set()
        self.pending_task_notifications = {}
        self.unscoped_result = False
        self.stop_requests = {}
        self.work_probe_capable = False
        self.scheduled_work = False
        self.unreported_work = False
        self.work_probe_deadline = None
        self.work_probe_seq = 0
        self.work_probe_fresh = False
        self.controls = set()
        self.host_requests = {}
        self.inputs = set()
        self.last_activity = time.monotonic()
        self.grace_deadline = None
        self.stdout_log = open("stdout.jsonl", "ab", buffering=0, opener=private_file)
        self.stdout_size = 0
        self.guard_status = bytearray()
        self.exit_code = None
        self.finished_at = None
        self.last_write = time.monotonic()
        self.stopping = None

    def status(self, status, cursor=None):
        return json_record(detached_status(status, self.head if cursor is None else cursor,
                                          self.head, self.meta))

    def append(self, stream, data):
        if "terminal_reason" in self.meta:
            return
        record = json_record({"cursor": self.head + 1, "stream": stream,
                              "data": base64.b64encode(data).decode("ascii")})
        if self.replay_bytes + len(record) > DETACHED_REPLAY_BYTES:
            self.meta["terminal_reason"] = "replay_limit"
            self.guard.shutdown(socket.SHUT_WR)
            return
        self.head += 1
        self.replay.append(record)
        self.replay_bytes += len(record)

    def stdout_record(self, record):
        try:
            value = json.loads(record)
        except (ValueError, UnicodeError):
            return
        record += b"\n"
        if self.stdout_size + len(record) > DETACHED_STDOUT_BYTES:
            self.stdout_log.close()
            replace_private("stdout.jsonl", [record])
            self.stdout_log = open("stdout.jsonl", "ab", buffering=0, opener=private_file)
            self.stdout_size = len(record)
        else:
            self.stdout_log.write(record)
            self.stdout_size += len(record)

        if not isinstance(value, dict):
            return
        kind = value.get("type")
        if kind == "result":
            origin = value.get("origin")
            callback = isinstance(origin, dict) and origin.get("kind") == "task-notification"
            if isinstance(origin, dict) and isinstance(origin.get("runId"), str):
                self.pending_task_notifications.pop(origin["runId"], None)
            else:
                self.unscoped_result = True
            if not callback:
                self.inputs.discard(None)
            uuid = value.get("user_message_uuid")
            if isinstance(uuid, str):
                self.inputs.discard(uuid)
            uuids = value.get("user_message_uuids")
            if isinstance(uuids, list):
                self.inputs.difference_update(uuid for uuid in uuids if isinstance(uuid, str))
        elif kind == "command_lifecycle" and value.get("state") in ("completed", "cancelled"):
            uuid = value.get("command_uuid")
            if isinstance(uuid, str):
                self.inputs.discard(uuid)
        elif kind == "control_request" and isinstance(value.get("request_id"), str):
            self.controls.add(value["request_id"])
        elif kind == "control_cancel_request" and isinstance(value.get("request_id"), str):
            self.controls.discard(value["request_id"])
        elif kind == "control_response":
            response = value.get("response")
            if isinstance(response, dict) and isinstance(response.get("request_id"), str):
                method = self.host_requests.pop(response["request_id"], None)
                payload = response.get("response")
                stop_run = self.stop_requests.pop(response["request_id"], None)
                if stop_run and response.get("subtype") == "success":
                    self.pending_task_notifications.pop(stop_run, None)
                    self.background_runs.discard(stop_run)
                if method == "initialize" and response.get("subtype") == "success" and isinstance(payload, dict):
                    self.observe_work_in_flight(payload)
                    self.session_state = payload.get("session_state", self.session_state)
                    version = payload.get("claude_code_version")
                    if isinstance(version, str):
                        self.background_followup_capable = supports_task_followup(version)
        elif kind == "system":
            if value.get("subtype") == "session_state_changed":
                self.session_state = value.get("state")
                if self.session_state == "running":
                    self.work_probe_fresh = False
                    self.unscoped_result = False
                    for run in self.pending_task_notifications:
                        self.pending_task_notifications[run] = True
                elif self.session_state == "idle":
                    if self.unscoped_result:
                        self.pending_task_notifications = {
                            run: ran for run, ran in self.pending_task_notifications.items() if not ran
                        }
                    self.unscoped_result = False
            else:
                self.track_background(value)

    def track_background(self, value):
        terminal = CLAUDE_WAKEUP_POLICY["terminal_statuses"]
        subtype = value.get("subtype")
        if subtype == "background_tasks_changed" and isinstance(value.get("tasks"), list):
            tasks = [
                task for task in value["tasks"]
                if isinstance(task, dict) and isinstance(task.get("task_id"), str)
                and not task.get("ambient") and task.get("status") not in terminal
            ]
            self.background = {task["task_id"]: task.get("run_id") for task in tasks}
            if self.background_followup_capable:
                self.background_runs = {
                    task["run_id"] for task in tasks if task.get("is_backgrounded") is not False
                    and isinstance(task.get("run_id"), str) and task["run_id"]
                }
            return
        task_id = value.get("task_id")
        if not isinstance(task_id, str) or value.get("ambient"):
            return
        run = value.get("run_id")
        if subtype == "task_started":
            self.background[task_id] = run
            if self.background_followup_capable and (value.get("is_backgrounded") is True or value.get("task_type") == "mcp_task") and isinstance(run, str) and run:
                self.background_runs.add(run)
        elif subtype in ("task_updated", "task_notification"):
            patch = value.get("patch")
            status = value.get("status") or (patch.get("status") if isinstance(patch, dict) else None)
            if status in terminal:
                if run is None or self.background.get(task_id) == run:
                    self.background.pop(task_id, None)
                if isinstance(run, str) and run in self.background_runs:
                    self.background_runs.remove(run)
                    self.pending_task_notifications[run] = self.session_state == "running"

    def observe_work_in_flight(self, payload):
        work = payload.get("work_in_flight")
        if isinstance(work, dict) and isinstance(work.get("session_crons"), int):
            self.work_probe_capable = True
            self.scheduled_work = work["session_crons"] > 0
            self.unreported_work = work.get("background_tasks", 0) > 0
            self.work_probe_fresh = True
            self.work_probe_deadline = None

    def probe_idle_work(self, now):
        if not self.work_probe_capable or self.work_probe_fresh:
            return False
        if self.work_probe_deadline is not None:
            if now < self.work_probe_deadline:
                return True
            self.host_requests.pop(f"velune-supervisor-work-{self.work_probe_seq}", None)
            self.work_probe_deadline = None
            # The absence of a reply is not evidence of an empty inventory.
            self.last_activity = now
            return True
        self.work_probe_seq += 1
        request_id = f"velune-supervisor-work-{self.work_probe_seq}"
        self.writing = json_record({"type": "control_request", "request_id": request_id,
                                    "request": {"subtype": "initialize"}})
        self.written = 0
        self.work_probe_deadline = now + 15
        return True

    def track_stdout(self, data):
        self.last_activity = time.monotonic()
        segments = data.split(b"\n")
        for segment in segments[:-1]:
            if not self.skip_stdout_line and len(self.stdout_line) + len(segment) < DETACHED_LINE_BYTES:
                self.stdout_line.extend(segment)
                self.stdout_record(bytes(self.stdout_line))
            self.stdout_line.clear()
            self.skip_stdout_line = False
        if not self.skip_stdout_line:
            if len(self.stdout_line) + len(segments[-1]) > DETACHED_LINE_BYTES:
                self.stdout_line.clear()
                self.skip_stdout_line = True
            else:
                self.stdout_line.extend(segments[-1])

    def track_input(self, data):
        self.last_activity = time.monotonic()
        try:
            value = json.loads(data)
        except (ValueError, UnicodeError):
            return
        if not isinstance(value, dict):
            return
        if value.get("type") == "control_response":
            response = value.get("response")
            if isinstance(response, dict) and isinstance(response.get("request_id"), str):
                self.controls.discard(response["request_id"])
        elif value.get("type") == "control_request":
            request_id = value.get("request_id")
            request = value.get("request")
            if isinstance(request_id, str) and isinstance(request, dict):
                self.host_requests[request_id] = request.get("subtype")
                if request.get("subtype") == "stop_task":
                    self.stop_requests[request_id] = self.background.get(request.get("task_id"))
        elif value.get("type") == "user":
            uuid = value.get("uuid")
            self.inputs.add(uuid if isinstance(uuid, str) else None)

    def persist_exit(self):
        self.stdout_log.close()
        if self.pending_task_notifications and self.stopping is None:
            self.meta.setdefault("terminal_reason", "pending_task_notification")
        replace_private("replay.jsonl", self.replay)
        self.meta.update(state="exited", exit_code=self.exit_code, exited_at=time.time(),
                         head=self.head)
        self.finished_at = time.monotonic()
        if self.stopping is not None:
            self.meta["terminated"] = True
        replace_private("meta.json", [json_record(self.meta)])
        os.unlink("sock")

    def disconnect(self):
        if self.client is not None:
            self.client.close()
            self.client = None
        last_newline = self.input_buffer.rfind(b"\n")
        del self.input_buffer[last_newline + 1:]
        self.input_ready = last_newline >= 0

    def answer(self, connection, status):
        try:
            connection.sendall(self.status(status))
        except (BrokenPipeError, ConnectionResetError, BlockingIOError):
            pass
        finally:
            connection.close()

    def handshake(self, connection):
        try:
            data = connection.recv(256, socket.MSG_PEEK)
            if not data or (b"\n" not in data and len(data) == 256):
                self.pending.pop(connection)
                connection.close()
                return
            if b"\n" not in data:
                return
            line = connection.recv(data.index(b"\n") + 1)
        except (BlockingIOError, ConnectionResetError):
            return
        self.pending.pop(connection)
        operation, _, value = line.strip().partition(b" ")
        state = "finished" if self.exit_code is not None and not self.outputs else "running"
        if operation == b"inspect_detached":
            self.answer(connection, state)
        elif operation == b"terminate_detached":
            if state == "finished":
                self.answer(connection, "terminated")
            elif self.stopping is None:
                self.stopping = connection
                self.guard.shutdown(socket.SHUT_WR)
            else:
                connection.close()
        elif operation in (b"attach_detached", b"launch_detached") and value.isdigit():
            cursor = int(value)
            if cursor > self.head:
                self.answer(connection, "gap")
                return
            self.disconnect()
            self.client = connection
            self.cursor = cursor
            self.outgoing = self.status(state, cursor)
        else:
            connection.close()

    def read_input(self):
        try:
            data = self.client.recv(DETACHED_CHUNK)
        except BlockingIOError:
            return
        except ConnectionResetError:
            data = b""
        if not data:
            self.disconnect()
            return
        if self.exit_code is not None or self.child_input is None:
            return
        self.input_buffer.extend(data)
        self.input_ready = self.input_ready or b"\n" in data
        if len(self.input_buffer) > DETACHED_LINE_BYTES:
            first_newline = self.input_buffer.find(b"\n")
            if first_newline < 0 or first_newline >= DETACHED_LINE_BYTES:
                self.input_buffer.clear()
                self.disconnect()

    def take_input(self):
        if (not self.input_ready or self.writing or self.exit_code is not None
                or self.child_input is None):
            return
        newline = self.input_buffer.index(b"\n")
        self.writing = bytes(memoryview(self.input_buffer)[:newline + 1])
        del self.input_buffer[:newline + 1]
        self.input_ready = b"\n" in self.input_buffer
        self.written = 0

    def write_input(self):
        try:
            self.written += os.write(self.child_input, memoryview(self.writing)[self.written:])
        except BlockingIOError:
            return
        except BrokenPipeError:
            self.writing = b""
            self.input_buffer.clear()
            self.input_ready = False
            return
        if self.written == len(self.writing):
            self.track_input(self.writing)
            for offset in range(0, len(self.writing), DETACHED_CHUNK):
                self.append("stdin", self.writing[offset:offset + DETACHED_CHUNK])
            self.writing = b""

    def read_output(self, fd):
        try:
            data = os.read(fd, DETACHED_CHUNK)
        except BlockingIOError:
            return
        if not data:
            del self.outputs[fd]
            os.close(fd)
            return
        stream = self.outputs[fd]
        self.append(stream, data)
        if stream == "stdout":
            self.track_stdout(data)

    def read_exit(self):
        try:
            data = self.guard.recv(64)
        except BlockingIOError:
            return
        self.guard_status.extend(data)
        if b"\n" in self.guard_status:
            self.exit_code = int(self.guard_status.split(b"\n", 1)[0])
        elif not data:
            raise RuntimeError("detached harness guard exited unexpectedly")
        if self.exit_code is not None:
            self.input_buffer.clear()
            self.input_ready = False
            self.writing = b""
            self.last_activity = time.monotonic()

    def write_client(self):
        if not self.outgoing:
            if self.cursor < self.head:
                self.outgoing = self.replay[self.cursor]
                self.cursor += 1
            elif self.exit_code is not None and not self.outputs:
                self.answer(self.client, "finished")
                self.disconnect()
                return
        if self.outgoing:
            try:
                count = self.client.send(self.outgoing)
                self.outgoing = self.outgoing[count:]
                if count:
                    self.last_write = time.monotonic()
            except BlockingIOError:
                pass
            except (BrokenPipeError, ConnectionResetError):
                self.disconnect()

    def run(self):
        while True:
            now = time.monotonic()
            for connection, deadline in list(self.pending.items()):
                if now >= deadline:
                    self.pending.pop(connection)
                    connection.close()
            finished = self.exit_code is not None and not self.outputs
            if finished and self.meta["state"] == "running":
                self.persist_exit()
            if finished and self.stopping is not None:
                self.answer(self.stopping, "terminated")
                self.stopping = None
            if (finished and self.client is not None
                    and now - max(self.finished_at, self.last_write) >= DETACHED_FLUSH_IDLE_SECONDS):
                self.disconnect()
            if (finished and self.client is None and not self.pending
                    and now - self.finished_at >= 0.25):
                return
            if self.grace_deadline is not None and now >= self.grace_deadline:
                self.guard.shutdown(socket.SHUT_WR)
                self.grace_deadline = None
            if (not finished and self.child_input is not None and self.client is None
                    and self.session_state == "idle" and now >= self.next_owner_check):
                self.next_owner_check = now + 5
                if claude_other_owner(self.config, self.meta["session_id"], self.meta["pid"]):
                    self.meta["terminal_reason"] = "external_owner"
                    os.close(self.child_input)
                    self.child_input = None
                    self.guard.shutdown(socket.SHUT_WR)
            if (not finished and self.child_input is not None and self.client is None
                    and self.session_state == "idle"
                    and not (self.controls or self.background or self.pending_task_notifications)
                    and not (self.writing or self.input_buffer or self.inputs
                             or any(not key.startswith("velune-supervisor-work-") for key in self.host_requests))
                    and now - self.last_activity >= self.idle_timeout
                    and not self.probe_idle_work(now)
                    and not (self.scheduled_work or self.unreported_work)):
                os.close(self.child_input)
                self.child_input = None
                self.grace_deadline = now + 1
            self.take_input()
            reads = [self.listener, *self.pending, *self.outputs]
            writes = []
            if self.exit_code is None:
                reads.append(self.guard)
                if self.writing and self.child_input is not None:
                    writes.append(self.child_input)
            if self.client is not None:
                if len(self.input_buffer) <= DETACHED_LINE_BYTES or finished:
                    reads.append(self.client)
                if self.outgoing or self.cursor < self.head or finished:
                    writes.append(self.client)
            ready, writable, _ = select.select(reads, writes, [], 0.1)
            if self.child_input in writable:
                self.write_input()
            for fd in self.outputs.keys() & ready:
                self.read_output(fd)
            if self.guard in ready:
                self.read_exit()
            if self.client in writable:
                self.write_client()
            if self.client in ready:
                self.read_input()
            for connection in self.pending.keys() & ready:
                self.handshake(connection)
            if self.listener in ready:
                connection, _ = self.listener.accept()
                connection.setblocking(False)
                if len(self.pending) < 8:
                    self.pending[connection] = now + 2
                else:
                    connection.close()
