def detached_daemon(request, boot_fd, record_fd, root_fd, meta, idle_timeout):
    pid = None
    control = None
    os.close(root_fd)
    try:
        os.setsid()
        os.umask(0o077)
        null = os.open(os.devnull, os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(null, fd)
        os.close(null)
        signal.signal(signal.SIGHUP, signal.SIG_IGN)

        def stop(_signum, _frame):
            raise InterruptedError("detached supervisor stopped")

        signal.signal(signal.SIGTERM, stop)
        pid, harness_pid, control, child_input, outputs = start_guard(request, boot_fd, record_fd)
        meta.update(pid=harness_pid, pgid=harness_pid, state="running")
        replace_private("meta.json", [json_record(meta)])
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind("sock")
            os.chmod("sock", 0o600)
            listener.listen(8)
            environment, _ = launch_options(request)
            config = environment.get("CLAUDE_CONFIG_DIR") or os.path.join(environment.get("HOME", ""), ".claude")
            supervisor = DetachedSupervisor(listener, meta, control, child_input, outputs, idle_timeout, config)
            try:
                os.write(boot_fd, b"1")
            except BrokenPipeError:
                pass
            finally:
                os.close(boot_fd)
            supervisor.run()
    finally:
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if control is not None:
            control.close()
            os.waitpid(pid, 0)
        try:
            os.unlink("sock")
        except FileNotFoundError:
            pass


def relay_detached(connection, interactive):
    incoming = bytearray()
    outgoing = bytearray()
    read_socket = True
    read_stdin = interactive
    connection.setblocking(False)
    while read_socket or outgoing:
        reads = [connection] if read_socket and len(outgoing) < DETACHED_CHUNK else []
        if read_stdin and read_socket and len(incoming) < DETACHED_CHUNK:
            reads.append(0)
        writes = [1] if outgoing else []
        if read_socket and incoming:
            writes.append(connection)
        ready, writable, _ = select.select(reads, writes, [])
        if connection in ready:
            data = connection.recv(DETACHED_CHUNK)
            if data:
                outgoing.extend(data)
            else:
                read_socket = False
        if 1 in writable:
            del outgoing[:os.write(1, outgoing[:4096])]
        if 0 in ready:
            data = os.read(0, DETACHED_CHUNK)
            if data:
                incoming.extend(data)
            else:
                read_stdin = False
        if connection in writable and read_socket:
            try:
                del incoming[:connection.send(incoming)]
            except BrokenPipeError:
                incoming.clear()
                read_stdin = False
        if interactive and not read_stdin and not incoming:
            if read_socket:
                connection.shutdown(socket.SHUT_WR)
            interactive = False


def respond_exited(operation, cursor, meta, root_fd):
    head = meta["head"]
    replay = None
    if operation == "terminate_detached":
        status = "terminated"
        if not meta.get("terminated"):
            meta["terminated"] = True
            replace_private("meta.json", [json_record(meta)])
    elif operation == "inspect_detached":
        status = "finished"
    elif cursor > head:
        status = "gap"
    else:
        replay = open("replay.jsonl", "rb", opener=private_file)
        status = "finished"
    fcntl.flock(root_fd, fcntl.LOCK_UN)
    if replay is not None:
        with replay:
            sys.stdout.buffer.write(json_record(detached_status("finished", cursor, head, meta)))
            for index, record in enumerate(replay, start=1):
                if index > cursor:
                    sys.stdout.buffer.write(record)
    sys.stdout.buffer.write(json_record(detached_status(status, head, head, meta)))


def detached_operation(request):
    operation = request["operation"]
    if operation == "launch_detached" and os.environ.get("VELUNE_CAGE_SHARE"):
        launch_options(request)
    identifier, identity, cursor = detached_identity(request)
    idle_timeout = request.get("idle_timeout_seconds", DETACHED_IDLE_SECONDS)
    if type(idle_timeout) not in (float, int) or not 0 < idle_timeout <= 86400:
        raise ValueError("invalid detached idle timeout")
    harness_id = request.get("harness_id", identity["session_id"])
    if not isinstance(harness_id, str) or not 0 < len(harness_id) <= 512 or not harness_id.isprintable():
        raise ValueError("invalid detached harness id")
    resource = request.get("resource_dir")
    root = (os.path.join(absolute(resource), "velune-detached") if resource is not None
            else os.path.expanduser("~/.cache/velune/detached"))
    private_directory(root)
    if request.get("cwd") is None:
        request["cwd"] = os.getcwd()
    os.chdir(root)
    root_fd = open_directory(".")
    fcntl.flock(root_fd, fcntl.LOCK_EX)
    with socket.socket(socket.AF_UNIX) as connection:
        try:
            prune_detached(identifier)
            if operation == "launch_detached":
                try:
                    os.mkdir(identifier, 0o700)
                except FileExistsError:
                    pass
            try:
                private_directory_existing(identifier)
            except FileNotFoundError:
                sys.stdout.buffer.write(json_record(detached_status("missing")))
                return
            os.chdir(identifier)
            record_fd = open_directory(".")
            try:
                stored = read_meta()
            except FileNotFoundError:
                stored = None
            if stored is None and operation == "launch_detached":
                fcntl.flock(record_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                meta = dict(identity, handle_id=identifier, guest_id=uuid.uuid4().hex,
                            harness_id=harness_id,
                            cwd=request["cwd"], started_at=time.time(), exit_code=None)
                boot_read, boot_write = os.pipe()
                pid = os.fork()
                if pid == 0:
                    os.close(boot_read)
                    connection.close()
                    try:
                        detached_daemon(request, boot_write, record_fd, root_fd, meta, idle_timeout)
                    finally:
                        os._exit(0)
                os.close(boot_write)
                os.close(record_fd)
                try:
                    ready, _, _ = select.select([boot_read], [], [], 6)
                    if not ready or os.read(boot_read, 1) != b"1":
                        raise RuntimeError("detached supervisor failed to start")
                finally:
                    os.close(boot_read)
            else:
                os.close(record_fd)
                if (stored is None or any(stored.get(key) != value for key, value in identity.items())
                        or (operation == "launch_detached" and stored.get("harness_id") != harness_id)
                        or (operation != "launch_detached"
                            and stored.get("guest_id") != request.get("guest_id"))):
                    sys.stdout.buffer.write(json_record(detached_status("stale")))
                    return
                if stored["state"] == "exited":
                    respond_exited(operation, cursor, stored, root_fd)
                    return
            try:
                connection.connect("sock")
            except (FileNotFoundError, ConnectionRefusedError):
                stored = read_meta()
                if stored["state"] == "exited":
                    respond_exited(operation, cursor, stored, root_fd)
                    return
                os.chdir("..")
                stale_fd = open_directory(identifier)
                status = "stale"
                try:
                    try:
                        fcntl.flock(stale_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError:
                        pass
                    else:
                        shutil.rmtree(identifier)
                        status = "missing"
                finally:
                    os.close(stale_fd)
                sys.stdout.buffer.write(json_record(detached_status(status)))
                return
        finally:
            fcntl.flock(root_fd, fcntl.LOCK_UN)
            os.close(root_fd)
        connection.sendall(operation.encode("ascii") + b" " + str(cursor).encode("ascii") + b"\n")
        relay_detached(connection, operation in ("attach_detached", "launch_detached"))


def private_file(path, flags):
    return os.open(path, flags | os.O_NOFOLLOW, 0o600)


def private_directory_existing(path):
    metadata = os.lstat(path)
    if (not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.getuid()
            or stat.S_IMODE(metadata.st_mode) != 0o700):
        raise RuntimeError("detached directory must be private")


def verify_loopback(port):
    found = []
    if os.path.exists("/proc/net/tcp"):
        for filename in ("/proc/net/tcp", "/proc/net/tcp6"):
            try:
                with open(filename, encoding="ascii") as table:
                    rows = table.readlines()[1:]
            except FileNotFoundError:
                continue
            for row in rows:
                columns = row.split()
                address, candidate = columns[1].split(":")
                if columns[3] != "0A" or int(candidate, 16) != port:
                    continue
                raw = b"".join(int(address[i:i+8], 16).to_bytes(4, sys.byteorder)
                               for i in range(0, len(address), 8))
                found.append(socket.inet_ntop(socket.AF_INET if len(raw) == 4 else socket.AF_INET6, raw))
    else:
        result = subprocess.run(["lsof", "-nP", "-iTCP:" + str(port), "-sTCP:LISTEN", "-Fn"],
                                capture_output=True, check=False, timeout=5, text=True)
        if result.returncode not in (0, 1):
            raise RuntimeError("cannot inspect gateway listener")
        for line in result.stdout.splitlines():
            if line.startswith("n"):
                found.append(line[1:].rsplit(":", 1)[0].strip("[]"))
    if not found or any(address not in ("127.0.0.1", "::1") for address in found):
        raise RuntimeError("gateway listener is not verifiably loopback; use sshd GatewayPorts=no or clientspecified")


def environment_identity(request):
    import fcntl
    root = absolute(os.path.expanduser("~/.velune"))
    marker = os.path.join(root, "environment-id")
    expected = request["expected"]

    def read():
        try:
            with open(marker, "rb") as stream:
                return stream.read(33).decode("ascii")
        except FileNotFoundError:
            return None

    current = read()
    if expected is None and current is not None:
        return current
    os.makedirs(root, mode=0o700, exist_ok=True)
    with open(os.path.join(root, "environment-id.lock"), "ab") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        current = read()
        if current != expected:
            return current if expected is None else None
        candidate = request["candidate"]
        write_file(marker, candidate.encode("ascii").hex())
        return candidate


def main():
    request = receive()
    operation = request["operation"]
    if operation == "launch":
        sys.exit(launch(request))
    elif operation == "prepare_executables":
        print(json.dumps(prepare_executables(request)))
    elif operation == "run_command":
        print(json.dumps(run_command(request)))
    elif operation in ("launch_detached", "attach_detached", "inspect_detached", "terminate_detached"):
        detached_operation(request)
    elif operation == "probe":
        print(1)
    elif operation == "resource_access":
        path = absolute(request["path"])
        print(json.dumps(os.path.isdir(path) and os.access(path, os.W_OK | os.X_OK)))
    elif operation == "default_resources_dir":
        print(json.dumps(default_resources_dir()))
    elif operation == "verify_loopback":
        verify_loopback(request["port"])
    elif operation == "mkdir":
        os.makedirs(absolute(request["path"]), mode=0o700, exist_ok=True)
    elif operation == "remove_directory":
        try:
            shutil.rmtree(absolute(request["path"]))
        except FileNotFoundError:
            pass
    elif operation == "claude_code_mode":
        # Only return the opt-in. settings.json can also contain credentials.
        try:
            with open(absolute(request["path"]), encoding="utf-8-sig") as file:
                settings = json.load(file)
        except FileNotFoundError:
            settings = {}
        env = settings.get("env") if isinstance(settings, dict) else None
        print(json.dumps(isinstance(env, dict) and env.get("CLAUDE_CODE_EXPERIMENTAL_CODE_MODE") == "1"))
    elif operation == "read":
        limit = request.get("limit")
        if limit is not None and (type(limit) is not int or limit < 0):
            raise ValueError("invalid file prefix")
        with open(absolute(request["path"]), "rb") as file:
            sys.stdout.buffer.write(file.read() if limit is None else file.read(min(limit, os.fstat(file.fileno()).st_size)))
    elif operation == "repository_checkout":
        print(json.dumps(repository_checkout(absolute(request["path"]))))
    elif operation == "observe_directory":
        print(json.dumps(observe_directory(absolute(request["path"]))))
    elif operation == "environment_identity":
        print(json.dumps(environment_identity(request)))
    elif operation == "file_home":
        print(json.dumps(absolute(os.path.expanduser("~"))))
    elif operation == "read_file_slice":
        import stat
        limit, offset, length = (request[key] for key in ("limit", "offset", "length"))
        if not 0 <= offset <= limit <= 20 * 1024 * 1024 or not 0 <= length <= limit:
            raise ValueError("invalid file range")
        with os.fdopen(os.open(absolute(request["path"]), os.O_RDONLY | os.O_NONBLOCK), "rb") as file:
            info = os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode) or not offset <= info.st_size <= limit:
                raise ValueError("file is unavailable or exceeds the transfer limit")
            file.seek(offset)
            content = file.read(min(length, info.st_size - offset))
            if len(content) != min(length, info.st_size - offset):
                raise ValueError("file changed while reading")
            sys.stdout.buffer.write(info.st_size.to_bytes(8, "big"))
            sys.stdout.buffer.write(content)
    elif operation == "list_agent_files":
        root = absolute(request["path"])
        skipped = set(request["skip"])
        paths = []
        remaining = min(request["bytes"], 2 * 1024 * 1024)
        limit = min(request["count"], 20000)
        for directory, folders, names in os.walk(root, followlinks=False):
            folders[:] = sorted(name for name in folders if not name.startswith(".") and name not in skipped)
            for name in sorted(names):
                path = os.path.join(directory, name)
                if name.startswith(".") or not os.path.isfile(path):
                    continue
                relative = os.path.relpath(path, root)
                remaining -= len(os.fsencode(relative))
                if remaining < 0 or len(paths) >= limit:
                    break
                paths.append(relative)
            if remaining < 0 or len(paths) >= limit:
                break
        if not os.path.isdir(root):
            raise ValueError("workspace directory is unavailable")
        print(json.dumps(sorted(paths)))
    elif operation == "prune_file_batches":
        cutoff = time.time() - request["age"]
        with os.scandir(absolute(request["path"])) as sessions:
            for session in sessions:
                if not session.is_dir(follow_symlinks=False):
                    continue
                with os.scandir(session.path) as batches:
                    for batch in batches:
                        if batch.is_dir(follow_symlinks=False) and batch.stat(follow_symlinks=False).st_mtime < cutoff:
                            shutil.rmtree(batch.path, ignore_errors=True)
                try:
                    os.rmdir(session.path)
                except OSError:
                    pass
    elif operation == "claude_other_owner":
        print(json.dumps(claude_other_owner(absolute(request["path"]), request["session_id"], request["pid"])))
    elif operation == "file_revision":
        try:
            status = os.stat(absolute(request["path"]))
        except FileNotFoundError:
            print("null")
        else:
            print(json.dumps(f"{status.st_dev}:{status.st_ino}:{status.st_size}:{status.st_mtime_ns}:{status.st_ctime_ns}"))
    elif operation == "read_jsonl_tail":
        limit = request["limit"]
        if type(limit) is not int or not 1 <= limit <= 8 * 1024 * 1024:
            raise ValueError("invalid tail limit")
        with open(absolute(request["path"]), "rb") as file:
            offset = max(file.seek(0, os.SEEK_END) - limit, 0)
            boundary = int(offset != 0)
            file.seek(offset - boundary)
            data = file.read(limit + boundary)
        if offset:
            _, _, data = data.partition(b"\n")
        sys.stdout.buffer.write(data)
    elif operation in ("write", "write_resources"):
        for file in request["files"]:
            write_file(file["path"], file["content"], durable=operation == "write")
    elif operation == "is_directory":
        print(json.dumps(path_metadata(request["path"], True)))
    elif operation == "exists":
        print(json.dumps(path_metadata(request["path"], False)))
    else:
        raise ValueError("unknown operation")


try:
    main()
except OSError as error:
    print("Velune remote bootstrap failed: errno=" + str(error.errno) +
          "; " + (error.strerror or str(error)) + "; path=" + str(error.filename), file=sys.stderr)
    sys.exit(1)
except (RuntimeError, TimeoutError) as error:
    print("Velune remote bootstrap failed: " + str(error), file=sys.stderr)
    sys.exit(1)
except Exception as error:
    print("Velune remote bootstrap failed: " + type(error).__name__, file=sys.stderr)
    sys.exit(1)
