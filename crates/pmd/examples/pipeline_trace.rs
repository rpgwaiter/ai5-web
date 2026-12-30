//! Pipeline debugger for the M86 -> OPNA audio path.
//!
//! Renders an M86 module (or a VGM rip) through the pmd driver + opna chip and
//! dumps a correlated timeline of chip register writes, per-channel FM operator
//! state, and output level. This is the tool for diagnosing per-channel
//! behaviour such as "FM2 plays one note then goes silent" or "ADPCM-A plays
//! sounds that are not in the song", and for A/B-ing our driver's register
//! pattern against a hardware rip.
//!
//! Usage:
//!   cargo run -p pmd --example pipeline_trace -- <module.m86> <kit.bin> [secs] [fmch]
//!   cargo run -p pmd --example pipeline_trace -- <rip.vgm> [secs] [fmch]
//!
//! The full register-write log is written to `<input>.writes.txt`. stdout gets
//! a focused view: FM key (0x28) and ADPCM-A (0x10-0x1f) writes, FM operator
//! state for the chosen channel, and per-window output peaks.
//!
//! Write-log timestamps are native-sample counts (divide by 998_400 for
//! seconds). Two writes sharing a timestamp landed in the same render chunk,
//! i.e. with no FM-engine clock between them — the signature of a key-off and
//! key-on that the engine never sees as a transition.
//!
//! CAVEAT — operator-state lag: the module trace renders each chunk in
//! generate→render order, so the op-state view samples the chip *after* the
//! driver has issued this chunk's writes, but those writes only reach the chip
//! at the *next* chunk's generate. The traced envelope/key state therefore
//! lags the write log by ~one chunk (one Timer B tick) and can read "held, no
//! re-attack" for a part that is in fact re-triggering (YUNO_10 FM3 looked
//! broken here but its audio matched the rip exactly). Use the op-state view
//! only to see *which* writes landed together; for envelope-timing questions
//! ("did this note re-attack / release?") render per-channel audio stems
//! instead — `fmch_wav` (module) / `vgmch_wav` (rip), which use the
//! production render→generate order and ground-truth the audio.

use std::io::Write;

/// Native engine rate; write-log timestamps are native-sample counts.
const NATIVE_RATE: u64 = 998_400;

/// One FM operator's state: (env_attenuation, env_state, key_state, keyon_live).
type OpState = [(u16, u32, u8, u8); 4];

/// Decode an OPNA key-control (0x28) byte into (chip channel, operator mask).
fn decode_key(data: u8) -> (u8, u8) {
    let mut ch = data & 0x03;
    if data & 0x04 != 0 {
        ch += 3;
    }
    let opmask = (data >> 4) & 0x0f;
    (ch, opmask)
}

fn env_state_name(s: u32) -> &'static str {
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
        eprintln!("usage: pipeline_trace <module.m86|rip.vgm> [kit.bin] [secs] [fmch]");
        std::process::exit(2);
    }
    let input = &args[1];
    let is_vgm = input.ends_with(".vgm");
    let kit_path: Option<&str> = if is_vgm {
        None
    } else {
        args.get(2).map(|s| s.as_str())
    };
    let base = if is_vgm {
        2
    } else {
        3
    };
    let secs: f64 = args
        .get(base)
        .and_then(|s| s.parse().ok())
        .unwrap_or(6.0);
    let fmch: usize = args
        .get(base + 1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .min(5);

    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];
    let mut peaks: Vec<(f64, i32)> = Vec::new(); // (seconds, peak)
    let mut ops: Vec<(f64, OpState)> = Vec::new(); // (seconds, operator state)

    // Run the renderer; it leaves the chip's write log populated.
    let writes: Vec<(u64, u32, u8)> = if is_vgm {
        run_vgm(input, &mut buf, &mut peaks, &mut ops, rate, total, fmch)
    } else {
        run_m86(
            input,
            kit_path.unwrap_or(""),
            &mut buf,
            &mut peaks,
            &mut ops,
            rate,
            total,
            fmch,
        )
    };

    // Full write log to a file.
    let writes_path = format!("{input}.writes.txt");
    let mut fw = std::fs::File::create(&writes_path).expect("create writes file");
    for (nat, addr, data) in &writes {
        writeln!(
            fw,
            "{:.6}\t0x{addr:03x}\t0x{data:02x}",
            *nat as f64 / NATIVE_RATE as f64
        )
        .expect("write log");
    }
    println!(
        "input={} secs={} fmch={} -> {} register writes -> {}",
        input,
        secs,
        fmch,
        writes.len(),
        writes_path
    );

    // Focused view: FM key (0x28) writes, grouped so same-chunk pairs are obvious.
    println!("\n=== FM key writes (reg 0x28) ===");
    let mut last_ch_key: Option<(u8, u64)> = None;
    for (nat, addr, data) in &writes {
        if *addr == 0x28 {
            let (ch, opmask) = decode_key(*data);
            let t = *nat as f64 / NATIVE_RATE as f64;
            let kind = if opmask & 1 != 0 {
                "KEY-ON "
            } else {
                "KEY-OFF"
            };
            // Flag a key write that landed in the same render chunk as the
            // previous write to that channel: the engine never sees an
            // intermediate key state, so the envelope never re-attacks.
            let same_chunk = match last_ch_key {
                Some((lch, lnat)) if lch == ch && lnat == *nat => true,
                _ => false,
            };
            let flag = same_chunk_flag(same_chunk);
            println!("t={t:8.4}s ch={ch} mask={opmask:#04x} {kind}{flag}");
            last_ch_key = Some((ch, *nat));
        }
    }

    println!("\n=== ADPCM-A writes (0x10-0x1f) ===");
    let mut shown = 0;
    for (nat, addr, data) in &writes {
        if (0x10..=0x1f).contains(addr) {
            let t = *nat as f64 / NATIVE_RATE as f64;
            println!("t={t:8.4}s reg=0x{addr:02x} data=0x{data:02x}");
            shown += 1;
            if shown >= 80 {
                println!("  ... (truncated; full log in {}.writes.txt)", writes_path);
                break;
            }
        }
    }

    println!("\n=== FM ch{fmch} operator state + output peak (per 50 ms) ===");
    for ((t, peak), (_, st)) in peaks.iter().zip(ops.iter()) {
        let states: Vec<String> = st
            .iter()
            .map(|(att, es, ks, _)| format!("att={att:4} {} key={ks}", env_state_name(*es)))
            .collect();
        println!("t={t:6.3}s peak={peak:5} {}", states.join(" | "));
    }
}

fn same_chunk_flag(same: bool) -> &'static str {
    if same {
        "   <-- same chunk as prev write (no engine clock between)"
    } else {
        ""
    }
}

/// Render an M86 module sample-accurately, collecting peaks + operator state.
fn run_m86(
    module: &str,
    kit: &str,
    buf: &mut [i16],
    peaks: &mut Vec<(f64, i32)>,
    ops: &mut Vec<(f64, OpState)>,
    rate: u32,
    total: usize,
    fmch: usize,
) -> Vec<(u64, u32, u8)> {
    let data = std::fs::read(module).expect("read module");
    let mut driver = pmd::Driver::load(&data).expect("module load");
    let mut chip = opna::Opna::new();
    let kit_data = std::fs::read(kit).unwrap_or_default();
    if !kit_data.is_empty() {
        let n = kit_data.len().min(chip.sample_memory_mut().len());
        chip.sample_memory_mut()[..n].copy_from_slice(&kit_data[..n]);
    }
    chip.set_trace_writes(true);

    let mut acc = 0usize;
    let mut peak_cur = 0i32;
    let mut next_mark = 0usize;
    let mut next_op = 0.0f64;
    while acc < total {
        let next = driver.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        // Render the chunk *first*, then advance the driver: a Timer B tick
        // that fires at the end of this chunk must affect the next chunk
        // (hardware ISR writes take effect immediately). Render-first also
        // stamps write-log entries at their true native-sample position —
        // render-first stamps them one chunk (one tick period) stale.
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        driver.render(&mut chip, chunk as u32, rate);
        let pk = buf[acc * 2..(acc + chunk) * 2]
            .iter()
            .map(|s| s.abs())
            .max()
            .unwrap_or(0) as i32;
        peak_cur = peak_cur.max(pk);
        acc += chunk;
        if acc >= next_mark + rate as usize / 20 {
            peaks.push((acc as f64 / rate as f64, peak_cur));
            peak_cur = 0;
            next_mark = acc;
        }
        let t = acc as f64 / rate as f64;
        if t >= next_op {
            ops.push((t, chip.fm_channel_debug(fmch)));
            next_op += 0.05;
        }
    }
    chip.take_write_log()
}

/// Replay a VGM rip through the same chip, collecting the same data.
fn run_vgm(
    rip: &str,
    buf: &mut [i16],
    peaks: &mut Vec<(f64, i32)>,
    ops: &mut Vec<(f64, OpState)>,
    rate: u32,
    total: usize,
    fmch: usize,
) -> Vec<(u64, u32, u8)> {
    let data = std::fs::read(rip).expect("read vgm");
    let mut player = opna::vgm::VgmPlayer::new(data).expect("vgm parse");
    player.chip_mut().set_trace_writes(true);

    let mut acc = 0usize;
    let mut peak_cur = 0i32;
    let mut next_mark = 0usize;
    let mut next_op = 0.0f64;
    let chunk = (rate as usize) / 20; // 50 ms
    while acc < total && !player.done() {
        let n = chunk.min(total - acc);
        let written = player.generate(&mut buf[acc * 2..(acc + n) * 2], n as u32);
        let pk = buf[acc * 2..(acc + n) * 2]
            .iter()
            .map(|s| s.abs())
            .max()
            .unwrap_or(0) as i32;
        peak_cur = peak_cur.max(pk);
        acc += written as usize;
        if acc >= next_mark + chunk {
            peaks.push((acc as f64 / rate as f64, peak_cur));
            peak_cur = 0;
            next_mark = acc;
        }
        let t = acc as f64 / rate as f64;
        if t >= next_op {
            ops.push((t, player.chip_mut().fm_channel_debug(fmch)));
            next_op += 0.05;
        }
        if written == 0 {
            break;
        }
    }
    player.chip_mut().take_write_log()
}