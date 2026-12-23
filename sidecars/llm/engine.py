"""LLM engine supporting llama.cpp (python bindings) or local Ollama HTTP."""

from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import tempfile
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
            "models": ["llama.cpp:<path>", "ollama:<model>", "codex-cli", "opencode-cli"],
            "languages": ["tr", "en", "multi"],
            "features": ["translation", "qc", "json_schema"],
        }

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or ""
        backend = (params.get("options") or {}).get("backend") or (
            "llama_cpp" if params.get("path") or params.get("model_path") else self._detect_backend(model_id)
        )
        if backend == "ollama":
            # No resident load required; verify server is reachable.
            self._ollama_tags((params.get("options") or {}).get("base_url"))
            return {"loaded": True, "model_id": model_id, "backend": "ollama"}
        if backend == "llama_cpp":
            path = params.get("path") or params.get("model_path") or model_id.replace("llama.cpp:", "", 1)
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
        if isinstance(model_id, str) and model_id.startswith("ollama:"):
            model = model_id.removeprefix("ollama:")
            data = json.dumps({"model": model, "keep_alive": 0}).encode("utf-8")
            request = urllib.request.Request(
                self._ollama_base_url(params) + "/api/generate",
                data=data,
                headers={"Content-Type": "application/json"},
            )
            try:
                with urllib.request.urlopen(request, timeout=5):
                    return {"unloaded": True, "model_id": model_id, "backend": "ollama"}
            except Exception as exc:
                raise EngineError("MODEL_UNAVAILABLE", f"Ollama belleği boşaltılamadı: {exc.__class__.__name__}: {exc}") from exc
        return {"unloaded": False, "model_id": model_id}

    def loaded_models(self) -> list[dict[str, Any]]:
        loaded = super().loaded_models()
        try:
            url = "http://127.0.0.1:11434/api/ps"
            with urllib.request.urlopen(url, timeout=0.5) as response:
                body = json.loads(response.read().decode("utf-8"))
            for model in body.get("models", []):
                name = model.get("name") or model.get("model")
                if name:
                    loaded.append({"model_id": f"ollama:{name}", "engine": self.name, "backend": "ollama"})
        except Exception:
            pass
        return loaded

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
        backend = (params.get("options") or {}).get("backend") or (
            "llama_cpp" if params.get("model_path") else self._detect_backend(model_id)
        )
        used_model_id = model_id
        agent = self._find_agent_command()
        if agent:
            try:
                text = self._run_agent(agent, system, prompt)
                used_model_id = f"agent:{agent[0]}"
            except EngineError as agent_error:
                # Agent CLIs may be installed without an authenticated provider.
                # In that case the local GGUF remains the offline fallback.
                try:
                    text = self._run_llama_cpp(model_id, system, prompt, temperature, params)
                except Exception as local_error:
                    raise EngineError(
                        "MODEL_UNAVAILABLE",
                        f"Agent çağrısı başarısız ({agent_error}); yerel Qwen yedeği de kullanılamadı ({local_error}).",
                    ) from local_error
        elif backend == "ollama":
            text = self._run_ollama(model_id, system, prompt, temperature, json_schema, params)
        elif backend == "llama_cpp":
            text = self._run_llama_cpp(model_id, system, prompt, temperature, params)
        else:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                "LLM backend bulunamadı. Agent CLI veya yerel 'ollama:<model>'/llama.cpp modeli gerekli.",
            )

        if cancel_event.is_set():
            return {"cancelled": True, "text": text, "json": None, "model_id": used_model_id}

        parsed = None
        try:
            parsed = json.loads(text)
        except Exception:
            # try to extract JSON object
            parsed = self._extract_json(text)
        progress_cb({"done_units": 1, "total_units": 1, "note": "LLM yanıtı alındı"})
        result: dict[str, Any] = {"text": text, "json": parsed, "model_id": used_model_id}
        if isinstance(parsed, dict):
            if task == "translate" and isinstance(parsed.get("translated_text"), str):
                result["text"] = parsed["translated_text"]
            elif task == "qc":
                passed = bool(parsed.get("passed", False))
                issues = parsed.get("issues") if isinstance(parsed.get("issues"), list) else []
                suggested = parsed.get("suggested_text") if isinstance(parsed.get("suggested_text"), str) else ""
                mode = params.get("qc_mode") or "balanced"
                # Otomatik modda QC önerilen metni gerçekten uygular; diğer
                # modlarda yalnızca bayrak koyar ve insan onayına bırakır.
                if mode == "auto" and not passed and suggested.strip():
                    verdict = "fixed"
                    result["text"] = suggested
                else:
                    verdict = "pass" if passed and not issues else "flag"
                result["verdict"] = verdict
                result["issues"] = issues
                result["score"] = int(parsed.get("score", 900 if verdict == "pass" else 400))
                result["mode"] = mode
                result["suggested_text"] = suggested
            elif task == "context_analysis" and isinstance(parsed.get("summary"), str):
                result["summary"] = parsed["summary"]
        return result

    def _find_agent_command(self) -> tuple[str, list[str]] | None:
        """Find an explicitly selected or installed non-interactive agent CLI."""
        raw_selected = os.environ.get("DUB_LLM_AGENT", "auto").strip()
        selected = raw_selected.lower()
        if selected in ("", "none", "qwen", "local"):
            return None
        if selected not in ("auto", "codex", "opencode"):
            # Allow custom non-interactive agent commands; they receive the prompt on stdin.
            command = shlex.split(raw_selected)
            return (command[0], command) if command else None
        candidates = ("codex", "opencode") if selected == "auto" else (selected,)
        for name in candidates:
            path = shutil.which(name)
            if not path and name == "codex":
                local_cli = os.path.expanduser("~/.local/bin/codex")
                if os.path.isfile(local_cli) and os.access(local_cli, os.X_OK):
                    path = local_cli
            if path:
                return name, [path]
        return None

    def _run_agent(self, agent: tuple[str, list[str]], system: str, prompt: str) -> str:
        name, base_command = agent
        model = os.environ.get("DUB_LLM_AGENT_MODEL", "").strip()
        request_text = (
            f"SYSTEM INSTRUCTIONS\n{system}\n\n"
            f"USER REQUEST\n{prompt}\n\n"
            "Return only the requested translation result. Do not inspect or modify files; do not call tools."
        )
        if name == "codex":
            command = [*base_command, "exec", "--ephemeral", "--sandbox", "read-only", "--skip-git-repo-check"]
            if model:
                command.extend(["--model", model])
            command.append("-")
        elif name == "opencode":
            command = [*base_command, "run", "--format", "json"]
            if model:
                command.extend(["--model", model])
            command.append(request_text)
        else:
            # Custom commands must read the complete prompt from stdin and print the answer to stdout.
            command = list(base_command)

        try:
            timeout = max(1.0, float(os.environ.get("DUB_LLM_AGENT_TIMEOUT_SECONDS", "180")))
            with tempfile.TemporaryDirectory(prefix="dub-llm-agent-") as run_dir:
                completed = subprocess.run(
                    command,
                    input=request_text,
                    text=True,
                    capture_output=True,
                    cwd=run_dir,
                    timeout=timeout,
                    check=False,
                )
        except subprocess.TimeoutExpired as exc:
            raise EngineError("MODEL_UNAVAILABLE", f"{name} agent zaman aşımına uğradı.") from exc
        except OSError as exc:
            raise EngineError("MODEL_UNAVAILABLE", f"{name} agent başlatılamadı.") from exc
        if completed.returncode != 0:
            raise EngineError(
                "MODEL_UNAVAILABLE",
                f"{name} agent hata koduyla kapandı ({completed.returncode}).",
            )
        output = completed.stdout.strip()
        if name == "opencode":
            text_parts: list[str] = []
            for line in output.splitlines():
                try:
                    event = json.loads(line)
                except json.JSONDecodeError:
                    continue
                part = event.get("part") if isinstance(event, dict) else None
                if isinstance(part, dict) and isinstance(part.get("text"), str):
                    text_parts.append(part["text"])
                elif isinstance(event, dict) and event.get("type") == "text" and isinstance(event.get("text"), str):
                    text_parts.append(event["text"])
            if text_parts:
                output = "".join(text_parts).strip()
        if not output:
            raise EngineError("MODEL_UNAVAILABLE", f"{name} agent boş yanıt verdi.")
        return output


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
            self.load_model({"model_id": model_id, "path": params.get("path") or params.get("model_path") or model_id.replace("llama.cpp:", "", 1), "options": params.get("options") or {}})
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
