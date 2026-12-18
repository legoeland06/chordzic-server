//! Routes de RENDU et de contenu musical : notes générées, WAV, pistes,
//! export MIDI, rendu externe (SFZ/VST3), listes (instruments, annotations,
//! échantillons).
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};

use serde::Serialize;

use crate::click;
use crate::engine;
use crate::external_render;
use crate::midi_export;
use crate::render;
use crate::live_instrument;
use crate::midi::ChordEv;
use crate::samples;
use crate::state::AppState;
use crate::types::PlayReq;
use crate::{
    apply_session_seed, build_all_notes, render_inputs, sig_code, tempo_us_of,
};

/// POST /render-notes — notes générées par le mode classique (base PianoRoll).
///
/// Renvoie la liste des notes MIDI (channel, start_time, pitch, duration,
/// velocity — en beats) que le mode classique jouerait pour la séquence et
/// la configuration données. Le frontend s'en sert pour pré-remplir les
/// PianoRolls de chaque piste.
pub(crate) async fn render_notes(
    State(s): State<AppState>,
    Json(b): Json<PlayReq>,
) -> impl IntoResponse {
    let (notes_arrays, beats, mut rcfg) = render_inputs(&b);
    // Trace de diagnostic (une ligne par rendu) : la carte des tempi reçue.
    println!("🎚 render-notes : {} accord(s), tempo={} BPM, tempo_map={:?}",
             notes_arrays.len(), rcfg.tempo, rcfg.tempo_map);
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
pub(crate) async fn export_midi(State(s): State<AppState>, Json(b): Json<PlayReq>) -> impl IntoResponse {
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

/// POST /render-wav — Rendu batch d'une séquence en WAV.
pub(crate) async fn render_wav(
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
    if !b.automation.is_empty() {
        let actives: Vec<String> = b.automation.iter()
            .filter(|(_, a)| a.pitch.as_ref().map_or(false, |p| p.enabled && !p.points.is_empty())
                || a.volume.as_ref().map_or(false, |v| v.enabled && !v.points.is_empty()))
            .map(|(k, _)| k.clone()).collect();
        println!("🎛 render-wav : automatisation reçue sur {:?}", actives);
    }
    println!("🎚 render-wav : {} accord(s), {} temps, tempo={} BPM, tempo_map={:?}, custom_notes={}, custom_ch={:?}",
             notes_arrays.len(), beats.iter().sum::<f64>(), rcfg.tempo, rcfg.tempo_map,
             b.custom_notes.len(), b.custom_channels);
    // Seed de session : le WAV joue le MÊME groove que l'affichage (le
    // dernier render-notes a fixé le seed de référence).
    apply_session_seed(&s, &mut rcfg, false); // réutilise le seed de session (cohérence affichage ↔ son)

    // ── Choix du mode de rendu ─────────────────────────────
    // Si des notes personnalisées (PianoRoll) sont fournies, on les
    // utilise directement. Sinon, rendu classique par accord.
    let (smf, total_beats, mut all_notes) = if !b.custom_notes.is_empty() || !b.custom_channels.is_empty() {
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
        let smf = render::generate_smf_from_custom_with_automation(&merged, &tracks, b.tempo as u16, rcfg.use432, &rcfg.tempo_map, &b.automation);
        let tb = merged.iter()
            .map(|n| n.start_time + n.duration)
            .fold(0.0, f64::max);
        (smf, tb, merged)
    } else {
        let smf = render::generate_smf_fmt0(&notes_arrays, &beats, &rcfg, &b.automation);
        let tb = beats.iter().sum();
        let classic = render::generate_notes(&notes_arrays, &beats, &rcfg);
        (smf, tb, classic)
    };

    // AUTOMATION sur les MOTEURS EXTERNES (VST3/SFZ) : ces moteurs ne
    // reçoivent PAS les CC11 du SMF → on applique la courbe de VOLUME aux
    // VÉLOCITÉS des notes (au temps de leur attaque). Chemin FluidSynth :
    // inchangé (CC11 dans le SMF).
    let uses_external = b.engine.as_deref().map(|e| e != "fluidsynth").unwrap_or(false)
        || b.instruments.as_ref().map(|m| m.values().any(|v| {
            v.get("engine").and_then(|e| e.as_str())
                .map(|e| e == "vst3" || e == "sfz").unwrap_or(false)
        })).unwrap_or(false);
    if uses_external && !b.automation.is_empty() {
        for n in all_notes.iter_mut() {
            if let Some(a) = b.automation.get(&n.channel.to_string()) {
                if let Some(cv) = a.volume.as_ref() {
                    if cv.enabled {
                        if let Some(v) = cv.value_at(n.start_time as f32) {
                            n.velocity = ((n.velocity as f32) * (v / 127.0)).round().clamp(1.0, 127.0) as u8;
                        }
                    }
                }
            }
        }
    }

    // Utiliser la SoundFont détectée automatiquement
    // BANQUE : celle demandée (player / utilisateur) si elle existe, sinon
    // celle du serveur, sinon le fallback MuseScore.
    // ORDRE : banque explicite → BANQUE DU MOTEUR LIVE (choix utilisateur) →
    // banque du serveur → MuseScore. Garantit que le ▶ de l'app et le player
    // :8090 rendent avec LA MÊME banque que celle que l'utilisateur a chargée.
    let live_sf = s.live_instrument.fluid_soundfont.lock().unwrap().clone();
    let sf_path = b.soundfont.as_deref()
        .filter(|p| std::path::Path::new(p).exists())
        .or(live_sf.as_deref().filter(|p| std::path::Path::new(p).exists()))
        .or(s.soundfont.as_deref())
        .unwrap_or("/usr/share/sounds/sf3/MuseScore_General_Full.sf3");
    println!("🎚 render-wav : banque {}", sf_path);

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
    let duration_sec = crate::render::beat_to_sec(end_beats, rcfg.tempo, &rcfg.tempo_map);
    println!("🎚 render-wav : durée calculée {:.3} s (fin {} temps)", duration_sec, end_beats);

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
            let mut section_offset_sec = 0.0f64;
            if let Some(start) = b.section_start {
                let start_sec = start.max(0.0) * tempo_us / 1e6;
                section_offset_sec = start_sec;
                wav = render::slice_wav_from(&wav, start_sec);
            }

            // ── Pistes AUDIO (prises navigateur) : mixées dans le rendu ──
            // Envoyées par le frontend dans `audio_clips` (mode serveur et
            // exports). Sans clip, le WAV est renvoyé tel quel.
            if !b.audio_clips.is_empty() {
                match crate::audio_mix::mix_audio_clips(wav.clone(), &b.audio_clips) {
                    Ok(mixed) => wav = mixed,
                    Err(e) => eprintln!("   ⚠️ mix audio : {e}"),
                }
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

            // AUTOMATION du bus master : courbe de volume appliquée au WAV final.
            if let Some(auto) = b.automation.get("master") {
                if let Some(cv) = auto.volume.as_ref() {
                    if cv.enabled && !cv.points.is_empty() {
                        wav = crate::dsp::apply_volume_curve(&wav, cv, rcfg.tempo, &rcfg.tempo_map, section_offset_sec);
                    }
                }
            }
            // BUS MASTER (piste master du mixeur) : compresseur + limiteur.
            if let Some(m) = b.master.as_ref() {
                if m.comp || m.limiter {
                    wav = crate::dsp::master_bus(&wav, m);
                }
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

/// POST /render-tracks — Bounce multitrack (mode PostProd).
///
/// Même requête que `/render-wav` (sequence, tracks, custom_notes...), mais
/// renvoie UN WAV par piste active (avec ses effets MIDI appliqués) au lieu
/// d'un mix unique. Les WAVs sont écrits dans le répertoire temporaire et
/// servis par `GET /rendered/<file>` (URLs, pas de base64 : les boucles
/// longues rendraient le JSON trop lourd).
pub(crate) async fn render_tracks(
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
    // SECTION [L, R[ (locators) : on rend jusqu'à R puis on coupe avant L —
    // même logique que /render-wav. Sans locators : morceau entier.
    let from_beat = b.section_start.unwrap_or(0.0).max(0.0);
    let mut end_beats = b.section_end.map(|e| e.min(total_beats).max(0.0)).unwrap_or(total_beats);
    if end_beats < from_beat { end_beats = from_beat; }
    let render_sec = crate::render::beat_to_sec(end_beats, rcfg.tempo, &rcfg.tempo_map);
    let start_sec = crate::render::beat_to_sec(from_beat, rcfg.tempo, &rcfg.tempo_map);
    let section_dur = (render_sec - start_sec).max(0.0);
    let mut tracks_res = render::render_tracks_individual_with(
        &all_notes, &rcfg, sf_path, render_sec, &b.automation, from_beat, end_beats, start_sec,
    );
    // COURBE MASTER : appliquée à CHAQUE piste (équivalent à l'appliquer au
    // mix avant somme) pour que le bounce PostProd la respecte.
    if let Ok(ref mut trs) = tracks_res {
        if let Some(auto) = b.automation.get("master") {
            if let Some(cv) = auto.volume.as_ref() {
                if cv.enabled && !cv.points.is_empty() {
                    for rt in trs.iter_mut() {
                        rt.wav = crate::dsp::apply_volume_curve(&rt.wav, cv, rcfg.tempo, &rcfg.tempo_map, start_sec);
                    }
                }
            }
        }
    }
    match tracks_res {
        Ok(tracks) => {
            let duration_sec = section_dur;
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

/// Fichier WAV temporaire d'une piste (bounce multitrack).
#[derive(Serialize)]
pub(crate) struct RenderedTrackFile {
    channel: u8,
    program: u16,
    url: String,
}

/// Réponse de `POST /render-tracks`.
#[derive(Serialize)]
pub(crate) struct RenderTracksResp {
    tracks: Vec<RenderedTrackFile>,
    duration_sec: f64,
    tempo: u16,
    sig: String,
    /// Gain master par défaut (normalisation au pic du mix Navig) : le
    /// frontend PostProd l'applique pour retrouver le même niveau qu'en
    /// mode Navig au premier Play, avant ajustement par les faders.
    master_gain: f64,
}

/// POST /render-external — Rendu Externe : joue la grille sur le périphérique
/// MIDI courant (Roland, expander…) et ENREGISTRE sa sortie audio (carte de
/// capture associée) → WAV avec le vrai son du synthétiseur matériel.
/// Temps réel : la requête bloque pendant la durée du morceau.
pub(crate) async fn render_external(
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

/// Construit le routeur Axum complet (routes API + fallback frontend).
/// Séparé de `main` pour être testable : les tests d'intégration HTTP
/// GET /instruments-list — Liste les instruments disponibles pour le rendu
/// hors-FluidSynth : banques SFZ (scan `~/Dev/zic_dev/dev/vst3_instruments`)
/// + plugins VST3 natifs (scan `~/.vst3` via vst3-host).
pub(crate) async fn instruments_list() -> impl IntoResponse {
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

/// GET /annotations — CATALOGUE des annotations du générateur (source unique
/// de vérité, définie dans `render::annotations_catalog`) : mots reconnus,
/// effet sur la génération, catégorie et exemple. Le panneau « Annotations »
/// du champ d'édition s'en sert → toujours à jour des futures implémentations.
pub(crate) async fn annotations() -> impl IntoResponse {
    axum::Json(render::annotations_catalog())
}

/// Liste des samples disponibles (boucle sample du mode Navig).
pub(crate) async fn samples_list() -> impl IntoResponse {
    let data = samples::get_available();
    (StatusCode::OK, axum::Json(data))
}
