#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
assert os.environ['GIT_TERMINAL_PROMPT'] == '0'
Path(sys.argv[-1]).mkdir()
Path(__file__).with_name('git-args.json').write_text(json.dumps(sys.argv[1:]))
