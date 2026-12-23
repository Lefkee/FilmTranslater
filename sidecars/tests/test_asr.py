"""Focused tests for ASR model loading and job progress."""

from __future__ import annotations

import sys
import tempfile
import types
import unittest
from threading import Event
from unittest.mock import patch

ROOT = __import__("pathlib").Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "sidecars"))

from asr.engine import ASREngine, _estimated_load_percent  # noqa: E402
from dub_engine.errors import EngineError  # noqa: E402


class ASREngineTests(unittest.TestCase):
    def test_model_load_percentage_is_estimated_and_bounded(self):
        low = _estimated_load_percent("/missing/model.bin", "whisper-large-v3", 10)
        high = _estimated_load_percent("/missing/model.bin", "whisper-large-v3", 10_000)
        self.assertGreater(low, 0)
        self.assertLess(low, 95)
        self.assertEqual(high, 95)

    def test_job_lazily_loads_given_model_path(self):
        received = {}

        class FakeModel:
            def __init__(self, path, **kwargs):
                received.update(path=path, **kwargs)

            def transcribe(self, _audio_path, **_kwargs):
                return iter([]), types.SimpleNamespace(duration=0.0, language="tr")

        engine = ASREngine()
        with tempfile.NamedTemporaryFile() as model_file:
            with patch.dict(sys.modules, {"faster_whisper": types.SimpleNamespace(WhisperModel=FakeModel)}):
                result = engine.run_job(
                    {"audio_path": "/tmp/audio.wav", "model_id": "test-model", "model_path": model_file.name},
                    lambda _event: None,
                    Event(),
                )

        self.assertEqual(received["path"], model_file.name)
        self.assertEqual(received["device"], "cpu")
        self.assertEqual(result["segments"], [])

    def test_job_loads_model_once_and_returns_segments(self):
        class FakeModel:
            def transcribe(self, audio_path, **kwargs):
                self.asserted_audio = audio_path
                info = types.SimpleNamespace(duration=2.0, language="tr")
                segment = types.SimpleNamespace(start=0.0, end=1.5, text=" Merhaba ", avg_logprob=-0.1, words=[])
                return iter([segment]), info

        engine = ASREngine()
        engine._models["test-model"] = FakeModel()
        events = []
        result = engine.run_job(
            {"audio_path": "/tmp/audio.wav", "model_id": "test-model", "word_timestamps": False},
            events.append,
            Event(),
        )

        self.assertEqual(result["language"], "tr")
        self.assertEqual(result["duration_ms"], 2000)
        self.assertEqual(result["segments"][0]["text"], "Merhaba")
        self.assertTrue(any("Model belleğe yüklendi" in event["note"] for event in events))

    def test_chunk_job_limits_transcription_to_requested_clip(self):
        captured = {}

        class FakeModel:
            def transcribe(self, _audio_path, **kwargs):
                captured.update(kwargs)
                segment = types.SimpleNamespace(start=121.0, end=122.0, text=" hello ", avg_logprob=-0.1, words=[])
                return iter([segment]), types.SimpleNamespace(duration=300.0, language="en")

        engine = ASREngine()
        engine._models["test-model"] = FakeModel()
        result = engine.run_job(
            {"audio_path": "/tmp/audio.wav", "model_id": "test-model", "start_ms": 120_000, "end_ms": 240_000},
            lambda _event: None,
            Event(),
        )

        self.assertEqual(captured["clip_timestamps"], [120.0, 240.0])
        self.assertEqual(result["segments"][0]["start_ms"], 121_000)

    def test_cuda_runtime_error_retries_on_cpu(self):
        devices = []

        class FakeModel:
            def __init__(self, _path, device, **_kwargs):
                devices.append(device)
                self.fail_cuda_once = len(devices) == 1

            def transcribe(self, _audio_path, **_kwargs):
                if self.fail_cuda_once:
                    raise RuntimeError("Library libcublas.so.12 is not found")
                segment = types.SimpleNamespace(start=0.0, end=0.5, text=" ready ", avg_logprob=-0.1, words=[])
                return iter([segment]), types.SimpleNamespace(duration=1.0, language="en")

        engine = ASREngine()
        with patch.dict(sys.modules, {"faster_whisper": types.SimpleNamespace(WhisperModel=FakeModel)}):
            result = engine.run_job(
                {"audio_path": "/tmp/audio.wav", "model_id": "test-model"},
                lambda _event: None,
                Event(),
            )

        self.assertEqual(devices, ["cpu", "cpu"])
        self.assertEqual(result["segments"][0]["text"], "ready")

    def test_loaded_models_lists_models_that_can_be_unloaded(self):
        engine = ASREngine()
        engine._models["whisper-test"] = object()
        self.assertEqual(engine.loaded_models(), [{
            "model_id": "whisper-test", "engine": "asr", "backend": "native"
        }])
        self.assertTrue(engine.unload_model({"model_id": "whisper-test"})["unloaded"])
        self.assertEqual(engine.loaded_models(), [])

    def test_model_load_error_is_reported_and_heartbeat_stops(self):
        class BrokenModel:
            def __init__(self, *args, **kwargs):
                raise OSError("invalid or incomplete model")

        fake_module = types.SimpleNamespace(WhisperModel=BrokenModel)
        engine = ASREngine()
        events = []
        with patch.dict(sys.modules, {"faster_whisper": fake_module}):
            with self.assertRaises(EngineError) as caught:
                engine.run_job(
                    {"audio_path": "/tmp/audio.wav", "model_id": "test-model"},
                    events.append,
                    Event(),
                )

        self.assertEqual(caught.exception.code, "MODEL_UNAVAILABLE")
        self.assertTrue(any("belleğe yükleniyor" in event["note"] for event in events))
        self.assertNotIn("test-model", engine._models)

    def test_missing_local_model_path_fails_with_actionable_error(self):
        fake_module = types.SimpleNamespace(WhisperModel=lambda *args, **kwargs: None)
        with patch.dict(sys.modules, {"faster_whisper": fake_module}):
            with self.assertRaises(EngineError) as caught:
                ASREngine().load_model({"model_id": "test-model", "path": "/definitely/missing/model.bin"})
        self.assertEqual(caught.exception.code, "MODEL_UNAVAILABLE")
        self.assertIn("Modeli AI Modelleri sayfasından indir", caught.exception.message)

    def test_missing_audio_is_rejected_before_loading(self):
        engine = ASREngine()
        with self.assertRaises(EngineError) as caught:
            engine.run_job({}, lambda _event: None, Event())
        self.assertEqual(caught.exception.code, "BAD_REQUEST")


if __name__ == "__main__":
    unittest.main()
