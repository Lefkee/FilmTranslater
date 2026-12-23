#!/usr/bin/env bash
# Çalışan bir coordinator'ın sidecar stderr/stdout borularını boşaltır.
# Geçici çözüm: eski derlenmiş binary'lerde sidecar pipe'ı okunmadığı için
# llama.cpp stderr'i doldurup motoru kilitliyordu. Kalıcı düzeltme
# crates/dub-adapters/src/sidecar.rs içinde.
#
# Kullanım:
#   scripts/drain_sidecar_stderr.sh <parent_pid> [engine] [log_file]

set -u
PARENT="${1:?parent pid gerekli}"
ENGINE="${2:-llm}"
LOG="${3:-/tmp/opencode/${ENGINE}_sidecar_stderr.log}"
MARK_LOG="${LOG}.attach"
INTERVAL="${DRAIN_INTERVAL:-2}"

declare -A SEEN=()

while kill -0 "$PARENT" 2>/dev/null; do
  sidecar="$(pgrep -P "$PARENT" -f "sidecars/${ENGINE}/main.py" 2>/dev/null | head -n 1 || true)"
  if [[ -n "$sidecar" ]]; then
    target="$(readlink "/proc/${sidecar}/fd/2" 2>/dev/null || true)"
    if [[ "$target" =~ ^pipe:\[([0-9]+)\]$ ]]; then
      key="${BASH_REMATCH[1]}"
      if [[ -z "${SEEN[$key]:-}" ]]; then
        for fdinfo in /proc/"$PARENT"/fd/*; do
          [[ "$(readlink "$fdinfo" 2>/dev/null || true)" == "$target" ]] || continue
          [[ "$(ls -ld "$fdinfo" 2>/dev/null || true)" == lr-x* ]] || continue
          cat "$fdinfo" >> "$LOG" 2>/dev/null &
          SEEN["$key"]=1
          printf '%s attached engine=%s pipe=%s fd=%s\n' \
            "$(date -Is)" "$ENGINE" "$key" "$(basename "$fdinfo")" >> "$MARK_LOG"
          break
        done
      fi
    fi
  fi
  sleep "$INTERVAL"
done
