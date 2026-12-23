"""Reusable JSONL Unix domain socket server for sidecar engines."""

from __future__ import annotations

import json
import os
import socket
import sys
import threading
import traceback
from pathlib import Path
from typing import Any

from .base import Engine
from .errors import EngineError, as_error_payload


def _log(msg: str) -> None:
    print(f"[sidecar] {msg}", file=sys.stderr, flush=True)


class EngineServer:
    """JSONL UDS server with request dispatch and cooperative cancellation."""

    def __init__(self, engine: Engine):
        self.engine = engine
        self._cancel_events: dict[str, threading.Event] = {}
        self._lock = threading.Lock()
        self._shutdown = threading.Event()

    def serve(self, socket_path: str) -> None:
        path = Path(socket_path)
        if path.exists():
            path.unlink()
        path.parent.mkdir(parents=True, exist_ok=True)

        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            srv.bind(socket_path)
            os.chmod(socket_path, 0o600)
            srv.listen(16)
            srv.settimeout(0.5)
            self._emit_ready()
            _log(f"{self.engine.name} listening on {socket_path}")
            while not self._shutdown.is_set():
                try:
                    conn, _ = srv.accept()
                except socket.timeout:
                    continue
                t = threading.Thread(target=self._handle_connection, args=(conn,), daemon=True)
                t.start()
        finally:
            try:
                srv.close()
            finally:
                if path.exists():
                    try:
                        path.unlink()
                    except OSError:
                        pass

    def _emit_ready(self) -> None:
        msg = {"type": "ready", "engine": self.engine.name}
        sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
        sys.stdout.flush()

    def _handle_connection(self, conn: socket.socket) -> None:
        with conn:
            conn_file = conn.makefile("rwb")
            write_lock = threading.Lock()

            def send(obj: dict[str, Any]) -> None:
                line = (json.dumps(obj, ensure_ascii=False) + "\n").encode("utf-8")
                with write_lock:
                    conn_file.write(line)
                    conn_file.flush()

            while not self._shutdown.is_set():
                line = conn_file.readline()
                if not line:
                    return
                try:
                    req = json.loads(line.decode("utf-8"))
                except Exception:
                    send({"id": None, "ok": False, "error": {"code": "BAD_REQUEST", "message": "Geçersiz JSON."}})
                    continue
                t = threading.Thread(target=self._handle_request, args=(req, send), daemon=True)
                t.start()

    def _handle_request(self, req: dict[str, Any], send) -> None:
        req_id = req.get("id")
        method = req.get("method")
        params = req.get("params") or {}
        if not isinstance(params, dict):
            send({"id": req_id, "ok": False, "error": {"code": "BAD_REQUEST", "message": "params bir nesne olmalı."}})
            return
        try:
            if method == "health":
                send({"id": req_id, "ok": True, "result": self.engine.health()})
                return
            if method == "capabilities":
                send({"id": req_id, "ok": True, "result": self.engine.capabilities()})
                return
            if method == "load_model":
                send({"id": req_id, "ok": True, "result": self.engine.load_model(params)})
                return
            if method == "unload_model":
                result = self.engine.unload_model(params)
                if result.get("unloaded"):
                    self.engine.release_memory()
                send({"id": req_id, "ok": True, "result": result})
                return
            if method == "loaded_models":
                send({"id": req_id, "ok": True, "result": self.engine.loaded_models()})
                return
            if method == "cancel":
                send({"id": req_id, "ok": True, "result": self._cancel(params)})
                return
            if method == "job":
                self._run_job(req_id, params, send)
                return
            raise EngineError("UNKNOWN_METHOD", f"Bilinmeyen method: {method}")
        except Exception as exc:
            _log(f"request error method={method} id={req_id}: {exc}")
            send({"id": req_id, "ok": False, "error": as_error_payload(exc)})

    def _cancel(self, params: dict[str, Any]) -> dict[str, Any]:
        job_id = params.get("job_id")
        if not job_id:
            raise EngineError("BAD_REQUEST", "cancel için job_id gerekli.")
        with self._lock:
            ev = self._cancel_events.get(job_id)
        if ev is None:
            return {"cancelled": False, "job_id": job_id}
        ev.set()
        return {"cancelled": True, "job_id": job_id}

    def _run_job(self, req_id: Any, params: dict[str, Any], send) -> None:
        # The protocol ties progress/final response to the request id. We also
        # register the request id as the cancellable job id.
        job_id = str(params.get("job_id") or req_id or "")
        cancel_event = threading.Event()
        with self._lock:
            self._cancel_events[job_id] = cancel_event
            if req_id is not None:
                self._cancel_events[str(req_id)] = cancel_event
        try:
            def progress_cb(progress: dict[str, Any]) -> None:
                payload = {"id": req_id, "type": "progress", "progress": progress}
                send(payload)

            result = self.engine.run_job(params, progress_cb, cancel_event)
            if cancel_event.is_set():
                # If engine cooperated but still returned, mark as cancelled.
                if isinstance(result, dict):
                    result.setdefault("cancelled", True)
            send({"id": req_id, "ok": True, "result": result})
        except Exception as exc:
            _log(f"job error id={req_id}: {exc}")
            # Log full trace to stderr for debugging, but keep response structured.
            traceback.print_exc(file=sys.stderr)
            send({"id": req_id, "ok": False, "error": as_error_payload(exc)})
        finally:
            with self._lock:
                self._cancel_events.pop(job_id, None)
