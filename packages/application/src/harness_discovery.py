
import glob
import json
import os
import sys


def executable(path):
    return os.path.isfile(path) and os.access(path, os.X_OK)


def paths_for(command, directory, search, home):
    yield from (os.path.join(root, command) for root in search)
    if command == "codex":
        releases = os.path.join(glob.escape(directory), "packages/standalone/releases/*/bin/codex")
        yield from sorted(glob.glob(releases), reverse=True)
    if command == "claude":
        for editor in (".vscode", ".vscode-insiders", ".cursor"):
            pattern = os.path.join(
                glob.escape(home), editor, "extensions/anthropic.claude-code-*/resources/native-binary/claude"
            )
            yield from sorted(glob.glob(pattern), reverse=True)


def search_paths(home, include_locations):
    search = os.environ.get("PATH", "").split(os.pathsep)
    if include_locations:
        search.extend((os.path.join(home, ".local/bin"), "/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"))
    return list(dict.fromkeys(path for path in search if os.path.isabs(path)))


def discover(families, limit):
    home = os.path.expanduser("~")
    if not os.path.isabs(home):
        raise ValueError("target HOME must be absolute")
    search = search_paths(home, include_locations=True)
    node = next((os.path.join(root, "node") for root in search if executable(os.path.join(root, "node"))), "")
    probes = []
    for family, command, variable, relative in families:
        directory = os.environ.get(variable) or os.path.join(home, relative)
        if family == "devin":
            directory = os.path.join(directory, "devin")
        seen = set()
        for binary in paths_for(command, directory, search, home):
            if not executable(binary):
                continue
            canonical = os.path.realpath(binary)
            if canonical in seen:
                continue
            seen.add(canonical)
            probes.append({
                "familyId": family, "binary": binary,
                "nodeBinary": node, "agentDirectory": directory,
            })
            if len(probes) == limit:
                return probes
    return probes


def search_candidates(command, first_only):
    if not command or not all(c.isascii() and (c.isalnum() or c in "-_.") for c in command):
        raise ValueError("invalid executable command")
    home = os.path.expanduser("~")
    search = search_paths(home, not first_only)
    scoped = ".codex" if command == "codex" else ".claude"
    directory = os.environ.get("CODEX_HOME" if command == "codex" else "CLAUDE_CONFIG_DIR") or os.path.join(home, scoped)
    paths = (os.path.join(path, command) for path in search) if first_only else paths_for(command, directory, search, home)
    matches = []
    for path in paths:
        if path not in matches and executable(path):
            matches.append(path)
            if first_only or len(matches) == 32:
                break
    return matches


request = json.load(sys.stdin)
if isinstance(request, dict):
    print(json.dumps(search_candidates(request["command"], request["firstOnly"])))
else:
    print(json.dumps(discover(*request)))
