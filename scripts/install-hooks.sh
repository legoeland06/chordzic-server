#!/usr/bin/env bash
# ═══════════════════════════════════════════════════════════════════════════════
# install-hooks.sh — installe le HOOK git `pre-push` de chordZIC
# ═══════════════════════════════════════════════════════════════════════════════
# Le hook (1) REFUSE un push qui contient un SECRET (fichiers suivis + historique)
# et (2) appelle `scripts/verify.sh` — renforcé des evals (`--eval --snapshots`)
# automatiquement quand le serveur répond sur :4000. C'est le garde-fou
# « on ne peut pas oublier ».
#
# Usage :  bash scripts/install-hooks.sh
# Retrait : rm .git/hooks/pre-push
# Contournement exceptionnel (assumé) : git push --no-verify
#
# Le script ne touche à RIEN d'autre : si un pre-push existe déjà et n'est pas
# celui de chordZIC, il s'arrête sans rien modifier.
# ═══════════════════════════════════════════════════════════════════════════════
set -euo pipefail
cd "$(dirname "$0")/.."

HOOK=".git/hooks/pre-push"
MARQUEUR="chordZIC — hook pre-push"

[ -d .git ] || { echo "❌ $(pwd) n'est pas un dépôt git"; exit 2; }
[ -f scripts/verify.sh ] || { echo "❌ scripts/verify.sh introuvable"; exit 2; }
[ -f scripts/check-secrets.py ] || { echo "❌ scripts/check-secrets.py introuvable"; exit 2; }

if [ -e "$HOOK" ] && ! grep -q "$MARQUEUR" "$HOOK" 2>/dev/null; then
  echo "⚠️  $HOOK existe déjà et n'est PAS celui de chordZIC — rien n'a été modifié."
  echo "    Sauvegarde-le (ou fusionne-le à la main) puis relance ce script."
  exit 1
fi

cat > "$HOOK" <<'EOF'
#!/usr/bin/env bash
# chordZIC — hook pre-push (installé par scripts/install-hooks.sh)
# 1) contrôle de SECRETS (fichiers suivis + historique)  2) contrôles de livraison.
# Voir AGENTS.md.
set -uo pipefail
# Racine du dépôt calculée depuis l'emplacement du hook (indépendant du cwd :
# permet aussi l'exécution à blanc `bash <repo>/.git/hooks/pre-push`).
racine="$(cd "$(dirname "$0")/../.." && pwd)"

echo "🪝 pre-push : contrôle de secrets (fichiers suivis + historique)…"
if ! python3 "$racine/scripts/check-secrets.py"; then
  echo
  echo "❌ push bloqué : secret détecté (voir ci-dessus)."
  echo "   Révoque la clé, retire-la du fichier ET de l'historique, puis réessaie."
  echo "   Contournement volontaire : git push --no-verify"
  exit 1
fi

# Opportuniste : si le serveur répond sur :4000, on ajoute les evals (plus lentes).
ARGS=""
if curl -sf --max-time 2 localhost:4000/ >/dev/null 2>&1; then
  ARGS="--eval --snapshots"
  echo "ℹ️  :4000 répond → contrôle renforcé (verify.sh $ARGS)"
else
  echo "ℹ️  :4000 injoignable → contrôles locaux seulement"
fi

# Apprentissage (27/09/2026) : un profil appris ACTIF change le rendu → les
# golden snapshots seraient vus à tort comme une « dérive ». On le met en PAUSE
# le temps des contrôles, puis on le RÉACTIVE en sortant (trap EXIT, même en
# cas d'échec). Sans profil actif (cas courant), rien ne change.
PROFIL_ACTIF=0
reactiver_profil() {
  [ "$PROFIL_ACTIF" -eq 1 ] || return 0
  curl -sf --max-time 3 -X POST localhost:4000/rules-enabled \
    -H 'Content-Type: application/json' -d '{"enabled":true}' >/dev/null 2>&1 || true
  echo "▶️  profil d'apprentissage réactivé"
}
if curl -sf --max-time 2 localhost:4000/rules 2>/dev/null | grep -q '"enabled":true'; then
  PROFIL_ACTIF=1
  curl -sf --max-time 3 -X POST localhost:4000/rules-enabled \
    -H 'Content-Type: application/json' -d '{"enabled":false}' >/dev/null 2>&1 || true
  echo "⏸️  profil d'apprentissage ACTIF → mis en pause le temps des contrôles"
  trap reactiver_profil EXIT
fi

echo "🪝 pre-push : contrôle de livraison (scripts/verify.sh)…"
if ! bash "$racine/scripts/verify.sh" $ARGS; then
  echo
  echo "❌ push bloqué : un contrôle de livraison a échoué."
  echo "   Corrige, ou contourne volontairement : git push --no-verify"
  exit 1
fi
echo "✅ contrôles verts — push autorisé."
EOF
chmod +x "$HOOK"

echo "✅ hook installé : $(pwd)/$HOOK"
echo "   retrait : rm .git/hooks/pre-push   ·   contournement : git push --no-verify"
