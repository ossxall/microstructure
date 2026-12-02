#!/usr/bin/env python3
"""Arranca el feed directamente con ``python bin/feed/run.py``."""

import sys
from pathlib import Path

FEED_DIR = Path(__file__).resolve().parent
BIN_DIR = str(FEED_DIR.parent)

# Avoid resolving the local feed/websocket.py as the third-party
# ``websocket-client`` module when this launcher is run from bin/feed/.
sys.path[:] = [
    entry
    for entry in sys.path
    if Path(entry or ".").resolve() != FEED_DIR
]
if BIN_DIR not in sys.path:
    sys.path.insert(0, BIN_DIR)

from feed.cli import run


if __name__ == "__main__":
    run()
