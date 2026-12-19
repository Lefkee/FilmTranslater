"""Structured error helpers for sidecar protocol."""


class EngineError(Exception):
    """Error that can be serialized to protocol error payload."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code
        self.message = message

    def to_dict(self) -> dict:
        return {"code": self.code, "message": self.message}


def as_error_payload(exc: Exception) -> dict:
    if isinstance(exc, EngineError):
        return exc.to_dict()
    # Keep responses safe and structured; no stack traces.
    return {"code": "INTERNAL_ERROR", "message": str(exc) or "Beklenmeyen bir hata oluştu."}


def missing_import_error(
    stage_label: str,
    primary_pkg: str,
    primary_phrase: str,
    model_id: str,
    exc: Exception,
) -> EngineError:
    """Distinguish a missing primary package from a missing transitive dependency."""
    if isinstance(exc, ModuleNotFoundError):
        missing = getattr(exc, "name", None) or ""
        primary_root = primary_pkg.split(".", 1)[0]
        if not missing or missing == primary_root or missing.startswith(f"{primary_root}."):
            return EngineError(
                "MODEL_UNAVAILABLE",
                f"{stage_label} kullanılamıyor: {primary_phrase}. model_id={model_id}. ({exc})",
            )
        return EngineError(
            "MODEL_UNAVAILABLE",
            f"{stage_label} bağımlılığı eksik: '{missing}' paketi kurulu değil. model_id={model_id}. ({exc})",
        )
    return EngineError(
        "MODEL_UNAVAILABLE",
        f"{stage_label} yüklenemedi: {exc.__class__.__name__}: {exc}. model_id={model_id}.",
    )
