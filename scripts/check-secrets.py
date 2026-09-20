#!/usr/bin/env python3
# ═══════════════════════════════════════════════════════════════════════════════
# check-secrets.py — GARDE-FOU SECRETS avant `git push`
# ═══════════════════════════════════════════════════════════════════════════════
# POURQUOI CE FICHIER EXISTE (leçon du 20/09/2026) : un audit « à l'œil » avait
# conclu « aucun identifiant, token, clé » — il était FAUX. Une clé d'API Alpha
# Vantage dormait en clair dans un script, présente dans 3 commits. Elle a été
# attrapée par relecture humaine avant le premier push, pas par un outil.
# Ce script remplace l'attention par du code déterministe.
#
# Il vérifie DEUX choses :
#   1. les FICHIERS SUIVIS (git ls-files) — ce qui partirait au prochain push ;
#   2. l'HISTORIQUE (lignes ajoutées par les commits) — un secret retiré du
#      fichier reste lisible dans git pour toujours.
#
# Usage :
#   python3 scripts/check-secrets.py                 # fichiers + historique
#   python3 scripts/check-secrets.py --no-history
#   python3 scripts/check-secrets.py --staged-only   # index seulement (hook)
#   python3 scripts/check-secrets.py --selftest      # aucun dépôt requis
#
# Le dépôt inspecté est celui du SCRIPT (son dossier parent), pas le dossier
# courant : le contrôle donne le même résultat d'où qu'on l'appelle.
#
# Faux positifs : `.secrets-allowlist` (une empreinte par ligne, avec un motif
# écrit à la main — jamais en masse) et `scripts/secrets-baseline.txt` pour ce
# qui préexiste à la mise en place du contrôle.
#
# Code de sortie : 0 = propre · 1 = secret détecté · 2 = mauvais usage
# ═══════════════════════════════════════════════════════════════════════════════

import argparse
import hashlib
import os
import re
import subprocess
import sys

# ── Motifs (nom, expression, ce que ça attrape) ───────────────────────────────
MOTIFS = [
    ("aws_access_key", r"AKIA[0-9A-Z]{16}", "clé d'accès AWS"),
    ("github_token", r"gh[pousr]_[A-Za-z0-9]{20,}", "token GitHub"),
    ("github_pat", r"github_pat_[A-Za-z0-9_]{20,}", "token GitHub fin-grained"),
    ("openai_key", r"sk-[A-Za-z0-9]{20,}", "clé OpenAI / compatible"),
    ("anthropic_key", r"sk-ant-[A-Za-z0-9_\-]{20,}", "clé Anthropic"),
    ("google_api_key", r"AIza[0-9A-Za-z_\-]{35}", "clé API Google"),
    ("slack_token", r"xox[baprs]-[0-9A-Za-z\-]{10,}", "token Slack"),
    ("private_key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----", "clé privée PEM"),
    ("jwt", r"eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
     "JWT (souvent une session/API token)"),
    # Affectation explicite d'un secret : le motif le plus bruyant, mais c'est
    # celui qui a attrapé la clé du 20/09 (APIKEY="…").
    # Heuristique assumée : valeur de 12 caractères minimum, sans espace, et pas
    # une chaîne de code (`<…>` / JSX) → un mot de passe court lui échappe.
    ("secret_assignment",
     r"(?i)\b(api[_-]?key|apikey|secret|token|passwd|password|mot[_-]?de[_-]?passe)\b"
     r"\s*[:=]\s*[\"'](?!<)[^\"'\s]{12,}[\"']",
     "affectation d'un secret en clair"),
]

# Fichiers jamais scannés : ce script (il contient les motifs lui-même),
# les listes d'exceptions, et les artefacts binaires/manifests de verrouillage.
IGNORES = {
    "scripts/check-secrets.py",
    "scripts/secrets-baseline.txt",
    ".secrets-allowlist",
}
IGNORES_SUFFIXES = (".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".pdf", ".zip",
                    ".gz", ".mp3", ".mp4", ".wav", ".woff", ".woff2", ".ttf")

ALLOWLIST = ".secrets-allowlist"
BASELINE = "scripts/secrets-baseline.txt"


def racine_depot():
    """Dépôt inspecté = parent du dossier `scripts/` de CE fichier.
    Indépendant du dossier courant (le hook peut être lancé de n'importe où)."""
    ici = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    r = subprocess.run(["git", "-C", ici, "rev-parse", "--git-dir"],
                       capture_output=True, check=False)
    return ici if r.returncode == 0 else os.getcwd()


def empreinte(chemin, ligne):
    """Fingerprint stable : fichier + ligne (normalisée), pas la position."""
    brut = f"{chemin}\0{ligne.strip()}".encode()
    return hashlib.sha256(brut).hexdigest()[:16]


def lire_liste(chemin):
    """Fichier de lignes : `<empreinte> | raison>` (les # sont des commentaires)."""
    out = {}
    if not os.path.exists(chemin):
        return out
    with open(chemin, encoding="utf-8", errors="replace") as f:
        for l in f:
            l = l.strip()
            if not l or l.startswith("#"):
                continue
            parts = l.split("|", 1)
            out[parts[0].strip()] = parts[1].strip() if len(parts) > 1 else ""
    return out


def motifs_compiles():
    return [(nom, re.compile(expr)) for nom, expr, _ in MOTIFS]


def scanner_ligne(ligne, compiles):
    """Renvoie la liste des (nom, extrait masqué) trouvés dans une ligne."""
    trouves = []
    for nom, rx in compiles:
        m = rx.search(ligne)
        if not m:
            continue
        secret = m.group(0)
        # On MASQUE le secret dans le rapport : il finit dans les logs/console.
        garde = 4 if len(secret) > 12 else 2
        masque = secret[:garde] + "…" + ("*" * min(8, max(0, len(secret) - garde)))
        trouves.append((nom, masque))
    return trouves


def fichiers_suivis():
    r = subprocess.run(["git", "ls-files", "-z"], capture_output=True, check=False)
    return [f for f in r.stdout.decode("utf-8", "replace").split("\0") if f]


def scan_fichiers(fichiers, compiles):
    """Scanne les fichiers du disque (ce qui partirait au prochain push)."""
    trouves = []
    for chemin in fichiers:
        if chemin in IGNORES or chemin.endswith(IGNORES_SUFFIXES):
            continue
        try:
            with open(chemin, encoding="utf-8", errors="replace") as f:
                for n, ligne in enumerate(f, 1):
                    for nom, masque in scanner_ligne(ligne, compiles):
                        trouves.append((chemin, n, nom, masque, ligne.strip()))
        except (OSError, UnicodeDecodeError):
            continue
    return trouves


def scan_historique(compiles):
    """Scanne les lignes AJOUTÉES par tous les commits (`git log -p`)."""
    trouves = []
    r = subprocess.run(["git", "log", "-p", "--all", "--no-color", "-U0"],
                       capture_output=True, check=False)
    if r.returncode != 0:
        return trouves
    texte = r.stdout.decode("utf-8", "replace")
    commit = "?"
    chemin = "?"
    n = 0
    for ligne in texte.splitlines():
        if ligne.startswith("commit "):
            commit = ligne.split()[1][:8]
        elif ligne.startswith("+++ b/"):
            chemin = ligne[6:]
        elif ligne.startswith("@@"):
            m = re.search(r"\+(\d+)", ligne)
            n = int(m.group(1)) if m else 0
        elif ligne.startswith("+") and not ligne.startswith("+++"):
            n += 1
            if chemin in IGNORES or chemin.endswith(IGNORES_SUFFIXES):
                continue
            for nom, masque in scanner_ligne(ligne[1:], compiles):
                trouves.append((f"{chemin}@{commit}", n, nom, masque, ligne[1:].strip()))
    return trouves


# ── Auto-test (« le contrôle a-t-il des dents ? ») ───────────────────────────
def selftest():
    compiles = motifs_compiles()
    epreuves = [
        ("clé AWS", 'aws = "AKIAIOSFODNN7EXAMPLE"', True),
        ("token GitHub", "token: ghp_1234567890abcdefghijklmnopqrstuv", True),
        ("assignation APIKEY (le cas du 20/09)",
         'APIKEY="Q2KB3NYJKLQ3NX3V"', True),
        ("propriété de code (faux positif du 21/09)",
         "toEqual({ start: 8, end: 17, token: '<Couplet' });", False),
        ("clé privée PEM", "-----BEGIN RSA PRIVATE KEY-----", True),
        ("JWT", "auth = eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abcdefghij", True),
        ("variable d'environnement (propre)",
         'APIKEY = os.environ.get("ALPHA_VANTAGE_API_KEY", "")', False),
        ("lecture depuis un fichier de config", "os.environ['DB_PASSWORD']", False),
        ("mot-clé sans valeur", "# la clé se lit dans l'environnement", False),
        ("ligne vide", "", False),
    ]
    ko = 0
    print("🧪 Auto-test du contrôle de secrets — chaque motif doit avoir des dents\n")
    for nom, ligne, attendu in epreuves:
        trouve = bool(scanner_ligne(ligne, compiles))
        verdict = "✅" if trouve == attendu else "❌"
        if trouve != attendu:
            ko += 1
        print(f"   {verdict} {nom} → {'détecté' if trouve else 'ignoré'} "
              f"(attendu : {'détecté' if attendu else 'ignoré'})")
    print()
    if ko:
        print(f"❌ {ko} épreuve(s) ratée(s) : le contrôle est aveugle.")
        return 1
    print(f"✅ Les {len(MOTIFS)} motifs détectent ce qu'ils doivent.")
    return 0


# ── Programme ────────────────────────────────────────────────────────────────
def main():
    ap = argparse.ArgumentParser(description="Garde-fou secrets avant push")
    ap.add_argument("--no-history", action="store_true",
                    help="ne pas scanner l'historique git")
    ap.add_argument("--staged-only", action="store_true",
                    help="scanner seulement l'index (ce qui est commité)")
    ap.add_argument("-v", "--verbose", action="store_true")
    ap.add_argument("--selftest", action="store_true",
                    help="vérifie que chaque motif détecte (aucun dépôt requis)")
    args = ap.parse_args()

    if args.selftest:
        return selftest()

    racine = racine_depot()
    os.chdir(racine)
    if subprocess.run(["git", "rev-parse", "--git-dir"],
                      capture_output=True).returncode != 0:
        print(f"❌ {racine} n'est pas dans un dépôt git")
        return 2

    compiles = motifs_compiles()
    allow = lire_liste(ALLOWLIST)
    baseline = lire_liste(BASELINE)

    fichiers = fichiers_suivis()
    trouves = scan_fichiers(fichiers, compiles)
    portee = f"{len(fichiers)} fichiers suivis"
    if not args.no_history:
        trouves += scan_historique(compiles)
        portee += " + historique"

    # Déduplication par EMPREINTE : une même ligne trouvée dans le fichier ET
    # dans l'historique ne s'affiche qu'une fois (on liste ses emplacements).
    emplacements = {}
    for chemin, n, nom, masque, ligne in trouves:
        e = empreinte(chemin.split("@")[0], ligne)
        if e in allow or e in baseline:
            continue
        emplacements.setdefault(e, []).append((chemin, n, nom, masque, ligne))

    excuses = sum(1 for chemin, n, nom, masque, ligne in trouves
                  if empreinte(chemin.split("@")[0], ligne) in allow
                  or empreinte(chemin.split("@")[0], ligne) in baseline)

    print(f"🔍 Contrôle de secrets — {portee}, {len(MOTIFS)} motifs")
    if excuses:
        print(f"   ℹ️  {excuses} occurrence(s) couverte(s) par une exception")
    if not emplacements:
        print("✅ aucun secret détecté.")
        return 0

    print(f"\n❌ {len(emplacements)} secret(s) suspecté(s) :\n")
    for e, lieux in list(emplacements.items())[:20]:
        _, _, nom, masque, ligne = lieux[0]
        autres = ", ".join(f"{c}:{n}" for c, n, *_ in lieux)
        print(f"   • [{nom}] {autres}")
        print(f"     {ligne[:100]}")
        print(f"     empreinte {e} — si c'est un faux positif, ajoute-la à "
              f"{ALLOWLIST} avec un motif : « {e} | raison »")
    if len(emplacements) > 20:
        print(f"\n   … et {len(emplacements) - 20} autre(s).")
    print("\n⚠️  Un secret poussé est un secret PUBLIÉ (même dans un dépôt privé : "
          "il survit aux changements de visibilité).\n"
          "    À faire : révoquer/régénérer la clé, la retirer du fichier ET de "
          "l'historique, puis relancer le push.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
