"""Base engine interface."""

from __future__ import annotations

from abc import ABC, abstractmethod
from threading import Event
from typing import Any, Callable


ProgressCallback = Callable[[dict[str, Any]], None]


class Engine(ABC):
    """Abstract engine contract used by EngineServer."""

    name: str = "engine"
    version: str = "1.0"

    def health(self) -> dict[str, Any]:
        return {"status": "ok", "engine": self.name, "version": self.version}

    @abstractmethod
    def capabilities(self) -> dict[str, Any]:
        """Return engine capability metadata."""

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        """Load a model into memory. Engines that don't need models may no-op."""
        model_id = params.get("model_id")
        return {"loaded": False, "model_id": model_id, "note": "load_model desteklenmiyor"}

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        """Unload a model from memory."""
        model_id = params.get("model_id")
        return {"unloaded": False, "model_id": model_id, "note": "unload_model desteklenmiyor"}

    @abstractmethod
    def run_job(
        self,
        params: dict[str, Any],
        progress_cb: ProgressCallback,
        cancel_event: Event,
    ) -> dict[str, Any]:
        """Execute a job and return the final result dict."""
