#!/usr/bin/env bash
# ═══════════════════════════════════════════════════════════════════════════════
# verify.sh — HOOK DE LIVRAISON du backend chords-server-rs
# ═══════════════════════════════════════════════════════════════════════════════
# Rôle : rendre IMPOSSIBLE « j'ai oublié de vérifier ». Contrôles déterministes
# du AGENTS.md, dans l'ordre, avec blocage si l'un échoue.
# Ne modifie RIEN : aucun arrêt/démarrage de service, aucun commit, aucun push.
#
# Usage :
#   scripts/verify.sh                  # tests + 0 warning + auto-tests des evals
#   scripts/verify.sh --eval           # + eval musicale (serveur :4000 requis)
#   scripts/verify.sh --snapshots      # + golden snapshots render-notes (:4000 requis)
#   scripts/verify.sh --standalone     # + build release --features standalone
#   scripts/verify.sh --all            # tout ci-dessus
#
# Codes de sortie : 0 = vert · 1 = un contrôle a échoué · 2 = mauvais usage
# ═══════════════════════════════════════════════════════════════════════════════
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2

ROUGE=$'\033[0;31m'; VERT=$'\033[0;32m'; JAUNE=$'\033[1;33m'; CYAN=$'\033[0;36m'; RAZ=$'\033[0m'
ECHECS=0
FAIRE_EVAL=0
FAIRE_SNAP=0
FAIRE_STANDALONE=0

for arg in "$@"; do
  case "$arg" in
    --eval)       FAIRE_EVAL=1 ;;
    --snapshots)  FAIRE_SNAP=1 ;;
    --standalone) FAIRE_STANDALONE=1 ;;
    --all)        FAIRE_EVAL=1; FAIRE_SNAP=1; FAIRE_STANDALONE=1 ;;
    -h|--help)    sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "argument inconnu : $arg (voir --help)"; exit 2 ;;
  esac
done

etape() { echo -e "\n${CYAN}━━━ $1 ━━━${RAZ}"; }
ok()    { echo -e "  ${VERT}✅${RAZ} $1"; }
ko()    { echo -e "  ${ROUGE}❌${RAZ} $1"; ECHECS=$((ECHECS + 1)); }
info()  { echo -e "  ${JAUNE}ℹ️${RAZ}  $1"; }

# ⚠️ Sans ce préfixe, cargo = /usr/bin (1.75) et la compilation casse.
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "❌ cargo introuvable"; exit 2; }

# ── Journal d'efficacité : une ligne JSONL par exécution ──────────────────────
# Sert au cockpit (`~/.openclaw/workspace/chordzic/cockpit.py`). Best-effort :
# ne doit JAMAIS faire échouer la vérification.
DEBUT=$(date +%s)
TESTS_LOG=""
EVAL_LOG=""
ARGS="$*"
journaliser() { # $1 = ok|ko
  local dir="${XDG_STATE_HOME:-$HOME/.local/state}/chordzic"
  mkdir -p "$dir" 2>/dev/null || return 0
  # « eval » est une CHAÎNE : la quoter, ou écrire null (JSON valide exigé).
  local ev=null
  [ -n "${EVAL_LOG:-}" ] && ev="\"$EVAL_LOG\""
  printf '{"ts":"%s","repo":"%s","resultat":"%s","duree_s":%s,"tests":%s,"eval":%s,"args":"%s"}\n' \
    "$(date -Is)" "$(basename "$(pwd)")" "$1" "$(( $(date +%s) - DEBUT ))" \
    "${TESTS_LOG:-null}" "$ev" "$ARGS" >> "$dir/verify.jsonl" 2>/dev/null || true
}

echo -e "${CYAN}🔎 Vérification du backend ($(pwd)) — $(cargo --version)${RAZ}"

# ── 1. Tests ──────────────────────────────────────────────────────────────────
etape "Tests (cargo test)"
LOG_TEST="$(mktemp /tmp/verify-cargo-test-XXXXXX.log)"
if cargo test > "$LOG_TEST" 2>&1; then
  grep -E "^test result:" "$LOG_TEST" | sed 's/^/     /'
  TESTS_LOG="$(sed -e 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$LOG_TEST" | grep -oE 'test result: ok\. [0-9]+ passed' | grep -oE '[0-9]+' | head -1)"
  ok "tous les tests passent ($TESTS_LOG tests)"
else
  # ⚠️ Dé-coloriser AVANT de filtrer : GitHub Actions force
  # CARGO_TERM_COLOR=always → chaque ligne commence par du code ANSI et un
  # `grep '^error'` ne matcherait RIEN (échec illisible en CI). On montre le
  # bloc `failures:` COMPLET (messages d'assertion inclus) : un filtre étroit
  # les perdait.
  sed -e 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$LOG_TEST" \
    | sed -n '/^failures:/,/^test result:/p' | head -60 | sed 's/^/     /'
  # La CAUSE d'un échec de LINK (`cc`/`ld`) n'est pas en tête mais en QUEUE
  # du journal (« cannot find -lxxx ») : on montre la fin du log.
  sed -e 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$LOG_TEST" | tail -12 | sed 's/^/     … /'
  ko "tests en échec (journal complet : $LOG_TEST)"
fi

# ── 2. Compilation : zéro warning ─────────────────────────────────────────────
etape "Compilation (0 warning exigé)"
LOG_BUILD="$(mktemp /tmp/verify-cargo-build-XXXXXX.log)"
if cargo build > "$LOG_BUILD" 2>&1; then
  N_WARN="$(grep -c '^warning' "$LOG_BUILD")"
  if [ "$N_WARN" -eq 0 ]; then
    ok "compilation propre (0 warning)"
  else
    grep '^warning' "$LOG_BUILD" | head -10 | sed 's/^/     /'
    ko "$N_WARN warning(s) de compilation"
  fi
else
  sed -e 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$LOG_BUILD" \
    | grep -E "^(error|warning)" | head -10 | sed 's/^/     /'
  # Cause d'un échec de LINK : en QUEUE du journal (cf. commentaire ci-dessus).
  sed -e 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$LOG_BUILD" | tail -12 | sed 's/^/     … /'
  ko "la compilation a échoué (journal : $LOG_BUILD)"
fi

# ── 3. Auto-tests des evals (aucun serveur requis) ────────────────────────────
etape "Auto-tests des evals (--selftest)"
if python3 scripts/eval_musical.py --selftest >/dev/null 2>&1; then
  ok "rubrique musicale : les contrôles attrapent bien leurs fautes"
else
  ko "un contrôle de l'eval musicale ne détecte pas sa faute"
fi
if python3 scripts/eval_snapshots.py --selftest >/dev/null 2>&1; then
  ok "golden snapshots : la comparaison détecte toute dérive"
else
  ko "la comparaison des snapshots est aveugle"
fi

# ── 4. Eval musicale (serveur :4000 requis) ───────────────────────────────────
if [ "$FAIRE_EVAL" -eq 1 ]; then
  etape "Eval musicale (rubrique, grilles de référence)"
  if ! curl -sf --max-time 3 localhost:4000/ >/dev/null; then
    ko "serveur injoignable sur :4000 (lancer `chordj`) — eval obligatoire en mode --eval"
  else
    LOG_EVAL="$(mktemp /tmp/verify-eval-XXXXXX.log)"
    python3 scripts/eval_musical.py 2>&1 | tee "$LOG_EVAL" | sed 's/^/     /'
    if [ "${PIPESTATUS[0]}" -eq 0 ]; then
      EVAL_LOG="$(grep -oE 'SCORE : [0-9]+/[0-9]+' "$LOG_EVAL" | head -1)"
      ok "rubrique respectée ($EVAL_LOG)"
    else
      ko "violations de la rubrique musicale (voir le détail ci-dessus)"
    fi
  fi
fi

# ── 4bis. Golden snapshots /render-notes (serveur :4000 requis) ───────────────
if [ "$FAIRE_SNAP" -eq 1 ]; then
  etape "Golden snapshots de /render-notes (dérive silencieuse)"
  if ! curl -sf --max-time 3 localhost:4000/ >/dev/null; then
    ko "serveur injoignable sur :4000 (lancer `chordj`) — snapshots obligatoires en mode --snapshots"
  else
    LOG_SNAP="$(mktemp /tmp/verify-snap-XXXXXX.log)"
    python3 scripts/eval_snapshots.py 2>&1 | tee "$LOG_SNAP" | sed 's/^/     /'
    if [ "${PIPESTATUS[0]}" -eq 0 ]; then
      SNAP="$(grep -oE '[0-9]+ cas conformes' "$LOG_SNAP" | head -1)"
      ok "aucune dérive ($SNAP)"
      EVAL_LOG="${EVAL_LOG:+$EVAL_LOG · }$SNAP"
    else
      ko "dérive détectée — un rendu a changé (relire le diff, choisir : bug ou choix assumé)"
    fi
  fi
fi

# ── 5. Build standalone (binaire + frontend embarqué) ─────────────────────────
if [ "$FAIRE_STANDALONE" -eq 1 ]; then
  etape "Build standalone (--features standalone)"
  # Le binaire standalone EMBARQUE frontend_dist/ (rust-embed) : sans ce dossier,
  # la compilation échoue. On le dit clairement AVANT de lancer cargo.
  if [ ! -f frontend_dist/index.html ]; then
    ko "frontend_dist/index.html manquant — le mode standalone l'embarque (rust-embed).\
\n     Génère-le d'abord : scripts/sync_frontend_dist.sh (ou l'installeur Windows)."
  else
    LOG_STD="$(mktemp /tmp/verify-standalone-XXXXXX.log)"
    if cargo build --release --features standalone > "$LOG_STD" 2>&1; then
      ok "binaire standalone compilé"
      info "frontend embarqué : $(grep -oE 'assets/index-[A-Za-z0-9_-]+\.js' frontend_dist/index.html | head -1)"
    else
      grep -E "^error" "$LOG_STD" | head -20 | sed 's/^/     /'
      ko "le build standalone a échoué (journal : $LOG_STD)"
    fi
  fi
fi

# ── Bilan ─────────────────────────────────────────────────────────────────────
echo
if [ "$ECHECS" -eq 0 ]; then
  journaliser ok
  echo -e "${VERT}✅ Vérification complète : rien à signaler.${RAZ}"
  [ "$FAIRE_EVAL" -eq 0 ] && info "eval musicale non lancée → scripts/verify.sh --all"
  exit 0
fi
journaliser ko
echo -e "${ROUGE}❌ $ECHECS contrôle(s) en échec — NE PAS LIVRER en l'état.${RAZ}"
exit 1
