#!/usr/bin/env python3
"""Mesure ACOUSTIQUE du décalage entre le clic du MÉTRONOME et le clic du
NAVIGATEUR (bouton « Calibrer » de chordZIC).

Principe : on demande les DEUX sons à des dates ABSOLUES connues et on mesure
leur ARRIVÉE dans la MÊME capture (monitor d'un sink PipeWire) :

    comp = (arrivée_web  − epoch_web)  −  (arrivée_metro − epoch_metro)

Le « const » de la capture (délai de démarrage de sox, tampon du monitor)
s'annule : il s'ajoute aux deux arrivées. `comp` est donc le seul écart des
deux CHEMINS audio (métronome PyAudio/PipeWire ↔ morceau Web Audio).

Signe : `comp > 0` → le chemin du navigateur est plus LENT → le MORCEAU doit
démarrer plus tôt (c'est la convention du champ « Décalage REC »).

Sortie : un JSON sur stdout (le serveur le relit), ou un texte lisible avec
`--texte`. En cas d'échec : `{"ok": false, "erreur": "..."}` et code 1.

Bandes de fréquences (a priori, surchargeables) :
  • métronome : 900–2200 Hz (clic 1 kHz, accent 2 kHz) ;
  • navigateur : 3700–4300 Hz (burst 4 kHz émis par l'app).
"""
from __future__ import annotations

import argparse
import json
import sys
import wave

HOP_S = 0.002  # fenêtre d'analyse : 2 ms (résolution suffisante, robuste)


def _charger(chemin: str):
    import numpy as np

    w = wave.open(chemin)
    sr = w.getframerate()
    x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768.0
    if w.getnchannels() > 1:
        x = x.reshape(-1, w.getnchannels()).mean(axis=1)
    return x, sr


def _bande(x, sr, lo: float, hi: float):
    import numpy as np
    from numpy.fft import irfft, rfft

    f = np.fft.rfftfreq(len(x), 1.0 / sr)
    X = rfft(x)
    X[(f < lo) | (f > hi)] = 0.0
    return irfft(X)


def _enveloppe(sig, sr: float, hop_s: float = HOP_S):
    import numpy as np

    hop = int(sr * hop_s)
    nf = len(sig) // hop
    return np.sqrt(np.add.reduceat(sig[: nf * hop] ** 2, np.arange(0, nf * hop, hop)) / hop)


def _attaque(env, rel: float = 0.3, sustain: int = 3):
    """Premier instant où la bande dépasse `rel × max` pendant `sustain` pas."""
    import numpy as np

    if len(env) == 0:
        return None
    seuil = rel * float(env.max())
    if seuil <= 0.0:
        return None
    for i in range(len(env) - sustain):
        if all(env[j] > seuil for j in range(i, i + sustain)):
            return i * HOP_S
    return None


def mesurer(chemin: str, epoch_metro_ms: float, epoch_web_ms: float,
            bande_metro=(900.0, 2200.0), bande_web=(3700.0, 4300.0)) -> dict:
    x, sr = _charger(chemin)
    e_metro = _enveloppe(_bande(x, sr, *bande_metro), sr)
    e_web = _enveloppe(_bande(x, sr, *bande_web), sr)
    a_metro = _attaque(e_metro)
    a_web = _attaque(e_web)
    res = {
        "ok": False,
        "sr": sr,
        "duree_s": round(len(x) / sr, 3),
        "pic_metro": round(float(e_metro.max()), 5) if len(e_metro) else 0.0,
        "pic_web": round(float(e_web.max()), 5) if len(e_web) else 0.0,
        "arrivee_metro_ms": None if a_metro is None else round(a_metro * 1000),
        "arrivee_web_ms": None if a_web is None else round(a_web * 1000),
    }
    if a_metro is None or a_web is None:
        manquant = "métronome" if a_metro is None else "navigateur"
        res["erreur"] = f"son {manquant} absent de la capture (bande {bande_metro if a_metro is None else bande_web})"
        return res
    delta_demande_ms = epoch_web_ms - epoch_metro_ms
    comp = (a_web - a_metro) * 1000.0 - delta_demande_ms
    res.update({
        "ok": True,
        "delta_demande_ms": round(delta_demande_ms),
        "comp_ms": round(comp),
        "comp_ms_f": round(comp, 1),
    })
    return res


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description="Calibration acoustique métronome ↔ navigateur")
    p.add_argument("--wav", required=True, help="capture du monitor (WAV)")
    p.add_argument("--metro-epoch-ms", type=float, required=True,
                   help="échéance absolue (ms Unix) du 1er clic du métronome")
    p.add_argument("--web-epoch-ms", type=float, required=True,
                   help="échéance absolue (ms Unix) du burst 4 kHz de l'app")
    p.add_argument("--bande-metro", default="900,2200", help="lo,hi du clic métronome")
    p.add_argument("--bande-web", default="3700,4300", help="lo,hi du burst navigateur")
    p.add_argument("--texte", action="store_true", help="sortie lisible plutôt que JSON")
    a = p.parse_args(argv)
    try:
        bm = tuple(float(v) for v in a.bande_metro.split(","))
        bw = tuple(float(v) for v in a.bande_web.split(","))
        r = mesurer(a.wav, a.metro_epoch_ms, a.web_epoch_ms, bm, bw)
    except Exception as e:  # noqa: BLE001 — on renvoie l'erreur au serveur
        r = {"ok": False, "erreur": f"{type(e).__name__}: {e}"}
    if a.texte:
        if r.get("ok"):
            print(f"arrivée métro {r['arrivee_metro_ms']} ms · arrivée navigateur {r['arrivee_web_ms']} ms")
            print(f"⇒ décalage = {r['comp_ms']:+d} ms (positif = le morceau doit démarrer plus tôt)")
        else:
            print(f"❌ {r.get('erreur')}")
        return 0 if r.get("ok") else 1
    print(json.dumps(r, ensure_ascii=False))
    return 0 if r.get("ok") else 1


if __name__ == "__main__":
    sys.exit(main())
