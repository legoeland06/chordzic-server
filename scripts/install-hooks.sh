#!/usr/bin/env bash
# ═══════════════════════════════════════════════════════════════════════════════
# install-hooks.sh — installe le HOOK git `pre-push` de chordZIC
# ═══════════════════════════════════════════════════════════════════════════════
# Le hook appelle `scripts/verify.sh` : un push dont les contrôles de livraison
# échouent est REFUSÉ. C'est le garde-fou « on ne peut pas oublier ».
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

if [ -e "$HOOK" ] && ! grep -q "$MARQUEUR" "$HOOK" 2>/dev/null; then
  echo "⚠️  $HOOK existe déjà et n'est PAS celui de chordZIC — rien n'a été modifié."
  echo "    Sauvegarde-le (ou fusionne-le à la main) puis relance ce script."
  exit 1
fi

cat > "$HOOK" <<'EOF'
#!/usr/bin/env bash
# chordZIC — hook pre-push (installé par scripts/install-hooks.sh)
# Refuse le push si les contrôles de livraison échouent. Voir AGENTS.md.
set -uo pipefail
racine="$(git rev-parse --show-toplevel)"
echo "🪝 pre-push : contrôle de livraison (scripts/verify.sh)…"
if ! bash "$racine/scripts/verify.sh"; then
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
