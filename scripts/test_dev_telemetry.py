import json
import runpy
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit


class QueryTests(unittest.TestCase):
    def test_otlp_labels_and_escaping(self):
        main = runpy.run_path(str(Path(__file__).with_name("dev-telemetry.py")))["main"]
        run_id = 'test" | injected="1'
        event = 'velune.mcp.feedback"\\'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            token = root / "token"
            token.write_text(json.dumps({"key": "fixture"}))
            manifest = root / "manifest"
            manifest.write_text(json.dumps({
                "queryTokenPath": str(token), "startedUnixMs": 1000, "runId": run_id,
            }))
            for signal in ("logs", "metrics", "traces"):
                argv = ["dev-telemetry.py", "query", str(manifest), signal,
                        "--operation", "mcp.tool.call", "--mcp-tool", "velune_send_feedback"]
                if signal == "logs":
                    argv.extend(["--event", event])
                urls = []
                with patch("sys.argv", argv), patch("builtins.print"), patch.dict(
                    main.__globals__, ready=lambda: None,
                    backend_json=lambda url, key: urls.append(url),
                ):
                    main()
                query = parse_qs(urlsplit(urls[0]).query)["q" if signal == "traces" else "query"][0]
                self.assertIn(json.dumps(run_id), query)
                self.assertIn('"mcp.tool.call"', query)
                self.assertIn('"velune_send_feedback"', query)
                if signal == "logs":
                    self.assertIn(" | velune_event_name=" + json.dumps(event), query)


if __name__ == "__main__":
    unittest.main()
