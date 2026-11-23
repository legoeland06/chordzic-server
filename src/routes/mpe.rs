//! Routes MPE (expressivité multi-canal) et enregistrement MIDI du pianiste.
//!
//! Extraites de `main.rs` (découpage du 24/09/2026) — logique inchangée.

use axum::{extract::{Query, State}, response::IntoResponse, Json};

use serde::Deserialize;

use crate::live_input;
use crate::midi_send;
use crate::mpe as mpe_engine;
use crate::monitor_send;
use crate::state::AppState;
use crate::util;

/// POST /mpe — contrôle de la modal MPE : active le monitoring des notes du
/// pianiste (relais sur le canal cible, son maîtrisé par le serveur — Local
/// Control OFF), met à jour les modulations (bend / aftertouch / timbre /
/// LFO) et les envoie IMMÉDIATEMENT au récepteur. Si une session Rec MIDI
/// tourne, chaque geste est horodaté (RecExpr) pour être réappliqué au rendu.
#[derive(Deserialize)]
pub(crate) struct MpeReq {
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
    lfo_shape: Option<mpe_engine::LfoShape>,
    /// Canal cible explicite (None = auto : écho ✨ sinon 1).
    channel: Option<u8>,
    /// Cible du son pendant le monitoring : auto / roland / fluid.
    target: Option<mpe_engine::MpeTarget>,
    /// Instrument GM (0-127) posé sur le canal cible (mode PC / sans Roland).
    program: Option<u8>,
}

pub(crate) async fn mpe(State(s): State<AppState>, Json(b): Json<MpeReq>) -> impl IntoResponse {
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
        if (st.enabled && st.target == mpe_engine::MpeTarget::Fluid) || force_fluid {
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
    if st.enabled && st.target == mpe_engine::MpeTarget::Fluid
        && b.target == Some(mpe_engine::MpeTarget::Fluid)
        && was_target != mpe_engine::MpeTarget::Fluid
    {
        let mut setup = mpe_engine::rpn_pitch_range_messages(ch, st.pitch_range_st);
        setup.push(vec![0xC0 | ch, st.program]);
        send_msgs(&s, &setup, true);
    } else if st.enabled && was_target == mpe_engine::MpeTarget::Fluid && st.target != mpe_engine::MpeTarget::Fluid {
        send_msgs(&s, &mpe_engine::expression_messages(ch, mpe_engine::BEND_CENTER, 0, mpe_engine::TIMBRE_CENTER, None), true);
    }

    if st.enabled && !was_enabled {
        // Activation : préparer le récepteur (RPN range + état courant) et
        // relancer la pédale de sustain (comme live-echo).
        let mut setup = mpe_engine::rpn_pitch_range_messages(ch, st.pitch_range_st);
        // FluidSynth (cible PC, ou sortie principale sans Roland) : poser
        // l'instrument choisi pour que les notes renvoyées aient un son.
        if st.target == mpe_engine::MpeTarget::Fluid || main_is_fluid {
            setup.push(vec![0xC0 | ch, st.program]);
        }
        setup.extend(mpe_engine::expression_messages(ch, st.bend, st.pressure, st.timbre, None));
        let sustain = s.live_input.sustain.load(std::sync::atomic::Ordering::Relaxed);
        setup.push(vec![0xB0 | ch, 64, if sustain { 127 } else { 0 }]);
        send_msgs(&s, &setup, false);
    } else if st.enabled {
        // Geste : envoi immédiat (bend effectif LFO inclus, AT, timbre)
        let t = util::epoch_ms();
        let mut msgs = vec![
            mpe_engine::pitch_bend_message(ch, mpe_engine::effective_bend(&st, t)),
            mpe_engine::channel_pressure_message(ch, st.pressure),
            mpe_engine::timbre_message(ch, st.timbre),
        ];
        // Changement de range : re-poser le RPN 0
        if let Some(r) = b.pitch_range_st {
            msgs.extend(mpe_engine::rpn_pitch_range_messages(ch, r));
        }
        send_msgs(&s, &msgs, false);
    } else if was_enabled {
        // Fermeture : remettre l'expression à zéro (bend centre, AT 0,
        // timbre neutre) — sinon les notes suivantes gardent le bend.
        send_msgs(&s, &mpe_engine::expression_messages(ch, mpe_engine::BEND_CENTER, 0, mpe_engine::TIMBRE_CENTER, None), false);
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
                session.expr.push(mpe_engine::RecExpr {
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
pub(crate) async fn mpe_state(State(s): State<AppState>) -> impl IntoResponse {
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
        "effective_bend": mpe_engine::effective_bend(&mpe, util::epoch_ms()),
    }))
}

/// POST /mpe-reset — remet l'expression à zéro (bend centre, AT 0, CC74
/// neutre) et l'envoie au récepteur. Évite les notes « bloquées » en bend.
pub(crate) async fn mpe_reset(State(s): State<AppState>) -> impl IntoResponse {
    let ch;
    {
        // Ordre des verrous UNIFORME : echo PUIS mpe (deadlock sinon, cf. mpe_state).
        let e = s.live_input.echo.lock().unwrap();
        let mut m = s.live_input.mpe.lock().unwrap();
        m.reset();
        ch = live_input::resolve_mpe_channel(&m, &e);
    }
    for msg in mpe_engine::expression_messages(ch, mpe_engine::BEND_CENTER, 0, mpe_engine::TIMBRE_CENTER, None) {
        midi_send(&s, &msg);
    }
    axum::Json(serde_json::json!({ "ok": true }))
}

/// POST /rec-midi — démarre/arrête l'enregistrement MIDI (mode Navig, Rec).
/// À l'arrêt, renvoie les notes enregistrées (pitch, on_ms, off_ms).
#[derive(Deserialize)]
pub(crate) struct RecMidiReq {
    enabled: bool,
}

/// Remet les contrôleurs à zéro sur un canal (CC121) — évite qu'un état
/// résiduel (pédale, bend) survive d'une prise à l'autre.
fn sx_reset_controllers(s: &AppState, ch: u8) {
    monitor_send(s, &[0xB0 | (ch & 0x0F), 121, 0]);
}

pub(crate) async fn rec_midi(State(s): State<AppState>, Json(b): Json<RecMidiReq>) -> impl IntoResponse {
    let mut rec = s.live_input.rec.lock().unwrap();
    if b.enabled {
        if rec.is_none() {
            *rec = Some(live_input::RecSession::new());
        }
        // RESET DES ÉTATS COLLANTS avant la prise : une pédale de sustain ou
        // des notes laissées actives sur le canal d'écho font « brouaah »
        // pendant tout l'enregistrement (aucun note-off ne les coupe).
        let echo = *s.live_input.echo.lock().unwrap();
        let ch = echo.channel.unwrap_or(0) & 0x0F;
        monitor_send(&s, &[0xB0 | ch, 64, 0]);   // sustain OFF
        monitor_send(&s, &[0xB0 | ch, 123, 0]);  // all notes off
        sx_reset_controllers(&s, ch);
        axum::Json(serde_json::json!({ "ok": true }))
    } else {
        let started = rec.is_some(); // session activée par le décompte serveur ?
        let (notes, expr) = rec.take().map(|sess| (sess.notes, sess.expr)).unwrap_or_default();
        drop(rec);
        // Fin de prise : le métronome de décompte REC n'a plus lieu de tourner.
        s.metro.stop_si_rec();
        // FIN DE PRISE : on rend la main proprement au clavier.
        let echo = *s.live_input.echo.lock().unwrap();
        let ch = echo.channel.unwrap_or(0) & 0x0F;
        monitor_send(&s, &[0xB0 | ch, 64, 0]);
        monitor_send(&s, &[0xB0 | ch, 123, 0]);
        axum::Json(serde_json::json!({ "ok": true, "notes": notes, "expr": expr, "started": started }))
    }
}

/// GET /rec-midi-state?since=n — notes en cours d'enregistrement, INCRÉMENTAL.
///
/// Ne copie que les événements AJOUTÉS depuis l'index `since` : avant, on
/// clonait tout le tableau sous verrou à chaque appel (8 Hz) — le thread
/// d'entrée MIDI attendait ce verrou pour enregistrer les note-off, d'où des
/// notes qui ne s'arrêtaient plus (« brouaah » pendant la prise).
#[derive(Deserialize, Default)]
pub(crate) struct RecStateQuery {
    #[serde(default)]
    since: usize,
}

pub(crate) async fn rec_midi_state(
    State(s): State<AppState>,
    Query(q): Query<RecStateQuery>,
) -> impl IntoResponse {
    let rec = s.live_input.rec.lock().unwrap();
    let (notes, total) = match rec.as_ref() {
        Some(r) => {
            let total = r.notes.len();
            let start = q.since.min(total);
            (r.notes[start..].to_vec(), total)
        }
        None => (Vec::new(), 0),
    };
    drop(rec);
    axum::Json(serde_json::json!({ "notes": notes, "total": total }))
}
