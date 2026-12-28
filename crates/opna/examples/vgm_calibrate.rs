//! Calibrate per-rip loudness against the known-good recordings.
//!
//! Usage: vgm_calibrate [--map MAP.json] [--out OUT.json] [--seconds N]
//!
//! For every entry in the vgm map (game track name -> rip), render our OPNA
//! mix and the reference WAV over the same window, take the RMS ratio, clamp
//! it to 0.5..=4 and write `<NAME>: gain` to OUT.json (frontend/vgm-gains.json).
//! The page applies the gain after `mixer_music_load`, so rips land at the
//! level the game's own audio presents instead of raw chip scale.

use std::collections::BTreeMap;
use std::path::PathBuf;

use opna::vgm::VgmPlayer;

/// Pull `"key": "value"` pairs out of a flat JSON object (no serde: opna
/// stays dependency-free so it keeps building for wasm32).
fn parse_flat_json(txt: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let b = txt.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let key_start = i + 1;
        let Some(key_end) = txt[key_start..].find('"').map(|o| key_start + o) else {
            break;
        };
        let key = txt[key_start..key_end].to_string();
        let mut j = key_end + 1;
        while j < b.len() && b[j] != b':' && b[j] != b'"' {
            j += 1;
        }
        if j >= b.len() || b[j] != b':' {
            i = key_end + 1;
            continue;
        }
        j += 1;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= b.len() || b[j] != b'"' {
            break;
        }
        let vs = j + 1;
        let Some(rel) = txt[vs..].find('"') else { break };
        let ve = vs + rel;
        out.insert(key, txt[vs..ve].to_string());
        i = ve + 1;
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut map_path = PathBuf::from("frontend/vgm-map.json");
    let mut out_path = PathBuf::from("frontend/vgm-gains.json");
    let mut seconds = 60u32;
    // The real drum kit, loaded into the chip before each render so the
    // calibration measures the same percussion level the module playback uses.
    let mut kit_path = PathBuf::from("Games/YUNO-pc98/hoot/kit.bin");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--map" => {
                i += 1;
                map_path = PathBuf::from(&args[i]);
            }
            "--out" => {
                i += 1;
                out_path = PathBuf::from(&args[i]);
            }
            "--seconds" => {
                i += 1;
                seconds = args[i].parse().unwrap_or(60);
            }
            "--kit" => {
                i += 1;
                kit_path = PathBuf::from(&args[i]);
            }
            _ => {}
        }
        i += 1;
    }
    let kit = std::fs::read(&kit_path).unwrap_or_else(|e| {
        panic!(
            "read drum kit {}: {e} — calibration must use the real kit.bin, \
             not the synthetic stand-in, or the gains come out too low",
            kit_path.display()
        )
    });

    let map_txt = std::fs::read_to_string(&map_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", map_path.display()));
    let map = parse_flat_json(&map_txt);

    let mut out: BTreeMap<String, f32> = BTreeMap::new();
    let mut missing = 0;
    for (name, file) in &map {
        let wav = format!("audio/music/{}.WAV", name.trim_end_matches(".WAV"));
        let Some((ref_pcm, _)) = read_wav(PathBuf::from(&wav).as_path()) else {
            missing += 1;
            continue;
        };
        let vgm_path = PathBuf::from("vgm").join(file);
        let Some(data) = std::fs::read(&vgm_path).ok() else {
            missing += 1;
            continue;
        };
        let frames = seconds * 44_100;
        let ours = render_rms(&data, frames, Some(&kit));
        let ref_rms = rms(&ref_pcm[..ref_pcm.len().min(frames as usize)]);
        let gain = if ours > 1e-6 { (ref_rms / ours).clamp(0.5, 4.0) } else { 1.0 };
        out.insert(name.clone(), (gain * 10.0).round() / 10.0);
        println!(
            "{name}: ours={ours:.4} ref={ref_rms:.4} gain={:.1}",
            out[name]
        );
    }
    println!("missing references: {missing}");

    let mut txt = String::from("{\n");
    let entries: Vec<String> = out.iter().map(|(k, v)| format!("  \"{k}\": {v}")).collect();
    for (i, e) in entries.iter().enumerate() {
        txt.push_str(e);
        if i + 1 < entries.len() {
            txt.push(',');
        }
        txt.push('\n');
    }
    txt.push_str("}\n");
    std::fs::write(&out_path, txt).expect("write gains");
    println!("wrote {} ({} tracks)", out_path.display(), out.len());
}

/// Render `frames` of the rip and return the RMS in 0..=1 scale. When `kit`
/// is provided it is loaded into the chip's ADPCM-A sample memory before
/// rendering, replacing the synthetic stand-in kit that `Opna::reset` installs.
/// This matters: the stand-in renders percussion ~3x louder than the real
/// kit.bin samples, so calibrating against it under-states the gain the real
/// module playback (which always loads kit.bin) needs.
fn render_rms(data: &[u8], frames: u32, kit: Option<&[u8]>) -> f32 {
    let Ok(p) = VgmPlayer::new(data.to_vec()) else {
        return 0.0;
    };
    let mut p = p;
    if let Some(k) = kit {
        let mem = p.chip_mut().sample_memory_mut();
        let n = k.len().min(mem.len());
        mem[..n].copy_from_slice(&k[..n]);
    }
    let mut buf = vec![0i16; frames as usize * 2];
    let mut got = 0u32;
    while got < frames {
        let n = p.generate(&mut buf[got as usize * 2..], frames - got);
        if n == 0 {
            break;
        }
        got += n;
    }
    rms(&buf[..got as usize * 2])
}

fn rms(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let sum: f64 = pcm.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum();
    (sum / pcm.len() as f64).sqrt() as f32
}

/// Minimal 16-bit PCM WAV reader (mono or stereo, averaged to mono).
fn read_wav(path: &std::path::Path) -> Option<(Vec<i16>, u32)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12;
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
    let frame = 2 * channels as usize;
    let mut pcm = Vec::with_capacity(data.len() / frame);
    for chunk in data.chunks_exact(frame) {
        let mut acc = 0i32;
        for i in 0..channels as usize {
            acc += i16::from_le_bytes(chunk[i * 2..i * 2 + 2].try_into().ok()?) as i32;
        }
        pcm.push((acc / channels as i32) as i16);
    }
    Some((pcm, 0))
}