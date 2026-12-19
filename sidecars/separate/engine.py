"""Source separation engine using demucs when available, with ffmpeg normalization."""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import threading
import time
from pathlib import Path
from threading import Event
from typing import Any
import sys

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error


def _run(cmd: list[str]) -> None:
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        tail = (proc.stderr or proc.stdout or "").strip()[-500:]
        raise EngineError("FFMPEG_FAILED", f"Komut başarısız: {' '.join(cmd[:2])}. {tail}")


def _probe_duration_ms(path: Path) -> int:
    proc = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "json", str(path)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0:
        return 0
    try:
        data = json.loads(proc.stdout)
        return int(float(data["format"]["duration"]) * 1000)
    except Exception:
        return 0


def _probe_sample_rate(path: Path) -> int:
    proc = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=sample_rate", "-of", "json", str(path)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0:
        return 44100
    try:
        data = json.loads(proc.stdout)
        return int(data["streams"][0]["sample_rate"])
    except Exception:
        return 44100


def _fmt_ms(ms: int) -> str:
    secs = max(0, ms) // 1000
    h = secs // 3600
    m = (secs % 3600) // 60
    s = secs % 60
    return f"{h:02d}:{m:02d}:{s:02d}" if h > 0 else f"{m:02d}:{s:02d}"


def _run_demucs_with_progress(
    cmd: list[str],
    total_ms: int,
    progress_cb: ProgressCallback,
    cancel_event: Event,
) -> tuple[int, str]:
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
    tail_chunks: list[str] = []
    state = {"total_passes": 1, "pass_idx": 1, "last_pct": 0, "last_emit": 0.0}
    lock = threading.Lock()
    bag_re = re.compile(r"bag of (\d+) models", re.IGNORECASE)
    tqdm_re = re.compile(r"(\d+)%\|[^|]*\|\s*([\d.]+)\s*/\s*([\d.]+)")
    pct_re = re.compile(r"(\d+)%\|")

    def handle_line(line: str) -> None:
        if not line:
            return
        with lock:
            tail_chunks.append(line)
            if len(tail_chunks) > 40:
                del tail_chunks[: len(tail_chunks) - 40]
            bag_m = bag_re.search(line)
            if bag_m:
                state["total_passes"] = max(1, int(bag_m.group(1)))

            frac = None
            m = tqdm_re.search(line)
            if m:
                pct = int(m.group(1))
                done_s = float(m.group(2))
                tot_s = float(m.group(3))
                if tot_s > 0:
                    frac = max(0.0, min(1.0, done_s / tot_s))
                else:
                    frac = max(0.0, min(1.0, pct / 100.0))
            else:
                pm = pct_re.search(line)
                if pm:
                    pct = int(pm.group(1))
                    frac = max(0.0, min(1.0, pct / 100.0))

            if frac is None:
                return
            pct_now = int(round(frac * 100))
            if state["last_pct"] >= 70 and pct_now + 30 <= state["last_pct"]:
                state["pass_idx"] = min(state["total_passes"], state["pass_idx"] + 1)
            state["last_pct"] = pct_now

            now = time.monotonic()
            if now - state["last_emit"] < 0.45 and pct_now < 100:
                return
            state["last_emit"] = now

            tot_passes = state["total_passes"]
            pass_idx = state["pass_idx"]
            overall_frac = max(0.0, min(1.0, (pass_idx - 1 + frac) / tot_passes))
            if total_ms > 0:
                done_units = int(round(overall_frac * total_ms))
                total_units = total_ms
                pos_ms = int(round(frac * total_ms))
                if tot_passes > 1:
                    note = f"Demucs ({pass_idx}/{tot_passes}): {_fmt_ms(done_units)} / {_fmt_ms(total_units)} (geçiş {_fmt_ms(pos_ms)})"
                else:
                    note = f"Demucs ayrıştırma: {_fmt_ms(done_units)} / {_fmt_ms(total_units)}"
            else:
                done_units = int(round(overall_frac * 100))
                total_units = 100
                note = f"Demucs ayrıştırma: %{done_units}"
            progress_cb({"done_units": done_units, "total_units": total_units, "note": note})

    def drain(stream: Any) -> None:
        if stream is None:
            return
        buf = bytearray()
        while True:
            ch = stream.read(1)
            if not ch:
                if buf:
                    handle_line(buf.decode("utf-8", errors="replace").strip())
                break
            if ch in (b"\r", b"\n"):
                if buf:
                    handle_line(buf.decode("utf-8", errors="replace").strip())
                    buf.clear()
            else:
                buf.extend(ch)

    t_out = threading.Thread(target=drain, args=(proc.stdout,), daemon=True)
    t_err = threading.Thread(target=drain, args=(proc.stderr,), daemon=True)
    t_out.start()
    t_err.start()

    while proc.poll() is None:
        if cancel_event.is_set():
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
            break
        time.sleep(0.2)

    t_out.join(timeout=2)
    t_err.join(timeout=2)
    for stream in (proc.stdout, proc.stderr):
        try:
            if stream is not None:
                stream.close()
        except Exception:
            pass
    rc = proc.wait()
    tail = "\n".join(tail_chunks)[-500:]
    return rc, tail


class SeparateEngine(Engine):
    name = "separate"
    version = "1.0"

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": ["htdemucs", "htdemucs_ft", "mdx_extra"],
            "languages": [],
            "features": ["dialogue_background_split", "ffmpeg_normalize"],
        }

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        audio_path = params.get("audio_path")
        out_dir = params.get("out_dir") or params.get("output_dir")
        model_id = params.get("model_id") or "htdemucs"
        if model_id == "demucs-htdemucs":
            model_id = "htdemucs"
        if not audio_path:
            raise EngineError("BAD_REQUEST", "audio_path gerekli.")
        if not out_dir:
            raise EngineError("BAD_REQUEST", "out_dir gerekli.")

        inp = Path(audio_path)
        out = Path(out_dir)
        out.mkdir(parents=True, exist_ok=True)
        if not inp.exists():
            raise EngineError("BAD_REQUEST", f"Ses dosyası bulunamadı: {inp}")

        try:
            import demucs.separate  # type: ignore
        except Exception as exc:
            raise missing_import_error(
                "Ayrıştırma modeli",
                "demucs",
                "demucs kurulu değil",
                model_id,
                exc,
            )

        if shutil.which("ffmpeg") is None:
            raise EngineError("MODEL_UNAVAILABLE", "ffmpeg bulunamadı; ayrıştırma çıktısı normalize edilemiyor.")

        input_duration_ms = _probe_duration_ms(inp)
        if input_duration_ms > 0:
            progress_cb({
                "done_units": 0,
                "total_units": input_duration_ms,
                "note": f"Demucs ayrıştırma hazırlanıyor (00:00 / {_fmt_ms(input_duration_ms)})",
            })
        else:
            progress_cb({"done_units": 0, "total_units": 100, "note": "Demucs ayrıştırma başlıyor"})
        tmp_out = out / "_demucs"
        tmp_out.mkdir(parents=True, exist_ok=True)
        cmd = [sys.executable, "-m", "demucs.separate", "-n", model_id, "-o", str(tmp_out), str(inp)]
        rc, tail = _run_demucs_with_progress(cmd, input_duration_ms, progress_cb, cancel_event)
        if cancel_event.is_set():
            return {"cancelled": True}
        if rc != 0:
            raise EngineError("SEPARATION_FAILED", f"Demucs ayrıştırma başarısız: {tail or 'bilinmeyen hata'}")

        # demucs output layout: <tmp_out>/<model>/<trackname>/{vocals,drums,bass,other}.wav
        track = inp.stem
        base = tmp_out / model_id / track
        vocals = base / "vocals.wav"
        other = base / "other.wav"
        drums = base / "drums.wav"
        bass = base / "bass.wav"
        if not vocals.exists():
            raise EngineError("SEPARATION_FAILED", "Demucs çıktısında vocals.wav bulunamadı.")

        if input_duration_ms > 0:
            progress_cb({
                "done_units": input_duration_ms,
                "total_units": input_duration_ms,
                "note": "Arka plan ve diyalog kanalları normalize ediliyor",
            })
        else:
            progress_cb({"done_units": 90, "total_units": 100, "note": "Arka plan miksleniyor"})
        dialogue_wav = out / "dialogue.wav"
        background_wav = out / "background.wav"

        # Normalize dialogue to wav pcm_s16le
        _run(["ffmpeg", "-y", "-i", str(vocals), "-ac", "2", "-ar", "44100", "-c:a", "pcm_s16le", str(dialogue_wav)])
        if cancel_event.is_set():
            return {"cancelled": True}

        # Mix non-vocal stems into background. If missing, create silence from vocals length.
        present = [p for p in [drums, bass, other] if p.exists()]
        if present:
            if len(present) == 1:
                _run(["ffmpeg", "-y", "-i", str(present[0]), "-ac", "2", "-ar", "44100", "-c:a", "pcm_s16le", str(background_wav)])
            else:
                inputs: list[str] = []
                for p in present:
                    inputs += ["-i", str(p)]
                amix = f"amix=inputs={len(present)}:normalize=0"
                _run(["ffmpeg", "-y", *inputs, "-filter_complex", amix, "-ac", "2", "-ar", "44100", "-c:a", "pcm_s16le", str(background_wav)])
        else:
            _run(["ffmpeg", "-y", "-i", str(vocals), "-af", "volume=0", "-ac", "2", "-ar", "44100", "-c:a", "pcm_s16le", str(background_wav)])

        duration_ms = _probe_duration_ms(dialogue_wav)
        sample_rate = _probe_sample_rate(dialogue_wav)
        final_total = duration_ms or input_duration_ms or 100
        progress_cb({"done_units": final_total, "total_units": final_total, "note": "Ayrıştırma tamamlandı"})
        return {
            "dialogue_wav": str(dialogue_wav),
            "background_wav": str(background_wav),
            "sample_rate": sample_rate,
            "duration_ms": duration_ms,
        }
