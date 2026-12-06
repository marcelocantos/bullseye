# Copyright 2026 Marcelo Cantos
# SPDX-License-Identifier: Apache-2.0

"""Run tests (or --command CMD...) without touching the default external root."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main() -> int:
    args = sys.argv[1:]
    command = args[1:] if args[:1] == ["--command"] else ["cargo", "test", "--workspace", *args]
    if not command:
        print("--command requires an executable", file=sys.stderr)
        return 2
    with tempfile.TemporaryDirectory(prefix="bullseye-test-leaks-") as directory:
        root = Path(directory)
        env = dict(os.environ, BULLSEYE_DATA_DIR=str(root), BULLSEYE_GITHUB_AUTO_LINK="0")
        result = subprocess.run(command, env=env)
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
