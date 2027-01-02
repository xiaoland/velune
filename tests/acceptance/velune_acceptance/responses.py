from __future__ import annotations

import itertools
import json
import threading
import time
from collections import Counter
from collections.abc import Callable
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


@dataclass
class Stage:
    prompt: str
    reply: str | None
    started: threading.Event = field(default_factory=threading.Event)
    released: threading.Event = field(default_factory=threading.Event)


class ResponsesProvider:
    def __init__(self, model: str, hold_seconds: float = 60, *, port: int = 0,
                 fallback: Callable[[str], Stage | None] | None = None, chunk_delay: float = 0,
                 observe: Callable[[dict], None] | None = None, control: Callable | None = None,
                 observe_execution: Callable[[str, str | None, str | None], None] | None = None,
                 replay_events: Callable[[str, int], list[dict] | None] | None = None):
        self.model = model
        self.hold_seconds = hold_seconds
        self.stages: dict[str, Stage] = {}
        self.calls: Counter[str] = Counter()
        self._sequence = itertools.count(1)
        self.title_requests = 0
        self.unmatched: list[str] = []
        self.fallback = fallback
        self.chunk_delay = chunk_delay
        self.observe = observe or (lambda _: None)
        self.observe_execution = observe_execution
        self.replay_events = replay_events
        self.control = control
        self._server = ThreadingHTTPServer(("127.0.0.1", port), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}/v1"

    def stage(self, name: str, prompt: str, reply: str, *, held: bool = False) -> Stage:
        stage = Stage(prompt, reply)
        if not held:
            stage.released.set()
        self.stages[name] = stage
        return stage

    def close(self) -> None:
        for stage in self.stages.values():
            stage.released.set()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()

    def _match(self, request: str) -> str | None:
        return next((name for name, stage in self.stages.items() if stage.prompt in request), None)

    def _events(self, name: str, answer: str):
        if not self.chunk_delay:
            yield self._response(name, answer)
            return
        serial = next(self._sequence)
        item = {"type": "message", "id": f"message-{name}-{serial}", "status": "completed",
                "role": "assistant", "phase": "final_answer",
                "content": [{"type": "output_text", "text": answer, "annotations": []}]}
        response = {"id": f"response-{name}-{serial}", "object": "response", "status": "completed",
                    "model": self.model, "output": [item],
                    "usage": {"input_tokens": 16, "output_tokens": max(1, len(answer) // 4), "total_tokens": 16 + max(1, len(answer) // 4)}}
        def event(value):
            return f"event: {value['type']}\ndata: {json.dumps(value)}\n\n".encode()
        yield event({"type": "response.created", "response": dict(response, status="in_progress", output=[])})
        yield event({"type": "response.output_item.added", "output_index": 0,
                     "item": dict(item, status="in_progress", content=[])})
        yield event({"type": "response.content_part.added", "item_id": item["id"], "output_index": 0,
                     "content_index": 0, "part": {"type": "output_text", "text": "", "annotations": []}})
        for start in range(0, len(answer), 12):
            time.sleep(self.chunk_delay)
            yield event({"type": "response.output_text.delta", "item_id": item["id"], "output_index": 0,
                         "content_index": 0, "delta": answer[start:start + 12]})
        yield event({"type": "response.output_text.done", "item_id": item["id"], "output_index": 0,
                     "content_index": 0, "text": answer})
        yield event({"type": "response.output_item.done", "output_index": 0, "item": item})
        yield event({"type": "response.completed", "response": response})

    def _response(self, name: str, answer: str) -> bytes:
        serial = next(self._sequence)
        item = {"type": "message", "id": f"message-{name}-{serial}", "status": "completed",
                "role": "assistant", "phase": "final_answer",
                "content": [{"type": "output_text", "text": answer, "annotations": []}]}
        response = {"id": f"response-{name}-{serial}", "object": "response", "status": "completed",
                    "model": self.model, "output": [item],
                    "usage": {"input_tokens": 16, "output_tokens": 4, "total_tokens": 20}}
        events = [{"type": "response.created", "response": dict(response, status="in_progress", output=[])}]
        events.append({"type": "response.output_item.added", "output_index": 0, "item": item})
        events.append({"type": "response.output_item.done", "output_index": 0, "item": item})
        events.append({"type": "response.completed", "response": response})
        return "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events).encode()

    def _handler(self):
        provider = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def write(self, content_type: str, value: bytes) -> None:
                self.send_response(200)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(value)))
                self.end_headers()
                try:
                    self.wfile.write(value)
                except OSError:
                    pass

            def stream(self, chunks) -> None:
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.end_headers()
                try:
                    for chunk in chunks:
                        self.wfile.write(chunk)
                        self.wfile.flush()
                except OSError:
                    pass

            def do_GET(self):
                if provider.control and self.path.startswith("/control/"):
                    status, value = provider.control("GET", self.path, None)
                    self.write_json(status, value)
                elif self.path.rstrip("/").endswith("models"):
                    value = {"object": "list", "data": [{"id": provider.model, "object": "model", "owned_by": "synthetic"}]}
                    self.write("application/json", json.dumps(value).encode())
                else:
                    self.send_error(404)

            def write_json(self, status: int, value) -> None:
                data = json.dumps(value, ensure_ascii=False).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_POST(self):
                if provider.control and self.path.startswith("/control/"):
                    length = int(self.headers.get("Content-Length") or 0)
                    status, value = provider.control("POST", self.path, self.rfile.read(length) if length else None)
                    self.write_json(status, value)
                    return
                if not self.path.split("?", 1)[0].endswith("/responses"):
                    self.send_error(404)
                    return
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                schema = body.get("text", {}).get("format", {}).get("schema", {}).get("properties", {})
                if "Generate task titles only" in str(body.get("instructions", "")) or "title" in schema:
                    provider.title_requests += 1
                    self.write("text/event-stream", provider._response(
                        "title", json.dumps({"title": "Synthetic acceptance conversation"})))
                    return
                users = [item for item in body.get("input", []) if item.get("role") == "user"]
                request = json.dumps(users[-1]) if users else ""
                name = provider._match(request)
                stage = provider.stages[name] if name is not None else None
                if stage is None and provider.fallback is not None:
                    stage = provider.fallback(request)
                    name = "fallback" if stage is not None else None
                provider.observe({"stage": name, "request": request[:300]})
                if stage is None:
                    provider.unmatched.append(request[:200])
                    self.send_error(400, "fixture requires a registered final user prompt")
                    return
                if provider.observe_execution:
                    provider.observe_execution(name, body.get("model"), (body.get("reasoning") or {}).get("effort"))
                provider.calls[name] += 1
                stage.started.set()
                if not stage.released.wait(provider.hold_seconds):
                    self.send_error(504, "fixture request held too long")
                    return
                events = provider.replay_events(name, provider.calls[name]) if provider.replay_events else None
                if events is not None:
                    self.stream(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode() for event in events)
                    return
                if stage.reply is None:
                    self.send_error(500, "synthetic upstream failure")
                    return
                if provider.chunk_delay:
                    self.stream(provider._events(name, stage.reply))
                else:
                    self.write("text/event-stream", provider._response(name, stage.reply))

        return Handler
