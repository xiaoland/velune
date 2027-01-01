#!/usr/bin/env python3
import os, subprocess, sys
from pathlib import Path
os.environ['PATH'] = str(Path(__file__).parent) + ':' + os.environ['PATH']
frame = sys.stdin.buffer.read()
sys.exit(subprocess.run(['/bin/sh', '-c', sys.argv[-1]], input=frame).returncode)
