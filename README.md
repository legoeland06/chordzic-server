# chords-server-rs — Backend de chordZIC V2

Serveur HTTP **Rust / Axum** qui convertit des requêtes JSON en **MIDI** (FluidSynth /
Roland, lecture temps réel), produit des rendus **WAV** hors-ligne (FluidSynth,
**SFZ** via Sfizz, **VST3** via Surge XT, **SoundFonts** .sf2/.sf3 par piste),
écoute le clavier du pianiste (reconnaissance d'accords), relaie l'écho MIDI vers le
périphérique (son de la piste), héberge le **moteur live** (thru Roland / Surge XT →
audio USB → haut-parleurs du Roland / FluidSynth) et sert la synthèse vocale **Piper**.

C'est le moteur de **chordZIC V2** : un séquenceur de grilles d'accords web avec
piano 88 touches illuminé, piano rolls, pistes drums, boucles d'échantillons et
export audio.

- Frontend : [chordzic-frontend](https://github.com/legoeland06/chordzic-frontend)
- Écoute sur **http://localhost:4000** par défaut.

---

## Aperçu

En mode **standalone**, le serveur embarque le frontend complet :

![Grille d'accords en vue 🎼 Live](screenshots/grille_accords_texte_vueLive.png)
*Grille d'accords en saisie texte (vue 🎼 Live)*

---

## Fonctionnalités

- **Styles & annotations (21/10/2026)** : générateurs **reggae / jazz / salsa**
  (variables de style, walking jazz automatique, montuno salsa fidèle au
  relevé), **styles locaux par balises** (`<REGGAE>`, `<JAZZ>`, `<SALSA>`,
  variantes `DRUMS`/`BASSE`, suffixe `T`/`B`), **sections** (`<Intro>`,
  `<Couplet>`, `<Refrain>`… → transitions + profils de densité dérivés du
  corpus), **mutes/isolations** (`CUT LEAD`, `BASS ONLY`…), réactivations
  (`LEAD ON`…), **transposition locale** (`** Transpo +4`) et **dynamique
  globale** (`DOUX`, `FORT`, `CRESC`, `DIM`…).
- **Lecture MIDI temps réel** multi-pistes : Lead, Bass, Nappes, Drums, Accent
  (6 patterns batterie dont JAZZ et REGGAE fidèles aux grilles de référence
  WalkingBassline.json / R.json — cycles de 8 mesures en triolets, vélocités
  et durées originales, humanisés par le seed ; basse reggae en ligne de
  walking rythmée (drop tenu en legato) ; pompe lead sur le 3e triolet en
  reggae —, pompe skank, accent 2&4, A=432 Hz, master volume)
- **🎸 Groove walking bass** : ghost notes (une note très courte et grave, octave
  sous la ligne, vélocité max, 1 triolet de croche avant une noire, une mesure sur
  deux — la note précédente est lâchée plus tôt, durée 2/3 = noire − 1 triolet) ;
  **comping piano** (piste Nappes en GM 0 : accords plaqués façon jazz — 70 %
  temps 1, sinon autre temps, 3e triolet ou PICKUP 1 triolet avant le temps 1 ;
  durées sec (0,5) ou maintenues (> 1 temps, pickup maintenu = 4/3) ; espacement
  min 2 temps ; pas de plaqué en 2e partie de mesure avant un changement d'accord ;
  accords < 2 temps → plaqué simple au temps 1) ; **seed musical aléatoire par
  rendu** (ligne de walking, noires visées par les ghost, positions/durées du
  comping varient d'une écoute à l'autre — champ `seed` de la requête pour un
  rendu déterministe)
- **🎹 Reconnaissance d'accords (vue 🎼 Live)** : `GET /live-input` relaie les notes
  tenues sur le clavier du pianiste (Roland) — ordre d'arrivée **conservé** (l'ordre
  d'appui du pianiste est transmis tel quel, la reco trie elle-même ses classes)
- **🎸 Moteur live multi-source** : `GET/POST /live-instrument` — ce que le pianiste
  entend en jouant : **thru** (Roland GM, défaut) · **vst3** (Surge XT → audio USB →
  haut-parleurs du Roland, 637 presets) · **fluid** (FluidSynth, instrument GM au
  choix). Changement de preset à chaud, PC GM posé sur le canal cible, gain de
  sécurité (−2 dB) contre la saturation de l'entrée USB. `/live-vst3` conservé en
  compatibilité
- **🎛️ Instruments du rendu** : `GET /instruments-list` (SFZ + plugins VST3),
  `GET /vst3-presets` (637 presets Surge catégorisés, `best` = best-of ⭐),
  `GET /soundfonts-list` (.sf2/.sf3 système + `~/soundfonts`) — assignables **par
  piste** dans `/render-wav` ({engine: sfz|vst3|sf2, path}) ; un preset Surge .fxp
  est chargé via Surge XT + son state XML (chemins normalisés : `~/`, relatifs)
- **🎛 Écho MIDI / son de la piste (vue 🎹 Piano)** : `POST /live-echo` — avec une piste
  sélectionnée, le serveur envoie au périphérique le **program change** de la piste
  (banque + PC, canal drums natif) et renvoie les notes du pianiste sur son canal
  (il sonne avec l'instrument de la piste) ; **pédale de sustain (CC64)** relayée et
  état mémorisé (relancé à l'activation)
- **🔴 Rec MIDI (vue DAW)** : `POST /rec-midi` / `GET /rec-midi-state` — enregistrement
  du clavier du pianiste en événements **horodatés** (ordre d'appui conservé, repiquage
  ignoré), restitués au frontend pour insertion dans le piano roll
- **🗣 Synthèse vocale** : `POST /tts` — proxy vers le serveur **Piper** local
  (env `PIPER_URL`, défaut `http://127.0.0.1:5000/synthesize`) pour la lecture des
  rubriques d'aide à voix haute (WAV renvoyé, même origine → pas de CORS)
- **Rendu WAV hors-ligne** : morceau complet (`/render-wav`, grille **et/ou** notes
  personnalisées — une grille vide avec des notes se lit), par pistes, notes isolées,
  et rendu externe (enregistrement du périphérique)
- **Silences réels** : `4:_`, `2:_`, `1:_` coupent tout mais le timing avance
- **Échantillons (samples)** : liste, fichier, boucle alignée sur la grille
- **Grilles** : sauvegarde / liste / suppression côté serveur (JSON)
- **Métronome** : click paramétrable, sortie dédiée (double canaux), démarrage/arrêt
  en mode navigation (`/navig-*`)
- **Frontend embarqué** (feature `standalone`) : le serveur sert l'application React complète

## Compilation

```bash
# Mode développement (sert static/index.html sur /)
cargo build

# Binaire standalone avec le frontend React embarqué (recommandé)
cargo build --release --features standalone
```

Prérequis : Rust ≥ 1.97 (edition 2021), FluidSynth installé avec une SoundFont
(ex. `MuseScore_General_Full.sf3`).

### ⚙️ `frontend_dist/` — indispensable au mode `standalone`

Le binaire `standalone` **EMBARQUE** le dossier `frontend_dist/` (rust-embed,
`#[folder = "frontend_dist/"]` dans `main.rs`) : il **doit exister au moment de la
compilation**, sinon le build échoue. Ce dossier **n'est plus versionné** (c'est un
artefact de build) : il se **génère**.

```bash
# 1. construire le frontend (dépôt chordzic-frontend)
cd ~/Dev/chord-frontend && npm ci && npm run build

# 2. le copier dans server-rs/frontend_dist (artefact NON versionné : rien à commiter)
cd ~/Dev/zic_dev/dev/play_chords/server-rs && scripts/sync_frontend_dist.sh

# 3. compiler (l'ordre compte : le frontend AVANT le binaire)
cargo build --release --features standalone
```

- **Windows** : `install_windows.ps1` fait tout (Node.js + clone du frontend + `npm ci`
  + `npm run build` + copie, puis `cargo build`) — repli automatique sur un
  `frontend_dist` déjà présent si Node est indisponible.
- **Rappel** : remplacer `frontend_dist` **en bloc** (`rm -rf` puis copie), jamais
  fichier par fichier — le hash CSS peut être identique entre deux builds.
- `scripts/verify.sh --standalone` vérifie la présence du dossier **avant** de compiler.

## Lancement

```bash
# Depuis le dossier du binaire
./chords-server-rs
# puis ouvrir http://localhost:4000
```

⚠️ **MIDI** : auto-détection du port par nom (priorité **Roland**, puis FluidSynth,
puis premier port utilisable). Pour forcer un index : `MIDI_PORT=N ./chords-server-rs`.
Ne pas définir `MIDI_PORT` sur un index invalide → serveur muet.
⚠️ **TTS** : la synthèse vocale de l'aide nécessite un serveur Piper local (ou
`PIPER_URL` pointant ailleurs).
⚠️ **REC_COMP_MS** : compensation de latence MIDI IN (ms) appliquée à l'horodatage
des notes enregistrées (transport USB MIDI + ALSA, constant matériel — défaut 2 ms).

## Routes API

| Méthode | Route | Description |
|---------|-------|-------------|
| GET | `/` | Page (frontend embarqué en standalone, sinon `static/index.html`) |
| POST | `/play` | Lance la lecture d'une séquence d'accords — `seq`/`sequence` (ChordEv) → `generate_notes` (moteur complet : toute l'instrumentation + style contextuel). Sert aussi la **pré-écoute GraphChord** (survol > 4 s) : `seq` d'UNE ronde (4 temps) + `loop_enabled: true` = boucle ; `/stop` l'arrête |
| POST | `/config` | Paramètres en temps réel |
| POST | `/stop` | Arrête la lecture |
| POST | `/note` | Note MIDI immédiate (canal, note, vélocité, durée) |
| POST | `/render-wav` | Rendu WAV du morceau (grille + notes personnalisées) |
| POST | `/render-external` | Rendu WAV via le périphérique MIDI (temps réel, enregistré) |
| POST | `/render-tracks` | Rendu WAV par piste (bounce PostProd) |
| POST | `/render-notes` | Notes isolées (pré-remplissage piano roll) |
| GET | `/live-input` | Notes tenues sur le clavier du pianiste (ordre d'arrivée) |
| POST | `/live-echo` | Écho MIDI + program change de la piste sélectionnée |
| GET/POST | `/live-instrument` | Moteur live : source thru/vst3/fluid (+ preset/program) |
| GET | `/live-vst3` · POST | État/contrôle du sous-moteur VST3 (compat) |
| GET | `/instruments-list` | Instruments du rendu : SFZ + plugins VST3 |
| GET | `/vst3-presets` | 637 presets Surge XT (catégorie + best-of ⭐) |
| GET | `/soundfonts-list` | SoundFonts .sf2/.sf3 disponibles |
| POST | `/piano-note` | LivePiano cliquable : note-on/off vers le Roland (canal piste cible, sinon écho/1) |
| POST | `/rec-midi` · GET `/rec-midi-state` | Enregistrement MIDI horodaté (vue DAW) |
| POST | `/tts` | Synthèse vocale Piper (proxy, renvoie un WAV) |
| GET | `/samples-list` · `/sample-file/:name` | Échantillons |
| GET | `/rendered/:file` | Fichier de rendu généré |
| GET/POST | `/audio-devices` / `/audio-device` | Périphériques audio |
| GET/POST | `/midi-ports` / `/midi-port` | Ports MIDI (sortie) |
| POST | `/audio-upload` | Upload d'un enregistrement de piste audio (WAV brut, header `x-filename`, 256 Mo max) → `~/ChordZIC/audio/audio_<ts>_<nom>.wav` |
| GET | `/audio-files` | Liste des enregistrements audio (nom + taille) |
| GET | `/audio-file/:name` | Service d'un enregistrement audio (`audio/wav`, anti-traversal) |
| GET/POST | `/audio-in-latency` | Compensation de latence de l'entrée audio (0-500 ms, défaut 0) — appliquée à la pose des prises côté frontend |
| GET/POST | `/click` | Configuration / état du métronome |
| POST | `/navig-click-start` / `/navig-click-stop` | Métronome en mode navigation |
| POST | `/navig-play` | Lecture navigation (double canaux) |
| GET | `/navig-last-wav` | Dernier WAV du mode séparé (main + clic mélangé) — extraction audio navigateur |
| POST | `/navig-play-midi` / `/navig-stop-midi` | Lecture MIDI de toutes les pistes (`exclude_channel` = play-along REC, `rec_after_beats` = décompte intégré avant l'enregistrement) |
| POST | `/save` · GET `/grilles` · GET/DELETE `/grilles/:name` | Persistance des grilles — `/grilles` = liste LÉGÈRE (métadonnées, sans le contenu) ; `/grilles/:name` = document complet (chargé au clic par le frontend) |
| GET | `/presets` · GET/POST/DELETE `/presets/:name` | **PRESETS DE SESSION** (kit par piste, instruments, pattern, groove, walking, variabilité reggae, FX) — fichiers JSON dans `~/ChordZIC/presets/` ; liste légère (badges) puis document complet |
| POST | `/export-midi` | **EXPORT MIDI** de l'arrangement (même body que `/render-wav`) → fichier `.mid` : **SMF format 1** multi-pistes (une piste nommée par piste du projet, tempo + signature en piste conducteur) ; `midi_channel` = export d'UNE piste (format 0), `include_muted` = inclure les pistes muettes, `filename` = nom du morceau |
| (champ) | `tonality: { tonic, minor }` | **TONALITÉ** (assistant d'harmonie, frontend) sur `/play`, `/render-wav`, `/render-notes`, `/export-midi`… : figures diatoniques (**RIFF** puisant dans la gamme, **approche de BREAK**) |
| GET/POST/DELETE | `/telemetry` | **TÉLÉMÉTRIE D'USAGE LOCALE** — `POST` ingère des compteurs `{kind,id}` (le frontend envoie l'usage des contrôles par lots), `GET` renvoie l'agrégat, `DELETE` remet à zéro. Stockage `~/ChordZIC/telemetry/usage.json`. **Aucune donnée ne quitte la machine** (pas de contenu, pas d'identifiant) |
| GET | `/metro-devices` | Sinks PipeWire disponibles pour le métronome (leur `node.name` se passe en `sink`) |
| GET/POST | `/metro-state` · `/metro-start` · `/metro-stop` | **Métronome de prise** : état, démarrage (`bpm`, `signature`, `visual`, `sink`, `volume`, `start_epoch_ms`, `rec`, `dry_run`), arrêt |
| GET | `/metro-sync` | Écart mesuré entre l'heure demandée et le premier clic (synchro du décompte REC) |
| POST | `/metro-calibrate` | Calibration acoustique du décalage de sortie du clic |
| GET | `/pad-samples` | Samples du Push 3 disponibles |
| POST | `/pad-trigger` · `/pad-stop` | Déclenche un sample de pad (`file`, `volume`, `loop`) / arrête les pads |
| GET | `/salsa-vars` · `/jazz-vars` | Catalogues de variabilité salsa et jazz (paramètres et bornes servis au panneau ; reggae : `/reggae-vars`) |
| POST | `/live-input-link` | État du lien d'entrée live (`connected`) |
| POST | `/rules-influence` | Influence du profil d'apprentissage (`auto`, `influence` 0-100, `full_measures`) |

## Tracks MIDI par défaut

| Index | Canal | Label | Program par défaut |
|-------|-------|-------|--------------------|
| 0 | 0 | Lead | 51 (Synth Strings) |
| 1 | 1 | Percus | 0 (kit drums, piste **générée** — canal non 9 → redirigé vers 9) |
| 2 | 2 | Bass | 33 (Acoustic Bass) |
| 3 | 3 | Nappes | 48 (String Ensemble) |
| 4 | 4 | Accent | 2 (Bright Acoustic Piano) |
| 5 | 9 | Drums | 1 (Standard Kit) |

## Modules sources

- `main.rs` — serveur Axum, routes, orchestration, TTS proxy
- `midi.rs` — sortie MIDI (midir), FluidSynth
- `live_input.rs` — écoute du clavier (notes tenues, ordre d'arrivée), écho MIDI,
  pédale de sustain, program change, **session d'enregistrement MIDI** (RecSession)
- `live_instrument.rs` — moteur live multi-source : thru / VST3 Surge XT (thread
  moteur dédié, `cpal::Stream` non-Send, callback audio try_lock) / FluidSynth ;
  scan des 637 presets (best-of ⭐), scan des SoundFonts
- `engine.rs` — moteurs de rendu hors-ligne : FluidSynth, Sfz (sfizz_render), Vst3
  (preset .fxp = Surge XT + state XML), Sf2 (SoundFont par piste) ; normalisation
  RMS bornée par la crête (jamais de clipping, dynamique préservée)
- `patterns.rs` — générateurs drums jazz/reggae par seed (socle fixe +
  rythme variable + percussions), coordonnés par le générateur-hôte
- `host.rs` — **générateur-hôte** : événements de phrase (début/fin, fill,
  breath) par mesure, déterministes via seed, partagés par les instruments
- `walking.rs` — walking bass
- `render.rs` — rendu WAV hors-ligne (hound + synthèse)
- `external_render.rs` — rendu externe (périphérique MIDI)
- `samples.rs` — échantillons, recadrage sur la grille
- `kits.rs` — **kits de batterie perso** : upload des échantillons, mapping
  note MIDI → fichier, stockage `~/samples/drums/kits/<kit>/` (routes `/kits`,
  `/kit/<nom>`, `/kit/<nom>/sample`, `/kit-file/<kit>/<fichier>`) ; les
  échantillons sont **mixés aux rendus** WAV
- `reggae.rs` — **variabilités reggae** paramétrables (`ReggaeVars` : taux de
  fill/breath, variétés de charley, taux d'ornements, variété de basse) — expo
  `GET /reggae-vars` (défauts + presets sobre/historique/varié/max)
- `click.rs` — métronome
- `dsp.rs` — traitement audio
- `grilles.rs` — persistance des grilles (fichiers JSON dans `~/ChordZIC/grilles/`, liste légère + chargement complet, suppression)
- `midi_export.rs` — **export MIDI** : regroupement des notes par PISTE DU PROJET (jamais par canal : Drums et Percus restent deux pistes), écriture **SMF format 1** (piste conducteur tempo/signature + une MTrk nommée par piste, meta 0x03), export d'une piste en format 0, nommage de fichier sûr
- `presets.rs` — **presets de session** (fichiers JSON dans `~/ChordZIC/presets/` : kit par piste, instruments, pattern, groove, walking, variabilité reggae, FX — liste légère avec badges `pattern`/`groove`/`tracks`/`kits`, sauvegarde, chargement, suppression)
- `learn.rs` — **moteur d'APPRENTISSAGE** : ingère un corpus d'exemples
  (`~/ChordZIC/corpus/*.json`), produit un profil de règles (`.rules.json`,
  écriture atomique) qui **affine le générateur**. Apprentissage **par style**
  (`pattern|groove`), **par canal** — percussion (hauteur + position) ET
  mélodique (degrés relatifs à l'accord, transposables) — et **par SECTION**
  (balises `<Intro>`, `<Couplet>`, `<Refrain>`… : la dynamique d'une intro n'est
  pas celle d'un refrain). Les notes manuelles (id ≠ `seed-*`) = vérité terrain,
  pondérées séparément des notes auto. Résilient : fichier illisible écarté et
  listé, jamais de panic. Routes `/corpus`, `/learn`, `/rules`,
  `/rules-enabled`, `/rules-report`.
- `chordtheory.rs` — parseur d'accords **serveur minimal** dédié à
  l'apprentissage (nom → intervalles, ~45 qualités) : `parse_grille_sections`
  place les accords EN TEMPS **et** rend les **plages de balises** (`<Intro>…`) —
  base de l'apprentissage par section.

## Dépendances principales

`axum` 0.7 · `tokio` 1 · `serde`/`serde_json` · `tower-http` (CORS) · `midir` 0.9 ·
`rodio` 0.18 · `cpal` 0.15 · `hound` 3.5 · `vst3-host` 0.4 · `midly` 0.5 ·
`ureq` (proxy TTS) · `rust-embed` (standalone) · `mime_guess`

Prérequis rendus instruments : `sfizz_render` (Sfizz, dans le PATH ou
`~/.local/bin`) pour les banques SFZ ; Surge XT installé dans `~/.vst3/` avec ses
presets (`~/.local/share/Surge XT/patches_factory`) pour le VST3.

## Tests

```bash
cargo test --release
```

439 tests : parseur d'accords, générateur-hôte (repères de phrase, fills,
breath, déterminisme), patterns drums (jazz/reggae ternaires ET binaires :
socle fixe, contraintes de contretemps, variations de jeu, fills de toms
coordonnés, grille 8ème), ghost notes (ternaire + binaire), humanisation
seed, basse reggae (ligne walking + rythme ternaire/binaire + legato),
comping piano (positions, espacement, règle du changement D'ACCORD,
respiration pendant les fills, nappes tenues préservées), pompe lead
reggae (3e triolet / contretemps, **transposée une octave plus bas en
binaire ET ternaire**), appuis Lead/Accent (1 mesure sur 8 « sur le
temps », espacement ≥ 2 mesures), seed musical (aléatoire vs
déterministe), ticks SMF, entrée live (ordre D'ARRIVÉE), écho MIDI,
program change, enregistrement MIDI, TTS (serveur Piper factice), presets
Surge (scan ≥ 600, best-of, résolution de chemins), SoundFonts,
normalisation anti-saturation, cycle de vie des grilles.

## Notes de version

- **v2.20.0 (04/11/2026) — 📚 Documentation alignée sur le code** : tableau des
  routes complété (`/metro-*`, `/pad-*`, `/salsa-vars`, `/jazz-vars`,
  `/live-input-link`, `/rules-influence`), compteur de tests réel (**439**),
  note du 27/10. Version `2.19.0` → **`2.20.0`**. 439 tests verts.

- **27/10/2026 — 🧹 Couche modale, snapshots et métronome de prise** : la couche
  modale est **silencieuse** (0 warning de code mort), les snapshots dorés reggae
  sont **ré-acceptés** après la refonte des approches modales, et le **métronome de
  prise survit aux arrêts MIDI** avec une sortie vérifiée (le clic ne se tait plus
  quand la lecture MIDI s'arrête). Tests : 439 serveur.

- **Balises & annotations avancées (21/10/2026)** — 🏷️ **styles locaux**
  (`<REGGAE>`, `<JAZZ>`, `<SALSA>`, `DRUMS`/`BASSE`, suffixe `T`/`B`),
  **sections** avec transitions et profils de densité dérivés du corpus
  (Intro/Couplet/Refrain/Pont/Final/Changement/Interlude), **mutes par
  instrument** (`CUT LEAD`, `CUT PERCUS`, `CUT NAPPES`, `CUT ACCENT`,
  `CUT BASS`, `CUT DRUMS`, `CUT SKANK`), **réactivations** (`LEAD ON`,
  `BASS ON`, `DRUMS ON`, `PERCUS ON`, `NAPPES ON`, `ACCENT ON`, `SKANK ON`),
  **isolations** (`BASS ONLY`, `SKANK ONLY`, `LEAD ONLY`, `NAPPES ONLY`,
  `PERCUS ONLY`, `ACCENT ONLY`) avec création des pistes manquantes côté
  app, **`DRUMS ONLY` strictement batterie**, **transposition locale**
  (`** Transpo +4` / `<Transpo +4>`, hors drums) et **dynamique globale**
  (`PP/P/DOUX`, `MP/MEZZO`, `MF`, `F/FORT`, `FF`, `CRESC`, `DIM`).
  Parseur combinatoire (ordre libre, synonymes), autocomplétion/validation
  dans l'éditeur, catalogue `/annotations` enrichi. Tests : 435 serveur,
  1307 frontend.

- **Télémétrie d'usage LOCALE (07/10/2026)** — 📊 savoir quels **contrôles** de
  l'interface sont réellement utilisés (boutons, curseurs, menus), pour guider
  l'ergonomie. Le **frontend** pose un écouteur global en phase de capture
  (`lib/telemetry.ts` : `click` + `change` sur `button`/`range`/`select`…) et
  envoie des **compteurs agrégés** par lots (`POST /telemetry`) ; l'identifiant
  d'un contrôle est `zone|libellé` (`data-tel` prioritaire, sinon `aria-label`/
  `title`/texte). Le **serveur** (`routes/telemetry.rs`) accumule dans
  `~/ChordZIC/telemetry/usage.json` (écriture atomique, bornes anti-emballement).
  **Aucune donnée ne quitte la machine** : pas de contenu, pas d'horodatage par
  événement, uniquement des **totaux par contrôle**. Désactivable :
  `localStorage['chordzic_telemetry']='off'`. Routes : `GET/POST/DELETE /telemetry`.
  Tests : 392 serveur (+3), 1236 frontend (+6), 0 warning.

- **Balises NO SKANK / NO BASS / NAPPES (06/10/2026)** — 🏷️ trois nouvelles
  annotations de **plage** dans le champ d'édition (encadrement
  `<…>…</…>`, comme `<DRUMS ONLY>`) :
  * **`<NO SKANK>`** — coupe la pompe/**skank** du LEAD (canal 0) **et le canal
    ACCENT** (canal 4) sur la plage : l'harmonie, la basse et le rythme
    continuent. Un éventuel **RIFF** (`<RIFF>`, autre usage du canal lead) est
    **CONSERVÉ** — seule la pompe est coupée ;
  * **`<NO BASS>`** — coupe la **BASSE** (canal 2) sur la plage ;
  * **`<NAPPES>`** — force la piste **Nappes** (canal 3) à jouer un accord
    **TENU (legato)** sur la plage, avec un son de **violons** (String
    Ensemble 2, GM **48**, le défaut de l'app) ou **Pad 2 (warm)** (GM **89**)
    si la balise porte le mot `PAD` (`<NAPPES PAD>`). La piste est **créée**
    si elle est ABSENTE (elle sert alors muette, activée seulement sur sa
    plage). Les accords sont enchaînés par **conduite de voix**
    (`render::pad_voicing` : chaque note à l'octave la plus proche du
    voicing précédent, fenêtre C3…C6) — les **renversements** sont choisis
    pour que ça sonne lié. **Frontend** : la piste Nappes absente est aussi
    **créée dans le projet** (piste visible/éditable, ajoutée MUETTE).
  Implémentation : drapeaux `no_skank`/`no_bass`/`nappes` de `StructFlags`
  (annotations cumulables, indépendantes des coupures) ; la pompe lead est
  coupée dès la génération (`notes_lead`, pour préserver le RIFF) et l'Accent
  au **filtre final** mesure par mesure (les runs d'accords identiques sont
  donc coupés correctement) ; piste Nappes dans
  `render_cfg_from_req` (**programme violons/pad IMPOSÉ** selon la balise —
  piste remplacée ou créée muette) et côté
  frontend (`lib/nappesTrack.ts`). Catalogue et vocabulaire frontend mis à
  jour (panneau Annotations automatique). Tests : **389 serveur** (7 nouveaux :
  vocabulaire, drapeaux, mutes lead/basse/accent, RIFF conservé, piste Nappes
  forcée + **legato** même en piste piano, **instrument IMPOSÉ**, conduite de
  voix, + E2E API), 0 warning ; **1230 frontend** (dont `nappesTrack` + balises
  composées). Vérifié en réel sur :4000.

  🔧 **Correctif parsing (06/10, soir)** — les balises **composées** (`<NO SKANK>`,
  `<NAPPES PAD>`, `<DRUMS ONLY>`…) cassaient le **regroupement en capsules** et la
  segmentation du champ d'édition : deux regexs frontend n'acceptaient que des
  noms d'un SEUL mot (`[A-Za-z][A-Za-z0-9]*` → la ligne `<NO SKANK>` était comptée
  comme des accords). Corrigé par des helpers partagés (`types/chord.ts` :
  `hasTag` + `tagSegments`, noms QUELCONQUES `[^<>]+` — **espaces, underscore**
  **et tiret** admis) utilisés par `grilleGroups` (capsules) et `inputSegments`
  (édition), et `stripSectionTags` élargi. Le contrôle des commentaires passe
  AVANT les balises (ordre de `parseGrille`). Tests : 1230 frontend ; le serveur
  acceptait déjà les variantes (`annot_kind` tokenise espaces/underscore/tiret).

- **Apprentissage par SECTION (05/10/2026)** — 🎓 le moteur d'apprentissage
  prend désormais en compte les **balises** des morceaux (`<Intro>`, `<Couplet>`,
  `<Refrain>`, `<PreIntro>`, `<Interlude>`…), qui portent la **dynamique**
  (une intro ne se joue pas comme un refrain). Concrètement :
  * `chordtheory::parse_grille_sections` rend, en plus des accords, les
    **plages** de chaque balise (temps début/fin) ; les annotations
    (`<DRUMS ONLY>`, `<BREAK>`, `<SHOT>`…) ne sont pas des sections ;
  * le profil appris gagne `StyleModel.sections` : un **modèle par type de
    section** (mesures cumulées + canaux percussion/mélodiques), à côté du
    modèle global ;
  * le **générateur** résout la section de chaque mesure
    (`render::section_name_at`) et donne **priorité au modèle de section**
    (batterie, percussions et pistes mélodiques) ; hors balise → modèle global ;
  * `/rules-report` liste les sections apprises (texte + JSON).
  Preuve : corpus d'Eric (12 fichiers) → 8 sections (binaire) / 10 (ternaire),
  dont `Intro` (4 fichiers) ; rendu d'un morceau `<Intro>`→`<Couplet>` : la
  batterie **change** quand le profil est actif. Profil inactif = **aucune
  dérive** (11 golden snapshots conformes). Tests : 380 serveur, 0 warning.

- **Refacto interne (24/09/2026)** — 🧹 **SOURCE UNIQUE des helpers partagés** :
  nouveau module **`util.rs`** (`epoch_ms`, `write_vlq`, `next_temp_tag`,
  `content_type`, `sanitize_name_or`, `secure_path_name_or`) qui absorbe six
  fonctions **copiées-collées** entre modules (`main`/`metro` pour `epoch_ms`,
  `render`/`midi_export` pour `write_vlq`, `render`/`engine` pour le tag de
  rendu, `kits`/`pads` pour le Content-Type, `grilles`/`presets` pour la
  sanitisation de nom). Le compteur de tag temporaire est désormais **global**
  (unicité garantie entre tous les types de travaux). **Aucun changement de
  comportement** (329 tests verts, 0 warning). Tests : +6 (329 au total).
  🔗 **Suite du même audit (24/09, plus tard dans la journée)** — toujours sans
  changement de comportement (11 golden snapshots / 2 847 notes **inchangés**,
  eval musicale 22/22) :
  * **builder `RenderCfg`** + `render_cfg_from_req` : **un seul** mapping
    `PlayReq → RenderCfg` (test garde-fou par sérialisation JSON : tout champ
    oublié fait échouer le test) ;
  * **constructeurs `CustomNote::note/drums/plaque`** : les 33 littéraux et
    8 boucles de plaqué remplacés (5 champs numériques du même type — une
    inversion ne compile plus) ;
  * **constructeurs `TrackCfg::melodic/drums`** + setters chaînables
    (`.mute`, `.percus`, `.bank`, `.fx`) : **14 littéraux** remplacés (rendu par
    défaut, repli API directe, mapping du payload, moteur WAV, tests) ;
  * **découpage de `generate_notes`** : 1 160 → **283 lignes**, une fonction par
    famille de piste (`notes_lead`, `notes_riff`, `notes_par_temps`,
    `notes_gimic`, `notes_stab`, `notes_basse`, `notes_nappes`, `notes_drums`,
    `notes_percus`, `filtrer_breaks`, `pickup_break`).
  * **découpage de `main.rs` (TERMINÉ)** : `AppState` sort dans **`state.rs`**, les
    types de requête partagés dans **`types.rs`**, et les 67 routes sont réparties
    dans **`routes/`** (un module par domaine : `play`, `render`, `kits`, `audio`,
    `live`, `mpe`, `metro`, `misc`). **`main.rs` : 6 327 → 3 024 lignes** ; il garde
    la table de routage, le pont requête → moteur (`render_inputs`,
    `render_cfg_from_req`, `apply_session_seed`, `build_all_notes`, `filter_excluded`)
    et les helpers MIDI.
  * Compteur de tests : **336** (330 → 336 selon les commits ; `AGENTS.md` et
    ce README font foi à chaque livraison).

- **v2.19.0 (19/09/2026)** — 🎛️ **CANAL MIDI PAR PISTE** (côté frontend : sélecteur des
  16 canaux sous le nom de chaque colonne du mixeur, la piste ENTIÈRE déménage avec ses
  notes + resynchronisation du moteur ; canal 1 réservé à la Percus ; canal 10 étiqueté
  percussion). Côté serveur : **version alignée sur la release** (`Cargo.toml` 0.1.0 →
  2.19.0) et **référence du frontend embarqué** mise à jour (`frontend_dist`).
- **v2.18.6 (18/09/2026)** — 🎸 **HUMANISATION DU RIFF** (demande Eric : « ça manque
  d'humanisation ») : `ReggaeVars.riff_human` (0..=100, défaut 70 — curseur
  côté frontend) appliqué par `riff::expand` : feel de phrase (±5 % de temps),
  jitter temporel par note (≈ ±25 ms à 120 BPM), nuance de phrase
  (crescendo/decrescendo/vague) + jitter de vélocité (±14), articulation
  (durées ×0,7-1,3, bornées à l'attaque suivante : aucun chevauchement),
  respiration (un pas non accentué peut être allégé, jamais le premier) et
  ornements (appoggiature du degré inférieur avant un pas accentué). Tout est
  dérivé de `hseed` (mix du seed d'hôte et de l'index de phrase) → STABLE :
  le Live rejoue exactement le rendu du Navig. `human = 0` = grille exacte.
  Tests : +2 (309 au total).

- **v2.18.5 (18/09/2026)** — 🎼 **PHRASES DE RIFF ENRICHIES** (demande Eric : les 5
  axes) — nouveau module **`riff.rs`** : banque de **24 phrases catégorisées**
  (arpège, pédale, syncope, question-réponse, montée, allégée, doubles-croches,
  triolets) de **1, 2 ou 4 mesures**, `pick()` (tirage déterministe par PHRASE +
  octave) et `expand()` (groove, accents, durées bornées).
  ① Rythmes variés (16es en binaire, triolets en ternaire, syncopes) ;
  ② tirage par phrase ; ③ accents/crescendo + octave de phrase + **approche**
  diatonique (chromatique sans tonalité) avant l'accord suivant ; ④ contexte :
  FILL/respiration → allégée, fin de phrase/plage/section → montée ;
  ⑤ `riff_pool` **aligné sur le voicing regroupé** (indices = degrés à partir de
  la fondamentale, gamme sur 2 octaves). Le riff se transpose **mesure par
  mesure** (chaque mesure de la phrase puise dans SON accord). Tests : +18
  (307 au total, dont 10 dédiés au module).

- **v2.18.4 (18/09/2026)** — 🥁 **GIMIC & RIFF suivent le GROOVE du contexte**
  (demande Eric) : `gimic_figure(bass, chord, bar_beats, variant, binaire)` —
  les positions restent en fractions de mesure, mais en **ternaire**
  (`binaire = false`) leurs contretemps sont **swingués** sur le 3ᵉ triolet
  (`swing_pos`) ; en **binaire**, croches droites. Le **RIFF** applique la même
  règle à sa 2ᵉ croche de chaque temps (`swing(0.5, binaire)`). Cellules,
  hauteurs et variantes par mesure inchangées. Tests : +1 (295 au total,
  `gimic_et_riff_respectent_le_groove`).

- **v2.18.3 (18/09/2026)** — 🎹 **VOICING REGROUPÉ des accords plaqués** (demande
  Eric) : les notes d'un accord plaqué (Lead/pompe, Nappes/comping, Accent,
  appuis, Stab) restent GROUPÉES dans le registre médian — fondamentale dans la
  fenêtre `[G3 … F#4]` (MIDI 55-66, une seule octave possible par fondamentale),
  ambitus borné à une 9e M (14 demi-tons). Empilement par DEGRÉS conservé tant
  que l'ambitus tient (CM7 = C-E-G-B, m9 = D-F-A-C-E), sinon **re-empilement
  COMPACT** (renversement : le B13 passe d'un ambitus de 21 — 13e à G#5 — à 10 :
  B-C#-D#-F#-G#-A). Calculé à CHAQUE accord (`render::voicing_regroupe`),
  l'ordre des degrés est préservé dans la sortie (GIMIC garde sa sémantique) ;
  la basse n'est jamais concernée, le skank REGGAE garde son registre grave
  historique (−12). Tests : +3 (294 au total).

- **v2.16.0 (15/09/2026)** — 🎼 **TONALITÉ → GÉNÉRATEUR** (assistant d'harmonie,
  Eric 15/09/2026) : nouveau champ `tonality` (`{ tonic: 0-11, minor }`) dans
  `PlayReq` → `RenderCfg.tonality` (`None` = comportement historique, aucune
  régression). Le générateur en tire des figures DIATONIQUES : le **motif de
  RIFF** puise dans les **degrés de la gamme** (`riff_pool` + deux jeux de
  cellules majeures/mineures), et chaque mesure de **BREAK** reçoit une
  **approche diatonique** sur le dernier demi-temps (`Tonality::step_below`),
  menant à l'accord qui suit — ajoutée APRÈS le filtre final des mélodiques
  (le BREAK coupe les mélodiques). Tests : +4 (281 au total).
- **v2.15.0 (15/09/2026)** — 🎼 **EXPORT MIDI** : nouveau module `midi_export.rs` +
  route `POST /export-midi` (même body que `/render-wav`) → fichier `.mid`.
  **SMF format 1** multi-pistes : une MTrk PAR PISTE DU PROJET, **nommée**
  (meta 0x03, libellés transmis par le frontend), tempo + signature dans une
  piste conducteur, programme (hors canal 9) et CC7 volume par piste — les
  percussions sont écrites sur le **canal 9**. `midi_channel` → export d'UNE
  piste (format 0) ; `include_muted` → inclure les pistes muettes. Le seed de
  session est réutilisé : le MIDI exporté = la lecture courante. Le libellé de
  piste (`label`) est désormais accepté dans `MidiTrackCfg`. Tests : +10
  (276 au total).
- **v2.14.0 (15/09/2026)** — 🎛 **PRESETS DE SESSION** : nouveau module
  `presets.rs` + routes `GET /presets` (liste LÉGÈRE : nom, date, badges
  `pattern`/`groove`/`tracks`/`kits`), `GET/POST/DELETE /presets/<nom>` — fichiers
  JSON dans `~/ChordZIC/presets/` (nom sanitisé, aucun path traversal ; même
  logique que `grilles.rs`/`kits.rs`). Un preset mémorise la SESSION (kit de
  batterie PAR PISTE, instruments, pattern, groove, walking, signature,
  variabilité reggae, FX, volume) — le contenu du morceau (grille, notes) reste
  au projet. Tests : +5 (266 au total).
- **v2.13.0 (15/09/2026)** — 🥁 **KITS MULTIPLES par piste** : `RenderCfg`/`PlayReq`
  acceptent `kits` (canal → nom) ; `render-tracks` rend CHAQUE piste de percussion
  avec SON kit (sinon le kit global `kit`, historique). · 📑 Route
  **`POST /kit/<nom>/duplicate`** (copie RÉELLE du dossier : mapping + échantillons,
  refuse d'écraser). · 🥁 **Drums reggae binaire enrichis** : contour dynamique
  (accents temps 2 & 4) + ornements de charley en **16es** (`ReggaeVars.hh16_rate`). · 🎸
  **Annotation `** WB` / `<WB>…</WB>`** : **walking bass LOCALISÉ** (`AnnotKind::Wb` →
  `StructFlags.wb`) — la ligne de walking est activée sur la (les) mesure(s)
  concernée(s) même si le walking global est OFF (décision prise PAR RUN d'accords).

- **v2.12.0 (14/09/2026)** — 🥁 **Kit de batterie perso** : les échantillons
  importés côté frontend sont **MIXÉS aux rendus** WAV (section, bounce) + 🔎
  diagnostic du sampler. · 🎹 **Annotation `** GIMIC`** : figure de piano calée
  sur l'accord contextuel (plusieurs figures, octaves variées). · 🎸 **Groove
  ternaire/binaire étendu à TOUS les styles** (rock/pop/bossa/onedrop : pompe
  lead + charley swingué) et **rythmes lead/accent PAR STYLE**. · 🎼 **Annotations
  de structure réellement transmises** à la génération (le frontend construisait
  une grille sans `structure`). · 🎛️ **Variabilités reggae** paramétrables
  (`reggae.rs` + `GET /reggae-vars`). · 🔁 **La boucle couvre R** (silence de fin
  si R dépasse la dernière note). *(v2.10.0 et v2.11.0 étaient essentiellement
  frontend : capsules, vue unique.)*

- **v2.9.3 (01/09/2026)** — 🐛 Fix « Load charge … dans le champ texte » : la
  liste légère n'expose plus le champ `input` (renommé `inputPreview`, tronqué
  à 120 chars + « … ») — le frontend charge TOUJOURS le document complet via
  `GET /grilles/:name` au clic (entrée légère détectée par `isLightEntry`).
  🧪 Tests lecture audio : toutes les pistes jouent (render-notes + rendu WAV
  complet, canal drums ≠ 9 redirigé vers 9 dans les SMF custom et fmt0).

- **v2.8.10 (27/08/2026)** — 🎹 **Pompe Lead REGGAE transposée une octave
  plus bas** (binaire ET ternaire, demande Eric) : le skank descend dans le
  registre grave, près de la basse. Les autres styles (rock…) gardent
  l'octave d'origine. Notes déjà basses (< A1) non transposées.
- **v2.8.9 (27/08/2026)** — 🕸️ **Pré-écoute GraphChord** (frontend, aucun
  changement de code serveur) : la route `/play` sert la pré-écoute du
  graphe d'accords — `seq` avec **4 MESURES du même accord** (4 × 4 temps,
  ex: `[{"notes":["C4","E4","G4"],"beats":4}] × 4`) + `loop_enabled:
  true` = boucle [0, 16[ avec toute l'instrumentation dans le style courant
  (groove, signature, walking, pistes) ; `/stop` coupe la boucle quand le
  survol se termine ou au rollDown.
- **v2.8.8 (25/08/2026)** — 🎯 MODE LIVE = MÊME MOTEUR QUE LE NAVIG (Eric :
« on dirait que le moteur de rendu n'est pas le même » — il avait raison) :
la route /play (mode Live) utilisait `play_seq`, une ré-implémentation temps
réel de la génération qui divergeait. Elle utilise désormais
`midi_play_custom` (le scheduler µs-précis de /navig-play-midi) avec les
notes de `generate_notes` — le MÊME moteur que render-wav : mêmes notes,
même timing, mêmes instruments. `play_seq` SUPPRIMÉ (~600 lignes, avec
drum_hit/setup_tracks/notes_from_vec et les constantes drums mortes). /stop
invalide aussi midi_play_custom. Clic serveur en /play seulement si
demandé (click_in_render/click_separate — comportement play_seq conservé).
Le pianiste continue de passer par live_input (thru/écho, indépendant).
180 tests, 0 warning.
- **v2.8.7 (25/08/2026)** — 🎯 MODE LIVE ≡ MODE NAVIG (Eric : « différence
énorme entre les deux ») :
  • **Seed de SESSION** : le pré-remplissage (render-notes) tire le seed
    musical EFFECTIF, le STOCKE côté serveur et le renvoie dans sa réponse ;
    render-wav / render-tracks / navig-play / /play le RÉUTILISENT quand la
    requête n'en fournit pas → le mode Live joue EXACTEMENT ce que le mode
    Navig affiche (PianoRoll) et entend (WAV), au lieu d'un groove aléatoire
    différent à chaque lecture. Un nouveau pré-remplissage (changement de
    réglage) relance la variété (fresh).
  • **Résolution live 1/12 de temps** (au lieu de 1/4) : la pompe lead
    reggae (2/3), les ghost notes (1/3 avant la noire), les pickups du
    piano et les coups de drums en triolets sont joués à mieux que 1/24 de
    temps près (~20 ms à 120 BPM) — le live ne « cavale » plus (erreur
    max ±1/8 avant, ~62 ms). Lead on_at=8/off_at=0 (ternaire) ou 6/9
    (binaire) ; accent %24==12.
  • `render-notes` renvoie `seed` (le seed effectif) — vérifiable par le
    frontend et les tests. 180 tests.
- **v2.8.6 (25/08/2026)** — 🎸 LA BASSE est branchée sur le générateur-hôte
(comme la drums et le piano — le trio joue ENSEMBLE) : pendant un FILL elle
se pose (note du temps 1 tenue sur la mesure entière, pendant la descente
de toms de la drums et la respiration du piano), sur un BREATH elle
s'allège (temps 1 et 3 seulement), en début de phrase elle attaque franche
au temps 1 (vélocité +15). Ghost notes désactivées pendant fill/breath.
Render et live partagent les mêmes événements (host_ev par mesure
courante). Vérifié en réel : fill → basse posée + toms + piano absent.
179 tests.
- **v2.8.5 (25/08/2026)** — 🎷 JAZZ BINAIRE + AUTO-BASCULE > 180 BPM : le
jazz (comme le reggae) se joue aussi en CROCHES — ride sur les 4 temps
(positions paires) + ornements sur contretemps, snare comping sur
contretemps impairs {1,3,5,7}, HH pédale 2&4, kick bombs + crash en tête
de phrase (mes 2), fills de toms / breath coordonnés par le
générateur-hôte. `jazz_hits(seed, host, mes, binaire)` dispatch
ternaire/binaire. Frontend : quand pattern jazz ET tempo > 180, le groove
EFFECTIF passe automatiquement en binaire (badge ⚡ sur le toggle, le
choix utilisateur reste persisté). 178 tests.
- **v2.8.4 (25/08/2026)** — 🔀 GROOVE BINAIRE / TERNAIRE (toggle frontend,
reggae) : la décomposition du reggae (faite en triolets de croches) existe
aussi en CROCHES pour les pistes Pompe/Lead, Drums et Bass — l'Accent 2&4
ne change pas. Le toggle (♪ Ternaire / ♫ Binaire) déclenche une
régénération complète comme un changement de tempo ; persisté dans les
grilles. Serveur : `groove` dans PlayReq/Cfg/RenderCfg/Live, `reggae_hits`
binaire (drop au temps 3 = pos 4, charley en croches, ghost snare sur
contretemps impairs), `reggae_bass_rythme` binaire, pompe lead au
contretemps, GHOST notes de walking binaires (1 croche avant la noire).
176 tests. Le jazz binaire (> 180 BPM) suivra.
- **v2.8.3 (25/08/2026)** — 🎼 GÉNÉRATEUR-HÔTE (host.rs) : les générateurs
ne tirent plus leurs choix indépendamment sur le seed global — un seed
STABLE (`mix64` du seed d'origine, jamais muté par la walking) produit des
ÉVÉNEMENTS de phrase identiques pour tous les instruments, en render comme
en live : début/fin de phrase (cycle de 8 mesures), mesures de FILL (~25 %
sur m 3/6), mesures « breath » (~50 % sur m 4/5). La drums y répond
(fill de toms jazz à la place du comping, charley dense/allégée reggae,
HH ouverte garantie en fin de phrase) et le PIANO RESPIRE pendant les
fills (aucun plaqué) tout en marquant les débuts de phrase (plaqué au
temps 1 garanti). 180 tests.
- **v2.8.2 (25/08/2026)** — 🥁 Drums JAZZ/REGGAE : le JEU varie avec le
seed (plus seulement la vélocité). `jazz_hits`/`reggae_hits` (patterns.rs)
génèrent les coups mesure par mesure — le SOCLE du style reste fixe
(jazz : ride 59 sur les 4 temps + HH pédale 2&4 ; reggae : one-drop
KICK+RIM+HH au temps 3), mais la RYTHMIQUE joue : charley reggae (5
variantes : base, 2e triolet fort, allégée, dense, ghost t1 — inspirées de
MyBeautyFull_123.json), ornements de ride jazz (triolets, allégé), snare
comping jazz 0-4 coups sur contretemps (ghost 44 dominants, accents
60-92), crash + kick bombs en tête de phrase de 8 mesures, toms/HH
ouverte en fills (WalkingBassline.json). **Percussions discrètes reggae** :
ghost snare vel 24-39 sur contretemps (plus denses en 2e moitié de cycle),
HH pédale/ouverte, ride-bell 53, china 52, splash 55, doubles kicks,
crash en tête de cycle. En LIVE, la mesure du cycle suit la mesure
COURANTE (cur_beat) : un accord long (Fm7x8) fait progresser le pattern
(corrigé au passage). 166 tests.
- **v2.8.1 (25/08/2026)** — ⏱️ Toutes les conversions beats → secondes sur
la grille EFFECTIVE (`floor(60e6/tempo)` µs/noire — le tempo MIDI réel du
rendu FluidSynth) au lieu de 60/tempo flottant : durée du WAV, locators
[L, R[, start_at, clic MIDI, rendu externe → la durée du morceau est un
multiple exact de la mesure effective, la fin tombe sur une frontière de
mesure et le wrap ne décale plus la boucle sample.
- **v2.8.0 (24-25/08/2026)** — 🎸 Groove & comping, fidèle aux grilles de
référence de l'utilisateur (`~/Téléchargements/WalkingBassline.json`,
`~/Téléchargements/R.json`) :
  • Ghost notes de walking bass (très courte et grave, 1 triolet de croche
    avant une noire, une mesure sur deux, jamais la 1re d'un run ; la note
    précédente est lâchée plus tôt : durée 2/3 = noire − 1 triolet).
  • Comping piano (piste Nappes en GM 0) : accords plaqués façon jazz — 70 %
    temps 1, sinon autre temps, 3e triolet ou PICKUP (1 triolet avant le
    temps 1, sec ou maintenu 4/3) ; durées SEC (0,5) ou MAINTENUES (1,5) ;
    espacement min 2 temps ; pas de plaqué en 2e partie avant changement
    d'accord ; accords < 2 temps → plaqué simple au temps 1.
  • 🥁 Pattern JAZZ refait (8 mesures, triolets, ride 59/51, snare comping,
    pedal HH, kick bombs — vélocités/durées de WalkingBassline.json).
  • 🥁 Pattern REGGAE refait (8 mesures, one-drop : HH temps + 3e triolets,
    KICK+RIM+HH sur le temps 3, variantes pedal HH/HH ouverte/crash/ride-bell
    — R.json).
  • 🎸 Basse REGGAE : les NOTES viennent de la ligne de walking (accord
    complet + approches diatoniques), jouées selon le RYTHME de R.json
    (positions en triolets tirées par seed, temps 3 toujours joué, durées
    legato 1 temps sur le drop — cymbales + grosse caisse —, enchaînées sans
    chevauchement).
  • 🎹 Pompe LEAD reggae sur le 3e triolet (t + 2/3, durée 1/12) au lieu du
    contretemps 1/2.
  • 🎲 Seed musical ALEATOIRE par rendu/lecture (walking, ghost, comping,
    drums humanisés ±8/±1/48, basse reggae) — champ `seed` (Option) dans la
    requête pour un rendu déterministe. Rendu Audio et lecture MIDI
    partagent les mêmes règles. Fix live : le note-off de la ghost ne coupe
    plus la noire suivante quand ils partagent le pitch.
- **v2.7.6 (23/08/2026)** — 🗄️ `GET /grilles` en liste légère (métadonnées +
début de grille, sans les pianoNotes/tracks) + nouveau `GET /grilles/:name`
(contenu complet) — le Load n'envoie plus des Mo de notes à chaque ouverture
de la liste. Nettoyage : suppression du code mort (`set_preset`/`Cmd::SetPreset`,
`LiveSource::from_str` hors tests, `Engine::label`), modules de test `render.rs`
mis sous `#[cfg(test)]`, 0 warning de compilation.
- **v2.7.5 (23/08/2026)** — 🐛 Repeat [L, R[ : le thread de lecture MIDI serveur
  bouclait déjà l'intervalle correctement (tests réels start_at avec L/R) —
  le correctif de cohérence (1er passage tronqué à R) était côté lecture Audio.
- **v2.7.4 (23/08/2026)** — 🎵 Walking bass enrichi : accord complet passé à la
  ligne (tierce/quinte/septième/neuvième), `detect_key` (tonalité par score des
  24 gammes), approches diatoniques, tierce/septième placées sous la fondamentale,
  runs sur accords multipliés (xN) avec ligne continue ; `/live-input` renvoie
  `device: null` sans clavier (le serveur ne s'écoute plus lui-même) ; CC120/123
  reçus vidés de `active`.

- **v2.7.3 (21/08/2026)** — 🎸 Moteur live multi-source (thru / Surge XT → audio
  USB → haut-parleurs du Roland / FluidSynth) + rendu par piste (SFZ, presets
  Surge .fxp, SoundFonts .sf2/.sf3, plugins VST3) + anti-saturation (normalisation
  RMS bornée par la crête, marge −2 dBFS, gain live −2 dB) + rendu VST3 isolé en
  sous-processus + `/drum-map` + garde-fou sample rate 44,1 kHz.
  **Frontend embarqué** : badge 🎛️ du son du Roland sur le LivePiano (Live et
  Navig — le pianiste change de son directement), feedback ⏳/⚠️ du chargement
  du moteur live, PianoRoll modal plein écran (fit-to-height).
  **🐛 Fix deadlock** : ordre des verrous `echo → mpe` uniformisé (le callback
  MIDI IN + ticker LFO prenaient l'inverse de `/mpe-state` et `/mpe-reset` →
  le thread MIDI IN se figeait, LivePiano mort avec backend OK) + callback
  MIDI IN sans aucun `unwrap()` (un verrou empoisonné ne le tue plus).
- **v2.7.2 (20/08/2026)** — 📱 Frontend embarqué : mode tactile (inhibition
  des réactions navigateur/OS sur écran tactile : appui long = clic droit,
  double-tap = zoom, sélection au glissé).
- **v2.7.1 (20/08/2026)** — 🐛 Frontend embarqué : fix notes coincées en jeu
  rapide (file FIFO sur `POST /piano-note` — ordre note-on/note-off garanti).

---

## Développement

**Eric BRUNEAU** — vibe coding Deepseek (legoeland)
