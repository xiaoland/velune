"""Metadata-only input watcher used to stop a build before its inputs drift."""
import os
import stat
import threading
from pathlib import Path

from build_inputs import is_build_input, selected_source_paths, source_inputs
from build_source import ignored_source_path

INPUT_WATCH_INTERVAL_S = 5.0
FULL_SCAN_ROUNDS = 12


def expected_input_paths(root, platform):
    return [key for key in selected_source_paths(Path(root), platform) if is_build_input(platform, key)]


def file_changed(root, relative, expected):
    path = os.path.join(os.fspath(root), relative)
    try:
        info = os.lstat(path)
    except OSError:
        return expected != ["missing"]
    if expected == ["missing"]:
        return os.path.isfile(path) or os.path.islink(path)
    if len(expected) == 3:
        return not stat.S_ISLNK(info.st_mode) or os.readlink(path) != expected[0] or info.st_mtime_ns != expected[1] or info.st_ino != expected[2]
    if len(expected) == 4:
        return not stat.S_ISREG(info.st_mode) or info.st_mtime_ns != expected[1] or info.st_size != expected[2] or info.st_ino != expected[3]
    return False


def changed_inputs(root, platform, snapshot, limit=40):
    root = Path(root)
    expected = {key: value for key, value in snapshot.items()
                if not key.startswith("env:") and isinstance(value, list)}
    changed = []
    current = set(expected_input_paths(root, platform))
    for key in sorted(current - set(expected)):
        changed.append(key)
        if len(changed) >= limit:
            return changed
    for key in sorted(set(expected) & current):
        if file_changed(root, key, expected[key]):
            changed.append(key)
            if len(changed) >= limit:
                break
    for key in sorted(set(expected) - current):
        if file_changed(root, key, expected[key]):
            changed.append(key)
            if len(changed) >= limit:
                break
    return changed


def changed_known_inputs(root, snapshot, limit=40):
    """Check only paths present in the requested snapshot; additions need a full scan."""
    root = Path(root)
    expected = {key: value for key, value in snapshot.items()
                if not key.startswith("env:") and isinstance(value, list)}
    changed = []
    for key in sorted(expected):
        if file_changed(root, key, expected[key]):
            changed.append(key)
            if len(changed) >= limit:
                break
    return changed


def input_directories(root, platform):
    """Existing directories where a newly created input could appear."""
    root = Path(root)
    directories = set()
    for entry in source_inputs(platform):
        base = root / entry
        if not base.is_dir() or base.is_symlink():
            continue
        for directory, folders, _files in os.walk(base, followlinks=False):
            current = Path(directory)
            relative = current.relative_to(root).as_posix()
            prefix = "" if relative == "." else relative + "/"
            directories.add(relative)
            links = [name for name in folders if (current / name).is_symlink()]
            folders[:] = [name for name in folders
                          if name not in links and not ignored_source_path(prefix + name)]
    return directories


def directory_metadata(root, directories):
    root = Path(root)
    metadata = {}
    base = os.fspath(root)
    for relative in sorted(directories):
        try:
            info = os.lstat(os.path.join(base, relative))
            metadata[relative] = [info.st_mtime_ns, info.st_ino]
        except OSError:
            metadata[relative] = ["missing"]
    return metadata


class InputWatch:
    def __init__(self, root, platform, snapshot, interval=1.0):
        self.root = Path(root)
        self.platform = platform
        self.snapshot = snapshot
        self.interval = interval
        self.changed = []
        self.error = None
        self._stop = threading.Event()
        self._callbacks = []
        self._thread = None
        self._scan_count = 0
        self._directories = None
        self._directory_snapshot = None
        self._force_full_scan = False

    def add_callback(self, callback):
        self._callbacks.append(callback)

    def start(self):
        self._thread = threading.Thread(target=self._run, name="velune-input-watch", daemon=True)
        self._thread.start()

    def _scan_once(self):
        """Scan cheaply most rounds; use git only for baseline, new names and periodic proof."""
        self._scan_count += 1
        full = (self._force_full_scan or self._directory_snapshot is None
                or self._scan_count >= FULL_SCAN_ROUNDS)
        if not full:
            changed = changed_known_inputs(self.root, self.snapshot)
            if changed:
                return changed
            current = directory_metadata(self.root, self._directories)
            if current == self._directory_snapshot:
                return []
        before_directories = input_directories(self.root, self.platform)
        before_metadata = directory_metadata(self.root, before_directories)
        changed = changed_inputs(self.root, self.platform, self.snapshot)
        self._directories = input_directories(self.root, self.platform)
        self._directory_snapshot = directory_metadata(self.root, self._directories)
        self._scan_count = 0
        self._force_full_scan = (before_directories, before_metadata) != (self._directories, self._directory_snapshot)
        return changed

    def _run(self):
        while not self._stop.wait(self.interval):
            try:
                changed = self._scan_once()
            except Exception as error:  # A watcher error must never fail a correct build.
                self.error = error
                return
            if changed:
                self.changed = changed
                for callback in self._callbacks:
                    try:
                        callback(changed)
                    except Exception:
                        pass
                return

    def stop(self):
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=2)
