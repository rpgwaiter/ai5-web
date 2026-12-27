//! Render one M86 module's FM channel in isolation to a WAV, for
//! diagnosing per-channel artifacts.
//!
//! Usage: cargo run -p pmd --example fmch_wav -- \
//!     <module.m86> <kit.bin> <out.wav> [seconds] [fmch 0-5]
//!
//! All FM channels except `fmch`, SSG, and ADPCM are muted, so the WAV
//! contains only that one FM part.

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
    if args.len() < 4 {
        eprintln!("usage: fmch_wav <module> <kit> <out.wav> [seconds] [fmch]");
        std::process::exit(2);
    }
    let secs: f64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(20.0);
    let fmch: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(0).min(5);
    let data = std::fs::read(&args[1]).expect("read module");
    let kit = std::fs::read(&args[2]).unwrap_or_default();

    let mut driver = pmd::Driver::load(&data).expect("module load");
    driver.trace_freq = true;
    let mut chip = opna::Opna::new();
    if !kit.is_empty() {
        let n = kit.len().min(chip.sample_memory_mut().len());
        chip.sample_memory_mut()[..n].copy_from_slice(&kit[..n]);
    }
    let mut gains = [0u8; 6];
    gains[fmch] = 100;
    for (i, g) in gains.iter().enumerate() {
        chip.set_fm_gain(i, *g);
    }
    chip.set_ssg_gain(0);
    chip.set_adpcm_a_gain(0);

    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];
    let mut acc = 0usize;
    while acc < total {
        let next = driver.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        driver.render(&mut chip, chunk as u32, rate);
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        acc += chunk;
    }
    wav_write(&args[3], &buf, rate);
    println!("wrote {} ({:.1}s, FM ch {})", args[3], secs, fmch);
    println!("--- fnum writes for part {} ---", fmch);
    for (t, pi, f) in driver.freq_trace.iter().filter(|e| e.1 as usize == fmch) {
        println!("{t:8.4}  fnum {f}  (blk {}, f10 {})", f >> 11, f & 0x7ff);
    }
}
