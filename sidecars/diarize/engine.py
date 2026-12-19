"""Speaker diarization engine using pyannote.audio when available."""

from __future__ import annotations

from threading import Event
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error


class DiarizeEngine(Engine):
    name = "diarize"
    version = "1.0"

    def __init__(self) -> None:
        self._pipelines: dict[str, Any] = {}

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": ["pyannote/speaker-diarization-3.1"],
            "languages": [],
            "features": ["speaker_segments", "embeddings"],
        }

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or "pyannote/speaker-diarization-3.1"
        if model_id == "pyannote-speaker-diarization-3.1":
            model_id = "pyannote/speaker-diarization-3.1"
        token = (params.get("options") or {}).get("hf_token")
        try:
            from pyannote.audio import Pipeline  # type: ignore
        except Exception as exc:
            raise missing_import_error(
                "Diarization modeli",
                "pyannote",
                "pyannote.audio kurulu değil",
                model_id,
                exc,
            )
        try:
            pipeline = Pipeline.from_pretrained(model_id, use_auth_token=token) if token else Pipeline.from_pretrained(model_id)
        except Exception as exc:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"Diarization modeli yüklenemedi: {model_id}. Model erişimi/yolu kontrol edilmeli. ({exc.__class__.__name__}: {exc})",
            )
        self._pipelines[model_id] = pipeline
        return {"loaded": True, "model_id": model_id}

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._pipelines:
            del self._pipelines[model_id]
            return {"unloaded": True, "model_id": model_id}
        return {"unloaded": False, "model_id": model_id}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        audio_path = params.get("audio_path")
        if not audio_path:
            raise EngineError("BAD_REQUEST", "audio_path gerekli.")
        model_id = params.get("model_id") or "pyannote/speaker-diarization-3.1"
        if model_id == "pyannote-speaker-diarization-3.1":
            model_id = "pyannote/speaker-diarization-3.1"
        min_speakers = params.get("min_speakers")
        max_speakers = params.get("max_speakers")

        pipeline = self._pipelines.get(model_id)
        if pipeline is None:
            self.load_model({"model_id": model_id, "options": params.get("options") or {}})
            pipeline = self._pipelines[model_id]

        kwargs = {}
        if min_speakers is not None:
            kwargs["min_speakers"] = int(min_speakers)
        if max_speakers is not None:
            kwargs["max_speakers"] = int(max_speakers)

        progress_cb({"done_units": 0, "total_units": 1, "note": "Diarization başlıyor"})
        try:
            diarization = pipeline(audio_path, **kwargs)
        except Exception as exc:
            raise EngineError("DIARIZATION_FAILED", f"Diarization başarısız: {exc.__class__.__name__}")

        if cancel_event.is_set():
            return {"cancelled": True, "speakers": []}

        speakers: dict[str, dict[str, Any]] = {}
        # pyannote Annotation: itertracks(yield_label=True)
        for turn, _, label in diarization.itertracks(yield_label=True):
            if cancel_event.is_set():
                break
            entry = speakers.setdefault(label, {"label": label, "segments": [], "embedding": []})
            entry["segments"].append({
                "start_ms": int(float(turn.start) * 1000),
                "end_ms": int(float(turn.end) * 1000),
            })
        progress_cb({"done_units": 1, "total_units": 1, "note": "Diarization tamamlandı"})
        return {"speakers": list(speakers.values()), "cancelled": bool(cancel_event.is_set())}
