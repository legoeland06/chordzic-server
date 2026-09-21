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
// Un seul métronome à la fois : `start()` arrête d'abord l'instance courante,
// y compris celle lancée à la main au clavier (`tempo 120 4/4`).

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;

/// Bornes de tempo acceptées (BPM) — garde-fou contre les saisies absurdes.
pub const BPM_MIN: f64 = 30.0;
pub const BPM_MAX: f64 = 400.0;
/// Priorité temps réel demandée (surchargeable par METRO_RT_PRIO).
pub const RT_PRIO_DEFAUT: u32 = 95;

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
pub fn script_args(bpm: f64, sig: &str, visual: bool, volume: u8) -> Vec<String> {
    vec![
        format_bpm(bpm),
        sig.to_string(),
        if visual { "yes".to_string() } else { "no".to_string() },
        "--volume".to_string(),
        volume.min(100).to_string(),
    ]
}

/// Programme + arguments du lancement (PUR → testable sans rien lancer).
/// `rt` = droit temps réel accordé → préfixe `chrt -f <prio>`.
pub fn command_for(
    bpm: f64,
    sig: &str,
    visual: bool,
    volume: u8,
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
    args.extend(script_args(bpm, sig, visual, volume));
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
    /// Commande résolue (renvoyée par `dry_run` — diagnostic / tests).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
}

pub struct MetroState {
    /// Process lancé par le serveur (None si arrêté ou lancé à la main).
    child: Mutex<Option<Child>>,
    /// Derniers paramètres effectivement lancés.
    last: Mutex<Option<Lance>>,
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
        MetroState { child: Mutex::new(None), last: Mutex::new(None) }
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
    pub fn start(
        &self,
        bpm: f64,
        sig: &str,
        visual: bool,
        sink: Option<String>,
        volume: u8,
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
        let (prog, args) = command_for(
            bpm, sig, visual, volume, prio, rt, &script_path(), &venv_python(),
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
                cmd: Some(cmdline),
            });
        }

        // Un seul métronome à la fois (le nôtre ou celui lancé au clavier).
        self.stop();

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
        let child = cmd.spawn().map_err(|e| format!("Lancement du métronome impossible : {e}"))?;
        let pid = child.id() as i32;
        *self.child.lock().unwrap() = Some(child);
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
                cmd: None,
            },
        }
    }
}
