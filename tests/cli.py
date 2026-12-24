"""Run the same scripted agents on systems without shebang support."""

import os
import sys
from pathlib import Path
from unittest.mock import patch


def fake_cli(case):
    if os.name == "nt":
        def command(args):
            script = Path(os.environ["PATH"]) / args[0]
            return [sys.executable, "-I", "-X", "utf8", str(script), *args[1:]]

        case.enterContext(patch("nightwire.runners._native_args", command))
