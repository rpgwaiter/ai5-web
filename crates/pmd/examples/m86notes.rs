//! TEMP diagnostic: dump per-part note events for an M86 module.
//! usage: m86notes <module.m86> <secs> [part]
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).expect("read module");
    let secs: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(20.0);
    let only: Option<u8> = args.get(3).and_then(|s| s.parse().ok());
    let mut d = pmd::Driver::load(&data).expect("load");
    d.trace_events = true;
    let mut chip = opna::Opna::new();
    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut acc = 0usize;
    let mut buf = vec![0i16; rate as usize * 2];
    while acc < total {
        let n = (rate / 10) as usize;
        let next = d.samples_until_next_tick(rate) as usize;
        let chunk = next.min(n.min(total - acc)).max(1);
        d.render(&mut chip, chunk as u32, rate);
        chip.generate(&mut buf[..chunk * 2], chunk as u32);
        acc += chunk;
    }
    let names = ["FM1", "FM2", "FM3", "FM4", "FM5", "FM6", "SSG1", "SSG2", "SSG3"];
    let mut fw = std::fs::File::create(format!("{}.notes.txt", args[1])).unwrap();
    for (t, p, kind, a, b) in &d.event_trace {
        if let Some(o) = only {
            if *p != o {
                continue;
            }
        }
        let name = if *p == 9 { "RHY" } else { names[*p as usize] };
        let s = match *kind {
            2 => format!("NOTE  note={:#04x} len={}", *a, *b),
            3 => format!("REST          len={}", *b),
            4 => format!("LOOP  -> {:#06x}", ((*b as u16) << 8) | *a as u16),
            5 => "END".to_string(),
            6 => format!("tie   flags={:#x} note={:#x}", *a, *b),
            7 => format!("tone  {}", *a),
            8 => format!("DRUM  mask={:#04x} len={}", *a, *b),
            _ => format!("kind={kind} a={a} b={b}"),
        };
        writeln!(fw, "t={t:12.1} {name:4} {s}").unwrap();
    }
    let mut count = [0usize; 10];
    for (_, p, kind, _, _) in &d.event_trace {
        if *kind == 2 || *kind == 3 || *kind == 8 {
            count[*p as usize] += 1;
        }
    }
    eprintln!("stopped={} loops={} tempo={}", d.stopped(), d.loop_count(), d.tempo());
    for i in 0..10 {
        let nm = if i == 9 { "RHY" } else { names[i] };
        eprintln!("  {nm}: {} events", count[i]);
    }
    eprintln!("wrote {}.notes.txt ({} events)", args[1], d.event_trace.len());
}