//! Debug helper: render one FM channel of an M86 module and dump the chip's
//! FM operator state (envelope/key) plus a recent peak over time, to
//! diagnose per-channel silence. Not a deliverable tool.
//!
//! Usage: cargo run -p pmd --example fmch_debug -- <module.m86> <kit.bin> [seconds] [fmch]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: fmch_debug <module.m86> <kit.bin> [seconds] [fmch]");
        std::process::exit(2);
    }
    let secs: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(3.0);
    let fmch: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(1).min(5);
    let data = std::fs::read(&args[1]).expect("read module");
    let kit = std::fs::read(&args[2]).unwrap_or_default();

    let mut driver = pmd::Driver::load(&data).expect("module load");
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
    let mut next_dump = 0.0f64;
    while acc < total {
        let next = driver.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        driver.render(&mut chip, chunk as u32, rate);
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        acc += chunk;
        let t = acc as f64 / rate as f64;
        if t >= next_dump {
            next_dump += 0.05;
            let start = acc.saturating_sub(rate as usize / 20);
            let peak = buf[start * 2..acc * 2].iter().map(|s| s.abs()).max().unwrap_or(0);
            println!(
                "t={t:.3}s peak={peak:5} ch{fmch} ops={:?}",
                chip.fm_channel_debug(fmch)
            );
        }
    }
}