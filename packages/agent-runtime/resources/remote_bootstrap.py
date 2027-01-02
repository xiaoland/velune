"""Run the same standalone program that Rust sends on the remote stdin pipe."""

from pathlib import Path


def program():
    directory = Path(__file__).with_suffix("")
    return b"\n\n".join((
        (directory / "launch.py").read_bytes(),
        b"CLAUDE_WAKEUP_POLICY = " + (directory / "claude_wakeup_policy.json").read_bytes(),
        *((directory / name).read_bytes() for name in ("supervisor.py", "repository.py", "main.py")),
    ))


if __name__ == "__main__":
    exec(compile(program(), __file__, "exec"))
