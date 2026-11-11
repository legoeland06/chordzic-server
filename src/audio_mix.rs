//! Mixage des pistes audio (prises navigateur) dans le WAV rendu par le serveur.
//!
//! Le frontend envoie `audio_clips` (fichier, position, durée, gain, pan) dans
//! la requête `/render-wav`. Ce module lit les WAV depuis `~/ChordZIC/audio/`,
//! les rééchantillonne si besoin et les additionne au rendu MIDI.
//!
//! Aucun accès hors du dossier audio : nom de fichier refusé s'il contient un
//! séparateur ou `..`.

use crate::types::AudioClipReq;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

const SR: u32 = 44_100;

fn safe_path(file: &str) -> Result<std::path::PathBuf, String> {
    if file.is_empty() || file.contains('/') || file.contains('\\') || file.contains("..") {
        return Err("nom de fichier audio invalide".into());
    }
    Ok(crate::audio::audio_dir().join(file))
}

/// Décode un WAV en deux canaux f32 (mono dupliqué).
fn decode(bytes: &[u8]) -> Result<(Vec<f32>, Vec<f32>, u32), String> {
    let mut r = WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let ch = spec.channels as usize;
    let sr = spec.sample_rate;
    let mut inter: Vec<f32> = Vec::new();
    match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => {
            for s in r.samples::<f32>() {
                inter.push(s.map_err(|e| e.to_string())?);
            }
        }
        (SampleFormat::Int, 16) => {
            for s in r.samples::<i16>() {
                inter.push(s.map_err(|e| e.to_string())? as f32 / 32768.0);
            }
        }
        (SampleFormat::Int, 24) => {
            for s in r.samples::<i32>() {
                inter.push(s.map_err(|e| e.to_string())? as f32 / 8_388_608.0);
            }
        }
        (SampleFormat::Int, 32) => {
            for s in r.samples::<i32>() {
                inter.push(s.map_err(|e| e.to_string())? as f32 / 2_147_483_648.0);
            }
        }
        _ => return Err("format WAV non pris en charge".into()),
    }
    let n = inter.len() / ch.max(1);
    let mut l = Vec::with_capacity(n);
    let mut rr = Vec::with_capacity(n);
    for i in 0..n {
        l.push(inter[i * ch]);
        rr.push(if ch > 1 { inter[i * ch + 1] } else { inter[i * ch] });
    }
    Ok((l, rr, sr))
}

/// Rééchantillonnage linéaire simple (suffisant pour des prises 44,1/48 kHz).
fn resample(l: &[f32], r: &[f32], from: u32, to: u32) -> (Vec<f32>, Vec<f32>) {
    if from == to || from == 0 || l.is_empty() {
        return (l.to_vec(), r.to_vec());
    }
    let ratio = to as f64 / from as f64;
    let n = (l.len() as f64 * ratio).floor() as usize;
    let mut ol = Vec::with_capacity(n);
    let mut or = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as f64 / ratio;
        let i0 = pos.floor() as usize;
        let i1 = (i0 + 1).min(l.len() - 1);
        let f = (pos - i0 as f64) as f32;
        ol.push(l[i0] * (1.0 - f) + l[i1] * f);
        or.push(r[i0] * (1.0 - f) + r[i1] * f);
    }
    (ol, or)
}

fn encode(l: &[f32], r: &[f32]) -> Result<Vec<u8>, String> {
    let spec = WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut buf = Vec::new();
    let mut w = WavWriter::new(std::io::Cursor::new(&mut buf), spec).map_err(|e| e.to_string())?;
    for i in 0..l.len() {
        let a = (l[i].clamp(-1.0, 1.0) * 32767.0) as i16;
        let b = (r[i].clamp(-1.0, 1.0) * 32767.0) as i16;
        w.write_sample(a).map_err(|e| e.to_string())?;
        w.write_sample(b).map_err(|e| e.to_string())?;
    }
    w.finalize().map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Mélange les clips dans le WAV principal (même durée, même fréquence).
pub fn mix_audio_clips(wav: Vec<u8>, clips: &[AudioClipReq]) -> Result<Vec<u8>, String> {
    if clips.is_empty() {
        return Ok(wav);
    }
    let (mut l, mut r, sr) = decode(&wav)?;
    for c in clips {
        let path = safe_path(&c.file)?;
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("   ⚠️ mix audio : {} illisible ({e})", path.display());
                continue;
            }
        };
        let (cl, cr, csr) = match decode(&bytes) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("   ⚠️ mix audio : {} non décodé ({e})", path.display());
                continue;
            }
        };
        let (cl, cr) = resample(&cl, &cr, csr, sr);
        let start = (c.start_sec.max(0.0) * sr as f64) as usize;
        let src = (c.src_start_sec.max(0.0) * sr as f64) as usize;
        let dur = if c.duration_sec > 0.0 {
            (c.duration_sec * sr as f64) as usize
        } else {
            cl.len().saturating_sub(src)
        };
        let gain = c.volume.clamp(0.0, 2.0);
        let pan = c.pan.clamp(-1.0, 1.0);
        let gl = gain * ((1.0 - pan) * 0.5).sqrt();
        let gr = gain * ((1.0 + pan) * 0.5).sqrt();
        for i in 0..dur {
            let si = src + i;
            let di = start + i;
            if si >= cl.len() || di >= l.len() {
                break;
            }
            l[di] += cl[si] * gl;
            r[di] += cr[si] * gr;
        }
    }
    encode(&l, &r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_encode_ne_panique_pas() {
        let spec = WavSpec { channels: 2, sample_rate: 44100, bits_per_sample: 16, sample_format: SampleFormat::Int };
        let mut buf = Vec::new();
        let mut w = WavWriter::new(std::io::Cursor::new(&mut buf), spec).unwrap();
        for _ in 0..1000 { w.write_sample(0i16).unwrap(); w.write_sample(0i16).unwrap(); }
        w.finalize().unwrap();
        let out = mix_audio_clips(buf, &[]).unwrap();
        assert!(out.len() > 44);
    }
}
