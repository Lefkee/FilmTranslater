#!/usr/bin/env python3
"""Yerel tokensuz diyarizasyon modelini veritabanına kaydeder.

Çalıştır (mevcut iş bitince):
  python3 scripts/setup_local_diarize.py --auto-project
"""

from __future__ import annotations

import argparse
import json
import sqlite3
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_DB = ROOT / ".dubstudio" / "dubstudio.db"
DEFAULT_MODEL = (
    ROOT / ".dubstudio" / "models" / "huggingface" / "hub"
    / "models--speechbrain--spkrec-ecapa-voxceleb" / "snapshots"
    / "0f99f2d0ebe89ac095bcc5903c4dd8f72b367286"
)
MODEL_ID = "local-ecapa-diarize"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--db", default=str(DEFAULT_DB))
    ap.add_argument("--model-dir", default=str(DEFAULT_MODEL))
    ap.add_argument(
        "--auto-project", action="store_true",
        help="Minecraft projelerinin speaker_count ayarını siler (otomatik tespit).",
    )
    ap.add_argument("--project-id", default=None)
    args = ap.parse_args()

    db = Path(args.db).expanduser()
    model_dir = Path(args.model_dir).expanduser()
    if not db.is_file():
        raise SystemExit(f"Veritabanı bulunamadı: {db}")
    if not (model_dir / "hyperparams.yaml").is_file():
        raise SystemExit(f"Yerel model bulunamadı: {model_dir}")

    con = sqlite3.connect(db)
    con.execute(
        """INSERT OR REPLACE INTO model_catalog
           (id,name,capability,version,source_url,sha256,size_bytes,license,
            turkish_support,min_vram_mb,min_ram_mb,runtime,notes,manifest_json,installed_by_default)
           VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)""",
        (
            MODEL_ID,
            "Yerel ECAPA Konuşmacı Ayrımı (Tokensuz)",
            "diarize",
            "1.0",
            "",
            "",
            90_000_000,
            "Apache-2.0 / SpeechBrain",
            "adapter",
            0,
            1024,
            "python/speechbrain",
            "ECAPA + WebRTC VAD + kümeleme; HF belirteci gerekmez, varsayılan CPU.",
            None,
            1,
        ),
    )
    nodes = [r[0] for r in con.execute("SELECT id FROM nodes")]
    for node_id in nodes:
        con.execute(
            """INSERT OR REPLACE INTO node_models
               (node_id,model_id,local_path,state,installed_at,last_used_at)
               VALUES (?,?,?,?,?,NULL)""",
            (node_id, MODEL_ID, str(model_dir), "installed", int(time.time() * 1000)),
        )

    if args.auto_project or args.project_id:
        rows = con.execute("SELECT id,title,settings_json FROM projects").fetchall()
        for pid, title, settings_json in rows:
            if args.project_id and pid != args.project_id:
                continue
            if not args.auto_project and "minecraft" not in title.lower():
                continue
            try:
                settings = json.loads(settings_json or "{}")
            except Exception:
                settings = {}
            if isinstance(settings, dict):
                settings.pop("speaker_count", None)
                con.execute(
                    "UPDATE projects SET settings_json=?, updated_at=? WHERE id=?",
                    (json.dumps(settings, ensure_ascii=False), int(time.time() * 1000), pid),
                )
                print(f"Otomatik sayı için temizlendi: {pid} ({title})")
    con.commit()
    print(f"Kaydedildi: {MODEL_ID} / {len(nodes)} düğüm")
    con.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
