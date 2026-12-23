#!/usr/bin/env python3
"""Konuşmacı ayrımını komut satırından çalıştırır (token gerektirmez).

Örnek:
  .dubstudio/venvs/diarize/bin/python sidecars/diarize/cli.py \
      "İndirilenler/Minecraft...mp4" --speakers 0 --device cpu --pretty
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from threading import Event

# Sidecar paketlerini PYTHONPATH olmadan da bul.
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from diarize.engine import DiarizeEngine  # noqa: E402


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Yerel ECAPA + VAD + kümeleme ile konuşmacı ayrımı (HF token'suz)."
    )
    p.add_argument("audio", help="Ses/video dosyası")
    p.add_argument(
        "--speakers", type=int, default=0,
        help="Beklenen konuşmacı sayısı. 0 = otomatik tahmin (varsayılan).",
    )
    p.add_argument("--min-speakers", type=int, default=None)
    p.add_argument("--max-speakers", type=int, default=None)
    p.add_argument(
        "--device", choices=["cpu", "auto", "cuda"], default="auto",
        help="cpu: VRAM kullanmaz (önerilen). auto: yeterli boş VRAM varsa GPU. cuda: zorla GPU.",
    )
    p.add_argument("--start-ms", type=int, default=0)
    p.add_argument("--end-ms", type=int, default=0)
    p.add_argument("--out", default=None, help="JSON çıktı dosyası (varsayılan: stdout)")
    p.add_argument("--pretty", action="store_true", help="JSON'u girintili yaz")
    p.add_argument("--progress", action="store_true", help="İlerlemeyi stderr'e yaz")
    p.add_argument(
        "--engine", choices=["local", "pyannote"], default="local",
        help="local=token'suz (varsayılan), pyannote=HF belirteci gerektirir.",
    )
    return p


def main() -> int:
    args = build_parser().parse_args()
    audio = Path(args.audio).expanduser()
    if not audio.is_file():
        print(f"Dosya bulunamadı: {audio}", file=sys.stderr)
        return 2

    if args.speakers > 0:
        min_speakers = max_speakers = args.speakers
    else:
        min_speakers = args.min_speakers
        max_speakers = args.max_speakers

    params = {
        "audio_path": str(audio),
        "model_id": "local-ecapa-diarize" if args.engine == "local" else "pyannote/speaker-diarization-3.1",
        "start_ms": args.start_ms,
        "end_ms": args.end_ms,
        "options": {"engine": args.engine, "device": args.device},
    }
    if min_speakers is not None:
        params["min_speakers"] = min_speakers
    if max_speakers is not None:
        params["max_speakers"] = max_speakers

    def progress(msg: dict) -> None:
        if args.progress:
            print(json.dumps(msg, ensure_ascii=False), file=sys.stderr, flush=True)

    result = DiarizeEngine().run_job(params, progress, Event())
    text = json.dumps(
        result, ensure_ascii=False, indent=2 if args.pretty else None
    )
    if args.out:
        out = Path(args.out).expanduser()
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text + "\n", encoding="utf-8")
        print(f"Yazıldı: {out}", file=sys.stderr)
    else:
        print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
