"""Audio enhancement/post-processing engine using ffmpeg CLI only."""

from __future__ import annotations

import json
import math
import re
import shutil
import subprocess
from pathlib import Path
from threading import Event
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError


class EnhanceEngine(Engine):
    name = "enhance"
    version = "1.0"

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": [],
            "languages": [],
            "features": ["loudnorm", "eq", "deesser", "light_reverb", "trim_pad"],
        }

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        input_wav = params.get("input_wav")
        out_wav = params.get("out_wav")
        if not input_wav or not out_wav:
            raise EngineError("BAD_REQUEST", "input_wav ve out_wav gerekli.")
        if shutil.which("ffmpeg") is None:
            raise EngineError("MODEL_UNAVAILABLE", "ffmpeg bulunamadı (/usr/bin/ffmpeg bekleniyor).")

        inp = Path(input_wav)
        out = Path(out_wav)
        if not inp.exists():
            raise EngineError("BAD_REQUEST", f"Girdi dosyası bulunamadı: {inp}")
        out.parent.mkdir(parents=True, exist_ok=True)

        target_lufs = float(params.get("target_lufs", -23.0))
        target_duration_ms = params.get("target_duration_ms")
        eq = params.get("eq", "gentle")
        deesser = bool(params.get("deesser", True))
        light_reverb = bool(params.get("light_reverb", False))

        filters: list[str] = []
        # Mild EQ presets
        if eq == "gentle":
            filters.append("highpass=f=80")
            filters.append("lowpass=f=12000")
            filters.append("equalizer=f=3000:t=q:w=1.0:g=-2")
        elif eq == "voice":
            filters.append("highpass=f=100")
            filters.append("equalizer=f=200:t=q:w=1.0:g=-2")
            filters.append("equalizer=f=3500:t=q:w=1.0:g=2")
        # Simple de-esser approximation
        if deesser:
            filters.append("equalizer=f=6500:t=q:w=1.5:g=-4")
        if light_reverb:
            # small room feel; subtle
            filters.append("aecho=0.8:0.7:20:0.15")

        # Duration fit (trim/pad) if requested
        if target_duration_ms is not None:
            target_s = max(0.0, float(target_duration_ms) / 1000.0)
            filters.append(f"apad=whole_dur={target_s:.3f}")
            # atrim must be after pad to cap
            filters.append(f"atrim=0:{target_s:.3f}")
            filters.append("asetpts=N/SR/TB")

        # loudnorm two-pass would be ideal; single pass with measurement is used.
        filters.append(f"loudnorm=I={target_lufs}:TP=-1.5:LRA=11:print_format=json")

        af = ",".join(filters)
        progress_cb({"done_units": 0, "total_units": 2, "note": "ffmpeg iyileştirme başlıyor"})
        if cancel_event.is_set():
            return {"cancelled": True}

        cmd = [
            "ffmpeg", "-y", "-i", str(inp),
            "-af", af,
            "-ar", "48000", "-ac", "2", "-c:a", "pcm_s16le",
            str(out),
        ]
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if cancel_event.is_set():
            return {"cancelled": True}
        if proc.returncode != 0:
            tail = (proc.stderr or proc.stdout or "").strip()[-600:]
            raise EngineError("ENHANCE_FAILED", f"ffmpeg iyileştirme başarısız: {tail}")

        progress_cb({"done_units": 1, "total_units": 2, "note": "Ses ölçülüyor"})
        lufs_measured = self._parse_lufs(proc.stderr or "")
        duration_ms = self._probe_duration_ms(out)
        progress_cb({"done_units": 2, "total_units": 2, "note": "İyileştirme tamamlandı"})
        return {
            "audio_path": str(out),
            "duration_ms": duration_ms,
            "lufs_measured": lufs_measured,
        }

    def _parse_lufs(self, stderr: str) -> float | None:
        # loudnorm print_format=json emits a JSON block at the end.
        m = re.search(r"\{[\s\S]*?\"input_i\"\s*:\s*\"?([-0-9.]+)\"?[\s\S]*?\}", stderr)
        if not m:
            # fallback: try to parse last json object
            blocks = re.findall(r"\{[\s\S]*?\}", stderr)
            for block in reversed(blocks):
                if '"input_i"' in block:
                    try:
                        obj = json.loads(block)
                        value = float(obj.get("input_i"))
                        return value if math.isfinite(value) else None
                    except Exception:
                        continue
            return None
        # try full object parse
        blocks = re.findall(r"\{[\s\S]*?\}", stderr)
        for block in reversed(blocks):
            if '"input_i"' in block:
                try:
                    obj = json.loads(block)
                    val = obj.get("input_i")
                    value = float(val) if val is not None else None
                    return value if value is not None and math.isfinite(value) else None
                except Exception:
                    pass
        try:
            value = float(m.group(1))
            return value if math.isfinite(value) else None
        except Exception:
            return None

    def _probe_duration_ms(self, path: Path) -> int:
        proc = subprocess.run(
            ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "json", str(path)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        if proc.returncode != 0:
            return 0
        try:
            data = json.loads(proc.stdout)
            return int(float(data["format"]["duration"]) * 1000)
        except Exception:
            return 0
