//! Time-stretching SANS changement de hauteur (WSOLA — Waveform Similarity
//! Overlap-Add) pour les blocs audio chordZIC.
//!
//! Principe : on découpe le signal en trames fenêtrées (Hann, recouvrement
//! 50 %). La trame de sortie k est posée à k·Hs ; on cherche dans le signal
//! source, autour de k·Ha (Ha = Hs / ratio), le décalage δ qui maximise la
//! corrélation avec la continuation naturelle de la trame précédente. On
//! additionne ensuite les trames fenêtrées et on normalise par la somme des
//! fenêtres. Le pitch est conservé (pas de rééchantillonnage) ; seul le
//! déroulement temporel change.
//!
//! WSOLA est préféré à un phase vocoder ici : les blocs audio contiennent
//! souvent des attaques (voix, guitare, percussions) que le phase vocoder
//! étale, alors que WSOLA garde les transitoires et reste léger à exécuter.

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

pub const MIN_RATIO: f64 = 0.25;
pub const MAX_RATIO: f64 = 4.0;
const MAX_OUTPUT_SEC: f64 = 1800.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fmt {
    F32,
    I16,
    I24,
    I32,
}

#[derive(Clone, Debug)]
pub struct WavPcm {
    pub sample_rate: u32,
    /// Un Vec<f32> par canal (valeurs normalisées −1..+1).
    pub channels: Vec<Vec<f32>>,
    fmt: Fmt,
}

impl WavPcm {
    pub fn duration_sec(&self) -> f64 {
        let n = self.channels.first().map(|c| c.len()).unwrap_or(0);
        if self.sample_rate == 0 { 0.0 } else { n as f64 / self.sample_rate as f64 }
    }
}

/// Décode un WAV PCM/float (16/24/32 bits, mono ou multicanal).
pub fn decode(bytes: &[u8]) -> Result<WavPcm, String> {
    let mut r = WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    if ch == 0 {
        return Err("WAV sans canal".into());
    }
    let sr = spec.sample_rate;
    if sr == 0 {
        return Err("fréquence d'échantillonnage invalide".into());
    }
    let (fmt, inter): (Fmt, Vec<f32>) = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => {
            let v: Result<Vec<f32>, _> = r.samples::<f32>().collect();
            (Fmt::F32, v.map_err(|e| e.to_string())?)
        }
        (SampleFormat::Int, 16) => {
            let v: Result<Vec<f32>, _> = r.samples::<i16>().map(|s| s.map(|x| x as f32 / 32768.0)).collect();
            (Fmt::I16, v.map_err(|e| e.to_string())?)
        }
        (SampleFormat::Int, 24) => {
            let v: Result<Vec<f32>, _> = r.samples::<i32>().map(|s| s.map(|x| x as f32 / 8_388_608.0)).collect();
            (Fmt::I24, v.map_err(|e| e.to_string())?)
        }
        (SampleFormat::Int, 32) => {
            let v: Result<Vec<f32>, _> = r.samples::<i32>().map(|s| s.map(|x| x as f32 / 2_147_483_648.0)).collect();
            (Fmt::I32, v.map_err(|e| e.to_string())?)
        }
        _ => return Err("format WAV non pris en charge".into()),
    };
    let frames = inter.len() / ch;
    let mut channels = vec![Vec::with_capacity(frames); ch];
    for i in 0..frames {
        for c in 0..ch {
            channels[c].push(inter[i * ch + c]);
        }
    }
    Ok(WavPcm { sample_rate: sr, channels, fmt })
}

/// Encode au format d'origine (même fréquence, même nombre de canaux).
pub fn encode(w: &WavPcm) -> Result<Vec<u8>, String> {
    let ch = w.channels.len();
    if ch == 0 {
        return Err("WAV sans canal".into());
    }
    let frames = w.channels.iter().map(|c| c.len()).min().unwrap_or(0);
    let (bits, sample_format) = match w.fmt {
        Fmt::F32 => (32, SampleFormat::Float),
        Fmt::I16 => (16, SampleFormat::Int),
        Fmt::I24 => (24, SampleFormat::Int),
        Fmt::I32 => (32, SampleFormat::Int),
    };
    let spec = WavSpec {
        channels: ch as u16,
        sample_rate: w.sample_rate,
        bits_per_sample: bits,
        sample_format,
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut wr = WavWriter::new(std::io::Cursor::new(&mut buf), spec).map_err(|e| e.to_string())?;
    for i in 0..frames {
        for c in 0..ch {
            let x = w.channels[c][i].clamp(-1.0, 1.0);
            match w.fmt {
                Fmt::F32 => wr.write_sample(x).map_err(|e| e.to_string())?,
                Fmt::I16 => wr.write_sample((x * 32767.0) as i16).map_err(|e| e.to_string())?,
                Fmt::I24 => wr.write_sample((x * 8_388_607.0) as i32).map_err(|e| e.to_string())?,
                Fmt::I32 => wr.write_sample((x * 2_147_483_647.0) as i32).map_err(|e| e.to_string())?,
            }
        }
    }
    wr.finalize().map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Extrait la fenêtre source [src_start_sec, src_end_sec[ puis l'étire du
/// facteur 'ratio' (durée × ratio) sans changer le pitch.
pub fn stretch_window(
    w: &WavPcm,
    src_start_sec: f64,
    src_end_sec: f64,
    ratio: f64,
) -> Result<WavPcm, String> {
    if !ratio.is_finite() || ratio < MIN_RATIO || ratio > MAX_RATIO {
        return Err(format!("facteur d'étirement hors bornes ({MIN_RATIO:.2}–{MAX_RATIO:.2})"));
    }
    let sr = w.sample_rate as f64;
    let frames = w.channels.first().map(|c| c.len()).unwrap_or(0);
    if frames < 2 {
        return Err("fichier audio vide ou trop court".into());
    }
    let start_raw = (src_start_sec.max(0.0) * sr).round();
    let start = (start_raw as usize).min(frames.saturating_sub(1));
    let end = if src_end_sec.is_finite() && src_end_sec > 0.0 {
        ((src_end_sec * sr).round() as usize).min(frames)
    } else {
        frames
    };
    if end <= start + 1 {
        return Err("fenêtre source vide ou trop courte".into());
    }
    let target_frames = (((end - start) as f64) * ratio).round().max(1.0) as usize;
    if target_frames as f64 / sr > MAX_OUTPUT_SEC {
        return Err("résultat trop long (max 30 minutes)".into());
    }
    let window: Vec<Vec<f32>> = w.channels.iter().map(|c| c[start..end].to_vec()).collect();
    let out = wsola(&window, ratio, w.sample_rate);
    Ok(WavPcm { sample_rate: w.sample_rate, channels: out, fmt: w.fmt })
}

/// Cœur WSOLA. 'input' = fenêtre source (même longueur pour chaque canal).
pub fn wsola(input: &[Vec<f32>], ratio: f64, sample_rate: u32) -> Vec<Vec<f32>> {
    let ch = input.len();
    let n = input.first().map(|c| c.len()).unwrap_or(0);
    if ch == 0 || n == 0 {
        return input.to_vec();
    }
    let target_len = ((n as f64 * ratio).round().max(1.0)) as usize;
    if (ratio - 1.0).abs() < 1e-6 {
        return input.iter().map(|c| {
            let mut v = c.clone();
            v.resize(target_len, 0.0);
            v.truncate(target_len);
            v
        }).collect();
    }
    // Trame ~40 ms (bornée pour les très petites fenêtres) ; recouvrement 50 %.
    let frame = (((sample_rate as f64 * 0.040).round() as usize).clamp(512, 4096)).min(n.max(2));
    let hop = (frame / 2).max(1);
    let ha = hop as f64 / ratio; // pas d'analyse
    let tol = (frame / 4).max(32).min(1024);
    let corr_len = hop.min(1024).max(32);
    let max_start = n.saturating_sub(frame);

    // Signal mono (moyenne des canaux) réservé à la corrélation.
    let mono: Vec<f32> = (0..n).map(|i| {
        let mut s = 0.0f32;
        for c in input { s += c[i]; }
        s / ch as f32
    }).collect();

    // Fenêtre Hann périodique (recouvrement 50 % : somme ≈ 1).
    let window: Vec<f32> = (0..frame).map(|i| {
        let x = 2.0 * std::f64::consts::PI * (i as f64 + 0.5) / frame as f64;
        (0.5 * (1.0 - x.cos())) as f32
    }).collect();

    let mut out = vec![vec![0.0f32; target_len]; ch];
    let mut wsum = vec![0.0f32; target_len];
    let mut prev_a: Option<usize> = None;
    let mut k: usize = 0;
    let search_step: isize = 4;
    let max_k = target_len / hop + 3;

    while k <= max_k {
        let out_pos = k * hop;
        if out_pos >= target_len {
            break;
        }
        let nom = (k as f64 * ha).round() as isize;
        let a: usize = if k == 0 {
            0
        } else {
            let prev = prev_a.unwrap_or(0);
            let base = nom.max(0);
            let ref_start = prev as isize + hop as isize;
            let mut best_delta = 0isize;
            let mut best_score = f64::NEG_INFINITY;
            let mut found = false;
            let mut d = -(tol as isize);
            while d <= tol as isize {
                let cand = base + d;
                if cand >= 0 && cand + frame as isize <= n as isize {
                    if let Some(score) = corr(&mono, ref_start, cand as usize, corr_len) {
                        if score > best_score { best_score = score; best_delta = d; found = true; }
                    }
                }
                d += search_step;
            }
            if found {
                let lo = (best_delta - (search_step - 1)).max(-(tol as isize));
                let hi = (best_delta + (search_step - 1)).min(tol as isize);
                for dd in lo..=hi {
                    let cand = base + dd;
                    if cand >= 0 && cand + frame as isize <= n as isize {
                        if let Some(score) = corr(&mono, ref_start, cand as usize, corr_len) {
                            if score > best_score { best_score = score; best_delta = dd; }
                        }
                    }
                }
            }
            let chosen = (base + best_delta).clamp(0, max_start as isize);
            chosen as usize
        };
        prev_a = Some(a);

        for i in 0..frame {
            let oi = out_pos + i;
            if oi >= target_len { break; }
            let wv = window[i];
            for c in 0..ch {
                let si = a + i;
                if si < input[c].len() {
                    out[c][oi] += input[c][si] * wv;
                }
            }
            wsum[oi] += wv;
        }
        k += 1;
        if (k as f64 * ha) > n as f64 + frame as f64 {
            break;
        }
    }

    // Normalisation par la somme des fenêtres (évite l'atténuation aux bords).
    for i in 0..target_len {
        let ws = wsum[i];
        if ws > 1e-5 {
            for c in 0..ch {
                out[c][i] /= ws;
            }
        } else {
            for c in 0..ch {
                out[c][i] = 0.0;
            }
        }
    }
    out
}

/// Corrélation normalisée entre x[cand..cand+len] et x[ref_start..+len].
fn corr(x: &[f32], ref_start: isize, cand: usize, len: usize) -> Option<f64> {
    if ref_start < 0 {
        return None;
    }
    let r0 = ref_start as usize;
    if r0 + len > x.len() || cand + len > x.len() {
        return None;
    }
    // Sous-échantillonnage ×2 pour la recherche (précision suffisante, coût /2).
    let mut num = 0.0f64;
    let mut ea = 0.0f64;
    let mut eb = 0.0f64;
    let mut i = 0usize;
    while i < len {
        let a = x[cand + i] as f64;
        let b = x[r0 + i] as f64;
        num += a * b;
        ea += a * a;
        eb += b * b;
        i += 2;
    }
    let den = (ea * eb).sqrt();
    if den < 1e-12 {
        Some(0.0)
    } else {
        Some(num / den)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wav(freq: f64, seconds: f64, sr: u32, fmt: Fmt) -> WavPcm {
        let n = (seconds * sr as f64).round() as usize;
        let sig: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / sr as f64).sin() as f32 * 0.5)
            .collect();
        WavPcm { sample_rate: sr, channels: vec![sig], fmt }
    }

    fn freq_est(x: &[f32], sr: u32) -> f64 {
        let trim = (x.len() / 10).max(1);
        let s = &x[trim..x.len().saturating_sub(trim)];
        let mut zc = 0usize;
        for w in s.windows(2) {
            if (w[0] <= 0.0) != (w[1] <= 0.0) { zc += 1; }
        }
        zc as f64 / 2.0 / (s.len() as f64 / sr as f64)
    }

    #[test]
    fn wsola_etire_garde_la_duree_et_le_pitch() {
        let sr = 44100;
        let src = sine_wav(440.0, 1.0, sr, Fmt::F32);
        let out = wsola(&src.channels, 1.5, sr);
        let n = src.channels[0].len();
        assert_eq!(out[0].len(), (n as f64 * 1.5).round() as usize);
        let f = freq_est(&out[0], sr);
        assert!((f - 440.0).abs() < 8.0, "pitch conservé attendu ~440 Hz, obtenu {f:.1} Hz");
        let rms = (out[0].iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / out[0].len() as f64).sqrt();
        assert!(rms > 0.2, "RMS attendu > 0.2, obtenu {rms:.3}");
    }

    #[test]
    fn wsola_raccourcit_et_garde_le_pitch() {
        let sr = 48000;
        let src = sine_wav(220.0, 1.0, sr, Fmt::I24);
        let out = wsola(&src.channels, 0.75, sr);
        let n = src.channels[0].len();
        assert_eq!(out[0].len(), (n as f64 * 0.75).round() as usize);
        let f = freq_est(&out[0], sr);
        assert!((f - 220.0).abs() < 6.0, "pitch conservé attendu ~220 Hz, obtenu {f:.1} Hz");
    }

    #[test]
    fn wsola_stereo_meme_position_et_canaux_independants() {
        let sr = 44100;
        let mut w = sine_wav(440.0, 0.5, sr, Fmt::I16);
        let right: Vec<f32> = w.channels[0].iter().map(|v| v * 0.5).collect();
        w.channels.push(right);
        let out = wsola(&w.channels, 1.25, sr);
        assert_eq!(out.len(), 2);
        for (l, r) in out[0].iter().zip(out[1].iter()) {
            assert!((l * 0.5 - r).abs() < 1e-4);
        }
    }

    #[test]
    fn stretch_window_borne_les_fenetres_et_encode() {
        let w = sine_wav(440.0, 2.0, 44100, Fmt::I24);
        let out = stretch_window(&w, 0.25, 1.25, 2.0).unwrap();
        assert!((out.duration_sec() - 2.0).abs() < 0.01);
        let bytes = encode(&out).unwrap();
        let dec = decode(&bytes).unwrap();
        assert_eq!(dec.sample_rate, 44100);
        assert_eq!(dec.channels.len(), 1);
        assert!(stretch_window(&w, 0.0, 1.0, 10.0).is_err());
        assert!(stretch_window(&w, 1.0, 0.5, 1.2).is_err());
    }
}
