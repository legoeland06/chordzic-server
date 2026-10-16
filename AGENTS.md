# AGENTS.md — chords-server-rs (backend de chordZIC V2)

Serveur HTTP **Rust / Axum** qui : convertit une grille d'accords en **MIDI temps réel**
(FluidSynth / Roland), produit des rendus **WAV** hors-ligne (FluidSynth, **SFZ** via
Sfizz, **VST3** via Surge XT, **SoundFonts** .sf2/.sf3 par piste), écoute le clavier du
pianiste (reconnaissance d'accords + écho MIDI), héberge le **moteur live** (thru /
Surge XT / FluidSynth), sert la synthèse vocale **Piper** (`/tts`) et, en mode
**standalone**, sert le **frontend React embarqué** (rust-embed).

- Écoute sur **http://localhost:4000**
- Repo : `chordzic-server` (branche `main`) · ce dossier = `~/Dev/zic_dev/dev/play_chords/server-rs`
- Frontend : `~/Dev/chord-frontend` (dev sur http://localhost:5176)
- Sortie de secours : `~/ChordZIC/` (grilles, presets, audio), `~/samples/drums/kits/`

## Commandes

```bash
# ⚠️ TOUJOURS préfixer le PATH : sans ça, cargo = /usr/bin (1.75) et la compilation casse
PATH="$HOME/.cargo/bin:$PATH" cargo test                                # 329 tests, ~4,5 s
PATH="$HOME/.cargo/bin:$PATH" cargo build                               # dev
PATH="$HOME/.cargo/bin:$PATH" cargo build --release --features standalone  # binaire complet (front embarqué)
PATH="$HOME/.cargo/bin:$PATH" cargo build --release --features standalone 2>&1 | grep -c warning   # doit valoir 0

./target/release/chords-server-rs        # lancement direct
chordj          # tout lancer (FluidSynth + backend :4000 + vite dev :5176)
chordj status   # état des services
chordj stop     # tout arrêter
chordj midi-ports | chordj midi-port N | chordj midi-port auto
```

Logs : `/tmp/chordjava/server.log`. Lanceur standalone : `~/.local/bin/chordzic`
(construit par `../build_standalone.sh`). Pied de page de vérification :
`curl -s localhost:4000/ | grep -oE 'assets/index-.*\.js'`.

Variables utiles : `PIPER_URL` (défaut `http://127.0.0.1:5000/synthesize`),
`MIDI_PORT` (index ALSA forcé — **ne jamais le poser sur un index invalide** : serveur
muet ; l'auto-détection est préférable), `REC_COMP_MS` (compensation latence MIDI IN).

## Structure

```
src/
├── main.rs         # TABLE DE ROUTAGE (67 routes), pont requête → moteur
│                   # (render_inputs, render_cfg_from_req, apply_session_seed,
│                   # build_all_notes, filter_excluded, notes_from_ev, tempo_us_of,
│                   # helpers MIDI), build_app, main, tests
├── state.rs        # AppState (état global partagé, champs pub(crate))
├── types.rs        # types de requête partagés (PlayReq, Cfg, StructEvReq, CustomNote…)
├── routes/         # un module par domaine (handlers pub(crate)) : play (lecture live
│                   #   + Navig), render (notes/WAV/pistes/MIDI/listes), kits (kits +
│                   #   pads), audio, live (MIDI/VST3/FluidSynth), mpe, metro (clic +
│                   #   métronome), misc (index/reggae-vars/TTS)
├── render.rs       # generate_notes = l'ORCHESTRATEUR (283 l. après l'extraction du
│                   #   24/09/2026 ; 1160 l. avant) + UNE fonction par famille de piste :
│                   #   notes_lead, notes_riff, notes_gimic, notes_stab, notes_basse,
│                   #   notes_nappes, notes_drums, notes_percus, notes_par_temps,
│                   #   filtrer_breaks (BREAKs) et pickup_break (relance) ;
│                   #   voicings, KeyMap (tonalité par section), annotations_catalog
├── patterns.rs     # hits reggae/jazz/percus (socles + variation par seed)
├── walking.rs      # ligne de walking bass, detect_key_tonality, approches diatoniques
├── riff.rs         # banque de phrases de RIFF + humanisation (expand)
├── host.rs         # générateur-hôte : phrase_start/end, fill, breath
├── reggae.rs       # variabilité reggae (ReggaeVars)
├── midi.rs         # scheduler temps réel (midi_play_custom), clic, loop, rec, scrub
├── engine.rs, dsp.rs, audio.rs, click.rs, external_render.rs, midi_export.rs
├── kits.rs, samples.rs, presets.rs, pads.rs, mpe.rs
├── util.rs         # helpers transverses SOURCE UNIQUE (epoch_ms, write_vlq,
│                   # next_temp_tag, content_type, sanitize/secure_path_name)
└── live_input.rs, live_instrument.rs   # clavier du pianiste, moteur live 3 sources
```

Les tests sont **inline** (`#[cfg(test)] mod tests`) dans chaque module : pas de
dossier `tests/` externe.

## Conventions de code (Rust)

- Un module par domaine ; les fonctions musicales sont **pures et paramétrées par le
  seed** (`RenderCfg.seed`) — jamais de `rand` non déterministe dans un rendu.
- **Déterminisme obligatoire** : dérivations de hash avec `mix64`/`splitmix64` et
  **`.wrapping_mul()` partout** (les multiplications non-wrapping paniquent en debug).
  `host_seed = mix64(seed_orig)` (car la walking incrémente `seed`).
- **Toutes les conversions beats → secondes passent par `tempo_us_of(tempo)`**
  (grille effective `floor(60e6/tempo)` µs/noire) : durée WAV, locators, `start_at`,
  clic MIDI, rendu externe. Sinon le sample dérive (~26 µs/noire à 133 BPM).
- **Source unique des catalogues** : les annotations reconnues sont définies côté moteur
  (`render::annotations_catalog`, route `GET /annotations`) et un test échoue si une
  annotation implémentée n'y est pas enregistrée. Le frontend ne recopie jamais un
  catalogue.
  **Idem pour les VARIABLES reggae** (`reggae::fields_catalog` + `KEYS`, route
  `GET /reggae-vars`) : métadonnées d'UI (libellés, groupes, bornes, pas, unités, aides),
  défauts et presets sont servis par le moteur — le panneau frontend se construit à partir
  de là (3 tests garde-fou : complétude, bornes, défauts = historique). Ajouter un
  paramètre = 1 champ + 1 clé + 1 métadonnée.
- **Constructeurs plutôt que littéraux** : une piste se construit par
  `TrackCfg::melodic(canal, program, volume)` / `TrackCfg::drums(canal, program,
  volume)` + setters chaînables (`.mute(..)`, `.percus(..)`, `.bank(msb, lsb)`,
  `.fx(..)`) — jamais de littéral `TrackCfg { .. }` dans le code applicatif. Un test
  garde-fou compare les `Debug` complets (un champ ajouté à la struct casse le test
  tant qu'il n'est pas traité). Idem pour les notes : `CustomNote::note(...)`,
  `CustomNote::drums(...)`, `CustomNote::plaque(...)`.
- **0 warning** à la compilation : `cargo build` doit être silencieux (le code mort se
  supprime, ou passe en `#[cfg(test)]` s'il n'est utilisé que par les tests).
- Tout nouveau comportement musical ⇒ **test serveur** ajouté (compteur actuel : 392,
  à mettre à jour dans README + ce fichier).
- Correspondance Live ≡ Navig : la lecture passe par le **même** `build_all_notes` /
  `generate_notes` que le rendu (ne jamais réécrire un chemin de lecture parallèle —
  c'est la cause du bug historique `play_seq`).
- Commentaires et messages en **français**.

## Règles dures (à ne jamais enfreindre)

1. **`PATH="$HOME/.cargo/bin:$PATH"` devant chaque commande cargo** (sinon 1.75 système).
2. **Toujours `--features standalone`** pour un build destiné à :4000 — sans la feature,
   le serveur sert l'ancien `index.html` statique (« Modèle de Monde Interactif »).
3. **Ne JAMAIS écrire la chaîne `chords-server-rs` dans la ligne de commande d'un exec** :
   `chordj stop` fait `pkill -f chords-server-rs` → **SIGTERM suicide du shell**.
   Toujours **séparer stop / build / start en commandes distinctes**.
4. **Ne pas utiliser `pkill -f chordzic`** (le pattern matche sa propre ligne de
   commande) : le process s'appelle `chords-server-r` (tronqué) → `pkill -x chordzic`
   ou tuer par PID (`lsof -ti:4000`).
5. **Ports** : **:4000 = chordZIC** · **:5176 = vite** · **:5000 = Piper (TTS)** ·
   **:5001 = STT faster-whisper**. Ne pas inverser 5000/5001.
6. **Déploiement frontend + binaire** : `rm -rf frontend_dist && cp -r dist frontend_dist`
   **puis recompiler** le binaire standalone — rust-embed **embarque** le frontend :
   copier les fichiers ne suffit pas, :4000 continuerait de servir l'ancien hash.
   Ne jamais supprimer les fichiers « anciens » un par un (le hash CSS peut être
   identique entre deux builds ⇒ 404 CSS ⇒ page sans style).
   ⚙️ **Utiliser `scripts/sync_frontend_dist.sh`** : il fait la copie en bloc et rien
d'autre (`frontend_dist/` est un **artefact ignoré par git** — décision du 19/09/2026 —
donc il n'y a **aucun suivi git à synchroniser** ; l'installeur Windows construit le
frontend lui-même avec Node.js).
7. **Aucun push sans GO explicite d'Eric** (les commits locaux s'accumulent très bien).
8. **Jamais de backticks dans `git commit -m "..."`** → `git commit -F -` / heredoc.
9. **Toute correction de bug vient avec son test de régression** ; mise à jour de la doc
   (`README.md` notes de version, `GUIDE_UTILISATEUR.md` si utilisateur, HelpModal côté
   front) **dans le même commit**.
10. **Ne jamais modifier un invariant musical ni un registre de voicing sans validation
    d'Eric** (voir ci-dessous).

## Invariants musicaux (règles d'Eric — non négociables)

- **Repeat** : toujours la position exacte des locators `[L, R[` (brancher `loop_start`/
  `loop_end` dans TOUS les chemins de lecture : `/play`, `/navig-play-midi`, `/render-wav`,
  séparé…) — règle globale.
- **Groove libre** : pas d'auto-bascule ternaire → binaire (> 180 BPM supprimée).
  Les contretemps en ternaire se posent sur le **3e triolet** (`swing_pos`), partagé par
  la pompe lead, les ghost notes, GIMIC et RIFF.
- **Reggae** : skank en registre **grave (−12)** ; **fondamentale exclue de la pompe** ;
  basse = ligne de walking rythmée (drop tenu en legato).
- **Jazz** : pistes **LEAD et ACCENT vierges** (aucune note générée).
- **Accent / Lead** : jamais simultanés, **≥ 2 mesures** entre appuis, « sur le temps »
  tiré par le **hash de la PHRASE** et **max 1× / 8 mesures**.
- **Voicing regroupé** : fondamentale posée dans la fenêtre `VOICING_ROOT_LOW = 55 (G3)`
  → `66 (F#4)`, ambitus ≤ `VOICING_AMBITUS_MAX = 14` (9e M) ; au-delà, re-empilement
  compact (renversement). **Sauf skank reggae** (registre grave historique).
- **Tonalité** : `walking::detect_key_tonality` = **source unique** ; la carte
  `render::KeyMap` donne la tonalité **par section** (repli sur la tonique globale ou
  la détection). Aucune modulation gérée en dehors de ça.
- **Humanisation RIFF** : `riff_human = 0` ⇒ attaques **exactement** sur la grille
  (les tests de grille forcent 0) ; tout est dérivé de `hseed = mix64(host_seed, phrase)`
  → Live rejoue exactement le rendu Navig.

## Workflow de livraison

1. `bash scripts/verify.sh` → tests + 0 warning + auto-tests des evals.
   `bash scripts/verify.sh --all` ajoute **l'eval musicale**, les **golden snapshots**
   (serveur :4000 requis) et le **build standalone**. **Rien ne se livre si ce script échoue.**
2. ⚙️ **Hook installé** : `.git/hooks/pre-push` (via `scripts/install-hooks.sh`) :
   ① refuse un push contenant un SECRET (`scripts/check-secrets.py`, fichiers + historique) ;
   ② refuse un push dont `scripts/verify.sh` échoue — **renforcé automatiquement** de
   `--eval --snapshots` quand le serveur répond sur :4000 (sinon contrôles locaux).
   Retrait : `rm .git/hooks/pre-push` ; contournement assumé : `git push --no-verify`.
2bis. ☁️ **CI GitHub Actions** : `.github/workflows/ci.yml` rejoue **le même
   `scripts/verify.sh`** sur chaque push `main` / PR / manuel (tests + 0 warning +
   auto-tests des evals) — le hook local peut être contourné (`--no-verify`), la CI
   non. Elle installe les dépendances système nécessaires : `libasound2-dev` (cpal/
   midir), `libxcb1-dev` (vst3-host lie -lxcb), `fluidsynth` +
   `musescore-general-soundfont` (rendus de test), **`ffmpeg`** (décodage des
   échantillons de kits). Les contrôles exigeant :4000 (eval musicale, golden
   snapshots, build standalone) restent **locaux** ; les tests qui dépendent d'une
   ressource NON livrée avec le code (Surge XT, banques système) **sautent**
   proprement au lieu d'échouer.
3. Si le frontend a changé : restaurer `frontend_dist` (voir règle 6) **avant** le build.
4. `cargo build --release --features standalone` → copier le binaire si besoin
   (`build_standalone.sh` produit `~/.local/bin/chordzic`).
5. `chordj stop` (commande séparée) puis `chordj` ; vérifier le **hash servi** sur :4000
   et, en réel, vérifier l'effet demandé (pas seulement que « ça compile »).
6. Mettre à jour `README.md` (routes, notes de version) dans le même commit ; commit
   `vX.Y.Z : <description française>`, push après GO d'Eric.

## 🧵 Travail en voies parallèles (règle d'Eric, 15/10/2026)

Sur ce projet, travailler **avec du parallélisme**, notamment pour les **tests unitaires** :
des sous-agents sur des voies **INDÉPENDANTES**, la coordination restant chez le parent.

- **Voies types** : ① `cargo test` (backend) pendant que l'implémentation avance ;
  ② **revue / QA** du diff produit ; ③ **analyse de logs / CI** (gros volumes, à isoler de
  la session principale). Le backend et le frontend se valident **en parallèle** (deux dépôts).
- **Garde-fous** : **un seul rédacteur par fichier** — jamais deux sous-agents sur le même
  fichier ; le **parent seul** merge et commit ; brief précis (objectif, livrable, périmètre
  d'écriture, vérification) ; `lightContext`/`isolated` quand le bootstrap du workspace n'est
  pas utile (≈ 28 k tokens par enfant sinon).
- ⚠️ **Ne jamais citer un compte de tests de mémoire** : le lire dans la sortie réelle du run.
- **Règle ④ (AGENTS.md du workspace)** : annoncer tout lancement de sous-agent — qui,
  pourquoi, caché ou visible.
- La porte de sortie reste **`scripts/verify.sh`** + le hook **pre-push** : le parallélisme
  accélère, il ne remplace pas la vérification.

## Où est le savoir

- `scripts/verify.sh` — **hook de livraison** (tests, 0 warning, auto-tests des evals) ;
  `--all` = + eval musicale + golden snapshots + build standalone.
  `scripts/install-hooks.sh` — installe le pre-push git.
- `scripts/sync_frontend_dist.sh` — copie le build frontend dans `frontend_dist/`
  (en bloc ; artefact **non versionné**). À lancer après chaque build frontend, avant de
  recompiler le binaire.
- `scripts/check-secrets.py` — **garde-fou secrets** (fichiers suivis + historique `git`),
  branché sur le `pre-push` ; `--selftest` prouve qu'il a des dents ; exceptions
  écrites dans `.secrets-allowlist`. Leçon du 20/09/2026 : un audit « à l'œil » avait
  manqué une clé d'API dans un script (présente dans 3 commits).
- `scripts/eval_musical.py` — **EVAL musicale** (rubrique : grille du groove demandé,
  ambitus ≤ 9e M, fenêtre de fondamentale, pompe reggae sans la fondamentale, jazz
  Lead/Accent vierges, déterminisme). `--selftest` vérifie que chaque contrôle a des
  dents. Seuils en tête de fichier (tolérance de grille `TOL_GRILLE`, `AMBITUS_MAX`,
  `FONDAMENTALE_MIN/MAX`) — **toute modification de seuil se justifie par une mesure**,
  jamais pour faire passer l'eval.
- `scripts/eval_snapshots.py` + `scripts/snapshots/*.json` — **GOLDEN SNAPSHOTS de
  `/render-notes`** (détection de dérive silencieuse) : 11 cas de référence, **seed 0**
  ⇒ sortie déterministe versionnée (2 847 notes figées), 13 contrôles de couverture
  (walking, comping, nappes, drums jazz/reggae, percus, riff, gimic, lead/accent,
  break/annotations). **Toute différence est un signal** : soit un choix assumé (on
  régénère avec `--update`, et on RELIT le diff git), soit une régression (on corrige).
  `--selftest` prouve que la comparaison détecte toute dérive (même 1 micro-ton).
  **Jamais de `--update` automatique.**
- `README.md` — présentation, features, **tableau complet des routes API**, compilation.
- `GUIDE_UTILISATEUR.md` — guide utilisateur.
- Grilles de référence pour la fidélité des patterns : `~/ChordZIC/grilles/`
  (`Reggae.json` / `R.json`, `WalkingBassline.json`, `coolre.json` (piste Percus),
  `sansTitreTest.json`) — les patterns de drums et la basse doivent rester fidèles à ces
  fichiers.
- Notes d'environnement (ports, pièges, procédures) : `~/.openclaw/workspace/TOOLS.md`.

## Mise à jour de ce fichier

**Ajouter une ligne à chaque fois que l'agent fait une erreur qu'il ne doit plus
refaire** (« never again »). Versionné, relu avant merge, propriétaire : Eric.
Mettre à jour le compteur de tests à chaque ajout significatif.
