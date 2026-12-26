//! Render a VGM rip through the OPNA emulator and compare it against a
//! known-good recording (TODO "VGM": tooling to compare channel mixes).
//!
//! Usage:
//!   vgm_compare <track.vgm> [--ref REF.wav] [--out OUT.wav] [--stems]
//!
//! Without `--ref` the tool renders our mix (and, with `--stems`, one WAV
//! per gain group: FM, ADPCM-A, ADPCM-B, SSG) and prints RMS statistics.
//! With `--ref` it time-aligns our render to the recording by envelope
//! cross-correlation, then reports correlation and RMS difference and
//! writes a diff WAV (ours minus reference at the best lag).
//!
//! Known-good references: VGMPlay dumps or the pack's rendered audio
//! converted to WAV. The mp3-only previews in vgm/mp3-only cannot be used
//! directly (no mp3 decoder in-tree) — convert them first.

use std::path::PathBuf;

use opna::vgm::VgmPlayer;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut vgm_path: Option<PathBuf> = None;
    let mut ref_path: Option<PathBuf> = None;
    let mut out_path = PathBuf::from("vgm_compare_mix.wav");
    let mut stems = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ref" => {
                i += 1;
                ref_path = Some(PathBuf::from(&args[i]));
            }
            "--out" => {
                i += 1;
                out_path = PathBuf::from(&args[i]);
            }
            "--stems" => stems = true,
            other => vgm_path = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    let vgm_path = match vgm_path {
        Some(p) => p,
        None => {
            eprintln!("usage: vgm_compare <track.vgm> [--ref REF.wav] [--out OUT.wav] [--stems]");
            std::process::exit(2);
        }
    };
    let data = std::fs::read(&vgm_path).expect("read vgm");
    let header = opna::vgm::VgmHeader::parse(&data).expect("parse vgm header");
    let rate = if header.rate == 0 { 44100 } else { header.rate };
    // Render a bounded window: header total_samples when sane, else 60 s.
    let frames = if header.total_samples > 0 && header.total_samples < rate * 600 {
        header.total_samples.min(rate * 60)
    } else {
        rate * 60
    };

    let mix = render(&data, frames, None);
    write_wav(&out_path, rate, &mix);
    println!("wrote {} ({} frames @ {} Hz)", out_path.display(), frames, rate);
    println!("mix rms = {:.4}", rms(&mix));

    if stems {
        for (name, keep) in [("fm", 0u32), ("adpcm_a", 1), ("adpcm_b", 2), ("ssg", 3)] {
            let stem = render(&data, frames, Some(keep));
            let path = out_path.with_file_name(format!("{}_{}.wav", stem_path(&out_path), name));
            write_wav(&path, rate, &stem);
            println!("stem {name}: {} rms = {:.4}", path.display(), rms(&stem));
        }
    }

    let Some(ref_path) = ref_path else {
        println!("no --ref given: rendering only");
        return;
    };
    let (ref_pcm, ref_rate) = read_wav(&ref_path).expect("read reference wav");
    let ref_pcm = if ref_rate == rate { ref_pcm } else { resample(&ref_pcm, ref_rate, rate) };

    // Envelope cross-correlation for the alignment lag.
    let env = |pcm: &[i16]| -> Vec<f32> {
        let step = (rate / 500).max(1) as usize; // ~500 Hz envelope
        pcm.chunks(step)
            .map(|c| c.iter().map(|&s| (s as f32 / 32768.0).abs()).sum::<f32>() / c.len() as f32)
            .collect()
    };
    let a = env(&mix);
    let b = env(&ref_pcm);
    let max_lag = (rate / 1000) as i64; // +-1 s in env samples
    let mut best = (0i64, f32::NEG_INFINITY);
    for lag in -max_lag..=max_lag {
        let mut acc = 0.0f64;
        let mut na = 0.0f64;
        let mut nb = 0.0f64;
        for (i, &av) in a.iter().enumerate() {
            let j = i as i64 + lag;
            if j < 0 || j as usize >= b.len() {
                continue;
            }
            let bv = b[j as usize];
            acc += av as f64 * bv as f64;
            na += av as f64 * av as f64;
            nb += bv as f64 * bv as f64;
        }
        if na > 0.0 && nb > 0.0 {
            let c = (acc / (na * nb).sqrt()) as f32;
            if c > best.1 {
                best = (lag, c);
            }
        }
    }
    let (lag, corr) = best;
    println!("reference {} @ {} Hz", ref_path.display(), ref_rate);
    println!("best lag = {lag} env samples, correlation = {corr:.4}");
    println!("rms ours = {:.4}, reference = {:.4}", rms(&mix), rms(&ref_pcm));

    // Diff at the best lag (samples).
    let lag_s = lag * (rate / 500).max(1) as i64;
    let n = mix.len().min(ref_pcm.len());
    let mut diff = vec![0i16; n];
    for i in 0..n {
        let j = i as i64 - lag_s;
        let r = if j >= 0 && (j as usize) < ref_pcm.len() { ref_pcm[j as usize] } else { 0 };
        diff[i] = (mix[i] as i32 - r as i32).clamp(-32768, 32767) as i16;
    }
    let diff_path = out_path.with_file_name(stem_path(&out_path).to_string() + "_diff.wav");
    write_wav(&diff_path, rate, &diff);
    println!("wrote {} (rms = {:.4})", diff_path.display(), rms(&diff));
}

/// Render `frames` with one gain group kept and the rest silenced.
fn render(data: &[u8], frames: u32, keep: Option<u32>) -> Vec<i16> {
    let mut p = VgmPlayer::new(data.to_vec()).expect("player");
    if let Some(k) = keep {
        for ch in 0..6 {
            p.set_fm_gain(ch, if k == 0 { 100 } else { 0 });
        }
        p.set_adpcm_a_gain(if k == 1 { 100 } else { 0 });
        p.set_adpcm_b_gain(if k == 2 { 100 } else { 0 });
        p.set_ssg_gain(if k == 3 { 100 } else { 0 });
    }
    let mut out = vec![0i16; frames as usize * 2];
    let mut got = 0u32;
    while got < frames {
        let n = p.generate(&mut out[got as usize * 2..], frames - got);
        if n == 0 {
            break;
        }
        got += n;
    }
    out.truncate(got as usize * 2);
    out
}

fn rms(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let sum: f64 = pcm.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum();
    (sum / pcm.len() as f64).sqrt() as f32
}

fn stem_path(out: &PathBuf) -> String {
    out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "mix".into())
}

fn write_wav(path: &PathBuf, rate: u32, pcm: &[i16]) {
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + pcm.len() as u32 * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(pcm.len() as u32 * 2).to_le_bytes());
    for s in pcm {
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b).expect("write wav");
}

/// Minimal 16-bit PCM WAV reader (mono or stereo, averaged to mono).
fn read_wav(path: &PathBuf) -> Option<(Vec<i16>, u32)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12;
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = pos + 8;
        let end = body + size.min(bytes.len() - body);
        if id == b"fmt " && end - body >= 16 {
            channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().ok()?);
            rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().ok()?);
            bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().ok()?);
        } else if id == b"data" {
            data = Some(&bytes[body..end]);
        }
        pos = end + (size & 1);
    }
    if bits != 16 {
        return None;
    }
    let data = data?;
    let mut pcm = Vec::with_capacity(data.len() / 4);
    let mut acc = 0i32;
    let mut n = 0;
    for chunk in data.chunks_exact(2 * channels as usize) {
        for i in 0..channels as usize {
            acc += i16::from_le_bytes(chunk[i * 2..i * 2 + 2].try_into().ok()?) as i32;
        }
        n += 1;
        if n % channels as usize == 0 {
            pcm.push((acc / channels as i32) as i16);
            acc = 0;
        }
    }
    Some((pcm, rate))
}

fn resample(pcm: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || pcm.is_empty() {
        return pcm.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let len = (pcm.len() as f64 / ratio).ceil() as usize;
    (0..len)
        .map(|i| {
            let src = i as f64 * ratio;
            let a = src.floor() as usize;
            let b = (a + 1).min(pcm.len() - 1);
            let frac = (src - a as f64) as f32;
            (pcm[a] as f32 + (pcm[b] as f32 - pcm[a] as f32) * frac).clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}