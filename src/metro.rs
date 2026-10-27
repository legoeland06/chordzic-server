// ─── Métronome externe « metro1.2.py » — bouton de l'UI ────────────────────
//
// Le bouton métronome du transport lance le métronome standalone d'Eric
// (`~/Dev/zic_dev/dev/metronome/metro1.2.py`) sur le **tempo** et la
// **signature** du morceau, avec le **volume** demandé et, au choix, la
// **sortie audio** (un sink PipeWire : piano, casque…) — re-cliquer arrête.
//
// Lancement : python du venv du métronome (celui qu'active le wrapper `tempo`),
// précédé de `chrt -f <prio>` quand le droit temps réel est accordé (même
// logique que le wrapper, mais avec les options supplémentaires).
// Ciblage de la sortie : variable **PIPEWIRE_NODE** (lue par le plugin ALSA de
// PipeWire) → le flux PyAudio est relié au sink choisi, sans toucher au défaut
// système du bureau. Vérifié : flux `alsa_playback.*` lié au sink ciblé.
//
// ⚠️ C'est un programme AUDIO INDÉPENDANT : il ne se cale PAS sur l'horloge du
// morceau (ce n'est pas la piste de clic du rendu — voir `click.rs`).
//
// SYNCHRO ENREGISTREMENT : `start_epoch_ms` fixe l'heure ABSOLUE (ms Unix) du
// premier clic — le script ouvre sa sortie puis attend cette date (précision
// ~1 ms, mesurée 0 ms) → le décompte REC tombe PILE sur la grille du morceau,
// quel que soit le temps de démarrage du process.
//
// Un seul métronome à la fois : `start()` arrête d'abord l'instance courante,
// y compris celle lancée à la main au clavier (`tempo 120 4/4`).

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Bornes de tempo acceptées (BPM) — garde-fou contre les saisies absurdes.
pub const BPM_MIN: f64 = 30.0;
pub const BPM_MAX: f64 = 400.0;
/// Priorité temps réel demandée (surchargeable par METRO_RT_PRIO).
pub const RT_PRIO_DEFAUT: u32 = 95;
/// Pré-roll par défaut avant le premier clic (ms) : le temps que le script
/// démarre (python + PyAudio ≈ 150-300 ms mesuré) avant l'instant demandé.
pub const PREROLL_MS: u64 = 900;
/// Fichier de synchro écrit par le script (sortie prête / premier clic).
pub fn marker_path() -> PathBuf {
    std::env::var("METRO_MARKER")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/chordjava/metro_sync.json"))
}

/// Synchro lue dans le marqueur du script.
#[derive(Serialize, Clone, Default)]
pub struct MetroSync {
    pub ready_epoch_ms: Option<u64>,
    pub first_click_epoch_ms: Option<u64>,
    pub start_epoch_ms: Option<u64>,
    pub beat_ms: Option<f64>,
    /// Écart réel : premier clic − instant demandé (ms). 0 = pile à l'heure.
    pub ecart_ms: Option<i64>,
}

/// Interprète le JSON du marqueur (PUR → testable).
pub fn parse_sync(json: &str) -> Option<MetroSync> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let g = |k: &str| v.get(k).and_then(|x| x.as_u64());
    let s = MetroSync {
        ready_epoch_ms: g("ready_epoch_ms"),
        first_click_epoch_ms: g("first_click_epoch_ms"),
        start_epoch_ms: g("start_epoch_ms"),
        beat_ms: v.get("beat_ms").and_then(|x| x.as_f64()),
        ecart_ms: None,
    };
    let ecart = match (s.first_click_epoch_ms, s.start_epoch_ms) {
        (Some(f), Some(t)) => Some(f as i64 - t as i64),
        _ => None,
    };
    Some(MetroSync { ecart_ms: ecart, ..s })
}

/// Lit le marqueur du script (None si absent / illisible).
pub fn lire_sync() -> Option<MetroSync> {
    let p = marker_path();
    let txt = std::fs::read_to_string(p).ok()?;
    parse_sync(&txt)
}

/// Dossier du projet métronome.
pub fn metronome_dir() -> PathBuf {
    if let Ok(d) = std::env::var("METRO_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/legoeland".into());
    PathBuf::from(home).join("Dev/zic_dev/dev/metronome")
}

/// Script du métronome (`metro1.2.py`).
pub fn script_path() -> PathBuf {
    std::env::var("METRO_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| metronome_dir().join("metro1.2.py"))
}

/// Python du venv du métronome (celui qu'active le wrapper `tempo`).
fn venv_python() -> PathBuf {
    metronome_dir().join("bin/python3")
}

/// Tempo au format attendu par le script : « 120 » (entier) ou « 92.5 ».
pub fn format_bpm(bpm: f64) -> String {
    if (bpm.fract()).abs() < 1e-9 {
        format!("{:.0}", bpm)
    } else {
        format!("{}", bpm)
    }
}

/// Signature valide : `N/M` avec N ∈ 1..=16 et M ∈ {1, 2, 4, 8, 16}
/// (mêmes dénominateurs que le script `metro` du dépôt).
pub fn signature_valide(sig: &str) -> bool {
    let (haut, bas) = match sig.split_once('/') {
        Some(p) => p,
        None => return false,
    };
    let n: u32 = match haut.parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let m: u32 = match bas.parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    (1..=16).contains(&n) && matches!(m, 1 | 2 | 4 | 8 | 16)
}

/// Arguments passés au script (PUR → testable).
/// `start_epoch_ms` = date absolue du premier clic (synchro décompte REC) ;
/// `marker` = fichier JSON de synchro écrit par le script.
pub fn script_args(
    bpm: f64,
    sig: &str,
    visual: bool,
    volume: u8,
    start_epoch_ms: Option<u64>,
    marker: Option<&Path>,
) -> Vec<String> {
    let mut a = vec![
        format_bpm(bpm),
        sig.to_string(),
        if visual { "yes".to_string() } else { "no".to_string() },
        "--volume".to_string(),
        volume.min(100).to_string(),
    ];
    if let Some(ms) = start_epoch_ms {
        a.push("--start-epoch-ms".to_string());
        a.push(ms.to_string());
    }
    if let Some(m) = marker {
        a.push("--marker".to_string());
        a.push(m.to_string_lossy().to_string());
    }
    a
}

/// Programme + arguments du lancement (PUR → testable sans rien lancer).
/// `rt` = droit temps réel accordé → préfixe `chrt -f <prio>`.
#[allow(clippy::too_many_arguments)]
pub fn command_for(
    bpm: f64,
    sig: &str,
    visual: bool,
    volume: u8,
    start_epoch_ms: Option<u64>,
    marker: Option<&Path>,
    prio: u32,
    rt: bool,
    script: &Path,
    python: &Path,
) -> (String, Vec<String>) {
    let prog = if python.exists() {
        python.to_string_lossy().to_string()
    } else {
        "python3".to_string()
    };
    let mut args = vec![script.to_string_lossy().to_string()];
    args.extend(script_args(bpm, sig, visual, volume, start_epoch_ms, marker));
    if rt {
        let mut a = vec!["-f".to_string(), prio.to_string(), prog];
        a.extend(args);
        ("chrt".to_string(), a)
    } else {
        (prog, args)
    }
}

/// Le droit temps réel est-il accordé à ce processus ? (`chrt -f <prio> true`)
pub fn rt_disponible(prio: u32) -> bool {
    Command::new("chrt")
        .args(["-f", &prio.to_string(), "true"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Priorité RT demandée (env METRO_RT_PRIO, sinon 95).
pub fn rt_prio() -> u32 {
    std::env::var("METRO_RT_PRIO")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(RT_PRIO_DEFAUT)
}

/// Premier affichage X disponible dans `dir` (`X0` → « :0 ») — repli quand le
/// serveur a été lancé sans DISPLAY (fenêtre pygame sinon invisible/muette :
/// SDL bascule alors sur un pilote « dummy » SANS erreur).
pub fn x_display_from(dir: &Path) -> Option<String> {
    let mut nums: Vec<u32> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.strip_prefix('X').and_then(|s| s.parse::<u32>().ok())
        })
        .collect();
    nums.sort_unstable();
    nums.first().map(|n| format!(":{}", n))
}

/// Sortie audio proposée dans l'UI (sink PipeWire).
#[derive(Serialize, Clone)]
pub struct SinkInfo {
    pub id: u32,
    pub name: String,
    pub label: String,
}

/// Sinks PipeWire disponibles (`pw-dump` → JSON). Une machine sans PipeWire
/// (ou `pw-dump` absent) renvoie une liste vide : l'UI retombe sur « par défaut ».
pub fn list_sinks() -> Vec<SinkInfo> {
    let out = match Command::new("pw-dump").output() {
        Ok(o) if o.status.success() => o.stdout,
        _ => return Vec::new(),
    };
    parse_sinks(&String::from_utf8_lossy(&out))
}

/// Extraction des sinks d'un dump PipeWire (PUR → testable).
pub fn parse_sinks(json: &str) -> Vec<SinkInfo> {
    let v: serde_json::Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for o in v.as_array().into_iter().flatten() {
        let typ = o.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if !typ.ends_with("Node") {
            continue;
        }
        let props = match o.get("info").and_then(|i| i.get("props")) {
            Some(p) => p,
            None => continue,
        };
        if props.get("media.class").and_then(|c| c.as_str()) != Some("Audio/Sink") {
            continue;
        }
        let name = props.get("node.name").and_then(|n| n.as_str()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        out.push(SinkInfo {
            id: o.get("id").and_then(|i| i.as_u64()).unwrap_or(0) as u32,
            name: name.to_string(),
            label: props
                .get("node.description")
                .and_then(|d| d.as_str())
                .unwrap_or(name)
                .to_string(),
        });
    }
    out
}

/// Le sink demandé existe-t-il réellement dans PipeWire ?
/// `None` = impossible de juger (pas de PipeWire, `pw-dump` absent).
pub fn sink_existe(sink: &str) -> Option<bool> {
    let sinks = list_sinks();
    if sinks.is_empty() {
        return None;
    }
    Some(sinks.iter().any(|s| s.name == sink))
}

/// Interprète la sortie de `pw-link -l` : le flux du métronome
/// (`alsa_playback.python*`, celui qu'ouvre PyAudio) est-il relié — et à la
/// sortie demandée ?
///
/// `None` = flux du métronome introuvable dans la sortie (démarrage trop tôt
/// ou `pw-link` indisponible) ; `Some(false)` = flux présent mais MUET sur la
/// sortie demandée.
pub fn parse_routage(txt: &str, sink: Option<&str>) -> Option<bool> {
    let mut port_metro = false;
    let mut vu = false;
    let mut cibles: Vec<String> = Vec::new();
    for ligne in txt.lines() {
        let t = ligne.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("|->") {
            if port_metro {
                cibles.push(t.trim_start_matches("|->").trim().to_string());
            }
        } else if t.starts_with("|<-") {
            // lien ENTRANT (le métronome ne fait que sortir) : ignoré
        } else {
            // ligne de PORT (non indentée, `nœud:port`)
            port_metro = t.starts_with("alsa_playback.python");
            if port_metro {
                vu = true;
            }
        }
    }
    if !vu {
        return None;
    }
    Some(match sink {
        Some(s) => {
            let prefixe = format!("{s}:");
            cibles.iter().any(|c| c.starts_with(&prefixe))
        }
        None => !cibles.is_empty(),
    })
}

/// Lit l'état réel du routage (`pw-link -l`). `None` si `pw-link` échoue.
pub fn routage_ok(sink: Option<&str>) -> Option<bool> {
    let out = Command::new("pw-link").arg("-l").output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_routage(&String::from_utf8_lossy(&out.stdout), sink)
}

// ─── Instance courante ─────────────────────────────────────────────────────

#[derive(Serialize, Clone, Default)]
pub struct MetroInfo {
    pub running: bool,
    pub pid: Option<i32>,
    pub bpm: Option<f64>,
    pub sig: Option<String>,
    pub visual: bool,
    pub volume: u8,
    /// Sortie ciblée (node.name d'un sink PipeWire) — None = défaut système.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sink: Option<String>,
    /// Métronome lancé pour un ENREGISTREMENT (décompte + clic de prise).
    pub rec: bool,
    /// Commande résolue (renvoyée par `dry_run` — diagnostic / tests).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
}

pub struct MetroState {
    /// Process lancé par le serveur (None si arrêté ou lancé à la main).
    child: Mutex<Option<Child>>,
    /// Derniers paramètres effectivement lancés.
    last: Mutex<Option<Lance>>,
    /// Le métronome courant a-t-il été lancé POUR un enregistrement
    /// (décompte + clic pendant la prise) ? → il s'arrête avec la session.
    rec_owned: AtomicBool,
}

/// Paramètres d'un lancement (pour l'état renvoyé à l'UI).
#[derive(Clone)]
struct Lance {
    bpm: f64,
    sig: String,
    visual: bool,
    volume: u8,
    sink: Option<String>,
    pid: i32,
}

impl Default for MetroState {
    fn default() -> Self {
        Self::new()
    }
}

impl MetroState {
    pub fn new() -> Self {
        MetroState {
            child: Mutex::new(None),
            last: Mutex::new(None),
            rec_owned: AtomicBool::new(false),
        }
    }

    /// Vrai si le métronome courant appartient à une session d'enregistrement.
    pub fn rec_owned(&self) -> bool {
        self.rec_owned.load(Ordering::Relaxed)
    }

    /// Arrête le métronome SEULEMENT s'il appartient à une session REC
    /// (fin de prise / stop). Un métronome lancé à la main n'est pas touché.
    pub fn stop_si_rec(&self) -> usize {
        if self.rec_owned.swap(false, Ordering::Relaxed) {
            self.stop()
        } else {
            0
        }
    }

    /// Est-ce bien le script métronome qui tourne ? (cmdline NUL-séparée de
    /// /proc). On exige le script ET un lanceur plausible (python / chrt /
    /// wrapper `tempo`) pour ne pas confondre avec un simple `cat metro1.2.py`.
    pub fn cmdline_is_metro(raw: &[u8]) -> bool {
        let s = String::from_utf8_lossy(raw);
        let args: Vec<&str> = s.split('\0').filter(|a| !a.is_empty()).collect();
        if args.is_empty() {
            return false;
        }
        // Le script lui-même, ou le wrapper `tempo` (qui “exec” le python
        // juste après : les deux formes doivent être reconnues).
        let script = args.iter().any(|a| a.ends_with("metro1.2.py")) || args[0].ends_with("/tempo");
        let lanceur = args[0].contains("python")
            || args[0] == "chrt"
            || args[0].ends_with("/tempo");
        script && lanceur
    }

    /// PID des métronomes en cours (les nôtres comme ceux lancés à la main).
    pub fn metro_pids() -> Vec<i32> {
        let mut out = Vec::new();
        let entries = match std::fs::read_dir("/proc") {
            Ok(e) => e,
            Err(_) => return out,
        };
        for ent in entries.flatten() {
            let name = ent.file_name();
            let name = name.to_string_lossy();
            let pid: i32 = match name.parse() {
                Ok(p) => p,
                Err(_) => continue,
            };
            if let Ok(raw) = std::fs::read(ent.path().join("cmdline")) {
                if Self::cmdline_is_metro(&raw) {
                    out.push(pid);
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// Envoie un signal (TERM par défaut) à un PID — sans dépendance externe.
    fn signal(pid: i32, signum: &str) {
        let _ = Command::new("kill").arg(format!("-{signum}")).arg(pid.to_string()).status();
    }

    /// Lance le métronome. `dry_run` résout la commande SANS rien lancer.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &self,
        bpm: f64,
        sig: &str,
        visual: bool,
        sink: Option<String>,
        volume: u8,
        start_epoch_ms: Option<u64>,
        rec: bool,
        dry_run: bool,
    ) -> Result<MetroInfo, String> {
        if !(BPM_MIN..=BPM_MAX).contains(&bpm) {
            return Err(format!("Tempo hors bornes ({BPM_MIN:.0}–{BPM_MAX:.0} BPM)"));
        }
        if !signature_valide(sig) {
            return Err("Signature invalide (attendu N/M, ex. 4/4, 6/8, 7/8)".into());
        }
        let volume = volume.min(100);
        let prio = rt_prio();
        let rt = rt_disponible(prio);
        let marker = marker_path();
        let (prog, args) = command_for(
            bpm, sig, visual, volume, start_epoch_ms, Some(&marker), prio, rt,
            &script_path(), &venv_python(),
        );
        let mut cmdline = format!("{} {}", prog, args.join(" "));
        if let Some(s) = &sink {
            cmdline = format!("PIPEWIRE_NODE={s} {cmdline}");
        }
        if dry_run {
            return Ok(MetroInfo {
                running: false,
                pid: None,
                bpm: Some(bpm),
                sig: Some(sig.to_string()),
                visual,
                volume,
                sink,
                rec,
                cmd: Some(cmdline),
            });
        }

        // Sortie demandée : elle doit EXISTER. Avant, un nom périmé (enceinte
        // Bluetooth éteinte, carte débranchée) était accepté en silence et le
        // clic partait sur la sortie par défaut → « le métronome ne s'entend
        // pas » alors que l'API répondait « lancé ».
        if let Some(s) = &sink {
            if let Some(false) = sink_existe(s) {
                return Err(format!(
                    "Sortie audio « {s} » introuvable (débranchée ou renommée) —                      choisis une sortie dans la liste du métronome"
                ));
            }
        }

        // Un seul métronome à la fois (le nôtre ou celui lancé au clavier).
        self.stop();

        // Marqueur de synchro : repartir d'un fichier propre (sinon l'UI
        // lirait la synchro d'un lancement précédent).
        let _ = std::fs::remove_file(&marker);

        // Journal du script (RT accordé/refusé, « VISUAL::yes », erreurs
        // éventuelles de PyAudio) — jamais dans le terminal du serveur.
        let log_dir = "/tmp/chordjava";
        let _ = std::fs::create_dir_all(log_dir);
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{log_dir}/metro.log"))
            .map_err(|e| format!("log métronome : {e}"))?;

        let mut cmd = Command::new(&prog);
        cmd.args(&args);
        // Le script est relatif → on l'exécute depuis son dossier.
        cmd.current_dir(metronome_dir());
        // Sortie audio ciblée : lue par le plugin ALSA de PipeWire.
        if let Some(s) = &sink {
            cmd.env("PIPEWIRE_NODE", s);
        }
        // Fenêtre du script : sans DISPLAY, SDL bascule sur un pilote muet
        // (aucune fenêtre, AUCUNE erreur) → repli sur le premier X disponible.
        if visual {
            if std::env::var_os("DISPLAY").is_none() {
                if let Some(d) = x_display_from(Path::new("/tmp/.X11-unix")) {
                    cmd.env("DISPLAY", &d);
                    println!("🖥️  Métronome : DISPLAY absent → repli sur {d}");
                }
            }
            if std::env::var_os("XAUTHORITY").is_none() {
                let xauth = PathBuf::from(
                    std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into()),
                )
                .join("gdm/Xauthority");
                if xauth.exists() {
                    cmd.env("XAUTHORITY", &xauth);
                }
            }
        }
        cmd.stdout(log.try_clone().map_err(|e| e.to_string())?);
        cmd.stderr(log);
        let mut child = cmd.spawn().map_err(|e| format!("Lancement du métronome impossible : {e}"))?;

        // Vérification RÉELLE : le flux audio est-il relié à la sortie
        // demandée ? Sans cette preuve, un clic muet passerait pour un succès.
        // (~350 ms : le temps que PyAudio ouvre son flux.)
        std::thread::sleep(std::time::Duration::from_millis(350));
        if let Some(false) = routage_ok(sink.as_deref()) {
            let pid = child.id() as i32;
            Self::signal(pid, "TERM");
            let _ = child.wait();
            return Err(format!(
                "Le clic ne s'est pas relié à « {} » — lancé puis arrêté pour                  éviter un métronome muet",
                sink.as_deref().unwrap_or("la sortie par défaut")
            ));
        }
        let pid = child.id() as i32;
        *self.child.lock().unwrap() = Some(child);
        self.rec_owned.store(rec, Ordering::Relaxed);
        *self.last.lock().unwrap() = Some(Lance {
            bpm,
            sig: sig.to_string(),
            visual,
            volume,
            sink: sink.clone(),
            pid,
        });
        println!("🥁 Métronome lancé : {cmdline} (pid {pid})");
        Ok(MetroInfo {
            running: true,
            pid: Some(pid),
            bpm: Some(bpm),
            sig: Some(sig.to_string()),
            visual,
            volume,
            sink,
            rec: self.rec_owned(),
            cmd: None,
        })
    }

    /// Arrête le métronome : notre child (TERM, puis kill si sourd) ET toute
    /// instance lancée à la main. Renvoie le nombre de processus signalés.
    pub fn stop(&self) -> usize {
        let mut n = 0;
        // 1. Notre child (TERM propre → le script libère PyAudio).
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let pid = child.id() as i32;
            Self::signal(pid, "TERM");
            let mut fini = false;
            for _ in 0..10 {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        fini = true;
                        break;
                    }
                    _ => std::thread::sleep(std::time::Duration::from_millis(50)),
                }
            }
            if !fini {
                let _ = child.kill();
                let _ = child.wait();
            }
            n += 1;
        }
        // 2. Instances lancées hors serveur (terminal, script, wrapper).
        for pid in Self::metro_pids() {
            Self::signal(pid, "TERM");
            n += 1;
        }
        if n > 0 {
            *self.last.lock().unwrap() = None;
            self.rec_owned.store(false, Ordering::Relaxed);
            println!("🥁 Métronome arrêté ({n} processus)");
        }
        n
    }

    /// État courant — recale notre child (processus mort = plus de child).
    pub fn info(&self) -> MetroInfo {
        {
            let mut guard = self.child.lock().unwrap();
            if let Some(child) = guard.as_mut() {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    *guard = None;
                    *self.last.lock().unwrap() = None;
                }
            }
        }
        let pids = Self::metro_pids();
        let last = self.last.lock().unwrap().clone();
        match &last {
            Some(l) if pids.contains(&l.pid) => MetroInfo {
                running: true,
                pid: Some(l.pid),
                bpm: Some(l.bpm),
                sig: Some(l.sig.clone()),
                visual: l.visual,
                volume: l.volume,
                sink: l.sink.clone(),
                rec: self.rec_owned(),
                cmd: None,
            },
            _ => MetroInfo {
                // Métronome lancé hors serveur : on le signale, sans paramètres.
                running: !pids.is_empty(),
                pid: pids.first().copied(),
                bpm: None,
                sig: None,
                visual: false,
                volume: 100,
                sink: None,
                rec: false,
                cmd: None,
            },
        }
    }
}
