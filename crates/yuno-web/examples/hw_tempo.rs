//! Bounded hardware-capture tempo check: render exactly N seconds of a module
//! through the real capture path (M86PlayerWasm + hw_encode, same chunk sizes
//! as the page's race) and compare the bytecode's implied device time against
//! wall time. A systematic encoder/capture tempo error shows up as the ratio
//! dev_seconds / wall_seconds drifting from 1.0.
//!
//! usage: cargo run -p yuno-web --release --example hw_tempo -- \
//!        <module.m86> <kit.bin> [secs=60]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: hw_tempo <module.m86> <kit.bin> [secs=60]");
        std::process::exit(2);
    }
    let m86 = std::fs::read(&args[1]).unwrap_or_else(|e| panic!("read {}: {}", args[1], e));
    let kit = std::fs::read(&args[2]).unwrap_or_default();
    let secs: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(60.0);

    let mut player = yuno_web::M86PlayerWasm::new();
    player.load(&m86, &kit).unwrap_or_else(|e| panic!("load: {}", e));
    player.set_hw_capture(true);

    let rate = player.rate() as usize;
    let total_frames = (secs * rate as f64) as usize;
    let mut bc: Vec<u8> = Vec::new();
    let mut done = 0usize;
    while done < total_frames {
        let chunk = 4096.min(total_frames - done);
        player.generate(chunk);
        bc.extend_from_slice(&player.hw_poll());
        done += chunk;
    }

    // Walk the bytecode: 0x56/0x57/0x61 are all 3 bytes; 0x61's LE16 is a
    // wait in device samples. The span from the first write to the last is
    // the bytecode's implied musical time.
    let mut pos = 0u64;
    let mut first = None;
    let mut last = 0u64;
    let mut writes = 0u64;
    let mut waits = 0u64;
    let mut wait_sum = 0u64;
    let mut i = 0usize;
    while i + 3 <= bc.len() {
        match bc[i] {
            0x56 | 0x57 => {
                if first.is_none() {
                    first = Some(pos);
                }
                last = pos;
                writes += 1;
                i += 3;
            }
            0x61 => {
                let w = u64::from(bc[i + 1]) | (u64::from(bc[i + 2]) << 8);
                pos += w;
                wait_sum += w;
                waits += 1;
                i += 3;
            }
            op => panic!("bad opcode {op:#x} at {i}"),
        }
    }
    let base = first.unwrap_or(0);
    let span = last - base; // device samples between first and last write
    let span_secs = span as f64 / rate as f64;
    let wall = total_frames as f64 / rate as f64;
    println!(
        "{}: {} writes, {} waits, {} KB bytecode",
        args[1], writes, waits, bc.len() / 1024
    );
    println!(
        "  bytecode span {:>8.3} s  vs rendered wall {:>8.3} s  -> ratio {:.4}",
        span_secs,
        wall,
        span_secs / wall
    );
    println!(
        "  (edge effects: first write lands one tick in, last write up to one tick before the end — expect ratio slightly < 1 by a few ms)"
    );
}
