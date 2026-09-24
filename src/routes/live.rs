//! Routes LIVE : ports MIDI, entrée clavier (live-input), écho, VST3, SoundFonts
//! et moteur live (FluidSynth/VST3).
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use serde::Deserialize;

use crate::live_input as live_input_state;
use crate::live_instrument as live_engine;
use crate::midi;
use crate::monitor_send;
use crate::state::{AppState, MidiLink};
use crate::midi_send;

/// POST /midi-port — rebranche la sortie MIDI sur un port (par index).
#[derive(serde::Deserialize)]
pub(crate) struct MidiPortReq {
    index: usize,
}

/// GET /midi-ports — liste les ports MIDI de sortie + le port courant.
pub(crate) async fn midi_ports(State(s): State<AppState>) -> impl IntoResponse {
    let ports = midi::list_ports();
    let current = s.midi.lock().unwrap().as_ref().map(|l| l.port.clone()).unwrap_or_default();
    (StatusCode::OK, axum::Json(serde_json::json!({ "ports": ports, "current": current })))
}

pub(crate) async fn midi_port(State(s): State<AppState>, Json(b): Json<MidiPortReq>) -> impl IntoResponse {
    match midi::connect_port(b.index) {
        Some((handle, port)) => {
            *s.midi.lock().unwrap() = Some(MidiLink { handle, port: port.clone() });
            (StatusCode::OK, axum::Json(serde_json::json!({ "ok": true, "port": port }))).into_response()
        }
        None => (StatusCode::BAD_REQUEST, "Index de port MIDI invalide").into_response(),
    }
}

/// POST /live-input-link — coupe ou rebranche la communication MIDI avec le
/// clavier (bouton « disconnect/reconnect » du mode Navig) : comme un
/// débranchement physique du câble. Le pianiste peut s'entraîner sur ses
/// propres sons (local control on) sans envoyer de données au PC.
#[derive(Deserialize)]
pub(crate) struct LiveInputLinkReq {
    /// Lien actif ? (true = reconnect, false = disconnect)
    connected: bool,
}

/// GET /live-input — état de l'entrée MIDI live : le clavier écouté et les
/// notes actuellement tenues (pitchs MIDI). Le frontend fait la
/// reconnaissance d'accords avec son harmonie (QUALITY_INTERVALS).
/// `connected` = le lien MIDI est actif (false = bouton disconnect du mode
/// Navig : écoute fermée, entraînement en local control on).
pub(crate) async fn live_input(State(s): State<AppState>) -> impl IntoResponse {
    let device = s.live_input.device.lock().unwrap().clone();
    let active = s.live_input.active.lock().unwrap().clone();
    let connected = s.live_input.connected.load(std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "device": device, "active": active, "connected": connected }))
}

pub(crate) async fn live_input_link(State(s): State<AppState>, Json(b): Json<LiveInputLinkReq>) -> impl IntoResponse {
    live_input_state::set_connected(&s.live_input, b.connected);
    let device = s.live_input.device.lock().unwrap().clone();
    let connected = s.live_input.connected.load(std::sync::atomic::Ordering::Relaxed);
    axum::Json(serde_json::json!({ "ok": true, "connected": connected, "device": device }))
}

pub(crate) async fn live_echo(State(s): State<AppState>, Json(b): Json<LiveEchoReq>) -> impl IntoResponse {
    if b.enabled {
        if let Some(ch) = b.channel {
            let tracks = s.live.tracks.lock().unwrap();
            if let Some(t) = tracks.iter().find(|t| t.channel == ch) {
                let out_ch = if t.drums.load(std::sync::atomic::Ordering::Relaxed) && ch != 9 { 9 } else { ch };
                let prog = t.program.load(std::sync::atomic::Ordering::Relaxed);
                let bmsb = t.bank_msb.load(std::sync::atomic::Ordering::Relaxed);
                let blsb = t.bank_lsb.load(std::sync::atomic::Ordering::Relaxed);
                for msg in live_input_state::program_change_messages(out_ch, prog as u8, bmsb as u8, blsb as u8) {
                    midi_send(&s, &msg);
                }
                // Pédale de sustain : relance son état courant pour que les
                // notes écho durent aussi si la pédale était déjà enfoncée.
                let sustain = s.live_input.sustain.load(std::sync::atomic::Ordering::Relaxed);
                monitor_send(&s, &[0xB0 | out_ch, 64, if sustain { 127 } else { 0 }]);
            }
        }
    }
    *s.live_input.echo.lock().unwrap() = live_input_state::EchoConfig {
        enabled: b.enabled,
        channel: b.channel,
    };
    axum::Json(serde_json::json!({ "ok": true }))
}

/// POST /live-echo — écho des notes du pianiste vers la sortie MIDI avec le
/// son de la piste sélectionnée (mode Navig, piste agrandie + toggle ✨).
///
/// Envoie immédiatement au périphérique le program change (banque + PC) de
/// la piste cible sur son canal d'envoi (9 si piste drums), puis active
/// l'écho : les notes tenues sur le clavier sont renvoyées sur ce canal —
/// le pianiste entend le son de la piste en jouant.
#[derive(Deserialize)]
pub(crate) struct LiveEchoReq {
    /// Écho activé ? (piste sélectionnée + bouton ✨ ON)
    enabled: bool,
    /// Canal de la piste sélectionnée (None = aucune piste).
    channel: Option<u8>,
}

/// GET /vst3-presets — Liste les presets Surge XT (patches_factory),
/// catégorisés (Leads, Pads, Basses…) ; `best: true` pour le best-of ⭐.
pub(crate) async fn vst3_presets() -> impl IntoResponse {
    axum::Json(live_engine::list_presets())
}

/// GET /soundfonts-list — SoundFonts .sf2/.sf3 disponibles (système +
/// ~/soundfonts), la SoundFont du serveur en premier. Pour le moteur live
/// FluidSynth et le rendu WAV par piste (engine "sf2").
pub(crate) async fn soundfonts_list() -> impl IntoResponse {
    axum::Json(live_engine::scan_soundfonts())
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
pub(crate) struct LiveInstrumentReq {
    source: String,
    preset: Option<String>,
    program: Option<u8>,
    soundfont: Option<String>,
}

pub(crate) async fn live_instrument(State(s): State<AppState>, Json(b): Json<LiveInstrumentReq>) -> impl IntoResponse {
    /// Applique le changement de source — fonction interne pour le `?`
    /// (Result<(), String>) avant la conversion en réponse HTTP.
    fn apply(s: &AppState, b: &LiveInstrumentReq) -> Result<(), String> {
        match b.source.as_str() {
            "thru" => {
                live_engine::stop(&s.live_instrument.vst3);
                *s.live_instrument.source.lock().unwrap() = live_engine::LiveSource::Thru;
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
                live_engine::start(&s.live_instrument.vst3, &preset)?;
                *s.live_instrument.source.lock().unwrap() = live_engine::LiveSource::Vst3;
                Ok(())
            }
            "fluid" => {
                live_engine::stop(&s.live_instrument.vst3);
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
                    live_input_state::resolve_mpe_channel(&m, &e)
                };
                let msgs = live_input_state::program_change_messages(ch, program, 0, 0);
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
                *s.live_instrument.source.lock().unwrap() = live_engine::LiveSource::Fluid;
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
                "state": live_engine::status_live(&s.live_instrument),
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
pub(crate) async fn live_instrument_state(State(s): State<AppState>) -> impl IntoResponse {
    axum::Json(live_engine::status_live(&s.live_instrument))
}

#[derive(Deserialize)]
pub(crate) struct LiveVst3Req {
    enabled: bool,
    preset: Option<String>,
}

pub(crate) async fn live_vst3(State(s): State<AppState>, Json(b): Json<LiveVst3Req>) -> impl IntoResponse {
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
            live_engine::start(&s.live_instrument.vst3, &preset)?;
            *s.live_instrument.source.lock().unwrap() = live_engine::LiveSource::Vst3;
        } else {
            live_engine::stop(&s.live_instrument.vst3);
            *s.live_instrument.source.lock().unwrap() = live_engine::LiveSource::Thru;
        }
        Ok(())
    }
    match apply(&s, &b) {
        Ok(()) => {
            *s.live_instrument.vst3.last_error.lock().unwrap() = None;
            axum::Json(serde_json::json!({
                "ok": true,
                "state": live_engine::status(&s.live_instrument.vst3),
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
pub(crate) async fn live_vst3_state(State(s): State<AppState>) -> impl IntoResponse {
    axum::Json(live_engine::status(&s.live_instrument.vst3))
}

/// Chemin canonique d'une SoundFont (résout les symlinks) — utilisé pour
/// comparer deux banques indépendamment du chemin donné. Fonction pure.
pub(crate) fn canon_sf(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.to_string())
}

/// Extrait le chemin .sf2/.sf3 de la ligne de commande d'un process
/// FluidSynth (lecture /proc/<pid>/cmdline) : le dernier argument qui finit
/// par .sf2/.sf3. Fonction pure (testable). Retourne None si absent.
pub(crate) fn fluid_sf_from_cmdline(cmdline: &[u8]) -> Option<String> {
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
pub(crate) fn running_fluid_soundfont() -> Option<String> {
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
pub(crate) fn fluid_synth_args(sf: &str) -> Vec<String> {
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
pub(crate) fn restart_fluid_synth(s: &AppState, sf: &str) -> Result<(), String> {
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
            live_input_state::set_fluid_sender(&s.live_input, Box::new(move |msg: &[u8]| {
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
