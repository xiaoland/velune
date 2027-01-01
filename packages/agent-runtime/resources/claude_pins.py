"""Claude agent view pins job IDs. Only a unique job can own a transcript pin."""
import stat
import tempfile


def job_json(path):
    info = os.lstat(path)
    if not stat.S_ISREG(info.st_mode) or info.st_size > 8388608:
        raise ValueError("invalid job file")
    with open(path, encoding="utf-8") as stream:
        return json.load(stream)


def session_jobs(directory):
    jobs = {}
    if not os.path.isdir(directory) or os.path.islink(directory):
        return jobs
    with os.scandir(directory) as entries:
        for entry in entries:
            if not entry.is_dir(follow_symlinks=False) or not AGENT_ID.fullmatch(entry.name):
                continue
            try:
                state = job_json(os.path.join(entry.path, "state.json"))
            except (OSError, ValueError):
                continue
            session = state.get("sessionId") if isinstance(state, dict) else None
            if isinstance(session, str) and SESSION_UUID.fullmatch(session):
                jobs[session] = None if session in jobs else entry.name
    return {session: job for session, job in jobs.items() if job is not None}


def job_pins(directory):
    try:
        pins = job_json(os.path.join(directory, "pins.json"))
    except FileNotFoundError:
        return []
    if not isinstance(pins, list) or not all(isinstance(job, str) for job in pins):
        raise ValueError("invalid pin list")
    return pins


def indexed_jobs(request):
    if "home" not in request:
        return {}
    directory = os.path.join(request["home"], "jobs")
    try:
        jobs = session_jobs(directory)
        pins = set(job_pins(directory)) if jobs else set()
    except (OSError, ValueError):
        # A damaged job registry must not hide otherwise readable history.
        return {}
    return {session: job in pins for session, job in jobs.items()}


def preview_candidates(found, pins, archived, active, limit):
    pinned = (sid + ".jsonl" for sid, state in pins.items() if state and sid + ".jsonl" in found)
    return itertools.chain(*(itertools.islice(group, limit) for group in (pinned, archived, active)))


def index_job_pins(pins, entries):
    for entry in entries:
        if entry["nativeId"] in pins:
            entry["nativePin"] = pins[entry["nativeId"]]
    return entries


def set_job_pin(request):
    session = request["nativeId"]
    pinned = request["pinned"]
    directory = os.path.join(request["home"], "jobs")
    if os.path.islink(directory) or not isinstance(pinned, bool):
        raise ValueError("invalid job request")
    if not SESSION_UUID.fullmatch(session) or not sessions(request["roots"], session):
        return {"error": {"code": "session_not_found"}}
    path = os.path.join(directory, "pins.json")
    # The CLI uses proper-lockfile on pins.json and an atomic replacement.
    # Never steal or repair an existing lock.
    lock = path + ".lock"
    os.mkdir(lock, 0o700)
    try:
        job = session_jobs(directory).get(session)
        if job is None:
            return {"error": {"code": "job_changed"}}
        pins = job_pins(directory)
        changed = (job in pins) != pinned
        if changed:
            if pinned:
                pins.append(job)
            else:
                pins = [prior for prior in pins if prior != job]
            temporary = None
            try:
                with tempfile.NamedTemporaryFile(mode="w", dir=directory, delete=False) as output:
                    temporary = output.name
                    json.dump(pins, output, indent=2)
                os.replace(temporary, path)
                temporary = None
            finally:
                if temporary is not None:
                    os.unlink(temporary)
            if not pinned:
                try:
                    # Do not follow a job directory replaced by a symlink.
                    fd = os.open(os.path.join(directory, job), os.O_DIRECTORY | os.O_NOFOLLOW)
                    try:
                        os.unlink("order", dir_fd=fd)
                    finally:
                        os.close(fd)
                except OSError:
                    pass  # The pin is already committed. Order is only a display hint.
        return {"contractVersion": 1, "nativeId": session, "pinned": pinned, "changed": changed}
    finally:
        os.rmdir(lock)
