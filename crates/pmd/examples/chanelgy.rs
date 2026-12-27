//! Per-channel energy: render a module isolating FM / SSG / ADPCM groups and
//! per-FM-channel, to spot silent ("missing") channels.
//! Usage: chanelgy <module> <kit> [seconds]
use opna::Opna;
fn rms(v: &[i16]) -> f64 {
    v.iter().map(|s| (*s as i64) * (*s as i64)).sum::<i64>() as f64 / v.len() as f64
}
fn render(module: &[u8], kit: &[u8], secs: f64, fm_gains: [u8; 6], ssg: u8, adpcm: u8) -> f64 {
    let mut d = pmd::Driver::load(module).unwrap();
    let mut chip = Opna::new();
    if !kit.is_empty() {
        let n = kit.len().min(chip.sample_memory_mut().len());
        chip.sample_memory_mut()[..n].copy_from_slice(&kit[..n]);
    }
    for (i, g) in fm_gains.iter().enumerate() { chip.set_fm_gain(i, *g); }
    chip.set_ssg_gain(ssg);
    chip.set_adpcm_a_gain(adpcm);
    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];
    let mut acc = 0usize;
    while acc < total {
        let next = d.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        d.render(&mut chip, chunk as u32, rate);
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        acc += chunk;
    }
    rms(&buf)
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let module = std::fs::read(&args[1]).expect("read");
    let kit = std::fs::read(&args[2]).unwrap_or_default();
    let secs: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(30.0);
    let full = render(&module, &kit, secs, [100; 6], 100, 100);
    println!("full mix rms: {:.1}", full);
    // FM only (ssg+adpcm off)
    let fm_only = render(&module, &kit, secs, [100; 6], 0, 0);
    println!("FM only rms:  {:.1}", fm_only);
    // SSG only
    let ssg_only = render(&module, &kit, secs, [0; 6], 100, 0);
    println!("SSG only rms: {:.1}", ssg_only);
    // ADPCM only
    let ad_only = render(&module, &kit, secs, [0; 6], 0, 100);
    println!("ADPCM only rms: {:.1}", ad_only);
    // per FM channel
    for ch in 0..6 {
        let mut g = [0u8; 6]; g[ch] = 100;
        let e = render(&module, &kit, secs, g, 0, 0);
        println!("  FM ch{} rms: {:.1}", ch, e);
    }
}
