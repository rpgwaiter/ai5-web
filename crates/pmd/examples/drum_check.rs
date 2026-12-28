//! Diagnostic: render each ADPCM-A drum in isolation (kit.bin loaded, FM/SSG
//! muted) and report the non-silent duration, RMS, and peak. Compare the
//! durations against the source kit WAV lengths to check the drum playback
//! rate / truncation.
//! Usage: drum_check <kit.bin> [seconds]

use opna::Opna;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let kit_path = args
        .get(1)
        .map(|s| s.as_str())
        .unwrap_or("Games/YUNO-pc98/hoot/kit.bin");
    let secs: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.6);
    let kit = std::fs::read(kit_path).expect("read kit");
    let rate = 44_100u32;
    let total = (rate as f64 * secs) as usize;
    let names = ["bd", "sd", "top", "hh", "tom", "rim"];
    println!("kit={kit_path} secs={secs} rate={rate}");
    for ch in 0..6 {
        let mut chip = Opna::new();
        chip.set_sample_rate(rate);
        let n = kit.len().min(chip.sample_memory_mut().len());
        chip.sample_memory_mut()[..n].copy_from_slice(&kit[..n]);
        for i in 0..6 {
            chip.set_fm_gain(i, 0);
        }
        chip.set_ssg_gain(0);
        chip.set_adpcm_a_gain(100);
        // total level 0x3f (inverts to 0) + per-drum pan L/R + instrument 0x1f (-> 0)
        chip.write(0, 0x11);
        chip.write(1, 0x3f);
        chip.write(0, (0x18 + ch as u32) as u8);
        chip.write(1, 0xc0 | 0x1f);
        // key on drum ch
        chip.write(0, 0x10);
        chip.write(1, (1u8 << ch));
        let mut buf = vec![0i16; total * 2];
        chip.generate(&mut buf, total as u32);
        let mono: Vec<i16> = buf.iter().step_by(2).copied().collect();
        let rms = (mono.iter().map(|&s| (s as i64) * (s as i64)).sum::<i64>() as f64
            / mono.len() as f64)
            .sqrt();
        let peak = mono.iter().map(|&s| s.abs()).max().unwrap_or(0);
        let mut last = 0usize;
        for (i, &s) in mono.iter().enumerate() {
            if s.abs() > 8 {
                last = i;
            }
        }
        let dur = if last > 0 {
            (last as f64 + 1.0) / rate as f64
        } else {
            0.0
        };
        println!(
            "ch{} {:3} dur={:.4}s rms={:7.1} peak={}",
            ch,
            names[ch],
            dur,
            rms,
            peak
        );
    }
}