# chords-server-rs — backend de chordZIC V2

Moteur musical et API HTTP de chordZIC : génération d'arrangements
(reggae, jazz, salsa), rendu WAV, sortie MIDI temps réel, enregistrement,
kits de batterie, persistance des grilles et apprentissage par corpus.

**Version 2.20.0** · 439 tests Rust · CI GitHub Actions

En mode **standalone**, le binaire embarque le frontend React complet : un
seul exécutable sert l'application et l'API sur `:4000`.

---

## Sommaire

1. [Démarrage](#1-démarrage)
2. [API](#2-api)
3. [Moteur musical](#3-moteur-musical)
4. [Modules sources](#4-modules-sources)
5. [Tests et vérification](#5-tests-et-vérification)
6. [Dépannage](#6-dépannage)
7. [Développement](#7-développement)
8. [Historique des versions](#8-historique-des-versions)

---

## 1. Démarrage

### Compilation

```bash
# développement (sert static/index.html sur /)
cargo run

# binaire standalone avec le frontend React embarqué (recommandé)
cargo build --release --features standalone
```

> ⚠️ **`--features standalone` est obligatoire** pour servir le frontend
> React. Sans la feature, le serveur sert l'ancien `index.html` statique.

### `frontend_dist/` — indispensable au mode standalone

Le bundle est **embarqué dans le binaire** (rust-embed). L'ordre compte :

```bash
# 1. construire le frontend
cd ~/Dev/chord-frontend && npm run build

# 2. copier le bundle (artefact NON versionné)
rm -rf <server-rs>/frontend_dist
cp -r dist <server-rs>/frontend_dist

# 3. recompiler le binaire
cd <server-rs>
PATH="$HOME/.cargo/bin:$PATH" cargo build --release --features standalone
```

`cp -r` seul ne suffit jamais : il faut **recompiler** pour que le nouveau
bundle soit embarqué.

### Lancement

```bash
./target/release/chords-server-rs     # http://localhost:4000
```

Le wrapper `chordj` lance l'ensemble (FluidSynth + serveur) et gère le port
MIDI de sortie (`chordj midi-port <index|auto>`).

### Vérifier que le bon build est servi

```bash
curl -s localhost:4000/ | grep -oE 'assets/index-[^"]*\.js'
grep -oE 'assets/index-[^"]*\.js' ~/Dev/chord-frontend/dist/index.html
# les deux hash doivent être identiques, et / doit répondre 200
```

---

## 2. API

Toutes les routes sont en JSON sauf mention contraire. Base :
`http://localhost:4000`.

### Parcours essentiel

| Méthode | Route | Description |
|---|---|---|
| POST | `/play` | Génère et joue une séquence d'accords (`seq`/`sequence`, ChordEv). Sert aussi la pré-écoute GraphChord (une ronde + `loop_enabled: true`). |
| POST | `/stop` | Arrête la lecture. |
| POST | `/render-wav` | Rendu WAV du morceau (grille et/ou notes personnalisées, `tonality`, `seed`). |
| POST | `/save` | Sauvegarde une grille. |
| GET | `/grilles` · GET/DELETE `/grilles/:name` | Liste légère (métadonnées) ; document complet ; suppression. |
| POST | `/export-midi` | Export MIDI (même body que `/render-wav`) → SMF format 1, une piste par piste du projet. |

### Lecture et rendu

| Méthode | Route | Description |
|---|---|---|
| POST | `/config` | Paramètres en temps réel (tempo, volumes, A=432 Hz…). |
| POST | `/note` | Note MIDI immédiate (canal, note, vélocité, durée). |
| POST | `/render-external` | Rendu via le périphérique MIDI, enregistré en temps réel. |
| POST | `/render-tracks` | Bounce WAV par piste. |
| POST | `/render-notes` | Notes isolées (pré-remplissage Piano Roll). |
| GET | `/rendered/:file` | Fichier de rendu généré. |
| POST | `/tts` | Synthèse vocale Piper (proxy, renvoie un WAV). |

### Live, MIDI et enregistrement

| Méthode | Route | Description |
|---|---|---|
| GET | `/live-input` | Notes tenues sur le clavier (ordre d'arrivée conservé). |
| POST | `/live-input-link` | État du lien d'entrée live (`connected`). |
| POST | `/live-echo` | Écho MIDI + program change de la piste sélectionnée, sustain CC64. |
| GET/POST | `/live-instrument` | Moteur live : `thru` / `vst3` (Surge XT) / `fluid` (FluidSynth). |
| GET/POST | `/live-vst3` | État/contrôle du sous-moteur VST3 (compatibilité). |
| POST | `/piano-note` | LivePiano cliquable : note-on/off vers le périphérique. |
| GET/POST | `/midi-ports` · `/midi-port` | Ports MIDI de sortie et sélection. |
| POST | `/rec-midi` · GET `/rec-midi-state` | Enregistrement MIDI horodaté (ordre d'appui, repiquage ignoré). |
| GET/POST | `/mpe` · `/mpe-state` · POST `/mpe-reset` | Expression MPE (Seaboard) : état, réinitialisation. |

### Métronome

| Méthode | Route | Description |
|---|---|---|
| GET/POST | `/click` | Configuration et état du métronome. |
| POST | `/navig-click-start` · `/navig-click-stop` | Métronome en mode navigation. |
| POST | `/navig-play` · GET `/navig-last-wav` | Lecture navigation (double canaux) et dernier WAV (main + clic). |
| POST | `/navig-play-midi` · `/navig-stop-midi` | Lecture MIDI de toutes les pistes (`exclude_channel` pour le play-along). |
| GET/POST | `/metro-state` · `/metro-start` · `/metro-stop` | Métronome de prise : `bpm`, `signature`, `visual`, `sink`, `volume`, `start_epoch_ms`, `rec`, `dry_run`. |
| GET | `/metro-sync` | Écart mesuré entre l'heure demandée et le premier clic. |
| GET | `/metro-devices` | Sinks PipeWire disponibles. |
| POST | `/metro-calibrate` | Calibration acoustique du décalage de sortie. |

### Audio, samples, pads et kits

| Méthode | Route | Description |
|---|---|---|
| GET/POST | `/audio-devices` · `/audio-device` | Périphériques audio. |
| POST | `/audio-upload` | Upload d'une prise WAV brute (256 Mo max) → `~/ChordZIC/audio/`. |
| GET | `/audio-files` · `/audio-file/:name` | Liste et service des prises (anti-traversal). |
| GET/POST | `/audio-in-latency` | Compensation de latence d'entrée (0-500 ms). |
| GET | `/samples-list` · `/sample-file/:name` | Boucles WAV disponibles. |
| GET | `/pad-samples` | Samples du Push 3. |
| POST | `/pad-trigger` · `/pad-stop` | Déclenche un sample de pad (`file`, `volume`, `loop`) / arrête. |
| GET/POST/DELETE | `/kits` · `/kit/:name` · `/kit/:name/duplicate` | Kits de batterie perso (mapping note → fichier). |
| POST/DELETE | `/kit/:name/sample/:file` · GET `/kit-file/:kit/:file` | Ajout/suppression d'un échantillon ; service du fichier. |
| GET | `/drum-map` | Mapping des percussions du kit. |

### Persistance, presets et télémétrie

| Méthode | Route | Description |
|---|---|---|
| GET | `/presets` · GET/POST/DELETE `/presets/:name` | Presets de session (kit par piste, instruments, pattern, groove, walking, variabilité, FX) dans `~/ChordZIC/presets/`. |
| GET/POST/DELETE | `/telemetry` | Télémétrie d'usage **locale** : compteurs agrégés `{kind,id}`. Stockage `~/ChordZIC/telemetry/usage.json`. Aucune donnée ne quitte la machine. |

### Styles et apprentissage

| Méthode | Route | Description |
|---|---|---|
| GET | `/reggae-vars` · `/salsa-vars` · `/jazz-vars` | Catalogues de variabilité par style (paramètres, bornes, presets). |
| GET | `/annotations` | Catalogue des annotations reconnues (autocomplétion de l'éditeur). |
| GET | `/corpus` · `/corpus/:name` | Corpus d'exemples d'apprentissage. |
| POST | `/learn` | Ingère le corpus et produit le profil de règles. |
| POST | `/rules-influence` | Influence du profil (`auto`, `influence` 0-100, `full_measures`). |

---

## 3. Moteur musical

### Pistes MIDI par défaut

| Index | Canal | Label | Program par défaut |
|---|---|---|---|
| 0 | 0 | Lead | 51 (Synth Strings) |
| 1 | 1 | Percus | 0 (kit drums, piste générée — canal non 9 redirigé vers 9) |
| 2 | 2 | Bass | 33 (Acoustic Bass) |
| 3 | 3 | Nappes | 48 (String Ensemble) |
| 4 | 4 | Accent | 2 (Bright Acoustic Piano) |
| 5 | 9 | Drums | 1 (Standard Kit) |

### Génération

- **Reggae / jazz / salsa** : patterns dédiés, walking jazz, comping piano,
  montuno salsa, ghost notes, fills coordonnés par le générateur-hôte.
- **Générateur-hôte** (`host.rs`) : événements de phrase (début/fin, fill,
  breath) par mesure, déterministes via `seed`, partagés par les instruments.
- **Seed** : chaque rendu varie ; un `seed` explicite rend le rendu déterministe.
- **Tonalité** (`tonality: { tonic, minor }`) : figures diatoniques, RIFF puisant
  dans la gamme, approche de BREAK.
- **Annotations** : styles locaux (`<REGGAE>`, `<JAZZ>`, `<SALSA>`), sections
  (`<Intro>`, `<Couplet>`…), mutes/isolations (`CUT LEAD`, `BASS ONLY`),
  réactivations (`LEAD ON`), transposition locale (`** Transpo +4`), dynamique
  (`DOUX`, `FORT`, `CRESC`, `DIM`). Parseur combinatoire, catalogue exposé par
  `/annotations`.

### Rendu

- **FluidSynth** (SoundFont), **SFZ** (sfizz_render), **VST3** (Surge XT),
  **SF2** par piste.
- Normalisation RMS bornée par la crête : jamais de clipping, dynamique
  préservée.
- **Silences réels** : `4:_` coupe tout mais le timing avance.

---

## 4. Modules sources

| Module | Rôle |
|---|---|
| `main.rs` | Serveur Axum, routes, orchestration, proxy TTS. |
| `midi.rs` | Sortie MIDI (midir), FluidSynth. |
| `live_input.rs` | Clavier (notes tenues, ordre d'arrivée), écho MIDI, sustain, program change, RecSession. |
| `live_instrument.rs` | Moteur live thru / VST3 Surge XT / FluidSynth ; presets et SoundFonts. |
| `engine.rs` | Rendus hors-ligne : FluidSynth, SFZ, VST3, SF2 ; normalisation. |
| `host.rs` | Générateur-hôte : événements de phrase par mesure, déterministes. |
| `patterns.rs` | Batteries jazz/reggae par seed (socle fixe + variations). |
| `walking.rs` | Walking bass. |
| `render.rs` · `external_render.rs` | Rendu WAV hors-ligne ; rendu via périphérique MIDI. |
| `samples.rs` · `kits.rs` | Boucles ; kits de batterie perso (upload, mapping). |
| `reggae.rs` | Variabilités reggae paramétrables. |
| `click.rs` · `dsp.rs` | Métronome ; traitement audio. |
| `grilles.rs` · `presets.rs` | Persistance des grilles et des presets. |
| `midi_export.rs` | Export SMF format 1 (piste par piste) et format 0. |
| `learn.rs` · `chordtheory.rs` | Apprentissage par style/canal/section ; parseur d'accords serveur. |
| `routes/` | Handlers HTTP par domaine (metro, kits, learn, audio…). |

---

## 5. Tests et vérification

```bash
cargo test --release
```

**439 tests** : parseur d'accords, générateur-hôte, patterns drums (jazz/reggae
ternaires et binaires), ghost notes, humanisation, walking bass, comping,
pompe lead, appuis, seed musical, ticks SMF, entrée live, écho MIDI, program
change, enregistrement MIDI, TTS (serveur Piper factice), presets Surge,
SoundFonts, normalisation anti-saturation, cycle de vie des grilles.

Un **snapshot doré** protège les annotations reggae : toute dérive est refusée
par `scripts/verify.sh`, comme tout warning de compilation.

**CI** : GitHub Actions rejoue `scripts/verify.sh` sur chaque push `main` et
chaque PR.

---

## 6. Dépannage

| Symptôme | Cause probable | Remède |
|---|---|---|
| `:4000` occupé, unité `failed`, `AddrInUse` | un ancien processus tient le port (`KillMode=none`) | `ss -ltnp \| grep :4000`, `kill <pid>`, puis relancer |
| Page = ancien `index.html` | binaire compilé sans `--features standalone` | recompiler avec la feature |
| Frontend inchangé après un build | `frontend_dist` non copié ou binaire non recompilé | refaire §1 dans l'ordre |
| Pas de son | FluidSynth arrêté ou flux perdu après un restart PipeWire | relancer FluidSynth / `chordj` |
| Mauvais instrument MIDI | port MIDI par défaut | `chordj midi-port <index\|auto>` |
| Métronome muet en REC | arrêt MIDI a coupé la sortie | vérifier `/metro-state`, relancer le métronome |

---

## 7. Développement

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

Le binaire de production est lancé par `chordj` ou par l'unité utilisateur
`chordzic-server`. Les hooks et `scripts/verify.sh` refusent un push si le
build local n'est pas celui servi sur `:4000`, ou si un snapshot doré dérive.

---

## 8. Historique des versions

L'historique complet (410 lignes) est dans **[CHANGELOG.md](CHANGELOG.md)**.

---

*chordZIC V2 — Moteur Harmonique · par Legoeland (Eric Bruneau)*
