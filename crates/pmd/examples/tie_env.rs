//! Measure FM envelope state at tied-continuation note events, to characterize
//! when the hardware re-keys vs continues legato.
//!
//! Usage: cargo run -p pmd --example tie_env -- <module.m86> [seconds]
//!
//! For every note parsed as a tie continuation (tie_cont) with a pitch change,
//! prints the part's current tone and the chip channel's per-operator envelope
//! state (attenuation, ADSR state, key) at the decision point.

/// FM engine clock; event times are FM-engine clock counts.
const FM_RATE: f64 = 7_987_200.0 / 144.0;

fn state_name(s: u32) -> &'static str {
    match s {
        1 => "ATK",
        2 => "DEC",
        3 => "SUS",
        4 => "REL",
        _ => "?",
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: tie_env <module.m86> [seconds]");
        std::process::exit(2);
    }
    let secs: f64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(30.0);
    let data = std::fs::read(&args[1]).expect("read module");
    let mut d = pmd::Driver::load(&data).expect("module load");
    d.trace_events = true;
    let mut chip = opna::Opna::new();
    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];
    let mut acc = 0usize;
    let mut last_ev = 0usize;
    while acc < total {
        let next = d.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        d.render(&mut chip, chunk as u32, rate);
        // Process tie-decision events appended by this render. The kind-7
        // (tone) record immediately follows its kind-6 record.
        while last_ev < d.event_trace.len() {
            let (t, p, kind, a, b) = d.event_trace[last_ev];
            last_ev += 1;
            if kind != 6 || p >= 6 {
                continue;
            }
            let tied = a & 1 != 0;
            let pitch = a & 2 != 0;
            if !(tied && pitch) {
                continue;
            }
            let tone = if last_ev < d.event_trace.len() && d.event_trace[last_ev].2 == 7 {
                d.event_trace[last_ev].3
            } else {
                0xff
            };
            let dbg = chip.fm_channel_debug(p as usize);
            let ops: Vec<String> = dbg
                .iter()
                .map(|(att, es, ks, _)| format!("{}:{}/k{}", att, state_name(*es), ks))
                .collect();
            println!(
                "t={:.4} part={} note={} tone={} | {}",
                t / FM_RATE,
                p,
                b,
                tone,
                ops.join(" ")
            );
        }
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        acc += chunk;
    }
}