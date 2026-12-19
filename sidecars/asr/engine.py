"""ASR engine using faster-whisper/whisperx when available."""

from __future__ import annotations

from threading import Event
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error


class ASREngine(Engine):
    name = "asr"
    version = "1.0"

    def __init__(self) -> None:
        self._models: dict[str, Any] = {}

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": ["whisper-large-v3", "whisper-medium", "whisper-small"],
            "languages": ["tr", "en", "auto"],
            "features": ["word_timestamps", "segments"],
        }

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or "whisper-large-v3"
        model_path = params.get("path") or model_id
        device = params.get("device") or "auto"
        compute_type = (params.get("options") or {}).get("compute_type", "int8")
        try:
            from faster_whisper import WhisperModel  # type: ignore
        except Exception as exc:
            raise missing_import_error(
                "ASR modeli",
                "faster_whisper",
                "faster-whisper kurulu değil veya yüklenemedi",
                model_id,
                exc,
            )
        resolved_device = "cpu" if device == "auto" else device
        try:
            model = WhisperModel(model_path, device=resolved_device, compute_type=compute_type)
        except Exception as exc:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"ASR modeli yüklenemedi: {model_id}. Model dosyası yok veya cihaz uyumsuz. ({exc.__class__.__name__}: {exc})",
            )
        self._models[model_id] = model
        return {"loaded": True, "model_id": model_id, "device": resolved_device}

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._models:
            del self._models[model_id]
            return {"unloaded": True, "model_id": model_id}
        return {"unloaded": False, "model_id": model_id}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        audio_path = params.get("audio_path")
        if not audio_path:
            raise EngineError("BAD_REQUEST", "audio_path gerekli.")
        model_id = params.get("model_id") or "whisper-large-v3"
        language = params.get("language")
        word_timestamps = bool(params.get("word_timestamps", True))

        model = self._models.get(model_id)
        if model is None:
            # Lazy load on demand.
            self.load_model({"model_id": model_id, "path": params.get("model_path") or model_id, "device": params.get("device", "auto"), "options": params.get("options") or {}})
            model = self._models[model_id]

        try:
            segments_iter, info = model.transcribe(
                audio_path,
                language=None if language in (None, "auto") else language,
                word_timestamps=word_timestamps,
                vad_filter=True,
            )
        except Exception as exc:
            raise EngineError("ASR_FAILED", f"Transkripsiyon başlatılamadı: {exc.__class__.__name__}")

        segments = []
        total_duration = float(getattr(info, "duration", 0.0) or 0.0)
        total_ms = int(total_duration * 1000)
        for idx, seg in enumerate(segments_iter):
            if cancel_event.is_set():
                return {"cancelled": True, "segments": segments, "language": getattr(info, "language", language), "duration_ms": total_ms}
            words = []
            if word_timestamps and getattr(seg, "words", None):
                for w in seg.words:
                    words.append({
                        "word": w.word,
                        "start_ms": int(float(w.start) * 1000),
                        "end_ms": int(float(w.end) * 1000),
                    })
            item = {
                "idx": idx,
                "start_ms": int(float(seg.start) * 1000),
                "end_ms": int(float(seg.end) * 1000),
                "text": (seg.text or "").strip(),
                "confidence": float(getattr(seg, "avg_logprob", 0.0) or 0.0),
                "words": words,
            }
            segments.append(item)
            progress_cb({
                "done_units": item["end_ms"],
                "total_units": total_ms or item["end_ms"],
                "note": f"ASR segment {idx + 1}",
            })

        return {
            "segments": segments,
            "language": getattr(info, "language", language) or "unknown",
            "duration_ms": total_ms,
        }
