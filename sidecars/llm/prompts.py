"""Prompt templates for contextual translation and QC."""

from __future__ import annotations

import json
from typing import Any


def _split_neighbors(raw: Any) -> tuple[list[Any], list[Any]]:
    if isinstance(raw, dict):
        return list(raw.get("previous", [])), list(raw.get("next", []))
    if isinstance(raw, list):
        return list(raw), []
    return [], []


def build_translation_prompt(payload: dict[str, Any]) -> tuple[str, str]:
    """Return (system, prompt) for translation."""
    system = (
        "You are a professional dubbing translator. "
        "Translate dialogue into natural Turkish suitable for lip-sync dubbing. "
        "Preserve meaning, tone, character voice, and intent. "
        "Use the glossary and translation memory when relevant. "
        "Respect scene context and neighbor lines. "
        "Return JSON only with keys: translated_text, notes, glossary_hits, risk_flags."
    )
    prev_lines, next_lines = _split_neighbors(payload.get("neighbors"))
    context = {
        "source_text": payload.get("source_text", ""),
        "previous_lines": prev_lines,
        "next_lines": next_lines,
        "scene_summary": payload.get("scene_summary", ""),
        "character_card": payload.get("character_card", {}),
        "glossary": payload.get("glossary", []),
        "translation_memory": payload.get("translation_memory", []),
        "target_language": payload.get("target_language") or payload.get("target_lang") or "tr",
        "style_notes": payload.get("style_notes", ""),
    }
    prompt = (
        "Translate the source line using the context below.\n"
        "Keep the output short and speakable.\n"
        "Context JSON:\n"
        f"{json.dumps(context, ensure_ascii=False, indent=2)}\n"
    )
    return system, prompt


def build_qc_prompt(payload: dict[str, Any]) -> tuple[str, str]:
    """Return (system, prompt) for QC."""
    system = (
        "You are a dubbing quality-control reviewer. "
        "Check translation quality for meaning, tone, terminology, and dubbing suitability. "
        "Return JSON only with keys: passed, issues, suggested_text. "
        "issues must be a list of objects with keys: code, severity, message."
    )
    prev_lines, next_lines = _split_neighbors(payload.get("neighbors"))
    context = {
        "source_text": payload.get("source_text", ""),
        "translated_text": payload.get("translated_text", ""),
        "previous_lines": prev_lines,
        "next_lines": next_lines,
        "scene_summary": payload.get("scene_summary", ""),
        "character_card": payload.get("character_card", {}),
        "glossary": payload.get("glossary", []),
        "translation_memory": payload.get("translation_memory", []),
        "constraints": payload.get("constraints", {}),
    }
    prompt = (
        "Review the translation and report structured QC issues.\n"
        "Context JSON:\n"
        f"{json.dumps(context, ensure_ascii=False, indent=2)}\n"
    )
    return system, prompt


def build_context_prompt(payload: dict[str, Any]) -> tuple[str, str]:
    """Return (system, prompt) for scene context analysis."""
    system = (
        "You are a dubbing director analyzing a film scene. "
        "Summarize the scene, speaker relationships, emotional tone, and recurring terms. "
        "Return JSON only with keys: summary, tone, terms."
    )
    context = {
        "scene_id": payload.get("scene_id", ""),
        "lines": payload.get("lines", []),
        "glossary": payload.get("glossary", []),
    }
    prompt = (
        "Analyze this scene for Turkish dubbing consistency.\n"
        "Context JSON:\n"
        f"{json.dumps(context, ensure_ascii=False, indent=2)}\n"
    )
    return system, prompt
