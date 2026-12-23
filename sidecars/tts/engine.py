"""TTS engine using Coqui XTTS-v2 when available."""

from __future__ import annotations

import wave
from pathlib import Path
from threading import Event
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error


def _wav_duration_ms(path: Path) -> int:
    try:
        with wave.open(str(path), "rb") as wf:
            frames = wf.getnframes()
            rate = wf.getframerate() or 1
            return int(frames * 1000 / rate)
    except Exception:
        return 0


class TTSEngine(Engine):
    name = "tts"
    version = "1.1"

    def __init__(self) -> None:
        self._models: dict[str, Any] = {}

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": [
                "tts_models/multilingual/multi-dataset/xtts_v2",
                "piper-tr-fahrettin-medium",
                "piper-tr-dfki-medium",
                "piper-tr-fettah-medium",
                "piper-tr-ilkiz-medium",
                "piper-tr-cem-medium",
                "piper-tr-antalia-medium",
            ],
            "languages": ["tr", "en", "es", "fr", "de", "it", "pt", "pl", "ru", "ar", "zh-cn", "ja", "ko", "hi"],
            "features": ["voice_clone", "piper_onnx", "speed", "emotion_tag"],
        }

    def _is_piper(self, model_id: str, model_path: str | None) -> bool:
        return model_id.startswith("piper") or (bool(model_path) and str(model_path).endswith(".onnx"))

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or "tts_models/multilingual/multi-dataset/xtts_v2"
        if model_id == "xtts-v2":
            model_id = "tts_models/multilingual/multi-dataset/xtts_v2"
        model_path = params.get("model_path") or params.get("path")

        if self._is_piper(model_id, model_path):
            try:
                from piper.voice import PiperVoice  # type: ignore
            except Exception as exc:
                raise missing_import_error(
                    "Piper TTS",
                    "piper",
                    "piper-tts paketi kurulu değil",
                    model_id,
                    exc,
                )
            onnx_path = Path(str(model_path or model_id))
            if not onnx_path.exists():
                raise EngineError(
                    "MODEL_UNAVAILABLE",
                    f"Piper ses modeli indirilmemiş: {model_id} ({onnx_path}).",
                )
            try:
                voice = PiperVoice.load(str(onnx_path))
            except Exception as exc:
                raise EngineError(
                    "MODEL_UNAVAILABLE",
                    f"Piper ses modeli yüklenemedi: {model_id}. ({exc.__class__.__name__}: {exc})",
                )
            self._models[model_id] = ("piper", voice)
            return {"loaded": True, "model_id": model_id, "backend": "piper"}

        try:
            from TTS.api import TTS  # type: ignore
        except Exception as exc:
            raise missing_import_error(
                "TTS modeli",
                "TTS",
                "Coqui TTS paketi kurulu değil",
                model_id,
                exc,
            )
        try:
            import torch  # type: ignore

            use_gpu = torch.cuda.is_available()
        except Exception:
            use_gpu = False
        try:
            tts = TTS(model_id, gpu=use_gpu)
        except Exception as exc:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"TTS modeli yüklenemedi: {model_id} (device={'cuda' if use_gpu else 'cpu'}). "
                f"Model dosyası indirilmemiş olabilir. ({exc.__class__.__name__}: {exc})",
            )
        self._models[model_id] = ("xtts", tts)
        return {"loaded": True, "model_id": model_id, "backend": "xtts", "device": "cuda" if use_gpu else "cpu"}

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._models:
            del self._models[model_id]
            return {"unloaded": True, "model_id": model_id}
        return {"unloaded": False, "model_id": model_id}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        text = (params.get("text") or "").strip()
        speaker_wav = params.get("speaker_wav")
        out_path = params.get("out_path")
        language = params.get("language") or "tr"
        model_id = params.get("model_id") or "tts_models/multilingual/multi-dataset/xtts_v2"
        if model_id == "xtts-v2":
            model_id = "tts_models/multilingual/multi-dataset/xtts_v2"
        model_path = params.get("model_path") or params.get("path")
        speed = float(params.get("speed", 1.0))
        consent_confirmed = bool(params.get("consent_confirmed", False))

        if not text:
            raise EngineError("BAD_REQUEST", "text gerekli.")
        if not out_path:
            raise EngineError("BAD_REQUEST", "out_path gerekli.")
        if speaker_wav and not consent_confirmed:
            raise EngineError(
                "CONSENT_REQUIRED",
                "Referans sesle klonlama için consent_confirmed=true gerekli. Onay olmadan ses klonlama yapılamaz.",
            )

        if cancel_event.is_set():
            return {"cancelled": True}

        loaded = self._models.get(model_id)
        if loaded is None:
            self.load_model({"model_id": model_id, "model_path": model_path, "options": params.get("options") or {}})
            loaded = self._models[model_id]

        backend, model = loaded
        out = Path(out_path)
        out.parent.mkdir(parents=True, exist_ok=True)
        progress_cb({"done_units": 0, "total_units": 1, "note": "TTS sentezleniyor"})

        try:
            if backend == "piper":
                from piper.config import SynthesisConfig  # type: ignore

                speed = max(0.65, min(1.4, speed))
                synth_config = SynthesisConfig(
                    length_scale=1.0 / speed,
                    noise_scale=float(params.get("noise_scale", 0.667)),
                    noise_w_scale=float(params.get("noise_w_scale", 0.8)),
                    sentence_silence=float(params.get("sentence_silence", 0.0)),
                )
                with wave.open(str(out), "wb") as wf:
                    model.synthesize_wav(text, wf, syn_config=synth_config)
            else:
                kwargs: dict[str, Any] = {
                    "text": text,
                    "language": language,
                    "file_path": str(out),
                    "speed": speed,
                }
                if speaker_wav:
                    kwargs["speaker_wav"] = speaker_wav
                model.tts_to_file(**kwargs)
        except Exception as exc:
            raise EngineError("TTS_FAILED", f"TTS sentezi başarısız: {exc.__class__.__name__}")

        if cancel_event.is_set():
            return {"cancelled": True, "audio_path": str(out)}

        duration_ms = _wav_duration_ms(out)
        # Try to read sample rate
        sample_rate = 24000
        try:
            with wave.open(str(out), "rb") as wf:
                sample_rate = wf.getframerate()
        except Exception:
            pass
        progress_cb({"done_units": 1, "total_units": 1, "note": "TTS tamamlandı"})
        return {"audio_path": str(out), "duration_ms": duration_ms, "sample_rate": sample_rate}
