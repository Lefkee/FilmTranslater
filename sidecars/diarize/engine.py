"""Speaker diarization engine using pyannote.audio when available."""

from __future__ import annotations

import os
import subprocess
import tempfile
from pathlib import Path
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
            "models": ["local-ecapa-diarize", "pyannote/speaker-diarization-3.1"],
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
            pipeline = Pipeline.from_pretrained(model_id, token=token) if token else Pipeline.from_pretrained(model_id)
        except Exception as exc:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"Diarization modeli yüklenemedi: {model_id}. Model erişimi/yolu kontrol edilmeli. ({exc.__class__.__name__}: {exc})",
            )
        # GPU varsa kullan; CUDA kurulumu bozuksa CPU'ya düş.
        try:
            import torch  # type: ignore

            pipeline.to(torch.device("cuda" if torch.cuda.is_available() else "cpu"))
        except Exception:
            pass
        self._pipelines[model_id] = pipeline
        return {"loaded": True, "model_id": model_id}

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._pipelines:
            del self._pipelines[model_id]
            return {"unloaded": True, "model_id": model_id}
        return {"unloaded": False, "model_id": model_id}

    def _fallback_speakers(
        self, audio_path: str, start_ms: int, end_ms: int, speaker_count: int = 1
    ) -> dict[str, Any]:
        # Pyannote erişimi yoksa iş akışını kırma. Kullanıcı konuşmacı sayısını
        # bildiyse bu sayıya göre sıralı (round-robin) konuşma sırası üret;
        # aksi hâlde tek konuşmacıya düş.
        if end_ms <= start_ms:
            try:
                import wave

                with wave.open(audio_path, "rb") as wf:
                    end_ms = int(wf.getnframes() * 1000 / max(1, wf.getframerate()))
            except Exception:
                end_ms = max(end_ms, start_ms + 1)
        count = max(1, min(20, int(speaker_count or 1)))
        speakers = {
            f"SPEAKER_{i:02d}": {
                "label": f"SPEAKER_{i:02d}",
                "segments": [],
                "embedding": [],
            }
            for i in range(count)
        }
        if count == 1:
            speakers["SPEAKER_00"]["segments"].append(
                {"start_ms": int(start_ms), "end_ms": int(end_ms)}
            )
            note = "Pyannote erişim belirteci ayarlanmamış; tek konuşmacı varsayıldı"
        else:
            # 4 saniyelik kısa konuşma bloklarını konuşmacılar arasında döndür.
            # Gerçek ses kimliği değildir; yalnızca çok sesli dubbing için kabul
            # edilebilir bir yaklaşık ayrım sağlar.
            turn_ms = 4000
            idx = 0
            for t in range(int(start_ms), int(end_ms), turn_ms):
                label = f"SPEAKER_{idx % count:02d}"
                speakers[label]["segments"].append(
                    {"start_ms": t, "end_ms": min(t + turn_ms, int(end_ms))}
                )
                idx += 1
            note = (
                f"Pyannote erişim belirteci ayarlanmamış; {count} konuşmacı için "
                "yaklaşık sıralı atama kullanıldı"
            )
        return {"speakers": list(speakers.values()), "note": note}

    def _chunk_audio(self, audio_path: str, start_ms: int, end_ms: int) -> tuple[str, bool]:
        if end_ms <= start_ms:
            return audio_path, False
        fd, out_path = tempfile.mkstemp(prefix="diarize-", suffix=".wav")
        os.close(fd)
        cmd = [
            "ffmpeg", "-y", "-v", "error",
            "-ss", f"{start_ms / 1000:.3f}",
            "-to", f"{end_ms / 1000:.3f}",
            "-i", audio_path,
            "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le",
            out_path,
        ]
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if proc.returncode != 0 or not Path(out_path).exists():
            try:
                os.remove(out_path)
            except OSError:
                pass
            return audio_path, False
        return out_path, True

    @staticmethod
    def _waveform_input(path: str) -> dict[str, Any]:
        """WAV dosyasını pyannote'un beklediği waveform sözlüğüne çevirir."""
        import wave

        import numpy as np  # type: ignore
        import torch  # type: ignore

        with wave.open(path, "rb") as wf:
            sample_rate = wf.getframerate()
            channels = wf.getnchannels()
            raw = wf.readframes(wf.getnframes())
        data = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
        if channels > 1:
            data = data.reshape(-1, channels).mean(axis=1)
        waveform = torch.from_numpy(np.ascontiguousarray(data)).unsqueeze(0)
        return {"waveform": waveform, "sample_rate": sample_rate}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        audio_path = params.get("audio_path")
        if not audio_path:
            raise EngineError("BAD_REQUEST", "audio_path gerekli.")
        options = params.get("options") or {}
        engine_name = str(
            options.get("engine") or os.environ.get("DUB_DIARIZE_ENGINE") or "local"
        ).lower()
        model_id = params.get("model_id") or (
            "pyannote/speaker-diarization-3.1" if engine_name == "pyannote" else "local-ecapa-diarize"
        )
        if model_id == "pyannote-speaker-diarization-3.1":
            model_id = "pyannote/speaker-diarization-3.1"
        if model_id.startswith("pyannote/"):
            engine_name = "pyannote"

        min_speakers = params.get("min_speakers")
        max_speakers = params.get("max_speakers")
        start_ms = max(0, int(params.get("start_ms") or 0))
        end_ms = max(start_ms, int(params.get("end_ms") or 0))
        expected_speakers = max(
            int(v) for v in (min_speakers, max_speakers) if v is not None
        ) if (min_speakers is not None or max_speakers is not None) else 1

        if engine_name != "pyannote":
            # Token gerektirmeyen varsayılan yol: yerel ECAPA gömme vektörleri +
            # VAD + kümeleme. Başarısız olursa eski tek konuşmacı davranışı.
            try:
                from .local_engine import LocalDiarizer

                return LocalDiarizer().run_job(params, progress_cb, cancel_event)
            except Exception as exc:
                reason = f"{exc.__class__.__name__}: {exc}"
                progress_cb({
                    "done_units": 1,
                    "total_units": 1,
                    "note": f"Yerel ayrıştırma başarısız, {expected_speakers} konuşmacıya düşüldü: {reason[:200]}",
                })
                result = self._fallback_speakers(audio_path, start_ms, end_ms, expected_speakers)
                result["note"] = f"Yerel ayrıştırma başarısız: {reason[:200]}"
                return result

        pipeline = self._pipelines.get(model_id)
        if pipeline is None:
            token = options.get("hf_token") or os.environ.get("HF_TOKEN") or os.environ.get("HUGGINGFACE_HUB_TOKEN")
            try:
                # Try the local cache even without a token. If the weights are
                # not cached, the gated-model error below still degrades cleanly.
                load_options = dict(options)
                if token:
                    load_options["hf_token"] = token
                self.load_model({"model_id": model_id, "options": load_options})
            except EngineError as exc:
                # Model yüklenemezse (token yoksa, erişim reddedilirse veya CUDA
                # sorunu varsa) hattı durdurma: tek konuşmacıya düş ve nedeni kaydet.
                reason = "Hugging Face erişim belirteci gerekli" if not token else str(exc)
                progress_cb({
                    "done_units": 1,
                    "total_units": 1,
                    "note": f"Diarizasyon atlandı, {expected_speakers} konuşmacıya düşüldü: {reason[:200]}",
                })
                result = self._fallback_speakers(audio_path, start_ms, end_ms, expected_speakers)
                result["note"] = f"Pyannote yüklenemedi: {result['note']} · {reason[:200]}"
                return result
            pipeline = self._pipelines[model_id]

        kwargs = {}
        if min_speakers is not None:
            kwargs["min_speakers"] = int(min_speakers)
        if max_speakers is not None:
            kwargs["max_speakers"] = int(max_speakers)

        progress_cb({"done_units": 0, "total_units": 1, "note": "Diarization başlıyor"})
        chunk_path, is_temp = self._chunk_audio(audio_path, start_ms, end_ms)
        try:
            # torchcodec bu sistemde bozuk; dosya yerine bellekteki waveform'i ver.
            model_input: Any = self._waveform_input(chunk_path)
            diarization = pipeline(model_input, **kwargs)
        except Exception as exc:
            # Model yüklü olsa bile çalışma zamanı hatasında tek konuşmacıya düş.
            progress_cb({"done_units": 1, "total_units": 1, "note": f"Diarizasyon başarısız, {expected_speakers} konuşmacıya düşüldü: {exc.__class__.__name__}"})
            return self._fallback_speakers(audio_path, start_ms, end_ms, expected_speakers)
        finally:
            if is_temp:
                try:
                    os.remove(chunk_path)
                except OSError:
                    pass

        if cancel_event.is_set():
            return {"cancelled": True, "speakers": []}

        speakers: dict[str, dict[str, Any]] = {}
        # pyannote Annotation: itertracks(yield_label=True)
        for turn, _, label in diarization.itertracks(yield_label=True):
            if cancel_event.is_set():
                break
            entry = speakers.setdefault(label, {"label": label, "segments": [], "embedding": []})
            seg_start = int(float(turn.start) * 1000) + (start_ms if is_temp else 0)
            seg_end = int(float(turn.end) * 1000) + (start_ms if is_temp else 0)
            if end_ms > start_ms:
                seg_start = max(seg_start, start_ms)
                seg_end = min(seg_end, end_ms)
            if seg_end <= seg_start:
                continue
            entry["segments"].append({
                "start_ms": seg_start,
                "end_ms": seg_end,
            })
        progress_cb({"done_units": 1, "total_units": 1, "note": "Diarization tamamlandı"})
        return {"speakers": list(speakers.values()), "cancelled": bool(cancel_event.is_set())}
