#!/usr/bin/env bash
# ═══════════════════════════════════════════════════════════════════════════════
# sync_frontend_dist.sh — copie le build du frontend dans frontend_dist/ et
# synchronise son SUIVI GIT (l'installeur Windows compte sur frontend_dist du
# dépôt : il n'installe pas Node).
# ═══════════════════════════════════════════════════════════════════════════════
# Pourquoi un script : `.gitignore` ignore /frontend_dist/ (les assets sont des
# artefacts), donc git refuse de les suivre sans `-f`. Et comme chaque build
# produit de NOUVEAUX noms (index-<hash>.js), il faut aussi RETIRER du suivi les
# assets de l'ancien build — sinon le dépôt grossit à chaque déploiement.
#
# Ce script :
#   1. remplace frontend_dist/ par le build courant ;
#   2. réinitialise le suivi git de frontend_dist puis force l'ajout de tout son
#      contenu (anciens assets retirés, nouveaux ajoutés) ;
#   3. affiche le nombre de fichiers suivis et la taille.
#
# ⚠️ Il ne COMMITE pas et ne POUSSE pas : la livraison reste explicite.
#
# Usage : scripts/sync_frontend_dist.sh [chemin-du-build]   (défaut : ~/Dev/chord-frontend/dist)
# ═══════════════════════════════════════════════════════════════════════════════
set -euo pipefail
cd "$(dirname "$0")/.."

SRC="${1:-$HOME/Dev/chord-frontend/dist}"

[ -d "$SRC" ] || { echo "❌ Build introuvable : $SRC (lancer d'abord npm run build)"; exit 2; }
[ -f "$SRC/index.html" ] || { echo "❌ $SRC/index.html manquant — build incomplet"; exit 2; }

echo "📦 frontend_dist ← $SRC"
rm -rf frontend_dist && cp -r "$SRC" frontend_dist

# Suivi git : on repart de zéro pour ce dossier (retire les assets de l'ancien
# build) puis on force l'ajout de tout le contenu présent.
git rm -r --cached -q --ignore-unmatch frontend_dist >/dev/null 2>&1 || true
git add -A -f frontend_dist

echo "✅ frontend_dist synchronisé"
echo "   fichiers suivis : $(git ls-files frontend_dist | wc -l)"
echo "   taille          : $(du -sh frontend_dist | cut -f1)"
echo "   build embarqué  : $(grep -oE 'assets/index-[A-Za-z0-9_-]+\.js' frontend_dist/index.html | head -1)"
echo
echo "Changements en attente (à commiter) :"
git status --short frontend_dist | head -20
