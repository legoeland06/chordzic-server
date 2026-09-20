#!/usr/bin/env python3
# ═══════════════════════════════════════════════════════════════════════════════
# eval_snapshots.py — GOLDEN SNAPSHOTS de /render-notes (checklist B.3)
# ═══════════════════════════════════════════════════════════════════════════════
# POURQUOI : les tests vérifient des assertions écrites à la main ; l'eval
# musicale (eval_musical.py) NOTE le respect d'une rubrique. Aucun des deux ne
# détecte une DÉRIVE SILENCIEUSE : un rendu qui change insensiblement sans
# qu'aucune assertion explicite ne le couvre.
#
# PRINCIPE : entrée figée + SEED FIXE (0) ⇒ sortie DÉTERMINISTE. On versionne
# la sortie exacte (« golden snapshot »). Toute différence est soit :
#   • un CHOIX assumé  → on régénère (--update) et le diff se RELIT en revue ;
#   • une RÉGRESSION   → on corrige le moteur.
# Jamais de --update automatique en CI : la relecture du diff est le contrôle.
#
# COUVERTURE (familles de la checklist B.3, vérifiées par contrôles explicites) :
#   walking · comping · nappes · drums jazz · drums reggae · percus · riff ·
#   gimic · lead/accent · break/annotations
#
# Usage :
#   python3 scripts/eval_snapshots.py               # compare au serveur :4000
#   python3 scripts/eval_snapshots.py --update      # régénère (APRÈS relecture !)
#   python3 scripts/eval_snapshots.py --case reggae_ternaire_walking -v
#   python3 scripts/eval_snapshots.py --selftest    # aucun serveur requis
#
# Code de sortie : 0 = conforme · 1 = dérive / contrôle en échec · 2 = usage
#
# ⚠️ Le serveur doit tourner (`chordj`). Aucun effet de bord : POST /render-notes
#    uniquement, seed fixe, aucune écriture hors du dossier scripts/snapshots/
#    (et seulement avec --update).
# ═══════════════════════════════════════════════════════════════════════════════

import argparse
import json
import os
import sys
import urllib.request

DEFAULT_HOST = "http://127.0.0.1:4000"
ICI = os.path.dirname(os.path.abspath(__file__))
DOSSIER_SNAP = os.path.join(ICI, "snapshots")
SEED = 0  # fixe par définition : c'est lui qui rend le rendu déterministe

# ── Grilles de référence (mêmes que l'eval musicale) ─────────────────────────
MINEURE_8M = [
    (["C4", "Eb4", "G4"], 4), (["F4", "A4", "C5"], 4),
    (["G4", "B4", "D5", "F5"], 4), (["C4", "Eb4", "G4"], 4),
    (["C4", "Eb4", "G4"], 4), (["F4", "A4", "C5"], 4),
    (["G4", "B4", "D5", "F5"], 4), (["C4", "Eb4", "G4"], 4),
]
JAZZ_8M = [
    (["D4", "F4", "A4", "C5"], 4), (["G3", "B3", "D4", "F4"], 4),
    (["C4", "E4", "G4", "B4"], 4), (["C4", "E4", "G4", "B4"], 4),
    (["D4", "F4", "A4", "C5"], 4), (["G3", "B3", "D4", "F4"], 4),
    (["C4", "E4", "G4", "B4"], 4), (["C4", "E4", "G4", "B4"], 4),
]
POP_8M = [
    (["C4", "E4", "G4"], 4), (["A3", "C4", "E4"], 4),
    (["F3", "A3", "C4"], 4), (["G3", "B3", "D4"], 4),
    (["C4", "E4", "G4"], 4), (["A3", "C4", "E4"], 4),
    (["F3", "A3", "C4"], 4), (["G3", "B3", "D4"], 4),
]

# ── Pistes (mêmes rôles/canaux que la liste par défaut de l'app) ─────────────
def tr(ch, program, volume, drums=False):
    return {"channel": ch, "program": program, "volume": volume,
            "mute": False, "drums": drums}


def tracks_nappes():
    """Canal 3 = CORDES (program 48) → famille « nappes »."""
    return [tr(0, 51, 60), tr(1, 0, 80, True), tr(2, 33, 70),
            tr(3, 48, 60), tr(4, 2, 50), tr(5, 0, 100), tr(9, 1, 90, True)]


def tracks_comping():
    """Canal 3 = PIANO GM (program 0) → famille « comping » (plaqués)."""
    return [tr(0, 51, 60), tr(1, 0, 80, True), tr(2, 33, 70),
            tr(3, 0, 60), tr(4, 2, 50), tr(5, 0, 100), tr(9, 1, 90, True)]


# Structure (balises + annotations) — la grille fait 8 mesures = 32 temps.
STRUCT_ANNOT = [
    {"beat": 0, "tag": "Intro", "end_beat": 8, "depth": 0},
    {"beat": 8, "tag": "Couplet", "end_beat": 24, "depth": 0},
    {"beat": 24, "tag": "Refrain", "end_beat": 32, "depth": 0},
    {"beat": 8, "mark": "FILL", "depth": 0},
    {"beat": 16, "mark": "DRUMS ONLY", "end_beat": 20, "depth": 0},
    {"beat": 28, "mark": "BREAK", "depth": 0},
]
STRUCT_GIMIC = [
    {"beat": 4, "mark": "GIMIC", "depth": 0},
    {"beat": 12, "mark": "GIMIC", "depth": 0},
    {"beat": 20, "mark": "GIMIC", "depth": 0},
]
# Le RIFF est lui aussi piloté par ANNOTATION (plage encadrante).
STRUCT_RIFF = [{"beat": 0, "mark": "RIFF", "end_beat": 32, "depth": 0}]

# ── Cas de référence ─────────────────────────────────────────────────────────
# « familles » = ce que le cas sert à figer (vérifié par les contrôles plus bas).
CASES = [
    {"nom": "reggae_ternaire_walking", "pattern": "reggae", "groove": "ternaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes()},
    {"nom": "reggae_binaire_walking", "pattern": "reggae", "groove": "binaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes()},
    {"nom": "reggae_riff_human_0", "pattern": "reggae", "groove": "ternaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes(),
     "structure": STRUCT_RIFF, "reggae": {"riff_human": 0}},
    {"nom": "reggae_riff_human_100", "pattern": "reggae", "groove": "ternaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes(),
     "structure": STRUCT_RIFF, "reggae": {"riff_human": 100}},
    {"nom": "jazz_ternaire_walking", "pattern": "jazz", "groove": "ternaire",
     "walking": True, "seq": JAZZ_8M, "tracks": tracks_comping()},
    {"nom": "jazz_binaire_walking", "pattern": "jazz", "groove": "binaire",
     "walking": True, "seq": JAZZ_8M, "tracks": tracks_comping()},
    {"nom": "pop_comping_ext9", "pattern": "pop", "groove": "ternaire",
     "seq": POP_8M, "tracks": tracks_comping(),
     "tonality": {"tonic": 0, "minor": False}, "diatonic_ext": True},
    {"nom": "bossa_ternaire_nappes", "pattern": "bossa", "groove": "ternaire",
     "seq": JAZZ_8M, "tracks": tracks_nappes()},
    {"nom": "reggae_annotations", "pattern": "reggae", "groove": "ternaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes(),
     "structure": STRUCT_ANNOT},
    {"nom": "reggae_gimic", "pattern": "reggae", "groove": "ternaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes(),
     "structure": STRUCT_GIMIC},
    {"nom": "rock_ternaire_appuis", "pattern": "rock", "groove": "ternaire",
     "walking": True, "seq": MINEURE_8M, "tracks": tracks_nappes()},
]

CH_LEAD, CH_PERCUS, CH_BASS, CH_NAPPES, CH_ACCENT, CH_PIANO, CH_DRUMS = 0, 1, 2, 3, 4, 5, 9


# ── Utilitaires ──────────────────────────────────────────────────────────────
def post_json(host, chemin, body, timeout=60):
    req = urllib.request.Request(
        host + chemin, data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"}, method="POST")
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode())


def body_de(case):
    b = {
        "seq": [{"notes": n, "beats": t} for n, t in case["seq"]],
        "tempo": case.get("tempo", 120),
        "sig": case.get("sig", "4/4"),
        "pattern": case["pattern"],
        "groove": case["groove"],
        "walking": case.get("walking", False),
        "tracks": case["tracks"],
        "seed": SEED,
        "master_vol": 127,
    }
    for cle in ("structure", "tonality", "diatonic_ext", "reggae", "sig", "tempo"):
        if cle in case:
            b[cle] = case[cle]
    return b


def rendu(host, case):
    return post_json(host, "/render-notes", body_de(case))["notes"]


def normaliser(notes):
    """Forme canonique : [canal, début, hauteur, durée, vélocité], arrondie."""
    return sorted(
        [int(n["channel"]), round(float(n["start_time"]), 6), int(n["pitch"]),
         round(float(n["duration"]), 6), int(n["velocity"])]
        for n in notes)


def chemin_snap(nom):
    return os.path.join(DOSSIER_SNAP, nom + ".json")


def lire_snap(nom):
    with open(chemin_snap(nom), encoding="utf-8") as f:
        return json.load(f)


def ecrire_snap(nom, notes, case):
    data = {
        "nom": nom,
        "seed": SEED,
        "entree": {
            "pattern": case["pattern"], "groove": case["groove"],
            "seq": [[n, t] for n, t in case["seq"]],
        },
        "n": len(notes),
        "par_canal": {str(c): sum(1 for x in notes if x[0] == c)
                      for c in sorted({x[0] for x in notes})},
        "notes": notes,
    }
    os.makedirs(DOSSIER_SNAP, exist_ok=True)
    with open(chemin_snap(nom), "w", encoding="utf-8") as f:
        json.dump(data, f, indent=1, ensure_ascii=False)
        f.write("\n")
    return data


def premiere_difference(attendu, obtenu):
    """Renvoie (i, ligne_attendue, ligne_obtenue) ou None si identiques."""
    n = max(len(attendu), len(obtenu))
    for i in range(n):
        a = attendu[i] if i < len(attendu) else None
        o = obtenu[i] if i < len(obtenu) else None
        if a != o:
            return i, a, o
    return None


# ── Contrôles de couverture (les familles sont RÉELLEMENT exercées) ───────────
def a_notes(rendus, cas, canal):
    return [x for x in rendus[cas] if x[0] == canal]


def programme_de(case, canal):
    for t in case["tracks"]:
        if t["channel"] == canal:
            return t["program"]
    return None


def sur_la_grille(t, div, tol=0.05):
    return abs(t / div - round(t / div)) * div <= tol


def controles_couverture(rendus, cas_par_nom):
    """Chaque famille du checklist B.3 doit être NON VIDE et OBSERVABLE."""
    out = []

    def controle(nom, ok, detail):
        out.append((nom, ok, detail))

    # walking — basse marchante (canal 2), doits bouger : ≥ 4 hauteurs distinctes
    walk = a_notes(rendus, "jazz_ternaire_walking", CH_BASS)
    hauteurs = {x[2] for x in walk}
    controle("walking (canal 2, notes distinctes)",
             len(walk) > 0 and len(hauteurs) >= 4,
             f"{len(walk)} notes, {len(hauteurs)} hauteurs distinctes")

    # comping — canal 3 en PIANO GM : plaqués (≥ 3 notes simultanées)
    comp = a_notes(rendus, "jazz_ternaire_walking", CH_NAPPES)
    par_temps = {}
    for x in comp:
        par_temps.setdefault(x[1], []).append(x)
    plaques = [v for v in par_temps.values() if len(v) >= 3]
    controle("comping (canal 3 en piano GM, plaqués)",
             programme_de(cas_par_nom["jazz_ternaire_walking"], CH_NAPPES) == 0
             and len(plaques) > 0,
             f"{len(comp)} notes, {len(plaques)} plaqués (≥3 notes)")

    # nappes — canal 3 en CORDES
    nap = a_notes(rendus, "bossa_ternaire_nappes", CH_NAPPES)
    controle("nappes (canal 3 en cordes, program 48)",
             programme_de(cas_par_nom["bossa_ternaire_nappes"], CH_NAPPES) == 48
             and len(nap) > 0,
             f"{len(nap)} notes")

    # drums jazz / reggae — canal 9, contenus DISTINCTS
    dj = a_notes(rendus, "jazz_ternaire_walking", CH_DRUMS)
    dr = a_notes(rendus, "reggae_ternaire_walking", CH_DRUMS)
    controle("drums jazz (canal 9)", len(dj) > 0, f"{len(dj)} notes")
    controle("drums reggae (canal 9)", len(dr) > 0, f"{len(dr)} notes")
    controle("drums jazz ≠ reggae",
             {x[2] for x in dj} != {x[2] for x in dr} or len(dj) != len(dr),
             f"{len({x[2] for x in dj})} vs {len({x[2] for x in dr})} hauteurs")

    # percus — canal 1 (piste drums ≠ 9), générée en reggae
    pc = a_notes(rendus, "reggae_ternaire_walking", CH_PERCUS)
    controle("percus (canal 1)", len(pc) > 0, f"{len(pc)} notes")

    # riff — le lead (canal 0) sous annotation RIFF : human=0 ⇒ attaques PILE
    # sur la grille. Seule exception VOULUE : l'APPROCHE diatonique finale,
    # posée sur le demi-temps (v2.18.5).
    riff0 = a_notes(rendus, "reggae_riff_human_0", CH_LEAD)
    riff100 = a_notes(rendus, "reggae_riff_human_100", CH_LEAD)
    hors = [x for x in riff0 if not sur_la_grille(x[1], 1 / 3, 1e-6)]
    hors_approche = [x for x in hors if abs((x[1] % 1) - 0.5) < 1e-6]
    controle("riff human=0 ⇒ attaques pile sur la grille (hors approche finale)",
             len(riff0) > 0 and len(hors) == len(hors_approche) and len(hors_approche) <= 2,
             f"{len(riff0)} notes, {len(hors)} hors grille dont "
             f"{len(hors_approche)} approche(s) au demi-temps")
    controle("humanisation du riff ACTIVE (0 ≠ 100)",
             riff0 != riff100,
             f"{len(riff0)} vs {len(riff100)} notes sur le lead")

    # gimic — canal 5 (piano), uniquement sous annotation GIMIC
    gim = a_notes(rendus, "reggae_gimic", CH_PIANO)
    sans = a_notes(rendus, "reggae_ternaire_walking", CH_PIANO)
    controle("gimic (canal 5, seulement sous annotation)",
             len(gim) > 0 and len(sans) == 0,
             f"{len(gim)} notes sous GIMIC, {len(sans)} sans annotation")

    # riff — sous annotation RIFF, le motif REMPLACE la pompe sur sa plage
    # (riff_free saute la pompe) : le contenu du lead change, à seed égal.
    riff_sans = a_notes(rendus, "reggae_ternaire_walking", CH_LEAD)
    controle("riff (annotation RIFF ⇒ le motif remplace la pompe)",
             len(riff0) > 0 and riff0 != riff_sans,
             f"{len(riff0)} notes avec RIFF vs {len(riff_sans)} sans (contenu différent)")

    # lead/accent — canal 4 (Accent) non vide sur un style non-jazz
    acc = a_notes(rendus, "rock_ternaire_appuis", CH_ACCENT)
    controle("lead/accent (canal 4, appuis)", len(acc) > 0, f"{len(acc)} notes")

    # break/annotations — « DRUMS ONLY » (mesure [16,20[) : mélodie SILENCIEUSE
    mel = [x for x in rendus["reggae_annotations"]
           if x[0] in (CH_LEAD, CH_BASS, CH_NAPPES, CH_PIANO) and 16 <= x[1] < 20]
    controle("break/annotations (DRUMS ONLY ⇒ mélodie muette)",
             len(mel) == 0, f"{len(mel)} note(s) mélodique(s) dans [16,20[")

    return out


# ── Auto-test (« est-ce que la comparaison a des dents ? ») ──────────────────
def selftest():
    base = [[0, 0.0, 60, 1.0, 100], [0, 0.0, 64, 1.0, 100],
            [2, 1.5, 43, 0.5, 90], [9, 2.0, 36, 0.25, 110]]

    epreuves = [
        ("cas identique", base, base, True),
        ("hauteur changée", base, [[0, 0.0, 61, 1.0, 100]] + base[1:], False),
        ("note supprimée", base, base[:-1], False),
        ("note ajoutée", base, base + [[9, 3.0, 42, 0.25, 100]], False),
        ("vélocité changée", base, base[:3] + [[9, 2.0, 36, 0.25, 111]], False),
        ("début changé (1e-6)", base, [[0, 1e-6, 60, 1.0, 100]] + base[1:], False),
        ("liste vide vs pleine", [], base, False),
    ]
    ko = 0
    print("🧪 Auto-test de la comparaison — chaque dérive doit être vue\n")
    for nom, attendu, obtenu, identiques in epreuves:
        diff = premiere_difference(attendu, obtenu)
        vu_identique = diff is None
        verdict = "✅" if vu_identique == identiques else "❌"
        if vu_identique != identiques:
            ko += 1
        detail = "identique" if vu_identique else f"dérive@{diff[0]}"
        print(f"   {verdict} {nom} → {detail} "
              f"(attendu : {'identique' if identiques else 'dérive'})")
    print()
    if ko:
        print(f"❌ {ko} épreuve(s) ratée(s) : la comparaison est aveugle.")
        return 1
    print("✅ La comparaison détecte toute dérive, même d'un micro-ton.")
    return 0


# ── Programme ────────────────────────────────────────────────────────────────
def main():
    ap = argparse.ArgumentParser(description="Golden snapshots de /render-notes")
    ap.add_argument("--host", default=DEFAULT_HOST)
    ap.add_argument("--case", help="ne jouer qu'un cas")
    ap.add_argument("--update", action="store_true",
                    help="régénère les snapshots (APRÈS relecture du diff !)")
    ap.add_argument("-v", "--verbose", action="store_true")
    ap.add_argument("--selftest", action="store_true",
                    help="vérifie que la comparaison détecte toute dérive (aucun serveur)")
    args = ap.parse_args()

    if args.selftest:
        return selftest()

    cas = [c for c in CASES if not args.case or c["nom"] == args.case]
    if not cas:
        print(f"❌ Cas inconnu : {args.case}")
        print("   Cas disponibles : " + ", ".join(c["nom"] for c in CASES))
        return 2

    try:
        post_json(args.host, "/render-notes",
                  {"seq": [{"notes": ["C4"], "beats": 1}], "seed": SEED}, timeout=10)
    except Exception as e:  # noqa: BLE001
        print(f"❌ Serveur injoignable sur {args.host} ({e}). Lance `chordj`.")
        return 2

    rendus = {}
    echecs = []
    for c in cas:
        notes = normaliser(rendu(args.host, c))
        rendus[c["nom"]] = notes
        chemin = chemin_snap(c["nom"])
        if args.update:
            ancien = None
            if os.path.exists(chemin):
                ancien = lire_snap(c["nom"]).get("notes")
            ecrire_snap(c["nom"], notes, c)
            if ancien is None:
                etat = "créé"
            elif ancien == notes:
                etat = "inchangé"
            else:
                d = premiere_difference(ancien, notes)
                etat = f"MODIFIÉ (dérive@{d[0]} : {d[1]} → {d[2]})"
            print(f"   💾 {c['nom']:28s} {len(notes):4d} notes · {etat}")
        elif not os.path.exists(chemin):
            echecs.append(f"{c['nom']} — snapshot absent (lancer --update, puis RELIRE)")
        else:
            snap = lire_snap(c["nom"])
            d = premiere_difference(snap.get("notes"), notes)
            if d is None:
                print(f"   ✅ {c['nom']:28s} {len(notes):4d} notes · identique")
            else:
                print(f"   ❌ {c['nom']:28s} {len(notes):4d} notes · DÉRIVE")
                print(f"        index {d[0]} : snapshot {d[1]} ≠ rendu {d[2]}")
                if args.verbose and d[1] is not None and d[2] is not None:
                    print(f"        (canal {d[1][0]}, t={d[1][1]}, pitch {d[1][2]})")
                echecs.append(
                    f"{c['nom']} — dérive à l'index {d[0]} : {d[1]} ≠ {d[2]}")

    if args.update:
        print("\n⚠️  Snapshots régénérés : RELIRE le diff git avant de committer "
              "(un écart = un choix assumé, ou un bug).")
        return 0

    # Contrôles de couverture (seulement si tous les cas ont été joués)
    if not args.case and not echecs:
        print()
        cas_par_nom = {c["nom"]: c for c in CASES}
        controles = controles_couverture(rendus, cas_par_nom)
        for nom, ok, detail in controles:
            print(f"   {'✅' if ok else '❌'} {nom} : {detail}")
            if not ok:
                echecs.append(f"couverture — {nom} ({detail})")

    print()
    if echecs:
        print(f"❌ {len(echecs)} problème(s) — NE PAS LIVRER en l'état :")
        for e in echecs:
            print(f"  • {e}")
        return 1
    total = sum(len(v) for v in rendus.values())
    print(f"✅ {len(cas)} cas conformes à leurs snapshots ({total} notes figées).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
