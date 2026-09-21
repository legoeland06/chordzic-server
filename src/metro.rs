// ─── Métronome externe « tempo » (metro1.2.py) — bouton de l'UI ────────────
//
// Le bouton métronome du transport lance le métronome standalone d'Eric
// (`~/Dev/zic_dev/dev/metronome/metro1.2.py`) sur le **tempo** et la
// **signature** du morceau courant, en passant par son wrapper `tempo`
// (activation du venv + priorité temps réel SCHED_FIFO). Re-cliquer arrête le
// processus.
//
// ⚠️ C'est un programme AUDIO INDÉPENDANT : il ne se cale PAS sur l'horloge du
// morceau (ce n'est pas la piste de clic du rendu — voir `click.rs`). Sa sortie
// audio est celle du script lui-même (périphérique par défaut de PyAudio).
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

/// Wrapper `tempo` (venv + RT). Absent sur une machine fraîche → repli direct
/// sur le python du venv.
fn wrapper_path() -> PathBuf {
    std::env::var("METRO_WRAPPER")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/usr/bin/tempo"))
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

/// Programme + arguments du lancement (PUR → testable sans rien lancer).
/// - wrapper présent → `tempo <bpm> <sig> yes|no` (il fait le venv + le RT) ;
/// - sinon → `<venv>/bin/python3 metro1.2.py <bpm> <sig> yes|no`.
pub fn command_for(bpm: f64, sig: &str, visual: bool, wrapper: &Path, script: &Path, python: &Path) -> (String, Vec<String>) {
    let vis = if visual { "yes" } else { "no" };
    let args = vec![format_bpm(bpm), sig.to_string(), vis.to_string()];
    if wrapper.exists() {
        (wrapper.to_string_lossy().to_string(), args)
    } else {
        let prog = if python.exists() { python.to_string_lossy().to_string() } else { "python3".to_string() };
        let mut a = vec![script.to_string_lossy().to_string()];
        a.extend(args);
        (prog, a)
    }
}

/// Résolution réelle des chemins (wrapper / venv / script du projet).
fn launch_command(bpm: f64, sig: &str, visual: bool) -> (String, Vec<String>, PathBuf) {
    let (prog, args) = command_for(bpm, sig, visual, &wrapper_path(), &script_path(), &venv_python());
    (prog, args, metronome_dir())
}

// ─── Instance courante ─────────────────────────────────────────────────────

#[derive(Serialize, Clone, Default)]
pub struct MetroInfo {
    pub running: bool,
    pub pid: Option<i32>,
    pub bpm: Option<f64>,
    pub sig: Option<String>,
    pub visual: bool,
    /// Commande résolue (renvoyée par `dry_run` — diagnostic / tests).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
}

pub struct MetroState {
    /// Process lancé par le serveur (None si arrêté ou lancé à la main).
    child: Mutex<Option<Child>>,
    /// Derniers paramètres effectivement lancés (bpm, sig, visual, pid).
    last: Mutex<Option<(f64, String, bool, i32)>>,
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
    pub fn start(&self, bpm: f64, sig: &str, visual: bool, dry_run: bool) -> Result<MetroInfo, String> {
        if !(BPM_MIN..=BPM_MAX).contains(&bpm) {
            return Err(format!("Tempo hors bornes ({BPM_MIN:.0}–{BPM_MAX:.0} BPM)"));
        }
        if !signature_valide(sig) {
            return Err("Signature invalide (attendu N/M, ex. 4/4, 6/8, 7/8)".into());
        }
        let (prog, args, dir) = launch_command(bpm, sig, visual);
        let cmdline = format!("{} {}", prog, args.join(" "));
        if dry_run {
            return Ok(MetroInfo {
                running: false,
                pid: None,
                bpm: Some(bpm),
                sig: Some(sig.to_string()),
                visual,
                cmd: Some(cmdline),
            });
        }

        // Un seul métronome à la fois (le nôtre ou celui lancé au clavier).
        self.stop();

        // Journal du script (le wrapper y écrit le RT refusé/accepté, et le
        // script « VISUAL::yes ») — jamais dans le terminal du serveur.
        let log_dir = "/tmp/chordjava";
        let _ = std::fs::create_dir_all(log_dir);
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{log_dir}/metro.log"))
            .map_err(|e| format!("log métronome : {e}"))?;

        let mut cmd = Command::new(&prog);
        cmd.args(&args);
        // Repli venv : le script est relatif → on l'exécute depuis son dossier.
        if !Path::new(&prog).to_string_lossy().ends_with("/tempo") {
            cmd.current_dir(&dir);
        }
        cmd.stdout(log.try_clone().map_err(|e| e.to_string())?);
        cmd.stderr(log);
        let child = cmd.spawn().map_err(|e| format!("Lancement du métronome impossible : {e}"))?;
        let pid = child.id() as i32;
        *self.child.lock().unwrap() = Some(child);
        *self.last.lock().unwrap() = Some((bpm, sig.to_string(), visual, pid));
        println!("🥁 Métronome lancé : {cmdline} (pid {pid})");
        Ok(MetroInfo {
            running: true,
            pid: Some(pid),
            bpm: Some(bpm),
            sig: Some(sig.to_string()),
            visual,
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
        let (bpm, sig, visual) = match &last {
            Some((b, s, v, p)) if pids.contains(p) => (Some(*b), Some(s.clone()), *v),
            _ => (None, None, last.as_ref().map(|l| l.2).unwrap_or(false)),
        };
        MetroInfo {
            running: !pids.is_empty(),
            pid: pids.first().copied(),
            bpm,
            sig,
            visual,
            cmd: None,
        }
    }
}
