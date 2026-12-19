//! Dev tool: synthesize a VGM to a WAV file for offline analysis.
//!
//! Usage: `cargo run -p opna --example dump_wav -- <file.vgm> <out.wav> [seconds]`

use opna::vgm::VgmPlayer;

fn main() {
    let mut args = std::env::args().skip(1);
    let vgm_path = args.next().expect("usage: dump_wav <file.vgm> <out.wav> [seconds]");
    let out_path = args.next().expect("out.wav missing");
    let seconds: u32 = args.next().map(|s| s.parse().unwrap_or(30)).unwrap_or(30);

    let bytes = std::fs::read(&vgm_path).unwrap_or_else(|e| {
        eprintln!("cannot read {vgm_path}: {e}");
        std::process::exit(1);
    });
    let mut player = VgmPlayer::new(bytes).unwrap_or_else(|e| {
        eprintln!("cannot parse: {e:?}");
        std::process::exit(1);
    });

    let rate = 44_100u32;
    let total = seconds * rate;
    let mut pcm: Vec<i16> = Vec::with_capacity((total * 2) as usize);
    let mut buf = vec![0i16; 4096 * 2];
    let mut produced = 0u32;
    while produced < total {
        let want = (total - produced).min(4096);
        let n = player.generate(&mut buf, want);
        if n == 0 {
            break; // end of stream
        }
        pcm.extend_from_slice(&buf[..n as usize * 2]);
        produced += n;
    }

    // Minimal PCM WAV writer (no deps). Sizes are in bytes.
    let mut wav: Vec<u8> = Vec::new();
    let data_bytes = (pcm.len() * 2) as u32;
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 4).to_le_bytes()); // byte rate
    wav.extend_from_slice(&4u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in &pcm {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(&out_path, &wav).unwrap_or_else(|e| {
        eprintln!("cannot write {out_path}: {e}");
        std::process::exit(1);
    });
    eprintln!("wrote {} ({} frames)", out_path, pcm.len() / 2);
}