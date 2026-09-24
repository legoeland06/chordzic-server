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
mod click;
mod dsp;
mod engine;
mod external_render;
mod grilles;
mod host;
mod live_input;
mod midi_export;
mod midi;
mod metro;
mod mpe;
mod pads;
mod kits;
mod patterns;
mod presets;
mod reggae;
mod render;
mod riff;
mod samples;
mod util;
mod live_instrument;
mod walking;

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Json},
    routing::{delete, get, post},
    Router,
};
#[cfg(not(feature = "standalone"))]
use axum::response::Html;
use midir::MidiOutput;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tower_http::cors::CorsLayer;
use patterns::{groove_code, pat};
use midi::{
    apply_tracks, init_midi, note_midi, play_notes, rch, pb, cc, pc, no_mv, ChordEv, Live, LiveTrack,
    MidiHandle, TrackCfg as MidiTrackCfg,
};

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

/// Connexion MIDI vivante : handle midir + nom du port connecté.
/// Le nom contient le PID du client ALSA (ex: "FLUID Synth (1452036):…")
/// → il change à chaque redémarrage de FluidSynth, ce qui permet de
/// détecter une connexion devenue muette.
struct MidiLink {
    handle: MidiHandle,
    port: String,
}

impl Clone for MidiLink {
    fn clone(&self) -> Self {
        MidiLink {
            handle: Arc::clone(&self.handle),
            port: self.port.clone(),
        }
    }
}

/// État partagé du serveur, injecté dans chaque route via Axum State.
#[derive(Clone)]
struct AppState {
    /// Connexion MIDI vers FluidSynth (None si pas de port).
    /// Arc<Mutex<…>> pour permettre la RECONNEXION automatique depuis les
    /// handlers (la connexion meurt si FluidSynth redémarre).
    midi: Arc<Mutex<Option<MidiLink>>>,
    /// Génération de lecture MIDI (mode Navig) : chaque play incrémente,
    /// chaque thread vérifie que SA génération est toujours la courante avant
    /// de jouer → un stop/relance invalide proprement les anciennes lectures.
    midi_gen: Arc<std::sync::atomic::AtomicU64>,
    live: Arc<Live>,            // État live mutable partagé entre threads HTTP et audio
    soundfont: Option<String>,  // Chemin vers la SoundFont (pour render-wav)
    click: Arc<click::ClickState>, // Config du clic (mode rendu uniquement)
    /// Compensation de latence de l'entrée AUDIO (ms) — appliquée à la pose
    /// des prises de pistes audio (mode Navig) : le signal du piano arrive au
    /// navigateur avec quelques ms de délai matériel (USB/PipeWire) ; le clip
    /// est décalé PLUS TÔT de cette valeur pour rester calé sur la grille.
    audio_in_latency_ms: Arc<std::sync::atomic::AtomicU32>,
    /// Derniers WAV rendus pour la lecture SÉPARÉE (main, clic) + durée totale :
    /// un scrub (start_at) relance la lecture depuis l'offset SANS re-rendre
    /// (FluidSynth ≈ 3 s — le clic lane doit être instantané comme en MIDI).
    rendered_dual: Arc<Mutex<Option<(String, String, f64)>>>,
    /// Entrée MIDI live (notes tenues sur le clavier du pianiste) — sert la
    /// reconnaissance d'accords en mode Live (route GET /live-input).
    live_input: Arc<live_input::LiveInputState>,
    /// Moteur live (monitoring des notes du pianiste) — source au choix :
    /// thru MIDI (Roland GM, défaut), VST3 (Surge XT → audio USB →
    /// haut-parleurs du Roland) ou FluidSynth (SoundFont GM, son PC).
    live_instrument: Arc<live_instrument::LiveInstrumentState>,
    /// Lectures serveur des pads en cours (fichier → process ffplay) —
    /// route POST /pad-trigger (retrigger) ; POST /pad-stop coupe tout.
    pad_players: Arc<Mutex<HashMap<String, std::process::Child>>>,
    /// Dernier seed musical EFFECTIF utilisé par un rendu (render-notes /
    /// render-wav) : le live (play) le réutilise quand la requête n'en
    /// fournit pas → le mode Live joue EXACTEMENT ce que le mode Navig
    /// affiche (PianoRoll) et entend (WAV), au lieu d'un groove aléatoire
    /// différent à chaque lecture.
    last_seed: Arc<Mutex<Option<u64>>>,
    /// Process FluidSynth LIVE lancé par le serveur (changement de banque) :
    /// gardé pour un kill/wait propre au redémarrage suivant (pas de
    /// zombie). None = l'instance courante a été lancée par chordj.
    fluid_child: Arc<Mutex<Option<std::process::Child>>>,
    /// Métronome EXTERNE (script `metro1.2.py` d'Eric, via le wrapper `tempo`)
    /// lancé par le bouton du transport : un seul à la fois, sur le tempo et
    /// la signature du morceau (routes /metro-start|stop|state).
    metro: Arc<metro::MetroState>,
}

/// Ports MIDI disponibles, en cache (TTL ~250 ms) : l'énumération ALSA via
/// PipeWire est coûteuse (~ms) et le flux MPE envoie ~180 messages/s — la
/// re-scan à chaque message ferait s'empiler les gestes (bend saccadé).
static PORT_SCAN_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PORT_SCAN_CACHE: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn available_ports_cached() -> Vec<String> {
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
fn midi_send_raw(midi: &Arc<Mutex<Option<MidiLink>>>, msg: &[u8]) -> bool {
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

fn midi_send(state: &AppState, msg: &[u8]) -> bool {
    midi_send_raw(&state.midi, msg)
}

/// Envoie un message de MONITORING (notes du pianiste, sustain, modulations)
/// vers la cible active : moteur VST3 live si activé (→ Surge → audio USB →
/// haut-parleurs du Roland), sinon sortie MIDI (comportement historique :
/// thru / écho ✨ / Roland GM). Les envois de la SÉQUENCE (lecture de grille)
/// passent toujours par `midi_send` direct — le VST3 live ne capte QUE le
/// jeu du pianiste.
fn monitor_send(state: &AppState, msg: &[u8]) -> bool {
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
fn sig_code(s: &str) -> u16 {
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 2 {
        return 44; // Défaut 4/4 si format invalide
    }
    let top: u16 = parts[0].parse().unwrap_or(4);
    let bot: u16 = parts[1].parse().unwrap_or(4);
    top * 10 + bot
}

// ─── Requêtes ──────────────────────────────────────────────────────────

/// Événement de STRUCTURE envoyé par le frontend : balise de section ou
/// annotation `** …`, positionné en temps (beats). Le générateur y place
/// ses transitions (fill, crash de section, break).
#[derive(Deserialize)]
struct StructEvReq {
    beat: f64,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    mark: Option<String>,
    /// Fin de plage d'une annotation encadrante (`<DRUMS ONLY> … </…>`),
    /// en temps (exclusive). Absent = annotation ponctuelle (`** FILL`).
    #[serde(default)]
    end_beat: Option<f64>,
    /// Profondeur d'imbrication (0 = externe). La plus grande gagne.
    #[serde(default)]
    depth: u32,
}

/// Requête POST /play — lance la séquence d'accords.
///
/// Tous les champs ont des valeurs par défaut via serde, ce qui permet
/// d'envoyer des requêtes minimales (ex: juste la séquence).

/// Note personnalisée issue du PianoRoll frontend.
/// Utilisée pour remplacer les notes automatiques lors du rendu WAV.
#[derive(Clone, Debug, Deserialize)]
struct CustomNote {
    channel: u8,        // Canal MIDI (0=Lead, 2=Bass, 3=Nappes, 4=Accent, 9=Drums)
    start_time: f64,    // Position en beats
    pitch: u8,          // Note MIDI (0-127)
    duration: f64,      // Durée en beats
    velocity: u8,       // Vélocité (0-127)
}

#[derive(Deserialize)]
struct TonalityReq {
    /// Classe de hauteur de la tonique (0 = C).
    tonic: u8,
    /// Mode mineur (défaut : majeur).
    #[serde(default)]
    minor: bool,
}

#[derive(Deserialize)]
struct PlayReq {
    notes: Option<Vec<String>>,     // Notes à jouer immédiatement (pas de séquence)
    #[serde(default)]
    seq: Vec<ChordEv>,               // Séquence d'accords (nom préféré)
    #[serde(default)]
    sequence: Vec<ChordEv>,          // Séquence d'accords (alias, pour compatibilité)
    #[serde(default = "t120")]
    tempo: u32,                      // BPM (120 par défaut)
    #[serde(default)]
    click_in_render: bool,           // Clic intégré au rendu WAV (mode Navig)
    #[serde(default)]
    click_separate: bool,            // Clic séparé : réponse JSON {main_url, click_url}
    #[serde(default = "y")]
    drums: bool,                     // Drums activées
    #[serde(default = "y")]
    bass: bool,                      // Basse activée
    #[serde(default = "y")]
    arps: bool,                      // Arpèges/lead activés
    #[serde(default = "n")]
    nappes: bool,                    // Nappes activées
    #[serde(default = "s44")]
    sig: String,                     // Signature rythmique
    #[serde(default = "rk")]
    pattern: String,                 // Pattern drums
    /// GROOVE rythmique : "ternaire" (défaut — triolets de croches) ou
    /// "binaire" (croches — reggae skank, jazz rapide).
    #[serde(default = "ternaire")]
    groove: String,
    #[serde(default = "i51")]
    inst_val: u16,                   // Instrument lead (défaut = 51 = Synth Strings 1)
    loop_enabled: Option<bool>,      // Boucle activée ?
    tracks: Option<Vec<MidiTrackCfg>>, // Configuration des pistes
    walking: Option<bool>,           // Walking bass ?
    #[serde(default = "mv127")]
    master_vol: u8,                  // Volume master (0-127, défaut 127)
    #[serde(default)]
    seed: Option<u64>,               // Seed des choix musicaux (None = aléatoire)
    #[serde(default)]
    custom_notes: Vec<CustomNote>,    // Notes personnalisées du PianoRoll (optionnel)
    #[serde(default)]
    custom_channels: Vec<u8>,         // Canaux en mode PianoRoll (même vides) — les autres canaux jouent le mode classique
    #[serde(default)]
    structure: Vec<StructEvReq>,      // Structure (balises + annotations) — transitions du générateur
    #[serde(default)]
    reggae: crate::reggae::ReggaeVars, // Variabilité du style reggae (frontend 14/09)
    /// KIT DE BATTERIE PERSO (🥁) : nom du kit — la piste canal 9 est alors
    /// rendue avec les ÉCHANTILLONS du kit (v1.1) au lieu de FluidSynth.
    #[serde(default)]
    kit: Option<String>,
    /// KITS par canal (préférés au `kit` global) — multi-kit par piste de
    /// percussion (Eric 15/09/2026).
    #[serde(default)]
    kits: std::collections::HashMap<u8, String>,
    /// EXPORT MIDI — canal SOURCE d'UNE SEULE piste (boutons « par piste »).
    /// Absent = export MULTI-PISTES (SMF format 1, une piste par piste du
    /// projet). Eric 15/09/2026.
    #[serde(default)]
    midi_channel: Option<u8>,
    /// EXPORT MIDI — inclure aussi les pistes MUETTES (le mute ne concerne
    /// que la lecture ; défaut = false : on exporte ce qu'on entend).
    #[serde(default)]
    include_muted: bool,
    /// EXPORT MIDI — nom du morceau (piste conducteur + nom de fichier).
    #[serde(default)]
    filename: Option<String>,
    /// TONALITÉ détectée par l'ASSISTANT D'HARMONIE (frontend) — `{ tonic:
    /// 0-11, minor: bool }`. Le générateur s'en sert pour les figures
    /// diatoniques (motif de RIFF, approche de BREAK). Eric 15/09/2026.
    #[serde(default)]
    tonality: Option<TonalityReq>,
    /// EXTENSIONS DIATONIQUES des accords (option commutable, Eric 18/09/2026) :
    /// quand la tonalité est connue, les instruments d'ACCORD (nappes, comping
    /// piano, appuis Lead/Accent, STAB) ajoutent la 9e (puis la 6e) de la
    /// gamme à leur voicing. `false` (défaut) = approche standard.
    #[serde(default)]
    diatonic_ext: bool,
    /// ACCORDAGE A=432 Hz (Eric 22/09/2026) : le RENDU FluidSynth applique un
    /// RPN « Channel Fine Tuning » (−31,77 cents) sur chaque canal mélodique →
    /// A = 432 Hz au lieu de 440. `false` (défaut) = 440 Hz.
    #[serde(default)]
    use432: bool,
    #[serde(default)]
    start_at: Option<f64>,            // Position de départ (beats) pour la lecture MIDI
    #[serde(default)]
    loop_start: Option<f64>,          // Locator gauche (beats) — intervalle de boucle [L, R[
    #[serde(default)]
    loop_end: Option<f64>,            // Locator droit (beats) — intervalle de boucle [L, R[
    /// Export de section [L, R[ : début en beats — le WAV rendu est coupé
    /// à partir de cette position (les notes avant ne sont pas exportées).
    #[serde(default)]
    section_start: Option<f64>,
    /// Export de section [L, R[ : fin en beats — le rendu s'arrête à cette
    /// position (les notes après ne sont pas jouées).
    #[serde(default)]
    section_end: Option<f64>,
    #[serde(default)]
    exclude_channel: Option<u8>,     // Canal EXCLU de la lecture (play-along REC)
    #[serde(default)]
    rec_after_beats: Option<f64>,    // Décompte REC : active l'enregistrement
                                     // après N beats (même horloge que la lecture)
    /// Métronome EXTERNE (metro1.2.py) pour un ENREGISTREMENT : le serveur
    /// démarre le script à l'instant EXACT du 1er temps du décompte (pré-roll
    /// compris) et ne joue PAS son propre clic — le métronome fait le
    /// décompte ET continue de cliquer pendant la prise.
    #[serde(default)]
    metro_rec: Option<MetroRecReq>,
    /// Moteur de rendu pour /render-wav : "fluidsynth" (défaut) | "sfz" | "vst3".
    #[serde(default)]
    engine: Option<String>,
    /// Instruments par canal pour le rendu non-FluidSynth.
    /// Format accepté : "chemin" (moteur = `engine` global) OU
    /// {"engine": "sfz"|"vst3", "path": "chemin"} (moteur par canal).
    /// Exemple : {"9": {"engine":"sfz", "path":"/chemin/ALL.sfz"}}.
    #[serde(default)]
    instruments: Option<std::collections::HashMap<u8, serde_json::Value>>,
}

/// Paramètres du métronome externe pour un enregistrement (voir PlayReq).
#[derive(serde::Deserialize, Serialize, Clone)]
pub struct MetroRecReq {
    /// Sortie audio du métronome (sink PipeWire ; vide/absent = défaut système).
    #[serde(default)]
    pub sink: Option<String>,
    /// Volume du clic (0-100, défaut 100).
    #[serde(default)]
    pub volume: Option<u8>,
    /// Fenêtre du script (visualiseur).
    #[serde(default)]
    pub visual: bool,
    /// Pré-roll avant le premier clic (ms) — temps de démarrage du script.
    #[serde(default)]
    pub preroll_ms: Option<u64>,
}

/// Réponse standardisée du serveur.
#[derive(Serialize)]
struct Rsp {
    status: String,
}

/// Requête POST /config — modifie la configuration en temps réel.
///
/// Tous les champs sont Option, on ne modifie que ce qui est présent.
#[derive(Deserialize)]
struct Cfg {
    drums: Option<bool>,
    bass: Option<bool>,
    arpeggios: Option<bool>,
    nappes: Option<bool>,
    pattern: Option<String>,
    groove: Option<String>,
    tempo: Option<u16>,
    sig: Option<String>,
    instrument: Option<u16>,
    tracks: Option<Vec<MidiTrackCfg>>,
    walking: Option<bool>,
    master_vol: Option<u8>,
    use432: Option<bool>,
}

// ─── Valeurs par défaut pour serde ──────────────────────────────────────

fn t120() -> u32 { 120 }
fn y() -> bool { true }
fn n() -> bool { false }
fn rk() -> String { "rock".to_string() }
fn ternaire() -> String { "ternaire".to_string() }
fn s44() -> String { "4/4".to_string() }
fn i51() -> u16 { 51 }
fn nv() -> u8 { 100 }
fn nd() -> u64 { 400 }
fn mv127() -> u8 { 127 }

// ─── Notes depuis ChordEv ──────────────────────────────────────────────

/// Extrait les notes MIDI depuis un ChordEv (en ignorant les silences).
fn notes_from_ev(e: &ChordEv) -> Vec<u8> {
    let mut v = vec![];
    for n in &e.notes {
        if let Ok(x) = note_midi(n) {
            v.push(x);
        }
    }
    v
}

// ─── Routes ────────────────────────────────────────────────────────────

/// GET / — Page d'accueil.
///
/// En mode standalone (frontend embarqué), cette route n'est pas utilisée
/// car tout le routage frontend est géré par `frontend_embed::serve`.
/// En mode dev, elle sert le vieil index.html statique.
#[cfg(not(feature = "standalone"))]
async fn idx() -> impl IntoResponse {
    Html(include_str!("../static/index.html"))
}

/// POST /play — Lance la lecture live.
///
/// 1. Met à jour l'état live (tempo, pattern, signature, mutes)
/// 2. Si des tracks sont fournis, les applique
/// 3. Si des loops WAV sont actifs, lance la boucle correspondante
/// 4. Si une séquence est fournie → lance `play_seq` dans un thread
/// 5. Sinon si des notes sont fournies → lance `play_notes`
async fn play(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
    let lv = &s.live;

    // ── Config ──────────────────────────────────────────────────
    if b.tempo > 0 {
        lv.tempo.store(b.tempo as u16, std::sync::atomic::Ordering::Relaxed);
    }
    lv.sig.store(sig_code(&b.sig), std::sync::atomic::Ordering::Relaxed);
    lv.pattern.store(pat(&b.pattern), std::sync::atomic::Ordering::Relaxed);
    lv.groove.store(groove_code(&b.groove), std::sync::atomic::Ordering::Relaxed);
    lv.stop.store(false, std::sync::atomic::Ordering::Relaxed);

    if let Some(w) = b.walking {
        lv.walking.store(w, std::sync::atomic::Ordering::Relaxed);
    }

    // Appliquer la configuration des pistes si fournie
    if let Some(ref t) = b.tracks {
        apply_tracks(lv, t);
    }

    // Si pas de tracks, utiliser les flags simples (drums, bass, arps, nappes)
    if b.tracks.is_none() {
        let mut tracks = lv.tracks.lock().unwrap();
        if let Some(t) = tracks.iter_mut().find(|t| t.channel == 0) {
            t.program.store(b.inst_val, std::sync::atomic::Ordering::Relaxed);
            t.mute.store(!b.arps, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(t) = tracks.iter_mut().find(|t| t.channel == 2) {
            t.mute.store(!b.bass, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(t) = tracks.iter_mut().find(|t| t.channel == 3) {
            t.mute.store(!b.nappes, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(t) = tracks.iter_mut().find(|t| t.channel == 9) {
            t.mute.store(!b.drums, std::sync::atomic::Ordering::Relaxed);
        }
    }

    let do_loop = b.loop_enabled.unwrap_or(false);

    // Un nouveau Play remplace TOUTE lecture en cours, y compris la lecture
    // double canaux (mode clic « Sortie ») éventuellement lancée sur le PC —
    // indispensable quand on déclenche depuis un autre appareil (sinon le
    // résidu de l'ancienne boucle continue par-dessus).
    click::stop_dual();

    // Déterminer la source des événements (seq ou sequence, pour compatibilité)
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };

    // ── Lancer le thread audio ──────────────────────────────────
    let link = s.midi.lock().unwrap().clone(); // Option<MidiLink>
    if let Some(link) = link {
        let h2 = link.handle;

        // Séquence d'accords ou notes immédiates ?
        if !ev.is_empty() {
            // 🎯 MODE LIVE ≡ MODE NAVIG : le Live joue les notes de
            // generate_notes (le MÊME moteur que le Navig — render-wav /
            // navig-play-midi), au lieu de play_seq qui ré-implémentait la
            // génération en temps réel et divergeait (grooves, timing,
            // instruments). Le seed de session est réutilisé → mêmes notes
            // EXACTES que l'affichage et le WAV. Le pianiste continue de
            // passer par live_input (thru/écho, indépendant).
            let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
            apply_session_seed(&s, &mut rcfg, false);
            let all_notes = build_all_notes(&b, &notes_arrays, &beats, &rcfg);
            if all_notes.is_empty() {
                return (StatusCode::BAD_REQUEST, "Aucune note à jouer").into_response();
            }
            let gen = s.midi_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let start_at = b.start_at.unwrap_or(0.0);
            let total_beats = all_notes.iter()
                .map(|n| n.start_time + n.duration).fold(0.0, f64::max);
            let loop_start = b.loop_start.unwrap_or(0.0);
            let loop_end = b.loop_end.unwrap_or(0.0);
            let loop_end = if loop_end > loop_start + 0.01 { loop_end } else { total_beats };
            midi_play_custom(
                h2.clone(),
                all_notes,
                rcfg.tracks.to_vec(),
                b.tempo,
                start_at,
                gen,
                s.midi_gen.clone(),
                s.click.clone(),
                sig_code(&b.sig),
                total_beats,
                // Volume réel du Live (réglé via le fader → /config) — le
                // frontend mode Live n'envoie pas master_vol dans /play.
                lv.master_vol.load(std::sync::atomic::Ordering::Relaxed),
                do_loop,
                loop_start,
                loop_end,
                b.rec_after_beats,
                s.live_input.rec.clone(),
                b.click_in_render || b.click_separate, // clic serveur seulement si demandé (comportement play_seq)
                s.metro.clone(),
                b.metro_rec.clone(),
            );
        } else if let Some(ref n) = b.notes {
            let v = n.clone();
            let l2 = Arc::clone(lv);
            std::thread::spawn(move || {
                let mv = l2.master_vol.load(std::sync::atomic::Ordering::Relaxed);
                if let Ok(mut c) = h2.lock() {
                    play_notes(&mut c, &v, mv);
                }
            });
        }
    }

    (StatusCode::OK, axum::Json(Rsp {
        status: "ok".into(),
    })).into_response()
}

/// POST /config — Modifie la configuration en temps réel.
async fn conf(State(s): State<AppState>, Json(b): Json<Cfg>) -> impl IntoResponse {
    let lv = &s.live;

    if let Some(ref t) = b.tracks {
        apply_tracks(lv, t);
    }

    if let Some(v) = b.drums {
        if let Some(t) = lv.tracks.lock().unwrap().iter_mut().find(|t| t.channel == 9) {
            t.mute.store(!v, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Some(v) = b.bass {
        if let Some(t) = lv.tracks.lock().unwrap().iter_mut().find(|t| t.channel == 2) {
            t.mute.store(!v, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Some(v) = b.arpeggios {
        if let Some(t) = lv.tracks.lock().unwrap().iter_mut().find(|t| t.channel == 0) {
            t.mute.store(!v, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Some(v) = b.nappes {
        if let Some(t) = lv.tracks.lock().unwrap().iter_mut().find(|t| t.channel == 3) {
            t.mute.store(!v, std::sync::atomic::Ordering::Relaxed);
        }
    }

    if let Some(ref p) = b.pattern {
        lv.pattern.store(pat(p), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(ref g) = b.groove {
        lv.groove.store(groove_code(g), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(t) = b.tempo {
        lv.tempo.store(t, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(ref sg) = b.sig {
        lv.sig.store(sig_code(sg), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(iv) = b.instrument {
        if let Some(t) = lv.tracks.lock().unwrap().iter_mut().find(|t| t.channel == 0) {
            t.program.store(iv, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Some(w) = b.walking {
        lv.walking.store(w, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(m) = b.master_vol {
        lv.master_vol.store(m, std::sync::atomic::Ordering::Relaxed);
    }

    // Accordage 432Hz
    if let Some(u) = b.use432 {
        let was = lv.use432.swap(u, std::sync::atomic::Ordering::Relaxed);
        if was != u {
            let link = s.midi.lock().unwrap().clone();
            if let Some(link) = link {
                if let Ok(mut c) = link.handle.lock() {
                    for &ch in &[0u8, 2, 3, 4] {
                        pb(&mut c, ch, if u { 6881 } else { 8192 });
                    }
                }
            }
        }
    }

    Json(Rsp {
        status: "ok".into(),
    })
}

/// POST /stop — Arrête la lecture live.
async fn stop(State(s): State<AppState>) -> impl IntoResponse {
    s.live.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    // Invalide aussi les lectures midi_play_custom (mode Live unifié et
    // navig-play-midi) — un Stop doit tout couper instantanément.
    s.midi_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Coupe aussi la lecture double canaux (mode clic « Sortie », navig-play) :
    // sinon une boucle lancée sur le PC continue de tourner par-dessus les
    // arrêts/reprises venus d'un autre appareil (smartphone/tablette).
    click::stop_dual();
    // État de reconnaissance d'accords remis à zéro : les notes encore
    // tenues (ou résiduelles) après l'arrêt ne doivent PAS déclencher
    // d'insertion automatique dans la grille (bug « le dernier accord
    // entendu s'injecte tout seul après le bouton Stop »).
    s.live_input.active.lock().unwrap().clear();
    let link = s.midi.lock().unwrap().clone();
    if let Some(link) = link {
        if let Ok(mut c) = link.handle.lock() {
            rch(&mut c); // All Notes Off sur tous les canaux
        }
    }
    Json(serde_json::json!({"status": "stopped"}))
}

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

    let rcfg = render_cfg_from_req(b);

    (notes_arrays, beats, rcfg)
}


/// **Mapping UNIQUE `PlayReq` → `RenderCfg`** (pistes, structure et les quinze
/// champs de génération). Un seul endroit à toucher quand un paramètre de
/// rendu est ajouté ; le test `render_cfg_from_req_alimente_tous_les_champs`
/// échoue si un champ du `RenderCfg` reste au défaut après le mapping.
fn render_cfg_from_req(b: &PlayReq) -> render::RenderCfg {
    let tracks: Vec<render::TrackCfg> = if let Some(ref tcfg) = b.tracks {
        // Liste EXACTE des pistes actives envoyée par le frontend (dynamique :
        // ajout/suppression de pistes). Les canaux absents sont traités comme
        // muets par generate_notes (lookup `map_or(false)`).
        tcfg.iter().map(|tc| render::TrackCfg {
            channel: tc.channel,
            program: tc.program.unwrap_or(0),
            volume: tc.volume.unwrap_or(100),
            mute: tc.mute.unwrap_or(false),
            drums: tc.drums.unwrap_or(false),
            bank_msb: tc.bank_msb.unwrap_or(0),
            bank_lsb: tc.bank_lsb.unwrap_or(0),
            fx: tc.effects.unwrap_or_default(),
        }).collect()
    } else {
        // Anciens clients / API directe : 6 rôles par défaut avec flags simples
        vec![
            render::TrackCfg { channel: 0, program: b.inst_val, volume: 60, mute: !b.arps, bank_msb: 0, bank_lsb: 0, fx: Default::default(), drums: false },
            render::TrackCfg { channel: 2, program: 33, volume: 70, mute: !b.bass, bank_msb: 0, bank_lsb: 0, fx: Default::default(), drums: false },
            render::TrackCfg { channel: 3, program: 48, volume: 60, mute: !b.nappes, bank_msb: 0, bank_lsb: 0, fx: Default::default(), drums: false },
            render::TrackCfg { channel: 9, program: 1, volume: 90, mute: !b.drums, bank_msb: 0, bank_lsb: 0, fx: Default::default(), drums: false },
            render::TrackCfg { channel: 4, program: 2, volume: 50, mute: false, bank_msb: 0, bank_lsb: 0, fx: Default::default(), drums: false },
            // PERCUS : piste drums canal ≠ 9 — générée en reggae/jazz
            // (volume 80 — vélocité globale doublée au rendu).
            render::TrackCfg { channel: 1, program: 0, volume: 80, mute: false, bank_msb: 0, bank_lsb: 0, fx: Default::default(), drums: true },
        ]
    };

    let structure: Vec<render::StructEv> = b.structure.iter().map(|e| render::StructEv {
        beat: e.beat,
        tag: e.tag.clone(),
        mark: e.mark.clone(),
        end_beat: e.end_beat,
        depth: e.depth,
    }).collect();


    render::RenderCfg::builder()
        .tempo(b.tempo)
        .pattern(b.pattern.clone())
        .groove(b.groove.clone())
        .walking(b.walking.unwrap_or(false))
        .sig(b.sig.clone())
        .lead_inst(b.inst_val)
        .seed(b.seed)
        .structure(structure)
        .reggae(b.reggae)
        .kit(b.kit.clone())
        .kits(b.kits.clone())
        .tracks(tracks)
        .tonality(b.tonality.as_ref().map(|t| render::Tonality {
            tonic: t.tonic % 12,
            minor: t.minor,
        }))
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

/// POST /render-notes — notes générées par le mode classique (base PianoRoll).
///
/// Renvoie la liste des notes MIDI (channel, start_time, pitch, duration,
/// velocity — en beats) que le mode classique jouerait pour la séquence et
/// la configuration données. Le frontend s'en sert pour pré-remplir les
/// PianoRolls de chaque piste.
async fn render_notes(
    State(s): State<AppState>,
    Json(b): Json<PlayReq>,
) -> impl IntoResponse {
    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    // Seed de session : l'affichage (PianoRoll) définit le groove de référence.
    apply_session_seed(&s, &mut rcfg, true); // fresh : nouveau groove à chaque pré-remplissage
    let notes = render::generate_notes(&notes_arrays, &beats, &rcfg);
    // Le seed EFFECTIF est renvoyé : le frontend (et les tests) peuvent
    // vérifier que la lecture (render-wav) réutilise bien le seed de
    // l'affichage.
    let seed_eff = rcfg.seed.unwrap_or(0);
    axum::Json(serde_json::json!({ "notes": notes, "seed": seed_eff }))
}

/// POST /export-midi — EXPORT MIDI de l'arrangement (Eric 15/09/2026).
///
/// Body = même `PlayReq` que `/render-wav` ; réponse = fichier `.mid`
/// (`Content-Disposition`). Deux modes :
///  - `midi_channel` ABSENT → **SMF format 1** : une piste par piste du projet
///    (nommée d'après son libellé), tempo + signature dans une piste
///    conducteur ;
///  - `midi_channel: n` → **SMF format 0** d'UNE seule piste (export « par
///    piste ») ; l'export explicite d'une piste ignore son mute.
///
/// `include_muted` : exporter aussi les pistes muettes (défaut = non, on
/// exporte ce qu'on entend). Le seed de session est réutilisé : le MIDI
/// exporté correspond exactement à la lecture courante.
async fn export_midi(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    apply_session_seed(&s, &mut rcfg, false);
    // ⚠️ Le GÉNÉRATEUR saute les pistes MUETTES : pour exporter tout le projet
    // (option « inclure les pistes muettes » ou export explicite d'une piste),
    // on lève le mute PENDANT la génération, puis on restaure les mutes
    // d'origine pour le filtrage des pistes (un export par défaut = ce qu'on
    // entend).
    let orig_mute: Vec<bool> = rcfg.tracks.iter().map(|t| t.mute).collect();
    let want_all = b.include_muted || b.midi_channel.is_some();
    if want_all {
        for t in rcfg.tracks.iter_mut() {
            t.mute = false;
        }
    }
    let notes = build_all_notes(&b, &notes_arrays, &beats, &rcfg);
    if want_all {
        for (t, m) in rcfg.tracks.iter_mut().zip(orig_mute.iter()) {
            t.mute = *m;
        }
    }
    let raw_song = b
        .filename
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "morceau".to_string());
    // Le NOM AFFICHÉ (piste conducteur) reste lisible ; seul le nom de
    // fichier est assaini (« Test MIDI » → « Test_MIDI.mid »).
    let song = midi_export::safe_file_stem(&raw_song);
    // Libellés des pistes (« Lead », « Drums »…) — ils NOMMENT les MTrk du
    // fichier, donc le DAW retrouve les pistes du projet.
    let labels: std::collections::HashMap<u8, String> = b
        .tracks
        .as_ref()
        .map(|v| {
            v.iter()
                .filter_map(|tc| tc.label.as_ref().map(|l| (tc.channel, l.clone())))
                .collect()
        })
        .unwrap_or_default();

    let (data, file_stem) = match b.midi_channel {
        Some(ch) => {
            let all = midi_export::build_export_tracks(&notes, &rcfg.tracks, true, &labels);
            match all.iter().find(|t| t.src_channel == ch) {
                Some(t) => {
                    let stem = format!("{}_{}", song, midi_export::safe_file_stem(&t.name));
                    (midi_export::smf_single(t, rcfg.tempo, &rcfg.sig, &raw_song), stem)
                }
                None => {
                    return (
                        StatusCode::NOT_FOUND,
                        axum::Json(serde_json::json!({
                            "ok": false,
                            "error": "cette piste n'a aucune note à exporter"
                        })),
                    )
                        .into_response();
                }
            }
        }
        None => {
            let all = midi_export::build_export_tracks(&notes, &rcfg.tracks, b.include_muted, &labels);
            if all.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(serde_json::json!({"ok": false, "error": "rien à exporter"})),
                )
                    .into_response();
            }
            (midi_export::smf_format1(&all, rcfg.tempo, &rcfg.sig, &raw_song), song)
        }
    };

    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("audio/midi"),
    );
    if let Ok(v) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{file_stem}.mid\"")) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    (headers, data).into_response()
}

/// POST /note — audition d'une note en direct (preview PianoRoll).
///
/// Joue immédiatement une note sur le canal demandé via FluidSynth
/// (note on + note off après `duration_ms`). Le program de la piste
/// configurée est appliqué avant la note (sauf drums, kit fixe).
#[derive(Deserialize)]
struct NoteReq {
    channel: u8,
    pitch: u8,
    #[serde(default = "nv")]
    velocity: u8,
    #[serde(default = "nd")]
    duration_ms: u64,
}

async fn note(State(s): State<AppState>, Json(b): Json<NoteReq>) -> impl IntoResponse {
    let (prog, is_drum, bank_msb, bank_lsb) = {
        let tracks = s.live.tracks.lock().unwrap();
        match tracks.iter().find(|t| t.channel == b.channel) {
            Some(t) => (
                Some(t.program.load(std::sync::atomic::Ordering::Relaxed)),
                t.drums.load(std::sync::atomic::Ordering::Relaxed),
                t.bank_msb.load(std::sync::atomic::Ordering::Relaxed),
                t.bank_lsb.load(std::sync::atomic::Ordering::Relaxed),
            ),
            None => (None, false, 0, 0),
        }
    };
    let ch = b.channel;
    let pitch = b.pitch;
    let vel = b.velocity.min(127);
    let dur = b.duration_ms.min(5000);
    std::thread::spawn(move || {
        // Piste percussion : la note est jouée sur le canal drums natif (9)
        // — le kit sonne quel que soit le canal de saisie de la piste.
        let out_ch = if is_drum && ch != 9 { 9 } else { ch };
        if let Some(p) = prog {
            if out_ch != 9 {
                // Program change (instrument)
                midi_send(&s, &[0xC0 | out_ch, p as u8]);
            } else if bank_msb != 0 || bank_lsb != 0 {
                // Kit drums alternatif (banque choisie) : bank select + program
                midi_send(&s, &[0xB0 | 9, 0, bank_msb]);
                midi_send(&s, &[0xB0 | 9, 32, bank_lsb]);
                midi_send(&s, &[0xC0 | 9, p as u8]);
            }
        }
        // Note On → Note Off après `dur` ms. Si l'envoi échoue
        // (connexion morte), midi_send reconnecte automatiquement.
        if midi_send(&s, &[0x90 | out_ch, pitch, vel]) {
            std::thread::sleep(std::time::Duration::from_millis(dur));
            midi_send(&s, &[0x90 | out_ch, pitch, 0]);
        }
    });
    Json(Rsp { status: "ok".into() })
}

/// POST /piano-note — LivePiano cliquable : note-on / note-off envoyée au
/// périphérique (Roland) comme un vrai appui de touche.
///
/// `channel` optionnel : canal cible (piste sélectionnée en mode Navig) ;
/// sinon le canal d'écho configuré ; sinon canal 1 (0). Si le canal
/// correspond à une piste drums, la note part sur le canal drums natif (9).
#[derive(Deserialize)]
struct PianoNoteReq {
    pitch: u8,
    #[serde(default = "nv")]
    velocity: u8,
    on: bool,
    channel: Option<u8>,
}

async fn piano_note(State(s): State<AppState>, Json(b): Json<PianoNoteReq>) -> impl IntoResponse {
    let pitch = b.pitch;
    let vel = b.velocity.min(127);
    let on = b.on;
    let mut channel = b.channel.or_else(|| {
        s.live_input.echo.lock().unwrap().channel
    }).unwrap_or(0) & 0x0F;
    // Piste drums : note sur le canal drums natif (9) quel que soit le canal.
    {
        let tracks = s.live.tracks.lock().unwrap();
        if let Some(t) = tracks.iter().find(|t| t.channel == channel) {
            if t.drums.load(std::sync::atomic::Ordering::Relaxed) && channel != 9 {
                channel = 9;
            }
        }
    }
    monitor_send(&s, &live_input::piano_note_message(pitch, vel, on, channel));
    Json(Rsp { status: "ok".into() })
}

/// POST /render-wav — Rendu batch d'une séquence en WAV.
async fn render_wav(
    State(s): State<AppState>,
    Json(b): Json<PlayReq>,
) -> impl IntoResponse {
    use axum::http::HeaderMap;

    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };

    if ev.is_empty() && b.custom_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Séquence vide — rien à rendre").into_response();
    }

    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    // Seed de session : le WAV joue le MÊME groove que l'affichage (le
    // dernier render-notes a fixé le seed de référence).
    apply_session_seed(&s, &mut rcfg, false); // réutilise le seed de session (cohérence affichage ↔ son)

    // ── Choix du mode de rendu ─────────────────────────────
    // Si des notes personnalisées (PianoRoll) sont fournies, on les
    // utilise directement. Sinon, rendu classique par accord.
    let (smf, total_beats, all_notes) = if !b.custom_notes.is_empty() || !b.custom_channels.is_empty() {
        // Canaux en mode PianoRoll : même sans notes (pianoRoll vidé) → muets
        let custom_channels: std::collections::HashSet<u8> = b.custom_channels.iter()
            .copied()
            .chain(b.custom_notes.iter().map(|n| n.channel))
            .collect();

        // Notes classiques (toutes pistes) — on garde celles des canaux NON custom
        let classic = render::generate_notes(&notes_arrays, &beats, &rcfg);
        let mut merged: Vec<render::CustomNote> = classic.into_iter()
            .filter(|n| !custom_channels.contains(&n.channel))
            .collect();

        // Notes personnalisées du PianoRoll (canaux custom) — vélocité
        // scalée par le volume de la piste (le mute est filtré plus bas
        // dans generate_smf_from_custom)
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

        let tracks: Vec<render::TrackCfg> = rcfg.tracks.to_vec();
        let smf = render::generate_smf_from_custom(&merged, &tracks, b.tempo as u16, rcfg.use432);
        let tb = merged.iter()
            .map(|n| n.start_time + n.duration)
            .fold(0.0, f64::max);
        (smf, tb, merged)
    } else {
        let smf = render::generate_smf_fmt0(&notes_arrays, &beats, &rcfg);
        let tb = beats.iter().sum();
        let classic = render::generate_notes(&notes_arrays, &beats, &rcfg);
        (smf, tb, classic)
    };

    // Utiliser la SoundFont détectée automatiquement
    let sf_path = s.soundfont.as_deref().unwrap_or(
        "/usr/share/sounds/sf3/MuseScore_General_Full.sf3"
    );

    // Durée totale en secondes — limitée à la section [L, R[ si demandée
    // (l'export entre les locators ne rend que la partie utile).
    // ⚠️ Grille EFFECTIVE : tempo MIDI arrondi à la µs (floor(60e6/tempo)) —
    // la même que le meta event du SMF → la durée est un multiple exact de la
    // mesure réelle (sinon la fin du morceau et le wrap décrochent du sample).
    let tempo_us = tempo_us_of(b.tempo);
    let mut end_beats = b
        .section_end
        .map(|e| e.min(total_beats).max(0.0))
        .unwrap_or(total_beats);
    // 🥁 BOUCLE [L, R[ : le buffer de lecture doit COUVRIR R — sinon, quand R
    // tombe après la dernière note (locator droit en fin de grille), la boucle
    // se coupe 1 temps (ou 1/2) avant la fin. Le silence manquant est ajouté
    // par `trim_to_duration`. Borné à 4 mesures au-delà du morceau (garde-fou
    // mémoire).
    if b.loop_enabled.unwrap_or(false) {
        if let Some(le) = b.loop_end {
            end_beats = end_beats.max(le.min(total_beats + 16.0));
        }
    }
    let duration_sec = end_beats * tempo_us / 1e6;

    // ── Rendu : moteur FluidSynth (historique) ou instruments libres ──
    // (`engine`: "fluidsynth" défaut | "sfz" | "vst3` ; `instruments`:
    // canal → chemin .sfz ou .vst3 — les canaux absents tombent en FluidSynth).
    let mode = b.engine.as_deref().unwrap_or("fluidsynth");
    // Un KIT DE BATTERIE perso (🥁) impose le chemin « par piste + mixage »
    // (c'est là que la piste canal 9 est rendue depuis les échantillons).
    // ⚠️ Seulement si `all_notes` porte des notes : sinon le chemin mixé
    // n'aurait aucune piste à rendre (repli sur le rendu SMF classique).
    let has_fx = rcfg.tracks.iter().any(|t| !t.fx.is_off())
        || (rcfg.kit.is_some() && !all_notes.is_empty());
    let render_result = if mode == "fluidsynth" {
        if has_fx {
            render::render_wav_mixed(&all_notes, &rcfg, sf_path, duration_sec, b.master_vol)
        } else {
            render::render_wav(&smf, sf_path, duration_sec, b.master_vol)
        }
    } else {
        let Some(insts) = b.instruments.as_ref() else {
            return (
                StatusCode::BAD_REQUEST,
                format!("Moteur '{mode}' : fournis `instruments` (canal → chemin .sfz/.vst3)"),
            )
                .into_response();
        };
        let emap: std::collections::HashMap<u8, engine::Engine> = insts
            .iter()
            .map(|(ch, v)| {
                let e = if let Some(obj) = v.as_object() {
                    // Forme étendue : {"engine": "sfz"|"vst3"|"sf2", "path": ...}
                    let eng = obj
                        .get("engine")
                        .and_then(|e| e.as_str())
                        .unwrap_or(mode);
                    let raw = obj.get("path").and_then(|p| p.as_str()).unwrap_or("");
                    // Chemins normalisés : ~/ expandu, .fxp relatif résolu
                    // dans patches_factory (le frontend peut envoyer un
                    // chemin relatif au HOME).
                    let path = live_instrument::resolve_instrument_path(eng, raw);
                    match eng {
                        "sfz" => engine::Engine::Sfz(path),
                        "vst3" => engine::Engine::Vst3(path),
                        "sf2" => engine::Engine::Sf2(path),
                        _ => engine::Engine::FluidSynth,
                    }
                } else if let Some(s) = v.as_str() {
                    // Forme simple : chemin seul → moteur global `mode`
                    let path = live_instrument::resolve_instrument_path(mode, s);
                    match mode {
                        "sfz" => engine::Engine::Sfz(path),
                        "vst3" => engine::Engine::Vst3(path),
                        "sf2" => engine::Engine::Sf2(path),
                        _ => engine::Engine::FluidSynth,
                    }
                } else {
                    engine::Engine::FluidSynth
                };
                (*ch, e)
            })
            .collect();
        engine::render_wav_with_engine(
            &all_notes,
            &rcfg,
            &emap,
            duration_sec,
            b.master_vol,
            sf_path,
        )
    };

    match render_result {
        Ok(mut wav) => {
            // ── Clic (mode Navig) ────────────────────────────────────
            // Deux modes au choix :
            //  - MIXÉ (« Dans le rendu ») : le clic est rendu à part puis
            //    MÉLANGÉ au WAV principal → synchro échantillon-parfaite.
            //  - SÉPARÉ (sortie dédiée) : 2 WAV (main + clic) écrits en
            //    temp → réponse JSON ; le serveur jouera le clic sur la
            //    sortie choisie (POST /navig-click-start) pendant que le
            //    navigateur joue le main.
            let click_cfg = click::load(&s.click);
            // Priorité aux flags EXPLICITES de la requête ; la config globale
            // (ClickControl) ne sert que de défaut. Avant : OR → une requête
            // click_in_render=true était ignorée si un out_device était posé
            // (réponse « séparé » au lieu d'un WAV mixé).
            let mix_click = if b.click_in_render {
                true
            } else if b.click_separate {
                false
            } else {
                click_cfg.in_render
            };
            let sep_click = if b.click_separate {
                true
            } else if b.click_in_render {
                false
            } else {
                click_cfg.out_device.is_some() && !click_cfg.in_render
            };
            let mut sep_names: Option<(String, String)> = None;
            if mix_click || sep_click {
                let bars = (sig_code(&b.sig) / 10).max(1) as u64;
                let click_smf = render::generate_click_smf(
                    b.tempo.max(1) as u16,
                    bars,
                    total_beats,
                    click_cfg.accent,
                    click_cfg.sound,
                );
                let cwav = match render::render_wav(&click_smf, sf_path, duration_sec, 127) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("   ⚠️ Clic : rendu clic échoué ({})", e);
                        Vec::new()
                    }
                };
                if !cwav.is_empty() {
                    if sep_click {
                        // Mode SÉPARÉ : 2 WAV en temp → le frontend récupère
                        // les URLs, joue le main, et déclenche le clic serveur.
                        // (les fichiers sont écrits APRÈS le slice de section.)
                        let dir = std::env::temp_dir().join("chordj_rendered");
                        let _ = std::fs::create_dir_all(&dir);
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        let main_name = format!("navig_{}_main.wav", ts);
                        let click_name = format!("navig_{}_click.wav", ts);
                        let _ = std::fs::write(dir.join(&main_name), &wav);
                        let _ = std::fs::write(dir.join(&click_name), &cwav);
                        sep_names = Some((main_name, click_name));
                    } else {
                        // Mode MIXÉ : synchro parfaite par construction
                        let gain = (click_cfg.volume as f32 / 100.0) * 1.0;
                        match render::mix_wavs(&wav, &cwav, gain) {
                            Ok(mixed) => wav = mixed,
                            Err(e) => eprintln!("   ⚠️ Clic : mix échoué ({})", e),
                        }
                    }
                }
            }

            // ── Export de section [L, R[ : coupe le début (les notes avant
            // le locator gauche ne sont pas exportées — la fin est déjà
            // limitée par la durée de rendu calculée plus haut).
            if let Some(start) = b.section_start {
                let start_sec = start.max(0.0) * tempo_us / 1e6;
                wav = render::slice_wav_from(&wav, start_sec);
            }

            // Mode clic SÉPARÉ : la réponse JSON part après le slice (le
            // main écrit reflète la section demandée).
            if let Some((main_name, click_name)) = sep_names {
                let dir = std::env::temp_dir().join("chordj_rendered");
                let _ = std::fs::write(dir.join(&main_name), &wav);
                let json = serde_json::json!({
                    "main_url": format!("/rendered/{}", main_name),
                    "click_url": format!("/rendered/{}", click_name),
                    "duration_sec": duration_sec,
                });
                return (StatusCode::OK, axum::Json(json)).into_response();
            }

            let mut headers = HeaderMap::new();
            headers.insert(
                "Content-Type",
                "audio/wav".parse().unwrap(),
            );
            (StatusCode::OK, headers, wav).into_response()
        }
        Err(e) => {
            (StatusCode::INTERNAL_SERVER_ERROR, e).into_response()
        }
    }
}
// ─── Bounce multitrack (mode PostProd) ─────────────────────────────────

/// Fichier WAV temporaire d'une piste (bounce multitrack).
#[derive(Serialize)]
struct RenderedTrackFile {
    channel: u8,
    program: u16,
    url: String,
}

/// Réponse de `POST /render-tracks`.
#[derive(Serialize)]
struct RenderTracksResp {
    tracks: Vec<RenderedTrackFile>,
    duration_sec: f64,
    tempo: u16,
    sig: String,
    /// Gain master par défaut (normalisation au pic du mix Navig) : le
    /// frontend PostProd l'applique pour retrouver le même niveau qu'en
    /// mode Navig au premier Play, avant ajustement par les faders.
    master_gain: f64,
}

/// POST /render-tracks — Bounce multitrack (mode PostProd).
///
/// Même requête que `/render-wav` (sequence, tracks, custom_notes...), mais
/// renvoie UN WAV par piste active (avec ses effets MIDI appliqués) au lieu
/// d'un mix unique. Les WAVs sont écrits dans le répertoire temporaire et
/// servis par `GET /rendered/<file>` (URLs, pas de base64 : les boucles
/// longues rendraient le JSON trop lourd).
async fn render_tracks(
    State(s): State<AppState>,
    Json(b): Json<PlayReq>,
) -> impl IntoResponse {
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };

    if ev.is_empty() && b.custom_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Séquence vide — rien à rendre").into_response();
    }

    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    // Seed de session (le bounce reflète l'affichage / le WAV).
    apply_session_seed(&s, &mut rcfg, false); // réutilise le seed de session (cohérence affichage ↔ son)

    // Même construction des notes que /render-wav (classique + PianoRoll)
    let (total_beats, all_notes) = if !b.custom_notes.is_empty() || !b.custom_channels.is_empty() {
        let custom_channels: std::collections::HashSet<u8> = b.custom_channels.iter()
            .copied()
            .chain(b.custom_notes.iter().map(|n| n.channel))
            .collect();
        let classic = render::generate_notes(&notes_arrays, &beats, &rcfg);
        let mut merged: Vec<render::CustomNote> = classic.into_iter()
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
        let tb = merged.iter().map(|n| n.start_time + n.duration).fold(0.0, f64::max);
        (tb, merged)
    } else {
        let tb = beats.iter().sum();
        (tb, render::generate_notes(&notes_arrays, &beats, &rcfg))
    };

    let sf_path = s.soundfont.as_deref().unwrap_or(
        "/usr/share/sounds/sf3/MuseScore_General_Full.sf3"
    );
    let duration_sec = total_beats * tempo_us_of(b.tempo) / 1e6;

    match render::render_tracks_individual(&all_notes, &rcfg, sf_path, duration_sec) {
        Ok(tracks) => {
            // Répertoire temporaire + purge des fichiers > 30 min
            let dir = std::env::temp_dir().join("chordj_rendered");
            let _ = std::fs::create_dir_all(&dir);
            if let Ok(rd) = std::fs::read_dir(&dir) {
                let now = std::time::SystemTime::now();
                for e in rd.flatten() {
                    let fresh = e.metadata()
                        .and_then(|m| m.modified())
                        .map(|t| now.duration_since(t).map(|d| d.as_secs() < 1800).unwrap_or(false))
                        .unwrap_or(false);
                    if !fresh {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);

            // Écrire chaque piste + calculer le pic du mix (pour master_gain)
            let mut files = Vec::new();
            let mut pic: f32 = 0.0;
            for rt in &tracks {
                let fname = format!("pp_{}_{}.wav", ts, rt.channel);
                let path = dir.join(&fname);
                if std::fs::write(&path, &rt.wav).is_err() {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "Écriture du WAV impossible").into_response();
                }
                // Pic du mix (somme des pistes) pour la normalisation par défaut
                if let Ok(mut rd) = hound::WavReader::new(std::io::Cursor::new(&rt.wav)) {
                    let ch = rd.spec().channels as usize;
                    let s: Vec<i16> = rd.samples::<i16>().filter_map(|x| x.ok()).collect();
                    for i in 0..s.len() / ch.max(1) {
                        let l = s[i * ch] as f32 / 32768.0;
                        let r = if ch > 1 { s[i * ch + 1] as f32 / 32768.0 } else { l };
                        pic = pic.max(l.abs()).max(r.abs());
                    }
                }
                let prog = rcfg.tracks.iter()
                    .find(|t| t.channel == rt.channel)
                    .map(|t| t.program)
                    .unwrap_or(0);
                files.push(RenderedTrackFile {
                    channel: rt.channel,
                    program: prog,
                    url: format!("/rendered/{}", fname),
                });
            }

            let norm = if pic > 1e-6 { 0.5 / pic } else { 1.0 };
            let master_gain = norm as f64 * (b.master_vol as f64) / 127.0;

            axum::Json(RenderTracksResp {
                tracks: files,
                duration_sec,
                tempo: b.tempo.max(1) as u16,
                sig: b.sig.clone(),
                master_gain,
            })
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

/// GET /rendered/<file> — Sert un WAV temporaire produit par le bounce
/// multitrack (mode PostProd). Le nom est strictement validé (anti
/// path traversal : uniquement alphanumérique, point, tiret, underscore).
async fn serve_rendered(axum::extract::Path(file): axum::extract::Path<String>) -> impl IntoResponse {
    use axum::http::HeaderMap;
    if file.is_empty()
        || !file.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    {
        return (StatusCode::BAD_REQUEST, "Nom invalide").into_response();
    }
    let path = std::env::temp_dir().join("chordj_rendered").join(&file);
    match std::fs::read(&path) {
        Ok(data) => {
            let mut headers = HeaderMap::new();
            headers.insert("Content-Type", "audio/wav".parse().unwrap());
            (StatusCode::OK, headers, data).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "Fichier introuvable").into_response(),
    }
}

// ─── Piste de clic : endpoints ──────────────────────────────────────────

/// GET /audio-devices — liste les sorties audio disponibles (cpal).
async fn audio_devices(State(s): State<AppState>) -> impl IntoResponse {
    let devs = click::list_output_devices();
    let current = s.click.out_device.lock().unwrap().clone();
    (StatusCode::OK, axum::Json(serde_json::json!({ "devices": devs, "current": current })))
}

/// POST /audio-device — change la sortie audio globale (vide = défaut système).
#[derive(serde::Deserialize)]
struct AudioDeviceReq {
    #[serde(default)]
    device: String,
}

async fn audio_device(State(s): State<AppState>, Json(b): Json<AudioDeviceReq>) -> impl IntoResponse {
    let d = if b.device.is_empty() { None } else { Some(b.device) };
    *s.click.out_device.lock().unwrap() = d;
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

/// GET /midi-ports — liste les ports MIDI de sortie + le port courant.
async fn midi_ports(State(s): State<AppState>) -> impl IntoResponse {
    let ports = midi::list_ports();
    let current = s.midi.lock().unwrap().as_ref().map(|l| l.port.clone()).unwrap_or_default();
    (StatusCode::OK, axum::Json(serde_json::json!({ "ports": ports, "current": current })))
}

/// POST /midi-port — rebranche la sortie MIDI sur un port (par index).
#[derive(serde::Deserialize)]
struct MidiPortReq {
    index: usize,
}

async fn midi_port(State(s): State<AppState>, Json(b): Json<MidiPortReq>) -> impl IntoResponse {
    match midi::connect_port(b.index) {
        Some((handle, port)) => {
            *s.midi.lock().unwrap() = Some(MidiLink { handle, port: port.clone() });
            (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "port": port }))).into_response()
        }
        None => (StatusCode::BAD_REQUEST, "Index de port MIDI invalide").into_response(),
    }
}

/// GET /click — config de la piste de clic (mode Navig).
/// GET /reggae-vars — valeurs par défaut (historiques) des paramètres de
/// variabilité du style reggae + les presets proposés. Le frontend les
/// charge pour construire son panneau de réglage (UX 14/09/2026).
async fn get_reggae_vars() -> impl IntoResponse {
    let presets: Vec<serde_json::Value> = crate::reggae::PRESETS
        .iter()
        .map(|(k, label, v)| serde_json::json!({ "key": k, "label": label, "vars": v }))
        .collect();
    // SOURCE UNIQUE des métadonnées d'UI : le frontend génère ses curseurs
    // (libellés, groupes, bornes, pas, unités, aides) depuis ce catalogue —
    // il ne recopie plus rien (même principe que GET /annotations).
    axum::Json(serde_json::json!({
        "defaults": crate::reggae::ReggaeVars::default(),
        "presets": presets,
        "fields": crate::reggae::fields_catalog(),
        "groups": crate::reggae::GROUPS,
    }))
}

async fn get_click(State(s): State<AppState>) -> impl IntoResponse {
    let c = click::load(&s.click);
    let cfg = serde_json::json!({
        "volume": c.volume,
        "accent": c.accent,
        "sound": c.sound,
        "sound_name": click::sound_name(c.sound),
        "in_render": c.in_render,
        "out_device": c.out_device,
        "delay_ms": c.delay_ms,
        "sounds": [
            { "id": 0, "name": "Métronome GM" },
            { "id": 1, "name": "Woodblock" },
            { "id": 2, "name": "Agogo" },
            { "id": 3, "name": "Taiko" },
        ],
    });
    (StatusCode::OK, axum::Json(cfg))
}

#[derive(serde::Deserialize)]
struct ClickReq {
    volume: Option<u8>,
    accent: Option<bool>,
    sound: Option<u8>,
    in_render: Option<bool>,
    out_device: Option<String>,
    delay_ms: Option<i32>,
}

/// POST /click — met à jour la config de la piste de clic.
async fn post_click(State(s): State<AppState>, Json(b): Json<ClickReq>) -> impl IntoResponse {
    let st = &s.click;
    if let Some(v) = b.volume {
        st.volume.store(v.min(100), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = b.accent {
        st.accent.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = b.sound {
        st.sound.store(v.min(3), std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(v) = b.in_render {
        st.in_render.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(d) = b.out_device {
        let d2 = if d.is_empty() { None } else { Some(d) };
        *st.out_device.lock().unwrap() = d2;
    }
    if let Some(v) = b.delay_ms {
        st.delay_ms.store(v.clamp(-200, 200), std::sync::atomic::Ordering::Relaxed);
    }
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

#[derive(serde::Deserialize)]
struct ClickStartReq {
    file: String,           // nom du fichier /rendered/<file> (clic)
    device: Option<String>, // sortie dédiée (None = défaut)
    start_in_ms: u64,       // délai avant lecture (handshake avec le navigateur)
}

/// POST /navig-click-start — le serveur joue le clic séparé sur la sortie
/// choisie, synchronisé avec le démarrage du navigateur (start_in_ms).
async fn navig_click_start(State(s): State<AppState>, Json(b): Json<ClickStartReq>) -> impl IntoResponse {
    let dir = std::env::temp_dir().join("chordj_rendered");
    let path = dir.join(&b.file);
    if !path.exists() {
        return (StatusCode::NOT_FOUND, "Clic introuvable").into_response();
    }
    let delay = s.click.delay_ms.load(std::sync::atomic::Ordering::Relaxed);
    match click::play_click_wav(path.to_str().unwrap_or(""), b.device, b.start_in_ms, delay) {
        Ok(()) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Clic : {}", e)).into_response(),
    }
}

/// POST /navig-click-stop — arrête le clic séparé (ou la lecture double canaux).
async fn navig_click_stop() -> impl IntoResponse {
    click::stop_click();
    click::stop_dual();
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

// ─── Métronome EXTERNE « tempo » (metro1.2.py) ─────────────────────────────
//
// Le bouton du transport lance le métronome standalone d'Eric sur le tempo et
// la signature DU MORCEAU (wrapper `tempo` → venv + priorité SCHED_FIFO).
// Re-cliquer l'arrête. C'est un programme audio INDÉPENDANT : pas de synchro
// avec l'horloge du morceau (la piste de clic du rendu, c'est `click.rs`).

#[derive(serde::Deserialize)]
struct MetroReq {
    /// Tempo du morceau (BPM).
    bpm: f64,
    /// Signature rythmique du morceau (ex. « 4/4 »).
    signature: String,
    /// Fenêtre du script (visualiseur pygame) — défaut : non (clic seul).
    #[serde(default)]
    visual: bool,
    /// Sortie audio ciblée : node.name d'un sink PipeWire (route
    /// GET /metro-devices). Absent/vide = sortie par défaut du système.
    #[serde(default)]
    sink: Option<String>,
    /// Volume du clic (0-100) — défaut 100.
    #[serde(default)]
    volume: Option<u8>,
    /// Heure ABSOLUE (ms Unix) du premier clic (synchro décompte REC).
    #[serde(default)]
    start_epoch_ms: Option<u64>,
    /// Le métronome appartient à une session d'enregistrement → il s'arrête
    /// avec elle (fin de prise / stop).
    #[serde(default)]
    rec: Option<bool>,
    /// Résout la commande SANS rien lancer (diagnostic / tests).
    #[serde(default)]
    dry_run: bool,
}

/// POST /metro-start — lance le métronome externe (tempo + signature + volume,
/// sur la sortie audio choisie).
async fn metro_start(State(s): State<AppState>, Json(b): Json<MetroReq>) -> impl IntoResponse {
    let volume = b.volume.unwrap_or(100);
    let sink = b.sink.filter(|v| !v.trim().is_empty());
    match s.metro.start(
        b.bpm, &b.signature, b.visual, sink, volume,
        b.start_epoch_ms, b.rec.unwrap_or(false), b.dry_run,
    ) {
        Ok(i) => (StatusCode::OK, axum::Json(i)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, axum::Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

/// POST /metro-stop — arrête le métronome (le nôtre ou celui lancé au clavier).
async fn metro_stop(State(s): State<AppState>) -> impl IntoResponse {
    let n = s.metro.stop();
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "stopped": n })))
}

/// GET /metro-state — état du métronome (l'UI du bouton s'aligne dessus).
async fn metro_state(State(s): State<AppState>) -> impl IntoResponse {
    axum::Json(s.metro.info())
}

/// GET /metro-sync — synchro réelle du dernier lancement (fichier marqueur du
/// script) : heures de disponibilité et du PREMIER clic → écart mesuré.
async fn metro_sync() -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "sync": metro::lire_sync(),
        "now_epoch_ms": util::epoch_ms(),
    }))
}

/// GET /metro-devices — sorties audio proposées pour le clic (sinks PipeWire :
/// piano, casque…). Liste vide si PipeWire indisponible → l'UI propose « défaut ».
async fn metro_devices() -> impl IntoResponse {
    axum::Json(serde_json::json!({ "sinks": metro::list_sinks() }))
}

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

/// POST /render-external — Rendu Externe : joue la grille sur le périphérique
/// MIDI courant (Roland, expander…) et ENREGISTRE sa sortie audio (carte de
/// capture associée) → WAV avec le vrai son du synthétiseur matériel.
/// Temps réel : la requête bloque pendant la durée du morceau.
async fn render_external(
    State(s): State<AppState>,
    Json(b): Json<PlayReq>,
) -> impl IntoResponse {
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };
    if ev.is_empty() && b.custom_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Séquence vide — rien à rendre").into_response();
    }
    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    apply_session_seed(&s, &mut rcfg, false); // réutilise le seed de session (cohérence affichage ↔ son)
    let all_notes = build_all_notes(&b, &notes_arrays, &beats, &rcfg);
    if all_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Aucune note à rendre").into_response();
    }

    let guard = s.midi.lock().unwrap();
    let Some(link) = guard.as_ref() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Aucun port MIDI connecté").into_response();
    };
    // Carte de capture associée au port MIDI courant (match par nom)
    let cards = external_render::list_capture_cards();
    let Some(capture) = external_render::find_capture_device(&link.port, &cards) else {
        return (
            StatusCode::BAD_REQUEST,
            "Aucune carte de capture trouvée pour ce périphérique MIDI (Rendu Externe indisponible)",
        )
            .into_response();
    };

    // Clic métronome à mixer après capture (mêmes règles que render-wav)
    let click_wav = if b.click_in_render {
        let dur = external_render::total_duration_sec(&all_notes, b.tempo) + 2.0;
        let bars = (sig_code(&b.sig) / 10).max(1) as u64;
        let total_beats = (dur * b.tempo.max(1) as f64 / 60.0).ceil();
        let smf = render::generate_click_smf(b.tempo as u16, bars, total_beats, true, 0);
        s.soundfont
            .as_ref()
            .and_then(|sf| render::render_wav_raw(&smf, sf, dur).ok())
    } else {
        None
    };

    let tag = render::next_render_tag();
    let opts = external_render::ExternalOptions {
        tempo: b.tempo,
        master_vol: b.master_vol,
        click_wav,
        click_gain: 0.8,
    };
    match external_render::render_external(
        &link.handle,
        &all_notes,
        &rcfg.tracks,
        &capture,
        &tag,
        &opts,
    ) {
        Ok(wav) => (
            [(axum::http::header::CONTENT_TYPE, "audio/wav")],
            wav,
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Rendu externe : {e}"),
        )
            .into_response(),
    }
}

/// POST /navig-play-midi — lecture MIDI temps réel (mode Navig) : toutes les
/// pistes (grille + notes personnalisées du PianoRoll) jouées sur le port MIDI
/// courant (ex. Roland), comme le mode Live mais avec le contenu du Navig.
async fn navig_play_midi(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };
    if ev.is_empty() && b.custom_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Séquence vide — rien à jouer").into_response();
    }
    // Un nouveau départ remplace toute lecture en cours (double canaux inclus).
    click::stop_dual();
    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    apply_session_seed(&s, &mut rcfg, false); // réutilise le seed de session (cohérence affichage ↔ son)
    let all_notes = build_all_notes(&b, &notes_arrays, &beats, &rcfg);
    if all_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Aucune note à jouer").into_response();
    }

    let midi = s.midi.clone();
    let guard = midi.lock().unwrap();
    match guard.as_ref() {
        Some(link) => {
            // Nouvelle génération de lecture : invalide les threads précédents
            let gen = s.midi_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let start_at = b.start_at.unwrap_or(0.0);
            // Durée totale en beats (pour le clic métronome MIDI)
            let total_beats = all_notes.iter().map(|n| n.start_time + n.duration).fold(0.0, f64::max);
            // Intervalle de boucle (locators [L, R[ en beats) : le repeat
            // boucle [L, R[ au lieu du morceau complet. Invalide → complet.
            let loop_start = b.loop_start.unwrap_or(0.0);
            let loop_end = b.loop_end.unwrap_or(0.0);
            let loop_end = if loop_end > loop_start + 0.01 { loop_end } else { total_beats };
            midi_play_custom(
                link.handle.clone(),
                all_notes.clone(),
                rcfg.tracks.to_vec(),
                b.tempo,
                start_at,
                gen,
                s.midi_gen.clone(),
                s.click.clone(),
                sig_code(&b.sig),
                total_beats,
                b.master_vol,
                b.loop_enabled.unwrap_or(false),
                loop_start,
                loop_end,
                b.rec_after_beats,
                s.live_input.rec.clone(),
                // Clic serveur : coupé si le métronome EXTERNE fait le
                // décompte et la prise (sinon deux métronomes en même temps).
                b.metro_rec.is_none(),
                s.metro.clone(),
                b.metro_rec.clone(),
            );
            drop(guard);
            let dur = all_notes.iter().map(|n| n.start_time + n.duration).fold(0.0, f64::max)
                * tempo_us_of(b.tempo) / 1e6;
            (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "notes": all_notes.len(), "duration_sec": dur.round() }))).into_response()
        }
        None => (StatusCode::INTERNAL_SERVER_ERROR, "Aucun port MIDI connecté").into_response(),
    }
}

/// POST /navig-stop-midi — arrête la lecture MIDI en cours : invalide la
/// génération courante (les threads en attente s'arrêtent) + coupe le son
/// (CC120 All Sound Off + CC123 All Notes Off + CC121 Reset Controllers).
async fn navig_stop_midi(State(s): State<AppState>) -> impl IntoResponse {
    s.midi_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Métronome de décompte REC : il appartient à la session → on l'arrête
    // avec elle (un métronome lancé à la main n'est pas touché).
    s.metro.stop_si_rec();
    // État de reconnaissance d'accords remis à zéro (idem POST /stop).
    s.live_input.active.lock().unwrap().clear();
    for ch in 0..16u8 {
        // All Sound Off — coupe même les notes avec réverb/delay qui prolongent
        midi_send(&s, &[0xB0 | ch, 120, 0]);
        // All Notes Off
        midi_send(&s, &[0xB0 | ch, 123, 0]);
        // Reset All Controllers
        midi_send(&s, &[0xB0 | ch, 121, 0]);
    }
    (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true })))
}

/// Joue des notes (mode Navig) en MIDI temps réel sur la connexion donnée :
/// reset + program changes des pistes (avec sends FX), puis note-on/off
/// programmés au bon timing (start_time/duration en beats, tempo).
/// `start_at` : position de départ en beats (les notes antérieures sont ignorées).
/// `gen`/`gen_ref` : génération de lecture — un thread ne joue que si SA
/// génération est toujours la courante (stop/relance → invalidation propre).
fn midi_play_custom(
    handle: midi::MidiHandle,
    notes: Vec<render::CustomNote>,
    tracks: Vec<render::TrackCfg>,
    tempo: u32,
    start_at: f64,
    gen: u64,
    gen_ref: Arc<std::sync::atomic::AtomicU64>,
    click: Arc<click::ClickState>,
    sig_code_v: u16,
    total_beats: f64,
    master_vol: u8,
    loop_playback: bool,
    loop_start: f64,
    loop_end: f64,
    rec_after_beats: Option<f64>,
    rec_state: Arc<std::sync::Mutex<Option<live_input::RecSession>>>,
    click_enabled: bool,
    metro: Arc<metro::MetroState>,
    metro_rec: Option<MetroRecReq>,
) {
    std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        // ── Logique métier du clic ──
        // Le clic est le MÉTRONOME du serveur : il sort par FLUID SYNTH
        // (connexion MIDI séparée, son GM fiable 33/34), JAMAIS par
        // l'instrument du morceau (le Roland) — le Roland ne reçoit que les
        // notes, le clic reste indépendant et contrôlable en direct.
        // Repli si FluidSynth absent : canal libre du port principal.
        let fluid = midi::open_by_name("fluid");
        let used: std::collections::HashSet<u8> = tracks.iter().map(|t| t.channel).collect();
        let click_chan = (0u8..16).find(|c| *c != 9 && !used.contains(c)).unwrap_or(9);
        // Repli sans FluidSynth : mêmes hauteurs que le rendu WAV (72/74/55).
        // Le métronome GM (33/34) n'existe que sur le canal drums : si un
        // canal drums est libre → GM natif, sinon repli woodblock (le plus
        // proche). Programme appliqué au setup ci-dessous.
        let (click_pitch, click_prog) = if click_chan == 9 {
            (34u8, 0u16) // canal drums libre → métronome GM
        } else {
            match click.sound.load(Ordering::Relaxed) {
                click::SOUND_WOODBLOCK => (72u8, 115u16),
                click::SOUND_AGOGO => (74u8, 114u16),
                click::SOUND_TAIKO => (55u8, 116u16),
                _ => (72u8, 115u16), // métronome GM → woodblock en repli
            }
        };
        // 1. Setup : reset + program changes + sends d'effets
        {
            let mut c = handle.lock().unwrap();
            rch(&mut c);
            for t in &tracks {
                if t.mute {
                    continue;
                }
                let ch = t.channel;
                if t.drums && ch != 9 {
                    continue; // piste percussion → redirigée vers le canal 9
                }
                if ch == 9 {
                    // Kit drums : bank select si un kit alternatif est choisi
                    if t.bank_msb != 0 || t.bank_lsb != 0 {
                        cc(&mut c, 9, 0, t.bank_msb);
                        cc(&mut c, 9, 32, t.bank_lsb);
                    }
                    pc(&mut c, 9, t.program as u8);
                } else {
                    pc(&mut c, ch, t.program as u8);
                    cc(&mut c, ch, 91, t.fx.reverb as u8);
                    cc(&mut c, ch, 93, t.fx.chorus as u8);
                }
            }
            // Program change de l'instrument de percussion du clic —
            // uniquement en REPLI (port principal) : FluidSynth utilise
            // le canal 9 drums GM natif, aucun réglage nécessaire.
            if fluid.is_none() && click_chan != 9 {
                pc(&mut c, click_chan, click_prog as u8);
            }
        }
        // Clic sur FluidSynth : sons mélodiques → program change canal 15
        if let Some(f) = &fluid {
            let snd = click.sound.load(Ordering::Relaxed);
            if snd != click::SOUND_GM_METRONOME {
                let mut fc = f.lock().unwrap();
                match snd {
                    click::SOUND_WOODBLOCK => pc(&mut fc, 15, 115),
                    click::SOUND_AGOGO => pc(&mut fc, 15, 114),
                    click::SOUND_TAIKO => pc(&mut fc, 15, 116),
                    _ => {}
                }
            }
        }
        // 2. Notes programmées + clic — SCHEDULER MONO-THREAD
        // Une lecture = UN thread + une min-heap d'événements (note-on/off +
        // clic). Avant : 1 thread PAR NOTE → les grilles énormes (4000+
        // notes) créaient des milliers de threads → limite système atteinte
        // → spawn en échec (Resource temporarily unavailable) → notes et
        // clic absents (surtout au repeat : les lectures non stoppées
        // s'accumulaient). Horloge UNIQUE (start.elapsed()) → clic et notes
        // parfaitement synchrones, même en boucle et après un scrub.
        let tempo_ms = tempo_us_of(tempo) / 1000.0; // grille EFFECTIVE (tempo MIDI µs arrondi) — même tempo que le SMF du rendu
        // ── MÉTRONOME EXTERNE (décompte + clic de REC) ──
        // Le script démarre en ~150-300 ms (python + PyAudio) : on insère un
        // PRÉ-ROLL pour que son premier clic tombe sur le zéro de la grille,
        // puis on lui donne cette heure ABSOLUE (--start-epoch-ms, précision
        // mesurée ~0 ms). Le métronome remplace le clic du serveur.
        let epoch0 = util::epoch_ms();
        let start_offset_ms = match &metro_rec {
            Some(m) => m.preroll_ms.unwrap_or(metro::PREROLL_MS),
            None => 0,
        };
        // DÉCOMPTE REC : le clic sonne seul pendant `rec_after_beats` beats
        // (pré-roll), puis le play-along (notes) ET l'enregistrement
        // démarrent ENSEMBLE — même instant, même horloge. Le backing joue
        // depuis SON début (référentiel inchangé), simplement décalé de
        // rec_delay_ms en temps réel.
        let rec_delay_ms = rec_after_beats.unwrap_or(0.0) * tempo_ms;
        // Intervalle de boucle (locators [L, R[ en beats) : le repeat boucle
        // [L, R[ au lieu du morceau complet. Sans intervalle valide :
        // boucle complète (loop_start = 0, loop_end = total_beats).
        let loop_end = if loop_end > loop_start + 0.01 { loop_end } else { total_beats };
        let loop_len_ms = (loop_end - loop_start).max(0.0) * tempo_ms; // durée d'un cycle
        // Durée de la passe 0 (depuis start_at) : après un scrub, la 1re
        // passe est plus courte que l'intervalle ; les cycles suivants
        // durent loop_len_ms — même référentiel que le WAV.
        let pass0_len_ms = ((loop_end - start_at).max(0.0)) * tempo_ms;
        // En BOUCLE, TOUTES les notes de l'intervalle sont gardées (les
        // passes suivantes repartent de L) ; sans boucle, on ignore celles
        // avant start_at. Les notes après le locator droit ne sont jamais
        // jouées.
        let sorted = select_notes(notes, loop_playback, start_at, loop_start, loop_end);
        // Clic : sortie et hauteurs (FluidSynth si dispo, sinon repli).
        let bars = (sig_code_v / 10).max(1) as u64;
        let total_int = total_beats.ceil() as u64;
        let (clk, cch, pitch_acc, pitch_norm) = match &fluid {
            Some(f) => match click.sound.load(Ordering::Relaxed) {
                click::SOUND_WOODBLOCK => (f.clone(), 15u8, 72u8, 72u8),
                click::SOUND_AGOGO => (f.clone(), 15u8, 74u8, 74u8),
                click::SOUND_TAIKO => (f.clone(), 15u8, 55u8, 55u8),
                _ => (f.clone(), 9u8, 34u8, 33u8), // métronome GM
            },
            None => {
                if click_chan == 9 {
                    (handle.clone(), 9u8, 34u8, 33u8) // métronome GM natif
                } else {
                    (handle.clone(), click_chan, click_pitch, click_pitch) // repli
                }
            }
        };
        // État par note : canal de sortie, durée brute, passe courante.
        let note_out: Vec<u8> = sorted.iter().map(|n| {
            let is_drum = tracks.iter().any(|t| t.channel == n.channel && t.drums);
            if is_drum && n.channel != 9 { 9 } else { n.channel }
        }).collect();
        let note_dur: Vec<u64> = sorted.iter()
            .map(|n| ((n.duration * tempo_ms).max(60.0)) as u64)
            .collect();
        let mut note_pass: Vec<u64> = sorted.iter()
            .map(|n| if n.start_time + n.duration > start_at { 0 } else { 1 })
            .collect();

        // Min-heap d'événements : (temps en µs, séquence, événement).
        // BinaryHeap = max-heap → on stocke l'opposé du temps.
        #[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
        enum Ev { NoteOn(usize), NoteOff(usize), ClickOn, ClickOff }
        let mut heap: std::collections::BinaryHeap<(i64, u64, Ev)> = std::collections::BinaryHeap::new();
        let mut seq: u64 = 0;
        macro_rules! push_ev {
            ($t_ms:expr, $ev:expr) => {{
                seq += 1;
                // + pré-roll : tout le plan (clic, notes, activation REC) est
                // décalé du même offset → le zéro de la grille = epoch0 +
                // start_offset_ms (heure donnée au métronome externe).
                let t_us = ((($t_ms) + start_offset_ms as f64) * 1000.0).round() as i64;
                heap.push((-t_us, seq, $ev));
            }};
        }
        // Planifie le note-on d'une note pour sa passe courante (skip les
        // passes où la note est entièrement hors passe ; une note avant le
        // locator gauche n'est plus jouée après la passe 0).
        macro_rules! plan_note {
            ($i:expr) => {{
                let mut done = false;
                while !done {
                    let n = &sorted[$i];
                    let pass = note_pass[$i];
                    if pass >= 1 && n.start_time < loop_start {
                        done = true; // hors intervalle : plus rien à jouer
                    } else {
                        let (target_ms, end_ms) = note_loop_window(pass, n.start_time, start_at, loop_start, loop_end, tempo_ms);
                        let dur_eff = note_off_clamped(target_ms, end_ms, note_dur[$i] as f64, loop_playback);
                        if dur_eff <= 0.0 {
                            if !loop_playback {
                                done = true; // plus rien à jouer pour cette note
                            } else {
                                note_pass[$i] += 1; // note hors passe → suivante
                            }
                        } else {
                            push_ev!(target_ms + rec_delay_ms, Ev::NoteOn($i));
                            done = true;
                        }
                    }
                }
            }};
        }
        // État du clic : beat courant, cycle (passe) courant, offset du cycle.
        let mut b: u64 = start_at.ceil() as u64;
        let mut cycle: u64 = 0;
        let mut offset_ms = 0.0f64;
        let mut last_click_pitch: u8 = pitch_norm;
        let dur_click_ms = (0.15 * tempo_ms) as u64;
        // Planifie le prochain clic (b déjà avancé par l'appelant si besoin).
        // Le décalage est lu à la planification (comme l'ancien code).
        macro_rules! plan_click {
            () => {{
                let (nb, nc, no) = next_click_state(
                    b, cycle, offset_ms, loop_playback, loop_start, loop_end,
                    pass0_len_ms, loop_len_ms, total_int,
                );
                // Fin de lecture (non bouclée) : plus de clic à planifier.
                if loop_playback || nb <= total_int {
                    b = nb;
                    cycle = nc;
                    offset_ms = no;
                    let shift_ms = click.delay_ms.load(Ordering::Relaxed) as f64;
                    let beat_in_cycle = if cycle == 0 { b as f64 - start_at } else { b as f64 - loop_start };
                    let target_ms = (offset_ms + beat_in_cycle * tempo_ms + shift_ms).max(0.0);
                    push_ev!(target_ms, Ev::ClickOn);
                }
            }};
        }

        let start = std::time::Instant::now();
        let now_ms = || start.elapsed().as_secs_f64() * 1000.0;
        // Initialisation : premiers note-on + premier clic (seulement si le
        // clic est demandé — le mode Live classique n'a pas de clic serveur).
        for i in 0..sorted.len() {
            plan_note!(i);
        }
        // Métronome externe : heure du PREMIER clic du décompte (grille) →
        // epoch absolu demandé au script. On interroge la grille de clic sans
        // la consommer. Si le script refuse de démarrer, le clic SERVEUR reste
        // actif (repli) : jamais d'enregistrement sans métronome.
        let mut click_enabled = click_enabled;
        if let Some(m) = &metro_rec {
            let (nb, nc, no) = next_click_state(
                b, cycle, offset_ms, loop_playback, loop_start, loop_end,
                pass0_len_ms, loop_len_ms, total_int,
            );
            let beat_in_cycle = if nc == 0 { nb as f64 - start_at } else { nb as f64 - loop_start };
            let shift = click.delay_ms.load(Ordering::Relaxed) as f64;
            let premier_clic_ms = (no + beat_in_cycle * tempo_ms + shift).max(0.0);
            let cible = epoch0 + start_offset_ms + premier_clic_ms.round() as u64;
            let sig_txt = format!("{}/{}", (sig_code_v / 10).max(1), sig_code_v % 10);
            let vol = m.volume.unwrap_or(100);
            match metro.start(
                tempo as f64, &sig_txt, m.visual,
                m.sink.clone().filter(|v| !v.trim().is_empty()),
                vol, Some(cible), true, false,
            ) {
                Ok(_) => {
                    // Le métronome fait le décompte ET la prise : pas de clic
                    // serveur (sinon deux métronomes superposés).
                    click_enabled = false;
                    println!(
                        "🥁 Décompte REC par le métronome externe : 1er clic à {cible} ms \
                         (pré-roll {start_offset_ms} ms)"
                    );
                }
                Err(e) => println!("⚠️  métronome externe indisponible ({e}) → clic serveur"),
            }
        }
        // Clic serveur : planifié seulement s'il n'est pas remplacé par le
        // métronome externe (ou en repli si celui-ci n'a pas démarré).
        if click_enabled {
            plan_click!();
        }

        // Boucle d'horloge : joue les événements dus, dort jusqu'au suivant.
        let mut rec_started = false;
        loop {
            if gen_ref.load(Ordering::Relaxed) != gen {
                return; // lecture invalidée (stop/relance)
            }
            let now = now_ms();
            // DÉCOMPTE REC : après `rec_after_beats` beats (mesurés sur la
            // MÊME horloge que le clic/la lecture), la session démarre toute
            // seule — le décompte (clic) et le play-along sont parfaitement
            // synchrones (plus de décalage Web Audio vs MIDI).
            if let Some(rb) = rec_after_beats {
                if !rec_started
                    && now >= rec_activation_ms(start_at, rb, tempo_ms) + start_offset_ms as f64
                {
                    rec_started = true;
                    *rec_state.lock().unwrap() = Some(live_input::RecSession::new());
                }
            }
            // Joue tous les événements dont l'heure est arrivée (tolérance 0,5 ms).
            while let Some((neg_t_us, _, kind)) = heap.peek().copied() {
                let t_ms = (-neg_t_us) as f64 / 1000.0;
                if t_ms > now + 0.5 {
                    break;
                }
                heap.pop();
                match kind {
                    Ev::NoteOn(i) => {
                        let n = &sorted[i];
                        let (target_ms, end_ms) = note_loop_window(note_pass[i], n.start_time, start_at, loop_start, loop_end, tempo_ms);
                        let dur_eff = note_off_clamped(target_ms, end_ms, note_dur[i] as f64, loop_playback);
                        {
                            let mut c = handle.lock().unwrap();
                            no_mv(&mut c, note_out[i], n.pitch, n.velocity, master_vol);
                        }
                        push_ev!(t_ms + dur_eff, Ev::NoteOff(i));
                    }
                    Ev::NoteOff(i) => {
                        let n = &sorted[i];
                        {
                            let mut c = handle.lock().unwrap();
                            no_mv(&mut c, note_out[i], n.pitch, 0, 127);
                        }
                        if loop_playback {
                            note_pass[i] += 1;
                            plan_note!(i);
                        }
                    }
                    Ev::ClickOn => {
                        let vol = click.volume.load(Ordering::Relaxed);
                        if vol == 0 {
                            // Muté : pas de note-on ; le prochain clic suit
                            // directement (pas de note-off orphelin).
                            b += 1;
                            plan_click!();
                        } else {
                            // Accent : beat LOCAL du cycle (0 = début du
                            // morceau) — les accents restent sur les débuts
                            // de mesure à CHAQUE cycle.
                            let acc = click.accent.load(Ordering::Relaxed) && b % bars == 0;
                            let vel = (vol as f32 / 100.0 * if acc { 127.0 } else { 120.0 }).round() as u8;
                            let pitch = if acc { pitch_acc } else { pitch_norm };
                            last_click_pitch = pitch;
                            {
                                let mut c = clk.lock().unwrap();
                                no_mv(&mut c, cch, pitch, vel, 127);
                            }
                            push_ev!(t_ms + dur_click_ms as f64, Ev::ClickOff);
                        }
                    }
                    Ev::ClickOff => {
                        {
                            let mut c = clk.lock().unwrap();
                            no_mv(&mut c, cch, last_click_pitch, 0, 127);
                        }
                        b += 1;
                        plan_click!();
                    }
                }
            }
            // Fin de lecture (non bouclée) : plus aucun événement → terminé.
            if heap.is_empty() && !loop_playback {
                break;
            }
            // Sommeil : jusqu'au prochain événement, plafonné à 5 ms
            // (réactivité du stop/relance).
            let next_t = heap.peek().map(|&(neg, _, _)| (-neg) as f64 / 1000.0).unwrap_or(now + 5.0);
            let sleep_ms = ((next_t - now).clamp(0.0, 5.0)) as u64;
            if sleep_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
            }
        }
        println!("🎹 Lecture MIDI Navig terminée : {} notes", sorted.len());
    });
}

/// Convertit start_at (beats) → secondes pour navig-play : offset de lecture
/// Tempo MIDI EFFECTIF en µs/noire (`floor(60e6/tempo)`) — la grille réelle
/// du rendu FluidSynth (meta event 0x51, render.rs). TOUTE conversion
/// beats → secondes doit utiliser CETTE durée, pas 60/tempo flottant : sinon
/// la durée du morceau n'est pas un multiple exact de la mesure effective et
/// la boucle sample décroche à la fin du morceau et à chaque répétition (le
/// décalage s'accumule à chaque wrap — le bug « se décale à long terme »).
fn tempo_us_of(tempo: u32) -> f64 {
    (60_000_000u64 / tempo.max(1) as u64) as f64
}

/// Conversion start_at (beats) → secondes pour navig-play (offset de
/// lecture du rendu WAV, main + clic alignés).
fn start_sec_from_beats(start_at: Option<f64>, tempo: u32) -> f64 {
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
fn note_loop_window(
    pass: u64,
    start_time: f64,
    start_at: f64,
    loop_start: f64,
    loop_end: f64,
    tempo_ms: f64,
) -> (f64, f64) {
    let loop_len = (loop_end - loop_start).max(0.0) * tempo_ms;
    let pass0_len = (loop_end - start_at).max(0.0) * tempo_ms;
    let offset = if pass == 0 { 0.0 } else { pass0_len + (pass - 1) as f64 * loop_len };
    let within = if pass == 0 {
        (start_time - start_at).max(0.0) * tempo_ms
    } else {
        (start_time - loop_start) * tempo_ms
    };
    let end = offset + if pass == 0 { pass0_len } else { loop_len };
    (offset + within, end)
}

/// POST /navig-play — lecture SERVEUR du rendu en double canaux :
/// le WAV principal (canaux 1-2) + le clic (canaux 3-4) sur un appareil
/// MULTICANAL (agrégat CoreAudio) → UNE seule horloge, synchro
/// échantillon-parfaite entre les deux sorties physiques.
async fn navig_play(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };
    if ev.is_empty() && b.custom_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Séquence vide — rien à jouer").into_response();
    }

    // ── Scrub (start_at) : relance INSTANTANÉE depuis l'offset ──
    // L'utilisateur a déplacé la tête de lecture pendant la lecture. On
    // réutilise le rendu déjà fait (fichiers + durée en cache) → pas de
    // FluidSynth : le clic lane saute aussitôt, comme en lecture MIDI.
    // (Le rendu complet ≈ 3 s : re-rendre à chaque clic donnait l'impression
    // que « la lecture continue » sans jamais sauter.)
    let start_sec = start_sec_from_beats(b.start_at, b.tempo);
    let loop_playback = b.loop_enabled.unwrap_or(false);
    // Intervalle de boucle (locators [L, R[ en beats) → secondes. Si
    // l'intervalle est invalide ou absent : boucle complète (0 → fin).
    let (loop_start_sec, loop_end_sec) = if loop_playback {
        let ls = b.loop_start.unwrap_or(0.0);
        let le = b.loop_end.unwrap_or(0.0);
        if le > ls + 0.01 {
            let tus = tempo_us_of(b.tempo);
            (ls * tus / 1e6, le * tus / 1e6)
        } else {
            (0.0, 0.0)
        }
    } else {
        (0.0, 0.0)
    };
    if start_sec > 0.0 {
        let cache = s.rendered_dual.lock().unwrap().clone();
        if let Some((mp, cp, dur)) = cache {
            if std::path::Path::new(&mp).exists() && std::path::Path::new(&cp).exists() {
                let cfg = click::load(&s.click);
                if let Some(d) = cfg.out_device.filter(|d| !d.is_empty()) {
                    match click::play_dual(&mp, &cp, &d, s.click.clone(), start_sec, loop_playback, loop_start_sec, loop_end_sec) {
                        Ok(()) => {
                            return (StatusCode::OK, axum::Json(serde_json::json!({
                                "ok": true,
                                "mode": "channels",
                                "duration_sec": (dur - start_sec).max(0.0),
                                "total_duration_sec": dur,
                            }))).into_response();
                        }
                        Err(_) => { /* repli : rendu complet ci-dessous (rare) */ }
                    }
                }
            }
        }
    }

    // 1. Rendu du WAV principal (sans clic)
    let ev: &[ChordEv] = if !b.seq.is_empty() {
        &b.seq
    } else if !b.sequence.is_empty() {
        &b.sequence
    } else {
        &[]
    };
    if ev.is_empty() && b.custom_notes.is_empty() {
        return (StatusCode::BAD_REQUEST, "Séquence vide — rien à jouer").into_response();
    }
    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    apply_session_seed(&s, &mut rcfg, false); // réutilise le seed de session (cohérence affichage ↔ son)
    let (smf, total_beats, all_notes) = if !b.custom_notes.is_empty() || !b.custom_channels.is_empty() {
        let custom_channels: std::collections::HashSet<u8> = b.custom_channels
            .iter()
            .copied()
            .chain(b.custom_notes.iter().map(|n| n.channel))
            .collect();
        let classic = render::generate_notes(&notes_arrays, &beats, &rcfg);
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
        let tracks: Vec<render::TrackCfg> = rcfg.tracks.to_vec();
        let smf = render::generate_smf_from_custom(&merged, &tracks, b.tempo as u16, rcfg.use432);
        let tb = merged.iter().map(|n| n.start_time + n.duration).fold(0.0, f64::max);
        (smf, tb, merged)
    } else {
        let smf = render::generate_smf_fmt0(&notes_arrays, &beats, &rcfg);
        let tb = beats.iter().sum();
        let classic = render::generate_notes(&notes_arrays, &beats, &rcfg);
        (smf, tb, classic)
    };

    let sf_path = s.soundfont.as_deref().unwrap_or("/usr/share/sounds/sf3/MuseScore_General_Full.sf3");
    let duration_sec = total_beats * tempo_us_of(b.tempo) / 1e6;
    // Un KIT DE BATTERIE perso (🥁) impose le chemin « par piste + mixage »
    // (c'est là que la piste canal 9 est rendue depuis les échantillons).
    // ⚠️ Seulement si `all_notes` porte des notes : sinon le chemin mixé
    // n'aurait aucune piste à rendre (repli sur le rendu SMF classique).
    let has_fx = rcfg.tracks.iter().any(|t| !t.fx.is_off())
        || (rcfg.kit.is_some() && !all_notes.is_empty());
    let main_wav = if has_fx {
        render::render_wav_mixed(&all_notes, &rcfg, sf_path, duration_sec, b.master_vol)
    } else {
        render::render_wav(&smf, sf_path, duration_sec, b.master_vol)
    };
    let main_wav = match main_wav {
        Ok(w) => w,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Rendu : {}", e)).into_response(),
    };

    // 2. Sortie dédiée (l'appareil MULTICANAL — agrégat)
    let cfg = click::load(&s.click);
    let out_device = match cfg.out_device {
        Some(d) if !d.is_empty() => d,
        _ => {
            return (StatusCode::BAD_REQUEST,
                "Aucune sortie dédiée configurée — choisis l'appareil multicanal (agrégat) dans le contrôle Clic")
                .into_response()
        }
    };

    // 3. Rendu du clic
    let bars = (sig_code(&b.sig) / 10).max(1) as u64;
    let click_smf = render::generate_click_smf(b.tempo.max(1) as u16, bars, total_beats, cfg.accent, cfg.sound);
    let click_wav = match render::render_wav(&click_smf, sf_path, duration_sec, 127) {
        Ok(c) => c,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, format!("Rendu clic : {}", e)).into_response()
        }
    };

    // 4. Fichiers temporaires + lecture : double canaux si l'appareil est
    //    MULTICANAL (≥ 4 canaux — agrégat Mac / multi ALSA), sinon REPLI
    //    automatique : clic MÉLANGÉ au son principal (synchro parfaite
    //    quand même — un seul WAV). Plus jamais d'erreur bloquante.
    //    start_sec : les deux WAV démarrent à cet offset (alignés), le
    //    repli mixé est tronqué au même offset.
    let dir = std::env::temp_dir().join("chordj_rendered");
    let _ = std::fs::create_dir_all(&dir);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let main_name = format!("dual_{}_main.wav", ts);
    let click_name = format!("dual_{}_click.wav", ts);
    let _ = std::fs::write(dir.join(&main_name), &main_wav);
    let _ = std::fs::write(dir.join(&click_name), &click_wav);
    // Mettre en cache ce rendu : les prochains scrubs (start_at) le
    // réutiliseront sans re-rendre (relance instantanée, comme le MIDI).
    {
        let mp = dir.join(&main_name).to_str().unwrap_or("").to_string();
        let cp = dir.join(&click_name).to_str().unwrap_or("").to_string();
        *s.rendered_dual.lock().unwrap() = Some((mp, cp, duration_sec));
    }
    let gain = (cfg.volume as f32 / 100.0) * 1.0;
    let main_path = dir.join(&main_name).to_str().unwrap_or("").to_string();
    let click_path = dir.join(&click_name).to_str().unwrap_or("").to_string();

    // Essai du mode SÉPARÉ (appareil 4 canaux : agrégat Mac / multi ALSA).
    // En cas d'échec (sortie non multicanal, introuvable, occupée…) →
    // REPLI automatique : clic MÉLANGÉ au son principal (synchro parfaite).
    // Le décalage/volume du clic sont lus EN DIRECT dans l'état partagé
    // (réglables pendant la lecture).
    match click::play_dual(&main_path, &click_path, &out_device, s.click.clone(), start_sec, loop_playback, loop_start_sec, loop_end_sec) {
        Ok(()) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "ok": true,
                "mode": "channels",
                "duration_sec": (duration_sec - start_sec).max(0.0),
                "total_duration_sec": duration_sec,
            })),
        ).into_response(),
        Err(e) => {
            // Repli : clic mélangé (1 seul WAV, synchro parfaite)
            let mixed = match render::mix_wavs(&main_wav, &click_wav, gain) {
                Ok(m) => m,
                Err(me) => {
                    return (StatusCode::INTERNAL_SERVER_ERROR, format!("Mix : {}", me)).into_response()
                }
            };
            let mixed = render::slice_wav_from(&mixed, start_sec);
            let mixed_name = format!("dual_{}_mixed.wav", ts);
            let _ = std::fs::write(dir.join(&mixed_name), &mixed);
            eprintln!("   ℹ️ Clic : repli MIXÉ (sortie « {} » : {})", out_device, e);
            match click::play_click_wav(
                dir.join(&mixed_name).to_str().unwrap_or(""),
                Some(out_device.clone()),
                0,
                0,
            ) {
                Ok(()) => (
                    StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "ok": true,
                        "mode": "mixed_fallback",
                        "reason": format!("Sortie « {} » non multicanal → clic mélangé au son principal (synchro parfaite)", out_device),
                        "duration_sec": (duration_sec - start_sec).max(0.0),
                        "total_duration_sec": duration_sec,
                    })),
                ).into_response(),
                Err(e2) => (StatusCode::BAD_REQUEST, e2).into_response(),
            }
        }
    }
}

// ─── Main ───────────────────────────────────────────────────────────────

/// GET /navig-last-wav — dernier rendu du mode séparé (cache double canaux
/// de `/navig-play`) : WAV principal + clic mélangé au volume courant.
/// Utilisé par l'extraction audio du frontend (« Extraire le WAV » du mode
/// Navig) quand la lecture est passée par le serveur (pas de buffer dans le
/// navigateur — bug « Aucun WAV à extraire »).
async fn navig_last_wav(State(s): State<AppState>) -> impl IntoResponse {
    let cache = s.rendered_dual.lock().unwrap().clone();
    let (mp, cp, _) = match cache {
        Some(v) => v,
        None => {
            return (StatusCode::NOT_FOUND, "Aucun rendu séparé en cache").into_response()
        }
    };
    let main_wav = match std::fs::read(&mp) {
        Ok(b) => b,
        Err(_) => {
            return (StatusCode::NOT_FOUND, "Fichier du rendu introuvable").into_response()
        }
    };
    // Clic mélangé au volume courant (0 = muet → main pur) — le fichier
    // extrait reflète ce qui sort de l'appareil.
    let mut wav = main_wav.clone();
    let click_wav = std::fs::read(&cp).unwrap_or_default();
    if !click_wav.is_empty() {
        let gain = (click::load(&s.click).volume as f32 / 100.0) * 1.0;
        if let Ok(mixed) = render::mix_wavs(&main_wav, &click_wav, gain) {
            wav = mixed;
        }
    }
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("Content-Type", "audio/wav".parse().unwrap());
    (StatusCode::OK, headers, wav).into_response()
}

/// Liste des samples disponibles (boucle sample du mode Navig).
async fn samples_list() -> impl IntoResponse {
    let data = samples::get_available();
    (StatusCode::OK, axum::Json(data))
}

/// GET /annotations — CATALOGUE des annotations du générateur (source unique
/// de vérité, définie dans `render::annotations_catalog`) : mots reconnus,
/// effet sur la génération, catégorie et exemple. Le panneau « Annotations »
/// du champ d'édition s'en sert → toujours à jour des futures implémentations.
async fn annotations() -> impl IntoResponse {
    axum::Json(render::annotations_catalog())
}

/// GET /live-input — état de l'entrée MIDI live : le clavier écouté et les
/// notes actuellement tenues (pitchs MIDI). Le frontend fait la
/// reconnaissance d'accords avec son harmonie (QUALITY_INTERVALS).
/// `connected` = le lien MIDI est actif (false = bouton disconnect du mode
/// Navig : écoute fermée, entraînement en local control on).
async fn live_input(State(s): State<AppState>) -> impl IntoResponse {
    let device = s.live_input.device.lock().unwrap().clone();
    let active = s.live_input.active.lock().unwrap().clone();
    let connected = s.live_input.connected.load(std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "device": device, "active": active, "connected": connected }))
}

/// POST /live-input-link — coupe ou rebranche la communication MIDI avec le
/// clavier (bouton « disconnect/reconnect » du mode Navig) : comme un
/// débranchement physique du câble. Le pianiste peut s'entraîner sur ses
/// propres sons (local control on) sans envoyer de données au PC.
#[derive(Deserialize)]
struct LiveInputLinkReq {
    /// Lien actif ? (true = reconnect, false = disconnect)
    connected: bool,
}

async fn live_input_link(State(s): State<AppState>, Json(b): Json<LiveInputLinkReq>) -> impl IntoResponse {
    live_input::set_connected(&s.live_input, b.connected);
    let device = s.live_input.device.lock().unwrap().clone();
    let connected = s.live_input.connected.load(std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "ok": true, "connected": connected, "device": device }))
}

/// POST /live-echo — écho des notes du pianiste vers la sortie MIDI avec le
/// son de la piste sélectionnée (mode Navig, piste agrandie + toggle ✨).
///
/// Envoie immédiatement au périphérique le program change (banque + PC) de
/// la piste cible sur son canal d'envoi (9 si piste drums), puis active
/// l'écho : les notes tenues sur le clavier sont renvoyées sur ce canal —
/// le pianiste entend le son de la piste en jouant.
#[derive(Deserialize)]
struct LiveEchoReq {
    /// Écho activé ? (piste sélectionnée + bouton ✨ ON)
    enabled: bool,
    /// Canal de la piste sélectionnée (None = aucune piste).
    channel: Option<u8>,
}

/// POST /tts — synthèse vocale (Piper local) : le texte est envoyé au serveur
/// Piper (127.0.0.1:5000 par défaut — service systemd ; surchargeable via
/// l'env PIPER_URL) et le WAV est renvoyé au navigateur (même origine → pas de
/// CORS). Utilisé par l'aide intégrée (lecture des rubriques à voix haute).
#[derive(Deserialize)]
struct TtsReq {
    text: String,
}

/// Appelle le serveur Piper et retourne le WAV brut.
/// URL configurable (env PIPER_URL) — testable avec un serveur factice.
fn piper_synthesize(text: &str, url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let payload = serde_json::to_string(&serde_json::json!({ "text": text }))
        .map_err(|e| format!("encodage requête TTS : {e}"))?;
    let resp = ureq::post(url)
        .set("Content-Type", "application/json")
        .send_string(&payload)
        .map_err(|e| format!("Piper injoignable : {e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("lecture réponse Piper : {e}"))?;
    if bytes.is_empty() {
        return Err("réponse Piper vide".into());
    }
    Ok(bytes)
}

async fn tts(Json(b): Json<TtsReq>) -> impl IntoResponse {
    let url = std::env::var("PIPER_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:5000/synthesize".to_string());
    let text = b.text;
    match tokio::task::spawn_blocking(move || piper_synthesize(&text, &url))
        .await
        .unwrap_or_else(|e| Err(format!("tâche TTS interrompue : {e}")))
    {
        Ok(wav) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "audio/wav")],
            wav,
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, format!("TTS indisponible : {e}")).into_response(),
    }
}

/// POST /rec-midi — démarre/arrête l'enregistrement MIDI (mode Navig, Rec).
/// À l'arrêt, renvoie les notes enregistrées (pitch, on_ms, off_ms).
#[derive(Deserialize)]
struct RecMidiReq {
    enabled: bool,
}

async fn rec_midi(State(s): State<AppState>, Json(b): Json<RecMidiReq>) -> impl IntoResponse {
    let mut rec = s.live_input.rec.lock().unwrap();
    if b.enabled {
        if rec.is_none() {
            *rec = Some(live_input::RecSession::new());
        }
        axum::Json(serde_json::json!({ "ok": true }))
    } else {
        let started = rec.is_some(); // session activée par le décompte serveur ?
        let (notes, expr) = rec.take().map(|sess| (sess.notes, sess.expr)).unwrap_or_default();
        drop(rec);
        // Fin de prise : le métronome de décompte REC n'a plus lieu de tourner.
        s.metro.stop_si_rec();
        axum::Json(serde_json::json!({ "ok": true, "notes": notes, "expr": expr, "started": started }))
    }
}

/// GET /rec-midi-state — notes en cours d'enregistrement (polling direct pour
/// l'affichage temps réel dans le piano roll).
async fn rec_midi_state(State(s): State<AppState>) -> impl IntoResponse {
    let rec = s.live_input.rec.lock().unwrap();
    let notes = rec.as_ref().map(|r| r.notes.clone()).unwrap_or_default();
    axum::Json(serde_json::json!({ "notes": notes }))
}

async fn live_echo(State(s): State<AppState>, Json(b): Json<LiveEchoReq>) -> impl IntoResponse {
    if b.enabled {
        if let Some(ch) = b.channel {
            let tracks = s.live.tracks.lock().unwrap();
            if let Some(t) = tracks.iter().find(|t| t.channel == ch) {
                let out_ch = if t.drums.load(std::sync::atomic::Ordering::Relaxed) && ch != 9 { 9 } else { ch };
                let prog = t.program.load(std::sync::atomic::Ordering::Relaxed);
                let bmsb = t.bank_msb.load(std::sync::atomic::Ordering::Relaxed);
                let blsb = t.bank_lsb.load(std::sync::atomic::Ordering::Relaxed);
                for msg in live_input::program_change_messages(out_ch, prog as u8, bmsb as u8, blsb as u8) {
                    midi_send(&s, &msg);
                }
                // Pédale de sustain : relance son état courant pour que les
                // notes écho durent aussi si la pédale était déjà enfoncée.
                let sustain = s.live_input.sustain.load(std::sync::atomic::Ordering::Relaxed);
                monitor_send(&s, &[0xB0 | out_ch, 64, if sustain { 127 } else { 0 }]);
            }
        }
    }
    *s.live_input.echo.lock().unwrap() = live_input::EchoConfig {
        enabled: b.enabled,
        channel: b.channel,
    };
    axum::Json(serde_json::json!({ "ok": true }))
}

// ─── Moteur live (thru Roland / VST3 Surge / FluidSynth) ────────────────

/// GET /vst3-presets — Liste les presets Surge XT (patches_factory),
/// catégorisés (Leads, Pads, Basses…) ; `best: true` pour le best-of ⭐.
async fn vst3_presets() -> impl IntoResponse {
    axum::Json(live_instrument::list_presets())
}

/// GET /soundfonts-list — SoundFonts .sf2/.sf3 disponibles (système +
/// ~/soundfonts), la SoundFont du serveur en premier. Pour le moteur live
/// FluidSynth et le rendu WAV par piste (engine "sf2").
async fn soundfonts_list() -> impl IntoResponse {
    axum::Json(live_instrument::scan_soundfonts())
}

/// GET /drum-map?path=<kit.sfz> — Mapping pitch → nom de percussion d'un kit
/// de batterie SFZ (sections commentées + key=). Affiché sur la marge du
/// Piano Roll quand une piste drums utilise ce kit.
async fn drum_map(
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let Some(path) = params.get("path") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"error": "paramètre path manquant"})),
        )
            .into_response();
    };
    match engine::parse_drum_sfz(path) {
        Ok(map) => axum::Json(
            map.iter()
                .map(|(pitch, name)| serde_json::json!({"pitch": pitch, "name": name}))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"error": e})),
        )
            .into_response(),
    }
}

/// POST /live-instrument — Source du monitoring des notes du pianiste :
///   {"source": "thru"}                    → Roland GM (défaut)
///   {"source": "vst3", "preset": …}      → Surge XT → audio USB → Roland
///   {"source": "fluid", "program": 51}   → FluidSynth (SoundFont GM)
///   {"source": "fluid", "soundfont": …}  → FluidSynth avec CETTE banque
/// preset = chemin .fxp OU nom partiel. program = instrument GM (0-127).
/// soundfont = chemin .sf2/.sf3 (liste GET /soundfonts-list) ; absent/None =
/// banque par défaut du serveur. Un changement de banque REDÉMARRE le
/// process FluidSynth (la banque est passée en argument au lancement —
/// FluidSynth ne peut pas changer de SoundFont à chaud par MIDI).
#[derive(Deserialize)]
struct LiveInstrumentReq {
    source: String,
    preset: Option<String>,
    program: Option<u8>,
    soundfont: Option<String>,
}

/// Chemin canonique d'une SoundFont (résout les symlinks) — utilisé pour
/// comparer deux banques indépendamment du chemin donné. Fonction pure.
fn canon_sf(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.to_string())
}

/// Extrait le chemin .sf2/.sf3 de la ligne de commande d'un process
/// FluidSynth (lecture /proc/<pid>/cmdline) : le dernier argument qui finit
/// par .sf2/.sf3. Fonction pure (testable). Retourne None si absent.
fn fluid_sf_from_cmdline(cmdline: &[u8]) -> Option<String> {
    cmdline
        .split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .filter(|a| {
            let l = a.to_lowercase();
            l.ends_with(".sf2") || l.ends_with(".sf3")
        })
        .last()
}

/// Banque réellement chargée dans le process FluidSynth qui tourne : lit
/// /proc/*/cmdline du process nommé « fluidsynth » et en extrait la
/// SoundFont. None si aucun process ou si elle n'est pas identifiable.
fn running_fluid_soundfont() -> Option<String> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for e in entries.flatten() {
        let pid = e.file_name().to_string_lossy().parse::<u32>().ok()?;
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        if comm.trim() != "fluidsynth" {
            continue;
        }
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        if let Some(sf) = fluid_sf_from_cmdline(&cmdline) {
            return Some(sf);
        }
    }
    None
}

/// Arguments de lancement du process FluidSynth LIVE — les MÊMES que chordj
/// (audio pulseaudio, polyphonie 64, 44,1 kHz, driver ALSA seq, mode serveur
/// sans shell). La banque est le dernier argument.
/// ⚠️ Format `-o name=value` en UN SEUL argument : `-o synth.polyphony 64`
/// en deux arguments fait échouer FluidSynth (« out of range »).
fn fluid_synth_args(sf: &str) -> Vec<String> {
    [
        "-a", "pulseaudio", "-g", "1.0",
        "-o", "synth.polyphony=64",
        "-o", "synth.sample-rate=44100",
        "-o", "midi.driver=alsa_seq",
        "-is", sf,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Redémarre le process FluidSynth avec la SoundFont `sf` : tue l'instance
/// courante (notre Child si on l'a lancée, sinon pkill -x fluidsynth — nom
/// exact, jamais -f), relance avec la banque (process gardé dans AppState :
/// kill/wait propre au prochain redémarrage — pas de zombie), attend que le
/// port MIDI réapparaisse et RECONNECTE l'émetteur fluid (MPE / monitoring)
/// sur le nouveau process.
fn restart_fluid_synth(s: &AppState, sf: &str) -> Result<(), String> {
    if !std::path::Path::new(sf).exists() {
        return Err(format!("SoundFont introuvable : {sf}"));
    }
    println!("🔄 FluidSynth : rechargement de la banque → {sf}");

    // 1. Tuer l'instance courante : notre Child (kill + wait) si on l'a
    //    lancée, sinon pkill -x fluidsynth (nom exact — jamais -f : le
    //    serveur s'appelle chords-server-rs, aucune collision possible).
    {
        let mut guard = s.fluid_child.lock().unwrap();
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        } else {
            let _ = std::process::Command::new("pkill")
                .arg("-x")
                .arg("fluidsynth")
                .status();
        }
    }
    // Laisser le port ALSA se libérer (max 3 s).
    for _ in 0..30 {
        if !midi::list_ports().iter().any(|n| n.to_lowercase().contains("fluid")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    // 2. Relancer avec la banque — process gardé (kill/wait au prochain
    //    changement ; il continue si le serveur meurt).
    let log_dir = "/tmp/chordjava";
    let _ = std::fs::create_dir_all(log_dir);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{log_dir}/fluidsynth.log"))
        .map_err(|e| format!("log fluidsynth : {e}"))?;
    let mut cmd = std::process::Command::new("fluidsynth");
    cmd.args(fluid_synth_args(sf));
    cmd.stdout(log.try_clone().map_err(|e| e.to_string())?);
    cmd.stderr(log);
    let child = cmd.spawn().map_err(|e| format!("fluidsynth : {e}"))?;
    *s.fluid_child.lock().unwrap() = Some(child);

    // 3. Attendre le nouveau port MIDI (max 5 s) puis reconnecter
    //    l'émetteur fluid (MPE + monitoring source=fluid).
    for _ in 0..50 {
        if let Some(h) = midi::open_by_name("fluid") {
            live_input::set_fluid_sender(&s.live_input, Box::new(move |msg: &[u8]| {
                if let Ok(mut c) = h.lock() {
                    midi::snd(&mut c, msg);
                }
            }));
            println!("✅ FluidSynth relancé avec {sf}");
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("FluidSynth redémarré mais port MIDI introuvable après 5 s".into())
}

async fn live_instrument(State(s): State<AppState>, Json(b): Json<LiveInstrumentReq>) -> impl IntoResponse {
    /// Applique le changement de source — fonction interne pour le `?`
    /// (Result<(), String>) avant la conversion en réponse HTTP.
    fn apply(s: &AppState, b: &LiveInstrumentReq) -> Result<(), String> {
        match b.source.as_str() {
            "thru" => {
                live_instrument::stop(&s.live_instrument.vst3);
                *s.live_instrument.source.lock().unwrap() = live_instrument::LiveSource::Thru;
                Ok(())
            }
            "vst3" => {
                let preset = match b.preset.as_deref() {
                    Some(p) => p.to_string(),
                    None => s
                        .live_instrument
                        .vst3
                        .preset_path
                        .lock()
                        .unwrap()
                        .clone()
                        .ok_or_else(|| {
                            "Aucun preset choisi — sélectionne un preset Surge d'abord".to_string()
                        })?,
                };
                live_instrument::start(&s.live_instrument.vst3, &preset)?;
                *s.live_instrument.source.lock().unwrap() = live_instrument::LiveSource::Vst3;
                Ok(())
            }
            "fluid" => {
                live_instrument::stop(&s.live_instrument.vst3);
                // ── Changement de banque à chaud ─────────────────────
                // Le process FluidSynth est lancé avec UNE banque en
                // argument (comme chordj) : FluidSynth ne peut pas changer
                // de SoundFont à chaud par MIDI → on redémarre le process
                // avec la banque demandée, puis on reconnecte l'émetteur.
                // `soundfont` ABSENT = ne pas changer la banque (le frontend
                // envoie le chemin explicite de la banque du serveur pour
                // revenir au défaut).
                if let Some(sf) = b.soundfont.as_deref() {
                    // Banque effectivement chargée : choix précédent, sinon
                    // la banque par défaut du serveur (celle du boot).
                    let current = s
                        .live_instrument
                        .fluid_soundfont
                        .lock()
                        .unwrap()
                        .clone()
                        .or_else(|| s.soundfont.clone())
                        .map(|c| canon_sf(&c))
                        .unwrap_or_default();
                    if canon_sf(sf) != current {
                        // Redémarrage bloquant (~1-2 s) : le process est
                        // tué puis relancé avec la banque ; le program
                        // change ci-dessous part sur le NOUVEAU process.
                        restart_fluid_synth(s, sf)?;
                    }
                    *s.live_instrument.fluid_soundfont.lock().unwrap() = Some(sf.to_string());
                }
                let program = b.program.unwrap_or(0).min(127);
                // Canal cible (écho ✨ sinon canal de jeu) — copies, verrous
                // relâchés avant tout envoi (jamais de lock imbriqué).
                let ch = {
                    let e = s.live_input.echo.lock().unwrap();
                    let m = s.live_input.mpe.lock().unwrap();
                    live_input::resolve_mpe_channel(&m, &e)
                };
                let msgs = live_input::program_change_messages(ch, program, 0, 0);
                let sender = s.live_input.fluid_sender.lock().unwrap();
                match sender.as_ref() {
                    Some(sender) => {
                        for m in &msgs {
                            sender(m);
                        }
                        let sustain = s
                            .live_input
                            .sustain
                            .load(std::sync::atomic::Ordering::Relaxed);
                        sender(&[0xB0 | ch, 64, if sustain { 127 } else { 0 }]);
                    }
                    None => {
                        return Err("FluidSynth indisponible — la cible PC n'est pas branchée"
                            .to_string());
                    }
                }
                drop(sender);
                *s.live_instrument.fluid_program.lock().unwrap() = Some(program);
                *s.live_instrument.source.lock().unwrap() = live_instrument::LiveSource::Fluid;
                Ok(())
            }
            other => Err(format!("Source inconnue : {other}")),
        }
    }
    match apply(&s, &b) {
        Ok(()) => {
            *s.live_instrument.vst3.last_error.lock().unwrap() = None;
            axum::Json(serde_json::json!({
                "ok": true,
                "state": live_instrument::status_live(&s.live_instrument),
            }))
            .into_response()
        }
        Err(e) => {
            *s.live_instrument.vst3.last_error.lock().unwrap() = Some(e.clone());
            eprintln!("⚠️ live-instrument : {e}");
            (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({ "ok": false, "error": e })),
            )
                .into_response()
        }
    }
}

/// GET /live-instrument — État courant du moteur live : source, preset
/// VST3, program FluidSynth.
async fn live_instrument_state(State(s): State<AppState>) -> impl IntoResponse {
    axum::Json(live_instrument::status_live(&s.live_instrument))
}

// ── Compatibilité : /live-vst3 (ancienne API, source vst3 uniquement) ──

#[derive(Deserialize)]
struct LiveVst3Req {
    enabled: bool,
    preset: Option<String>,
}

async fn live_vst3(State(s): State<AppState>, Json(b): Json<LiveVst3Req>) -> impl IntoResponse {
    /// Compat : {enabled, preset} → source vst3 / thru.
    fn apply(s: &AppState, b: &LiveVst3Req) -> Result<(), String> {
        if b.enabled {
            let preset = match b.preset.as_deref() {
                Some(p) => p.to_string(),
                None => s
                    .live_instrument
                    .vst3
                    .preset_path
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| {
                        "Aucun preset choisi — sélectionne un preset Surge d'abord".to_string()
                    })?,
            };
            live_instrument::start(&s.live_instrument.vst3, &preset)?;
            *s.live_instrument.source.lock().unwrap() = live_instrument::LiveSource::Vst3;
        } else {
            live_instrument::stop(&s.live_instrument.vst3);
            *s.live_instrument.source.lock().unwrap() = live_instrument::LiveSource::Thru;
        }
        Ok(())
    }
    match apply(&s, &b) {
        Ok(()) => {
            *s.live_instrument.vst3.last_error.lock().unwrap() = None;
            axum::Json(serde_json::json!({
                "ok": true,
                "state": live_instrument::status(&s.live_instrument.vst3),
            }))
            .into_response()
        }
        Err(e) => {
            *s.live_instrument.vst3.last_error.lock().unwrap() = Some(e.clone());
            eprintln!("⚠️ live-vst3 : {e}");
            (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({ "ok": false, "error": e })),
            )
                .into_response()
        }
    }
}

/// GET /live-vst3 (compat) — État du sous-moteur VST3.
async fn live_vst3_state(State(s): State<AppState>) -> impl IntoResponse {
    axum::Json(live_instrument::status(&s.live_instrument.vst3))
}

// ─── Modal MPE (🎛) — simulation de contrôleur MPE ───────────────────────

/// POST /mpe — contrôle de la modal MPE : active le monitoring des notes du
/// pianiste (relais sur le canal cible, son maîtrisé par le serveur — Local
/// Control OFF), met à jour les modulations (bend / aftertouch / timbre /
/// LFO) et les envoie IMMÉDIATEMENT au récepteur. Si une session Rec MIDI
/// tourne, chaque geste est horodaté (RecExpr) pour être réappliqué au rendu.
#[derive(Deserialize)]
struct MpeReq {
    /// Monitoring MPE actif ? (modal ouverte) — OPTIONNEL : les gestes
    /// (bend/pression/timbre/LFO) n'envoient pas `enabled` (patch partiel).
    enabled: Option<bool>,
    /// Pitch bend manuel (0-16383, centre 8192).
    bend: Option<u16>,
    /// Channel pressure (0-127).
    pressure: Option<u8>,
    /// Timbre CC74 (0-127).
    timbre: Option<u8>,
    /// Range de bend en demi-tons (RPN 0), défaut 48.
    pitch_range_st: Option<u8>,
    /// Fréquence LFO en Hz (0 = off).
    lfo_freq: Option<f32>,
    /// Profondeur LFO en demi-tons.
    lfo_depth_st: Option<f32>,
    /// Forme d'onde du LFO.
    lfo_shape: Option<mpe::LfoShape>,
    /// Canal cible explicite (None = auto : écho ✨ sinon 1).
    channel: Option<u8>,
    /// Cible du son pendant le monitoring : auto / roland / fluid.
    target: Option<mpe::MpeTarget>,
    /// Instrument GM (0-127) posé sur le canal cible (mode PC / sans Roland).
    program: Option<u8>,
}

async fn mpe(State(s): State<AppState>, Json(b): Json<MpeReq>) -> impl IntoResponse {
    let was_enabled;
    let mut st;
    {
        let m = s.live_input.mpe.lock().unwrap();
        was_enabled = m.enabled;
        st = *m; // Copy — jamais de lock mpe+echo simultanés (deadlock)
    }

    // Appliquer les changements demandés par la modal (patch partiel :
    // `enabled` absent = on n'y touche pas)
    if let Some(v) = b.enabled {
        st.enabled = v;
    }
    if let Some(v) = b.bend {
        st.bend = v;
    }
    if let Some(v) = b.pressure {
        st.pressure = v;
    }
    if let Some(v) = b.timbre {
        st.timbre = v;
    }
    if let Some(v) = b.pitch_range_st {
        st.pitch_range_st = v;
    }
    if let Some(v) = b.lfo_freq {
        st.lfo.freq = v;
    }
    if let Some(v) = b.lfo_depth_st {
        st.lfo.depth_st = v;
    }
    if let Some(v) = b.lfo_shape {
        st.lfo.shape = v;
    }
    let was_target = st.target;
    if let Some(v) = b.target {
        st.target = v;
    }
    if let Some(v) = b.program {
        st.program = v;
    }
    if b.channel.is_some() {
        st.channel = b.channel;
    }

    // Vrai si la sortie principale est FluidSynth (pas de Roland branché) :
    // le monitoring Auto passe alors par le PC — un instrument doit être posé.
    let main_is_fluid = s
        .midi
        .lock()
        .unwrap()
        .as_ref()
        .map(|l| l.port.to_lowercase().contains("fluid"))
        .unwrap_or(false);

    // Canal cible (copies — echo locké seul)
    let ch = {
        let e = s.live_input.echo.lock().unwrap();
        live_input::resolve_mpe_channel(&st, &e)
    };

    // Envoi des messages MPE vers la sortie choisie (FluidSynth si la cible
    // est « fluid », sinon la sortie principale — Roland). `force_fluid`
    // permet de viser FluidSynth même après une bascule de cible (reset).
    // Aucun verrou d'état tenu pendant l'envoi.
    let send_msgs = |s: &AppState, msgs: &[Vec<u8>], force_fluid: bool| {
        if (st.enabled && st.target == mpe::MpeTarget::Fluid) || force_fluid {
            let guard = s.live_input.fluid_sender.lock().unwrap();
            if let Some(sender) = guard.as_ref() {
                for msg in msgs {
                    sender(msg);
                }
                return;
            }
            // FluidSynth indisponible → repli sur la sortie principale
        }
        for msg in msgs {
            monitor_send(s, msg);
        }
    };

    // Changement d'instrument : posé immédiatement sur la cible résolue
    // (FluidSynth si la cible est fluid, sinon la sortie principale).
    if st.enabled && b.program.is_some() {
        send_msgs(&s, &[vec![0xC0 | ch, st.program]], false);
    }

    // Bascule de cible : FluidSynth doit être préparé (RPN + program piano)
    // à l'arrivée, et remis à zéro au départ (le bend résiduel resterait
    // appliqué aux futures notes).
    if st.enabled && st.target == mpe::MpeTarget::Fluid
        && b.target == Some(mpe::MpeTarget::Fluid)
        && was_target != mpe::MpeTarget::Fluid
    {
        let mut setup = mpe::rpn_pitch_range_messages(ch, st.pitch_range_st);
        setup.push(vec![0xC0 | ch, st.program]);
        send_msgs(&s, &setup, true);
    } else if st.enabled && was_target == mpe::MpeTarget::Fluid && st.target != mpe::MpeTarget::Fluid {
        send_msgs(&s, &mpe::expression_messages(ch, mpe::BEND_CENTER, 0, mpe::TIMBRE_CENTER, None), true);
    }

    if st.enabled && !was_enabled {
        // Activation : préparer le récepteur (RPN range + état courant) et
        // relancer la pédale de sustain (comme live-echo).
        let mut setup = mpe::rpn_pitch_range_messages(ch, st.pitch_range_st);
        // FluidSynth (cible PC, ou sortie principale sans Roland) : poser
        // l'instrument choisi pour que les notes renvoyées aient un son.
        if st.target == mpe::MpeTarget::Fluid || main_is_fluid {
            setup.push(vec![0xC0 | ch, st.program]);
        }
        setup.extend(mpe::expression_messages(ch, st.bend, st.pressure, st.timbre, None));
        let sustain = s.live_input.sustain.load(std::sync::atomic::Ordering::Relaxed);
        setup.push(vec![0xB0 | ch, 64, if sustain { 127 } else { 0 }]);
        send_msgs(&s, &setup, false);
    } else if st.enabled {
        // Geste : envoi immédiat (bend effectif LFO inclus, AT, timbre)
        let t = util::epoch_ms();
        let mut msgs = vec![
            mpe::pitch_bend_message(ch, mpe::effective_bend(&st, t)),
            mpe::channel_pressure_message(ch, st.pressure),
            mpe::timbre_message(ch, st.timbre),
        ];
        // Changement de range : re-poser le RPN 0
        if let Some(r) = b.pitch_range_st {
            msgs.extend(mpe::rpn_pitch_range_messages(ch, r));
        }
        send_msgs(&s, &msgs, false);
    } else if was_enabled {
        // Fermeture : remettre l'expression à zéro (bend centre, AT 0,
        // timbre neutre) — sinon les notes suivantes gardent le bend.
        send_msgs(&s, &mpe::expression_messages(ch, mpe::BEND_CENTER, 0, mpe::TIMBRE_CENTER, None), false);
    }

    // Enregistrer le nouvel état (même si désactivé)
    *s.live_input.mpe.lock().unwrap() = st;

    // N2 — capture du geste si une session Rec MIDI tourne
    let gesture = b.bend.is_some()
        || b.pressure.is_some()
        || b.timbre.is_some()
        || b.pitch_range_st.is_some()
        || b.lfo_freq.is_some()
        || b.lfo_depth_st.is_some()
        || b.lfo_shape.is_some();
    if gesture {
        if let Ok(mut rec) = s.live_input.rec.lock() {
            if let Some(session) = rec.as_mut() {
                let comp = s.live_input.rec_comp_ms.load(std::sync::atomic::Ordering::Relaxed) as u64;
                let now = session.now_ms().saturating_sub(comp);
                session.expr.push(mpe::RecExpr {
                    t_ms: now,
                    bend: b.bend,
                    pressure: b.pressure,
                    timbre: b.timbre,
                    pitch_range_st: b.pitch_range_st,
                    lfo: if b.lfo_freq.is_some() || b.lfo_depth_st.is_some() || b.lfo_shape.is_some() {
                        Some((st.lfo.freq, st.lfo.depth_st))
                    } else {
                        None
                    },
                });
            }
        }
    }

    axum::Json(serde_json::json!({ "ok": true }))
}

/// GET /mpe-state — état courant de la modal MPE + notes tenues + canal
/// cible résolu + session Rec active (affichage temps réel de la modal).
async fn mpe_state(State(s): State<AppState>) -> impl IntoResponse {
    // Ordre des verrous UNIFORME : echo PUIS mpe (même ordre que le callback
    // MIDI IN et le ticker LFO — sinon deadlock : le callback tient echo et
    // attend mpe pendant que cette route tient mpe et attend echo → le
    // LivePiano se fige (thread MIDI IN bloqué) avec le backend toujours OK).
    let echo = *s.live_input.echo.lock().unwrap();
    let mpe = *s.live_input.mpe.lock().unwrap();
    let ch = live_input::resolve_mpe_channel(&mpe, &echo);
    let route = live_input::monitor_output_target(&mpe, &echo);
    let active = s.live_input.active.lock().unwrap().clone();
    let rec_active = s.live_input.rec.lock().unwrap().is_some();
    let fluid_ok = s.live_input.fluid_sender.lock().unwrap().is_some();
    let main_is_fluid = s
        .midi
        .lock()
        .unwrap()
        .as_ref()
        .map(|l| l.port.to_lowercase().contains("fluid"))
        .unwrap_or(false);
    let route_str = match route {
        live_input::OutputTarget::Fluid => "fluid",
        live_input::OutputTarget::Main => "main",
    };
    axum::Json(serde_json::json!({
        "enabled": mpe.enabled,
        "bend": mpe.bend,
        "pressure": mpe.pressure,
        "timbre": mpe.timbre,
        "pitch_range_st": mpe.pitch_range_st,
        "lfo_freq": mpe.lfo.freq,
        "lfo_depth_st": mpe.lfo.depth_st,
        "lfo_shape": mpe.lfo.shape,
        "target": mpe.target,
        "program": mpe.program,
        "channel": mpe.channel,
        "target_channel": ch,
        "route": route_str,
        "echo_active": echo.enabled,
        "fluid_ok": fluid_ok,
        "main_is_fluid": main_is_fluid,
        "notes": active,
        "rec_active": rec_active,
        "effective_bend": mpe::effective_bend(&mpe, util::epoch_ms()),
    }))
}

/// POST /mpe-reset — remet l'expression à zéro (bend centre, AT 0, CC74
/// neutre) et l'envoie au récepteur. Évite les notes « bloquées » en bend.
async fn mpe_reset(State(s): State<AppState>) -> impl IntoResponse {
    let ch;
    {
        // Ordre des verrous UNIFORME : echo PUIS mpe (deadlock sinon, cf. mpe_state).
        let e = s.live_input.echo.lock().unwrap();
        let mut m = s.live_input.mpe.lock().unwrap();
        m.reset();
        ch = live_input::resolve_mpe_channel(&m, &e);
    }
    for msg in mpe::expression_messages(ch, mpe::BEND_CENTER, 0, mpe::TIMBRE_CENTER, None) {
        midi_send(&s, &msg);
    }
    axum::Json(serde_json::json!({ "ok": true }))
}

/// Sert un fichier sample (~/samples/drums/<name>) au navigateur — utilisé
/// par la boucle sample du mode Navig (lecture Web Audio côté client).
async fn sample_file(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    // Sécurité : nom de fichier simple uniquement (pas de chemin)
    if name.contains('/') || name.contains("\\") || name.contains("..") {
        return (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response();
    }
    let dir = samples::drum_dir();
    match std::fs::read(std::path::Path::new(&dir).join(&name)) {
        Ok(data) => {
            let typ = if name.to_ascii_lowercase().ends_with(".wav") {
                "audio/wav"
            } else {
                "application/octet-stream"
            };
            (StatusCode::OK, [(header::CONTENT_TYPE, typ)], data).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "sample introuvable").into_response(),
    }
}

// ─── Pads Push 3 (🥁) — banque de samples déclenchables ────────────────

/// POST /pad-sample — import d'un sample (wav/mp3/ogg/flac/m4a/aiff) pour
/// les pads. Body BRUT (les octets du fichier), nom d'origine dans le
/// header `x-filename` (utilisé pour l'extension). Retourne le nom stocké.
async fn pad_upload(
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("sample.wav")
        .to_string();
    let ext = std::path::Path::new(&fname)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("wav")
        .to_string();
    match pads::save(&body, &ext) {
        Ok(name) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "name": name }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// GET /pad-samples — liste des samples importés pour les pads.
async fn pad_samples() -> impl IntoResponse {
    axum::Json(serde_json::json!(pads::list()))
}

/// GET /pad-sample/<name> — sert un sample de pad (content-type selon
/// l'extension).
async fn pad_sample(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    let Some(path) = pads::path_for(&name) else {
        return (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response();
    };
    match std::fs::read(&path) {
        Ok(data) => {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("wav");
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, pads::content_type(ext))],
                data,
            )
                .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "sample introuvable").into_response(),
    }
}

/// POST /pad-trigger — joue un sample de pad côté SERVEUR (ffplay, tous
/// formats, sortie audio du PC). Retrigger : le process du même fichier est
/// tué avant le nouveau spawn. `loop` (défaut vrai — mode loop par défaut
/// du 64-pad) : ffplay -loop 0, le sample boucle jusqu'au ■ Stop. Le
/// frontend choisit le chemin de lecture (navigateur Web Audio ou serveur).
#[derive(serde::Deserialize)]
struct PadTriggerReq {
    /// Nom du sample stocké (pad_*.ext) — validé côté serveur.
    file: String,
    /// Volume 0-100 (ffplay -volume).
    volume: Option<u8>,
    /// Boucle le sample en continu (défaut : vrai) — `loop` est un mot-clé
    /// Rust, le champ est `looping` (JSON : `loop`).
    #[serde(rename = "loop")]
    looping: Option<bool>,
}

async fn pad_trigger(State(s): State<AppState>, Json(b): Json<PadTriggerReq>) -> impl IntoResponse {
    match pads::trigger_pad(&b.file, b.volume.unwrap_or(100), b.looping.unwrap_or(true), &s.pad_players) {
        Ok(()) => StatusCode::OK.into_response(),
        Err(pads::PadPlayError::BadName) => (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response(),
        Err(pads::PadPlayError::NotFound) => (StatusCode::NOT_FOUND, "sample introuvable").into_response(),
        Err(pads::PadPlayError::Spawn(e)) => (StatusCode::INTERNAL_SERVER_ERROR, format!("lecture impossible : {e}")).into_response(),
    }
}

/// POST /pad-stop — coupe toutes les lectures serveur en cours (■ Stop).
async fn pad_stop(State(s): State<AppState>) -> impl IntoResponse {
    pads::stop_all_pads(&s.pad_players);
    StatusCode::OK.into_response()
}

// ─── Kits de batterie personnels (🥁 sampler maison — v1) ──────────────

/// GET /kits — liste des kits (nom + nombre d'échantillons).
async fn kits_list() -> impl IntoResponse {
    axum::Json(serde_json::json!(kits::list()))
}

/// GET /kit/<name> — mapping du kit (objet JSON `kit.json`).
async fn kit_load(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    match kits::load(&name) {
        Some(v) => (StatusCode::OK, axum::Json(v)).into_response(),
        None => (StatusCode::NOT_FOUND, "kit introuvable").into_response(),
    }
}

/// POST /kit/<name> — enregistre le mapping du kit (objet JSON).
async fn kit_save(
    axum::extract::Path(name): axum::extract::Path<String>,
    axum::Json(v): axum::Json<serde_json::Value>,
) -> impl IntoResponse {
    match kits::save(&name, &v) {
        Ok(()) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// DELETE /kit/<name> — supprime le kit entier (mapping + échantillons).
async fn kit_delete(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    match kits::delete(&name) {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// POST /kit/<name>/sample — import d'un échantillon du kit : body BRUT
/// (les octets du fichier), nom d'origine dans le header `x-filename`
/// (sert à valider l'extension : wav/mp3/ogg/flac/m4a/aiff).
async fn kit_upload(
    axum::extract::Path(name): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("sample.wav")
        .to_string();
    match kits::save_sample(&name, &fname, &body) {
        Ok(stored) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "ok": true, "file": stored })),
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// DELETE /kit/<name>/sample/<file> — retire un échantillon du kit.
async fn kit_delete_sample(
    axum::extract::Path((name, file)): axum::extract::Path<(String, String)>,
) -> impl IntoResponse {
    match kits::delete_sample(&name, &file) {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// POST /kit/<name>/duplicate — DUPLIQUE le kit <name> sous un nouveau nom
/// (body JSON `{ "name": "<nouveau>" }`). Copie le mapping ET les échantillons.
async fn kit_duplicate(
    axum::extract::Path(name): axum::extract::Path<String>,
    axum::Json(v): axum::Json<serde_json::Value>,
) -> impl IntoResponse {
    let to = v
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    match kits::duplicate(&name, &to) {
        Ok(()) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "ok": true, "name": to })),
        )
            .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// GET /kit-file/<kit>/<file> — sert un échantillon de kit (audio/*).
async fn kit_file(
    axum::extract::Path((kit, file)): axum::extract::Path<(String, String)>,
) -> impl IntoResponse {
    let Some(p) = kits::sample_path(&kit, &file) else {
        return (StatusCode::NOT_FOUND, "échantillon introuvable").into_response();
    };
    match std::fs::read(&p) {
        Ok(data) => {
            let ct = kits::content_type(&kits::ext_of(&file));
            (StatusCode::OK, [(header::CONTENT_TYPE, ct)], data).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "échantillon introuvable").into_response(),
    }
}

// ─── Audio — pistes enregistrées (🎙️ mode PostProd) ────────────────────

/// POST /audio-upload — enregistre une piste audio enregistrée dans le
/// navigateur (WAV brut). Body BRUT (les octets du fichier), nom d'origine
/// dans le header `x-filename` (servira à la partie « nom » lisible ;
/// l'extension est TOUJOURS forcée en `.wav`). Retourne le nom stocké
/// (`audio_<timestamp>_<nom>.wav`).
async fn audio_upload(
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let fname = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    match audio::save(&body, &fname) {
        Ok(name) => (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "name": name }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// GET /audio-files — liste des pistes audio enregistrées (tri date desc).
async fn audio_files() -> impl IntoResponse {
    axum::Json(serde_json::json!(audio::list()))
}

/// GET /audio-file/<name> — sert une piste audio enregistrée (audio/wav).
async fn audio_file(axum::extract::Path(name): axum::extract::Path<String>) -> impl IntoResponse {
    let Some(path) = audio::path_for(&name) else {
        return (StatusCode::BAD_REQUEST, "nom de fichier invalide").into_response();
    };
    match std::fs::read(&path) {
        Ok(data) => {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("wav");
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, audio::content_type(ext))],
                data,
            )
                .into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "piste introuvable").into_response(),
    }
}

/// GET /audio-in-latency — compensation de latence de l'entrée audio (ms).
async fn audio_in_latency_get(State(s): State<AppState>) -> impl IntoResponse {
    let ms = s.audio_in_latency_ms.load(std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "ms": ms }))
}

/// POST /audio-in-latency — règle la compensation (0-500 ms).
#[derive(serde::Deserialize)]
struct AudioLatencyReq { ms: u32 }

async fn audio_in_latency_post(State(s): State<AppState>, Json(b): Json<AudioLatencyReq>) -> impl IntoResponse {
    let ms = b.ms.min(500);
    s.audio_in_latency_ms.store(ms, std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "ok": true, "ms": ms }))
}

/// Construit le routeur Axum complet (routes API + fallback frontend).
/// Séparé de `main` pour être testable : les tests d'intégration HTTP
/// GET /instruments-list — Liste les instruments disponibles pour le rendu
/// hors-FluidSynth : banques SFZ (scan `~/Dev/zic_dev/dev/vst3_instruments`)
/// + plugins VST3 natifs (scan `~/.vst3` via vst3-host).
async fn instruments_list() -> impl IntoResponse {
    #[derive(serde::Serialize)]
    struct Instrument {
        name: String,
        path: String,
        kind: String, // "sfz" | "vst3"
    }
    let mut out: Vec<Instrument> = Vec::new();

    // SFZ : dossier d'instruments libres — variable d'env CHORDZIC_SFZ_DIR
    // (standalone Mac/Windows : le script d'installation la pose), défaut :
    // chemin de dev du PC d'Eric.
    let home = std::env::var("HOME").unwrap_or_default();
    let root = std::env::var("CHORDZIC_SFZ_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(&home).join("Dev/zic_dev/dev/vst3_instruments")
        });
    if root.exists() {
        for (name, path) in engine::scan_sfz_instruments(&root) {
            out.push(Instrument {
                name,
                path,
                kind: "sfz".into(),
            });
        }
    }

    // VST3 : scan des dossiers standards de la plateforme (~/.vst3, macOS
    // ~/Library/Audio/Plug-Ins/VST3, Windows Program Files/Common Files/VST3)
    let mut builder = vst3_host::Vst3Host::builder();
    for dir in live_instrument::vst3_search_dirs() {
        builder = builder.add_scan_path(dir);
    }
    match builder.build().and_then(|mut h| h.discover_plugins()) {
        Ok(plugins) => {
            for p in plugins {
                out.push(Instrument {
                    name: p.name,
                    path: p.path.display().to_string(),
                    kind: "vst3".into(),
                });
            }
        }
        Err(e) => eprintln!("Scan VST3 impossible : {e}"),
    }

    axum::Json(out)
}

/// montent l'app en mémoire (tower::ServiceExt::oneshot) sans socket.
///
/// En mode standalone, les routes du frontend sont servies par
/// `frontend_embed::serve`. En mode dev, la route GET / sert l'index.html
/// statique (le frontend est servi par Vite sur :5176).
fn build_app(state: AppState) -> Router {
    let mut app = Router::new()
        .route("/play", post(play))
        .route("/config", post(conf))
        .route("/stop", post(stop))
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
        .route("/audio-files", get(audio_files))
        .route("/audio-file/:name", get(audio_file))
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
        .route("/save", post(grilles::save_grille))
        .route("/grilles", get(grilles::list_grilles))
        .route("/grilles/:name", get(grilles::get_grille).delete(grilles::delete_grille))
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
        let tempo: u32 = args[1].parse().map_err(|_| "tempo invalide".to_string())?;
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
    use std::sync::atomic::{AtomicU16, AtomicU8};
    use std::sync::Mutex;

    let state = AppState {
        midi,
        midi_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        soundfont,
        pad_players: Arc::new(Mutex::new(HashMap::new())),
        last_seed: Arc::new(Mutex::new(None)),
        fluid_child: Arc::new(Mutex::new(None)),
        metro: Arc::new(metro::MetroState::new()),
        live: Arc::new(Live {
            tracks: Mutex::new(vec![
                LiveTrack::new(0, 51, 60),
                LiveTrack::new(2, 33, 70),
                LiveTrack::new(3, 48, 60),
                LiveTrack::new(9, 1, 90),
                LiveTrack::new(4, 2, 50),
            ]),
            pattern: AtomicU8::new(PAT_ROCK),
            tempo: AtomicU16::new(120),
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
    axum::serve(listener, app).await.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "reggae": { "fill_rate": 99 },
            "kit": "TestKit", "kits": { "9": "K9" },
            "tracks": [{ "channel": 3, "program": 7, "volume": 11, "mute": true,
                         "bank_msb": 1, "bank_lsb": 2 }],
            "tonality": { "tonic": 5, "minor": true },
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

    #[test]
    fn start_sec_from_beats_conversion() {
        assert_eq!(start_sec_from_beats(None, 120), 0.0);
        assert_eq!(start_sec_from_beats(Some(0.0), 120), 0.0);
        assert_eq!(start_sec_from_beats(Some(4.0), 120), 2.0);
        assert_eq!(start_sec_from_beats(Some(1.0), 60), 1.0);
        // Grille EFFECTIVE (tempo MIDI µs arrondi) : 123 BPM → 487804 µs/noire
        // (pas 60/123 = 487804,878 µs) — la durée réelle du rendu FluidSynth.
        assert!((start_sec_from_beats(Some(2.5), 123) - 1.21951).abs() < 1e-9);
    }

    /// La durée d'une mesure (4 noires) sur la grille effective : 133 BPM →
    /// 4 × floor(60e6/133) µs = 1,804508 s — et 8 mesures = 14,436064 s EXACT
    /// (multiple strict : la fin du morceau tombe sur une frontière de mesure,
    /// le sample recadré sur cette grille ne décroche ni à la fin ni au wrap).
    #[test]
    fn duree_morceau_multiple_de_la_mesure_effective() {
        let tempo = 133u32;
        let tus = tempo_us_of(tempo);
        assert_eq!(tus, 451_127.0); // floor(60e6/133)
        let measure = 4.0 * tus / 1e6;
        assert!((measure - 1.804508).abs() < 1e-12);
        // 8 mesures (32 beats) : durée EXACTE, multiple strict de la mesure
        let dur32 = 32.0 * tus / 1e6;
        assert!((dur32 / measure - 8.0).abs() < 1e-12);
        // L'ancienne grille (60/tempo) donnait 14,4360902 s — PAS multiple :
        // la différence (26 µs par boucle du morceau) s'accumulait au wrap.
        let old = 32.0 * 60.0 / tempo as f64;
        assert!((old - dur32).abs() > 1e-6);
        // Tempos diviseurs exacts de 60e6 : aucune différence (120 BPM).
        assert_eq!(tempo_us_of(120), 500_000.0);
        assert_eq!(tempo_us_of(160), 375_000.0);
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
        use std::sync::atomic::{AtomicU16, AtomicU8};
        AppState {
            midi: Arc::new(Mutex::new(None)),
            midi_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            soundfont: None,
            pad_players: Arc::new(Mutex::new(HashMap::new())),
            last_seed: Arc::new(Mutex::new(None)),
            fluid_child: Arc::new(Mutex::new(None)),
            metro: Arc::new(metro::MetroState::new()),
            live: Arc::new(Live {
                tracks: Mutex::new(vec![
                    LiveTrack::new(0, 51, 60),
                    LiveTrack::new(2, 33, 70),
                    LiveTrack::new(3, 48, 60),
                    LiveTrack::new(9, 1, 90),
                    LiveTrack::new(4, 2, 50),
                ]),
                pattern: AtomicU8::new(patterns::PAT_ROCK),
                tempo: AtomicU16::new(120),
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
    use super::*;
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
