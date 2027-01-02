//! Render every EFFECT.DAT entry to WAV (silence-trimmed duration report).
//! Usage: cargo run -p pmd --example sfx_render -- <dir-with-E*.M86> <outdir> [secs]

use opna::Opna;
use std::io::Write;

fn wav_write(path: &str, samples: &[i16], rate: u32) {
    let data_len = (samples.len() * 2) as u32;
    let mut f = std::fs::File::create(path).expect("create wav");
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(data_len + 36).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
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
    let dir = std::env::args().nth(1).expect("usage: sfx_render <dir> <outdir> [secs]");
    let out = std::env::args().nth(2).expect("outdir");
    let secs: f64 = std::env::args().nth(3).and_then(|s| s.parse().ok()).unwrap_or(12.0);
    std::fs::create_dir_all(&out).expect("mkdir");
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|x| x == "M86").unwrap_or(false))
        .collect();
    names.sort();
    let rate = 22050u32;
    let total = (rate as f64 * secs) as usize;
    for path in &names {
        let data = std::fs::read(path).expect("read");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let stem = name.trim_end_matches(".M86");
        let mut driver = pmd::Driver::load(&data).expect("load");
        let mut chip = Opna::new();
        let mut buf = vec![0i16; total * 2];
        let mut acc = 0usize;
        while acc < total {
            if !driver.playing() {
                break;
            }
            let next = driver.samples_until_next_tick(rate) as usize;
            let chunk = next.min(total - acc).max(1);
            driver.render(&mut chip, chunk as u32, rate);
            chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
            acc += chunk;
        }
        // trim trailing silence (threshold 64) to find the audible end
        let mut end = acc;
        while end > 0 {
            let frame = &buf[(end - 1) * 2..end * 2];
            if frame.iter().map(|s| s.abs()).max().unwrap_or(0) > 64 {
                break;
            }
            end -= 1;
        }
        // also add a short reverb tail: keep 0.3 s after last loud frame
        let mut tail_end = end;
        let keep = (rate * 3 / 10) as usize;
        let scan_from = end.saturating_sub(0);
        let _ = scan_from;
        tail_end = (end + keep).min(acc);
        wav_write(&format!("{out}/{stem}.wav"), &buf[..tail_end * 2], rate);
        println!(
            "{stem}: audible={:.3}s rendered={:.3}s",
            end as f64 / rate as f64,
            acc as f64 / rate as f64
        );
    }
}