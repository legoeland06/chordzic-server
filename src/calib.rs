// ─── AUTO-CALIBRATION ACOUSTIQUE du métronome ↔ navigateur ─────────────────
//
// Bouton « Calibrer » du panneau métronome.
//
// Le clic du métronome sort par **PyAudio/PipeWire** (script `metro1.2.py`) et
// le morceau par **Web Audio** (navigateur) : deux chemins audio, donc deux
// latences. Sur ce poste, Chrome déclare `ctx.outputLatency = 32 ms` alors que
// le chemin réel est ≈ 100 ms (mesuré) → une valeur auto « déclarée » serait
// PIRE que le réglage à l'oreille. La seule mesure FIABLE est ACOUSTIQUE :
//
//   1. l'app demande UN clic au métronome (échéance absolue connue) ;
//   2. l'app émet SON PROPRE clic 4 kHz à une autre échéance connue
//      (le clic vient de l'App : la politique autoplay de Chrome bloque un son
//      injecté depuis un script) ;
//   3. le serveur capture le MONITOR du sink (`sox -t pulseaudio <sink>.monitor`)
//      pendant que les deux sons passent ;
//   4. `scripts/calib_metro.py` mesure les DEUX arrivées dans la même capture :
//        comp = (arrivée_web − epoch_web) − (arrivée_metro − epoch_metro)
//      → le « const » de la capture s'annule, il ne reste que l'écart des deux
//      chemins (signe : `comp > 0` = le chemin du navigateur est plus LENT →
//      le morceau doit démarrer plus tôt = convention du champ « Décalage REC »).
//
// ⚠️ Les ÉCHÉANCES sont fournies par l'app (elle doit planifier son clic dans
// son horloge audio avant que cette route ne réponde — la capture dure plusieurs
// secondes). Le serveur valide qu'elles laissent au script le temps de démarrer.
//
// ⚠️ Un sink PipeWire **suspendu** rend une capture MUETTE : on réveille la
// sortie (un silence de 20 ms) avant d'armer la capture.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Horizon minimal avant le premier clic du métronome (ms) : démarrage du script
/// (150-300 ms) + pré-roll de sécurité.
pub const HORIZON_MIN_MS: u64 = 1200;
/// Écart entre le clic du MÉTRONOME et celui du NAVIGATEUR (ms) — les deux sons
/// doivent être nettement séparés dans la capture.
pub const ECART_CLICS_MS: u64 = 1200;
/// Marge capturée APRÈS le clic du navigateur (ms) : fin de résonance.
pub const MARGE_FIN_MS: u64 = 700;
/// Durée maximale d'une capture (s) — garde-fou (sox est tué par timeout).
pub const DUREE_MAX_S: f64 = 8.0;
/// Bandes de fréquences d'analyse (Hz) : clics métronome (accent 2 kHz +
/// clics normaux 1 kHz) et burst du navigateur (4 kHz).
///
/// ⚠️ La bande du métronome doit être LARGE : les clics NORMAUX (volume
/// réduit) sortent de la bande étroite 900-2200 Hz, n'y laisser que l'accent
/// ne donne qu'un clic toutes les 2 s (4/4) et rend la validation du train
/// impossible (vu le 25/09). Le burst 4 kHz reste hors bande (sinusoïde pure).
pub const BANDE_METRO: (u32, u32) = (200, 3000);
pub const BANDE_WEB: (u32, u32) = (3700, 4300);

/// Fichier de capture (WAV) — surchargeable par CALIB_WAV (tests).
pub fn calib_wav_path() -> PathBuf {
    std::env::var("CALIB_WAV")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/chordjava/calib.wav"))
}

/// Script d'analyse Python. Priorité : env `CALIB_SCRIPT`, sinon le script du
/// dépôt (résolu à la COMPILATION — le serveur tourne sur la même machine).
pub fn script_path() -> PathBuf {
    std::env::var("CALIB_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/calib_metro.py"))
}

/// Python pour l'analyse : `CALIB_PYTHON`, sinon le python du venv du métronome
/// (il a numpy), sinon `python3`.
pub fn python_path() -> PathBuf {
    if let Ok(p) = std::env::var("CALIB_PYTHON") {
        return PathBuf::from(p);
    }
    let venv = crate::metro::metronome_dir().join("bin/python3");
    if venv.exists() {
        return venv;
    }
    PathBuf::from("python3")
}

/// Source PipeWire à capturer : le MONITOR de la sortie visée.
/// `sink` = node.name d'un sink ; sinon on retombe sur le sink par défaut.
pub fn monitor_source(sink: Option<&str>, defaut: Option<&str>) -> Option<String> {
    let nom = match sink {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => defaut?.trim().to_string(),
    };
    if nom.is_empty() {
        return None;
    }
    if nom.ends_with(".monitor") {
        return Some(nom);
    }
    Some(format!("{nom}.monitor"))
}

/// Commande de capture (PUR → testable) : sox en client PulseAudio/PipeWire.
pub fn capture_args(source: &str, wav: &Path, duree_s: f64) -> (String, Vec<String>) {
    (
        "sox".to_string(),
        vec![
            "-t".into(),
            "pulseaudio".into(),
            source.to_string(),
            "-t".into(),
            "wav".into(),
            wav.to_string_lossy().to_string(),
            "trim".into(),
            "0".into(),
            format!("{duree_s:.3}"),
        ],
    )
}

/// Bornes d'une capture demandée : durée (s) à capturer, écartées les échéances
/// incohérentes. La capture doit couvrir le burst du navigateur ET au moins
/// **3 clics** du métronome (sinon le train n'est pas validable). PUR → testable.
pub fn duree_capture(
    metro_epoch_ms: u64,
    web_epoch_ms: u64,
    now_ms: u64,
    bpm: f64,
) -> Result<f64, String> {
    if web_epoch_ms <= metro_epoch_ms {
        return Err("le clic du navigateur doit suivre celui du métronome".into());
    }
    if web_epoch_ms - metro_epoch_ms < ECART_CLICS_MS {
        return Err(format!(
            "les deux clics doivent être séparés d'au moins {ECART_CLICS_MS} ms (sinon la mesure les confond)"
        ));
    }
    if metro_epoch_ms < now_ms + HORIZON_MIN_MS {
        return Err(format!(
            "échéance du métronome trop proche (< {} ms) : le script n'a pas le temps de démarrer",
            HORIZON_MIN_MS
        ));
    }
    let duree_web = (web_epoch_ms - now_ms) as f64 / 1000.0 + MARGE_FIN_MS as f64 / 1000.0;
    let beat_ms = if bpm > 0.0 { 60000.0 / bpm } else { 0.0 };
    let duree_train = (metro_epoch_ms - now_ms) as f64 / 1000.0 + 2.0 * beat_ms / 1000.0 + 0.3;
    let duree = duree_web.max(duree_train);
    if duree > DUREE_MAX_S {
        return Err(format!("capture trop longue ({duree:.1} s > {DUREE_MAX_S} s)"));
    }
    Ok(duree)
}

/// Commande d'analyse (PUR → testable). `bpm` sert au script à vérifier
/// l'espacement RÉEL des clics du métronome (garde-fou anti-outlier).
pub fn analyse_args(
    python: &Path,
    script: &Path,
    wav: &Path,
    metro_epoch_ms: u64,
    web_epoch_ms: u64,
    bpm: f64,
) -> (String, Vec<String>) {
    (
        python.to_string_lossy().to_string(),
        vec![
            script.to_string_lossy().to_string(),
            "--wav".into(),
            wav.to_string_lossy().to_string(),
            "--metro-epoch-ms".into(),
            metro_epoch_ms.to_string(),
            "--web-epoch-ms".into(),
            web_epoch_ms.to_string(),
            "--bpm".into(),
            crate::metro::format_bpm(bpm),
            "--bande-metro".into(),
            format!("{},{}", BANDE_METRO.0, BANDE_METRO.1),
            "--bande-web".into(),
            format!("{},{}", BANDE_WEB.0, BANDE_WEB.1),
        ],
    )
}

/// Résultat renvoyé à l'app.
#[derive(Serialize, Clone, Debug, Default)]
pub struct CalibResult {
    pub ok: bool,
    /// Décalage navigateur − métronome (ms) : > 0 = le morceau doit démarrer
    /// plus tôt (convention du champ « Décalage REC »).
    pub comp_ms: i64,
    pub arrivee_metro_ms: i64,
    pub arrivee_web_ms: i64,
    pub pic_metro: f64,
    pub pic_web: f64,
    /// Fiabilité de la mesure : « haute » (train de clics régulier + pics
    /// francs), « moyenne » (train court / résidus plus larges), « faible »
    /// (mesure à ne PAS appliquer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confiance: Option<String>,
    /// Nombre de clics du métronome détectés (train).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clics_metro: Option<u32>,
    /// Espacement réel mesuré entre clics (ms) vs attendu `60000/bpm`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub espacement_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecart_espacement_ms: Option<f64>,
    /// Résidu maximal de l'ajustement du train (ms) — qualité de la détection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub residu_max_ms: Option<f64>,
    /// Sortie effectivement capturée (sink, sans `.monitor`) — diagnostic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sink: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub erreur: Option<String>,
}

/// Relit le JSON du script d'analyse (PUR → testable).
pub fn parse_analyse(json: &str) -> Option<CalibResult> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    if v.get("ok").and_then(|b| b.as_bool()) != Some(true) {
        return Some(CalibResult {
            ok: false,
            confiance: Some(
                v.get("confiance")
                    .and_then(|c| c.as_str())
                    .unwrap_or("faible")
                    .to_string(),
            ),
            erreur: Some(
                v.get("erreur")
                    .and_then(|e| e.as_str())
                    .unwrap_or("mesure impossible")
                    .to_string(),
            ),
            ..Default::default()
        });
    }
    Some(CalibResult {
        ok: true,
        comp_ms: v.get("comp_ms").and_then(|c| c.as_i64())?,
        arrivee_metro_ms: v.get("arrivee_metro_ms").and_then(|c| c.as_i64()).unwrap_or(0),
        arrivee_web_ms: v.get("arrivee_web_ms").and_then(|c| c.as_i64()).unwrap_or(0),
        pic_metro: v.get("pic_metro").and_then(|c| c.as_f64()).unwrap_or(0.0),
        pic_web: v.get("pic_web").and_then(|c| c.as_f64()).unwrap_or(0.0),
        confiance: v.get("confiance").and_then(|c| c.as_str()).map(|s| s.to_string()),
        clics_metro: v.get("clics_metro").and_then(|c| c.as_u64()).map(|n| n as u32),
        espacement_ms: v.get("espacement_ms").and_then(|c| c.as_f64()),
        ecart_espacement_ms: v.get("ecart_espacement_ms").and_then(|c| c.as_f64()),
        residu_max_ms: v.get("residu_max_ms").and_then(|c| c.as_f64()),
        sink: None,
        erreur: None,
    })
}

/// Sortie par défaut du système : le sink marqué `*` dans `wpctl status`
/// (PUR → testable). On lit son identifiant, puis son node.name dans `pw-dump`.
pub fn default_sink_id(status: &str) -> Option<u32> {
    let mut dans_sinks = false;
    for ligne in status.lines() {
        let t = ligne.trim_end();
        if t.contains("Sinks:") {
            dans_sinks = true;
            continue;
        }
        if dans_sinks {
            // Fin de la section : une autre rubrique de même niveau commence.
            if t.trim_start().starts_with('├') || t.trim_start().starts_with('└') {
                break;
            }
            if t.contains(" * ") || t.trim().starts_with("* ") || t.contains("* 0.") {
                // « │  *   52. Audio Adapter … [vol: 0.52] »
                if let Some(pos) = t.find('*') {
                    let reste = t[pos + 1..].trim_start();
                    let num: String = reste.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(id) = num.parse::<u32>() {
                        return Some(id);
                    }
                }
            }
        }
    }
    None
}

/// node.name d'un nœud PipeWire par identifiant, depuis un dump `pw-dump`
/// (PUR → testable).
pub fn sink_name_by_id(dump: &str, id: u32) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(dump).ok()?;
    for o in v.as_array().into_iter().flatten() {
        if o.get("id").and_then(|i| i.as_u64()) != Some(id as u64) {
            continue;
        }
        let props = o.get("info")?.get("props")?;
        if props.get("media.class").and_then(|c| c.as_str()) != Some("Audio/Sink") {
            continue;
        }
        return props.get("node.name").and_then(|n| n.as_str()).map(|s| s.to_string());
    }
    None
}

/// Node.name du sink par défaut (best effort : `wpctl` puis `pw-dump`).
pub fn default_sink_name() -> Option<String> {
    let status = Command::new("wpctl").arg("status").output().ok()?;
    let id = default_sink_id(&String::from_utf8_lossy(&status.stdout))?;
    let dump = Command::new("pw-dump").output().ok()?;
    sink_name_by_id(&String::from_utf8_lossy(&dump.stdout), id)
}

/// Réveille la sortie (un sink suspendu donne une capture MUETTE) — best effort,
/// les erreurs sont ignorées : un silence de 20 ms suffit à la sortir de veille.
pub fn reveiller(sink_name: &str) {
    let _ = Command::new("bash")
        .args([
            "-c",
            &format!(
                "sox -n -t wav - trim 0 0.02 2>/dev/null | pw-play --target '{}' - >/dev/null 2>&1",
                sink_name.trim_end_matches(".monitor")
            ),
        ])
        .status();
}

/// Déroulé COMPLET d'une calibration (bloquant — à appeler hors du runtime
/// async). `start_metro` = closure fournie par la route pour lancer/arrêter le
/// métronome avec l'état partagé du serveur.
pub fn calibrer<F>(
    metro_epoch_ms: u64,
    web_epoch_ms: u64,
    duree_s: f64,
    source: &str,
    bpm: f64,
    start_metro: F,
    stop_metro: impl FnOnce() -> usize,
) -> CalibResult
where
    F: FnOnce(u64) -> Result<(), String>,
{
    let wav = calib_wav_path();
    if let Some(parent) = wav.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&wav);
    reveiller(source);

    let (prog, args) = capture_args(source, &wav, duree_s);
    let mut cap = match Command::new(&prog).args(&args).spawn() {
        Ok(c) => c,
        Err(e) => {
            return CalibResult { ok: false, erreur: Some(format!("capture ({prog}) : {e}")), ..Default::default() }
        }
    };

    // Le métronome est lancé APRÈS l'armement de la capture (son 1er clic est une
    // échéance absolue : l'ordre de lancement n'a aucune importance).
    if let Err(e) = start_metro(metro_epoch_ms) {
        let _ = cap.kill();
        return CalibResult { ok: false, erreur: Some(format!("métronome : {e}")), ..Default::default() };
    }

    // Attendre la fin de la capture (le process sox se termine tout seul sur
    // `trim`), avec un garde-fou : un peu plus que la durée demandée.
    let limite = std::time::Instant::now() + std::time::Duration::from_secs_f64(duree_s + 3.0);
    loop {
        match cap.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() > limite {
                    let _ = cap.kill();
                    let _ = cap.wait();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => break,
        }
    }
    stop_metro();

    if !wav.exists() {
        return CalibResult { ok: false, erreur: Some("capture vide (sox n'a rien écrit)".into()), ..Default::default() };
    }

    let (py, aargs) = analyse_args(&python_path(), &script_path(), &wav, metro_epoch_ms, web_epoch_ms, bpm);
    let sink_capture = Some(source.trim_end_matches(".monitor").to_string());
    match Command::new(&py).args(&aargs).output() {
        Ok(o) => {
            let txt = String::from_utf8_lossy(&o.stdout);
            match parse_analyse(txt.trim()) {
                Some(r) => CalibResult { sink: sink_capture, ..r },
                None => CalibResult {
                    ok: false,
                    erreur: Some(format!(
                        "analyse illisible : {}",
                        String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or(txt.trim())
                    )),
                    ..Default::default()
                },
            }
        }
        Err(e) => CalibResult { ok: false, erreur: Some(format!("analyse ({py:?}) : {e}")), ..Default::default() },
    }
}

/// Sink ciblé résolu (nom de sink, sans `.monitor`) — utile au diagnostic.
pub fn sink_resolu(sink: Option<&str>) -> Option<String> {
    let nom = match sink {
        Some(s) if !s.trim().is_empty() => s.trim().trim_end_matches(".monitor").to_string(),
        _ => default_sink_name()?,
    };
    if nom.is_empty() {
        return None;
    }
    Some(nom.trim_end_matches(".monitor").to_string())
}

/// SOURCE à capturer pour une sortie donnée : le MONITOR du sink.
///
/// ⚠️ Piège vécu : donner le nœud du SINK à sox (sans `.monitor`) produit une
/// capture muette — sox se connecte et écrit du silence sans la moindre erreur.
pub fn source_capture(sink: Option<&str>) -> Option<String> {
    let nom = sink_resolu(sink)?;
    monitor_source(Some(&nom), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_depuis_sink_ou_defaut() {
        assert_eq!(monitor_source(Some("alsa_output.x"), None).unwrap(), "alsa_output.x.monitor");
        assert_eq!(monitor_source(Some("alsa_output.x.monitor"), None).unwrap(), "alsa_output.x.monitor");
        assert_eq!(monitor_source(None, Some("defaut.y")).unwrap(), "defaut.y.monitor");
        assert_eq!(monitor_source(Some("  "), Some("defaut.y")).unwrap(), "defaut.y.monitor");
        assert!(monitor_source(None, None).is_none());
        assert!(monitor_source(Some(""), Some("")).is_none());
    }

    #[test]
    fn capture_args_complete() {
        let (prog, a) = capture_args("s.monitor", Path::new("/tmp/c.wav"), 4.5);
        assert_eq!(prog, "sox");
        assert_eq!(a[0], "-t");
        assert_eq!(a[1], "pulseaudio");
        assert_eq!(a[2], "s.monitor");
        assert_eq!(a[6], "trim");
        assert_eq!(a[8], "4.500");
    }

    #[test]
    fn duree_capture_borne_les_absurdites() {
        // clic navigateur AVANT le métronome : refusé
        assert!(duree_capture(2000, 1500, 0, 120.0).is_err());
        // clics trop rapprochés : refusés (mesure indiscernable)
        assert!(duree_capture(3000, 3200, 1000, 120.0).is_err());
        // échéance trop proche : refusée
        assert!(duree_capture(1500, 2700, 1000, 120.0).is_err());
        // nominal : 3,2 s + marge
        let d = duree_capture(3000, 4200, 1000, 120.0).unwrap();
        assert!((d - (3.2 + MARGE_FIN_MS as f64 / 1000.0)).abs() < 1e-9, "{d}");
        // trop long : refusé
        assert!(duree_capture(3000, 20000, 1000, 120.0).is_err());
    }

    #[test]
    fn duree_capture_couvre_au_moins_trois_clics() {
        // Tempo LENT (30 BPM → 2 s par temps) : le burst tomberait à 3,2 s, il
        // faut capter jusqu'au 3e clic (métro + 2 temps) pour valider le train.
        let d = duree_capture(3000, 4200, 1000, 30.0).unwrap();
        assert!(d >= 2.0 + 2.0 * 2.0, "durée trop courte pour 3 clics : {d}");
        // Tempo rapide (240 BPM → 250 ms) : c'est la contrainte du burst qui gagne
        let d2 = duree_capture(3000, 4200, 1000, 240.0).unwrap();
        assert!((d2 - (3.2 + MARGE_FIN_MS as f64 / 1000.0)).abs() < 1e-9, "{d2}");
    }

    #[test]
    fn analyse_args_porte_les_bandes() {
        let (py, a) = analyse_args(Path::new("/p/python3"), Path::new("/s/calib_metro.py"), Path::new("/t/c.wav"), 10, 20, 92.5);
        assert_eq!(py, "/p/python3");
        assert!(a.contains(&"--wav".to_string()));
        assert!(a.contains(&"200,3000".to_string()));
        assert!(a.contains(&"3700,4300".to_string()));
        assert!(a.contains(&"--bpm".to_string()));
        assert!(a.contains(&"92.5".to_string()));
        assert!(a.contains(&"10".to_string()) && a.contains(&"20".to_string()));
    }

    #[test]
    fn parse_analyse_ok_et_erreurs() {
        let ok = parse_analyse(r#"{"ok":true,"comp_ms":-42,"arrivee_metro_ms":2474,"arrivee_web_ms":3632,"pic_metro":0.59,"pic_web":0.46,"confiance":"haute","clics_metro":6,"espacement_ms":500.0,"ecart_espacement_ms":0.0,"residu_max_ms":0.4}"#).unwrap();
        assert!(ok.ok);
        assert_eq!(ok.comp_ms, -42);
        assert_eq!(ok.arrivee_metro_ms, 2474);
        assert_eq!(ok.confiance.as_deref(), Some("haute"));
        assert_eq!(ok.clics_metro, Some(6));
        assert_eq!(ok.espacement_ms, Some(500.0));
        assert_eq!(ok.residu_max_ms, Some(0.4));
        // Échec de mesure : l'erreur ET la confiance remontent (garde-fou)
        let ko = parse_analyse(r#"{"ok":false,"confiance":"faible","erreur":"clics du métronome irréguliers"}"#).unwrap();
        assert!(!ko.ok);
        assert_eq!(ko.confiance.as_deref(), Some("faible"));
        assert!(ko.erreur.unwrap().contains("irréguliers"));
        assert!(parse_analyse("pas du json").is_none());
    }

    #[test]
    fn sink_defaut_depuis_wpctl_status() {
        let status = "PipeWire 'pipewire-0'\nAudio\n ├─ Sinks:\n │  *   52. Audio Adapter (Unitek Y-247A) Stéréo analogique [vol: 0.52]\n │      88. Roland Digital Piano Stéréo analogique [vol: 0.45]\n ├─ Sources:\n";
        assert_eq!(default_sink_id(status), Some(52));
        let sans = " ├─ Sinks:\n │      88. Roland Digital Piano\n ├─ Sources:\n";
        assert_eq!(default_sink_id(sans), None);
    }

    #[test]
    fn source_capture_vise_le_monitor() {
        // ⚠️ Piège vécu : capturer le NŒUD du sink (sans `.monitor`) = silence.
        assert_eq!(source_capture(Some("alsa_output.x")).unwrap(), "alsa_output.x.monitor");
        assert_eq!(source_capture(Some("alsa_output.x.monitor")).unwrap(), "alsa_output.x.monitor");
        assert_eq!(sink_resolu(Some("alsa_output.x.monitor")).unwrap(), "alsa_output.x");
    }

    #[test]
    fn nom_sink_par_id() {
        let dump = r#"[{"id":52,"info":{"props":{"media.class":"Audio/Sink","node.name":"alsa_output.x.analog-stereo"}}},{"id":7,"info":{"props":{"media.class":"Audio/Source","node.name":"autre"}}}]"#;
        assert_eq!(sink_name_by_id(dump, 52).unwrap(), "alsa_output.x.analog-stereo");
        assert!(sink_name_by_id(dump, 7).is_none());
        assert!(sink_name_by_id(dump, 99).is_none());
        assert!(sink_name_by_id("pas du json", 52).is_none());
    }
}
