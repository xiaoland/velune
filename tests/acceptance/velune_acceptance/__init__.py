from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path


class Skip(Exception):
    pass


@dataclass
class Context:

    bindings: object
    isolated: object
    tools: dict[str, Path]
    timeout: float
    checks: dict[str, bool] = field(default_factory=dict)
    facts: dict[str, object] = field(default_factory=dict)

    def tool(self, name: str) -> Path:
        path = self.tools.get(name)
        if path is None:
            raise Skip(f"requires --{name}")
        return path

    def passed(self, check: str) -> None:
        self.checks[check] = True
