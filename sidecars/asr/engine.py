"""ASR engine using faster-whisper/whisperx when available."""

from __future__ import annotations

import os
import shutil
from threading import Event, Lock, Thread
from time import monotonic
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error


def _estimated_load_percent(model_path: str, model_id: str, elapsed: float) -> int:
    """Estimate load progress because CTranslate2 exposes no load callback."""
    sizes = {
        "whisper-large-v3": 3_100_000_000,
        "whisper-large-v3-turbo": 1_600_000_000,
        "whisper-medium": 1_500_000_000,
        "whisper-small": 500_000_000,
    }
    expected_bytes = sizes.get(model_id, 1_000_000_000)
    try:
        if os.path.isfile(model_path):
            expected_bytes = os.path.getsize(model_path)
        elif os.path.isdir(model_path):
            model_file = os.path.join(model_path, "model.bin")
            if os.path.isfile(model_file):
                expected_bytes = os.path.getsize(model_file)
    except OSError:
        pass
    expected_seconds = max(8.0, expected_bytes / (64 * 1024 * 1024) + 4.0)
    # Keep room for initialization and kernel warmup before reporting complete.
    return max(1, min(95, int(95 * elapsed / expected_seconds)))


class ASREngine(Engine):
    name = "asr"
    version = "1.0"

    def __init__(self) -> None:
        self._models: dict[str, Any] = {}
        self._model_devices: dict[str, str] = {}
        self._model_lock = Lock()

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": ["whisper-large-v3", "whisper-medium", "whisper-small"],
            "languages": ["tr", "en", "auto"],
            "features": ["word_timestamps", "segments"],
        }

    @staticmethod
    def _prepare_catalog_snapshot(model_file: str, repo_id: str) -> str:
        """Complete a catalog's single-file download into a local FW snapshot.

        The Rust catalog downloader has already fetched model.bin. Reuse it
        and fetch only the small tokenizer/configuration files required by
        faster-whisper, avoiding a second multi-gigabyte model download.
        """
        try:
            from huggingface_hub import hf_hub_download  # type: ignore
        except Exception as exc:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"ASR model dosyası bulundu fakat Hugging Face yardımcı dosyaları için huggingface_hub gerekli: {exc}",
            ) from exc

        snapshot_dir = os.path.join(os.path.dirname(os.path.abspath(model_file)), "asr-snapshots", repo_id.replace("/", "--"))
        os.makedirs(snapshot_dir, exist_ok=True)
        local_model = os.path.join(snapshot_dir, "model.bin")
        if not os.path.isfile(local_model):
            try:
                os.link(os.path.abspath(model_file), local_model)
            except OSError:
                shutil.copyfile(model_file, local_model)

        for filename in ("config.json", "preprocessor_config.json", "tokenizer.json", "vocabulary.json"):
            if os.path.isfile(os.path.join(snapshot_dir, filename)):
                continue
            try:
                hf_hub_download(repo_id=repo_id, filename=filename, local_dir=snapshot_dir)
            except Exception:
                # Required-file validation happens when faster-whisper opens the model.
                continue
        if not os.path.isfile(os.path.join(snapshot_dir, "vocabulary.json")) and not os.path.isfile(os.path.join(snapshot_dir, "vocabulary.txt")):
            try:
                hf_hub_download(repo_id=repo_id, filename="vocabulary.txt", local_dir=snapshot_dir)
            except Exception:
                pass
        return snapshot_dir

    @staticmethod
    def _patch_pyav_open_compatibility() -> None:
        """Bridge faster-whisper releases using PyAV's removed metadata_errors option."""
        try:
            import av  # type: ignore
        except Exception:
            return
        if getattr(av.open, "_dubstudio_compat", False):
            return
        original_open = av.open

        def compatible_open(*args: Any, **kwargs: Any) -> Any:
            try:
                return original_open(*args, **kwargs)
            except TypeError as exc:
                if "metadata_errors" not in kwargs or "metadata_errors" not in str(exc):
                    raise
                kwargs.pop("metadata_errors", None)
                return original_open(*args, **kwargs)

        compatible_open._dubstudio_compat = True  # type: ignore[attr-defined]
        av.open = compatible_open

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or "whisper-large-v3"
        model_path = params.get("path") or model_id
        device = params.get("device") or "auto"
        compute_type = (params.get("options") or {}).get("compute_type")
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
        self._patch_pyav_open_compatibility()
        # CTranslate2 exposes CUDA availability directly. Select the GPU only
        # when its runtime is usable, and keep a CPU path for machines without it.
        resolved_device = device
        if device == "auto":
            try:
                import ctranslate2  # type: ignore

                resolved_device = "cuda" if ctranslate2.get_cuda_device_count() > 0 else "cpu"
            except Exception:
                resolved_device = "cpu"
        resolved_compute_type = compute_type or ("float16" if resolved_device == "cuda" else "int8")
        # faster-whisper needs the complete CTranslate2 snapshot (config,
        # tokenizer and vocabulary in addition to model.bin). The app's
        # generic catalog downloader stores just one file, so do not pass that
        # file as a model directory. Let faster-whisper resolve the canonical
        # Hugging Face snapshot into HF_HOME instead.
        canonical_repos = {
            "whisper-large-v3": "Systran/faster-whisper-large-v3",
            "whisper-large-v3-turbo": "mobiuslabsgmbh/faster-whisper-large-v3-turbo",
            "whisper-medium": "Systran/faster-whisper-medium",
            "whisper-small": "Systran/faster-whisper-small",
        }
        canonical_repo = canonical_repos.get(str(model_id))
        if canonical_repo and os.path.isfile(str(model_path)):
            model_path = self._prepare_catalog_snapshot(str(model_path), canonical_repo)
        elif canonical_repo:
            model_path = canonical_repo
        if (os.path.isabs(str(model_path)) or os.path.dirname(str(model_path))) and not os.path.exists(model_path):
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"ASR model yolu bulunamadı: {model_path}. Modeli AI Modelleri sayfasından indirip bu düğüme atayın.",
            )
        try:
            model = WhisperModel(model_path, device=resolved_device, compute_type=resolved_compute_type)
        except Exception as exc:
            # A detected GPU can still fail at model initialization (driver,
            # CUDA runtime, or insufficient VRAM). Auto mode should keep working.
            if device == "auto" and resolved_device == "cuda":
                try:
                    model = WhisperModel(model_path, device="cpu", compute_type="int8")
                    resolved_device = "cpu"
                except Exception as cpu_exc:
                    exc = cpu_exc
                else:
                    self._models[model_id] = model
                    return {"loaded": True, "model_id": model_id, "device": resolved_device}
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"ASR modeli yüklenemedi: id={model_id}, path={model_path}, device={resolved_device}, "
                f"compute_type={resolved_compute_type}. {exc.__class__.__name__}: {exc}",
            ) from exc
        self._models[model_id] = model
        self._model_devices[model_id] = resolved_device
        return {"loaded": True, "model_id": model_id, "device": resolved_device}

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._models:
            del self._models[model_id]
            self._model_devices.pop(model_id, None)
            return {"unloaded": True, "model_id": model_id}
        return {"unloaded": False, "model_id": model_id}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        audio_path = params.get("audio_path")
        if not audio_path:
            raise EngineError("BAD_REQUEST", "audio_path gerekli.")
        model_id = params.get("model_id") or "whisper-large-v3"
        language = params.get("language")
        word_timestamps = bool(params.get("word_timestamps", True))
        chunk_start_ms = max(0, int(params.get("start_ms") or 0))
        chunk_end_ms = max(0, int(params.get("end_ms") or 0))

        # ASR can spend a long time loading the model or finding the first
        # segment. Keep the UI informed during those blocking operations.
        progress_lock = Lock()
        progress_state = {"done": 0, "total": 100, "note": "ASR hazırlanıyor", "loading_model": False}
        started_at = monotonic()
        heartbeat_stop = Event()

        def report(done: int, total: int, note: str) -> None:
            with progress_lock:
                progress_state.update(done=done, total=max(1, total), note=note)
                if "loading_model" in note.lower():
                    progress_state["loading_model"] = True
                elif "model belleğe yüklendi" in note.lower() or "model hazır" in note.lower():
                    progress_state["loading_model"] = False
            progress_cb({"done_units": done, "total_units": max(1, total), "note": note})

        def heartbeat() -> None:
            while not heartbeat_stop.wait(10):
                elapsed = int(monotonic() - started_at)
                with progress_lock:
                    done = progress_state["done"]
                    total = progress_state["total"]
                    note = progress_state["note"]
                    loading_model = progress_state["loading_model"]
                if loading_model:
                    model_percent = _estimated_load_percent(
                        str(params.get("model_path") or model_id), model_id, monotonic() - started_at
                    )
                    done = max(done, int(model_percent * 0.2))
                    note = f"{model_id} bellek yükleme tahmini %{model_percent} · yüzde yaklaşık değerdir"
                if elapsed < 60:
                    elapsed_text = f"{elapsed} sn"
                else:
                    elapsed_text = f"{elapsed // 60} dk {elapsed % 60} sn"
                progress_cb({
                    "done_units": done,
                    "total_units": total,
                    "note": f"{note} · {elapsed_text} geçti, işlem sürüyor",
                })

        heartbeat_thread = Thread(target=heartbeat, name="asr-progress-heartbeat", daemon=True)
        report(0, 1, "ASR başlatılıyor; model ve ses hazırlanıyor")
        heartbeat_thread.start()

        try:
            # Only one worker should initialize a model at a time. Duplicate
            # initialization can exhaust RAM when several ASR tasks start together.
            model = self._models.get(model_id)
            if model is None:
                report(0, 100, f"{model_id} modeli belleğe yükleniyor")
                with self._model_lock:
                    model = self._models.get(model_id)
                    if model is None:
                        self.load_model({"model_id": model_id, "path": params.get("model_path") or model_id, "device": params.get("device", "auto"), "options": params.get("options") or {}})
                        model = self._models[model_id]

            transcribe_options: dict[str, Any] = {
                "language": None if language in (None, "auto") else language,
                "word_timestamps": word_timestamps,
                "vad_filter": True,
            }
            if chunk_end_ms > chunk_start_ms:
                # faster-whisper expects comma-separated start,end timestamps.
                start_s = chunk_start_ms / 1000
                end_s = chunk_end_ms / 1000
                transcribe_options["clip_timestamps"] = f"{start_s},{end_s}"
            report(20, 100, "Model belleğe yüklendi (%100); ASR başlıyor")
        except Exception as exc:
            heartbeat_stop.set()
            heartbeat_thread.join(timeout=0.2)
            if isinstance(exc, EngineError):
                raise
            raise EngineError("ASR_FAILED", f"ASR işlemi başlatılamadı: {exc.__class__.__name__}: {exc}") from exc

        total_ms = 0
        segments: list[dict[str, Any]] = []
        try:
            for load_attempt in range(2):
                segments.clear()
                try:
                    segments_iter, info = model.transcribe(audio_path, **transcribe_options)
                    total_ms = int(float(getattr(info, "duration", 0.0) or 0.0) * 1000)
                    progress_start_ms = chunk_start_ms if chunk_end_ms > chunk_start_ms else 0
                    progress_total_ms = chunk_end_ms - chunk_start_ms if chunk_end_ms > chunk_start_ms else total_ms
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
                        # clip_timestamps bazı sürümlerde zamanları klip-bağıl döndürebilir.
                        if chunk_end_ms > chunk_start_ms:
                            clip_duration_ms = chunk_end_ms - chunk_start_ms
                            if chunk_start_ms > 0 and item["end_ms"] <= clip_duration_ms + 2000 and item["start_ms"] < chunk_start_ms:
                                offset = chunk_start_ms
                                item["start_ms"] += offset
                                item["end_ms"] += offset
                                for w in item["words"]:
                                    w["start_ms"] += offset
                                    w["end_ms"] += offset
                            # Sınır dışı segmentleri filtrele / chunk'a kırp.
                            if item["end_ms"] <= chunk_start_ms or item["start_ms"] >= chunk_end_ms:
                                continue
                            item["start_ms"] = max(item["start_ms"], chunk_start_ms)
                            item["end_ms"] = min(item["end_ms"], chunk_end_ms)
                            if item["end_ms"] <= item["start_ms"]:
                                continue
                            item["words"] = [
                                w for w in item["words"]
                                if w["end_ms"] > chunk_start_ms and w["start_ms"] < chunk_end_ms
                            ]
                            for w in item["words"]:
                                w["start_ms"] = max(w["start_ms"], chunk_start_ms)
                                w["end_ms"] = min(w["end_ms"], chunk_end_ms)
                        segments.append(item)
                        audio_ratio = min(1.0, max(0, item["end_ms"] - progress_start_ms) / progress_total_ms) if progress_total_ms > 0 else 1.0
                        progress_done = 20 + round(audio_ratio * 80)
                        report(progress_done, 100, f"Konuşma çözümleniyor · {len(segments)}. parça")
                    break
                except Exception as exc:
                    is_cuda_runtime_error = any(marker in str(exc).lower() for marker in ("libcublas", "libcudnn", "cuda driver"))
                    if not is_cuda_runtime_error or load_attempt > 0 or params.get("device", "auto") != "auto":
                        raise
                    report(5, 100, "CUDA çalışma zamanı kullanılamıyor; CPU moduna geçiliyor")
                    self._models.pop(model_id, None)
                    self._model_devices.pop(model_id, None)
                    self.load_model({
                        "model_id": model_id,
                        "path": params.get("model_path") or model_id,
                        "device": "cpu",
                        "options": params.get("options") or {},
                    })
                    model = self._models[model_id]
                    report(20, 100, "Model CPU belleğine yüklendi; ASR başlıyor")
            else:
                raise EngineError("ASR_FAILED", "ASR modeli CPU modunda da başlatılamadı.")
        finally:
            heartbeat_stop.set()
            heartbeat_thread.join(timeout=0.2)

        return {
            "segments": segments,
            "language": getattr(info, "language", language) or "unknown",
            "duration_ms": total_ms,
        }
