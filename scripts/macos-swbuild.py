#!/usr/bin/env python3
"""Add Clang CAS settings to the temporary build parameters supplied by SwiftPM."""

import json
import os
import sys
from pathlib import Path


def main():
    # SwiftPM's Xcode backend accepts --buildParametersFile, not xcodebuild's
    # KEY=VALUE options. Keep its generated flags, tool paths and destination.
    if "--buildParametersFile" in sys.argv:
        path = Path(sys.argv[sys.argv.index("--buildParametersFile") + 1])
        parameters = json.loads(path.read_text())
        settings = parameters["overrides"]["synthesized"]["table"]
        settings.update({
            "COMPILATION_CACHE_ENABLE_CACHING": "YES",
            "COMPILATION_CACHE_CAS_PATH": os.environ["VELUNE_MAC_CAS"],
            "CLANG_ENABLE_PREFIX_MAPPING": "YES",
            "CLANG_OTHER_PREFIX_MAPPINGS": f'"{Path.cwd()}=/^velune"',
            "SWIFT_ENABLE_COMPILE_CACHE": "NO",
        })
        path.write_text(json.dumps(parameters))
    tool = os.environ["VELUNE_SWBUILD"]
    os.execv(tool, [tool, *sys.argv[1:]])


if __name__ == "__main__":
    main()
