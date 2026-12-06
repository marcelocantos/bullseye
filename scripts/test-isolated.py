# Copyright 2026 Marcelo Cantos
# SPDX-License-Identifier: Apache-2.0

"""Run the workspace tests and refuse writes to the default external root."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="bullseye-test-leaks-") as directory:
        root = Path(directory)
        env = dict(os.environ, BULLSEYE_DATA_DIR=str(root), BULLSEYE_GITHUB_AUTO_LINK="0")
        result = subprocess.run(["cargo", "test", "--workspace", *sys.argv[1:]], env=env)
        leaked = sorted(str(path.relative_to(root)) for path in root.rglob("*"))
        if leaked:
            print("FAIL: tests wrote into the default external root:", file=sys.stderr)
            for path in leaked:
                print(f"  {path}", file=sys.stderr)
            return 1
        print("PASS: default external root stayed empty", flush=True)
        return result.returncode


if __name__ == "__main__":
    sys.exit(main())
