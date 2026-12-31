//! Dump a module's hardware-passthrough bytecode without a browser.
//!
//! Runs the exact capture path the M86 worker uses (M86PlayerWasm +
//! hw_encode) natively: render the whole track in the same chunk sizes the
//! page's capture race uses, drain hw_poll() after every generate, and write
//! the concatenated bytecode to a file. The output can then be decoded
//! offline (wait distribution, write spacing) or streamed to the device with
//! the CLI streamer — no WebSerial, no page, no guessing.
//!
//! usage: cargo run -p yuno-web --release --example hw_dump -- \
//!        <module.m86> <kit.bin> <out.bin> [frames_per_chunk=4096]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: hw_dump <module.m86> <kit.bin> <out.bin> [frames_per_chunk=4096]");
        std::process::exit(2);
    }
    let m86 = std::fs::read(&args[1]).unwrap_or_else(|e| panic!("read {}: {}", args[1], e));
    let kit = std::fs::read(&args[2]).unwrap_or_default();
    let chunk: usize = args
        .get(4)
        .and_then(|s| s.parse().ok())
        .unwrap_or(4096);

    let mut player = yuno_web::M86PlayerWasm::new();
    player.load(&m86, &kit).unwrap_or_else(|e| panic!("load: {}", e));
    player.set_hw_capture(true);

    let mut out: Vec<u8> = Vec::new();
    let mut chunks = 0u64;
    while !player.done() && chunks < 200_000 {
        player.generate(chunk);
        out.extend_from_slice(&player.hw_poll());
        chunks += 1;
    }
    std::fs::write(&args[3], &out).unwrap_or_else(|e| panic!("write {}: {}", args[3], e));
    eprintln!(
        "dumped {} bytes from {} chunks ({} frames, rate {} Hz)",
        out.len(),
        chunks,
        chunks as u64 * chunk as u64,
        player.rate()
    );
}