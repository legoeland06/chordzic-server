#!/usr/bin/env python3
# ═══════════════════════════════════════════════════════════════════════════════
# eval_musical.py — EVAL (rubrique) de la génération chordZIC
# ═══════════════════════════════════════════════════════════════════════════════
# Différence avec `cargo test` : les tests vérifient des assertions déterministes
# (« cette fonction donne ce résultat »). Cette eval NOTE la qualité musicale
# produite sur des grilles de référence, selon une RUBRIQUE de règles d'Eric, et
# rend un SCORE. Elle attrape ce que les tests ne couvrent pas : un rendu qui
# « a l'air juste » mais qui viole une règle d'arrangement.
#
# Usage :
#   python3 scripts/eval_musical.py                # serveur sur :4000
#   python3 scripts/eval_musical.py --host http://127.0.0.1:4000 -v
#   python3 scripts/eval_musical.py --case reggae_ternaire
#
# Code de sortie : 0 = rubrique respectée (score 100 %), 1 = violation(s).
#
# ⚠️ Le serveur doit tourner (`chordj`). Aucun effet de bord : uniquement des
#    POST /render-notes avec un SEED FIXE (rendu déterministe).
# ═══════════════════════════════════════════════════════════════════════════════

import argparse
import json
import sys
import urllib.request

DEFAULT_HOST = "http://127.0.0.1:4000"

# ── Rubrique (règles à respecter) ─────────────────────────────────────────────
# Tolérance de grille : absorbe l'HUMANISATION volontaire (drums ±1/48 de temps,
# riff ±0.05 temps à human=70). 1/24 ≈ 0.0417 temps.
TOL_GRILLE = 1 / 24
# Grille de référence par groove. EN BINAIRE LA GRILLE EST LA DOUBLE-CROCHE (1/4),
# pas la croche : le reggae binaire ajoute des ORNEMENTS DE CHARLEY EN 16es
# (v2.13.0). Mesuré le 19/09/2026 : toutes les attaques tombent sur la grille 1/4
# (déviation max 0.0208 = l'humanisation) et AUCUNE position ternaire pure.
DIVISION = {"ternaire": 1 / 3, "binaire": 1 / 4}
# Une position « ternaire pure » (x+1/3 ou x+2/3) n'a rien à faire dans un
# morceau binaire — c'est le contrôle qui distingue vraiment les deux grooves.
TOL_POSITION_TERNAIRE = 0.02
# Ambitus maximal d'un accord plaqué (render::VOICING_AMBITUS_MAX)
AMBITUS_MAX = 14          # demi-tons (9e majeure)
# Fenêtre de la fondamentale des voicings (render::VOICING_ROOT_LOW .. +11)
FONDAMENTALE_MIN = 55     # G3
FONDAMENTALE_MAX = 66     # F#4
# Canaux « instruments d'accord » (voicings) + canal lead
CH_LEAD, CH_PERCUS, CH_BASS, CH_NAPPES, CH_ACCENT, CH_DRUMS = 0, 1, 2, 3, 4, 9

# ── Grilles de référence ──────────────────────────────────────────────────────
# Chaque accord : ([notes MIDI textuelles], durée en temps). La PREMIÈRE note est
# la fondamentale (sert au contrôle « fondamentale exclue de la pompe »).
# Grille de référence 8 mesures : Cm | F | G7 | Cm (×2)
MINEURE_8M = [
    (["C4", "Eb4", "G4"], 4), (["F4", "A4", "C5"], 4),
    (["G4", "B4", "D5", "F5"], 4), (["C4", "Eb4", "G4"], 4),
    (["C4", "Eb4", "G4"], 4), (["F4", "A4", "C5"], 4),
    (["G4", "B4", "D5", "F5"], 4), (["C4", "Eb4", "G4"], 4),
]
# Grille jazz : Dm7 | G7 | CM7 | CM7 (×2)
JAZZ_8M = [
    (["D4", "F4", "A4", "C5"], 4), (["G3", "B3", "D4", "F4"], 4),
    (["C4", "E4", "G4", "B4"], 4), (["C4", "E4", "G4", "B4"], 4),
    (["D4", "F4", "A4", "C5"], 4), (["G3", "B3", "D4", "F4"], 4),
    (["C4", "E4", "G4", "B4"], 4), (["C4", "E4", "G4", "B4"], 4),
]
# Grille pop : C | Am | F | G (×2)
POP_8M = [
    (["C4", "E4", "G4"], 4), (["A3", "C4", "E4"], 4),
    (["F3", "A3", "C4"], 4), (["G3", "B3", "D4"], 4),
    (["C4", "E4", "G4"], 4), (["A3", "C4", "E4"], 4),
    (["F3", "A3", "C4"], 4), (["G3", "B3", "D4"], 4),
]

CASES = [
    {
        "nom": "reggae_ternaire",
        "pattern": "reggae", "groove": "ternaire", "walking": True,
        "seq": MINEURE_8M,
        # règles vérifiées :
        "regles": ["grille", "ambitus", "pompe_sans_fondamentale"],
    },
    {
        "nom": "reggae_binaire",
        "pattern": "reggae", "groove": "binaire", "walking": True,
        "seq": MINEURE_8M,
        "regles": ["grille", "pas_de_ternaire", "ambitus", "pompe_sans_fondamentale"],
    },
    {
        "nom": "jazz_ternaire",
        "pattern": "jazz", "groove": "ternaire", "walking": True, "nappes": True,
        "seq": JAZZ_8M,
        "regles": ["grille", "ambitus", "fenetre_fondamentale", "jazz_lead_accent_vierges"],
    },
    {
        "nom": "pop_ternaire",
        "pattern": "pop", "groove": "ternaire", "nappes": True,
        "seq": POP_8M,
        "regles": ["grille", "ambitus", "fenetre_fondamentale"],
    },
    {
        "nom": "bossa_binaire",
        "pattern": "bossa", "groove": "binaire", "walking": True, "nappes": True,
        "seq": JAZZ_8M,
        "regles": ["grille", "pas_de_ternaire", "ambitus"],
    },
]


# ── Utilitaires ───────────────────────────────────────────────────────────────
NOTES = {"C": 0, "D": 2, "E": 4, "F": 5, "G": 7, "A": 9, "B": 11}


def midi_of(name: str) -> int:
    """« Eb4 » / « F#3 » / « G3 » → numéro MIDI."""
    i = 1
    semi = NOTES[name[0].upper()]
    while i < len(name) and name[i] in "#b":
        semi += 1 if name[i] == "#" else -1
        i += 1
    return semi + 12 * (int(name[i:]) + 1)


def post_json(host: str, chemin: str, body: dict, timeout: int = 30) -> dict:
    req = urllib.request.Request(
        host + chemin, data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"}, method="POST")
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode())


def rendu(host: str, case: dict, seed: int) -> dict:
    body = {
        "seq": [{"notes": n, "beats": b} for n, b in case["seq"]],
        "tempo": case.get("tempo", 120),
        "sig": case.get("sig", "4/4"),
        "pattern": case["pattern"],
        "groove": case["groove"],
        "walking": case.get("walking", False),
        "nappes": case.get("nappes", False),
        "seed": seed,
    }
    return post_json(host, "/render-notes", body)


def clusters(notes: list) -> dict:
    """(canal, position arrondie) → liste de notes simultanées."""
    out = {}
    for n in notes:
        out.setdefault((n["channel"], round(n["start_time"] * 96)), []).append(n)
    return out


def subdivision(groove: str) -> float:
    """Pas de la grille de référence : 1/3 de temps (triolet de croches) en
    ternaire, 1/4 (double-croche) en binaire — voir DIVISION."""
    return DIVISION[groove]


def fondamentale_par_temps(case: dict) -> list:
    """Pour chaque temps de la grille : classe de hauteur de la fondamentale."""
    out = []
    for notes, beats in case["seq"]:
        racine = midi_of(notes[0]) % 12
        out.extend([racine] * int(beats))
    return out


# ── Contrôles de la rubrique ──────────────────────────────────────────────────
def c_grille(notes, case) -> tuple:
    div = subdivision(case["groove"])
    pires = []
    for n in notes:
        d = abs(n["start_time"] / div - round(n["start_time"] / div)) * div
        if d > TOL_GRILLE:
            pires.append((round(d, 4), n["channel"], round(n["start_time"], 3), n["pitch"]))
    pires.sort(reverse=True)
    detail = ("attaque hors grille : " + ", ".join(
        f"d={d} (canal {ch}, t={t}, pitch {p})" for d, ch, t, p in pires[:5])) if pires else \
        f"toutes les attaques sur la grille 1/{round(1/div)} (tol {TOL_GRILLE:.4f})"
    return (not pires), detail


def c_ambitus(notes, case) -> tuple:
    fautes = []
    for (ch, _), grp in clusters(notes).items():
        if len(grp) < 3:
            continue
        p = [x["pitch"] for x in grp]
        if max(p) - min(p) > AMBITUS_MAX:
            fautes.append((ch, round(grp[0]["start_time"], 2), max(p) - min(p)))
    fautes.sort(key=lambda x: -x[2])
    detail = ("accord trop étalé : " + ", ".join(
        f"canal {ch} t={t} ambitus {a}" for ch, t, a in fautes[:5])) if fautes else \
        f"tous les accords plaqués tiennent dans {AMBITUS_MAX} demi-tons"
    return (not fautes), detail


def c_fenetre(notes, case) -> tuple:
    fautes = []
    for (ch, _), grp in clusters(notes).items():
        if len(grp) < 3 or ch == CH_DRUMS:
            continue
        basse = min(x["pitch"] for x in grp)
        if not (FONDAMENTALE_MIN <= basse <= FONDAMENTALE_MAX):
            fautes.append((ch, round(grp[0]["start_time"], 2), basse))
    detail = ("fondamentale hors fenêtre " + ", ".join(
        f"{FONDAMENTALE_MIN}..{FONDAMENTALE_MAX} : canal {ch} t={t} → {b}"
        for ch, t, b in fautes[:5])) if fautes else \
        f"fondamentale de chaque plaqué dans {FONDAMENTALE_MIN}..{FONDAMENTALE_MAX}"
    return (not fautes), detail


def c_pas_de_ternaire(notes, case) -> tuple:
    """Binaire : aucune attaque sur une position TERNaire (x+1/3, x+2/3).
    C'est le contrôle qui prouve que le groove demandé est réellement appliqué
    (en ternaire, 38 attaques sur 251 tombent sur ces positions — cf. mesure)."""
    fautes = []
    for n in notes:
        frac = n["start_time"] % 1
        if min(abs(frac - 1 / 3), abs(frac - 2 / 3)) < TOL_POSITION_TERNAIRE:
            fautes.append((n["channel"], round(n["start_time"], 3), n["pitch"]))
    detail = ("positions TERNaires dans un morceau binaire : " + ", ".join(
        f"canal {ch} t={t}" for ch, t, _ in fautes[:5])) if fautes else \
        "aucune position ternaire (x+1/3, x+2/3) dans le morceau binaire"
    return (not fautes), detail


def c_jazz_vierges(notes, case) -> tuple:
    liens = [n for n in notes if n["channel"] in (CH_LEAD, CH_ACCENT)]
    detail = (f"pistes Lead/Accent NON vierges : {len(liens)} note(s)") if liens else \
        "pistes Lead (0) et Accent (4) vierges en jazz"
    return (not liens), detail


def c_pompe(notes, case) -> tuple:
    """Reggae : la pompe (canal lead, note courte) EXCLUT la fondamentale."""
    racines = fondamentale_par_temps(case)
    pompe = [n for n in notes
             if n["channel"] == CH_LEAD and n["duration"] <= 0.2]
    if not pompe:
        return False, "aucune pompe détectée sur le canal lead (durée ≤ 0.2 temps)"
    fautes = []
    for n in pompe:
        t = int(n["start_time"])
        if t < len(racines) and n["pitch"] % 12 == racines[t]:
            fautes.append((round(n["start_time"], 2), n["pitch"]))
    detail = (f"fondamentale jouée dans la pompe : {len(fautes)} fois (ex. t={fautes[0][0]}, "
              f"pitch {fautes[0][1]})") if fautes else \
        f"pompe sans la fondamentale ({len(pompe)} notes vérifiées)"
    return (not fautes), detail


CONTROLES = {
    "grille": c_grille,
    "pas_de_ternaire": c_pas_de_ternaire,
    "ambitus": c_ambitus,
    "fenetre_fondamentale": c_fenetre,
    "jazz_lead_accent_vierges": c_jazz_vierges,
    "pompe_sans_fondamentale": c_pompe,
}


# ── Auto-test de l'eval (« est-ce que l'eval a des dents ? ») ────────────────
def selftest() -> int:
    """Une eval qui passe toujours ne vaut rien. On lui donne des notes
    VOLONTAIREMENT fautives et on exige que chaque contrôle les attrape."""
    def note(ch, t, p, d=0.25, v=80):
        return {"channel": ch, "start_time": t, "pitch": p,
                "duration": d, "velocity": v}

    cas_ternaire = {"groove": "ternaire", "seq": MINEURE_8M}
    cas_binaire = {"groove": "binaire", "seq": MINEURE_8M}
    cas_jazz = {"groove": "ternaire", "seq": JAZZ_8M, "pattern": "jazz"}
    propre = [note(CH_DRUMS, 1.0, 36), note(CH_DRUMS, 2.0, 38),
              note(CH_LEAD, 0.0, 60), note(CH_LEAD, 0.0, 64), note(CH_LEAD, 0.0, 67)]

    epreuves = [
        ("grille (attaque hors grille 1/3)", c_grille,
         [note(CH_DRUMS, 1.5, 36)], cas_ternaire, False),
        ("grille (cas propre)", c_grille, propre, cas_ternaire, True),
        ("pas_de_ternaire (position 1/3 en binaire)", c_pas_de_ternaire,
         [note(CH_DRUMS, 1.0 + 1 / 3, 36)], cas_binaire, False),
        ("pas_de_ternaire (cas propre)", c_pas_de_ternaire,
         [note(CH_DRUMS, 1.25, 36)], cas_binaire, True),
        ("ambitus (accord de 20 demi-tons)", c_ambitus,
         [note(CH_NAPPES, 0.0, 40), note(CH_NAPPES, 0.0, 50), note(CH_NAPPES, 0.0, 60)],
         cas_ternaire, False),
        ("fenetre_fondamentale (basse à 40)", c_fenetre,
         [note(CH_NAPPES, 0.0, 40), note(CH_NAPPES, 0.0, 47), note(CH_NAPPES, 0.0, 52)],
         cas_ternaire, False),
        ("jazz_lead_accent_vierges (note sur le lead)", c_jazz_vierges,
         [note(CH_LEAD, 1.0, 60)], cas_jazz, False),
        ("pompe (fondamentale do dans la pompe)", c_pompe,
         [note(CH_LEAD, 1.0, 60, d=0.0833), note(CH_LEAD, 1.0, 63, d=0.0833)],
         cas_ternaire, False),
        ("pompe (cas propre : tierce + quinte)", c_pompe,
         [note(CH_LEAD, 1.0, 63, d=0.0833), note(CH_LEAD, 1.0, 67, d=0.0833)],
         cas_ternaire, True),
    ]

    ko = 0
    print("🧪 Auto-test de l'eval — chaque contrôle doit attraper sa faute\n")
    for nom, controle, notes, cas, attendu in epreuves:
        ok, _ = controle(notes, cas)
        verdict = "✅" if ok == attendu else "❌"
        if ok != attendu:
            ko += 1
        print(f"   {verdict} {nom} → {'passe' if ok else 'refuse'} "
              f"(attendu : {'passe' if attendu else 'refuse'})")
    print()
    if ko:
        print(f"❌ {ko} contrôle(s) ne détectent pas ce qu'ils devraient.")
        return 1
    print("✅ Les 6 contrôles de la rubrique ont des dents.")
    return 0


# ── Programme ─────────────────────────────────────────────────────────────────
def main() -> int:
    ap = argparse.ArgumentParser(description="Eval musicale chordZIC")
    ap.add_argument("--host", default=DEFAULT_HOST)
    ap.add_argument("--seed", type=int, default=12345, help="seed fixe (défaut 12345)")
    ap.add_argument("--case", help="ne jouer qu'un cas")
    ap.add_argument("-v", "--verbose", action="store_true")
    ap.add_argument("--selftest", action="store_true",
                    help="vérifie que chaque contrôle attrape bien sa faute (aucun serveur requis)")
    args = ap.parse_args()

    if args.selftest:
        return selftest()

    try:
        post_json(args.host, "/render-notes",
                  {"seq": [{"notes": ["C4"], "beats": 1}], "seed": 1}, timeout=10)
    except Exception as e:  # noqa: BLE001
        print(f"❌ Serveur injoignable sur {args.host} ({e}). Lance `chordj`.")
        return 2

    cas = [c for c in CASES if not args.case or c["nom"] == args.case]
    if not cas:
        print(f"❌ Cas inconnu : {args.case}")
        return 2

    total = reussis = 0
    echecs = []
    print(f"🎼 Eval musicale chordZIC — {len(cas)} cas, seed {args.seed}\n")

    for c in cas:
        notes = rendu(args.host, c, args.seed)["notes"]
        print(f"── {c['nom']}  ({c['pattern']}/{c['groove']}, {len(notes)} notes)")
        for nom_regle in c["regles"]:
            ok, detail = CONTROLES[nom_regle](notes, c)
            total += 1
            reussis += ok
            print(f"   {'✅' if ok else '❌'} {nom_regle} : {detail}")
            if not ok:
                echecs.append(f"{c['nom']}/{nom_regle} — {detail}")

        # Déterminisme (même seed ⇒ mêmes notes) — seule règle transversale.
        notes2 = rendu(args.host, c, args.seed)["notes"]
        ok = sorted((n["channel"], round(n["start_time"], 6), n["pitch"],
                     round(n["duration"], 6), n["velocity"]) for n in notes) == \
             sorted((n["channel"], round(n["start_time"], 6), n["pitch"],
                     round(n["duration"], 6), n["velocity"]) for n in notes2)
        total += 1
        reussis += ok
        print(f"   {'✅' if ok else '❌'} determinisme : "
              f"{'même seed ⇒ même rendu' if ok else 'DEUX rendus DIFFÉRENTS avec le même seed'}")
        if not ok:
            echecs.append(f"{c['nom']}/determinisme")
        print()

    score = 100 * reussis / total
    print(f"═══ SCORE : {reussis}/{total} contrôles ({score:.0f} %) ═══")
    if echecs:
        print("\nViolations :")
        for e in echecs:
            print(f"  • {e}")
        return 1
    print("Règle d'acceptation respectée (100 %).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
