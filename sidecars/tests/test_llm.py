"""LLM cache and downloaded-model routing tests."""

from __future__ import annotations

import sys
import types
import unittest
from unittest.mock import patch

ROOT = __import__("pathlib").Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "sidecars"))

from llm.engine import LLMEngine  # noqa: E402


class LLMEngineTests(unittest.TestCase):
    def test_catalog_model_path_uses_downloaded_llama_cpp_file(self):
        loaded = {}

        class FakeLlama:
            def __init__(self, model_path, **_kwargs):
                loaded["path"] = model_path

            def create_chat_completion(self, **_kwargs):
                return {"choices": [{"message": {"content": '{"translated_text":"Merhaba"}'}}]}

        with patch.dict(sys.modules, {"llama_cpp": types.SimpleNamespace(Llama=FakeLlama)}):
            result = LLMEngine().run_job({
                "model_id": "catalog-llm-id",
                "model_path": "/persistent/models/model.gguf",
                "mode": "translate",
                "source_text": "Hello",
                "target_lang": "tr",
            }, lambda _event: None, __import__("threading").Event())

        self.assertEqual(loaded["path"], "/persistent/models/model.gguf")
        self.assertEqual(result["text"], "Merhaba")


if __name__ == "__main__":
    unittest.main()
