"""Separation sidecar entry point."""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from separate.engine import SeparateEngine
from dub_engine.server import EngineServer


def main() -> None:
    if len(sys.argv) < 2:
        print("Kullanım: python -m sidecars.separate.main <socket_path>", file=sys.stderr)
        raise SystemExit(2)
    server = EngineServer(SeparateEngine())
    server.serve(sys.argv[1])


if __name__ == "__main__":
    main()
