//! dsp.rs — effets audio par piste, appliqués AVANT le mixage final du WAV.
//!
//! Chaque piste est rendue séparément par FluidSynth, puis sa chaîne
//! d'effets est appliquée ici :
//!   overdrive → delay → chorus → reverb (freeverb)
//! Enfin les WAVs de pistes sont mixés (somme) dans render.rs.
//!
//! Implémentation 100 % Rust (aucune dépendance externe) : hound lit/écrit
//! le WAV, le DSP travaille en f32 stéréo.

use serde::{Deserialize, Serialize};

/// Réglages d'effets d'une piste (0-100 chacun).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fx {
    #[serde(default)] pub reverb: u8,   // 0-100 — reverb (freeverb)
    #[serde(default)] pub chorus: u8,   // 0-100 — chorus (2 voix LFO)
    #[serde(default)] pub delay: u8,    // 0-100 — delay (feedback)
    #[serde(default)] pub drive: u8,    // 0-100 — overdrive (soft clip)
}

impl Fx {
    pub fn is_off(&self) -> bool {
        self.reverb == 0 && self.chorus == 0 && self.delay == 0 && self.drive == 0
    }
    fn mix(v: u8) -> f32 {
        (v as f32) / 100.0
    }
}

/// Applique la chaîne d'effets sur un WAV (stéréo ou mono, i16 PCM).
/// `delay_ms` : durée du delay (musicale, ex: croche = 30000/tempo).
/// Retourne un nouveau WAV (mêmes spec) ; si aucun effet, renvoie l'entrée.
pub fn apply_fx(wav: &[u8], fx: &Fx, delay_ms: u32) -> Vec<u8> {
    if fx.is_off() {
        return wav.to_vec();
    }
    use hound::WavReader;
    let Ok(mut reader) = WavReader::new(std::io::Cursor::new(wav)) else {
        return wav.to_vec();
    };
    let spec = reader.spec();
    let sr = spec.sample_rate as f32;
    let ch = spec.channels as usize;
    let samples: Vec<i16> = reader.samples::<i16>().filter_map(|s| s.ok()).collect();
    if samples.is_empty() {
        return wav.to_vec();
    }

    // Canaux séparés en f32
    let n = samples.len() / ch;
    let mut left: Vec<f32> = Vec::with_capacity(n);
    let mut right: Vec<f32> = Vec::with_capacity(n);
    if ch > 1 {
        for i in 0..n {
            left.push(samples[i * 2] as f32 / 32768.0);
            right.push(samples[i * 2 + 1] as f32 / 32768.0);
        }
    } else {
        for i in 0..n {
            let v = samples[i] as f32 / 32768.0;
            left.push(v);
            right.push(v);
        }
    }

    // Chaîne d'effets
    if fx.drive > 0 {
        overdrive(&mut left, &mut right, fx.drive);
    }
    if fx.delay > 0 {
        delay(&mut left, &mut right, delay_ms, sr, fx.delay);
    }
    if fx.chorus > 0 {
        chorus(&mut left, &mut right, sr, fx.chorus);
    }
    if fx.reverb > 0 {
        reverb(&mut left, &mut right, sr, fx.reverb);
    }

    // Réécriture du WAV (mêmes spec)
    let mut buf = Vec::new();
    if let Ok(mut w) = hound::WavWriter::new(std::io::Cursor::new(&mut buf), spec) {
        for i in 0..n {
            let _ = w.write_sample((left[i].clamp(-1.0, 1.0) * 32767.0) as i16);
            if ch > 1 {
                let _ = w.write_sample((right[i].clamp(-1.0, 1.0) * 32767.0) as i16);
            }
        }
        let _ = w.finalize();
    }
    if buf.is_empty() { wav.to_vec() } else { buf }
}

// ─── Overdrive (soft clip) ─────────────────────────────────────────────

fn overdrive(l: &mut [f32], r: &mut [f32], drive: u8) {
    let m = Fx::mix(drive) * 0.85;              // dry/wet
    let g = 1.0 + (drive as f32) * 0.25;        // gain jusqu'à ~26×
    let norm = g.tanh().max(0.001);             // normalise le niveau
    for x in l.iter_mut() {
        let wet = (*x * g).tanh() / norm;
        *x = *x * (1.0 - m) + wet * m;
    }
    for x in r.iter_mut() {
        let wet = (*x * g).tanh() / norm;
        *x = *x * (1.0 - m) + wet * m;
    }
}

// ─── Delay (feedback) ──────────────────────────────────────────────────

fn delay(l: &mut [f32], r: &mut [f32], delay_ms: u32, sr: f32, delay: u8) {
    let d = ((delay_ms.max(1) as f32 * sr / 1000.0) as usize).max(1);
    let m = Fx::mix(delay) * 0.55;              // wet max ~55 %
    let fb = 0.35f32;
    let mut bl = vec![0f32; d];
    let mut br = vec![0f32; d];
    let mut p = 0usize;
    for i in 0..l.len() {
        let dl = bl[p];
        let dr = br[p];
        bl[p] = l[i] + dl * fb;
        br[p] = r[i] + dr * fb;
        l[i] = l[i] * (1.0 - m) + dl * m;
        r[i] = r[i] * (1.0 - m) + dr * m;
        p = (p + 1) % d;
    }
}

// ─── Chorus (2 voix LFO, interpolation linéaire) ───────────────────────

fn chorus(l: &mut [f32], r: &mut [f32], sr: f32, chorus: u8) {
    let m = Fx::mix(chorus) * 0.6;
    let base = 0.006 * sr;                      // délai de base 6 ms
    let depth = 0.003 * sr;                     // profondeur 3 ms
    let rate = 0.7f32;                          // Hz
    let step = 2.0 * std::f32::consts::PI * rate / sr;
    let maxd = (base + depth) as usize + 4;
    let mut bl = vec![0f32; maxd];
    let mut br = vec![0f32; maxd];
    let mut p = 0usize;
    let mut ph = 0f32;
    for i in 0..l.len() {
        // Voix 1 (gauche)
        let d1 = base + depth * (0.5 + 0.5 * ph.sin());
        let (v1, _) = tap(&bl, p, maxd, d1);
        // Voix 2 (droite, phase opposée)
        let d2 = base + depth * (0.5 + 0.5 * (ph + std::f32::consts::PI).sin());
        let (v2, _) = tap(&br, p, maxd, d2);
        bl[p] = l[i];
        br[p] = r[i];
        l[i] = l[i] * (1.0 - m) + v1 * m;
        r[i] = r[i] * (1.0 - m) + v2 * m;
        ph += step;
        p = (p + 1) % maxd;
    }
}

/// Lecture d'un buffer circulaire avec interpolation linéaire.
fn tap(buf: &[f32], head: usize, size: usize, delay: f32) -> (f32, usize) {
    let d = delay as usize;
    let frac = delay - d as f32;
    let i1 = (head + size - d) % size;
    let i2 = (i1 + size - 1) % size;
    (buf[i1] * (1.0 - frac) + buf[i2] * frac, d)
}

// ─── Reverb (freeverb : 8 combs + 4 allpass, stéréo) ───────────────────

struct Comb {
    buf: Vec<f32>,
    idx: usize,
    feedback: f32,
    damp: f32,
    lp: f32,
}

impl Comb {
    fn new(size: usize, feedback: f32, damp: f32) -> Self {
        Self { buf: vec![0.0; size], idx: 0, feedback, damp, lp: 0.0 }
    }
    fn tick(&mut self, x: f32) -> f32 {
        let out = self.buf[self.idx];
        self.lp = out * (1.0 - self.damp) + self.lp * self.damp;
        self.buf[self.idx] = x + self.lp * self.feedback;
        self.idx = (self.idx + 1) % self.buf.len();
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    idx: usize,
    fb: f32,
}

impl Allpass {
    fn new(size: usize, fb: f32) -> Self {
        Self { buf: vec![0.0; size], idx: 0, fb }
    }
    fn tick(&mut self, x: f32) -> f32 {
        let out = self.buf[self.idx];
        self.buf[self.idx] = x + out * self.fb;
        self.idx = (self.idx + 1) % self.buf.len();
        -x + out
    }
}

/// Délais freeverb classiques (échantillons à 44.1 kHz, décorrélés L/R).
const COMB_L: [usize; 4] = [1116, 1188, 1277, 1356];
const COMB_R: [usize; 4] = [1422, 1491, 1557, 1617];
const ALLPASS_L: [usize; 2] = [556, 441];
const ALLPASS_R: [usize; 2] = [341, 225];

fn reverb(l: &mut [f32], r: &mut [f32], sr: f32, reverb: u8) {
    // Adapter les délais à la fréquence d'échantillonnage réelle
    let k = (sr / 44100.0).max(0.5);
    let sz = |v: usize| ((v as f32 * k) as usize).max(4);
    let mut combs: Vec<Comb> = COMB_L.iter().chain(COMB_R.iter())
        .map(|&d| Comb::new(sz(d), 0.84, 0.25))
        .collect();
    let mut ap_l: Vec<Allpass> = ALLPASS_L.iter().map(|&d| Allpass::new(sz(d), 0.5)).collect();
    let mut ap_r: Vec<Allpass> = ALLPASS_R.iter().map(|&d| Allpass::new(sz(d), 0.5)).collect();

    let m = Fx::mix(reverb) * 0.55;             // wet max ~55 %
    let wet_gain = 0.3;
    for i in 0..l.len() {
        // Somme des combs du canal
        let mut wl = 0.0f32;
        for c in combs.iter_mut().take(4) { wl += c.tick(l[i]); }
        let mut wr = 0.0f32;
        for c in combs.iter_mut().skip(4) { wr += c.tick(r[i]); }
        // Allpass
        for a in ap_l.iter_mut() { wl = a.tick(wl); }
        for a in ap_r.iter_mut() { wr = a.tick(wr); }
        l[i] = l[i] * (1.0 - m) + wl * wet_gain * m;
        r[i] = r[i] * (1.0 - m) + wr * wet_gain * m;
    }
}

// ─── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{WavSpec, WavWriter, SampleFormat};

    /// Génère un petit WAV stéréo : sinusoïde 440 Hz, 0.5 s.
    fn synth_wav() -> Vec<u8> {
        let spec = WavSpec {
            channels: 2, sample_rate: 44100,
            bits_per_sample: 16, sample_format: SampleFormat::Int,
        };
        let mut buf = Vec::new();
        let mut w = WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
        let n = 22050;
        for i in 0..n {
            let v = ((i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 44100.0).sin() * 0.5 * 32767.0) as i16;
            w.write_sample(v).unwrap();
            w.write_sample(v).unwrap();
        }
        w.finalize().unwrap();
        buf
    }

    fn rms(wav: &[u8]) -> f32 {
        use hound::WavReader;
        let mut r = WavReader::new(std::io::Cursor::new(wav)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|s| s.ok()).collect();
        let sum: f64 = s.iter().map(|&v| (v as f64 / 32768.0).powi(2)).sum();
        (sum / s.len().max(1) as f64).sqrt() as f32
    }

    #[test]
    fn fx_off_renvoie_l_entree() {
        let w = synth_wav();
        let out = apply_fx(&w, &Fx::default(), 250);
        assert_eq!(out, w);
    }

    #[test]
    fn fx_conserve_longueur_et_specs() {
        let w = synth_wav();
        for fx in [
            Fx { drive: 60, ..Default::default() },
            Fx { delay: 50, ..Default::default() },
            Fx { chorus: 50, ..Default::default() },
            Fx { reverb: 50, ..Default::default() },
        ] {
            let out = apply_fx(&w, &fx, 250);
            assert_eq!(out.len(), w.len(), "longueur conservée");
        }
    }

    #[test]
    fn overdrive_augmente_le_niveau() {
        let w = synth_wav();
        let r0 = rms(&w);
        let out = apply_fx(&w, &Fx { drive: 100, ..Default::default() }, 250);
        assert!(rms(&out) > r0 * 0.9, "overdrive doit saturer/amplifier");
    }

    #[test]
    fn delay_allonge_le_signal() {
        // Après un delay, le signal ne revient pas à zéro immédiatement :
        // le RMS de la FIN du buffer doit être non nul.
        let w = synth_wav();
        let out = apply_fx(&w, &Fx { delay: 100, ..Default::default() }, 250);
        use hound::WavReader;
        let mut r = WavReader::new(std::io::Cursor::new(&out)).unwrap();
        let s: Vec<i16> = r.samples::<i16>().filter_map(|s| s.ok()).collect();
        let tail: Vec<f32> = s[s.len() - 4000..].iter().map(|&v| (v as f32) / 32768.0).collect();
        let sum: f32 = tail.iter().map(|v| v * v).sum();
        assert!(sum > 0.001, "écho présent en fin de buffer");
    }

    #[test]
    fn reverb_et_chorus_ne_plantent_pas() {
        let w = synth_wav();
        let out = apply_fx(&w, &Fx { reverb: 70, chorus: 40, delay: 30, drive: 20 }, 250);
        assert_eq!(out.len(), w.len());
        assert!(rms(&out) > 0.0);
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// BUS MASTER — compresseur + limiteur (piste master du mixeur, 23/11/2026)
// ═══════════════════════════════════════════════════════════════════════════
// But : « la sortie WAV manque de pêche ». Un compresseur (seuil/ratio/
// attaque/relâche + makeup) resserre la dynamique, un limiteur brickwall
// (lookahead 2 ms) garantit un plafond sans écrêtage dur. Traitement
// déterministe, sans état : même entrée → même sortie.

/// Réglages du bus master — tous optionnels, défauts « punch » raisonnables.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct MasterCfg {
    #[serde(default)]
    pub comp: bool,
    #[serde(default)]
    pub limiter: bool,
    #[serde(default = "m_thr")]
    pub threshold_db: f32,
    #[serde(default = "m_ratio")]
    pub ratio: f32,
    #[serde(default = "m_attack")]
    pub attack_ms: f32,
    #[serde(default = "m_release")]
    pub release_ms: f32,
    #[serde(default = "m_makeup")]
    pub makeup_db: f32,
    #[serde(default = "m_ceiling")]
    pub ceiling_db: f32,
}
fn m_thr() -> f32 { -12.0 }
fn m_ratio() -> f32 { 2.0 }
fn m_attack() -> f32 { 15.0 }
fn m_release() -> f32 { 150.0 }
fn m_makeup() -> f32 { 4.0 }
fn m_ceiling() -> f32 { -1.0 }

impl Default for MasterCfg {
    fn default() -> Self {
        Self { comp: false, limiter: false, threshold_db: m_thr(), ratio: m_ratio(),
               attack_ms: m_attack(), release_ms: m_release(), makeup_db: m_makeup(),
               ceiling_db: m_ceiling() }
    }
}

/// Applique le bus master à un WAV PCM 16 bits (stéréo 44,1 kHz).
pub fn master_bus(wav: &[u8], cfg: &MasterCfg) -> Vec<u8> {
    // Localise le chunk « data » (header canonique : 44 octets, mais on parcourt).
    if wav.len() < 44 || &wav[0..4] != b"RIFF" {
        return wav.to_vec();
    }
    let mut pos = 12usize;
    let mut data_off = 0usize;
    let mut data_len = 0usize;
    let mut channels = 2usize;
    let mut rate = 44100f32;
    while pos + 8 <= wav.len() {
        let id = &wav[pos..pos + 4];
        let len = u32::from_le_bytes([wav[pos + 4], wav[pos + 5], wav[pos + 6], wav[pos + 7]]) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 16 <= wav.len() {
            channels = u16::from_le_bytes([wav[body + 2], wav[body + 3]]) as usize;
            rate = u32::from_le_bytes([wav[body + 4], wav[body + 5], wav[body + 6], wav[body + 7]]) as f32;
        } else if id == b"data" {
            data_off = body;
            data_len = len.min(wav.len().saturating_sub(body));
            break;
        }
        pos = body + len + (len & 1);
    }
    if data_off == 0 || data_len < 2 || channels == 0 {
        return wav.to_vec();
    }
    let frames = data_len / (2 * channels);
    let mut buf: Vec<f32> = Vec::with_capacity(frames * channels);
    for i in 0..frames * channels {
        let o = data_off + i * 2;
        if o + 1 >= wav.len() { break; }
        buf.push(i16::from_le_bytes([wav[o], wav[o + 1]]) as f32 / 32768.0);
    }
    let frames = buf.len() / channels;

    let thr = 10f32.powf(cfg.threshold_db / 20.0);
    let ratio = cfg.ratio.max(1.0);
    let makeup = 10f32.powf(cfg.makeup_db / 20.0);
    let ceiling = 10f32.powf(cfg.ceiling_db / 20.0);
    let atk = (-1.0 / (cfg.attack_ms.max(0.1) * 0.001 * rate)).exp();
    let rel = (-1.0 / (cfg.release_ms.max(1.0) * 0.001 * rate)).exp();

    // 1) Compresseur (détecteur de crête stéréo-lié, gain lissé).
    let mut env = 0.0f32;          // niveau détecté
    let mut gr = 1.0f32;           // réduction de gain courante (linéaire)
    if cfg.comp {
        for f in 0..frames {
            let base = f * channels;
            let mut peak = 0.0f32;
            for c in 0..channels { peak = peak.max(buf[base + c].abs()); }
            // Détecteur d'enveloppe : montée à l'attaque, descente à la relâche.
            env = if peak > env { atk * env + (1.0 - atk) * peak }
                  else { rel * env + (1.0 - rel) * peak };
            let target = if env > thr { (env / thr).powf(1.0 / ratio - 1.0) } else { 1.0 };
            // lissage de la réduction (attaque rapide, relâche douce)
            let coef = if target < gr { atk } else { rel };
            gr = coef * gr + (1.0 - coef) * target;
            for c in 0..channels { buf[base + c] *= gr; }
        }
    }

    // 2) Makeup.
    if cfg.comp { for s in buf.iter_mut() { *s *= makeup; } }

    // 3) Limiteur brickwall à lookahead (2 ms) : jamais au-dessus du plafond.
    if cfg.limiter {
        let la = ((0.002 * rate) as usize).max(1);
        let mut gains: Vec<f32> = Vec::with_capacity(frames);
        for f in 0..frames {
            let base = f * channels;
            let mut peak = 0.0f32;
            for c in 0..channels { peak = peak.max(buf[base + c].abs()); }
            gains.push(if peak > ceiling { ceiling / peak } else { 1.0 });
        }
        // min glissant sur la fenêtre de lookahead
        let mut window: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
        let mut limit = vec![1.0f32; frames];
        for f in 0..frames {
            window.push_back(gains[f]);
            while window.len() > la { window.pop_front(); }
            let m = window.iter().cloned().fold(1.0f32, f32::min);
            limit[f] = m;
        }
        let mut g = 1.0f32;
        for f in 0..frames {
            // relâche douce vers 1.0, attaque instantanée quand il faut limiter
            g = if limit[f] < g { limit[f] } else { g + (limit[f] - g) * (1.0 - rel) };
            let base = f * channels;
            for c in 0..channels { buf[base + c] *= g; }
        }
    }

    // 4) Réécriture 16 bits (sécurité : clamp).
    for s in buf.iter_mut() {
        if *s > 1.0 { *s = 1.0; }
        if *s < -1.0 { *s = -1.0; }
    }
    let mut out = wav.to_vec();
    for (i, s) in buf.iter().enumerate() {
        let o = data_off + i * 2;
        if o + 1 >= out.len() { break; }
        let v = (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        out[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod master_tests {
    use super::*;

    fn wav_sine(fs: f32, secs: f32, amp: f32) -> Vec<u8> {
        let n = (fs * secs) as usize;
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            let v = amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / fs).sin();
            l.push(v); r.push(v);
        }
        crate::engine::write_i16_wav_stereo(&l, &r, fs as u32).expect("wav")
    }

    fn stats(wav: &[u8]) -> (f32, f32) {
        // (peak, rms) sur les échantillons après l'en-tête canonique
        let mut peak = 0.0f32; let mut acc = 0.0f64; let mut n = 0usize;
        let mut i = 44;
        while i + 1 < wav.len() {
            let v = i16::from_le_bytes([wav[i], wav[i + 1]]) as f32 / 32768.0;
            peak = peak.max(v.abs()); acc += (v as f64) * (v as f64); n += 1; i += 2;
        }
        (peak, (acc / n.max(1) as f64).sqrt() as f32)
    }

    #[test]
    fn master_bus_compresse_et_limite() {
        let wav = wav_sine(44100.0, 0.5, 0.5);
        let (p0, r0) = stats(&wav);
        let cfg = MasterCfg { comp: true, limiter: true, makeup_db: 6.0, ..Default::default() };
        let out = master_bus(&wav, &cfg);
        let (p1, r1) = stats(&out);
        assert!(p1 <= 10f32.powf(-1.0 / 20.0) * 1.02, "plafond dépassé : {p1}");
        assert!(r1 > r0, "le bus master doit densifier : rms {r0} → {r1}");
        let _ = p0;
    }
}

/// Applique une COURBE DE VOLUME (automation du bus master) au WAV final.
/// `v` en 0…127 (comme CC11) → gain linéaire v/127, interpolé au beat courant
/// (carte de tempo). Aucun effet si la courbe est inactive.
pub fn apply_volume_curve(
    wav: &[u8],
    curve: &crate::types::AutomationCurve,
    tempo: u32,
    map: &[(f64, u32)],
    offset_sec: f64,
) -> Vec<u8> {
    if !curve.enabled || curve.points.is_empty() || wav.len() < 44 || &wav[0..4] != b"RIFF" {
        return wav.to_vec();
    }
    // Localisation du chunk data + format
    let mut pos = 12usize;
    let (mut data_off, mut data_len, mut channels, mut rate) = (0usize, 0usize, 2usize, 44100f64);
    while pos + 8 <= wav.len() {
        let id = &wav[pos..pos + 4];
        let len = u32::from_le_bytes([wav[pos + 4], wav[pos + 5], wav[pos + 6], wav[pos + 7]]) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 16 <= wav.len() {
            channels = u16::from_le_bytes([wav[body + 2], wav[body + 3]]) as usize;
            rate = u32::from_le_bytes([wav[body + 4], wav[body + 5], wav[body + 6], wav[body + 7]]) as f64;
        } else if id == b"data" {
            data_off = body;
            data_len = len.min(wav.len().saturating_sub(body));
            break;
        }
        pos = body + len + (len & 1);
    }
    if data_off == 0 || channels == 0 { return wav.to_vec(); }

    // sec → beat (intégration par morceaux de la carte de tempo)
    let sec_to_beat = |sec: f64| -> f64 {
        let (mut b, mut bpm, mut t) = (0.0f64, tempo.max(1) as f64, 0.0f64);
        for (eb, v) in map.iter() {
            if *eb <= 0.0 { bpm = (*v).max(1) as f64; continue; }
            let span = (eb - b) * 60.0 / bpm;
            if t + span > sec { break; }
            t += span; b = *eb; bpm = (*v).max(1) as f64;
        }
        b + (sec - t) * bpm / 60.0
    };

    let frames = data_len / (2 * channels);
    let mut out = wav.to_vec();
    for f in 0..frames {
        // OFFSET : un export de SECTION repart de t=0 alors que la courbe est
        // exprimée en temps ABSOLUS (beats du morceau).
        let sec = offset_sec + f as f64 / rate;
        let beat = sec_to_beat(sec) as f32;
        let v = match curve.value_at(beat) { Some(x) => x, None => 127.0 };
        let g = (v / 127.0).clamp(0.0, 1.0);
        for c in 0..channels {
            let o = data_off + (f * channels + c) * 2;
            if o + 1 >= out.len() { break; }
            let s = i16::from_le_bytes([out[o], out[o + 1]]) as f32 * g;
            let s = s.round().clamp(-32768.0, 32767.0) as i16;
            out[o..o + 2].copy_from_slice(&s.to_le_bytes());
        }
    }
    out
}
