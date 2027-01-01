def repository_marker(path):
    try:
        info = os.stat(path)
        if not stat.S_ISREG(info.st_mode) or info.st_size > 4096:
            return None
        with open(path, "rb") as file:
            value = file.read(4097)
        if len(value) <= 4096:
            return value.decode("utf-8").rstrip("\r\n")
    except (FileNotFoundError, UnicodeDecodeError):
        pass
    return None


def repository_directory(path):
    try:
        return stat.S_ISDIR(os.stat(path).st_mode)
    except FileNotFoundError:
        return False


def repository_checkout(directory):
    if not repository_directory(directory):
        return None
    root = os.path.realpath(directory)
    while True:
        pointer = os.path.join(root, ".git")
        try:
            info = os.stat(pointer)
        except FileNotFoundError:
            parent = os.path.dirname(root)
            if parent == root:
                return None
            root = parent
            continue
        if stat.S_ISDIR(info.st_mode):
            git_dir = pointer
        elif stat.S_ISREG(info.st_mode):
            value = repository_marker(pointer)
            if not value or not value.startswith("gitdir:") or not value[7:].lstrip():
                return None
            git_dir = os.path.join(root, value[7:].lstrip())
        else:
            return None
        break
    if not repository_directory(git_dir):
        return None
    git_dir = os.path.realpath(git_dir)
    common = repository_marker(os.path.join(git_dir, "commondir"))
    main_root = root
    if common is not None:
        if not common:
            return None
        backlink = repository_marker(os.path.join(git_dir, "gitdir"))
        if not backlink or os.path.realpath(os.path.join(git_dir, backlink)) != os.path.realpath(pointer):
            return None
        common = os.path.realpath(os.path.join(git_dir, common))
        main_root = None
    else:
        common = git_dir
    if not repository_directory(os.path.join(common, "objects")):
        return None
    branch = repository_marker(os.path.join(git_dir, "HEAD")) or ""
    prefix = "ref: refs/heads/"
    branch = branch[len(prefix):] if branch.startswith(prefix) else None
    if branch and any(ord(c) < 32 or 127 <= ord(c) <= 159 for c in branch):
        branch = None
    return {"commonDir": common, "root": root, "mainRoot": main_root, "branch": branch or None}


def default_fetch_remote(common):
    config = os.path.join(common, "config")
    try:
        info = os.stat(config)
        if not stat.S_ISREG(info.st_mode) or info.st_size > 131072:
            return None
        result = subprocess.run(
            ["git", "config", "--no-includes", "--file", config, "--null",
             "--get-regexp", r"^remote\..*\.url$"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=2, check=True,
        )
        records = [row.split("\n", 1) for row in result.stdout.decode("utf-8").split("\0") if row]
    except (OSError, UnicodeDecodeError, subprocess.SubprocessError):
        return None
    remotes = [tuple(row) for row in records if len(row) == 2 and row[0].startswith("remote.")]
    origins = [url for key, url in remotes if key == "remote.origin.url"]
    if len(origins) == 1:
        return origins[0]
    if len(remotes) == 1:
        return remotes[0][1]
    return None


def observe_directory(directory):
    if not repository_directory(directory):
        raise ValueError("working directory does not exist")
    canonical = os.path.realpath(directory)
    try:
        checkout = repository_checkout(canonical)
    except OSError:
        checkout = None
    return {
        "canonicalCwd": canonical,
        "checkout": checkout,
        "gitRemote": default_fetch_remote(checkout["commonDir"]) if checkout else None,
    }
