//! Validate every EFFECT.DAT entry as a PLAY6/M86 mini-module: load, render,
//! report per-part note counts and output peak.
//!
//! Usage: cargo run -p pmd --example sfx_validate -- <dir-with-E*.M86> [secs]

use opna::Opna;

fn main() {
    let dir = std::env::args().nth(1).expect("usage: sfx_validate <dir> [secs]");
    let secs: f64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(4.0);
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|x| x == "M86").unwrap_or(false))
        .collect();
    names.sort();
    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut ok = 0;
    let mut fail = 0;
    let mut silent = Vec::new();
    for path in &names {
        let data = std::fs::read(path).expect("read");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut driver = match pmd::Driver::load(&data) {
            Ok(d) => d,
            Err(e) => {
                println!("{name}: LOAD FAIL: {e}");
                fail += 1;
                continue;
            }
        };
        let (ver, bar, flags, ssg) = {
            let h = driver.header();
            (h.version, h.bar, h.flags, h.ssgtoneptr)
        };
        let mut chip = Opna::new();
        let mut buf = vec![0i16; total * 2];
        let mut acc = 0usize;
        let mut peak: i32 = 0;
        while acc < total {
            if !driver.playing() {
                break;
            }
            let next = driver.samples_until_next_tick(rate) as usize;
            let chunk = next.min(total - acc).max(1);
            driver.render(&mut chip, chunk as u32, rate);
            chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
            let pk = buf[acc * 2..(acc + chunk) * 2]
                .iter()
                .map(|s| s.abs())
                .max()
                .unwrap_or(0) as i32;
            peak = peak.max(pk);
            acc += chunk;
        }
        let notes_sum: u32 = driver.notes.iter().sum();
        println!(
            "{name}: ver={ver} bar={bar} flags={flags:#04x} ssg={ssg:#06x} notes={notes_sum} per-part={:?} drums={} peak={peak} secs={:.3} stopped={}",
            driver.notes,
            driver.drum_keys,
            acc as f64 / rate as f64,
            driver.stopped()
        );
        if peak == 0 {
            silent.push(name);
        }
        ok += 1;
    }
    println!("\nloaded {ok}, failed {fail}");
    if !silent.is_empty() {
        println!("SILENT: {silent:?}");
    }
}