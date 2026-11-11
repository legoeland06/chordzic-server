//! État global partagé du serveur (`AppState`) — extrait de `main.rs`
//! (découpage du 24/09/2026) pour que les modules de routes puissent le
//! recevoir en paramètre sans que `main.rs` grossisse encore.
//!
//! ⚠️ Les champs sont `pub(crate)` : ils sont lus/écrits par les handlers
//! répartis dans les modules de routes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::midi::{Live, MidiHandle};

/// Connexion MIDI vivante : handle midir + nom du port connecté.
/// Le nom contient le PID du client ALSA (ex: "FLUID Synth (1452036):…")
/// → il change à chaque redémarrage de FluidSynth, ce qui permet de
/// détecter une connexion devenue muette.
pub(crate) struct MidiLink {
    pub(crate) handle: MidiHandle,
    pub(crate) port: String,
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
pub(crate) struct AppState {
    /// Connexion MIDI vers FluidSynth (None si pas de port).
    /// Arc<Mutex<…>> pour permettre la RECONNEXION automatique depuis les
    /// handlers (la connexion meurt si FluidSynth redémarre).
    pub(crate) midi: Arc<Mutex<Option<MidiLink>>>,
    /// Génération de lecture MIDI (mode Navig) : chaque play incrémente,
    /// chaque thread vérifie que SA génération est toujours la courante avant
    /// de jouer → un stop/relance invalide proprement les anciennes lectures.
    pub(crate) midi_gen: Arc<std::sync::atomic::AtomicU64>,
    pub(crate) live: Arc<Live>,            // État live mutable partagé entre threads HTTP et audio
    pub(crate) soundfont: Option<String>,  // Chemin vers la SoundFont (pour render-wav)
    pub(crate) click: Arc<crate::click::ClickState>, // Config du clic (mode rendu uniquement)
    /// Compensation de latence de l'entrée AUDIO (ms) — appliquée à la pose
    /// des prises de pistes audio (mode Navig) : le signal du piano arrive au
    /// navigateur avec quelques ms de délai matériel (USB/PipeWire) ; le clip
    /// est décalé PLUS TÔT de cette valeur pour rester calé sur la grille.
    pub(crate) audio_in_latency_ms: Arc<std::sync::atomic::AtomicU32>,
    /// Derniers WAV rendus pour la lecture SÉPARÉE (main, clic) + durée totale :
    /// un scrub (start_at) relance la lecture depuis l'offset SANS re-rendre
    /// (FluidSynth ≈ 3 s — le clic lane doit être instantané comme en MIDI).
    pub(crate) rendered_dual: Arc<Mutex<Option<(String, String, f64)>>>,
    /// Entrée MIDI live (notes tenues sur le clavier du pianiste) — sert la
    /// reconnaissance d'accords en mode Live (route GET /live-input).
    pub(crate) live_input: Arc<crate::live_input::LiveInputState>,
    /// Moteur live (monitoring des notes du pianiste) — source au choix :
    /// thru MIDI (Roland GM, défaut), VST3 (Surge XT → audio USB →
    /// haut-parleurs du Roland) ou FluidSynth (SoundFont GM, son PC).
    pub(crate) live_instrument: Arc<crate::live_instrument::LiveInstrumentState>,
    /// Lectures serveur des pads en cours (fichier → process ffplay) —
    /// route POST /pad-trigger (retrigger) ; POST /pad-stop coupe tout.
    pub(crate) pad_players: Arc<Mutex<HashMap<String, std::process::Child>>>,
    /// Dernier seed musical EFFECTIF utilisé par un rendu (render-notes /
    /// render-wav) : le live (play) le réutilise quand la requête n'en
    /// fournit pas → le mode Live joue EXACTEMENT ce que le mode Navig
    /// affiche (PianoRoll) et entend (WAV), au lieu d'un groove aléatoire
    /// différent à chaque lecture.
    pub(crate) last_seed: Arc<Mutex<Option<u64>>>,
    /// Process FluidSynth LIVE lancé par le serveur (changement de banque) :
    /// gardé pour un kill/wait propre au redémarrage suivant (pas de
    /// zombie). None = l'instance courante a été lancée par chordj.
    pub(crate) fluid_child: Arc<Mutex<Option<std::process::Child>>>,
    /// Métronome EXTERNE (script `metro1.2.py` d'Eric, via le wrapper `tempo`)
    /// lancé par le bouton du transport : un seul à la fois, sur le tempo et
    /// la signature du morceau (routes /metro-start|stop|state).
    pub(crate) metro: Arc<crate::metro::MetroState>,
    /// PROFIL DE RÈGLES APPRIS depuis le corpus d'exemples (module `learn`) :
    /// chargé au démarrage depuis `~/ChordZIC/corpus/.rules.json`, mis à jour
    /// par les routes /corpus et /learn. Jamais lu par le moteur tant que le
    /// branchement (phase 3) n'existe pas → aucune régression de rendu.
    pub(crate) rules: Arc<Mutex<crate::learn::RulesFile>>,
    /// Hub WebSocket de synchronisation d'état entre clients (observation seule).
    pub(crate) sync: Arc<crate::sync::SyncHub>,
    /// Registre des postes connectés (modale « Postes connectés »).
    pub(crate) clients: Arc<crate::clients::ClientsRegistry>,
    /// Session partagée : document courant + révision (modèle B).
    pub(crate) session: Arc<Mutex<Option<crate::session::SessionDoc>>>,
}
