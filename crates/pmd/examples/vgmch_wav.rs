//! Render one FM channel of a VGM rip in isolation to a WAV, for A/B-ing the
//! module's per-channel output against the hardware rip at the same envelope
//! resolution as `fmch_wav`.
//!
//! Usage: cargo run -p pmd --example vgmch_wav -- \
//!     <rip.vgm> <out.wav> [seconds] [fmch 0-5]
//!
//! All FM channels except `fmch`, SSG, and ADPCM are muted, so the WAV
//! contains only that one FM part from the rip.

use std::io::Write;

fn wav_write(path: &str, samples: &[i16], rate: u32) {
    let data_len = (samples.len() * 2) as u32;
    let mut f = std::fs::File::create(path).expect("create wav");
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(data_len + 36).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    f.write_all(&2u16.to_le_bytes()).unwrap(); // stereo
    f.write_all(&rate.to_le_bytes()).unwrap();
    f.write_all(&(rate * 4).to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_len.to_le_bytes()).unwrap();
    for s in samples {
        f.write_all(&s.to_le_bytes()).unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: vgmch_wav <rip.vgm> <out.wav> [seconds] [fmch]");
        std::process::exit(2);
    }
    let secs: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(20.0);
    let fmch: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0).min(5);
    let data = std::fs::read(&args[1]).expect("read vgm");
    let mut player = opna::vgm::VgmPlayer::new(data).expect("vgm parse");

    let mut gains = [0u8; 6];
    gains[fmch] = 100;
    for (i, g) in gains.iter().enumerate() {
        player.set_fm_gain(i as u32, *g);
    }
    player.set_ssg_gain(0);
    player.set_adpcm_a_gain(0);
    player.set_adpcm_b_gain(0);

    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];
    let mut acc = 0usize;
    let chunk = (rate as usize) / 20; // 50 ms, same as pipeline_trace's rip loop
    while acc < total && !player.done() {
        let n = chunk.min(total - acc);
        let written = player.generate(&mut buf[acc * 2..(acc + n) * 2], n as u32);
        acc += written as usize;
        if written == 0 {
            break;
        }
    }
    wav_write(&args[2], &buf[..acc * 2], rate);
    println!("wrote {} ({:.2}s, FM ch {})", args[2], acc as f64 / rate as f64, fmch);
}
