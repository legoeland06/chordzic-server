#!/usr/bin/env python3
"""Détection du tempo (beat_this) pour chordZIC.

Installation du venv dédié (Python 3.11, torch CPU) :
  uv venv --python 3.11 ~/Dev/chordzic-tempo-venv
  uv pip install --python ~/Dev/chordzic-tempo-venv/bin/python \
      torch torchaudio --index-url https://download.pytorch.org/whl/cpu
  uv pip install --python ~/Dev/chordzic-tempo-venv/bin/python beat-this soundfile
Le modèle final0 (~81 Mo) est téléchargé au premier appel dans
~/.cache/torch/hub/checkpoints/beat_this-final0.ckpt.
Chemin du Python surchargeable par CHORDZIC_TEMPO_PYTHON.

Usage : detect_tempo.py <fichier_audio>
Sortie : un objet JSON sur stdout :
  { "ok": true, "bpm": 95.02, "bpmRounded": 95, "beatCount": 172,
    "downbeatCount": 43, "durationSec": 244.36,
    "firstBeatSec": 0.33, "lastBeatSec": 243.9, "intervals": {"median": 0.6316, "std": 0.012},
    "beats": [...], "downbeats": [...] }

Le modèle beat_this (CPJKU, ISMIR 2024) prédit les temps ; le BPM est estimé
depuis l'intervalle médian entre temps consécutifs (robuste aux outliers).
Tout bavardage du modèle part sur stderr (stdout = JSON seul)."""
import contextlib
import json
import statistics
import sys


def main() -> int:
    if len(sys.argv) < 2:
        print(json.dumps({"ok": False, "error": "usage: detect_tempo.py <audio>"}))
        return 2
    path = sys.argv[1]
    try:
        # Imports/téléchargement du modèle : logs sur stderr uniquement
        with contextlib.redirect_stdout(sys.stderr):
            from beat_this.inference import File2Beats
            f2b = File2Beats(checkpoint_path="final0", device="cpu", dbn=False)
            beats, downbeats = f2b(path)
        beats = [float(b) for b in beats]
        downbeats = [float(d) for d in downbeats]
        if len(beats) < 2:
            print(json.dumps({"ok": False, "error": "pas assez de temps détectés (morceau trop court ou trop calme ?)"}))
            return 3
        diffs = [b - a for a, b in zip(beats, beats[1:]) if b - a > 1e-4]
        if not diffs:
            print(json.dumps({"ok": False, "error": "intervalles de temps invalides"}))
            return 4
        med = statistics.median(diffs)
        std = statistics.pstdev(diffs) if len(diffs) > 1 else 0.0
        bpm = 60.0 / med if med > 0 else 0.0
        duration = (beats[-1] - beats[0]) if len(beats) > 1 else 0.0
        out = {
            "ok": True,
            "bpm": round(bpm, 2),
            "bpmRounded": int(round(bpm)),
            "beatCount": len(beats),
            "downbeatCount": len(downbeats),
            "firstBeatSec": round(beats[0], 4),
            "lastBeatSec": round(beats[-1], 4),
            "intervals": {"median": round(med, 4), "std": round(std, 4)},
            "beats": [round(b, 4) for b in beats],
            "downbeats": [round(d, 4) for d in downbeats],
        }
        print(json.dumps(out))
        return 0
    except Exception as e:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": str(e)}))
        return 1


if __name__ == "__main__":
    sys.exit(main())
