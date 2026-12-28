//! A/B the ADPCM-A drum level of a VGM rip with and without the real drum
//! kit (kit.bin) loaded. The chip's reset installs a synthetic stand-in kit
//! (`load_drum_kit`); real module playback overwrites it with kit.bin. This
//! tool shows how much the stand-in inflates (or not) the drum level, which is
//! what the loudness calibration has to account for.
//!
//! Usage: vgm_kit_ab <track.vgm> <kit.bin> [--secs N]

use opna::vgm::VgmPlayer;
use std::path::PathBuf;

fn render_adpcm_rms(data: &[u8], frames: u32, kit: Option<&[u8]>) -> (f64, f64) {
    let mut p = VgmPlayer::new(data.to_vec()).expect("player");
    if let Some(k) = kit {
        let mem = p.chip_mut().sample_memory_mut();
        let n = k.len().min(mem.len());
        mem[..n].copy_from_slice(&k[..n]);
    }
    // mute everything but ADPCM-A so we measure the drums alone
    for ch in 0..6 {
        p.set_fm_gain(ch, 0);
    }
    p.set_ssg_gain(0);
    p.set_adpcm_b_gain(0);
    p.set_adpcm_a_gain(100);
    let mut out = vec![0i16; frames as usize * 2];
    let mut got = 0u32;
    while got < frames {
        let n = p.generate(&mut out[got as usize * 2..], frames - got);
        if n == 0 {
            break;
        }
        got += n;
    }
    let pcm = &out[..got as usize * 2];
    let mean_sq = pcm.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / pcm.len().max(1) as f64;
    let peak = pcm.iter().map(|&s| (s as i64).abs()).max().unwrap_or(0) as f64;
    (mean_sq.sqrt(), peak)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut vgm_path: Option<PathBuf> = None;
    let mut kit_path: Option<PathBuf> = None;
    let mut secs: f64 = 60.0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--secs" => {
                i += 1;
                secs = args[i].parse().unwrap_or(60.0);
            }
            other => {
                let p = PathBuf::from(other);
                if other.ends_with(".vgm") {
                    vgm_path = Some(p);
                } else {
                    kit_path = Some(p);
                }
            }
        }
        i += 1;
    }
    let vgm_path = vgm_path.expect("usage: vgm_kit_ab <track.vgm> <kit.bin> [--secs N]");
    let kit_path = kit_path.expect("usage: vgm_kit_ab <track.vgm> <kit.bin> [--secs N]");
    let data = std::fs::read(&vgm_path).expect("read vgm");
    let kit = std::fs::read(&kit_path).expect("read kit");
    let header = opna::vgm::VgmHeader::parse(&data).expect("parse");
    let rate = if header.rate == 0 { 44100 } else { header.rate };
    let frames = (rate as f64 * secs) as u32;

    let (syn_rms, syn_peak) = render_adpcm_rms(&data, frames, None);
    let (kit_rms, kit_peak) = render_adpcm_rms(&data, frames, Some(&kit));
    println!("ADPCM-A stem, {} s window:", secs);
    println!("  synthetic stand-in kit: rms={:.1} peak={:.0}", syn_rms, syn_peak);
    println!("  real kit.bin:           rms={:.1} peak={:.0}", kit_rms, kit_peak);
    if kit_rms > 0.0 {
        println!("  stand-in/real rms ratio: {:.2}x", syn_rms / kit_rms);
    }
}