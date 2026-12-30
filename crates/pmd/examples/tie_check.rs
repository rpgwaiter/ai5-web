//! Dump tie-continuation note decisions for comparison against hardware rips.
//!
//! Usage: cargo run -p pmd --example tie_check -- <module.m86> [seconds]
//!
//! Renders the module (no audio output) and prints every note event with its
//! tie state and the part's current tone:
//!   t=<secs> part=<p> tied=<0|1> pitchchg=<0|1> slur=<0|1> note=<n> tone=<t>
//!
//! `tied=1` means the note was parsed as a tie continuation (tie_cont). Pair
//! with a rip's key-ons (`pipeline_trace <rip.vgm>` writes `*.writes.txt`) to
//! see whether the hardware re-keyed each tied note.

/// FM engine clock; event times are FM-engine clock counts.
const FM_RATE: f64 = 7_987_200.0 / 144.0;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: tie_check <module.m86> [seconds]");
        std::process::exit(2);
    }
    let secs: f64 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(180.0);
    let data = std::fs::read(&args[1]).expect("read module");
    let mut d = pmd::Driver::load(&data).expect("module load");
    d.trace_events = true;
    let mut chip = opna::Opna::new();
    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut pos = 0usize;
    while pos < total {
        let n = 4410.min(total - pos);
        d.render(&mut chip, n as u32, rate);
        pos += n;
    }
    let ev = &d.event_trace;
    for i in 0..ev.len() {
        let (t, p, kind, a, b) = ev[i];
        if kind != 6 {
            continue;
        }
        let tone = if i + 1 < ev.len() && ev[i + 1].2 == 7 {
            ev[i + 1].3
        } else {
            0xff
        };
        println!(
            "t={:.4} part={} tied={} pitchchg={} slur={} note={} tone={}",
            t / FM_RATE,
            p,
            a & 1,
            (a >> 1) & 1,
            (a >> 2) & 1,
            b,
            tone
        );
    }
}