//! Dump the raw hardware-capture bytecode a module produces through the real
//! capture path (M86PlayerWasm + hw_encode), for device-side analysis.
//!
//! Usage: cargo run -p yuno-web --release --example hw_dump -- \
//!        <module.m86> <kit.bin> <out.bin> [secs=60]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: hw_dump <module.m86> <kit.bin> <out.bin> [secs=60]");
        std::process::exit(2);
    }
    let m86 = std::fs::read(&args[1]).unwrap_or_else(|e| panic!("read {}: {}", args[1], e));
    let kit = std::fs::read(&args[2]).unwrap_or_default();
    let secs: f64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(60.0);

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
    std::fs::write(&args[3], &bc).expect("write bytecode");
    println!("{}: {} writes+waits, {} KB -> {}", args[1], bc.len() / 3, bc.len() / 1024, args[3]);
    let _ = rate;
}