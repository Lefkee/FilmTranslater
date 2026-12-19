"""Video generation sidecar entry point."""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from dub_engine.server import EngineServer
from videogen.engine import VideoGenEngine


def main() -> None:
    if len(sys.argv) < 2:
        print("Kullanım: python -m sidecars.videogen.main <socket_path>", file=sys.stderr)
        raise SystemExit(2)
    server = EngineServer(VideoGenEngine())
    server.serve(sys.argv[1])


if __name__ == "__main__":
    main()
