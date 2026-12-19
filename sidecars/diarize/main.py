"""Diarization sidecar entry point."""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from diarize.engine import DiarizeEngine
from dub_engine.server import EngineServer


def main() -> None:
    if len(sys.argv) < 2:
        print("Kullanım: python -m sidecars.diarize.main <socket_path>", file=sys.stderr)
        raise SystemExit(2)
    server = EngineServer(DiarizeEngine())
    server.serve(sys.argv[1])


if __name__ == "__main__":
    main()
