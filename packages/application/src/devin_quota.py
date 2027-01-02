"""Execution-environment helper. Only return the four fields needed for quota windows."""
import json
import os
import sys
import urllib.request


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def login():
    root = os.environ.get("XDG_DATA_HOME", "")
    if not os.path.isabs(root):
        root = os.path.expanduser("~/.local/share")
    with open(os.path.join(root, "devin/credentials.toml"), "rb") as file:
        raw = file.read(65537)
    if len(raw) > 65536:
        raise ValueError()
    text = raw.decode()
    try:
        import tomllib
    except ImportError:
        # Older Python 3 hosts can read the CLI's flat, quoted string fields.
        values = {}
        for line in text.splitlines():
            name, _, value = line.partition("=")
            if name.strip() in ("api_server_url", "windsurf_api_key"):
                values[name.strip()] = json.loads(value)
        return values
    return tomllib.loads(text)


def query(server, method, metadata):
    account = login()
    key = account["windsurf_api_key"]
    if account["api_server_url"].rstrip("/") != server or not key.strip():
        raise ValueError()
    metadata["apiKey"] = key
    request = urllib.request.Request(
        server + method, data=json.dumps({"metadata": metadata}).encode(),
        headers={"Content-Type": "application/json", "Connect-Protocol-Version": "1"},
    )
    with urllib.request.build_opener(NoRedirect).open(request, timeout=10) as response:
        raw = response.read(1048577)
    if len(raw) > 1048576:
        raise ValueError()
    plan = json.loads(raw)["userStatus"]["planStatus"]
    return {period + field: plan[period + field]
            for period in ("daily", "weekly")
            for field in ("QuotaRemainingPercent", "QuotaResetAtUnix")
            if period + field in plan}


if __name__ == "__main__":
    try:
        print(json.dumps(query(sys.argv[1], sys.argv[2], json.loads(sys.argv[3]))))
    except Exception:
        sys.exit(1)
