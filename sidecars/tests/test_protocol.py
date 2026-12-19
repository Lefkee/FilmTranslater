"""Protocol tests for sidecar engines (stdlib only)."""

from __future__ import annotations

import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SIDECARS = ROOT / "sidecars"
ENGINES = ["asr", "diarize", "separate", "llm", "tts", "enhance", "videogen"]


def _recv_line(sock: socket.socket, timeout: float = 5.0) -> dict:
    sock.settimeout(timeout)
    buf = b""
    while not buf.endswith(b"\n"):
        chunk = sock.recv(65536)
        if not chunk:
            break
        buf += chunk
    if not buf:
        raise RuntimeError("socket closed before line received")
    # return first full line
    line = buf.splitlines()[0]
    return json.loads(line.decode("utf-8"))


def _send_req(sock: socket.socket, obj: dict) -> None:
    sock.sendall((json.dumps(obj) + "\n").encode("utf-8"))


class EngineProtocolTests(unittest.TestCase):
    def _start_engine(self, name: str, sock_path: Path) -> subprocess.Popen:
        cmd = [sys.executable, str(SIDECARS / name / "main.py"), str(sock_path)]
        env = os.environ.copy()
        # Ensure sidecars package is importable
        existing = env.get("PYTHONPATH", "")
        env["PYTHONPATH"] = str(ROOT) + (os.pathsep + existing if existing else "")
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        # Wait for ready line on stdout
        deadline = time.time() + 10
        ready = None
        while time.time() < deadline:
            assert proc.stdout is not None
            line = proc.stdout.readline()
            if line:
                try:
                    ready = json.loads(line)
                except Exception:
                    continue
                if ready.get("type") == "ready":
                    break
            if proc.poll() is not None:
                err = proc.stderr.read() if proc.stderr else ""
                self.fail(f"{name} exited early: {proc.returncode} stderr={err}")
        self.assertIsNotNone(ready, f"{name} did not emit ready")
        self.assertEqual(ready.get("engine"), name)
        # Wait for socket to exist
        deadline = time.time() + 5
        while time.time() < deadline and not sock_path.exists():
            time.sleep(0.05)
        self.assertTrue(sock_path.exists(), f"{name} socket not created")
        return proc

    def _connect(self, sock_path: Path) -> socket.socket:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(str(sock_path))
        return s

    def _stop(self, proc: subprocess.Popen) -> None:
        if proc.poll() is None:
            proc.send_signal(signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)
        for stream in (proc.stdout, proc.stderr):
            try:
                if stream and not stream.closed:
                    stream.close()
            except Exception:
                pass

    def test_all_engines_health_capabilities_unknown_cancel(self):
        for name in ENGINES:
            with self.subTest(engine=name):
                with tempfile.TemporaryDirectory() as td:
                    sock_path = Path(td) / f"{name}.sock"
                    proc = self._start_engine(name, sock_path)
                    try:
                        s = self._connect(sock_path)
                        with s:
                            _send_req(s, {"id": "h1", "method": "health", "params": {}})
                            resp = _recv_line(s)
                            self.assertEqual(resp["id"], "h1")
                            self.assertTrue(resp["ok"])
                            self.assertEqual(resp["result"]["engine"], name)
                            self.assertEqual(resp["result"]["status"], "ok")

                            _send_req(s, {"id": "c1", "method": "capabilities", "params": {}})
                            resp = _recv_line(s)
                            self.assertEqual(resp["id"], "c1")
                            self.assertTrue(resp["ok"])
                            self.assertEqual(resp["result"]["engine"], name)
                            self.assertIn("models", resp["result"])
                            self.assertIn("languages", resp["result"])

                            _send_req(s, {"id": "u1", "method": "nope", "params": {}})
                            resp = _recv_line(s)
                            self.assertEqual(resp["id"], "u1")
                            self.assertFalse(resp["ok"])
                            self.assertEqual(resp["error"]["code"], "UNKNOWN_METHOD")

                            _send_req(s, {"id": "x1", "method": "cancel", "params": {"job_id": "missing"}})
                            resp = _recv_line(s)
                            self.assertEqual(resp["id"], "x1")
                            self.assertTrue(resp["ok"])
                            self.assertEqual(resp["result"]["cancelled"], False)
                    finally:
                        self._stop(proc)
                        # Process should be gone and not crashed in a way that leaves socket hanging
                        self.assertIsNotNone(proc.poll())

    def test_bad_json_does_not_crash_server(self):
        name = "enhance"
        with tempfile.TemporaryDirectory() as td:
            sock_path = Path(td) / f"{name}.sock"
            proc = self._start_engine(name, sock_path)
            try:
                s = self._connect(sock_path)
                with s:
                    s.sendall(b"not-json\n")
                    resp = _recv_line(s)
                    self.assertFalse(resp["ok"])
                    self.assertEqual(resp["error"]["code"], "BAD_REQUEST")

                    # Server should still answer next valid request
                    _send_req(s, {"id": "h2", "method": "health", "params": {}})
                    resp = _recv_line(s)
                    self.assertTrue(resp["ok"])
                    self.assertEqual(resp["id"], "h2")
            finally:
                self._stop(proc)

    def test_enhance_job_missing_file_returns_structured_error(self):
        name = "enhance"
        with tempfile.TemporaryDirectory() as td:
            sock_path = Path(td) / f"{name}.sock"
            proc = self._start_engine(name, sock_path)
            try:
                s = self._connect(sock_path)
                with s:
                    _send_req(s, {
                        "id": "j1",
                        "method": "job",
                        "params": {"input_wav": "/nope/in.wav", "out_wav": "/tmp/out.wav"}
                    })
                    # may get progress? no, it validates first
                    resp = _recv_line(s)
                    # Could be progress or final; drain until final
                    messages = [resp]
                    while not ("ok" in resp):
                        resp = _recv_line(s)
                        messages.append(resp)
                    final = messages[-1]
                    self.assertEqual(final["id"], "j1")
                    self.assertFalse(final["ok"])
                    self.assertIn(final["error"]["code"], ("BAD_REQUEST", "ENHANCE_FAILED"))
                    self.assertTrue(final["error"]["message"])
            finally:
                self._stop(proc)

    def test_llm_prompts_accept_list_neighbors_and_context_mode(self):
        sys.path.insert(0, str(SIDECARS))
        from llm.prompts import build_context_prompt, build_qc_prompt, build_translation_prompt

        sys_p, user_p = build_translation_prompt({
            "source_text": "Hello",
            "target_lang": "tr",
            "neighbors": [{"speaker": "spk-1", "text": "Hi"}],
        })
        self.assertIn("Turkish", sys_p)
        self.assertIn("Hello", user_p)
        self.assertIn("spk-1", user_p)

        _, qc_p = build_qc_prompt({
            "source_text": "Hello",
            "translated_text": "Merhaba",
            "neighbors": [{"speaker": "spk-1", "text": "Hi"}],
        })
        self.assertIn("Merhaba", qc_p)

        _, ctx_p = build_context_prompt({
            "scene_id": "scene-0",
            "lines": [{"speaker": "spk-1", "text": "Hello"}],
        })
        self.assertIn("scene-0", ctx_p)

    def test_missing_import_error_distinguishes_transitive_deps(self):
        sys.path.insert(0, str(SIDECARS))
        from dub_engine.errors import missing_import_error

        primary_err = ModuleNotFoundError("No module named 'demucs'", name="demucs")
        e1 = missing_import_error("Ayrıştırma modeli", "demucs", "demucs kurulu değil", "htdemucs", primary_err)
        self.assertEqual(e1.code, "MODEL_UNAVAILABLE")
        self.assertIn("demucs kurulu değil", e1.message)

        sub_err = ModuleNotFoundError("No module named 'numpy'", name="numpy")
        e2 = missing_import_error("Ayrıştırma modeli", "demucs", "demucs kurulu değil", "htdemucs", sub_err)
        self.assertEqual(e2.code, "MODEL_UNAVAILABLE")
        self.assertNotIn("demucs kurulu değil", e2.message)
        self.assertIn("'numpy' paketi kurulu değil", e2.message)
        self.assertIn("No module named 'numpy'", e2.message)

    def test_separate_demucs_progress_parser_reports_film_duration(self):
        sys.path.insert(0, str(SIDECARS))
        from threading import Event
        from separate.engine import _run_demucs_with_progress

        script = (
            "import sys, time; "
            "sys.stderr.write('Selected model is a bag of 2 models. You will see that many progress bars per track.\\n'); "
            "sys.stderr.write(' 50%|#####     | 50.0/100.0 [00:01<00:01]\\r'); sys.stderr.flush(); "
            "time.sleep(0.5); "
            "sys.stderr.write('100%|##########| 100.0/100.0 [00:02<00:00]\\r'); sys.stderr.flush(); "
            "time.sleep(0.5); "
            "sys.stderr.write(' 50%|#####     | 50.0/100.0 [00:01<00:01]\\r'); sys.stderr.flush()"
        )
        events = []
        rc, _ = _run_demucs_with_progress([sys.executable, "-c", script], 100_000, events.append, Event())
        self.assertEqual(rc, 0)
        self.assertTrue(any(e["total_units"] == 100_000 and e["done_units"] == 25_000 for e in events), events)
        self.assertTrue(any("Demucs (2/2)" in e["note"] and e["done_units"] == 75_000 for e in events), events)

    def test_videogen_cinematic_creates_mp4_with_exact_duration(self):
        import shutil
        if shutil.which("ffmpeg") is None:
            self.skipTest("ffmpeg yok")
        name = "videogen"
        with tempfile.TemporaryDirectory() as td:
            sock_path = Path(td) / f"{name}.sock"
            out_mp4 = Path(td) / "scene.mp4"
            proc = self._start_engine(name, sock_path)
            try:
                s = self._connect(sock_path)
                with s:
                    _send_req(s, {
                        "id": "vg1",
                        "method": "job",
                        "params": {
                            "model_id": "videogen-cinematic-ffmpeg",
                            "out_path": str(out_mp4),
                            "duration_ms": 1500,
                            "width": 640,
                            "height": 360,
                            "fps": 24,
                            "title": "Sahne 1",
                            "narration_text": "Türkçe senaryo testi: gün batımı.",
                        },
                    })
                    resp = _recv_line(s, timeout=30.0)
                    while "ok" not in resp:
                        resp = _recv_line(s, timeout=30.0)
                    self.assertTrue(resp["ok"], resp)
                    self.assertTrue(out_mp4.exists())
                    self.assertEqual(resp["result"]["duration_ms"], 1500)
            finally:
                self._stop(proc)


if __name__ == "__main__":
    unittest.main()
