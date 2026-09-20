#!/usr/bin/env bash
# ═══════════════════════════════════════════════════════════════════════════════
# sync_frontend_dist.sh — copie le build du frontend dans frontend_dist/
# ═══════════════════════════════════════════════════════════════════════════════
# `frontend_dist/` est un ARTEFACT de build : il est **ignoré par git** (décision
# d'Eric du 19/09/2026) et se reconstruit. Il n'y a donc PLUS de suivi git à
# synchroniser : ce script copie, un point c'est tout.
# (Historique : il faisait aussi un force-add des assets pour l'installeur
#  Windows ; depuis le 19/09 l'installeur construit le frontend lui-même avec
#  Node.js, donc plus aucune raison de versionner un build.)
#
# Usage : scripts/sync_frontend_dist.sh [chemin-du-build]   (défaut : ~/Dev/chord-frontend/dist)
# ═══════════════════════════════════════════════════════════════════════════════
set -euo pipefail
cd "$(dirname "$0")/.."

SRC="${1:-$HOME/Dev/chord-frontend/dist}"

[ -d "$SRC" ] || { echo "❌ Build introuvable : $SRC (lancer d'abord npm run build)"; exit 2; }
[ -f "$SRC/index.html" ] || { echo "❌ $SRC/index.html manquant — build incomplet"; exit 2; }

echo "📦 frontend_dist ← $SRC"
# Remplacement EN BLOC : jamais fichier par fichier (un hash CSS identique entre
# deux builds rend la suppression sélective destructrice : 404 CSS, page sans style).
rm -rf frontend_dist && cp -r "$SRC" frontend_dist

echo "✅ frontend_dist synchronisé (artefact — non versionné)"
echo "   fichiers : $(find frontend_dist -type f | wc -l)"
echo "   taille   : $(du -sh frontend_dist | cut -f1)"
echo "   build embarqué : $(grep -oE 'assets/index-[A-Za-z0-9_-]+\.js' frontend_dist/index.html | head -1)"
echo
echo "👉 Étape suivante : recompiler le binaire standalone (rust-embed embarque ce dossier)."
