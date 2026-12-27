//! Dump a part's stream reads in a time window: strace <module> <part> <t0> <t1>
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).expect("read module");
    let part: u8 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let t0: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let t1: f64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(12.0);
    let mut d = pmd::Driver::load(&data).unwrap();
    d.trace_stream = true;
    let mut chip = opna::Opna::new();
    let rate = 44100u32;
    const FM_RATE: f64 = 7_987_200.0 / 144.0;
    let mut pos = 0usize;
    let total = (rate as f64 * t1) as usize;
    while pos < total {
        let n = 4410.min(total - pos);
        d.render(&mut chip, n as u32, rate);
        let mut buf = vec![0i16; n * 2];
        chip.generate(&mut buf, n as u32);
        pos += n;
    }
    for (t, p, pc, b) in &d.stream_trace {
        let ts = t / FM_RATE;
        if *p == part && ts >= t0 && ts <= t1 {
            println!("  t={:.4} pc=0x{:04x} byte=0x{:02x}", ts, pc, b);
        }
    }
}
