"""LLM engine supporting llama.cpp (python bindings) or local Ollama HTTP."""

from __future__ import annotations

import json
import urllib.error
import urllib.request
from threading import Event
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error

from .prompts import build_context_prompt, build_qc_prompt, build_translation_prompt


class LLMEngine(Engine):
    name = "llm"
    version = "1.0"

    def __init__(self) -> None:
        self._llama_models: dict[str, Any] = {}

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": ["llama.cpp:<path>", "ollama:<model>"],
            "languages": ["tr", "en", "multi"],
            "features": ["translation", "qc", "json_schema"],
        }

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or ""
        backend = (params.get("options") or {}).get("backend") or self._detect_backend(model_id)
        if backend == "ollama":
            # No resident load required; verify server is reachable.
            self._ollama_tags((params.get("options") or {}).get("base_url"))
            return {"loaded": True, "model_id": model_id, "backend": "ollama"}
        if backend == "llama_cpp":
            path = params.get("path") or model_id.replace("llama.cpp:", "", 1)
            try:
                from llama_cpp import Llama  # type: ignore
            except Exception as exc:
                raise missing_import_error(
                    "LLM modeli",
                    "llama_cpp",
                    "llama_cpp kurulu değil",
                    model_id,
                    exc,
                )
            try:
                llm = Llama(model_path=path, n_ctx=int((params.get("options") or {}).get("n_ctx", 4096)))
            except Exception as exc:
                raise EngineError(
                    "MODEL_UNAVAILABLE",
                    f"llama.cpp modeli yüklenemedi: {path}. ({exc.__class__.__name__}: {exc})",
                )
            self._llama_models[model_id or path] = llm
            return {"loaded": True, "model_id": model_id or path, "backend": "llama_cpp"}
        raise EngineError("BAD_REQUEST", "LLM backend belirlenemedi. model_id 'ollama:' veya 'llama.cpp:' ile başlamalı.")

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._llama_models:
            del self._llama_models[model_id]
            return {"unloaded": True, "model_id": model_id}
        return {"unloaded": False, "model_id": model_id}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        if cancel_event.is_set():
            return {"cancelled": True}
        model_id = params.get("model_id") or ""
        task = params.get("task") or params.get("mode")
        prompt = params.get("prompt")
        system = params.get("system") or ""
        temperature = float(params.get("temperature", 0.2))
        json_schema = params.get("json_schema")

        if task == "translate":
            system, prompt = build_translation_prompt(params)
        elif task == "qc":
            system, prompt = build_qc_prompt(params)
        elif task == "context_analysis":
            system, prompt = build_context_prompt(params)

        if not prompt:
            raise EngineError("BAD_REQUEST", "prompt gerekli (veya task=translate/qc kullanılmalı).")

        progress_cb({"done_units": 0, "total_units": 1, "note": "LLM isteği gönderiliyor"})
        backend = (params.get("options") or {}).get("backend") or self._detect_backend(model_id)
        if backend == "ollama":
            text = self._run_ollama(model_id, system, prompt, temperature, json_schema, params)
        elif backend == "llama_cpp":
            text = self._run_llama_cpp(model_id, system, prompt, temperature, params)
        else:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                "LLM backend bulunamadı. model_id 'ollama:<model>' veya 'llama.cpp:<path>' olmalı.",
            )

        if cancel_event.is_set():
            return {"cancelled": True, "text": text, "json": None, "model_id": model_id}

        parsed = None
        try:
            parsed = json.loads(text)
        except Exception:
            # try to extract JSON object
            parsed = self._extract_json(text)
        progress_cb({"done_units": 1, "total_units": 1, "note": "LLM yanıtı alındı"})
        result: dict[str, Any] = {"text": text, "json": parsed, "model_id": model_id}
        if isinstance(parsed, dict):
            if task == "translate" and isinstance(parsed.get("translated_text"), str):
                result["text"] = parsed["translated_text"]
            elif task == "qc":
                passed = bool(parsed.get("passed", False))
                issues = parsed.get("issues") if isinstance(parsed.get("issues"), list) else []
                result["verdict"] = "pass" if passed and not issues else "flag"
                result["issues"] = issues
                result["score"] = int(parsed.get("score", 900 if passed and not issues else 400))
                result["mode"] = params.get("qc_mode") or "balanced"
                if isinstance(parsed.get("suggested_text"), str):
                    result["suggested_text"] = parsed["suggested_text"]
            elif task == "context_analysis" and isinstance(parsed.get("summary"), str):
                result["summary"] = parsed["summary"]
        return result

    def _detect_backend(self, model_id: str) -> str:
        if model_id.startswith("ollama:"):
            return "ollama"
        if model_id.startswith("llama.cpp:") or model_id.endswith(".gguf"):
            return "llama_cpp"
        # Default to ollama for named models if server is used.
        return "ollama" if model_id else ""

    def _ollama_base_url(self, params_or_url: Any) -> str:
        if isinstance(params_or_url, str) and params_or_url:
            return params_or_url.rstrip("/")
        if isinstance(params_or_url, dict):
            base = (params_or_url.get("options") or {}).get("base_url")
            if base:
                return str(base).rstrip("/")
        return "http://127.0.0.1:11434"

    def _ollama_tags(self, base_url: str | None = None) -> dict[str, Any]:
        url = (base_url or "http://127.0.0.1:11434").rstrip("/") + "/api/tags"
        try:
            with urllib.request.urlopen(url, timeout=3) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except Exception as exc:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"Ollama servisine ulaşılamadı ({url}). Yerel Ollama çalışmıyor olabilir. ({exc.__class__.__name__})",
            )

    def _run_ollama(self, model_id: str, system: str, prompt: str, temperature: float, json_schema: Any, params: dict[str, Any]) -> str:
        model = model_id.replace("ollama:", "", 1) or model_id
        if not model:
            raise EngineError("BAD_REQUEST", "Ollama için model_id gerekli (ör. ollama:llama3.1).")
        base = self._ollama_base_url(params)
        payload: dict[str, Any] = {
            "model": model,
            "prompt": prompt,
            "system": system,
            "stream": False,
            "options": {"temperature": temperature},
        }
        if json_schema is not None:
            payload["format"] = json_schema
        elif (params.get("task") or params.get("mode")) in ("translate", "qc", "context_analysis"):
            payload["format"] = "json"
        data = json.dumps(payload).encode("utf-8")
        req = urllib.request.Request(base + "/api/generate", data=data, headers={"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=120) as resp:
                body = json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            raise EngineError("MODEL_UNAVAILABLE", f"Ollama model hatası: HTTP {exc.code}. Model yüklü mü? ({model})")
        except Exception as exc:
            raise EngineError("MODEL_UNAVAILABLE", f"Ollama isteği başarısız: {exc.__class__.__name__}")
        return str(body.get("response", ""))

    def _run_llama_cpp(self, model_id: str, system: str, prompt: str, temperature: float, params: dict[str, Any]) -> str:
        key = model_id
        llm = self._llama_models.get(key)
        if llm is None:
            # try by path
            for k, v in self._llama_models.items():
                if k == model_id or model_id.endswith(k):
                    llm = v
                    break
        if llm is None:
            self.load_model({"model_id": model_id, "path": params.get("path") or model_id.replace("llama.cpp:", "", 1), "options": params.get("options") or {}})
            llm = self._llama_models.get(model_id) or next(iter(self._llama_models.values()))
        try:
            out = llm.create_chat_completion(
                messages=[
                    {"role": "system", "content": system},
                    {"role": "user", "content": prompt},
                ],
                temperature=temperature,
            )
        except Exception as exc:
            raise EngineError("LLM_FAILED", f"llama.cpp üretimi başarısız: {exc.__class__.__name__}")
        try:
            return out["choices"][0]["message"]["content"]
        except Exception:
            return str(out)

    def _extract_json(self, text: str) -> Any:
        start = text.find("{")
        end = text.rfind("}")
        if start != -1 and end != -1 and end > start:
            try:
                return json.loads(text[start:end + 1])
            except Exception:
                return None
        return None
