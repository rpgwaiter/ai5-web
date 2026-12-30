//! FM channel envelope-transition debugger for the M86 -> OPNA path.
//!
//! Renders an M86 module and logs, on one interleaved time axis, (a) every FM
//! key (0x28) write the driver issues and (b) every change to the envelope /
//! key state of one FM channel's operators. This answers "did the envelope
//! re-attack, and what write caused it" directly, without having to align two
//! separately-produced logs by hand.
//!
//! Usage:
//!   cargo run -p pmd --example fm3_debug -- <module.m86> <kit.bin> [secs] [fmch]

/// One FM operator's state: (env_attenuation, env_state, key_state, keyon_live).
type OpState = [(u16, u32, u8, u8); 4];

fn env_state_name(s: u32) -> &'static str {
    match s {
        1 => "ATK",
        2 => "DEC",
        3 => "SUS",
        4 => "REL",
        _ => "?",
    }
}

/// Decode an OPNA key-control (0x28) byte into (chip channel, operator mask).
fn decode_key(data: u8) -> (u8, u8) {
    let mut ch = data & 0x03;
    if data & 0x04 != 0 {
        ch += 3;
    }
    let opmask = (data >> 4) & 0x0f;
    (ch, opmask)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: fm3_debug <module.m86> <kit.bin> [secs] [fmch]");
        std::process::exit(2);
    }
    let module = &args[1];
    let kit = &args[2];
    let secs: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(3.0);
    let fmch: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(2).min(5);

    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];

    let data = std::fs::read(module).expect("read module");
    let mut driver = pmd::Driver::load(&data).expect("module load");
    let mut chip = opna::Opna::new();
    let kit_data = std::fs::read(kit).unwrap_or_default();
    if !kit_data.is_empty() {
        let n = kit_data.len().min(chip.sample_memory_mut().len());
        chip.sample_memory_mut()[..n].copy_from_slice(&kit_data[..n]);
    }
    chip.set_trace_writes(true);

    // Interleaved event list: (time_secs, sort_key, text).
    let mut events: Vec<(f64, u64, String)> = Vec::new();
    let mut prev: OpState = chip.fm_channel_debug(fmch);

    let mut acc = 0usize;
    while acc < total {
        let next = driver.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        driver.render(&mut chip, chunk as u32, rate);
        acc += chunk;

        // Sample operator state; record any change to op0 (the carrier of
        // interest for these parts) and note the key state of all four.
        let st = chip.fm_channel_debug(fmch);
        let t = acc as f64 / rate as f64;
        for i in 0..4 {
            if st[i] != prev[i] {
                let (att, es, ks, kl) = st[i];
                events.push((
                    t,
                    1,
                    format!(
                        "op{i}: att={att:4} {} key={ks} live={kl}",
                        env_state_name(es)
                    ),
                ));
            }
        }
        prev = st;
    }

    // Write log: surface every 0x28 key write (all channels) with its time.
    let writes = chip.take_write_log();
    for (nat, addr, data) in &writes {
        if *addr == 0x28 {
            let (ch, opmask) = decode_key(*data);
            let t = *nat as f64 / 998_400.0;
            let kind = if opmask & 1 != 0 { "KEY-ON " } else { "KEY-OFF" };
            let mark = if ch as usize == fmch { " <<<" } else { "" };
            events.push((
                t,
                0,
                format!("write 0x28={data:#04x} ch={ch} mask={opmask:#04x} {kind}{mark}"),
            ));
        }
    }

    events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    println!("=== FM ch{fmch} transitions + all 0x28 writes, interleaved ===");
    for (t, _, text) in &events {
        println!("t={t:7.4}  {text}");
    }
}
