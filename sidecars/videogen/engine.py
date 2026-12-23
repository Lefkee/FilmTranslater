"""Video generation engine supporting cinematic FFmpeg, diffusers (6 GB VRAM safe), and ComfyUI."""

from __future__ import annotations

import json
import shutil
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from threading import Event
from typing import Any

from dub_engine.base import Engine, ProgressCallback
from dub_engine.errors import EngineError, missing_import_error


_SCENE_PALETTES = [
    ((15, 23, 42), (29, 78, 216)),
    ((24, 24, 27), (124, 58, 237)),
    ((5, 46, 22), (13, 148, 136)),
    ((39, 18, 27), (190, 18, 60)),
    ((23, 37, 84), (2, 132, 199)),
    ((28, 25, 23), (217, 119, 6)),
]


def _write_gradient_ppm(path: Path, c0: tuple[int, int, int], c1: tuple[int, int, int]) -> None:
    """Create a tiny 64x36 smooth diagonal gradient PPM image with zero external dependencies."""
    w, h = 64, 36
    pixels = bytearray()
    for y in range(h):
        ty = y / max(1, h - 1)
        for x in range(w):
            tx = x / max(1, w - 1)
            t = 0.55 * ty + 0.45 * tx
            r = int(c0[0] + (c1[0] - c0[0]) * t)
            g = int(c0[1] + (c1[1] - c0[1]) * t)
            b = int(c0[2] + (c1[2] - c0[2]) * t)
            pixels.extend((r, g, b))
    header = f"P6\n{w} {h}\n255\n".encode("ascii")
    path.write_bytes(header + bytes(pixels))


def _fmt_ass_time(ms: int) -> str:
    ms = max(0, ms)
    cs = (ms % 1000) // 10
    s = (ms // 1000) % 60
    m = (ms // 60_000) % 60
    h = ms // 3_600_000
    return f"{h}:{m:02d}:{s:02d}.{cs:02d}"


def _fmt_ms(ms: int) -> str:
    secs = max(0, ms) // 1000
    m = secs // 60
    s = secs % 60
    return f"{m:02d}:{s:02d}"


def _write_ass(
    path: Path,
    width: int,
    height: int,
    duration_ms: int,
    title: str,
    caption: str,
) -> None:
    title_clean = title.replace("\n", " ").replace("{", "(").replace("}", ")").strip()
    cap_clean = caption.replace("\r", "").replace("{", "(").replace("}", ")").strip()
    cap_clean = cap_clean.replace("\n", r"\N")
    title_size = max(24, int(height * 0.044))
    cap_size = max(22, int(height * 0.038))
    end_ts = _fmt_ass_time(duration_ms)
    lines = [
        "[Script Info]",
        "ScriptType: v4.00+",
        f"PlayResX: {width}",
        f"PlayResY: {height}",
        "WrapStyle: 0",
        "ScaledBorderAndShadow: yes",
        "",
        "[V4+ Styles]",
        "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding",
        f"Style: Title,DejaVu Sans,{title_size},&H00F8FAFC,&H00FFFFFF,&H60000000,&H80000000,1,0,0,0,100,100,0,0,1,2,1,8,48,48,{int(height*0.08)},1",
        f"Style: Caption,DejaVu Sans,{cap_size},&H00FFFFFF,&H00FFFFFF,&H900B1120,&HA00B1120,0,0,0,0,100,100,0,0,3,10,0,2,56,56,{int(height*0.09)},1",
        "",
        "[Events]",
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text",
    ]
    if title_clean:
        lines.append(f"Dialogue: 0,0:00:00.00,{end_ts},Title,,0,0,0,,{title_clean}")
    if cap_clean:
        lines.append(f"Dialogue: 1,0:00:00.00,{end_ts},Caption,,0,0,0,,{cap_clean}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def _run_ffmpeg_progress(
    args: list[str],
    total_ms: int,
    progress_cb: ProgressCallback,
    cancel_event: Event,
    note_prefix: str,
) -> None:
    cmd = ["ffmpeg", "-loglevel", "warning", "-nostats", "-progress", "pipe:1", *args]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    err_lines: list[str] = []

    def drain_err() -> None:
        if proc.stderr is None:
            return
        for eline in proc.stderr:
            err_lines.append(eline.rstrip())
            if len(err_lines) > 40:
                del err_lines[: len(err_lines) - 40]

    err_thread = threading.Thread(target=drain_err, daemon=True)
    err_thread.start()
    last_emit = 0.0
    try:
        assert proc.stdout is not None
        for line in proc.stdout:
            if cancel_event.is_set():
                proc.terminate()
                break
            line = line.strip()
            if line.startswith("out_time_us=") or line.startswith("out_time_ms="):
                raw = line.split("=", 1)[1].strip()
                try:
                    ms = max(0, int(raw) // 1000)
                except ValueError:
                    continue
                now = time.monotonic()
                if now - last_emit >= 0.35:
                    last_emit = now
                    clamped = min(ms, total_ms) if total_ms > 0 else ms
                    progress_cb({
                        "done_units": clamped,
                        "total_units": max(1, total_ms),
                        "note": f"{note_prefix}: {_fmt_ms(clamped)} / {_fmt_ms(total_ms)}",
                    })
    finally:
        err_thread.join(timeout=2)
        for stream in (proc.stdout, proc.stderr):
            try:
                if stream is not None:
                    stream.close()
            except Exception:
                pass
        rc = proc.wait()
    if cancel_event.is_set():
        return
    if rc != 0:
        tail = "\n".join(err_lines)[-500:]
        raise EngineError("VIDEOGEN_FAILED", f"FFmpeg video üretimi başarısız: {tail or 'bilinmeyen hata'}")


def _progress_range(progress_cb: ProgressCallback, start: int, end: int, label: str) -> ProgressCallback:
    def report(progress: dict[str, Any]) -> None:
        done = max(0, int(progress.get("done_units") or 0))
        total = max(1, int(progress.get("total_units") or 1))
        ratio = min(1.0, done / total)
        units = start + int((end - start) * ratio)
        detail = str(progress.get("note") or "")
        progress_cb({
            "done_units": units,
            "total_units": 100,
            "note": f"{label}: {detail}" if detail else label,
        })
    return report


class VideoGenEngine(Engine):
    name = "videogen"
    version = "1.0"

    def __init__(self) -> None:
        self._pipelines: dict[str, Any] = {}

    def capabilities(self) -> dict[str, Any]:
        return {
            "engine": self.name,
            "version": self.version,
            "models": [
                "videogen-cinematic-ffmpeg",
                "videogen-diffusers-sdxl-turbo",
                "videogen-comfyui",
            ],
            "languages": ["tr", "en", "multi"],
            "features": [
                "cinematic_ffmpeg",
                "ken_burns",
                "ass_subtitles",
                "diffusers_sdxl_turbo",
                "comfyui_api",
            ],
        }

    def load_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id") or "videogen-cinematic-ffmpeg"
        if model_id == "videogen-cinematic-ffmpeg":
            if shutil.which("ffmpeg") is None:
                raise EngineError("MODEL_UNAVAILABLE", "ffmpeg bulunamadı; video üretilemiyor.")
            return {"loaded": True, "model_id": model_id, "backend": "ffmpeg"}
        if model_id == "videogen-comfyui":
            base_url = ((params.get("options") or {}).get("comfyui_url") or "http://127.0.0.1:8188").rstrip("/")
            try:
                with urllib.request.urlopen(f"{base_url}/system_stats", timeout=3) as resp:
                    if resp.status != 200:
                        raise RuntimeError(f"HTTP {resp.status}")
            except Exception as exc:
                raise EngineError(
                    "MODEL_UNAVAILABLE",
                    f"ComfyUI sunucusuna ulaşılamadı ({base_url}). Yerel ComfyUI çalışmıyor olabilir. ({exc})",
                )
            return {"loaded": True, "model_id": model_id, "backend": "comfyui"}
        if model_id == "videogen-diffusers-sdxl-turbo":
            if model_id in self._pipelines:
                return {"loaded": True, "model_id": model_id, "backend": "diffusers"}
            try:
                import torch  # type: ignore
                from diffusers import AutoPipelineForText2Image  # type: ignore
            except Exception as exc:
                raise missing_import_error(
                    "Video/Görsel modeli",
                    "diffusers",
                    "diffusers kurulu değil",
                    model_id,
                    exc,
                )
            repo = (params.get("options") or {}).get("hf_repo") or "stabilityai/sdxl-turbo"
            try:
                dtype = torch.float16 if torch.cuda.is_available() else torch.float32
                pipe = AutoPipelineForText2Image.from_pretrained(repo, torch_dtype=dtype)
                if torch.cuda.is_available():
                    pipe.enable_model_cpu_offload()
                if hasattr(pipe, "enable_vae_slicing"):
                    pipe.enable_vae_slicing()
            except Exception as exc:
                raise EngineError(
                    "MODEL_UNAVAILABLE",
                    f"Diffusers modeli yüklenemedi: {repo}. ({exc.__class__.__name__}: {exc})",
                )
            self._pipelines[model_id] = pipe
            return {"loaded": True, "model_id": model_id, "backend": "diffusers"}
        raise EngineError("BAD_REQUEST", f"Bilinmeyen video modeli: {model_id}")

    def unload_model(self, params: dict[str, Any]) -> dict[str, Any]:
        model_id = params.get("model_id")
        if model_id and model_id in self._pipelines:
            del self._pipelines[model_id]
            try:
                import torch  # type: ignore
                if torch.cuda.is_available():
                    torch.cuda.empty_cache()
            except Exception:
                pass
            return {"unloaded": True, "model_id": model_id}
        self._pipelines.clear()
        return {"unloaded": True, "model_id": model_id}

    def run_job(self, params: dict[str, Any], progress_cb: ProgressCallback, cancel_event: Event) -> dict[str, Any]:
        if cancel_event.is_set():
            return {"cancelled": True}
        if shutil.which("ffmpeg") is None:
            raise EngineError("MODEL_UNAVAILABLE", "ffmpeg bulunamadı; video üretilemiyor.")

        model_id = params.get("model_id") or "videogen-cinematic-ffmpeg"
        out_dir = Path(params.get("out_dir") or params.get("output_dir") or "/tmp/dubstudio_videogen")
        out_dir.mkdir(parents=True, exist_ok=True)
        out_path = Path(params.get("out_path") or (out_dir / "scene.mp4"))
        out_path.parent.mkdir(parents=True, exist_ok=True)

        duration_ms = max(500, int(params.get("duration_ms") or 5000))
        width = max(320, int(params.get("width") or 1280))
        height = max(240, int(params.get("height") or 720))
        fps = max(12, min(60, int(params.get("fps") or 24)))
        scene_idx = int(params.get("scene_idx") or 0)
        title = str(params.get("title") or "")
        narration = str(params.get("narration_text") or "")
        visual_prompt = str(params.get("visual_prompt") or narration or title or "cinematic scene")
        burn_subtitles = bool(params.get("burn_subtitles", True))
        image_path = params.get("image_path")

        progress_cb({"done_units": 0, "total_units": 100, "note": "Sahne hazırlanıyor"})

        if model_id == "videogen-comfyui" and not image_path:
            clip = self._run_comfyui(params, out_dir, out_path, duration_ms, width, height, fps, visual_prompt, progress_cb, cancel_event)
            if cancel_event.is_set():
                return {"cancelled": True}
            if clip is not None:
                if clip != out_path:
                    self._render_output_size(
                        clip, out_path, duration_ms, width, height, fps,
                        _progress_range(progress_cb, 30, 100, "Video hazırlanıyor"), cancel_event,
                    )
                progress_cb({"done_units": 100, "total_units": 100, "note": "ComfyUI sahnesi tamamlandı"})
                return {"video_path": str(out_path), "duration_ms": duration_ms, "width": width, "height": height}

        if model_id == "videogen-diffusers-sdxl-turbo" and not image_path:
            gen_img = out_dir / "scene_keyframe.png"
            progress_cb({"done_units": 5, "total_units": 100, "note": "SDXL-Turbo modeli yükleniyor ve ana görsel üretiliyor"})
            self._generate_diffusers_image(model_id, visual_prompt, width, height, gen_img, params, lambda _: None)
            if cancel_event.is_set():
                return {"cancelled": True}
            progress_cb({"done_units": 30, "total_units": 100, "note": "Ana görsel hazır; video hareketi hazırlanıyor"})
            image_path = str(gen_img)

        ass_path = out_dir / "overlay.ass"
        use_ass = False
        if burn_subtitles and (title.strip() or narration.strip()):
            _write_ass(ass_path, width, height, duration_ms, title, narration)
            use_ass = True

        dur_s = duration_ms / 1000.0
        if image_path and Path(str(image_path)).exists():
            self._render_image_motion(
                Path(str(image_path)), out_path, ass_path if use_ass else None,
                duration_ms, dur_s, width, height, fps, scene_idx,
                _progress_range(progress_cb, 30 if model_id == "videogen-diffusers-sdxl-turbo" else 0, 100, "Video işleniyor"), cancel_event,
            )
        else:
            self._render_cinematic_bg(
                out_path, ass_path if use_ass else None,
                duration_ms, dur_s, width, height, fps, scene_idx,
                _progress_range(progress_cb, 0, 100, "Sinematik video oluşturuluyor"), cancel_event,
            )

        if cancel_event.is_set():
            return {"cancelled": True}
        progress_cb({"done_units": 100, "total_units": 100, "note": "Sahne klibi hazır"})
        return {
            "video_path": str(out_path),
            "duration_ms": duration_ms,
            "width": width,
            "height": height,
            "fps": fps,
        }

    def _render_output_size(
        self,
        source: Path,
        output: Path,
        duration_ms: int,
        width: int,
        height: int,
        fps: int,
        progress_cb: ProgressCallback,
        cancel_event: Event,
    ) -> None:
        vf = (
            f"scale={width}:{height}:force_original_aspect_ratio=decrease,"
            f"pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p"
        )
        _run_ffmpeg_progress(
            [
                "-y", "-i", str(source), "-vf", vf, "-r", str(fps),
                "-t", f"{duration_ms / 1000.0:.3f}", "-an",
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p",
                str(output),
            ],
            duration_ms,
            progress_cb,
            cancel_event,
            "Çıktı boyutu ayarlanıyor",
        )

    def _generate_diffusers_image(
        self,
        model_id: str,
        prompt: str,
        width: int,
        height: int,
        out_img: Path,
        params: dict[str, Any],
        progress_cb: ProgressCallback,
    ) -> None:
        if model_id not in self._pipelines:
            self.load_model({"model_id": model_id, "options": params.get("options") or {}})
        pipe = self._pipelines[model_id]
        progress_cb({"done_units": 0, "total_units": int(params.get("duration_ms") or 5000), "note": "AI sahne görseli üretiliyor"})
        # SDXL-Turbo works cleanly at 768x512 or 512x768 on 6 GB VRAM.
        gen_w = 768 if width >= height else 512
        gen_h = 512 if width >= height else 768
        try:
            res = pipe(prompt=prompt, num_inference_steps=4, guidance_scale=0.0, width=gen_w, height=gen_h)
            res.images[0].save(str(out_img))
        except Exception as exc:
            raise EngineError("VIDEOGEN_FAILED", f"AI görsel üretimi başarısız: {exc.__class__.__name__}: {exc}")

    def _run_comfyui(
        self,
        params: dict[str, Any],
        out_dir: Path,
        out_path: Path,
        duration_ms: int,
        width: int,
        height: int,
        fps: int,
        prompt: str,
        progress_cb: ProgressCallback,
        cancel_event: Event,
    ) -> Path | None:
        opts = params.get("options") or {}
        base_url = str(opts.get("comfyui_url") or "http://127.0.0.1:8188").rstrip("/")
        self.load_model({"model_id": "videogen-comfyui", "options": opts})
        workflow = opts.get("workflow_json")
        if not isinstance(workflow, dict):
            raise EngineError(
                "BAD_REQUEST",
                "ComfyUI için options.workflow_json sağlanmalı veya 'Sinematik FFmpeg' / 'Diffusers' modeli seçilmelidir.",
            )
        # Senaryoyu iş akışındaki metin kodlama düğümlerine aktar.
        wf = json.loads(json.dumps(workflow))
        for node in wf.values():
            if isinstance(node, dict) and "TextEncode" in str(node.get("class_type", "")):
                inputs = node.get("inputs")
                if isinstance(inputs, dict) and "text" in inputs:
                    inputs["text"] = prompt
        payload = json.dumps({"prompt": wf}).encode("utf-8")
        req = urllib.request.Request(f"{base_url}/prompt", data=payload, headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=15) as resp:
            prompt_id = json.loads(resp.read().decode("utf-8"))["prompt_id"]

        progress_cb({"done_units": 5, "total_units": 100, "note": "ComfyUI kuyruğunda; üretim ilerlemesi bekleniyor"})
        deadline = time.monotonic() + 1800
        while time.monotonic() < deadline:
            if cancel_event.is_set():
                return None
            with urllib.request.urlopen(f"{base_url}/history/{prompt_id}", timeout=10) as resp:
                hist = json.loads(resp.read().decode("utf-8"))
            if prompt_id in hist:
                outputs = hist[prompt_id].get("outputs", {})
                for out_node in outputs.values():
                    for key in ("gifs", "videos", "images"):
                        items = out_node.get(key) or []
                        if items:
                            item = items[0]
                            q = urllib.parse.urlencode({
                                "filename": item["filename"],
                                "subfolder": item.get("subfolder", ""),
                                "type": item.get("type", "output"),
                            })
                            dl = out_dir / item["filename"]
                            with urllib.request.urlopen(f"{base_url}/view?{q}", timeout=60) as fresp:
                                dl.write_bytes(fresp.read())
                            if key == "images":
                                # Animate generated image to match exact scene duration.
                                self._render_image_motion(
                                    dl, out_path, None, duration_ms, duration_ms / 1000.0,
                                    width, height, fps, 0,
                                    _progress_range(progress_cb, 30, 100, "ComfyUI görseli videoya dönüştürülüyor"),
                                    cancel_event,
                                )
                                return out_path
                            return dl
                raise EngineError("VIDEOGEN_FAILED", "ComfyUI çıktısında video/görsel bulunamadı.")
            time.sleep(1.0)
        raise EngineError("VIDEOGEN_FAILED", "ComfyUI yanıt zaman aşımı.")

    def _render_image_motion(
        self,
        image_path: Path,
        out_path: Path,
        ass_path: Path | None,
        duration_ms: int,
        dur_s: float,
        width: int,
        height: int,
        fps: int,
        scene_idx: int,
        progress_cb: ProgressCallback,
        cancel_event: Event,
    ) -> None:
        frames = max(1, int(round(dur_s * fps)))
        zoom_dir = "min(zoom+0.0008,1.15)" if scene_idx % 2 == 0 else "if(lte(zoom,1.0),1.15,max(1.001,zoom-0.0008))"
        vf = (
            f"scale={width*2}:{height*2}:force_original_aspect_ratio=increase,"
            f"crop={width*2}:{height*2},"
            f"zoompan=z='{zoom_dir}':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d={frames}:s={width}x{height}:fps={fps},"
            f"setsar=1,format=yuv420p"
        )
        if ass_path is not None:
            escaped = str(ass_path).replace("\\", "\\\\").replace(":", "\\:")
            vf += f",ass='{escaped}'"
        args = [
            "-y", "-loop", "1", "-i", str(image_path),
            "-vf", vf,
            "-t", f"{dur_s:.3f}",
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p",
            str(out_path),
        ]
        _run_ffmpeg_progress(args, duration_ms, progress_cb, cancel_event, "Sahne animasyonu")

    def _render_cinematic_bg(
        self,
        out_path: Path,
        ass_path: Path | None,
        duration_ms: int,
        dur_s: float,
        width: int,
        height: int,
        fps: int,
        scene_idx: int,
        progress_cb: ProgressCallback,
        cancel_event: Event,
    ) -> None:
        c0, c1 = _SCENE_PALETTES[scene_idx % len(_SCENE_PALETTES)]
        bg_ppm = out_path.parent / "bg_grad.ppm"
        _write_gradient_ppm(bg_ppm, c0, c1)
        frames = max(1, int(round(dur_s * fps)))
        zoom_dir = "min(zoom+0.0008,1.15)" if scene_idx % 2 == 0 else "if(lte(zoom,1.0),1.15,max(1.001,zoom-0.0008))"
        vf_parts = [
            f"scale={width*2}:{height*2}:force_original_aspect_ratio=increase",
            f"crop={width*2}:{height*2}",
            f"zoompan=z='{zoom_dir}':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d={frames}:s={width}x{height}:fps={fps}",
            "setsar=1",
            "format=yuv420p",
        ]
        if ass_path is not None:
            escaped = str(ass_path).replace("\\", "\\\\").replace(":", "\\:")
            vf_parts.append(f"ass='{escaped}'")
        vf = ",".join(vf_parts)
        args = [
            "-y", "-loop", "1", "-i", str(bg_ppm),
            "-vf", vf,
            "-t", f"{dur_s:.3f}",
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p",
            str(out_path),
        ]
        _run_ffmpeg_progress(args, duration_ms, progress_cb, cancel_event, "Sinematik sahne")
