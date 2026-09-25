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

GARDE-FOUS (durcissement du 25/09/2026) — une valeur affichée sans contrôle
était instable (mesures relevées : 122, 106, 94, 94, 94, 98, 94, 108, des
outliers d'une vingtaine de ms) :

  1. **Train de clics** : le métronome clique RÉGULIÈREMENT (tous les temps).
     On exige ≥3 clics détectés dont l'espacement médian vaut `60000 / bpm`
     à ±10 ms — ce qui prouve que le 1er événement détecté est bien un clic du
     métronome et non un artefact.
  2. **Arrivée par ajustement** : l'instant du 1er clic n'est pas lu sur un seul
     front (bruité) mais **extrapolé par moindres carrés** sur tout le train
     (`t_i ≈ t0 + i × espacement`) → le bruit de détection est moyenné.
     Le résidu maximal de l'ajustement est rapporté.
  3. **Pics francs** : rapport pic / plancher de bruit ≥ 8 pour les deux sons.
  4. **Confiance** : « haute » (train + résidus faibles), « moyenne » (train
     court ou résidus moyens), « faible » (espacement non conforme ou pics
     noyés) → l'app NE DOIT PAS appliquer une valeur « faible ».

⚠️ BANDES : les clics NORMAUX du métronome (1 kHz, volume réduit) sont bien plus
faibles que l'ACCENT et sortent de la bande 900-2200 Hz — n'y chercher que le
train donne un clic toutes les 2 s (4/4) et rend le contrôle impossible. D'où
une bande métronome LARGE (200-3000 Hz), qui ne capte pas le burst 4 kHz de
l'app (sinusoïde pure, sans harmonique).

Sortie : un JSON sur stdout (le serveur le relit), ou un texte lisible avec
`--texte`. En cas d'échec : `{"ok": false, "erreur": "...", "confiance": "faible"}`.
"""
from __future__ import annotations

import argparse
import json
import sys
import wave

HOP_S = 0.001  # pas d'analyse : 1 ms
SEUIL_PIC = 0.35  # pic = au-dessus de 35 % du maximum de la bande
RECUL_ATTAQUE = 0.15  # l'attaque remonte au 1er échantillon > 15 % du pic
SEP_MIN_MS = 80  # deux événements distincts sont séparés d'au moins 80 ms
TOL_ESPACEMENT_MS = 10  # tolérance exigée entre clics du métronome
RATIO_MINI = 8.0  # rapport pic/plancher minimal pour un pic « franc »
PIC_MINI = 0.02  # amplitude ABSOLUE minimale d'un pic (−34 dBFS) : sans ce
# seuil, un plancher de bruit quasi nul (silence numérique) fait passer une
# fuite spectrale pour un « son » (vu : pic_web 0,0069 accepté avec ratio 701).
CLICS_MINI = 3  # clics exigés pour valider le train
RESIDU_HAUT_MS = 4.0  # résidu maximal toléré pour la confiance « haute »


def _charger(chemin: str):
    import numpy as np

    w = wave.open(chemin)
    sr = w.getframerate()
    x = np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768.0
    if w.getnchannels() > 1:
        x = x.reshape(-1, w.getnchannels()).mean(axis=1)
    return x, sr


def _bande(x, sr, lo: float, hi: float):
    from numpy.fft import irfft, rfft

    f = __import__("numpy").fft.rfftfreq(len(x), 1.0 / sr)
    X = rfft(x)
    X[(f < lo) | (f > hi)] = 0.0
    return irfft(X)


def _enveloppe(sig, sr: float, hop_s: float = HOP_S):
    import numpy as np

    hop = max(1, int(sr * hop_s))
    nf = len(sig) // hop
    return np.sqrt(np.add.reduceat(sig[: nf * hop] ** 2, np.arange(0, nf * hop, hop)) / hop)


def _pics(env, seuil_rel: float = SEUIL_PIC, sep_min_ms: float = SEP_MIN_MS):
    """Attaques des événements : pics de l'enveloppe au-dessus de
    `seuil_rel × max`, séparés d'au moins `sep_min_ms`. L'attaque est reculée au
    premier échantillon dépassant `RECUL_ATTAQUE × pic`. Renvoie (indices, pics)."""
    import numpy as np

    if len(env) == 0 or float(env.max()) <= 0.0:
        return [], []
    seuil = seuil_rel * float(env.max())
    sep = max(1, int(sep_min_ms / 1000.0 / HOP_S))
    idx, pics = [], []
    i = 0
    while i < len(env):
        if env[i] >= seuil:
            fin = min(len(env), i + sep)
            pk = i + int(np.argmax(env[i:fin]))
            back = pk
            while back > 0 and env[back] > RECUL_ATTAQUE * env[pk]:
                back -= 1
            idx.append(back)
            pics.append(float(env[pk]))
            i = pk + sep
        else:
            i += 1
    return idx, pics


def _ratio_pic(env, pic: float) -> float:
    """Rapport pic / plancher de bruit (médiane de l'enveloppe)."""
    import numpy as np

    plancher = float(np.median(env)) if len(env) else 0.0
    if plancher <= 0.0:
        return float("inf") if pic > 0 else 0.0
    return pic / plancher


def _ajustement_train(att_ms):
    """Ajuste `t_i ≈ t0 + i × pas` (moindres carrés) sur les attaques du train.

    Renvoie (t0, pas, residu_max) — t0 = instant estimé du PREMIER clic, robuste
    au bruit de détection de chacun. PUR (testable sans audio)."""
    n = len(att_ms)
    if n < 2:
        return None
    moyenne = sum(att_ms) / n
    indices = list(range(n))
    idx_moy = sum(indices) / n
    num = sum((i - idx_moy) * (t - moyenne) for i, t in zip(indices, att_ms))
    den = sum((i - idx_moy) ** 2 for i in indices)
    pas = num / den if den else 0.0
    t0 = moyenne - pas * idx_moy
    residu = max(abs(t - (t0 + i * pas)) for i, t in enumerate(att_ms))
    return t0, pas, residu


def mesurer(chemin: str, epoch_metro_ms: float, epoch_web_ms: float, bpm: float,
            bande_metro=(200.0, 3000.0), bande_web=(3700.0, 4300.0)) -> dict:
    x, sr = _charger(chemin)
    e_metro = _enveloppe(_bande(x, sr, *bande_metro), sr)
    e_web = _enveloppe(_bande(x, sr, *bande_web), sr)

    m_idx, m_pic = _pics(e_metro)
    w_idx, w_pic = _pics(e_web)
    res = {
        "ok": False,
        "confiance": "faible",
        "sr": sr,
        "duree_s": round(len(x) / sr, 3),
        "clics_metro": len(m_idx),
        "clics_web": len(w_idx),
        "pic_metro": round(float(e_metro.max()), 5) if len(e_metro) else 0.0,
        "pic_web": round(float(e_web.max()), 5) if len(e_web) else 0.0,
    }
    if not m_idx or not w_idx:
        manquant = "métronome" if not m_idx else "navigateur"
        res["erreur"] = (
            f"son {manquant} absent de la capture (bande "
            f"{bande_metro if not m_idx else bande_web} Hz)"
        )
        return res

    att_metro_ms = [i * HOP_S * 1000 for i in m_idx]
    att_web_ms = [i * HOP_S * 1000 for i in w_idx]
    ratio_metro = _ratio_pic(e_metro, m_pic[0])
    ratio_web = _ratio_pic(e_web, w_pic[0])
    inf = float("inf")
    res.update({
        "ratio_metro": None if ratio_metro == inf else round(ratio_metro, 1),
        "ratio_web": None if ratio_web == inf else round(ratio_web, 1),
        "arrivee_web_ms": round(att_web_ms[0]),
    })

    # ── Train de clics : espacement + arrivée ajustée ────────────────────────
    attendu = 60000.0 / bpm if bpm > 0 else 0.0
    fit = _ajustement_train(att_metro_ms)
    espacement_ok = None
    residu_max = None
    if fit:
        t0, pas, residu_max = fit
        res["arrivee_metro_ms"] = round(t0)
        res["espacement_ms"] = round(pas, 1)
        res["espacement_attendu_ms"] = round(attendu, 1) if attendu else None
        res["ecart_espacement_ms"] = round(pas - attendu, 1) if attendu else None
        res["residu_max_ms"] = round(residu_max, 2)
        if attendu > 0:
            espacement_ok = abs(pas - attendu) <= TOL_ESPACEMENT_MS
    else:
        res["arrivee_metro_ms"] = round(att_metro_ms[0])
        res["espacement_attendu_ms"] = round(attendu, 1) if attendu else None

    pics_francs = (
        ratio_metro >= RATIO_MINI
        and ratio_web >= RATIO_MINI
        and float(e_metro.max()) >= PIC_MINI
        and float(e_web.max()) >= PIC_MINI
    )
    if not pics_francs:
        res["erreur"] = (
            f"pics trop faibles (rapport métro {res['ratio_metro']}, navigateur "
            f"{res['ratio_web']} ; ampleurs {res['pic_metro']} / {res['pic_web']} — "
            f"minimums {RATIO_MINI} et {PIC_MINI})"
        )
        return res
    if len(m_idx) < CLICS_MINI or fit is None:
        res["confiance"] = "moyenne"
        res["erreur"] = f"train trop court ({len(m_idx)} clic(s) détecté(s) — minimum {CLICS_MINI})"
        return res
    if espacement_ok is False:
        res["erreur"] = (
            f"clics du métronome irréguliers : {res['espacement_ms']} ms au lieu de "
            f"{res['espacement_attendu_ms']} ms (écart {res['ecart_espacement_ms']:+.1f} ms)"
        )
        return res
    res["confiance"] = "haute" if residu_max <= RESIDU_HAUT_MS else "moyenne"

    delta_demande_ms = epoch_web_ms - epoch_metro_ms
    comp = (att_web_ms[0] - res["arrivee_metro_ms"]) - delta_demande_ms
    res.update({
        "ok": True,
        "delta_demande_ms": round(delta_demande_ms),
        "comp_ms": round(comp),
        "comp_ms_f": round(comp, 1),
    })
    res.pop("erreur", None)
    return res


def _selftest() -> int:
    """Fabrique une capture SYNTHÉTIQUE (clics métronome + burst 4 kHz à un
    décalage connu) et vérifie que l'analyse le retrouve — sans matériel."""
    import os
    import tempfile

    import numpy as np

    sr = 48000
    duree_s = 4.5
    m_epoch, w_epoch = 1_000_000.0, 1_001_200.0
    decalage_vrai = 37.0  # ms : arrivée du burst = métro + 1200 ms + 37 ms
    t_metro = 1.5  # 1er clic métronome à 1,5 s de capture
    t_web = t_metro + (w_epoch - m_epoch) / 1000.0 + decalage_vrai / 1000.0

    n = int(sr * duree_s)
    x = np.zeros(n, dtype=np.float32)
    t = np.arange(n) / sr
    for i in range(6):  # train de clics (accent tous les 4)
        t0 = t_metro + i * 0.5
        env = np.where((t >= t0) & (t < t0 + 0.03), np.exp(-(t - t0) * 120), 0.0)
        freq = 2000.0 if i % 4 == 0 else 1000.0
        # Rapport accent/clic normal ~0,5 : du même ordre que sur la machine
        # (sinon le seuil de pic ne verrait que les accents — train trop court).
        amp = 1.0 if i % 4 == 0 else 0.5
        x += (amp * env * np.sin(2 * np.pi * freq * (t - t0))).astype(np.float32)
    env = np.where((t >= t_web) & (t < t_web + 0.05), 1.0, 0.0)
    x += (0.7 * env * np.sin(2 * np.pi * 4000.0 * (t - t_web))).astype(np.float32)

    chemin = os.path.join(tempfile.gettempdir(), "calib_selftest.wav")
    with wave.open(chemin, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(sr)
        w.writeframes((np.clip(x, -1, 1) * 32767).astype("<i2").tobytes())

    r = mesurer(chemin, m_epoch, w_epoch, 120.0)
    ecart = abs(float(r.get("comp_ms", 1e9)) - decalage_vrai)
    ok = bool(r.get("ok")) and r.get("confiance") == "haute" and ecart <= 2.0
    print(f"capture synthétique : décalage injecté {decalage_vrai:+.1f} ms → "
          f"mesuré {r.get('comp_ms')} ms (confiance {r.get('confiance')}, "
          f"{r.get('clics_metro')} clics, résidu {r.get('residu_max_ms')} ms)")
    print("✅ selftest OK" if ok else f"❌ selftest KO ({r.get('erreur')})")
    return 0 if ok else 1


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description="Calibration acoustique métronome ↔ navigateur")
    # ⚠️ Aucun argument n'est `required` : `--selftest` doit pouvoir tourner seul.
    p.add_argument("--wav", default=None, help="capture du monitor (WAV)")
    p.add_argument("--metro-epoch-ms", type=float, default=None,
                   help="échéance absolue (ms Unix) du 1er clic du métronome")
    p.add_argument("--web-epoch-ms", type=float, default=None,
                   help="échéance absolue (ms Unix) du burst 4 kHz de l'app")
    p.add_argument("--bpm", type=float, default=None,
                   help="tempo du clic (sert à vérifier l'espacement réel des clics)")
    p.add_argument("--bande-metro", default="200,3000",
                   help="lo,hi du clic métronome (LARGE : accent + clics normaux)")
    p.add_argument("--bande-web", default="3700,4300", help="lo,hi du burst navigateur")
    p.add_argument("--texte", action="store_true", help="sortie lisible plutôt que JSON")
    p.add_argument("--selftest", action="store_true",
                   help="auto-test SANS matériel : capture synthétique à décalage connu")
    a = p.parse_args(argv)
    if a.selftest:
        return _selftest()
    manquants = [n for n, v in (("--wav", a.wav), ("--metro-epoch-ms", a.metro_epoch_ms),
                                ("--web-epoch-ms", a.web_epoch_ms), ("--bpm", a.bpm)) if v is None]
    if manquants:
        p.error("arguments manquants : " + ", ".join(manquants))
    try:
        bm = tuple(float(v) for v in a.bande_metro.split(","))
        bw = tuple(float(v) for v in a.bande_web.split(","))
        r = mesurer(a.wav, a.metro_epoch_ms, a.web_epoch_ms, a.bpm, bm, bw)
    except Exception as e:  # noqa: BLE001 — on renvoie l'erreur au serveur
        r = {"ok": False, "confiance": "faible", "erreur": f"{type(e).__name__}: {e}"}
    if a.texte:
        if r.get("ok"):
            print(f"confiance {r['confiance']} · {r['clics_metro']} clics (espacement "
                  f"{r['espacement_ms']} ms vs {r['espacement_attendu_ms']} ms attendu, "
                  f"résidu max {r.get('residu_max_ms')} ms)")
            print(f"arrivée métro {r['arrivee_metro_ms']} ms · arrivée navigateur {r['arrivee_web_ms']} ms")
            print(f"⇒ décalage = {r['comp_ms']:+d} ms (positif = le morceau doit démarrer plus tôt)")
        else:
            print(f"❌ {r.get('erreur')} (confiance {r.get('confiance')})")
        return 0 if r.get("ok") else 1
    print(json.dumps(r, ensure_ascii=False))
    return 0 if r.get("ok") else 1


if __name__ == "__main__":
    sys.exit(main())
