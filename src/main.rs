/// Serveur HTTP chordZIC — Backend Axum pour l'application de
/// séquencement d'accords et rendu audio.
///
/// Ce serveur fait le lien entre le frontend React/Vite et le moteur
/// MIDI/audio en arrière-plan.  Il expose 6 routes REST :
///
/// - `GET  /`           : page d'accueil (index.html statique)
/// - `POST /play`       : lance la séquence d'accords en live (MIDI temps réel)
/// - `POST /config`     : modifie la configuration en temps réel (volume, pattern, etc.)
/// - `POST /stop`       : arrête la lecture live
/// - `POST /render-wav` : rendu batch d'une séquence en fichier WAV (via FluidSynth)
/// - `GET  /samples-list` : liste des boucles WAV disponibles
/// - `POST /save`         : sauvegarde une grille en JSON (dossier ~/ChordZIC/grilles/)
/// - `GET  /grilles`      : liste les grilles sauvegardées
/// - `DELETE /grilles/<n>`: supprime une grille
///
/// L'état global `AppState` est partagé entre toutes les routes via Axum
/// State.  La connexion MIDI et l'état live sont encapsulés dans des
/// `Arc` pour le partage entre threads.
///
/// Voir aussi les modules :
/// - `midi`     : communication MIDI live + génération de notes
/// - `patterns` : constantes et identifiants des patterns drums
/// - `render`   : génération SMF + rendu WAV batch
/// - `walking`  : génération de walking bass
/// - `grilles`  : sauvegarde/chargement des grilles en JSON
/// - `audio`    : pistes audio enregistrées (upload WAV, liste, service)
mod audio;
mod audio_mix;
mod audio_stretch;
mod clients;
mod calib;
mod chordtheory;
mod click;
mod dsp;
mod engine;
mod external_render;
mod grilles;
mod host;
mod learn;
mod live_input;
mod midi_export;
mod midi;
mod metro;
mod mpe;
mod pads;
mod kits;
mod patterns;
mod state;
mod session;
mod sync;
mod types;
mod presets;
mod routes;
mod reggae;
mod salsa;
mod jazz;
mod render;
mod riff;
mod samples;
mod util;
mod live_instrument;
mod walking;

use axum::{
    routing::{delete, get, post},
    Router,
};
use midir::MidiOutput;
use std::sync::atomic::AtomicBool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tower_http::cors::CorsLayer;
use state::{AppState, MidiLink};
use types::PlayReq;
use routes::audio::{
    audio_device, audio_devices, audio_file, audio_files, audio_gc, audio_in_latency_get,
    audio_in_latency_post, audio_stretch, audio_upload, detect_tempo, serve_rendered,
};
use routes::kits::{
    drum_map, kit_delete, kit_delete_sample, kit_duplicate, kit_file, kit_load, kit_save,
    kit_upload, kits_list, pad_sample, pad_samples, pad_stop, pad_trigger, pad_upload,
    sample_file,
};
use routes::live::{
    live_echo, live_input, live_input_link, live_instrument, live_instrument_state, live_vst3,
    live_vst3_state, midi_port, midi_ports, running_fluid_soundfont, soundfonts_list, vst3_presets,
};
use routes::misc::{get_reggae_vars, get_salsa_vars, get_jazz_vars, tts};
use routes::learn::{
    add_corpus, clear_rules, delete_corpus, get_rules, list_corpus, rules_report, run_learn,
    set_rules_enabled, set_rules_influence,
};
#[cfg(not(feature = "standalone"))]
use routes::misc::idx;
use routes::pdf_import::import_grille_pdf;
use routes::play::{
    conf, navig_last_wav, navig_play, navig_play_midi, navig_stop_midi, note, piano_note, play,
    server_play, server_stop, stop,
};
use routes::render::{
    annotations, export_midi, instruments_list, render_external, render_notes, render_tracks,
    render_wav, samples_list,
};
use routes::mpe::{mpe, mpe_reset, mpe_state, rec_midi, rec_midi_state};
use routes::telemetry::{telemetry_ingest, telemetry_report, telemetry_reset};
use routes::metro::{get_click, metro_calibrate, metro_devices, metro_start, metro_state, metro_stop, metro_sync, navig_click_start, navig_click_stop, post_click};
use midi::{init_midi, note_midi, ChordEv, Live, LiveTrack};

// ─── Frontend embarqué (mode standalone) ────────────────────────────────
// Quand on compile avec --features standalone, le frontend React/Vite est
// compilé et embarqué directement dans le binaire Rust via rust-embed.
// Ainsi, un seul fichier exécutable suffit : pas de serveur Vite séparé.
#[cfg(feature = "standalone")]
mod frontend_embed {
    use axum::{
        body::Body,
        extract::Request,
        http::{header, StatusCode},
        response::Response,
    };
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "frontend_dist/"]
    struct FrontendAssets;

    /// Sert les fichiers du frontend embarqué.
    ///
    /// Gère :
    /// - Fichiers statiques (JS, CSS, images) → servis avec leur vrai Content-Type
    /// - SPA fallback : toute route inconnue → index.html (pour le routing React)
    pub async fn serve(req: Request<Body>) -> Response<Body> {
        let path = req.uri().path().trim_start_matches('/');

        // Si le fichier existe dans l'embed, le servir directement
        if let Some(content) = FrontendAssets::get(path) {
            return serve_embedded(path, content);
        }

        // SPA fallback : servir index.html pour les routes React
        // (ne pas capturer les routes API)
        if !path.starts_with("api/") {
            if let Some(content) = FrontendAssets::get("index.html") {
                return serve_embedded("index.html", content);
            }
        }

        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::empty())
            .unwrap()
    }

    fn serve_embedded(path: &str, file: rust_embed::EmbeddedFile) -> Response<Body> {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let mut builder = Response::builder().header(header::CONTENT_TYPE, mime.as_ref());
        // Politique de cache :
        // - index.html : toujours revalider (son contenu change à chaque release)
        // - assets/ (hashés : index-<hash>.js/css) : cache long + immutable
        // - autres : pas de cache
        if path == "index.html" {
            builder = builder.header(header::CACHE_CONTROL, "no-cache");
        } else if path.starts_with("assets/") {
            builder = builder.header(header::CACHE_CONTROL, "public, max-age=31536000, immutable");
        } else {
            builder = builder.header(header::CACHE_CONTROL, "no-cache");
        }
        builder.body(Body::from(file.data)).unwrap()
    }
}

// ─── SoundFont auto-détection ──────────────────────────────────────────

/// Chemins possibles pour la SoundFont MuseScore General Full.
/// Cherche d'abord sur Linux (chemin Debian/Ubuntu), puis macOS (Homebrew
/// Intel et Apple Silicon), puis Homebrew standard, puis les alternatives.
static SF_CANDIDATES: &[&str] = &[
    // Linux (Debian/Ubuntu)
    "/usr/share/sounds/sf3/MuseScore_General_Full.sf3",
    "/usr/share/sounds/sf2/MuseScore_General_Full.sf2",
    // macOS Intel Homebrew
    "/usr/local/share/sounds/sf3/MuseScore_General_Full.sf3",
    "/usr/local/share/sounds/sf2/MuseScore_General_Full.sf2",
    // macOS Apple Silicon Homebrew
    "/opt/homebrew/share/sounds/sf3/MuseScore_General_Full.sf3",
    "/opt/homebrew/share/sounds/sf2/MuseScore_General_Full.sf2",
    // macOS Homebrew (nouveau prefix)
    "/opt/homebrew/opt/fluid-synth/share/sounds/sf3/MuseScore_General_Full.sf3",
    // Fallback : répertoire local dans le même dossier que l'exécutable
    "./MuseScore_General_Full.sf3",
    "./soundfonts/MuseScore_General_Full.sf3",
    // macOS : dans le HOME de l'utilisateur
    "~/MuseScore_General_Full.sf3",
    "~/soundfonts/MuseScore_General_Full.sf3",
    // macOS : Library Audio/Sounds
    "~/Library/Audio/Sounds/MuseScore_General_Full.sf3",
];

/// Trouve le chemin de la SoundFont MuseScore General Full.
///
/// Parcours les candidats dans l'ordre, retourne le premier trouvé.
/// Si rien n'est trouvé, retourne None (le render WAV échouera,
/// mais le live MIDI fonctionnera si FluidSynth tourne déjà).
fn find_soundfont() -> Option<String> {
    for &candidate in SF_CANDIDATES {
        // Expand ~ si présent
        let path = if candidate.starts_with("~/") {
            let home = std::env::var("HOME").unwrap_or_default();
            if home.is_empty() {
                candidate.to_string()
            } else {
                candidate.replacen("~", &home, 1)
            }
        } else {
            candidate.to_string()
        };

        if std::path::Path::new(&path).exists() {
            println!("   🎹 SoundFont trouvée : {}", path);
            return Some(path);
        }
    }

    // Essayer de trouver avec `brew --prefix fluidsynth` sur macOS
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("brew")
            .args(["--prefix", "fluid-synth"])
            .output()
        {
            if output.status.success() {
                let prefix = String::from_utf8_lossy(&output.stdout).trim().to_string();
                for ext in &["sf3", "sf2"] {
                    let path = format!("{}/share/sounds/{}/MuseScore_General_Full.{}", prefix, ext, ext);
                    if std::path::Path::new(&path).exists() {
                        println!("   🎹 SoundFont trouvée via brew : {}", path);
                        return Some(path);
                    }
                }
                // Chercher dans le dossier sounds du prefix
                let sf_dir = format!("{}/share/sounds", prefix);
                if let Ok(entries) = std::fs::read_dir(&sf_dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                            if name.contains("MuseScore") || name.contains("General") {
                                if p.extension().map_or(false, |e| e == "sf3" || e == "sf2") {
                                    println!("   🎹 SoundFont trouvée : {}", p.display());
                                    return Some(p.to_string_lossy().to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    eprintln!("   ⚠️  SoundFont non trouvée. Le rendu WAV ne fonctionnera pas.");
    eprintln!("      Télécharge-la sur : https://musescore.org/fr/telechargement");
    None
}

// ─── État global ────────────────────────────────────────────────────────


/// Ports MIDI disponibles, en cache (TTL ~250 ms) : l'énumération ALSA via
/// PipeWire est coûteuse (~ms) et le flux MPE envoie ~180 messages/s — la
/// re-scan à chaque message ferait s'empiler les gestes (bend saccadé).
static PORT_SCAN_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PORT_SCAN_CACHE: Mutex<Option<Vec<String>>> = Mutex::new(None);

pub(crate) fn available_ports_cached() -> Vec<String> {
    let now = util::epoch_ms();
    let mut cache = PORT_SCAN_CACHE.lock().unwrap();
    if cache.is_none() || now.saturating_sub(PORT_SCAN_LAST.load(std::sync::atomic::Ordering::Relaxed)) > 250 {
        let fresh = MidiOutput::new("chords-server-rs")
            .map(|mo| mo.ports().iter().filter_map(|x| mo.port_name(x).ok()).collect())
            .unwrap_or_default();
        PORT_SCAN_LAST.store(now, std::sync::atomic::Ordering::Relaxed);
        *cache = Some(fresh);
    }
    cache.clone().unwrap_or_default()
}

/// Envoie un message MIDI vers la sortie live, avec reconnexion automatique.
///
/// midir ne signale PAS d'erreur quand le port ALSA a disparu (FluidSynth
/// redémarré) : le message partirait dans le vide. On compare donc le nom du
/// port connecté à la liste des ports actuellement disponibles (cache TTL
/// 250 ms — voir `available_ports_cached`) — s'il n'y est plus, on rouvre
/// une connexion (init_midi) avant d'envoyer.
/// Retourne true si le message est parti.
pub(crate) fn midi_send_raw(midi: &Arc<Mutex<Option<MidiLink>>>, msg: &[u8]) -> bool {
    let mut guard = midi.lock().unwrap();

    let available = available_ports_cached();

    // Connexion absente ou port disparu → (re)connecter
    let stale = match guard.as_ref() {
        None => true,
        Some(link) => !available.iter().any(|n| n == &link.port),
    };
    if stale {
        eprintln!("⚠️ Sortie MIDI absente (FluidSynth redémarré ?) — reconnexion automatique…");
        *guard = init_midi().map(|(handle, port)| MidiLink { handle, port });
    }

    let Some(link) = guard.as_ref() else { return false; };
    let Ok(mut conn) = link.handle.lock() else { return false; };
    conn.send(msg).is_ok()
}

pub(crate) fn midi_send(state: &AppState, msg: &[u8]) -> bool {
    midi_send_raw(&state.midi, msg)
}

/// Envoie un message de MONITORING (notes du pianiste, sustain, modulations)
/// vers la cible active : moteur VST3 live si activé (→ Surge → audio USB →
/// haut-parleurs du Roland), sinon sortie MIDI (comportement historique :
/// thru / écho ✨ / Roland GM). Les envois de la SÉQUENCE (lecture de grille)
/// passent toujours par `midi_send` direct — le VST3 live ne capte QUE le
/// jeu du pianiste.
pub(crate) fn monitor_send(state: &AppState, msg: &[u8]) -> bool {
    match *state.live_instrument.source.lock().unwrap() {
        live_instrument::LiveSource::Vst3 => {
            live_instrument::enqueue(&state.live_instrument.vst3, msg);
            true
        }
        live_instrument::LiveSource::Fluid => {
            let sender = state.live_input.fluid_sender.lock().unwrap();
            if let Some(sender) = sender.as_ref() {
                sender(msg);
                true
            } else {
                // FluidSynth indisponible → repli thru MIDI
                midi_send(state, msg)
            }
        }
        live_instrument::LiveSource::Thru => midi_send(state, msg),
    }
}

// ─── Signature ──────────────────────────────────────────────────────────

/// Encode une signature rythmique textuelle (ex: "4/4") en une valeur
/// numérique compacte : `top * 10 + bottom` → 44 pour 4/4.
///
/// Utilisée comme clé atomique dans `Live.sig` pour éviter de parser
/// une string à chaque beat dans le thread audio.
///
/// # Exemples
/// - "4/4" → 44
/// - "3/4" → 34
/// - "6/8" → 68
/// - "5/4" → 54
pub(crate) fn sig_code(s: &str) -> u16 {
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 2 {
        return 44; // Défaut 4/4 si format invalide
    }
    let top: u16 = parts[0].parse().unwrap_or(4);
    let bot: u16 = parts[1].parse().unwrap_or(4);
    top * 10 + bot
}

// ─── Requêtes ──────────────────────────────────────────────────────────

/// Requête POST /play — lance la séquence d'accords.
///
/// Tous les champs ont des valeurs par défaut via serde, ce qui permet
/// d'envoyer des requêtes minimales (ex: juste la séquence).

// ─── Valeurs par défaut pour serde ──────────────────────────────────────

// ─── Notes depuis ChordEv ──────────────────────────────────────────────

/// Extrait les notes MIDI depuis un ChordEv (en ignorant les silences).
pub(crate) fn notes_from_ev(e: &ChordEv) -> Vec<u8> {
    let mut v = vec![];
    for n in &e.notes {
        if let Ok(x) = note_midi(n) {
            v.push(x);
        }
    }
    v
}

// ─── Routes ────────────────────────────────────────────────────────────

/// Construit les entrées du rendu classique : notes MIDI par accord,
/// durées en beats, et configuration complète (pattern, walking, sig,
/// tracks). Partagé entre `/render-wav` et `/render-notes`.
fn render_inputs(b: &PlayReq) -> (Vec<Vec<u8>>, Vec<f64>, render::RenderCfg) {
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };

    let mut notes_arrays: Vec<Vec<u8>> = Vec::new();
    let mut beats: Vec<f64> = Vec::new();
    for e in ev {
        notes_arrays.push(notes_from_ev(e));
        beats.push(e.beats);
    }

    let mut rcfg = render_cfg_from_req(b);

    // ── QUANTIFICATION DES TEMPI ────────────────────────────────────────
    // Un tempo ne change qu'ENTRE les mesures : chaque événement `<TEMPO n>`
    // est ramené au DÉBUT DE L'ACCORD qui le contient (donc quasi toujours un
    // début de mesure, la grille étant écrite en mesures). Si plusieurs
    // balises tombent sur le même accord, la DERNIÈRE gagne (règle musiciens).
    if !rcfg.tempo_map.is_empty() && !beats.is_empty() {
        let mut starts: Vec<f64> = Vec::with_capacity(beats.len());
        let mut acc = 0.0;
        for b in &beats {
            starts.push(acc);
            acc += b;
        }
        let mut snapped: Vec<(f64, f64)> = Vec::with_capacity(rcfg.tempo_map.len());
        for (bt, v) in rcfg.tempo_map.iter() {
            let s = starts.iter().rev().copied()
                .find(|s| *s <= *bt + 1e-9).unwrap_or(0.0);
            if let Some(last) = snapped.last_mut() {
                if (last.0 - s).abs() < 1e-9 { last.1 = *v; continue; }
            }
            snapped.push((s, *v));
        }
        rcfg.tempo_map = snapped;
    }

    (notes_arrays, beats, rcfg)
}


/// **Mapping UNIQUE `PlayReq` → `RenderCfg`** (pistes, structure et les quinze
/// champs de génération). Un seul endroit à toucher quand un paramètre de
/// rendu est ajouté ; le test `render_cfg_from_req_alimente_tous_les_champs`
/// échoue si un champ du `RenderCfg` reste au défaut après le mapping.
fn render_cfg_from_req(b: &PlayReq) -> render::RenderCfg {
    let mut tracks: Vec<render::TrackCfg> = if let Some(ref tcfg) = b.tracks {
        // Liste EXACTE des pistes actives envoyée par le frontend (dynamique :
        // ajout/suppression de pistes). Les canaux absents sont traités comme
        // muets par generate_notes (lookup `map_or(false)`).
        tcfg.iter()
            .map(|tc| {
                render::TrackCfg::melodic(tc.channel, tc.program.unwrap_or(0), tc.volume.unwrap_or(100))
                    .percus(tc.drums.unwrap_or(false))
                    .mute(tc.mute.unwrap_or(false))
                    .bank(tc.bank_msb.unwrap_or(0), tc.bank_lsb.unwrap_or(0))
                    .fx(tc.effects.unwrap_or_default())
                    .transpose(tc.transpose.unwrap_or(0))
            })
            .collect()
    } else {
        // Anciens clients / API directe : 6 rôles par défaut avec flags simples
        vec![
            render::TrackCfg::melodic(0, b.inst_val, 60).mute(!b.arps),
            render::TrackCfg::melodic(2, 33, 70).mute(!b.bass),
            render::TrackCfg::melodic(3, 48, 60).mute(!b.nappes),
            render::TrackCfg::melodic(9, 1, 90).mute(!b.drums),
            render::TrackCfg::melodic(4, 2, 50),
            // PERCUS : piste drums canal ≠ 9 — générée en reggae/jazz
            // (volume 80 — vélocité globale doublée au rendu).
            render::TrackCfg::drums(1, 0, 80),
        ]
    };

    // CARTE DES TEMPI : triée par beat (la dernière en vigueur s'applique).
    let mut tempo_map: Vec<(f64, f64)> = b.tempo_map.iter()
        .map(|e| (e.beat.max(0.0), e.bpm.max(1.0)))
        .collect();
    tempo_map.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let structure: Vec<render::StructEv> = b.structure.iter().map(|e| render::StructEv {
        beat: e.beat,
        tag: e.tag.clone(),
        mark: e.mark.clone(),
        end_beat: e.end_beat,
        depth: e.depth,
    }).collect();

    // Balise `<NAPPES>` : IMPOSE l'instrument de la piste Nappes (canal 3) —
    // VIOLONS (String Ensemble 2, GM 48) par défaut, Pad 2 (warm, GM 89) si la
    // balise porte le mot « PAD ». La piste est créée (MUETTE) si elle est
    // ABSENTE ; sinon son PROGRAMME est REMPLACÉ (mute/volume conservés) :
    // c'est la balise qui décide de la couleur du pad, pas l'instrument réglé
    // sur la piste.
    if let Some(prog) = render::nappes_tag_program(&structure) {
        if let Some(t) = tracks.iter_mut().find(|t| t.channel == render::CH_STR) {
            t.program = prog;
        } else {
            tracks.push(render::TrackCfg::melodic(render::CH_STR, prog, 60).mute(true));
        }
    }

    render::RenderCfg::builder()
        .tempo(b.tempo)
        .tempo_map(tempo_map)
        .pattern(b.pattern.clone())
        .groove(b.groove.clone())
        .walking(b.walking.unwrap_or(false))
        .sig(b.sig.clone())
        .lead_inst(b.inst_val)
        .seed(b.seed)
        .structure(structure)
        .reggae(b.reggae)
        .salsa(b.salsa)
        .jazz(b.jazz)
        .kit(b.kit.clone())
        .kits(b.kits.clone())
        .tracks(tracks)
        .tonality(b.tonality.as_ref().map(|t| render::Tonality {
            tonic: t.tonic % 12,
            minor: t.minor,
        }))
        .mode(b.tonality.as_ref().and_then(|t| t.mode))
        .diatonic_ext(b.diatonic_ext)
        .use432(b.use432)
        .build()
}

/// Seed musical EFFECTIF pour un rendu — DANS LES DEUX CAS stocké comme
/// seed de SESSION (le live /play le réutilise → le mode Live joue
/// exactement ce que le mode Navig affiche et entend). Injecté dans `rcfg`
/// pour que generate_notes utilise précisément ce seed (et pas un second
/// tirage aléatoire).
/// `fresh = true` (render-notes, le PRÉ-REMPLISSAGE) : nouveau seed à chaque
/// appel → variété quand les réglages changent ; c'est lui qui fixe la
/// référence musicale. `fresh = false` (render-wav, bounce, lectures) :
/// RÉUTILISE le seed de session → le son correspond à l'affichage.
fn apply_session_seed(s: &AppState, rcfg: &mut render::RenderCfg, fresh: bool) -> u64 {
    let seed_eff = if fresh {
        rcfg.seed.unwrap_or_else(render::random_seed)
    } else {
        rcfg.seed
            .or_else(|| *s.last_seed.lock().unwrap())
            .unwrap_or_else(render::random_seed)
    };
    rcfg.seed = Some(seed_eff);
    *s.last_seed.lock().unwrap() = Some(seed_eff);
    seed_eff
}

// ─── Bounce multitrack (mode PostProd) ─────────────────────────────────

// ─── Piste de clic : endpoints ──────────────────────────────────────────


/// Construit les notes à jouer/rendre depuis une requête : notes custom
/// (piano roll) fusionnées avec la génération classique, ou génération seule.
/// Les pistes mutées sont silencieuses, les pistes drums sont redirigées
/// vers le canal 9 et le volume de piste est appliqué (logique métier
/// partagée par navig-play-midi et render-external).
fn build_all_notes(
    b: &PlayReq,
    notes_arrays: &[Vec<u8>],
    beats: &[f64],
    rcfg: &render::RenderCfg,
) -> Vec<render::CustomNote> {
    let excluded = b.exclude_channel;
    let out = if !b.custom_notes.is_empty() || !b.custom_channels.is_empty() {
        let custom_channels: std::collections::HashSet<u8> = b
            .custom_channels
            .iter()
            .copied()
            .chain(b.custom_notes.iter().map(|n| n.channel))
            .collect();
        let classic = render::generate_notes(notes_arrays, beats, rcfg);
        let mut merged: Vec<render::CustomNote> = classic
            .into_iter()
            .filter(|n| !custom_channels.contains(&n.channel))
            .collect();
        for cn in &b.custom_notes {
            let t = rcfg.tracks.iter().find(|t| t.channel == cn.channel);
            // Piste mutée ou absente → silencieuse (logique métier : mute partout)
            if t.map_or(true, |t| t.mute) {
                continue;
            }
            // Piste percussion hors canal 9 → redirigée vers le 9 (le kit)
            let is_drum = t.map_or(false, |t| t.drums);
            let out_ch = if is_drum && cn.channel != 9 { 9 } else { cn.channel };
            let vol = t.map_or(127, |t| t.volume) as u32;
            let v = ((cn.velocity as u32 * vol) / 127).clamp(0, 127) as u8;
            merged.push(render::CustomNote {
                channel: out_ch,
                start_time: cn.start_time,
                pitch: cn.pitch,
                duration: cn.duration,
                velocity: v,
            });
        }
        merged
    } else {
        render::generate_notes(notes_arrays, beats, rcfg)
    };
    // Play-along REC : le canal en cours d'enregistrement est EXCLU de la
    // lecture (l'utilisateur joue cette piste lui-même — il entend les
    // autres en accompagnement).
    // NOTE : la TRANSPOSITION globale des pistes est appliquée dans
    // `generate_notes` (notes classiques) ; les notes CUSTOM du Piano Roll
    // arrivent DÉJÀ transposées du frontend → jamais de double décalage.
    filter_excluded(out, excluded)
}

/// Filtre les notes du canal exclu (play-along REC). Fonction pure.
fn filter_excluded(
    notes: Vec<render::CustomNote>,
    excluded: Option<u8>,
) -> Vec<render::CustomNote> {
    match excluded {
        Some(ch) => notes.into_iter().filter(|n| n.channel != ch).collect(),
        None => notes,
    }
}

/// Convertit start_at (beats) → secondes pour navig-play : offset de lecture
/// Tempo MIDI EFFECTIF en µs/noire (`floor(60e6/tempo)`) — la grille réelle
/// du rendu FluidSynth (meta event 0x51, render.rs). TOUTE conversion
/// beats → secondes doit utiliser CETTE durée, pas 60/tempo flottant : sinon
/// la durée du morceau n'est pas un multiple exact de la mesure effective et
/// la boucle sample décroche à la fin du morceau et à chaque répétition (le
/// décalage s'accumule à chaque wrap — le bug « se décale à long terme »).
fn tempo_us_of(tempo: f64) -> f64 {
    crate::render::tempo_micros(tempo) as f64
}

/// Conversion start_at (beats) → secondes pour navig-play (offset de
/// lecture du rendu WAV, main + clic alignés).
fn start_sec_from_beats(start_at: Option<f64>, tempo: f64) -> f64 {
    match start_at {
        Some(ba) if ba > 0.0 => (ba * tempo_us_of(tempo)) / 1e6,
        _ => 0.0,
    }
}

/// Sélection + tri des notes pour une lecture MIDI (boucle [L, R[).
/// - Les notes dont le début est ≥ `loop_end` ne sont JAMAIS jouées.
/// - Sans boucle : ignore les notes finissant avant `start_at` (scrub).
/// - Avec boucle : toutes les notes < `loop_end` sont gardées (les passes
///   suivantes repartent de L). Tri par start_time pour le scheduler.
fn select_notes(
    notes: Vec<render::CustomNote>,
    loop_playback: bool,
    start_at: f64,
    _loop_start: f64,
    loop_end: f64,
) -> Vec<render::CustomNote> {
    let mut sorted: Vec<_> = notes
        .into_iter()
        .filter(|n| n.start_time < loop_end)
        .filter(|n| loop_playback || n.start_time + n.duration > start_at)
        .collect();
    sorted.sort_by(|a, b| a.start_time.partial_cmp(&b.start_time).unwrap_or(std::cmp::Ordering::Equal));
    sorted
}

/// Durée effective (ms) d'une note à la passe `pass` — clamp du note-off.
/// En boucle, le note-off est clampé à la fin de la passe (−2 ms) pour que
/// l'off passe TOUJOURS avant le note-on du cycle suivant : sinon le vieux
/// off coupe la même note rejouée au début du passage suivant (bug historique
/// « le son coupe au 2e passage », en MIDI le off tue la note de même
/// canal/pitch). Sans boucle : durée brute inchangée.
/// Moment (ms depuis le début de la lecture) où la session REC doit
/// démarrer — décompte intégré au play-along (rec_after_beats), sur la MÊME
/// horloge que le clic et les notes. Fonction pure.
#[allow(dead_code)] // conservée pour les tests (le live passe par b2ms)
fn rec_activation_ms(start_at: f64, rec_after_beats: f64, tempo_ms: f64) -> f64 {
    (start_at + rec_after_beats.max(0.0)) * tempo_ms
}

fn note_off_clamped(target_ms: f64, end_ms: f64, note_dur_ms: f64, loop_playback: bool) -> f64 {
    if loop_playback {
        (end_ms - target_ms - 2.0).min(note_dur_ms).max(0.0)
    } else {
        note_dur_ms
    }
}

/// État suivant du clic métronome — wrap sur l'intervalle [L, R[.
/// Quand le beat courant atteint `loop_end`, on revient à `loop_start`
/// (le beat `loop_end` n'est PAS joué : il coïnciderait avec le beat L du
/// cycle suivant → double clic) et le cycle avance (offset = fin de la
/// passe 0 + (cycle−1) × durée d'un cycle). Sans boucle, une fois le
/// morceau dépassé (`b > total_int`) plus aucun clic n'est planifié
/// (état renvoyé inchangé).
fn next_click_state(
    b: u64,
    cycle: u64,
    offset_ms: f64,
    loop_playback: bool,
    loop_start: f64,
    loop_end: f64,
    pass0_len_ms: f64,
    loop_len_ms: f64,
    total_int: u64,
) -> (u64, u64, f64) {
    if !loop_playback && b > total_int {
        return (b, cycle, offset_ms); // fin de lecture : plus de clic
    }
    if loop_playback && b as f64 >= loop_end {
        let b = loop_start.floor() as u64;
        let cycle = cycle + 1;
        let offset_ms = pass0_len_ms + (cycle - 1) as f64 * loop_len_ms;
        return (b, cycle, offset_ms);
    }
    (b, cycle, offset_ms)
}

/// Fenêtre temporelle (ms) d'une note à la passe `pass` d'une lecture MIDI
/// en BOUCLE : renvoie (cible du note-on, fin de passe pour le note-off).
/// La boucle couvre l'intervalle [loop_start, loop_end[ (locators) — par
/// défaut [0, total_beats[ = morceau complet. Passe 0 = depuis start_at
/// (fin = pass0_len) ; passes ≥ 1 = intervalle complet (chaque cycle dure
/// loop_len, le 1er commence à la fin de la passe 0 — après un scrub, la
/// boucle reboucle dès la fin du restant, comme la lecture WAV). Sans
/// boucle, seule la passe 0 est jouée.
#[allow(dead_code)] // conservée pour les tests (le live utilise note_loop_window_ms)
fn note_loop_window(
    pass: u64,
    start_time: f64,
    start_at: f64,
    loop_start: f64,
    loop_end: f64,
    tempo_ms: f64,
) -> (f64, f64) {
    note_loop_window_ms(pass, start_time, start_at, loop_start, loop_end, &|b: f64| b * tempo_ms)
}

/// Variante CARTE DES TEMPI : `b2ms` convertit un temps en millisecondes
/// (intégration par morceaux). Avec une carte vide, `b*tempo_ms` → mêmes
/// valeurs qu'avant (aucune régression).
fn note_loop_window_ms(
    pass: u64,
    start_time: f64,
    start_at: f64,
    loop_start: f64,
    loop_end: f64,
    b2ms: &dyn Fn(f64) -> f64,
) -> (f64, f64) {
    let loop_len = (b2ms(loop_end) - b2ms(loop_start)).max(0.0);
    let pass0_len = (b2ms(loop_end) - b2ms(start_at)).max(0.0);
    let offset = if pass == 0 { 0.0 } else { pass0_len + (pass - 1) as f64 * loop_len };
    let within = if pass == 0 {
        (b2ms(start_time) - b2ms(start_at)).max(0.0)
    } else {
        b2ms(start_time) - b2ms(loop_start)
    };
    let end = offset + if pass == 0 { pass0_len } else { loop_len };
    (offset + within, end)
}

// ─── Main ───────────────────────────────────────────────────────────────

// ─── Moteur live (thru Roland / VST3 Surge / FluidSynth) ────────────────

// ── Compatibilité : /live-vst3 (ancienne API, source vst3 uniquement) ──

// ─── Modal MPE (🎛) — simulation de contrôleur MPE ───────────────────────

// ─── Pads Push 3 (🥁) — banque de samples déclenchables ────────────────

// ─── Kits de batterie personnels (🥁 sampler maison — v1) ──────────────

// ─── Audio — pistes enregistrées (🎙️ mode PostProd) ────────────────────

/// montent l'app en mémoire (tower::ServiceExt::oneshot) sans socket.
///
/// En mode standalone, les routes du frontend sont servies par
/// `frontend_embed::serve`. En mode dev, la route GET / sert l'index.html
/// statique (le frontend est servi par Vite sur :5176).
async fn get_clients(axum::extract::State(s): axum::extract::State<AppState>) -> impl axum::response::IntoResponse {
    axum::Json(s.clients.list())
}

#[derive(serde::Deserialize)]
struct ClientActionReq {
    target: String,
    action: String,
    #[serde(default)]
    payload: serde_json::Value,
}

async fn client_action(axum::extract::State(s): axum::extract::State<AppState>, axum::Json(b): axum::Json<ClientActionReq>) -> impl axum::response::IntoResponse {
    let msg = serde_json::json!({
        "type": "client-action",
        "target": b.target,
        "action": b.action,
        "payload": b.payload,
    });
    s.sync.publish(msg.to_string());
    (axum::http::StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

fn build_app(state: AppState) -> Router {
    let mut app = Router::new()
        .route("/play", post(play))
        .route("/config", post(conf))
        .route("/stop", post(stop))
        .route("/server-play", post(server_play).layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)))
        .route("/server-stop", post(server_stop))
        .route("/render-wav", post(render_wav))
        .route("/instruments-list", get(instruments_list))
        .route("/render-external", post(render_external))
        .route("/render-tracks", post(render_tracks))
        .route("/render-notes", post(render_notes))
        .route("/export-midi", post(export_midi))
        .route("/note", post(note))
        .route("/piano-note", post(piano_note))
        .route("/samples-list", get(samples_list))
        .route("/annotations", get(annotations))
        .route(
            "/telemetry",
            post(telemetry_ingest).get(telemetry_report).delete(telemetry_reset),
        )
        .route("/sample-file/:name", get(sample_file))
        .route("/pad-sample", post(pad_upload).layer(axum::extract::DefaultBodyLimit::max(30 * 1024 * 1024)))
        .route("/pad-samples", get(pad_samples))
        .route("/pad-sample/:name", get(pad_sample))
        .route("/kits", get(kits_list))
        .route("/kit/:name", get(kit_load).post(kit_save).delete(kit_delete))
        .route("/kit/:name/duplicate", post(kit_duplicate))
        .route(
            "/kit/:name/sample",
            post(kit_upload).layer(axum::extract::DefaultBodyLimit::max(30 * 1024 * 1024)),
        )
        .route("/kit/:name/sample/:file", delete(kit_delete_sample))
        .route("/kit-file/:kit/:file", get(kit_file))
        .route("/pad-trigger", post(pad_trigger))
        .route("/pad-stop", post(pad_stop))
        .route("/audio-upload", post(audio_upload).layer(axum::extract::DefaultBodyLimit::max(256 * 1024 * 1024)))
        .route("/audio-stretch", post(audio_stretch))
        .route("/audio-files", get(audio_files))
        .route("/detect-tempo", post(detect_tempo))
        .route("/audio-file/:name", get(audio_file))
        .route("/audio-gc", post(audio_gc))
        .route("/audio-in-latency", get(audio_in_latency_get).post(audio_in_latency_post))
        .route("/rendered/:file", get(serve_rendered))
        .route("/audio-devices", get(audio_devices))
        .route("/audio-device", post(audio_device))
        .route("/midi-ports", get(midi_ports))
        .route("/midi-port", post(midi_port))
        .route("/live-input", get(live_input))
        .route("/live-input-link", post(live_input_link))
        .route("/live-echo", post(live_echo))
        .route("/vst3-presets", get(vst3_presets))
        .route("/soundfonts-list", get(soundfonts_list))
        .route("/drum-map", get(drum_map))
        .route("/live-instrument", get(live_instrument_state).post(live_instrument))
        .route("/live-vst3", get(live_vst3_state).post(live_vst3))
        .route("/mpe", post(mpe))
        .route("/mpe-state", get(mpe_state))
        .route("/mpe-reset", post(mpe_reset))
        .route("/rec-midi", post(rec_midi))
        .route("/rec-midi-state", get(rec_midi_state))
        .route("/tts", post(tts))
        .route("/click", get(get_click).post(post_click))
        .route("/reggae-vars", get(get_reggae_vars))
        .route("/salsa-vars", get(get_salsa_vars))
        .route("/jazz-vars", get(get_jazz_vars))
        // APPRENTISSAGE (corpus d'exemples → règles affinées)
        .route("/corpus", get(list_corpus).post(add_corpus).layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)))
        .route("/corpus/:name", delete(delete_corpus))
        .route("/learn", post(run_learn))
        .route("/rules", get(get_rules).delete(clear_rules))
        .route("/rules-report", get(rules_report))
        .route("/rules-enabled", post(set_rules_enabled))
        .route("/rules-influence", post(set_rules_influence))
        .route("/navig-click-start", post(navig_click_start))
        .route("/navig-click-stop", post(navig_click_stop))
        .route("/navig-play", post(navig_play))
        .route("/navig-last-wav", get(navig_last_wav))
        .route("/navig-play-midi", post(navig_play_midi))
        .route("/navig-stop-midi", post(navig_stop_midi))
        // Métronome EXTERNE (metro1.2.py) — bouton du transport
        .route("/metro-start", post(metro_start))
        .route("/metro-stop", post(metro_stop))
        .route("/metro-state", get(metro_state))
        .route("/metro-devices", get(metro_devices))
        .route("/metro-sync", get(metro_sync))
        .route("/metro-calibrate", post(metro_calibrate))
        .route("/ws", get(sync::ws_handler))
        .route("/clients", get(get_clients))
        .route("/clients/action", post(client_action))
        .route("/session", get(session::get_session))
        .route("/session/open", post(session::open_session))
        .route("/session/set", post(session::set_session))
        .route("/save", post(grilles::save_grille))
        .route("/grilles", get(grilles::list_grilles))
        .route("/grilles/:name", get(grilles::get_grille).delete(grilles::delete_grille))
        // IMPORT d'une grille depuis un PDF (métadonnées chordZIC = exact ;
        // texte de chart = best-effort ; scan = signalé « vision requise »)
        .route(
            "/import-grille-pdf",
            post(import_grille_pdf).layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        // PRESETS DE SESSION (kit + instruments + pattern + groove + variabilité)
        .route("/presets", get(presets::list_presets))
        .route("/presets/:name", get(presets::get_preset).post(presets::save_preset).delete(presets::delete_preset))
        .layer(CorsLayer::permissive())
        .with_state(state);

    #[cfg(feature = "standalone")]
    {
        // Mode standalone : le frontend embarqué gère toutes les routes
        // non-API (SPA routing + fichiers statiques)
        app = app.fallback(frontend_embed::serve);
    }

    #[cfg(not(feature = "standalone"))]
    {
        // Mode dev : servir l'ancien index.html statique sur /
        app = app.route("/", get(idx));
    }
    app
}

/// Mode worker du rendu VST3 (`--render-vst3-worker`) : le plugin Surge XT
/// est chargé dans CE sous-processus, jamais dans le serveur — le moteur
/// live VST3 (qui charge AUSSI Surge in-process) n'est plus déstabilisé par
/// les rendus offline. Args : <notes.json> <tempo> <plugin> <out.wav> <dur>.
/// Retourne le code de sortie (0 = OK).
fn render_vst3_worker_main(args: &[String]) -> i32 {
    if args.len() < 5 {
        eprintln!("usage : --render-vst3-worker <notes.json> <tempo> <plugin> <out.wav> <dur>");
        return 2;
    }
    let result = (|| -> Result<(), String> {
        let data = std::fs::read(&args[0]).map_err(|e| format!("notes : {e}"))?;
        let v: serde_json::Value =
            serde_json::from_slice(&data).map_err(|e| format!("JSON notes : {e}"))?;
        let mut notes = Vec::new();
        if let Some(arr) = v.as_array() {
            for e in arr {
                if let Some(a) = e.as_array() {
                    if a.len() >= 5 {
                        notes.push(render::CustomNote {
                            channel: a[0].as_u64().unwrap_or(0) as u8,
                            start_time: a[1].as_f64().unwrap_or(0.0),
                            pitch: a[2].as_u64().unwrap_or(60) as u8,
                            duration: a[3].as_f64().unwrap_or(1.0),
                            velocity: a[4].as_u64().unwrap_or(100) as u8,
                        });
                    }
                }
            }
        }
        let tempo: f64 = args[1].parse().map_err(|_| "tempo invalide".to_string())?;
        let duration: f64 = args[4].parse().map_err(|_| "durée invalide".to_string())?;
        let wav = engine::render_vst3_offline(&notes, tempo, &args[2], duration)?;
        std::fs::write(&args[3], &wav).map_err(|e| format!("écriture WAV : {e}"))?;
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("render_vst3_worker : {e}");
            1
        }
    }
}

#[tokio::main]
async fn main() {
    // Mode worker du rendu VST3 (sous-processus — isole Surge XT du serveur) :
    // traité AVANT tout démarrage du serveur.
    let cli: Vec<String> = std::env::args().skip(1).collect();
    if !cli.is_empty() && cli[0] == "--render-vst3-worker" {
        std::process::exit(render_vst3_worker_main(&cli[1..]));
    }

    println!("🚀 chordZIC backend — serveur de séquencement MIDI");
    println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");

    // Détection automatique de la SoundFont
    let soundfont = find_soundfont();

    // Scan des banques d'instruments .sf2/.sf3 au démarrage (toutes les
    // racines du PC, dédupliquées) — la liste est servie par
    // GET /soundfonts-list et re-scannée à chaque appel (fraîcheur si une
    // banque est ajoutée sans redémarrer).
    let sf_scan = live_instrument::scan_soundfonts();
    println!("🎹 {} banques d'instruments disponibles (.sf2/.sf3) :", sf_scan.len());
    for sf in sf_scan.iter().take(40) {
        println!("   • {} ({})", sf.name, sf.kind);
    }

    // Initialisation MIDI
    let midi = Arc::new(Mutex::new(init_midi().map(|(handle, port)| MidiLink { handle, port })));

    use patterns::PAT_ROCK;
    use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU8};
    use std::sync::Mutex;

    // PROFILS DE SECTION dérivés du corpus (couche de base) : installer
    // AVANT le premier rendu, pour que la génération suive le corpus.
    let rules_initial = learn::load_rules();
    let section_profiles = learn::compute_section_profiles(&rules_initial.profile);
    let nb_styles_sections = section_profiles.len();
    render::set_section_profiles(section_profiles);
    println!(
        "[sections] profils de section dérivés du corpus : {nb_styles_sections} style(s)"
    );

    let state = AppState {
        sync: Arc::new(sync::SyncHub::new()),
        clients: Arc::new(clients::ClientsRegistry::new()),
        session: Arc::new(Mutex::new(None)),
        midi,
        midi_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        soundfont,
        pad_players: Arc::new(Mutex::new(HashMap::new())),
        last_seed: Arc::new(Mutex::new(None)),
        fluid_child: Arc::new(Mutex::new(None)),
        metro: Arc::new(metro::MetroState::new()),
        rules: Arc::new(Mutex::new(rules_initial)),
        live: Arc::new(Live {
            tracks: Mutex::new(vec![
                LiveTrack::new(0, 51, 60),
                LiveTrack::new(2, 33, 70),
                LiveTrack::new(3, 48, 60),
                LiveTrack::new(9, 1, 90),
                LiveTrack::new(4, 2, 50),
            ]),
            pattern: AtomicU8::new(PAT_ROCK),
            tempo: AtomicU32::new(12000),
            stop: AtomicBool::new(false),
            sig: AtomicU16::new(44),
            walking: AtomicBool::new(false),
            groove: AtomicU8::new(0), // ternaire
            master_vol: AtomicU8::new(127),
            use432: AtomicBool::new(false),
        }),
        click: Arc::new(click::ClickState {
            volume: std::sync::atomic::AtomicU8::new(
                std::env::var("CLICK_VOLUME").ok().and_then(|v| v.parse().ok()).unwrap_or(80),
            ),
            accent: std::sync::atomic::AtomicBool::new(
                std::env::var("CLICK_ACCENT").map(|v| v != "0").unwrap_or(true),
            ),
            sound: std::sync::atomic::AtomicU8::new(
                std::env::var("CLICK_SOUND").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            ),
            in_render: std::sync::atomic::AtomicBool::new(
                std::env::var("CLICK_IN_RENDER").map(|v| v == "1").unwrap_or(false),
            ),
            out_device: std::sync::Mutex::new(
                std::env::var("CLICK_OUT_DEVICE").ok().filter(|s| !s.is_empty()),
            ),
            delay_ms: std::sync::atomic::AtomicI32::new(
                std::env::var("CLICK_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            ),
        }),
        audio_in_latency_ms: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        rendered_dual: Arc::new(Mutex::new(None)),
        live_input: live_input::LiveInputState::new(),
        live_instrument: live_instrument::LiveInstrumentState::new(),
    };
    // APPRENTISSAGE (phase 3) — installe le profil appris ACTIF pour le moteur
    // si l'utilisateur l'a activé (sinon le moteur garde ses règles en dur).
    {
        let r = state.rules.lock().unwrap();
        learn::set_active(
            if r.enabled { Some(r.profile.clone()) } else { None },
            r.manual_weight,
            r.influence,
            r.influence_full_measures,
        );
    }
    // Compensation de latence MIDI IN (ms) pour l'horodatage Rec :
    // transport USB MIDI (~1 ms) + pile ALSA (~1 ms) — constant matériel.
    if let Ok(v) = std::env::var("REC_COMP_MS") {
        if let Ok(ms) = v.trim().parse::<u64>() {
            state.live_input.rec_comp_ms.store(ms, std::sync::atomic::Ordering::Relaxed);
        }
    }

    // Écoute du clavier du pianiste (reconnaissance d'accords — mode Live).
    live_input::start(&state.live_input);

    // Émetteur d'écho (mode Navig ✨) : les notes du pianiste sont renvoyées
    // vers la cible de monitoring active — moteur live (VST3 Surge → audio
    // USB → haut-parleurs du Roland, ou FluidSynth → son PC), sinon la sortie
    // MIDI réelle (thru Roland, avec reconnexion automatique). Le thru reste
    // le défaut ; les autres sources remplacent l'envoi (pas de double son).
    let st = state.clone();
    live_input::set_echo_sender(&state.live_input, Box::new(move |msg: &[u8]| {
        match *st.live_instrument.source.lock().unwrap() {
            live_instrument::LiveSource::Vst3 => {
                live_instrument::enqueue(&st.live_instrument.vst3, msg);
            }
            live_instrument::LiveSource::Fluid => {
                let sender = st.live_input.fluid_sender.lock().unwrap();
                if let Some(sender) = sender.as_ref() {
                    sender(msg);
                } else {
                    midi_send_raw(&st.midi, msg); // repli thru
                }
            }
            live_instrument::LiveSource::Thru => {
                midi_send_raw(&st.midi, msg);
            }
        }
    }));

    // Émetteur MPE vers FluidSynth (cible « PC » de la modal 🎛) : connexion
    // séparée — les modulations y sont toujours audibles. Repli sur la sortie
    // principale si FluidSynth est absent (géré par monitor_output_target et
    // les points d'envoi).
    if let Some(fluid_handle) = midi::open_by_name("fluid") {
        live_input::set_fluid_sender(&state.live_input, Box::new(move |msg: &[u8]| {
            if let Ok(mut c) = fluid_handle.lock() {
                midi::snd(&mut c, msg);
            }
        }));
        println!("🎛 MPE : cible FluidSynth disponible (son PC)");
    } else {
        println!("⚠️ MPE : FluidSynth introuvable — cible PC indisponible");
    }

    // Banque réellement chargée dans le process FluidSynth au démarrage
    // (chordj la lance avec MuseScore par défaut, mais un redémarrage
    // antérieur du serveur a pu la remplacer) : l'état live reflète la
    // vérité dès le boot — le GET /live-instrument et l'UI montrent la
    // bonne banque sans attendre un premier changement.
    if let Some(sf) = running_fluid_soundfont() {
        *state.live_instrument.fluid_soundfont.lock().unwrap() = Some(sf.clone());
        println!("🎹 FluidSynth : banque chargée détectée → {}", sf);
    }

    // Ticker MPE (modal 🎛) : rafraîchit le bend LFO en continu (~20 ms) tant
    // que le monitoring est actif — le vibrato auto oscille même sans geste
    // manuel. N'envoie que lorsque la valeur effective change (pas de spam).
    // ⚠️ Ordre des verrous : echo PUIS mpe (jamais l'inverse) — même ordre
    // que le callback MIDI IN → aucun deadlock possible.
    let ticker_input = state.live_input.clone();
    let ticker_midi = state.midi.clone();
    std::thread::spawn(move || {
        let mut last_bend: Option<u16> = None;
        let mut last_pressure: Option<u8> = None;
        let mut last_timbre: Option<u8> = None;
        let mut last_ch: Option<u8> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let t = util::epoch_ms();
            // Copie des états (verrous relâchés avant l'envoi)
            let (ch, bend, pressure, timbre, fluid) = {
                let e = ticker_input.echo.lock().unwrap();
                let m = ticker_input.mpe.lock().unwrap();
                if !m.enabled {
                    last_bend = None;
                    last_pressure = None;
                    last_timbre = None;
                    last_ch = None;
                    continue;
                }
                (
                    live_input::resolve_mpe_channel(&m, &e),
                    mpe::effective_bend(&m, t),
                    m.pressure,
                    m.timbre,
                    m.target == mpe::MpeTarget::Fluid,
                )
            };
            if last_ch != Some(ch) {
                last_ch = Some(ch);
                last_bend = None; // canal changé → force le renvoi
                last_pressure = None;
                last_timbre = None;
            }
            if last_bend == Some(bend) && last_pressure == Some(pressure) && last_timbre == Some(timbre) {
                continue;
            }
            last_bend = Some(bend);
            last_pressure = Some(pressure);
            last_timbre = Some(timbre);
            let msgs = vec![
                mpe::pitch_bend_message(ch, bend),
                mpe::channel_pressure_message(ch, pressure),
                mpe::timbre_message(ch, timbre),
            ];
            if fluid {
                let guard = ticker_input.fluid_sender.lock().unwrap();
                if let Some(sender) = guard.as_ref() {
                    for msg in &msgs {
                        sender(msg);
                    }
                    continue;
                }
            }
            for msg in &msgs {
                midi_send_raw(&ticker_midi, msg);
            }
        }
    });

    let port = std::env::var("PORT").unwrap_or_else(|_| "4000".to_string());

    let app = build_app(state);


    println!(
        "\n📡 Serveur prêt sur http://0.0.0.0:{}",
        port
    );
    println!("   Routes :");
    println!("     GET  /              → page d'accueil (frontend React)");  
    println!("     POST /play          → lancer la séquence live");
    println!("     POST /config        → modifier la config live");
    println!("     POST /stop          → arrêter la lecture");
    println!("     POST /render-wav    → rendu WAV (batch)");
    println!("     POST /render-tracks → bounce multitrack (mode PostProd)");
    println!("     GET  /rendered/<f>  → WAV temporaire du bounce PostProd");
    println!("     POST /render-notes  → notes mode classique (PianoRoll)");
    println!("     POST /note          → audition note en direct (preview)");
    println!("     POST /piano-note    → LivePiano cliquable : note on/off vers le Roland");
    println!("     GET  /audio-devices → lister les sorties audio (cpal)");
    println!("     GET  /click         → config de la piste de clic");
    println!("     POST /click         → modifier la config du clic");
    println!("     GET  /samples-list  → boucles WAV disponibles");
    println!("     POST /save          → sauvegarder une grille (JSON)");
    println!("     GET  /grilles       → lister les grilles");
    println!("     DELETE /grilles/<n> → supprimer une grille\n");

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port))
        .await
        .unwrap();
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use crate::routes::live::{canon_sf, fluid_sf_from_cmdline, fluid_synth_args};

    // ── Changement de banque FluidSynth (moteur live) ───────────────

    /// fluid_sf_from_cmdline : extrait la SoundFont (.sf2/.sf3) du dernier
    /// argument d'une cmdline fluidsynth (/proc/<pid>/cmdline, NUL-séparé).
    #[test]
    fn fluid_sf_extrait_de_la_cmdline() {
        // Cmdline typique de chordj : NUL entre chaque argument
        let cmd = b"fluidsynth\0-a\0pulseaudio\0-g\01.0\0-o\0synth.polyphony\064\0-is\0/usr/share/sounds/sf3/MuseScore_General_Full.sf3\0";
        assert_eq!(
            fluid_sf_from_cmdline(cmd).as_deref(),
            Some("/usr/share/sounds/sf3/MuseScore_General_Full.sf3")
        );
        // Banque .sf2 personnalisée en dernier
        let cmd2 = b"fluidsynth\0-a\0pulseaudio\0-is\0/home/user/soundfonts/AliceGM.sf2\0";
        assert_eq!(
            fluid_sf_from_cmdline(cmd2).as_deref(),
            Some("/home/user/soundfonts/AliceGM.sf2")
        );
        // Pas de SoundFont → None
        assert_eq!(fluid_sf_from_cmdline(b"fluidsynth\0-a\0pulseaudio\0"), None);
        // Cmdline vide → None
        assert_eq!(fluid_sf_from_cmdline(b""), None);
    }

    /// canon_sf : résout les symlinks ; chemin inexistant → retourné tel quel.
    #[test]
    fn canon_sf_resout_les_chemins() {
        // Chemin inexistant → inchangé
        assert_eq!(canon_sf("/tmp/zz_inexistant_123.sf2"), "/tmp/zz_inexistant_123.sf2");
        // Chemin existant → canonique (les candidats du serveur existent)
        if let Some(sf) = std::path::Path::new("/usr/share/sounds/sf3/MuseScore_General_Full.sf3").canonicalize().ok() {
            assert_eq!(canon_sf("/usr/share/sounds/sf3/MuseScore_General_Full.sf3"), sf.display().to_string());
        }
    }

    /// fluid_synth_args : la banque est le DERNIER argument (ordre stable).
    #[test]
    fn fluid_synth_args_banque_en_dernier() {
        let args = fluid_synth_args("/x/banque.sf2");
        assert_eq!(args.last().map(String::as_str), Some("/x/banque.sf2"));
        assert!(args.contains(&"-is".to_string()));
        assert!(args.contains(&"pulseaudio".to_string()));
    }

    /// Simule l'horloge du clic métronome MIDI (nouvelle version) : la cible
    /// est recalculée à chaque beat (b × tempo + décalage) → intervalles
    /// stables, le décalage décale le 1ᵉʳ clic sans casser le tempo.
    #[test]
    fn clic_metronome_intervalles_stables() {
        let tempo_ms = 500.0; // 120 BPM
        let note_dur = 150.0; // durée de note inline (ms)
        let start_at = 0.0f64;
        let shift_ms = 30.0; // décalage du clic
        let mut b = start_at.ceil() as u64;
        let mut elapsed = 0.0f64;
        let mut onsets = Vec::new();
        for _ in 0..10 {
            let target = (((b as f64 - start_at) * tempo_ms) + shift_ms).max(0.0);
            elapsed += (target - elapsed).max(0.0);
            onsets.push(elapsed); // note ON
            elapsed += note_dur; // note OFF + overhead
            b += 1;
        }
        // 1ᵉʳ clic décalé de shift_ms ; ensuite intervalles = tempo_ms
        assert!((onsets[0] - shift_ms).abs() < 1e-9, "1ᵉʳ clic non décalé");
        for w in onsets.windows(2) {
            let iv = w[1] - w[0];
            assert!((iv - tempo_ms).abs() < 1e-9, "intervalle {iv} != {tempo_ms}");
        }
    }

    /// Conversion start_at (beats) → secondes pour navig-play (offset de
    /// lecture du rendu WAV, main + clic alignés).
    /// GARDE-FOU du mapping `PlayReq` → `RenderCfg` (`render_cfg_from_req`) :
    /// un `PlayReq` dont TOUS les champs sources sont distincts des défauts doit
    /// produire un `RenderCfg` dont CHAQUE champ diffère des défauts. Un champ
    /// resté au défaut = **champ oublié dans le mapping** (le bug que ce test
    /// existe pour attraper).
    ///
    /// La comparaison passe par la SÉRIALISATION JSON : tout nouveau champ
    /// ajouté à `RenderCfg` est couvert automatiquement — aucune liste de
    /// champs à maintenir ici.
    #[test]
    fn render_cfg_from_req_alimente_tous_les_champs() {
        let b: PlayReq = serde_json::from_value(serde_json::json!({
            "tempo": 133, "pattern": "reggae", "groove": "binaire", "walking": true,
            "sig": "7/8", "inst_val": 42, "seed": 7,
            "structure": [{ "beat": 1.5, "tag": "<Couplet>", "end_beat": 3.5, "depth": 1 }],
            "tempo_map": [{ "beat": 0.0, "bpm": 140 }, { "beat": 8.0, "bpm": 160 }],
            "reggae": { "fill_rate": 99 },
            "salsa": { "fill_rate": 98 },
            "jazz": { "fill_rate": 97 },
            "kit": "TestKit", "kits": { "9": "K9" },
            "tracks": [{ "channel": 3, "program": 7, "volume": 11, "mute": true,
                         "bank_msb": 1, "bank_lsb": 2 }],
            "tonality": { "tonic": 5, "minor": true, "mode": "dorian" },
            "diatonic_ext": true, "use432": true
        }))
        .expect("PlayReq de test (JSON)");

        let cfg = render_cfg_from_req(&b);
        let defaut = render::RenderCfg::default();
        let a = serde_json::to_value(&cfg).expect("cfg → JSON");
        let d = serde_json::to_value(&defaut).expect("défaut → JSON");
        let (ao, dobj) = (a.as_object().unwrap(), d.as_object().unwrap());
        assert_eq!(ao.len(), dobj.len(), "RenderCfg non sérialisable de façon homogène");

        let oublies: Vec<&str> = ao
            .iter()
            .filter(|(k, v)| dobj.get(*k) == Some(*v))
            .map(|(k, _)| k.as_str())
            .collect();
        assert!(
            oublies.is_empty(),
            "champ(s) de RenderCfg NON alimentés par render_cfg_from_req : {oublies:?}"
        );
    }

    /// Les changements de tempo sont QUANTIFIÉS au début de l'accord qui les
    /// contient (donc d'une mesure) — la dernière balise du même accord gagne.
    #[test]
    fn tempo_map_quantifie_au_debut_d_accord() {
        let b: PlayReq = serde_json::from_value(serde_json::json!({
            "seq": [
                { "notes": ["C4", "E4", "G4"], "beats": 4.0 },
                { "notes": ["F4", "A4", "C5"], "beats": 4.0 },
                { "notes": ["G4", "B4", "D5"], "beats": 4.0 }
            ],
            "tempo": 120,
            "tempo_map": [
                { "beat": 0.0, "bpm": 140 },
                { "beat": 6.0, "bpm": 160 },
                { "beat": 6.5, "bpm": 170 }
            ]
        }))
        .expect("PlayReq de test");
        let (_n, _b, cfg) = render_inputs(&b);
        assert_eq!(cfg.tempo_map, vec![(0.0, 140.0), (4.0, 170.0)]);
    }

    /// Tempo DÉCIMAL : le contrat JSON accepte un BPM réel, la carte de tempi
    /// aussi, et la conversion MIDI suit la grille effective (floor µs).
    #[test]
    fn tempo_decimal_contrat_et_grille_midi() {
        let b: PlayReq = serde_json::from_value(serde_json::json!({
            "tempo": 172.65,
            "tempo_map": [{ "beat": 0.0, "bpm": 172.65 }, { "beat": 4.0, "bpm": 160.5 }]
        }))
        .expect("PlayReq décimal");
        assert!((b.tempo - 172.65).abs() < 1e-12);
        assert_eq!(b.tempo_map.len(), 2);
        assert!((b.tempo_map[1].bpm - 160.5).abs() < 1e-12);
        // 60e6 / 172.65 = 347523,89 → floor 347523 µs (identique au frontend)
        assert_eq!(tempo_us_of(172.65), 347_523.0);
        // Non-régression entiers : 133 → 451127 µs (floor historique)
        assert_eq!(tempo_us_of(133.0), 451_127.0);
    }

    /// TRANSPOSITION GLOBALE (12/10/2026) : `render_cfg_from_req` reporte le
    /// champ `transpose` du payload sur la piste de rendu.
    #[test]
    fn render_cfg_from_req_mappe_la_transposition() {
        let b: PlayReq = serde_json::from_value(serde_json::json!({
            "tracks": [{ "channel": 2, "program": 33, "volume": 70, "transpose": -5 }]
        }))
        .expect("PlayReq de test");
        let cfg = render_cfg_from_req(&b);
        let bass = cfg.tracks.iter().find(|t| t.channel == 2).expect("piste 2");
        assert_eq!(bass.transpose, -5);
    }

    /// La transposition GLOBALE d'une piste est appliquée aux notes de
    /// `build_all_notes` (chemin LIVE / navig-play-midi) — et JAMAIS à la
    /// percussion (canal 9).
    #[test]
    fn build_all_notes_applique_la_transposition_des_pistes() {
        let mk = |semi: i32| {
            let b: PlayReq = serde_json::from_value(serde_json::json!({
                "seq": [{ "notes": ["C4", "E4", "G4"], "beats": 4.0 }],
                "tempo": 120, "pattern": "rock", "groove": "ternaire", "seed": 1,
                "tracks": [
                    { "channel": 0, "program": 51, "volume": 100, "transpose": semi },
                    { "channel": 9, "program": 1, "volume": 90, "drums": true }
                ]
            }))
            .expect("PlayReq");
            let (na, beats, rcfg) = render_inputs(&b);
            build_all_notes(&b, &na, &beats, &rcfg)
        };
        let n0 = mk(0);
        let n12 = mk(12);
        let lead = |v: &[render::CustomNote]| -> Vec<u8> {
            v.iter().filter(|n| n.channel == 0).map(|n| n.pitch).collect()
        };
        let (l0, l12) = (lead(&n0), lead(&n12));
        assert!(!l0.is_empty(), "le lead doit produire des notes");
        assert_eq!(l0.len(), l12.len());
        for (a, b) in l0.iter().zip(l12.iter()) {
            assert_eq!(*a as i32 + 12, *b as i32, "chaque note du lead +12");
        }
        let drums = |v: &[render::CustomNote]| -> Vec<u8> {
            v.iter().filter(|n| n.channel == 9).map(|n| n.pitch).collect()
        };
        assert_eq!(drums(&n0), drums(&n12), "la percussion n'est jamais transposée");
    }

    #[test]
    fn start_sec_from_beats_conversion() {
        assert_eq!(start_sec_from_beats(None, 120.0), 0.0);
        assert_eq!(start_sec_from_beats(Some(0.0), 120.0), 0.0);
        assert_eq!(start_sec_from_beats(Some(4.0), 120.0), 2.0);
        assert_eq!(start_sec_from_beats(Some(1.0), 60.0), 1.0);
        // Grille EFFECTIVE (tempo MIDI µs arrondi) : 123 BPM → 487804 µs/noire
        // (pas 60/123 = 487804,878 µs) — la durée réelle du rendu FluidSynth.
        assert!((start_sec_from_beats(Some(2.5), 123.0) - 1.21951).abs() < 1e-9);
    }

    /// La durée d'une mesure (4 noires) sur la grille effective : 133 BPM →
    /// 4 × floor(60e6/133) µs = 1,804508 s — et 8 mesures = 14,436064 s EXACT
    /// (multiple strict : la fin du morceau tombe sur une frontière de mesure,
    /// le sample recadré sur cette grille ne décroche ni à la fin ni au wrap).
    #[test]
    fn duree_morceau_multiple_de_la_mesure_effective() {
        let tempo = 133.0;
        let tus = tempo_us_of(tempo);
        assert_eq!(tus, 451_127.0); // floor(60e6/133)
        let measure = 4.0 * tus / 1e6;
        assert!((measure - 1.804508).abs() < 1e-12);
        // 8 mesures (32 beats) : durée EXACTE, multiple strict de la mesure
        let dur32 = 32.0 * tus / 1e6;
        assert!((dur32 / measure - 8.0).abs() < 1e-12);
        // L'ancienne grille (60/tempo) donnait 14,4360902 s — PAS multiple :
        // la différence (26 µs par boucle du morceau) s'accumulait au wrap.
        let old = 32.0 * 60.0 / tempo;
        assert!((old - dur32).abs() > 1e-6);
        // Tempos diviseurs exacts de 60e6 : aucune différence (120 BPM).
        assert_eq!(tempo_us_of(120.0), 500_000.0);
        assert_eq!(tempo_us_of(160.0), 375_000.0);
    }

    /// Boucle MIDI : fenêtre temporelle (cible du note-on, fin de passe pour
    /// le note-off) d'une note à la passe `pass` — passe 0 = depuis start_at
    /// (durée = pass0_len), passes suivantes = morceau complet (loop_len).
    #[test]
    fn note_loop_window_repetitions() {
        let tempo_ms = 500.0; // 120 BPM
        // Morceau de 8 temps, locators par défaut [0, 8[
        let (loop_start, loop_end) = (0.0, 8.0);
        // Passe 0 avec start_at : décalage depuis start_at, fin = pass0_len
        let (t, e) = note_loop_window(0, 2.0, 1.0, loop_start, loop_end, tempo_ms);
        assert!((t - 500.0).abs() < 1e-9);
        assert!((e - 3500.0).abs() < 1e-9); // 8 temps − 1 temps de start_at
        // Passe 0 sans start_at : la note à son temps, fin = morceau complet
        let (t, e) = note_loop_window(0, 2.0, 0.0, loop_start, loop_end, tempo_ms);
        assert!((t - 1000.0).abs() < 1e-9);
        assert!((e - 4000.0).abs() < 1e-9);
        // Passe 1 (sans start_at) : un tour complet + le temps de la note
        let (t, e) = note_loop_window(1, 2.0, 0.0, loop_start, loop_end, tempo_ms);
        assert!((t - (4000.0 + 1000.0)).abs() < 1e-9);
        assert!((e - 8000.0).abs() < 1e-9);
        // Passe 2 : deux tours + le temps de la note
        let (t, _) = note_loop_window(2, 2.0, 0.0, loop_start, loop_end, tempo_ms);
        assert!((t - (8000.0 + 1000.0)).abs() < 1e-9);
        // Note avant start_at → passe 0 sautée ; la passe 1 commence à la
        // FIN de la passe 0 (3000 ms), pas à un tour complet (ancien bug :
        // 4250 → la boucle attendait la fin du morceau entier).
        let (t, e) = note_loop_window(1, 0.5, 2.0, loop_start, loop_end, tempo_ms);
        assert!((t - (3000.0 + 250.0)).abs() < 1e-9);
        assert!((e - 7000.0).abs() < 1e-9);
    }

    /// Scrub + boucle : après un déplacement de tête, la passe 0 est plus
    /// courte que le morceau complet, les cycles suivants durent loop_len —
    /// le clic et les notes partagent ce référentiel (synchro au repeat).
    #[test]
    fn note_loop_window_scrub_puis_boucle() {
        let tempo_ms = 500.0;
        let (loop_start, loop_end) = (0.0, 32.0); // 32 temps
        // Passe 0 depuis le beat 24 : note à 24 → immédiate, fin de passe 4000
        let (t, e) = note_loop_window(0, 24.0, 24.0, loop_start, loop_end, tempo_ms);
        assert!((t - 0.0).abs() < 1e-9);
        assert!((e - 4000.0).abs() < 1e-9);
        // Sa passe 1 : 4000 (fin de passe 0) + 24×500 = 16000, fin 20000
        let (t, e) = note_loop_window(1, 24.0, 24.0, loop_start, loop_end, tempo_ms);
        assert!((t - 16000.0).abs() < 1e-9);
        assert!((e - 20000.0).abs() < 1e-9);
        // Note du début (2) : jamais en passe 0, passe 1 = 4000 + 1000
        let (t, _) = note_loop_window(1, 2.0, 24.0, loop_start, loop_end, tempo_ms);
        assert!((t - 5000.0).abs() < 1e-9);
    }

    /// Locators [L, R[ : la boucle couvre l'intervalle au lieu du morceau
    /// complet — passe 0 depuis start_at jusqu'à R, puis cycles [L, R[.
    #[test]
    fn note_loop_window_intervalle_locators() {
        let tempo_ms = 500.0;
        // Locators [8, 16[, scrub à 12 : passe 0 = 12..16 (2000 ms), puis
        // cycles [8, 16[ (4000 ms).
        let (t, e) = note_loop_window(0, 12.0, 12.0, 8.0, 16.0, tempo_ms);
        assert!((t - 0.0).abs() < 1e-9);
        assert!((e - 2000.0).abs() < 1e-9);
        // Passe 1 : 2000 (fin passe 0) + (12−8)×500 = 4000 ; fin 2000+4000
        let (t, e) = note_loop_window(1, 12.0, 12.0, 8.0, 16.0, tempo_ms);
        assert!((t - 4000.0).abs() < 1e-9);
        assert!((e - 6000.0).abs() < 1e-9);
        // Passe 2 : 2000 + 4000 + (12−8)×500 = 8000
        let (t, _) = note_loop_window(2, 12.0, 12.0, 8.0, 16.0, tempo_ms);
        assert!((t - 8000.0).abs() < 1e-9);
        // Note du début de l'intervalle (9) : jamais en passe 0 (avant
        // start_at 12), passe 1 = 2000 + (9−8)×500 = 2500
        let (t, _) = note_loop_window(1, 9.0, 12.0, 8.0, 16.0, tempo_ms);
        assert!((t - 2500.0).abs() < 1e-9);
    }

    // ── Scheduler mono-thread : sélection des notes (features locators) ──

    fn note(start_time: f64, duration: f64) -> render::CustomNote {
        render::CustomNote {
            channel: 0, start_time, pitch: 60, duration, velocity: 100,
        }
    }

    /// select_notes : les notes ≥ locator droit ne sont JAMAIS jouées,
    /// le tout est trié par start_time.
    #[test]
    fn select_notes_exclut_les_notes_apres_le_locator_droit() {
        let notes = vec![note(4.0, 1.0), note(20.0, 1.0), note(15.0, 1.0), note(3.0, 1.0)];
        let sel = select_notes(notes, true, 0.0, 0.0, 16.0);
        let starts: Vec<f64> = sel.iter().map(|n| n.start_time).collect();
        assert_eq!(starts, vec![3.0, 4.0, 15.0]); // 20 ≥ 16 → exclue, tri ✓
    }

    /// select_notes sans boucle : les notes finissant avant start_at (scrub)
    /// sont ignorées ; en boucle, TOUT l'intervalle est gardé (les passes
    /// suivantes repartent de L).
    #[test]
    fn select_notes_scrub_et_boucle() {
        // Sans boucle : note finissant à 10, scrub à 12 → ignorée
        let notes = vec![note(8.0, 2.0), note(12.0, 1.0)];
        let sel = select_notes(notes.clone(), false, 12.0, 0.0, 32.0);
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0].start_time, 12.0);
        // Avec boucle : même note gardée (elle rejouera aux cycles suivants)
        let sel = select_notes(notes, true, 12.0, 0.0, 32.0);
        assert_eq!(sel.len(), 2);
    }

    /// filter_excluded : le canal exclu (play-along REC) ne sort AUCUNE note.
    #[test]
    fn filter_excluded_exclut_le_canal_rec() {
        let cn = |ch: u8| render::CustomNote {
            channel: ch, start_time: 0.0, pitch: 60, duration: 1.0, velocity: 100,
        };
        let notes = vec![cn(2), cn(3), cn(2)];
        // Canal 2 exclu → seules les notes du canal 3 restent.
        let out = filter_excluded(notes.clone(), Some(2));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].channel, 3, "le canal exclu ne doit pas être joué");
        // Sans exclusion : toutes les notes sortent, ordre conservé.
        let out = filter_excluded(notes.clone(), None);
        assert_eq!(out.len(), 3);
        // Le canal drums (9) peut aussi être exclu (piste drums enregistrée).
        let out = filter_excluded(notes, Some(9));
        assert_eq!(out.len(), 3, "pas de canal 9 ici → rien d'exclu");
    }

    /// select_notes : une note avant le locator gauche reste dans la liste
    /// (elle est jouée une seule fois en passe 0 si elle déborde sur L).
    #[test]
    fn select_notes_garde_les_notes_avant_le_locator_gauche() {
        let notes = vec![note(6.0, 3.0)]; // déborde jusqu'à 9 (L = 8)
        let sel = select_notes(notes, true, 0.0, 8.0, 16.0);
        assert_eq!(sel.len(), 1, "note avant L jouée une fois en passe 0");
    }

    // ── Scheduler mono-thread : clamp du note-off ──

    /// rec_activation_ms : le REC démarre après le décompte, sur l'horloge
    /// de la lecture (start_at + rec_after_beats, en ms).
    #[test]
    fn rec_activation_ms_apres_le_decompte() {
        // 120 BPM → tempo_ms = 500 ; décompte de 4 beats depuis le début.
        let t = rec_activation_ms(0.0, 4.0, 500.0);
        assert!((t - 2000.0).abs() < 1e-9);
        // Scrub : départ à 8 beats → l'enregistrement démarre à 8 + 4.
        let t = rec_activation_ms(8.0, 4.0, 500.0);
        assert!((t - 6000.0).abs() < 1e-9);
        // Valeur négative clampée à 0 (jamais avant le départ).
        let t = rec_activation_ms(8.0, -2.0, 500.0);
        assert!((t - 4000.0).abs() < 1e-9);
    }

    /// note_off_clamped : en boucle, le note-off est clampé à la fin de passe
    /// (−2 ms) pour qu'il passe AVANT le note-on du cycle suivant ; sans
    /// boucle, la durée brute est conservée.
    #[test]
    fn note_off_clamped_boucle_et_sans_boucle() {
        // Boucle : note finissant après la fin de passe → coupée à fin − 2 ms
        let d = note_off_clamped(1000.0, 2000.0, 2000.0, true);
        assert!((d - 998.0).abs() < 1e-9);
        // Note courte dans la passe → durée brute conservée
        let d = note_off_clamped(1000.0, 2000.0, 500.0, true);
        assert!((d - 500.0).abs() < 1e-9);
        // Jamais négatif (note qui commencerait après la fin de passe)
        let d = note_off_clamped(1999.0, 2000.0, 500.0, true);
        assert_eq!(d, 0.0);
        // Sans boucle : durée brute, même si elle dépasse la passe
        let d = note_off_clamped(1000.0, 2000.0, 2000.0, false);
        assert!((d - 2000.0).abs() < 1e-9);
    }

    // ── Scheduler mono-thread : wrap du clic sur [L, R[ ──

    /// next_click_state : le clic reboucle à L quand il atteint R, l'offset
    /// avance d'un cycle (fin de passe 0 + (cycle−1) × durée de cycle).
    #[test]
    fn next_click_state_wrap_locators() {
        // Locators [8, 16[, scrub à 12 : passe 0 = 2000 ms, cycles = 4000 ms
        let (b, c, o) = next_click_state(15, 0, 0.0, true, 8.0, 16.0, 2000.0, 4000.0, 32);
        assert_eq!((b, c), (15, 0)); // 15 < 16 : pas de wrap
        assert_eq!(o, 0.0);
        let (b, c, o) = next_click_state(16, 0, 0.0, true, 8.0, 16.0, 2000.0, 4000.0, 32);
        assert_eq!((b, c), (8, 1)); // wrap à L, 1er cycle
        assert!((o - 2000.0).abs() < 1e-9);
        // 2e wrap : offset = 2000 + 4000
        let (b, c, o) = next_click_state(16, 1, 2000.0, true, 8.0, 16.0, 2000.0, 4000.0, 32);
        assert_eq!((b, c), (8, 2));
        assert!((o - 6000.0).abs() < 1e-9);
        // Début de lecture sans scrub : passe 0 = intervalle complet (0 ms)
        let (b, c, o) = next_click_state(16, 0, 0.0, true, 8.0, 16.0, 8000.0, 4000.0, 32);
        assert_eq!((b, c), (8, 1));
        assert!((o - 8000.0).abs() < 1e-9);
    }

    /// next_click_state sans boucle : après la fin du morceau, plus aucun
    /// clic (état inchangé) ; le beat loop_end n'est jamais atteint en wrap.
    #[test]
    fn next_click_state_fin_de_lecture_sans_boucle() {
        let (b, c, o) = next_click_state(33, 0, 0.0, false, 0.0, 32.0, 0.0, 16000.0, 32);
        assert_eq!((b, c), (33, 0)); // inchangé → l'appelant ne planifie rien
        assert_eq!(o, 0.0);
        // Dernier beat valide : clic planifié normalement
        let (b, _, _) = next_click_state(32, 0, 0.0, false, 0.0, 32.0, 0.0, 16000.0, 32);
        assert_eq!(b, 32);
    }

    // ── Tests d'intégration HTTP (app montée en mémoire, sans socket) ──
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    /// État de test : pas de connexion MIDI, pas de SoundFont, config par
    /// défaut — les routes de validation pure sont testables sans matériel.
    fn test_state() -> AppState {
        use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU8};
        AppState {
            sync: Arc::new(sync::SyncHub::new()),
            clients: Arc::new(clients::ClientsRegistry::new()),
            session: Arc::new(Mutex::new(None)),
            midi: Arc::new(Mutex::new(None)),
            midi_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            soundfont: None,
            pad_players: Arc::new(Mutex::new(HashMap::new())),
            last_seed: Arc::new(Mutex::new(None)),
            fluid_child: Arc::new(Mutex::new(None)),
            metro: Arc::new(metro::MetroState::new()),
            rules: Arc::new(Mutex::new(learn::RulesFile::default())),
            live: Arc::new(Live {
                tracks: Mutex::new(vec![
                    LiveTrack::new(0, 51, 60),
                    LiveTrack::new(2, 33, 70),
                    LiveTrack::new(3, 48, 60),
                    LiveTrack::new(9, 1, 90),
                    LiveTrack::new(4, 2, 50),
                ]),
                pattern: AtomicU8::new(patterns::PAT_ROCK),
                tempo: AtomicU32::new(12000),
                stop: AtomicBool::new(false),
                sig: AtomicU16::new(44),
                walking: AtomicBool::new(false),
                groove: AtomicU8::new(0), // ternaire
                master_vol: AtomicU8::new(127),
                use432: AtomicBool::new(false),
            }),
            click: Arc::new(click::ClickState::default()),
            audio_in_latency_ms: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            rendered_dual: Arc::new(Mutex::new(None)),
            live_input: live_input::LiveInputState::new(),
            live_instrument: live_instrument::LiveInstrumentState::new(),
        }
    }


    /// Compensation de latence d'entrée audio : défaut 0, POST puis GET.
    #[tokio::test]
    async fn api_audio_in_latency_default_puis_regelee() {
        let app = build_app(test_state());
        let (s0, body0) = req(&app, "GET", "/audio-in-latency", None).await;
        assert_eq!(s0, StatusCode::OK);
        assert!(body0.contains("\"ms\":0"), "défaut = 0 : {body0}");
        let (s1, _) = req(&app, "POST", "/audio-in-latency", Some(serde_json::json!({ "ms": 25 }))).await;
        assert_eq!(s1, StatusCode::OK);
        let (s2, body2) = req(&app, "GET", "/audio-in-latency", None).await;
        assert_eq!(s2, StatusCode::OK);
        assert!(body2.contains("\"ms\":25"), "régé à 25 : {body2}");
    }

    /// Envoie une requête HTTP à l'app montée en mémoire.
    async fn req(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, String) {
        let mut rb = axum::http::Request::builder().method(method).uri(uri);
        if body.is_some() {
            rb = rb.header("content-type", "application/json");
        }
        let b = axum::body::Body::from(body.map(|v| v.to_string()).unwrap_or_default());
        let resp = app.clone().oneshot(rb.body(b).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).to_string())
    }

    /// GET /navig-last-wav : renvoie le dernier rendu du mode séparé
    /// (cache double canaux) — l'extraction audio marche après une lecture
    /// serveur (bug « Aucun WAV à extraire »). Volume clic 0 → main pur.
    #[tokio::test]
    async fn api_navig_last_wav_retourne_le_dernier_rendu_separe() {
        let state = test_state();
        let dir = std::env::temp_dir().join("chordj_rendered");
        let _ = std::fs::create_dir_all(&dir);
        // Mini WAV de silence (1 s, 8000 Hz mono) — suffisant pour vérifier
        // le téléchargement (RIFF) et le mixage avec le clic.
        let wav_bytes = {
            let spec = hound::WavSpec {
                channels: 1, sample_rate: 8000, bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut buf = Vec::new();
            {
                let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
                for _ in 0..8000 {
                    w.write_sample::<i16>(0i16).unwrap();
                }
                w.finalize().unwrap();
            }
            buf
        };
        let main_name = "test_last_main.wav";
        let click_name = "test_last_click.wav";
        std::fs::write(dir.join(main_name), &wav_bytes).unwrap();
        std::fs::write(dir.join(click_name), &wav_bytes).unwrap();
        *state.rendered_dual.lock().unwrap() = Some((
            dir.join(main_name).to_str().unwrap().to_string(),
            dir.join(click_name).to_str().unwrap().to_string(),
            1.0,
        ));
        let app = build_app(state);
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/navig-last-wav")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "le cache doit fournir le WAV");
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(bytes.starts_with(b"RIFF"), "réponse WAV attendue");
        // Sans cache → 404 propre.
        let app2 = build_app(test_state());
        let resp2 = app2
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/navig-last-wav")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::NOT_FOUND);
        let _ = std::fs::remove_file(dir.join(main_name));
        let _ = std::fs::remove_file(dir.join(click_name));
    }

    /// POST /live-input-link : coupe puis rebranche l'écoute du clavier —
    /// le flag connected suit, les notes tenues sont vidées au disconnect.
    #[tokio::test]
    async fn api_live_input_link_coupe_et_rebranche() {
        let state = test_state();
        // Simule des notes tenues + un clavier détecté.
        *state.live_input.active.lock().unwrap() = vec![60, 64, 67];
        *state.live_input.device.lock().unwrap() = Some("Roland Digital Piano".to_string());
        let app = build_app(state.clone());
        // Disconnect → lien coupé, notes vidées, device null (comme débranché).
        let (s, body) = req(&app, "POST", "/live-input-link", Some(serde_json::json!({ "connected": false }))).await;
        assert_eq!(s, StatusCode::OK, "disconnect doit réussir : {body}");
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(j["connected"], serde_json::Value::Bool(false));
        assert!(j["device"].is_null(), "plus de clavier détecté : {body}");
        assert!(state.live_input.active.lock().unwrap().is_empty(), "notes tenues vidées");
        // Reconnect → le lien revient (device re-détecté s'il existe — en
        // environnement de test sans port MIDI, device reste null mais le
        // flag connected repasse à true, l'écoute se relance).
        let (s, body) = req(&app, "POST", "/live-input-link", Some(serde_json::json!({ "connected": true }))).await;
        assert_eq!(s, StatusCode::OK, "reconnect doit réussir : {body}");
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(j["connected"], serde_json::Value::Bool(true));
        // GET /live-input reflète l'état.
        let (s, body) = req(&app, "GET", "/live-input", None).await;
        assert_eq!(s, StatusCode::OK);
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(j["connected"], serde_json::Value::Bool(true));
    }

    /// Les routes de lecture refusent une séquence vide (400) AVANT tout
    /// accès MIDI — testable sans matériel.
    #[tokio::test]
    async fn api_sequence_vide_refusee_sur_les_routes_de_lecture() {
        let app = build_app(test_state());
        for uri in ["/render-wav", "/render-external", "/navig-play", "/navig-play-midi"] {
            let (s, body) = req(&app, "POST", uri, Some(serde_json::json!({}))).await;
            assert_eq!(
                s,
                StatusCode::BAD_REQUEST,
                "{uri} doit refuser la séquence vide (reçu {s}: {body})"
            );
        }
    }

    /// GET /vst3-presets liste les presets Surge XT (patches_factory).
    ///
    /// ⚠️ Surge XT n'est PAS livré avec le code : sur une machine sans Surge
    /// (runner de CI, autre poste) la liste est vide → le test est SAUTÉ, pas
    /// cassé. Quand Surge est présent (poste de dev), les assertions serrées
    /// s'appliquent et attrapent une régression d'inventaire.
    #[tokio::test]
    async fn api_vst3_presets_liste_les_presets_surge() {
        let _guard = live_instrument::HOME_LOCK.lock().unwrap(); // $HOME partagé
        let app = build_app(test_state());
        let (s, body) = req(&app, "GET", "/vst3-presets", None).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let arr = v.as_array().expect("liste JSON");
        if arr.is_empty() {
            eprintln!("vst3-presets : Surge XT absent de cette machine → test sauté");
            return;
        }
        assert!(arr.len() >= 600, "attendu ≥ 600 presets, trouvé {}", arr.len());
        let cats: std::collections::HashSet<&str> = arr
            .iter()
            .filter_map(|p| p.get("category").and_then(|c| c.as_str()))
            .collect();
        for want in ["Leads", "Pads", "Basses"] {
            assert!(cats.contains(want), "catégorie {want} manquante");
        }
        for p in arr.iter().take(5) {
            assert!(p.get("name").and_then(|n| n.as_str()).is_some());
            assert!(p.get("path").and_then(|n| n.as_str()).unwrap_or("").ends_with(".fxp"));
        }
    }

    /// GET /live-vst3 : état initial désactivé. POST {enabled:true} sans
    /// preset (jamais activé) → 400 avec une erreur claire. POST
    /// {enabled:false} quand le moteur n'a jamais tourné → 200 sans effet.
    #[tokio::test]
    async fn api_live_vst3_etat_initial_et_erreurs() {
        let app = build_app(test_state());

        // État initial
        let (s, body) = req(&app, "GET", "/live-vst3", None).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["enabled"], false);
        assert!(v["preset"].is_null());

        // Activation sans preset et sans historique → erreur claire
        let (s, body) = req(
            &app,
            "POST",
            "/live-vst3",
            Some(serde_json::json!({ "enabled": true })),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "reçu {s}: {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(v["error"].as_str().unwrap_or("").contains("preset"));

        // Stop sans moteur actif → 200 sans effet
        let (s, _) = req(
            &app,
            "POST",
            "/live-vst3",
            Some(serde_json::json!({ "enabled": false })),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }

    /// GET /click renvoie la config complète du clic (JSON).
    #[tokio::test]
    async fn api_click_retourne_la_config() {
        let app = build_app(test_state());
        let (s, body) = req(&app, "GET", "/click", None).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        for key in ["volume", "accent", "sound", "in_render", "delay_ms", "sounds"] {
            assert!(v.get(key).is_some(), "GET /click doit contenir {key}");
        }
    }

    /// POST /mpe (modal 🎛) : activation + geste → l'état est mis à jour et
    /// GET /mpe-state le reflète (canal cible résolu) ; POST /mpe-reset
    /// remet l'expression à zéro ; la désactivation coupe le monitoring.
    #[tokio::test]
    async fn api_mpe_cycle_activation_geste_reset() {
        let app = build_app(test_state());

        // Activation + geste (bend 10000, pression 60, timbre 30)
        let (s, _) = req(
            &app,
            "POST",
            "/mpe",
            Some(serde_json::json!({"enabled": true, "bend": 10000, "pressure": 60, "timbre": 30})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // L'état reflète le geste
        let (s, body) = req(&app, "GET", "/mpe-state", None).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["bend"], 10000);
        assert_eq!(v["pressure"], 60);
        assert_eq!(v["timbre"], 30);
        assert_eq!(v["pitch_range_st"], 2, "range par défaut ±2 (bend musical)");
        assert_eq!(v["target_channel"], 0, "canal par défaut = 0 (canal de jeu 1, 0-indexé)");
        assert_eq!(v["lfo_freq"], 0.0);

        // LFO + canal explicite
        let (s, _) = req(
            &app,
            "POST",
            "/mpe",
            Some(serde_json::json!({"enabled": true, "lfo_freq": 5.0, "lfo_depth_st": 2.0, "lfo_shape": "triangle", "channel": 3})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, body) = req(&app, "GET", "/mpe-state", None).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["lfo_freq"], 5.0);
        assert_eq!(v["lfo_shape"], "triangle");
        assert_eq!(v["channel"], 3);
        assert_eq!(v["target_channel"], 3, "canal explicite prioritaire (pas d'écho)");

        // Reset → valeurs neutres
        let (s, _) = req(&app, "POST", "/mpe-reset", None).await;
        assert_eq!(s, StatusCode::OK);
        let (_, body) = req(&app, "GET", "/mpe-state", None).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["bend"], 8192);
        assert_eq!(v["pressure"], 0);
        assert_eq!(v["timbre"], 64);

        // Désactivation → monitoring coupé
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"enabled": false}))).await;
        assert_eq!(s, StatusCode::OK);
        let (_, body) = req(&app, "GET", "/mpe-state", None).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["enabled"], false);
    }

    /// Geste SANS `enabled` (le cas réel du frontend : la modal n'envoie que
    /// bend/pression/timbre pendant les gestes) → 200 et valeurs appliquées.
    /// Régression : le champ était obligatoire → 400 → aucune modulation.
    #[tokio::test]
    async fn api_mpe_geste_sans_enabled_est_un_patch_partiel() {
        let app = build_app(test_state());

        // Activation puis gestes partiels (exactement ce qu'envoie la modal)
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"enabled": true}))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"bend": 10000}))).await;
        assert_eq!(s, StatusCode::OK, "geste bend sans enabled doit être accepté");
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"pressure": 60}))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"timbre": 30}))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"lfo_freq": 4.0, "lfo_depth_st": 2.0}))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(&app, "POST", "/mpe", Some(serde_json::json!({"target": "fluid"}))).await;
        assert_eq!(s, StatusCode::OK, "bascule de cible sans enabled acceptée");

        let (_, body) = req(&app, "GET", "/mpe-state", None).await;
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["enabled"], true, "l'activation initiale est conservée");
        assert_eq!(v["bend"], 10000);
        assert_eq!(v["pressure"], 60);
        assert_eq!(v["timbre"], 30);
        assert_eq!(v["lfo_freq"], 4.0);
        assert_eq!(v["target"], "fluid");
        assert_eq!(v["route"], "fluid");
    }

    /// GET /sample-file : nom avec chemin → 400 (sécurité), inconnu → 404.
    #[tokio::test]
    async fn api_sample_file_valide_les_noms() {
        let app = build_app(test_state());
        let (s, _) = req(&app, "GET", "/sample-file/..%2F..", None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "path traversal refusé");
        let (s, _) = req(&app, "GET", "/sample-file/inexistant_xyz.wav", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "sample inconnu → 404");
    }

    /// Pads Push 3 : upload brut (wav) → listé, servi avec le bon
    /// content-type ; extensions refusées ; traversée de chemin bloquée.
    #[tokio::test]
    async fn api_pads_upload_liste_service() {
        let app = build_app(test_state());
        // Upload d'un faux WAV (octets arbitraires — le serveur ne décode pas)
        let rb = axum::http::Request::builder()
            .method("POST")
            .uri("/pad-sample")
            .header("content-type", "application/octet-stream")
            .header("x-filename", "kick.wav");
        let body = axum::body::Body::from(vec![0u8; 512]);
        let resp = app.clone().oneshot(rb.body(body).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let name = v["name"].as_str().unwrap().to_string();
        assert!(name.starts_with("pad_"), "nom unique pad_* : {name}");
        assert!(name.ends_with(".wav"));

        // Liste : le sample y est
        let (s, body) = req(&app, "GET", "/pad-samples", None).await;
        assert_eq!(s, StatusCode::OK);
        let list: serde_json::Value = serde_json::from_str(&body).unwrap();
        let names: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|x| x["name"].as_str())
            .collect();
        assert!(names.contains(&name.as_str()), "sample listé");

        // Service : content-type audio/wav
        let (s, body) = req(&app, "GET", &format!("/pad-sample/{name}"), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body.len(), 512);

        // Sécurité : traversée refusée, préfixe pad_ exigé
        let (s, _) = req(&app, "GET", "/pad-sample/..%2F..%2Fsecret.wav", None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = req(&app, "GET", "/pad-sample/autre.wav", None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        // Extension refusée
        let rb = axum::http::Request::builder()
            .method("POST")
            .uri("/pad-sample")
            .header("content-type", "application/octet-stream")
            .header("x-filename", "malware.exe");
        let resp = app.clone().oneshot(rb.body(axum::body::Body::from(vec![0u8; 10])).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "exe refusé");
    }

    /// Pads : LECTURE SERVEUR — trigger (ffplay, retrigger) puis stop ;
    /// noms invalides → 400, fichiers absents → 404.
    ///
    /// Isolation : PADS_DIR est figé vers un dossier de test (PADS_DIR a
    /// priorité sur HOME) — évite la course avec `api_grilles_cycle_de_vie`
    /// qui change HOME globalement pendant que les tests tournent.
    #[tokio::test]
    async fn api_pads_trigger_et_stop() {
        let test_dir = std::env::temp_dir().join("chordj_pads_test");
        let _ = std::fs::create_dir_all(&test_dir);
        std::env::set_var("PADS_DIR", &test_dir);
        let app = build_app(test_state());
        // Fichier de test direct (pas d'upload nécessaire)
        let name = format!("pad_{}_trigger.wav", std::process::id());
        std::fs::write(test_dir.join(&name), vec![0u8; 64]).unwrap();

        // Trigger (ffplay spawn) : 200, retrigger : 200
        let (s, _) = req(&app, "POST", "/pad-trigger", Some(serde_json::json!({ "file": name, "volume": 80 }))).await;
        assert_eq!(s, StatusCode::OK, "trigger serveur");
        let (s, _) = req(&app, "POST", "/pad-trigger", Some(serde_json::json!({ "file": name }))).await;
        assert_eq!(s, StatusCode::OK, "retrigger (kill + respawn)");
        // Stop : 200
        let (s, _) = req(&app, "POST", "/pad-stop", None).await;
        assert_eq!(s, StatusCode::OK, "stop serveur");
        // Sécurité
        let (s, _) = req(&app, "POST", "/pad-trigger", Some(serde_json::json!({ "file": "autre.wav" }))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "préfixe pad_ exigé");
        let (s, _) = req(&app, "POST", "/pad-trigger", Some(serde_json::json!({ "file": "pad_absent_xyz.wav" }))).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "fichier absent → 404");
    }

    /// KITS_DIR est une variable d'env GLOBALE — comme PADS_DIR/AUDIO_DIR, le
    /// cycle de vie des kits fige le dossier vers un répertoire de test.
    static KITS_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Kit perso (🥁 sampler) : cycle complet — mapping (POST/GET), upload
    /// flac/wav, service audio, liste, suppression échantillon + kit,
    /// sécurité (extensions refusées, traversée bloquée).
    /// POST /audio-stretch : étire une fenêtre WAV (WSOLA) -> nouveau fichier
    /// audio_*.wav servi par /audio-file ; l'original reste intact.
    #[tokio::test]
    async fn api_audio_stretch_etire_et_cree_un_nouveau_wav() {
        let _guard = AUDIO_DIR_LOCK.lock().unwrap();
        let test_dir = std::env::temp_dir().join("chordj_audio_test_stretch");
        let _ = std::fs::remove_dir_all(&test_dir);
        std::fs::create_dir_all(&test_dir).unwrap();
        let old_dir = std::env::var("AUDIO_DIR").ok();
        std::env::set_var("AUDIO_DIR", &test_dir);
        let result = async {
            let app = build_app(test_state());
            // WAV de test : sinus 440 Hz, 0,5 s, 8 kHz, mono 16 bits.
            let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut wav = Vec::new();
            {
                let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut wav), spec).unwrap();
                for i in 0..4000u32 {
                    let x = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 8000.0).sin() * 0.5;
                    w.write_sample((x * 32767.0) as i16).unwrap();
                }
                w.finalize().unwrap();
            }
            let rb = axum::http::Request::builder()
                .method("POST").uri("/audio-upload")
                .header("content-type", "application/octet-stream")
                .header("x-filename", "prise.wav");
            let resp = app.clone().oneshot(rb.body(axum::body::Body::from(wav)).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let v: serde_json::Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
            let orig = v["name"].as_str().unwrap().to_string();

            let (s, body) = req(&app, "POST", "/audio-stretch", Some(serde_json::json!({
                "file": orig, "src_start_sec": 0.0, "src_end_sec": 0.5, "ratio": 1.5
            }))).await;
            assert_eq!(s, StatusCode::OK, "audio-stretch doit réussir : {body}");
            let j: serde_json::Value = serde_json::from_str(&body).unwrap();
            let new_file = j["file"].as_str().unwrap().to_string();
            assert!(new_file.starts_with("audio_") && new_file.ends_with(".wav"));
            assert!((j["duration_sec"].as_f64().unwrap() - 0.75).abs() < 0.01);
            // Le nouveau fichier est servi et l'original reste présent.
            let (s, bytes) = req(&app, "GET", &format!("/audio-file/{new_file}"), None).await;
            assert_eq!(s, StatusCode::OK);
            assert!(bytes.starts_with("RIFF"));
            let (s, _) = req(&app, "GET", &format!("/audio-file/{orig}"), None).await;
            assert_eq!(s, StatusCode::OK);
            // Ratio invalide -> 400
            let (s, _) = req(&app, "POST", "/audio-stretch", Some(serde_json::json!({
                "file": orig, "src_start_sec": 0.0, "src_end_sec": 0.5, "ratio": 9.0
            }))).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
        }.await;
        match old_dir {
            Some(d) => std::env::set_var("AUDIO_DIR", d),
            None => std::env::remove_var("AUDIO_DIR"),
        }
        let _ = std::fs::remove_dir_all(&test_dir);
        result
    }

    #[tokio::test]
    async fn api_kits_cycle_de_vie() {
        let _g = KITS_DIR_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("chordj_kits_test_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("KITS_DIR", &dir);
        let app = build_app(test_state());

        // Mapping : POST puis GET (le nom est ré-injecté dans le JSON)
        let (s, _) = req(&app, "POST", "/kit/MonKit", Some(serde_json::json!({
            "samples": [{"note": 36, "file": "smp_x.wav"}]
        })))
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, body) = req(&app, "GET", "/kit/MonKit", None).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["name"], "MonKit");
        assert_eq!(v["samples"][0]["note"], 36);

        // Upload d'un FLAC (octets arbitraires — le serveur ne décode pas)
        let rb = axum::http::Request::builder()
            .method("POST")
            .uri("/kit/MonKit/sample")
            .header("content-type", "application/octet-stream")
            .header("x-filename", "cloche.flac");
        let resp = app
            .clone()
            .oneshot(rb.body(axum::body::Body::from(vec![0u8; 128])).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let file = v["file"].as_str().unwrap().to_string();
        assert!(file.starts_with("smp_") && file.ends_with(".flac"), "{file}");

        // Servi avec le bon content-type
        let (s, body) = req(&app, "GET", &format!("/kit-file/MonKit/{file}"), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body.len(), 128);

        // Liste : 1 kit, 1 échantillon
        let (s, body) = req(&app, "GET", "/kits", None).await;
        assert_eq!(s, StatusCode::OK);
        let list: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(list[0]["name"], "MonKit");
        assert_eq!(list[0]["samples"], 1);

        // Extension refusée → 400
        let rb = axum::http::Request::builder()
            .method("POST")
            .uri("/kit/MonKit/sample")
            .header("content-type", "application/octet-stream")
            .header("x-filename", "malware.exe");
        let resp = app
            .clone()
            .oneshot(rb.body(axum::body::Body::from(vec![0u8; 8])).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "exe refusé");

        // Nom de kit invalide → 400
        let (s, _) = req(&app, "POST", "/kit/bad%2Fname", Some(serde_json::json!({}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        // Suppression échantillon puis kit
        let (s, _) = req(&app, "DELETE", &format!("/kit/MonKit/sample/{file}"), None).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(&app, "DELETE", "/kit/MonKit", None).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(&app, "GET", "/kit/MonKit", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "kit supprimé");

        std::env::remove_var("KITS_DIR");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// AUDIO_DIR est une variable d'env GLOBALE — les tests d'intégration
    /// audio (upload/liste/service) se la partagent pour figer le dossier
    /// vers un répertoire de test, comme PADS_DIR côté pads : le vrai
    /// ~/ChordZIC/audio n'est JAMAIS touché.
    static AUDIO_DIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Mini WAV RIFF valide (1 échantillon 16 bits / 8000 Hz) — le serveur
    /// ne décode pas le contenu, mais un vrai header RIFF rend le test
    /// représentatif du flux réel (MediaRecorder → upload).
    fn mini_wav() -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 1, sample_rate: 8000, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut buf = Vec::new();
        {
            let mut w = hound::WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
            w.write_sample::<i16>(440i16).unwrap();
            w.finalize().unwrap();
        }
        buf
    }

    /// Pistes audio : upload d'un WAV brut (header x-filename) → nom
    /// `audio_*.wav` retourné ; présent dans GET /audio-files (avec la
    /// taille) ; GET /audio-file/<nom> → octets IDENTIQUES + content-type
    /// audio/wav.
    #[tokio::test]
    async fn audio_upload_liste_service() {
        let _guard = AUDIO_DIR_LOCK.lock().unwrap();
        let test_dir = std::env::temp_dir().join("chordj_audio_test_a");
        let _ = std::fs::remove_dir_all(&test_dir); // départ propre
        std::fs::create_dir_all(&test_dir).unwrap();
        let old_dir = std::env::var("AUDIO_DIR").ok();
        std::env::set_var("AUDIO_DIR", &test_dir);
        let result = async {
            let app = build_app(test_state());
            let wav_bytes = mini_wav();

            // Upload brut + x-filename (comme les samples de pads)
            let rb = axum::http::Request::builder()
                .method("POST")
                .uri("/audio-upload")
                .header("content-type", "application/octet-stream")
                .header("x-filename", "piste_essai.wav");
            let resp = app.clone().oneshot(rb.body(axum::body::Body::from(wav_bytes.clone())).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "upload accepté");
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let name = v["name"].as_str().unwrap().to_string();
            assert!(name.starts_with("audio_"), "nom unique audio_* : {name}");
            assert!(name.contains("piste_essai"), "partie nom reprise : {name}");
            assert!(name.ends_with(".wav"), "extension forcée .wav : {name}");

            // Liste : la piste y est, avec sa taille en octets
            let (s, body) = req(&app, "GET", "/audio-files", None).await;
            assert_eq!(s, StatusCode::OK);
            let list: serde_json::Value = serde_json::from_str(&body).unwrap();
            let entry = list.as_array().unwrap().iter().find(|x| x["name"].as_str() == Some(name.as_str()))
                .unwrap_or_else(|| panic!("piste listée : {body}"));
            assert_eq!(entry["bytes"].as_u64(), Some(wav_bytes.len() as u64), "taille exacte");

            // Service : octets identiques + content-type audio/wav
            // (oneshot direct : le helper `req` perd les headers)
            let rb = axum::http::Request::builder()
                .method("GET")
                .uri(&format!("/audio-file/{name}"));
            let resp = app.clone().oneshot(rb.body(axum::body::Body::empty()).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            assert_eq!(ct, "audio/wav", "content-type audio/wav");
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(bytes.as_ref(), wav_bytes.as_slice(), "octets restitués identiques");
        }.await;
        match old_dir {
            Some(d) => std::env::set_var("AUDIO_DIR", d),
            None => std::env::remove_var("AUDIO_DIR"),
        }
        let _ = result;
    }

    /// Pistes audio : x-filename malveillant (« ../../secret.wav ») ou vide
    /// → 400 propre, AUCUNE écriture dans le dossier (save refuse avant
    /// toute I/O) ; GET /audio-file avec traversée → 400.
    #[tokio::test]
    async fn audio_upload_anti_traversal() {
        let _guard = AUDIO_DIR_LOCK.lock().unwrap();
        let test_dir = std::env::temp_dir().join("chordj_audio_test_b");
        let _ = std::fs::remove_dir_all(&test_dir); // départ propre
        std::fs::create_dir_all(&test_dir).unwrap();
        let old_dir = std::env::var("AUDIO_DIR").ok();
        std::env::set_var("AUDIO_DIR", &test_dir);
        let result = async {
            let app = build_app(test_state());
            let wav_bytes = mini_wav();

            // x-filename = traversée → 400
            for evil in ["../../secret.wav", "..\\..\\secret.wav", "a/b.wav"] {
                let rb = axum::http::Request::builder()
                    .method("POST")
                    .uri("/audio-upload")
                    .header("content-type", "application/octet-stream")
                    .header("x-filename", evil);
                let resp = app.clone().oneshot(rb.body(axum::body::Body::from(wav_bytes.clone())).unwrap()).await.unwrap();
                assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "x-filename « {evil} » refusé");
            }
            // x-filename vide OU header absent → 400 (nom par défaut refusé)
            let rb = axum::http::Request::builder()
                .method("POST")
                .uri("/audio-upload")
                .header("content-type", "application/octet-stream")
                .header("x-filename", "");
            let resp = app.clone().oneshot(rb.body(axum::body::Body::from(wav_bytes.clone())).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "x-filename vide refusé");
            let rb = axum::http::Request::builder()
                .method("POST")
                .uri("/audio-upload")
                .header("content-type", "application/octet-stream");
            let resp = app.clone().oneshot(rb.body(axum::body::Body::from(wav_bytes)).unwrap()).await.unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "header absent refusé");

            // GET avec traversée encodée → 400 (validation stricte path_for)
            let (s, _) = req(&app, "GET", "/audio-file/..%2F..%2Fsecret.wav", None).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "GET traversée refusé");
            let (s, _) = req(&app, "GET", "/audio-file/secret.wav", None).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "préfixe audio_ exigé");

            // AUCUNE écriture : le dossier de test doit être resté vide
            let n = std::fs::read_dir(&test_dir).unwrap().count();
            assert_eq!(n, 0, "aucun fichier écrit (dossier vide, n={n})");
        }.await;
        match old_dir {
            Some(d) => std::env::set_var("AUDIO_DIR", d),
            None => std::env::remove_var("AUDIO_DIR"),
        }
        let _ = result;
    }

    /// Grille contenant un tableau `audioTracks` (champ libre, non validé
    /// par le serveur) : /save puis GET /grilles/<nom> → le tableau est
    /// restitué INTACT (aller-retour JSON, aucune perte de champ).
    #[tokio::test]
    #[allow(non_snake_case)] // nom imposé : `audioTracks` est le champ JSON du frontend
    async fn grille_avec_audioTracks_roundtrip() {
        let _guard = live_instrument::HOME_LOCK.lock().unwrap(); // $HOME partagé
        let tmp = tempfile::tempdir().unwrap();
        let old_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", tmp.path());
        let result = async {
            let app = build_app(test_state());
            let audio_tracks = serde_json::json!([
                { "name": "audio_1_prise_guitare.wav", "channel": 0, "gain": 0.9, "mute": false },
                { "name": "audio_2_prise_voix.wav",    "channel": 1, "gain": 1.0, "mute": true }
            ]);
            // Sauvegarde avec le champ libre audioTracks
            let (s, body) = req(
                &app,
                "POST",
                "/save",
                Some(serde_json::json!({
                    "name": "grille_audio",
                    "tempo": 120,
                    "sig": "4/4",
                    "audioTracks": audio_tracks,
                })),
            ).await;
            assert_eq!(s, StatusCode::OK, "save doit réussir : {body}");

            // Liste : la grille apparaît
            let (s, body) = req(&app, "GET", "/grilles", None).await;
            assert_eq!(s, StatusCode::OK);
            assert!(body.contains("grille_audio"), "grille listée : {body}");

            // Doc complet : audioTracks restitué INTACT
            let (s, body) = req(&app, "GET", "/grilles/grille_audio", None).await;
            assert_eq!(s, StatusCode::OK);
            let doc: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(doc["audioTracks"], audio_tracks, "audioTracks intact après roundtrip");

            // Nettoyage
            let (s, _) = req(&app, "DELETE", "/grilles/grille_audio", None).await;
            assert_eq!(s, StatusCode::OK, "delete doit réussir");
        }.await;
        match old_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = result;
    }

    /// Seed de SESSION : le PRÉ-REMPLISSAGE (render-notes, fresh) tire un
    /// nouveau seed et le stocke ; les LECTURES (render-wav, live) le
    /// RÉUTILISENT → le mode Live joue exactement ce que le mode Navig
    /// affiche (PianoRoll) et entend (WAV).
    #[test]
    fn apply_session_seed_stocke_et_injecte() {
        let st = test_state();
        let mut cfg = render::RenderCfg::default();
        // fresh (render-notes) : nouveau seed stocké ET injecté.
        let s1 = apply_session_seed(&st, &mut cfg, true);
        assert_eq!(cfg.seed, Some(s1), "seed injecté dans la config");
        assert_eq!(*st.last_seed.lock().unwrap(), Some(s1), "seed stocké en session");
        // lecture (render-wav) sans seed : RÉUTILISE le seed de session.
        cfg.seed = None;
        let s2 = apply_session_seed(&st, &mut cfg, false);
        assert_eq!(s2, s1, "la lecture réutilise le seed du pré-remplissage");
        // Seed explicite (requête) : respecté ET stocké (devient la référence).
        cfg.seed = Some(123);
        let s3 = apply_session_seed(&st, &mut cfg, false);
        assert_eq!(s3, 123, "seed explicite respecté");
        assert_eq!(*st.last_seed.lock().unwrap(), Some(123), "nouveau seed de référence");
        // fresh après un seed explicite : nouveau tirage (variété).
        cfg.seed = None;
        let s4 = apply_session_seed(&st, &mut cfg, true);
        assert_ne!(s4, 123, "le pré-remplissage relance la variété");
    }

    /// POST /export-midi — SMF FORMAT 1 multi-pistes : une piste nommée par
    /// piste du projet (Drums ET Percus séparés, tous deux sur le canal 9),
    /// tempo + signature en piste conducteur ; export d'UNE piste en format 0
    /// et 404 quand elle n'a aucune note.
    #[tokio::test]
    async fn api_export_midi_format1_et_par_piste() {
        let app = build_app(test_state());
        let base = serde_json::json!({
            "sequence": [
                {"notes": ["C4", "E4", "G4"], "beats": 4.0},
                {"notes": ["F3", "A3", "C4"], "beats": 4.0}
            ],
            "tempo": 120,
            "pattern": "reggae",
            "groove": "binaire",
            "walking": true,
            "sig": "4/4",
            "master_vol": 127,
            "seed": 4242,
            "filename": "Test MIDI",
            "tracks": [
                {"channel": 0, "program": 51, "volume": 60, "mute": false, "drums": false, "label": "Lead"},
                {"channel": 2, "program": 33, "volume": 70, "mute": false, "drums": false, "label": "Bass"},
                {"channel": 9, "program": 1, "volume": 90, "mute": false, "drums": false, "label": "Drums"},
                {"channel": 1, "program": 0, "volume": 80, "mute": false, "drums": true, "label": "Percus"},
                {"channel": 3, "program": 48, "volume": 60, "mute": true, "drums": false, "label": "Nappes"}
            ]
        });

        // Helper : post + octets + en-tête Content-Disposition.
        async fn post_midi(
            app: &axum::Router,
            body: &serde_json::Value,
        ) -> (StatusCode, Vec<u8>, String) {
            let rb = axum::http::Request::builder()
                .method("POST")
                .uri("/export-midi")
                .header("content-type", "application/json");
            let resp = app
                .clone()
                .oneshot(rb.body(axum::body::Body::from(body.to_string())).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let cd = resp
                .headers()
                .get(axum::http::header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap().to_vec();
            (status, bytes, cd)
        }

        /// (format, ntrks, noms des pistes) d'un SMF.
        fn smf_info(smf: &[u8]) -> (u16, u16, Vec<String>) {
            assert_eq!(&smf[0..4], b"MThd", "en-tête MThd attendu");
            let format = u16::from_be_bytes([smf[8], smf[9]]);
            let ntrks = u16::from_be_bytes([smf[10], smf[11]]);
            let mut i = 14usize;
            let mut names = Vec::new();
            while i + 8 <= smf.len() {
                assert_eq!(&smf[i..i + 4], b"MTrk");
                let len = u32::from_be_bytes([smf[i + 4], smf[i + 5], smf[i + 6], smf[i + 7]]) as usize;
                let d = &smf[i + 8..i + 8 + len];
                let mut name = String::new();
                for k in 0..d.len().saturating_sub(2) {
                    if d[k] == 0xFF && d[k + 1] == 0x03 {
                        let n = d[k + 2] as usize;
                        name = String::from_utf8_lossy(&d[k + 3..k + 3 + n]).to_string();
                        break;
                    }
                }
                names.push(name);
                i += 8 + len;
            }
            (format, ntrks, names)
        }

        // 1) Multi-pistes : format 1, piste conducteur + pistes NOMMÉES.
        let (st, bytes, cd) = post_midi(&app, &base).await;
        assert_eq!(st, StatusCode::OK);
        assert!(cd.contains("Test_MIDI.mid"), "Content-Disposition : {cd}");
        let (format, ntrks, names) = smf_info(&bytes);
        assert_eq!(format, 1, "SMF format 1 attendu");
        assert_eq!(names[0], "Test MIDI", "piste conducteur nommée");
        assert!(names.contains(&"Lead".to_string()));
        assert!(names.contains(&"Bass".to_string()));
        assert!(names.contains(&"Drums".to_string()));
        assert!(
            names.contains(&"Percus".to_string()),
            "Percus (canal 1, drums) doit être une piste À PART : {names:?}"
        );
        assert_eq!(ntrks as usize, names.len());

        // 2) Piste MUETTE : exclue par défaut, INCLUSE avec include_muted
        //    (le générateur saute les pistes muettes : on lève le mute pour
        //    la génération, puis on filtre selon l'option).
        let mut muted = base.clone();
        muted["tracks"][1]["mute"] = serde_json::json!(true); // Bass muette
        let (st, bytes, _) = post_midi(&app, &muted).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, names) = smf_info(&bytes);
        assert!(!names.contains(&"Bass".to_string()), "Bass muette exclue par défaut : {names:?}");

        let mut with_muted = muted.clone();
        with_muted["include_muted"] = serde_json::json!(true);
        let (st, bytes, _) = post_midi(&app, &with_muted).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, names) = smf_info(&bytes);
        assert!(names.contains(&"Bass".to_string()), "Bass incluse : {names:?}");

        // 2 bis) Export EXPLICITE d'une piste muette : le mute n'empêche pas
        //    l'export (on veut pouvoir retravailler cette partie).
        let mut muted_one = muted.clone();
        muted_one["midi_channel"] = serde_json::json!(2);
        let (st, bytes, cd) = post_midi(&app, &muted_one).await;
        assert_eq!(st, StatusCode::OK);
        assert!(cd.contains("Test_MIDI_Bass.mid"), "Content-Disposition : {cd}");
        assert_eq!(smf_info(&bytes).0, 0);

        // 3) Une piste seule → format 0, un seul MTrk, nom de fichier suffixé.
        let mut one = base.clone();
        one["midi_channel"] = serde_json::json!(2);
        let (st, bytes, cd) = post_midi(&app, &one).await;
        assert_eq!(st, StatusCode::OK);
        assert!(cd.contains("Test_MIDI_Bass.mid"), "Content-Disposition : {cd}");
        let (format, ntrks, _) = smf_info(&bytes);
        assert_eq!(format, 0);
        assert_eq!(ntrks, 1);

        // 4) Une piste SANS note → 404 explicite.
        let mut none = base.clone();
        none["midi_channel"] = serde_json::json!(7);
        let (st, bytes, _) = post_midi(&app, &none).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let txt = String::from_utf8_lossy(&bytes);
        assert!(txt.contains("aucune note"), "message attendu : {txt}");
    }

    /// POST /render-wav avec une séquence valide : rendu WAV réel (via
    /// FluidSynth) → 200 + body audio/wav non vide. C'est le test
    /// d'intégration le plus proche du flux réel (grille → SMF → WAV).
    #[tokio::test]
    async fn api_render_wav_sequence_valide_rend_un_wav() {
        let app = build_app(test_state());
        let body = serde_json::json!({
            "sequence": [{"notes": ["C4", "E4", "G4"], "beats": 4.0}],
            "tempo": 120,
            "pattern": "rock",
            "walking": false,
            "sig": "4/4",
            "master_vol": 127
        });
        let (s, body) = req(&app, "POST", "/render-wav", Some(body)).await;
        assert_eq!(s, StatusCode::OK, "render-wav doit réussir : {body}");
        // Réponse = WAV brut (audio/wav) : commence par le header RIFF
        assert!(body.starts_with("RIFF"), "réponse WAV attendue, reçu: {}", &body[..body.len().min(80)]);
    }

    /// NON-RÉGRESSION (23/10/2026) : `/render-wav` AVEC `tempo_map` ne doit
    /// pas tuer le serveur (crash différé observé) et doit renvoyer un WAV
    /// valide. Tant que la carte est désactivée au rendu, la durée suit le
    /// tempo unique.
    /// Tempo DÉCIMAL : /render-wav accepte 172.65 (et une carte de tempi
    /// décimale) et produit un WAV valide (contrat JSON + SMF 0x51 en µs).
    #[tokio::test]
    async fn api_render_wav_tempo_decimal() {
        let app = build_app(test_state());
        let body = serde_json::json!({
            "sequence": [
                {"notes": ["C4", "E4", "G4"], "beats": 4.0},
                {"notes": ["F4", "A4", "C5"], "beats": 4.0}
            ],
            "tempo": 172.65,
            "pattern": "rock",
            "walking": false,
            "sig": "4/4",
            "master_vol": 127,
            "tempo_map": [{"beat": 0.0, "bpm": 172.65}, {"beat": 4.0, "bpm": 160.5}]
        });
        let (s, body) = req(&app, "POST", "/render-wav", Some(body)).await;
        assert_eq!(s, StatusCode::OK, "render-wav décimal doit réussir : {body}");
        assert!(body.starts_with("RIFF"), "réponse WAV attendue");
        assert!(body.len() > 10_000, "WAV non vide");
    }

    #[tokio::test]
    async fn api_render_wav_avec_tempo_map_ne_plante_pas() {
        let app = build_app(test_state());
        let body = serde_json::json!({
            "seq": [
                {"notes": ["C4", "E4", "G4"], "beats": 4.0},
                {"notes": ["F4", "A4", "C5"], "beats": 4.0}
            ],
            "tempo": 120,
            "pattern": "rock",
            "walking": false,
            "sig": "4/4",
            "master_vol": 127,
            "tempo_map": [{"beat": 0.0, "bpm": 120}, {"beat": 4.0, "bpm": 60}]
        });
        // 3 rendus consécutifs : le crash observé était DIFFÉRÉ (quelques
        // secondes après la requête) — on répète pour le faire apparaître.
        for i in 0..3 {
            let rb = axum::http::Request::builder()
                .method("POST")
                .uri("/render-wav")
                .header("content-type", "application/json");
            let resp = app
                .clone()
                .oneshot(rb.body(axum::body::Body::from(body.to_string())).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK,
                       "render-wav avec tempo_map doit réussir (tour {i})");
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            assert!(bytes.starts_with(b"RIFF"), "réponse WAV attendue (tour {i})");
            assert!(bytes.len() > 10_000, "WAV non vide (tour {i})");
        }
    }

    /// Export de section [L, R[ : le WAV rendu ne couvre QUE l'intervalle.
    /// 2 accords × 4 temps à 120 BPM = 4 s ; section [2, 6[ beats → 2 s.
    #[tokio::test]
    async fn api_render_wav_section_locators_duree_exacte() {
        let app = build_app(test_state());
        let rb = axum::http::Request::builder()
            .method("POST")
            .uri("/render-wav")
            .header("content-type", "application/json");
        let body = serde_json::json!({
            "sequence": [
                {"notes": ["C4", "E4", "G4"], "beats": 4.0},
                {"notes": ["F4", "A4", "C5"], "beats": 4.0}
            ],
            "tempo": 120,
            "pattern": "rock",
            "walking": false,
            "sig": "4/4",
            "master_vol": 127,
            "section_start": 2.0,
            "section_end": 6.0
        });
        let resp = app
            .clone()
            .oneshot(rb.body(axum::body::Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "render-wav section doit réussir");
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(bytes.starts_with(b"RIFF"), "réponse WAV attendue");
        // Durée du WAV : échantillons / taux (bytes bruts — pas de lossy)
        use hound::WavReader;
        let mut r = WavReader::new(std::io::Cursor::new(bytes.as_ref())).unwrap();
        let spec = r.spec();
        let n = r.samples::<i16>().count();
        let dur = n as f64 / spec.channels.max(1) as f64 / spec.sample_rate as f64;
        assert!(
            (dur - 2.0).abs() < 0.05,
            "section [2,6[ beats à 120 BPM = 2 s, obtenu {dur:.3} s"
        );
    }

    /// POST /save + GET /grilles + DELETE : cycle de vie d'une grille
    /// (dossier isolé via HOME temporaire — aucun impact sur les vraies
    /// grilles de l'utilisateur).
    #[tokio::test]
    async fn api_grilles_cycle_de_vie() {
        let _guard = live_instrument::HOME_LOCK.lock().unwrap(); // $HOME partagé
        let tmp = tempfile::tempdir().unwrap();
        let old_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", tmp.path());
        let result = async {
            let app = build_app(test_state());
            // Sauvegarde
            let (s, body) = req(
                &app,
                "POST",
                "/save",
                Some(serde_json::json!({"name": "test_integration", "grille": [1, 2, 3]})),
            ).await;
            assert_eq!(s, StatusCode::OK, "save doit réussir : {body}");
            // Liste — la grille doit apparaître
            let (s, body) = req(&app, "GET", "/grilles", None).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert!(
                body.contains("test_integration"),
                "la grille doit apparaître dans la liste : {body}"
            );
            // Suppression
            let (s, _) = req(&app, "DELETE", "/grilles/test_integration", None).await;
            assert_eq!(s, StatusCode::OK, "delete doit réussir");
            let (_, body) = req(&app, "GET", "/grilles", None).await;
            assert!(!body.contains("test_integration"), "grille supprimée : {body}");
            v
        }.await;
        match old_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = result; // évite un warning si le contenu n'est pas utilisé
    }

    /// 🐛 RÉGRESSION « le fichier est toujours là après suppression » : le
    /// DELETE doit tolérer le nom AVEC l'extension `.json` (c'est ce que
    /// renvoie GET /grilles via `file`) — sans le strip, le point devenait
    /// « _ » et le serveur cherchait un fichier inexistant (404 silencieux).
    #[tokio::test]
    async fn api_grilles_delete_accepte_le_nom_avec_extension_json() {
        let _guard = live_instrument::HOME_LOCK.lock().unwrap(); // $HOME partagé
        let tmp = tempfile::tempdir().unwrap();
        let old_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", tmp.path());
        let result = async {
            let app = build_app(test_state());
            let (s, body) = req(
                &app,
                "POST",
                "/save",
                Some(serde_json::json!({"name": "ma_grille_test", "grille": []})),
            ).await;
            assert_eq!(s, StatusCode::OK, "save doit réussir : {body}");
            // La liste renvoie `file` AVEC l'extension (comme le frontend l'utilise).
            let (s, body) = req(&app, "GET", "/grilles", None).await;
            assert_eq!(s, StatusCode::OK);
            assert!(body.contains("ma_grille_test.json"), "file avec .json : {body}");
            // DELETE avec l'extension → doit supprimer le VRAI fichier.
            let (s, _) = req(&app, "DELETE", "/grilles/ma_grille_test.json", None).await;
            assert_eq!(s, StatusCode::OK, "delete avec .json doit réussir");
            let (_, body) = req(&app, "GET", "/grilles", None).await;
            assert!(!body.contains("ma_grille_test"), "grille supprimée : {body}");
        }.await;
        match old_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = result; // évite un warning si le contenu n'est pas utilisé
    }

    /// 🐛 RÉGRESSION « Load charge l'aperçu … dans le champ texte » :
    /// la liste LÉGÈRE ne doit JAMAIS exposer le champ `input` (seulement
    /// `inputPreview`, tronqué + « … ») — sinon le frontend l'utilisait
    /// comme contenu réel au lieu de charger GET /grilles/<nom>. Le
    /// document complet, lui, doit restituer l'input INTÉGRAL.
    #[tokio::test]
    async fn api_grilles_liste_legere_input_preview_et_doc_complet() {
        let _guard = live_instrument::HOME_LOCK.lock().unwrap(); // $HOME partagé
        let tmp = tempfile::tempdir().unwrap();
        let old_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", tmp.path());
        let result = async {
            let app = build_app(test_state());
            // Input LONG (> 120 chars) : la grille doit être tronquée dans
            // l'aperçu mais restituée intégralement par le doc complet.
            let long_input: String = (0..10)
                .map(|i| format!("<Couplet>Ligne {i}: Cm7 F G Am </Couplet>\n"))
                .collect();
            assert!(long_input.chars().count() > 120);
            let (s, body) = req(
                &app,
                "POST",
                "/save",
                Some(serde_json::json!({
                    "name": "load_preview",
                    "input": long_input,
                    "tempo": 120,
                })),
            ).await;
            assert_eq!(s, StatusCode::OK, "save : {body}");
            // Liste légère : inputPreview présent, champ `input` ABSENT.
            let (s, body) = req(&app, "GET", "/grilles", None).await;
            assert_eq!(s, StatusCode::OK);
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            let entry = v.as_array().unwrap().iter().find(|e| {
                e["name"].as_str() == Some("load_preview")
            }).expect("grille dans la liste");
            assert!(entry["inputPreview"].as_str().is_some(),
                "la liste légère doit exposer inputPreview : {entry}");
            assert!(entry.get("input").is_none(),
                "⚠️ la liste légère ne doit JAMAIS exposer le champ input (bug …) : {entry}");
            assert!(entry["inputPreview"].as_str().unwrap().ends_with('…'),
                "l'aperçu long doit être tronqué avec …");
            // Document complet : input INTÉGRAL restitué.
            let (s, body) = req(&app, "GET", "/grilles/load_preview", None).await;
            assert_eq!(s, StatusCode::OK);
            let doc: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(doc["input"].as_str().unwrap(), long_input,
                "le doc complet doit restituer l'input intégral (non tronqué)");
            // Nettoyage
            let (s, _) = req(&app, "DELETE", "/grilles/load_preview", None).await;
            assert_eq!(s, StatusCode::OK, "delete");
        }.await;
        match old_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = result;
    }

    /// 🎯 LECTURE AUDIO — TOUTES LES PISTES JOUENT (règle Eric 01/09).
    ///
    /// Le frontend envoie la liste EXACTE des pistes du DAW (dont la PERCUS,
    /// canal 1 drums). Ce test garantit que chaque piste de cette liste —
    /// Lead, PERCUS, Basse, Nappes, Drums, Accent — produit bien des notes
    /// dans le rendu utilisé par la lecture (POST /render-notes) : aucune
    /// piste ne peut être « silencieuse » sans que ce test échoue.
    #[tokio::test]
    async fn api_render_notes_toutes_les_pistes_jouent() {
        let app = build_app(test_state());
        // 8 mesures de Cm — un cycle complet (percus + drums + appuis).
        let mes = |n: usize| -> Vec<serde_json::Value> {
            (0..n)
                .map(|_| serde_json::json!({ "notes": ["C3", "Eb3", "G3"], "beats": 4.0 }))
                .collect()
        };
        let tracks = serde_json::json!([
            { "channel": 0, "program": 51, "volume": 60, "mute": false, "drums": false },
            { "channel": 1, "program": 0,  "volume": 80, "mute": false, "drums": true  },
            { "channel": 2, "program": 33, "volume": 70, "mute": false, "drums": false },
            { "channel": 3, "program": 48, "volume": 60, "mute": false, "drums": false },
            { "channel": 4, "program": 2,  "volume": 50, "mute": false, "drums": false },
            { "channel": 9, "program": 1,  "volume": 90, "mute": false, "drums": true  }
        ]);
        let body = serde_json::json!({
            "sequence": mes(8),
            "tempo": 120,
            "sig": "4/4",
            "pattern": "reggae",
            "groove": "ternaire",
            "walking": false,
            "seed": 3,
            "tracks": tracks
        });
        let (s, body_resp) = req(&app, "POST", "/render-notes", Some(body)).await;
        assert_eq!(s, StatusCode::OK, "render-notes doit réussir : {body_resp}");
        let v: serde_json::Value = serde_json::from_str(&body_resp).unwrap();
        let notes = v["notes"].as_array().expect("notes JSON");
        // Chaque piste doit produire des notes jouées (seed fixe = déterministe).
        let mut chans: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        for n in notes {
            if let Some(c) = n["channel"].as_u64() {
                chans.insert(c as u8);
            }
        }
        for (ch, label) in [
            (0u8, "Lead"),
            (1, "PERCUS"),
            (2, "Basse"),
            (9, "Drums"),
        ] {
            assert!(
                chans.contains(&ch),
                "piste {label} (canal {ch}) doit être jouée — canaux générés : {chans:?}"
            );
        }
        // NAPPES : en reggae, elles ne jouent QUE sur les accords COURTS
        // (règle musicale — pas de nappe sur les accords longs) → vérifiées
        // avec des accords de 0,5 temps où elles doivent jouer.
        let body_court = serde_json::json!({
            "sequence": mes(8).iter().map(|_| serde_json::json!({ "notes": ["C3", "Eb3", "G3"], "beats": 0.5 })).collect::<Vec<_>>(),
            "tempo": 120,
            "sig": "4/4",
            "pattern": "reggae",
            "groove": "ternaire",
            "walking": false,
            "seed": 3,
            "tracks": tracks
        });
        let (s3, r3) = req(&app, "POST", "/render-notes", Some(body_court)).await;
        assert_eq!(s3, StatusCode::OK, "render-notes accords courts : {r3}");
        let v3: serde_json::Value = serde_json::from_str(&r3).unwrap();
        let nappes = v3["notes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["channel"].as_u64() == Some(3))
            .count();
        assert!(nappes > 0, "la piste Nappes (canal 3) doit jouer sur les accords courts");
        // PERCUS : uniquement des pitchs percussion GM (56..=74), jamais une
        // note mélodique — la piste joue VRAIMENT (et non un reliquat).
        let percus: Vec<_> = notes
            .iter()
            .filter(|n| n["channel"].as_u64() == Some(1))
            .collect();
        assert!(!percus.is_empty(), "la piste PERCUS doit générer des coups");
        assert!(
            percus.iter().all(|n| {
                let p = n["pitch"].as_u64().unwrap_or(0);
                (56..=74).contains(&p)
            }),
            "PERCUS : pitchs GM uniquement (56..=74)"
        );
        // ACCENT : appuis hash-stables — sur 32 mesures, au moins un seed de
        // la plage testée doit produire des notes accent (canal 4).
        let mut accent_seen = false;
        for seed in 0..6u64 {
            let body2 = serde_json::json!({
                "sequence": mes(32),
                "tempo": 120,
                "sig": "4/4",
                "pattern": "reggae",
                "groove": "ternaire",
                "walking": false,
                "seed": seed,
                "tracks": tracks
            });
            let (s2, r2) = req(&app, "POST", "/render-notes", Some(body2)).await;
            assert_eq!(s2, StatusCode::OK, "render-notes seed {seed} : {r2}");
            let v2: serde_json::Value = serde_json::from_str(&r2).unwrap();
            if v2["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["channel"].as_u64() == Some(4))
            {
                accent_seen = true;
                break;
            }
        }
        assert!(accent_seen, "la piste Accent (canal 4) doit jouer sur au moins un seed");
    }

    /// 🧪 E2E-serveur : PARCOURS LECTURE AUDIO COMPLET (règle Eric 01/09) —
    /// render-notes puis render-wav avec le MÊME payload (6 pistes dont
    /// PERCUS). Vérifie la chaîne de bout en bout : les pistes génèrent des
    /// notes (1) ET le WAV final contient du son à la bonne durée (2) —
    /// aucune piste « perdue en route » entre la génération et le rendu.
    #[tokio::test]
    async fn api_parcours_lecture_complet_toutes_pistes_dans_le_wav() {
        let app = build_app(test_state());
        let mes = |n: usize| -> Vec<serde_json::Value> {
            (0..n)
                .map(|_| serde_json::json!({ "notes": ["C3", "Eb3", "G3"], "beats": 4.0 }))
                .collect()
        };
        let tracks = serde_json::json!([
            { "channel": 0, "program": 51, "volume": 60, "mute": false, "drums": false },
            { "channel": 1, "program": 0,  "volume": 80, "mute": false, "drums": true  },
            { "channel": 2, "program": 33, "volume": 70, "mute": false, "drums": false },
            { "channel": 3, "program": 48, "volume": 60, "mute": false, "drums": false },
            { "channel": 4, "program": 2,  "volume": 50, "mute": false, "drums": false },
            { "channel": 9, "program": 1,  "volume": 90, "mute": false, "drums": true  }
        ]);
        let payload = serde_json::json!({
            "sequence": mes(8),
            "tempo": 120,
            "sig": "4/4",
            "pattern": "reggae",
            "groove": "ternaire",
            "walking": false,
            "seed": 3,
            "tracks": tracks
        });
        // 1) Génération : toutes les pistes présentes.
        let (s, body) = req(&app, "POST", "/render-notes", Some(payload.clone())).await;
        assert_eq!(s, StatusCode::OK, "render-notes : {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let mut chans: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        for n in v["notes"].as_array().unwrap() {
            if let Some(c) = n["channel"].as_u64() {
                chans.insert(c as u8);
            }
        }
        for ch in [0u8, 1, 2, 4, 9] {
            assert!(chans.contains(&ch), "canal {ch} doit être généré : {chans:?}");
        }
        // 2) Rendu WAV du même payload : durée exacte (8 mesures × 4 temps à
        //    120 BPM = 16 s) et du SON réel (pas un WAV silencieux).
        //    ⚠️ oneshot + to_bytes : la réponse est BINAIRE (WAV) — jamais
        //    passer par `req` (conversion String lossy → octets corrompus).
        let rb = axum::http::Request::builder()
            .method("POST")
            .uri("/render-wav")
            .header("content-type", "application/json");
        let resp = app
            .clone()
            .oneshot(rb.body(axum::body::Body::from(payload.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "render-wav doit réussir");
        let wav = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(wav.starts_with(b"RIFF"), "réponse WAV attendue");
        use hound::WavReader;
        let mut r = WavReader::new(std::io::Cursor::new(wav.as_ref())).unwrap();
        let spec = r.spec();
        let samples: Vec<i16> = r.samples::<i16>().filter_map(|x| x.ok()).collect();
        let dur = samples.len() as f64 / spec.channels.max(1) as f64 / spec.sample_rate as f64;
        assert!(
            (dur - 16.0).abs() < 0.1,
            "8 mesures × 4 temps à 120 BPM = 16 s, obtenu {dur:.3} s"
        );
        let nonzero = samples.iter().filter(|&&v| v != 0).count();
        assert!(nonzero > 1000, "le WAV doit contenir du son réel (nonzero={nonzero})");
    }

    /// ✨ Balises NO SKANK / NO BASS / NAPPES (demande Eric 06/10) — via
    /// l'API : la pompe du lead et la basse sont coupées sur leur plage, et
    /// `<NAPPES>` force la piste Nappes (canal 3) même ABSENTE de la requête.
    #[tokio::test]
    async fn api_balises_no_skank_no_bass_nappes() {
        let app = build_app(test_state());
        let mes = |n: usize| -> Vec<serde_json::Value> {
            (0..n)
                .map(|_| serde_json::json!({ "notes": ["C3", "Eb3", "G3"], "beats": 4.0 }))
                .collect()
        };
        // Pistes SANS le canal 3 (Nappes) : la balise doit la créer.
        let tracks = serde_json::json!([
            { "channel": 0, "program": 51, "volume": 60, "mute": false, "drums": false },
            { "channel": 2, "program": 33, "volume": 70, "mute": false, "drums": false },
            { "channel": 4, "program": 2,  "volume": 50, "mute": false, "drums": false },
            { "channel": 9, "program": 1,  "volume": 90, "mute": false, "drums": true  }
        ]);
        let payload = serde_json::json!({
            "sequence": mes(6),
            "tempo": 120, "sig": "4/4", "pattern": "reggae", "groove": "ternaire",
            "walking": false, "seed": 5, "tracks": tracks,
            "structure": [
                { "beat": 4.0,  "mark": "NO SKANK", "end_beat": 8.0,  "depth": 0 },
                { "beat": 8.0,  "mark": "NO BASS",  "end_beat": 12.0, "depth": 0 },
                { "beat": 12.0, "mark": "NAPPES",   "end_beat": 20.0, "depth": 0 }
            ]
        });
        let (s, body) = req(&app, "POST", "/render-notes", Some(payload)).await;
        assert_eq!(s, StatusCode::OK, "render-notes : {body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let notes = v["notes"].as_array().unwrap();
        let in_bar = |ch: u64, b0: f64| {
            notes.iter().any(|n| {
                n["channel"].as_u64() == Some(ch)
                    && n["start_time"].as_f64().map_or(false, |t| t >= b0 && t < b0 + 4.0)
            })
        };
        assert!(in_bar(0, 0.0), "lead (skank) présent avant NO SKANK");
        assert!(!in_bar(0, 4.0), "NO SKANK : pompe du lead coupée (m1)");
        assert!(in_bar(4, 0.0), "accent présent avant NO SKANK");
        assert!(!in_bar(4, 4.0), "NO SKANK : canal Accent coupé (m1)");
        assert!(in_bar(2, 0.0), "basse présente avant NO BASS");
        assert!(!in_bar(2, 8.0), "NO BASS : basse coupée (m2)");
        assert!(in_bar(3, 12.0) && in_bar(3, 16.0), "NAPPES : canal 3 forcé (m3/m4)");
        assert!(!in_bar(3, 0.0) && !in_bar(3, 4.0) && !in_bar(3, 8.0),
            "NAPPES : canal 3 muet hors plage");
    }

    /// `<NAPPES>` / `<NAPPES PAD>` IMPOSE l'instrument de la piste Nappes
    /// (même si elle existe déjà avec un autre programme) — demande Eric
    /// 06/10 : « la balise provoque ce changement d'instrument ».
    #[test]
    fn nappes_tag_impose_l_instrument() {
        let mk = |mark: Option<&str>, with_track: bool| {
            let mut tr = vec![serde_json::json!({ "channel": 3, "program": 0, "volume": 60, "mute": false, "drums": false })];
            if !with_track {
                tr.clear();
            }
            let mut v = serde_json::json!({
                "sequence": [{ "notes": ["C3", "Eb3", "G3"], "beats": 4.0 }],
                "tracks": tr
            });
            if let Some(m) = mark {
                v["structure"] = serde_json::json!([{ "beat": 0.0, "mark": m, "end_beat": 4.0, "depth": 0 }]);
            }
            let b: PlayReq = serde_json::from_value(v).unwrap();
            render_cfg_from_req(&b)
        };
        let prog_of = |c: &render::RenderCfg| c.tracks.iter().find(|t| t.channel == 3).map(|t| (t.program, t.mute));
        // Piste EXISTANTE (program 0 = piano) : remplacée par violons (48).
        assert_eq!(prog_of(&mk(Some("NAPPES"), true)), Some((render::NAPPES_PROG_VIOLONS, false)));
        // ... par Pad 2 (warm) (89) avec PAD.
        assert_eq!(prog_of(&mk(Some("NAPPES PAD"), true)), Some((render::NAPPES_PROG_PAD, false)));
        // Piste ABSENTE : créée MUETTE au bon programme (activée par la balise).
        assert_eq!(prog_of(&mk(Some("NAPPES"), false)), Some((render::NAPPES_PROG_VIOLONS, true)));
        // Sans balise : programme de la piste conservé tel quel (piano).
        assert_eq!(prog_of(&mk(None, true)), Some((0, false)));
    }

    /// TÉLÉMÉTRIE d'usage (07/10) : ingestion d'un lot → agrégat → remise à zéro.
    /// Écrit dans un dossier TEMPORAIRE (env CHORDZIC_TELEMETRY_DIR) — les
    /// compteurs réels de l'utilisateur ne sont jamais touchés.
    #[tokio::test]
    async fn api_telemetry_ingest_report_reset() {
        let tmp = std::env::temp_dir().join(format!("cz_tel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("CHORDZIC_TELEMETRY_DIR", &tmp);
        let app = build_app(test_state());
        let (_s, _b) = req(&app, "DELETE", "/telemetry", None).await; // propre
        let body = serde_json::json!({ "events": [
            { "kind": "click", "id": "transport|Play" },
            { "kind": "click", "id": "transport|Play" },
            { "kind": "range", "id": "reggae|fill_rate" }
        ]});
        let (s, b) = req(&app, "POST", "/telemetry", Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (_s, b) = req(&app, "GET", "/telemetry", None).await;
        let v: serde_json::Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["events"], 3, "{b}");
        assert_eq!(v["counters"]["click|transport|Play"], 2, "{b}");
        assert_eq!(v["counters"]["range|reggae|fill_rate"], 1, "{b}");
        // Remise à zéro.
        let (_s, _b) = req(&app, "DELETE", "/telemetry", None).await;
        let (_s, b) = req(&app, "GET", "/telemetry", None).await;
        let v: serde_json::Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["events"], 0, "{b}");
        std::env::remove_var("CHORDZIC_TELEMETRY_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }
    // ── Métronome EXTERNE (metro1.2.py) ────────────────────────────

    /// Signature : N/M avec un dénominateur « battable » (1/2/4/8/16).
    #[test]
    fn metro_signature_valide_refuse_les_fantaisies() {
        for ok in ["4/4", "3/4", "7/8", "6/8", "1/1", "5/16", "12/2"] {
            assert!(metro::signature_valide(ok), "{ok} devrait être accepté");
        }
        for ko in ["", "4", "4/", "/4", "4/5", "0/4", "17/4", "4/3", "abc", "4/4/4"] {
            assert!(!metro::signature_valide(ko), "{ko} devrait être refusé");
        }
    }

    /// Lancement : python du venv + script + options ; préfixe `chrt -f <prio>`
    /// quand le droit temps réel est accordé (même logique que le wrapper).
    #[test]
    fn metro_commande_et_repli_python3() {
        let tmp = std::env::temp_dir().join("metro_cmd_test");
        let _ = std::fs::create_dir_all(&tmp);
        let script = tmp.join("metro1.2.py");
        std::fs::write(&script, "").unwrap();
        let python = tmp.join("python3");
        std::fs::write(&python, "").unwrap();

        // Sans RT : python du venv + script + options.
        let (prog, args) =
            metro::command_for(120.0, "4/4", true, 70, None, None, 95, false, &script, &python);
        assert_eq!(prog, python.to_string_lossy());
        assert_eq!(args[0], script.to_string_lossy());
        assert_eq!(&args[1..], &["120", "4/4", "yes", "--volume", "70"]);

        // Avec RT : préfixe `chrt -f <prio>`.
        let (prog2, args2) =
            metro::command_for(92.5, "7/8", false, 100, None, None, 95, true, &script, &python);
        assert_eq!(prog2, "chrt");
        assert_eq!(&args2[..2], &["-f", "95"]);
        assert_eq!(args2[2], python.to_string_lossy().to_string());
        assert_eq!(args2[3], script.to_string_lossy().to_string());
        assert_eq!(&args2[4..], &["92.5", "7/8", "no", "--volume", "100"]);

        // Volume borné à 100.
        let (_, a3) =
            metro::command_for(120.0, "4/4", false, 250, None, None, 95, false, &script, &python);
        assert_eq!(a3.last().unwrap(), "100");

        // Python du venv absent → repli sur « python3 » du PATH.
        let absent = tmp.join("pas-de-python");
        let (prog4, _) =
            metro::command_for(120.0, "4/4", false, 50, None, None, 95, false, &script, &absent);
        assert_eq!(prog4, "python3");
    }

    /// Synchro REC : date absolue du premier clic + fichier marqueur transmis.
    #[test]
    fn metro_args_synchro_et_marqueur() {
        let tmp = std::env::temp_dir().join("metro_cmd_test");
        let _ = std::fs::create_dir_all(&tmp);
        let script = tmp.join("metro1.2.py");
        let python = tmp.join("python3");
        let marker = tmp.join("metro_sync.json");
        let (_, args) = metro::command_for(
            120.0, "4/4", false, 80, Some(1_790_000_000_000), Some(&marker), 95, false,
            &script, &python,
        );
        assert!(args.contains(&"--start-epoch-ms".to_string()), "args : {args:?}");
        let i = args.iter().position(|a| a == "--start-epoch-ms").unwrap();
        assert_eq!(args[i + 1], "1790000000000");
        let j = args.iter().position(|a| a == "--marker").unwrap();
        assert_eq!(args[j + 1], marker.to_string_lossy().to_string());
    }

    /// Marqueur de synchro : écart premier clic − heure demandée.
    #[test]
    fn metro_parse_sync_calcule_ecart() {
        let json = r#"{"bpm":120.0,"signature":"4/4","beat_ms":500.0,
                       "ready_epoch_ms":1790000000400,"first_click_epoch_ms":1790000000902,
                       "start_epoch_ms":1790000000900}"#;
        let s = metro::parse_sync(json).expect("marqueur lisible");
        assert_eq!(s.ecart_ms, Some(2));
        assert_eq!(s.beat_ms, Some(500.0));
        assert!(metro::parse_sync("pas du json").is_none());
        // Marqueur écrit avant le premier clic : pas encore d'écart.
        let partiel = r#"{"ready_epoch_ms":1}"#;
        let p = metro::parse_sync(partiel).unwrap();
        assert_eq!(p.ecart_ms, None);
        assert_eq!(p.first_click_epoch_ms, None);
    }

    /// GET /metro-sync répond (l'UI peut afficher l'écart réel de synchro).
    #[tokio::test]
    async fn api_metro_sync_repond() {
        let app = build_app(test_state());
        let (s, b) = req(&app, "GET", "/metro-sync", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.contains("\"now_epoch_ms\""), "corps : {b}");
    }

    /// POST /metro-calibrate : refuse les entrées invalides AVANT toute capture
    /// (aucun son émis, aucun process lancé — les cas valides sont vérifiés en
    /// réel, ils demandent du matériel audio).
    #[tokio::test]
    async fn api_metro_calibrate_valide_les_entrees() {
        let app = build_app(test_state());
        let cas = |bpm: f64, sig: &str, m: u64, w: u64| {
            serde_json::json!({
                "bpm": bpm, "signature": sig,
                "metro_epoch_ms": m, "web_epoch_ms": w
            })
        };
        // tempo hors bornes
        let (s, b) = req(&app, "POST", "/metro-calibrate", Some(cas(10.0, "4/4", 1, 2_001))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b.contains("Tempo hors bornes"), "corps : {b}");
        // signature invalide
        let (s, b) = req(&app, "POST", "/metro-calibrate", Some(cas(120.0, "4/5", 1, 2_001))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b.contains("Signature invalide"), "corps : {b}");
        // échéance du métronome déjà passée → le script n'a pas le temps
        let (s, b) = req(&app, "POST", "/metro-calibrate", Some(cas(120.0, "4/4", 1, 2_001))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b.contains("trop proche"), "corps : {b}");
        // clic navigateur AVANT celui du métronome
        let now = crate::util::epoch_ms() + 10_000;
        let (s, b) = req(&app, "POST", "/metro-calibrate", Some(cas(120.0, "4/4", now, now - 1_000))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b.contains("doit suivre"), "corps : {b}");
        // clics trop rapprochés (mesure indiscernable)
        let (s, b) = req(&app, "POST", "/metro-calibrate", Some(cas(120.0, "4/4", now, now + 100))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(b.contains("séparés"), "corps : {b}");
    }

    /// Options passées au script : volume et visuel (yes/no).
    #[test]
    fn metro_script_args_volume_et_visuel() {
        assert_eq!(metro::script_args(120.0, "4/4", true, 80, None, None),
                   vec!["120", "4/4", "yes", "--volume", "80"]);
        assert_eq!(metro::script_args(92.5, "7/8", false, 0, None, None),
                   vec!["92.5", "7/8", "no", "--volume", "0"]);
    }

    /// Repli DISPLAY : « X0 » dans /tmp/.X11-unix → « :0 » (fenêtre pygame).
    #[test]
    fn metro_repli_display() {
        let dir = std::env::temp_dir().join("metro_x11_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(metro::x_display_from(&dir), None);
        std::fs::write(dir.join("X0"), b"").unwrap();
        assert_eq!(metro::x_display_from(&dir), Some(":0".to_string()));
        std::fs::remove_file(dir.join("X0")).unwrap();
        std::fs::write(dir.join("X2"), b"").unwrap();
        assert_eq!(metro::x_display_from(&dir), Some(":2".to_string()));
        // Fichiers non « X<n> » ignorés.
        std::fs::write(dir.join(".X11-unix"), b"").unwrap();
        assert_eq!(metro::x_display_from(&dir), Some(":2".to_string()));
    }

    /// Routage réel du flux métronome (`pw-link -l`) : relié au sink demandé ?
    #[test]
    fn metro_parse_routage() {
        // Extraits réels de `pw-link -l` quand le clic sort sur la SoundTouch.
        let txt = "  |<- alsa_playback.python3.12:output_FL\n\
bluez_output.D4_36_39_C1_AC_C2.1:playback_FR\n\
  |<- FluidSynth:output_FR\n\
  |<- alsa_playback.python3.12:output_FR\n\
FluidSynth:output_FL\n\
  |-> bluez_output.D4_36_39_C1_AC_C2.1:playback_FL\n\
alsa_playback.python3.12:output_FL\n\
  |-> bluez_output.D4_36_39_C1_AC_C2.1:playback_FL\n\
alsa_playback.python3.12:output_FR\n\
  |-> bluez_output.D4_36_39_C1_AC_C2.1:playback_FR\n";
        let snd = "bluez_output.D4_36_39_C1_AC_C2.1";
        assert_eq!(metro::parse_routage(txt, Some(snd)), Some(true));
        // Mauvaise sortie : le flux existe mais ne va PAS là → muet.
        assert_eq!(metro::parse_routage(txt, Some("alsa_output.usb-Roland")), Some(false));
        // Sans sortie demandée : il suffit qu'il soit relié quelque part.
        assert_eq!(metro::parse_routage(txt, None), Some(true));
        // Aucun flux python dans la sortie → impossible de juger.
        let sans_metro = "FluidSynth:output_FL\n  |-> bluez_output.X:playback_FL\n";
        assert_eq!(metro::parse_routage(sans_metro, None), None);
        // Flux présent mais AUCUN lien (stream ouvert non connecté).
        let non_relie = "alsa_playback.python3.12:output_FL\n";
        assert_eq!(metro::parse_routage(non_relie, None), Some(false));
    }

    /// Sinks PipeWire extraits du dump : seuls les Audio/Sink comptent.
    #[test]
    fn metro_parse_sinks() {
        let dump = r#"[
            {"id": 30, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Source", "node.name": "alsa_input.x"}}},
            {"id": 52, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink", "node.name": "alsa_output.casque", "node.description": "Casque"}}},
            {"id": 88, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink", "node.name": "alsa_output.piano"}}}
        ]"#;
        let sinks = metro::parse_sinks(dump);
        assert_eq!(sinks.len(), 2);
        assert_eq!(sinks[0].id, 52);
        assert_eq!(sinks[0].label, "Casque");
        // Sans description : le node.name sert de libellé.
        assert_eq!(sinks[1].label, "alsa_output.piano");
        assert!(metro::parse_sinks("pas du json").is_empty());
    }

    /// Détection dans /proc : le script ET un lanceur plausible (python/chrt/
    /// wrapper tempo) — un simple `cat metro1.2.py` n'est PAS un métronome.
    #[test]
    fn metro_cmdline_detecte_le_script() {
        assert!(metro::MetroState::cmdline_is_metro(b"python3\0metro1.2.py\0120\04/4\0yes\0"));
        assert!(metro::MetroState::cmdline_is_metro(b"chrt\0-f\095\0python3\0metro1.2.py\0120\04/4\0no\0"));
        assert!(metro::MetroState::cmdline_is_metro(b"/usr/bin/tempo\0120\04/4\0yes\0"));
        assert!(!metro::MetroState::cmdline_is_metro(b"cat\0metro1.2.py\0"));
        assert!(!metro::MetroState::cmdline_is_metro(b"chords-server-rs\0"));
        assert!(!metro::MetroState::cmdline_is_metro(b""));
    }

    /// GET /metro-state répond toujours (l'UI s'aligne dessus au montage).
    #[tokio::test]
    async fn api_metro_state_repond() {
        let app = build_app(test_state());
        let (s, b) = req(&app, "GET", "/metro-state", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.contains("\"running\""), "corps : {b}");
    }

    /// POST /metro-start : garde-fous AVANT tout lancement (400), et dry_run
    /// qui résout la commande sans rien démarrer.
    #[tokio::test]
    async fn api_metro_start_valide_et_refuse() {
        let app = build_app(test_state());
        let (s, b) = req(&app, "POST", "/metro-start",
            Some(serde_json::json!({"bpm": 120, "signature": "4/4/x"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "corps : {b}");
        assert!(b.contains("Signature"), "corps : {b}");

        let (s2, b2) = req(&app, "POST", "/metro-start",
            Some(serde_json::json!({"bpm": 5, "signature": "4/4"}))).await;
        assert_eq!(s2, StatusCode::BAD_REQUEST, "corps : {b2}");

        let (s3, b3) = req(&app, "POST", "/metro-start",
            Some(serde_json::json!({"bpm": 120, "signature": "4/4", "visual": true, "dry_run": true}))).await;
        assert_eq!(s3, StatusCode::OK, "corps : {b3}");
        assert!(b3.contains("\"cmd\""), "commande résolue : {b3}");
        assert!(b3.contains("metro1.2.py") || b3.contains("/tempo"), "commande : {b3}");
        assert!(b3.contains("\"running\":false"), "dry_run ne lance rien : {b3}");

        // Volume + sortie ciblée transmis à la commande.
        let (s4, b4) = req(&app, "POST", "/metro-start",
            Some(serde_json::json!({"bpm": 100, "signature": "3/4", "volume": 60,
                                   "sink": "alsa_output.usb-Casque", "dry_run": true}))).await;
        assert_eq!(s4, StatusCode::OK, "corps : {b4}");
        assert!(b4.contains("--volume 60"), "volume : {b4}");
        assert!(b4.contains("PIPEWIRE_NODE=alsa_output.usb-Casque"), "sink : {b4}");
    }

    /// GET /metro-devices : sorties proposées pour le clic (sinks PipeWire).
    #[tokio::test]
    async fn api_metro_devices_liste_les_sorties() {
        let app = build_app(test_state());
        let (s, b) = req(&app, "GET", "/metro-devices", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.contains("\"sinks\""), "corps : {b}");
    }

    /// POST /metro-stop est idempotent (200 même sans métronome en cours).
    #[tokio::test]
    async fn api_metro_stop_idempotent() {
        // ⚠️ Sur le poste de dev, ne JAMAIS stopper un métronome réellement en
        // cours (Eric peut jouer pendant les tests) : on saute ce cas.
        if !metro::MetroState::metro_pids().is_empty() {
            return;
        }
        let app = build_app(test_state());
        let (s, b) = req(&app, "POST", "/metro-stop", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.contains("\"ok\":true"), "corps : {b}");
    }

}

#[cfg(test)]
mod tts_tests {
    use crate::routes::misc::piper_synthesize;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;

    const FAKE_WAV: &[u8] = b"RIFF\x24\x00\x00\x00WAVEfmt ";

    /// Démarre un mini-serveur HTTP factice : vérifie que la requête contient
    /// le champ JSON "text" puis répond un WAV factice (comme Piper).
    fn start_fake_piper() -> (String, thread::JoinHandle<()>, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/synthesize");
        let received = Arc::new(AtomicBool::new(false));
        let received2 = received.clone();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                let mut buf = [0u8; 4096];
                let mut total = 0;
                // Lire jusqu'à recevoir le body JSON (la requête peut arriver
                // en plusieurs morceaux : headers puis corps).
                loop {
                    match stream.read(&mut buf[total..]) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            total += n;
                            if String::from_utf8_lossy(&buf[..total]).contains("Bonjour") {
                                break;
                            }
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf[..total]);
                if req.contains("\"text\"") && req.contains("Bonjour") {
                    received2.store(true, Ordering::Relaxed);
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    FAKE_WAV.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(FAKE_WAV);
            }
        });
        (url, handle, received)
    }

    #[test]
    fn piper_synthesize_recupere_le_wav_du_serveur() {
        let (url, handle, received) = start_fake_piper();
        let wav = piper_synthesize("Bonjour", &url).unwrap();
        handle.join().unwrap();
        assert!(received.load(Ordering::Relaxed), "le mock doit recevoir le JSON avec le champ text");
        assert_eq!(wav, FAKE_WAV);
    }

    #[test]
    fn piper_synthesize_erreur_si_serveur_injoignable() {
        let err = piper_synthesize("Bonjour", "http://127.0.0.1:1/synthesize");
        assert!(err.is_err());
    }

    #[test]
    fn piper_synthesize_erreur_si_reponse_vide() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/synthesize");
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let err = piper_synthesize("Bonjour", &url);
        handle.join().unwrap();
        assert!(err.is_err());
    }
}
