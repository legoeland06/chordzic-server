//! Routes de LECTURE : play/config/stop, injection de notes, lecture MIDI
//! Navig (navig-play, navig-play-midi, navig-stop-midi) et dernier WAV.
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use serde::Deserialize;
use std::sync::Arc;

use crate::click;
use crate::midi;
use crate::live_input;
use crate::metro;
use crate::midi::{
    apply_tracks, cc, no_mv, pb, pc, play_notes, rch, ChordEv, TrackCfg as MidiTrackCfg,
};
use crate::patterns::{groove_code, pat};
use crate::render;
use crate::state::AppState;
use crate::types::{nd, nv, MetroRecReq, PlayReq, Rsp};
use crate::util;
use crate::{midi_send, monitor_send};
use crate::{
    apply_session_seed, build_all_notes, next_click_state, note_off_clamped,
    render_inputs, select_notes, sig_code, start_sec_from_beats, tempo_us_of, note_loop_window_ms,
};

/// POST /play — Lance la lecture live.
///
/// 1. Met à jour l'état live (tempo, pattern, signature, mutes)
/// 2. Si des tracks sont fournis, les applique
/// 3. Si des loops WAV sont actifs, lance la boucle correspondante
/// 4. Si une séquence est fournie → lance `play_seq` dans un thread
/// 5. Sinon si des notes sont fournies → lance `play_notes`
pub(crate) async fn play(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
    let lv = &s.live;

    // ── Config ──────────────────────────────────────────────────
    if b.tempo > 0.0 {
        // État live : centi-BPM (BPM × 100) pour préserver 2 décimales.
        lv.tempo.store((b.tempo * 100.0).round() as u32, std::sync::atomic::Ordering::Relaxed);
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
                rcfg.tempo_map.clone(),
                b.automation.clone(),
                Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
pub(crate) async fn conf(State(s): State<AppState>, Json(b): Json<Cfg>) -> impl IntoResponse {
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
        lv.tempo.store((t.max(0.0) * 100.0).round() as u32, std::sync::atomic::Ordering::Relaxed);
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
pub(crate) async fn stop(State(s): State<AppState>) -> impl IntoResponse {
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

pub(crate) async fn note(State(s): State<AppState>, Json(b): Json<NoteReq>) -> impl IntoResponse {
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

pub(crate) async fn piano_note(State(s): State<AppState>, Json(b): Json<PianoNoteReq>) -> impl IntoResponse {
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

/// POST /note — audition d'une note en direct (preview PianoRoll).
///
/// Joue immédiatement une note sur le canal demandé via FluidSynth
/// (note on + note off après `duration_ms`). Le program de la piste
/// configurée est appliqué avant la note (sauf drums, kit fixe).
#[derive(Deserialize)]
pub(crate) struct NoteReq {
    channel: u8,
    pitch: u8,
    #[serde(default = "nv")]
    velocity: u8,
    #[serde(default = "nd")]
    duration_ms: u64,
}

/// POST /piano-note — LivePiano cliquable : note-on / note-off envoyée au
/// périphérique (Roland) comme un vrai appui de touche.
///
/// `channel` optionnel : canal cible (piste sélectionnée en mode Navig) ;
/// sinon le canal d'écho configuré ; sinon canal 1 (0). Si le canal
/// correspond à une piste drums, la note part sur le canal drums natif (9).
#[derive(Deserialize)]
pub(crate) struct PianoNoteReq {
    pitch: u8,
    #[serde(default = "nv")]
    velocity: u8,
    on: bool,
    channel: Option<u8>,
}

/// Requête POST /config — modifie la configuration en temps réel.
///
/// Tous les champs sont Option, on ne modifie que ce qui est présent.
#[derive(Deserialize)]
pub(crate) struct Cfg {
    drums: Option<bool>,
    bass: Option<bool>,
    arpeggios: Option<bool>,
    nappes: Option<bool>,
    pattern: Option<String>,
    groove: Option<String>,
    tempo: Option<f64>,
    sig: Option<String>,
    instrument: Option<u16>,
    tracks: Option<Vec<MidiTrackCfg>>,
    walking: Option<bool>,
    master_vol: Option<u8>,
    use432: Option<bool>,
}

/// POST /navig-play-midi — lecture MIDI temps réel (mode Navig) : toutes les
/// pistes (grille + notes personnalisées du PianoRoll) jouées sur le port MIDI
/// courant (ex. Roland), comme le mode Live mais avec le contenu du Navig.
pub(crate) async fn navig_play_midi(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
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

    if !b.automation.is_empty() {
        let actives: Vec<String> = b.automation.iter()
            .filter(|(_, a)| a.pitch.as_ref().map_or(false, |p| p.enabled && !p.points.is_empty())
                || a.volume.as_ref().map_or(false, |v| v.enabled && !v.points.is_empty()))
            .map(|(k, _)| k.clone()).collect();
        println!("🎛 automatisation : {} canal(aux) actif(s) {:?}", actives.len(), actives);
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
            let started_at = Arc::new(std::sync::atomic::AtomicU64::new(0));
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
                b.metro_rec.is_none() && !b.no_click,
                s.metro.clone(),
                b.metro_rec.clone(),
                rcfg.tempo_map.clone(),
                b.automation.clone(),
                started_at.clone(),
            );
            drop(guard);
            // Attendre que le thread ait publié son instant de départ (≤ 200 ms).
            // Attente de l'instant de départ (≤ 200 ms). NOTE : ce handler est
            // async ; l'attente reste bloquante (thread::sleep) car le déporter
            // rend le future non-Send (valeurs non-Send conservées). À
            // restructurer (canal oneshot) dans un lot dédié.
            let mut waited = 0u32;
            while started_at.load(std::sync::atomic::Ordering::SeqCst) == 0 && waited < 200 {
                std::thread::sleep(std::time::Duration::from_millis(1));
                waited += 1;
            }
            let started_ms = started_at.load(std::sync::atomic::Ordering::SeqCst);
            // INSTANT RÉEL DE LA PREMIÈRE NOTE : le thread ajoute un PRÉ-ROLL
            // (métronome externe, ~900 ms) + `rec_after_beats` avant de jouer.
            // C'est cette référence que le client doit utiliser pour caler son
            // décompte (sinon blanc entre le dernier clic et l'accompagnement).
            let rec_delay_ms = b.rec_after_beats
                .map(|rb| crate::render::beat_to_sec(rb.max(0.0), b.tempo, &rcfg.tempo_map) * 1000.0)
                .unwrap_or(0.0);
            let preroll_ms = b.metro_rec.as_ref()
                .map(|m| m.preroll_ms.unwrap_or(900) as f64)
                .unwrap_or(0.0);
            let music_at_ms = if started_ms > 0 {
                started_ms + preroll_ms.round() as u64 + rec_delay_ms.round() as u64
            } else { 0 };
            let dur = all_notes.iter().map(|n| n.start_time + n.duration).fold(0.0, f64::max)
                * tempo_us_of(b.tempo) / 1e6;
            (StatusCode::OK, axum::Json(serde_json::json!({
                "ok": true, "notes": all_notes.len(), "duration_sec": dur.round(),
                "started_at_ms": started_ms, "music_at_ms": music_at_ms
            }))).into_response()
        }
        None => (StatusCode::INTERNAL_SERVER_ERROR, "Aucun port MIDI connecté").into_response(),
    }
}

/// POST /navig-stop-midi — arrête la lecture MIDI en cours : invalide la
/// génération courante (les threads en attente s'arrêtent) + coupe le son
/// (CC120 All Sound Off + CC123 All Notes Off + CC121 Reset Controllers).
pub(crate) async fn navig_stop_midi(State(s): State<AppState>) -> impl IntoResponse {
    s.midi_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // ⚠️ NE PAS arrêter ici le métronome de prise : cette route est appelée
    // par TOUTE fin de lecture MIDI (y compris quand elle n'a rien à voir avec
    // l'enregistrement audio en cours). C'était la cause du métronome qui
    // « disparaissait après quelques mesures ». Le métronome de prise est
    // arrêté par `POST /metro-stop`, émis par la fin de PRISE elle-même.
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

/// POST /navig-play — lecture SERVEUR du rendu en double canaux :
/// le WAV principal (canaux 1-2) + le clic (canaux 3-4) sur un appareil
/// MULTICANAL (agrégat CoreAudio) → UNE seule horloge, synchro
/// échantillon-parfaite entre les deux sorties physiques.
pub(crate) async fn navig_play(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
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
        let smf = render::generate_smf_from_custom_with_tempo(&merged, &tracks, b.tempo, rcfg.use432, &rcfg.tempo_map);
        let tb = merged.iter().map(|n| n.start_time + n.duration).fold(0.0, f64::max);
        (smf, tb, merged)
    } else {
        let smf = render::generate_smf_fmt0(&notes_arrays, &beats, &rcfg, &b.automation);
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
    let click_smf = render::generate_click_smf(b.tempo.max(1.0), bars, total_beats, cfg.accent, cfg.sound);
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

/// GET /navig-last-wav — dernier rendu du mode séparé (cache double canaux
/// de `/navig-play`) : WAV principal + clic mélangé au volume courant.
/// Utilisé par l'extraction audio du frontend (« Extraire le WAV » du mode
/// Navig) quand la lecture est passée par le serveur (pas de buffer dans le
/// navigateur — bug « Aucun WAV à extraire »).
pub(crate) async fn navig_last_wav(State(s): State<AppState>) -> impl IntoResponse {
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

/// Joue des notes (mode Navig) en MIDI temps réel sur la connexion donnée :
/// reset + program changes des pistes (avec sends FX), puis note-on/off
/// programmés au bon timing (start_time/duration en beats, tempo).
/// `start_at` : position de départ en beats (les notes antérieures sont ignorées).
/// `gen`/`gen_ref` : génération de lecture — un thread ne joue que si SA
/// génération est toujours la courante (stop/relance → invalidation propre).
pub(crate) fn midi_play_custom(
    handle: midi::MidiHandle,
    notes: Vec<render::CustomNote>,
    tracks: Vec<render::TrackCfg>,
    tempo: f64,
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
    tempo_map: Vec<(f64, f64)>,
    automation: std::collections::HashMap<String, crate::types::TrackAutomation>,
    started_at: Arc<std::sync::atomic::AtomicU64>,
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
        // CARTE DES TEMPI : conversion beat → ms par morceaux. Carte vide ⇒
        // b*tempo_ms, soit EXACTEMENT l'ancien comportement.
        let b2ms = |b: f64| crate::render::beat_to_sec(b, tempo, &tempo_map) * 1000.0;
        let elapsed_ms = |base: f64, beat_in_cycle: f64| b2ms(base + beat_in_cycle) - b2ms(base);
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
        let rec_delay_ms = b2ms(rec_after_beats.unwrap_or(0.0));
        // Intervalle de boucle (locators [L, R[ en beats) : le repeat boucle
        // [L, R[ au lieu du morceau complet. Sans intervalle valide :
        // boucle complète (loop_start = 0, loop_end = total_beats).
        let loop_end = if loop_end > loop_start + 0.01 { loop_end } else { total_beats };
        let loop_len_ms = (b2ms(loop_end) - b2ms(loop_start)).max(0.0); // durée d'un cycle
        // Durée de la passe 0 (depuis start_at) : après un scrub, la 1re
        // passe est plus courte que l'intervalle ; les cycles suivants
        // durent loop_len_ms — même référentiel que le WAV.
        let pass0_len_ms = (b2ms(loop_end) - b2ms(start_at)).max(0.0);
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
            .map(|n| ((b2ms(n.start_time + n.duration) - b2ms(n.start_time)).max(60.0)) as u64)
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
                        let (target_ms, end_ms) = note_loop_window_ms(pass, n.start_time, start_at, loop_start, loop_end, &b2ms);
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
        let dur_click_ms = b2ms(0.15) as u64;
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
                    let base = if cycle == 0 { start_at } else { loop_start };
                    let beat_in_cycle = b as f64 - base;
                    let target_ms = (offset_ms + elapsed_ms(base, beat_in_cycle) + shift_ms).max(0.0);
                    push_ev!(target_ms, Ev::ClickOn);
                }
            }};
        }

        let start = std::time::Instant::now();
        // MESURE EXACTE du départ : epoch ms au moment précis où le scheduler
        // commence. Le handler la renvoie au client, qui s'aligne dessus.
        started_at.store(crate::util::epoch_ms(), std::sync::atomic::Ordering::SeqCst);
        // ── AUTOMATISATION TEMPS RÉEL (pitch / volume) ──────────────────
        // Thread séparé, calé sur la MÊME horloge `start` que les notes :
        // il échantillonne les courbes et envoie pitch-bend / CC11 sans
        // toucher au tas d'événements du scheduler.
        if !automation.is_empty() {
            let auto = automation.clone();
            let h2 = handle.clone();
            let gen_ref2 = gen_ref.clone();
            let tmap = tempo_map.clone();
            let delay_sec = start_offset_ms as f64 / 1000.0 + rec_delay_ms / 1000.0;
            std::thread::spawn(move || {
                use std::sync::atomic::Ordering as O;
                let base_sec = crate::render::beat_to_sec(start_at, tempo, &tmap);
                let loop_start_sec = crate::render::beat_to_sec(loop_start, tempo, &tmap);
                let loop_end_sec = crate::render::beat_to_sec(loop_end, tempo, &tmap);
                let end_sec = crate::render::beat_to_sec(total_beats, tempo, &tmap);
                let pass0 = (loop_end_sec - base_sec).max(0.0);
                let loop_len = (loop_end_sec - loop_start_sec).max(0.001);
                {
                    let mut c = h2.lock().unwrap();
                    for (k, ta) in &auto {
                        let has_vol = ta.volume.as_ref().map_or(false, |v| v.enabled && !v.points.is_empty());
                        if has_vol {
                            // PRÉCÉDENCE : la courbe pilote le niveau réel → volume
                            // de piste (CC7) forcé au maximum, CC11 module ensuite.
                            if let Ok(ch) = k.parse::<u8>() { if ch <= 15 { midi::snd(&mut c, &[0xB0 | ch, 7, 127]); } }
                        }
                        let has_pitch = ta.pitch.as_ref().map_or(false, |p| p.enabled && !p.points.is_empty());
                        if !has_pitch { continue; }
                        if let Ok(ch) = k.parse::<u8>() {
                            if ch <= 15 {
                                midi::snd(&mut c, &[0xB0 | ch, 101, 0]);
                                midi::snd(&mut c, &[0xB0 | ch, 100, 0]);
                                midi::snd(&mut c, &[0xB0 | ch, 6, 12]);
                                midi::snd(&mut c, &[0xB0 | ch, 38, 0]);
                            }
                        }
                    }
                }
                let mut last_pitch: std::collections::HashMap<u8, f32> = std::collections::HashMap::new();
                let mut last_vol: std::collections::HashMap<u8, f32> = std::collections::HashMap::new();
                loop {
                    if gen_ref2.load(O::Relaxed) != gen { break; }
                    let t = start.elapsed().as_secs_f64() - delay_sec;
                    if t < 0.0 { std::thread::sleep(std::time::Duration::from_millis(10)); continue; }
                    if !loop_playback && t > (end_sec - base_sec) + 0.05 {
                        let mut c = h2.lock().unwrap();
                        for (k, ta) in &auto {
                            if ta.pitch.as_ref().map_or(false, |p| p.enabled && !p.points.is_empty()) {
                                if let Ok(ch) = k.parse::<u8>() { if ch <= 15 { midi::snd(&mut c, &[0xE0 | ch, 0, 64]); } }
                            }
                        }
                        break;
                    }
                    let beat_sec = if t <= pass0 || !loop_playback {
                        base_sec + t
                    } else {
                        loop_start_sec + ((t - pass0) % loop_len)
                    };
                    let beat = crate::render::sec_to_beat(beat_sec, tempo, &tmap) as f32;
                    let mut c = h2.lock().unwrap();
                    for (k, ta) in &auto {
                        let Ok(ch) = k.parse::<u8>() else { continue };
                        if ch > 15 { continue; }
                        if let Some(p) = ta.pitch.as_ref() {
                            if let Some(v) = p.value_at(beat) {
                                let changed = last_pitch.get(&ch).map_or(true, |l| (l - v).abs() > 0.03);
                                if changed {
                                    last_pitch.insert(ch, v);
                                    let norm = (v / 12.0).clamp(-1.0, 1.0);
                                    let val = (8192.0 + norm * 8191.0).round().clamp(0.0, 16383.0) as u16;
                                    midi::snd(&mut c, &[0xE0 | ch, (val & 0x7F) as u8, ((val >> 7) & 0x7F) as u8]);
                                }
                            }
                        }
                        if let Some(vol) = ta.volume.as_ref() {
                            if let Some(v) = vol.value_at(beat) {
                                let changed = last_vol.get(&ch).map_or(true, |l| (l - v).abs() > 0.5);
                                if changed {
                                    last_vol.insert(ch, v);
                                    midi::snd(&mut c, &[0xB0 | ch, 11, v.round().clamp(0.0, 127.0) as u8]);
                                }
                            }
                        }
                    }
                    drop(c);
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            });
        }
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
            let base = if nc == 0 { start_at } else { loop_start };
            let beat_in_cycle = nb as f64 - base;
            let shift = click.delay_ms.load(Ordering::Relaxed) as f64;
            let premier_clic_ms = (no + elapsed_ms(base, beat_in_cycle) + shift).max(0.0);
            let cible = epoch0 + start_offset_ms + premier_clic_ms.round() as u64;
            let sig_txt = format!("{}/{}", (sig_code_v / 10).max(1), sig_code_v % 10);
            let vol = m.volume.unwrap_or(100);
            // DÉCOMPTE : au tempo en vigueur À LA TÊTE DE LECTURE (pas celui
            // du début du morceau) — exigence Eric 24/10.
            match metro.start(
                crate::render::bpm_at(start_at, tempo, &tempo_map) as f64, &sig_txt, m.visual,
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
                    && now >= b2ms(start_at + rb.max(0.0)) + start_offset_ms as f64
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
                        let (target_ms, end_ms) = note_loop_window_ms(note_pass[i], n.start_time, start_at, loop_start, loop_end, &b2ms);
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

/// POST /server-play — joue un WAV (corps binaire) sur la sortie du SERVEUR.
/// Utilisé uniquement quand le réglage « Son sur le serveur » est actif.
/// En cas d'échec, le frontend retombe sur la lecture locale.
pub(crate) async fn server_play(body: axum::body::Bytes) -> impl IntoResponse {
    if body.len() < 44 {
        return (StatusCode::BAD_REQUEST, "WAV vide").into_response();
    }
    let path = std::env::temp_dir().join("chordzic_server_play.wav");
    if let Err(e) = std::fs::write(&path, &body) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    match click::play_click_wav(path.to_string_lossy().as_ref(), None, 0, 0) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// POST /server-stop — arrête la lecture serveur (sans toucher au reste).
pub(crate) async fn server_stop() -> impl IntoResponse {
    click::stop_click();
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}
