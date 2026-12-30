//! Engine playback harness: render one M86 module through the pmd driver
//! port and the OPNA chip, and report module structure + per-part activity.
//!
//! Usage: cargo run -p pmd --example playback_render -- \
//!     <module.m86> <kit.bin> <out.wav> [seconds]
//!
//! Prints the header (title, part/loop pointers, bar, flags), per-part note
//! counts, tempo/loop/stopped state, and writes the rendered mix to a WAV.
//! kit.bin may be empty for a silent-drum render.

use std::io::Write;

fn wav_write(path: &str, samples: &[i16], rate: u32) {
    let data_len = (samples.len() * 2) as u32;
    let mut f = std::fs::File::create(path).expect("create wav");
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(data_len + 36).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    f.write_all(&2u16.to_le_bytes()).unwrap(); // stereo
    f.write_all(&rate.to_le_bytes()).unwrap();
    f.write_all(&(rate * 4).to_le_bytes()).unwrap();
    f.write_all(&4u16.to_le_bytes()).unwrap(); // block align: 2ch * 2 bytes
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_len.to_le_bytes()).unwrap();
    for s in samples {
        f.write_all(&s.to_le_bytes()).unwrap();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: playback_render <module> <kit> <out.wav> [seconds]");
        std::process::exit(2);
    }
    let secs: f64 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(20.0);
    let data = std::fs::read(&args[1]).expect("read module");
    let kit = std::fs::read(&args[2]).unwrap_or_default();

    let mut driver = pmd::Driver::load(&data).expect("module load");
    driver.trace_events = true;
    let hdr = driver.header();
    println!(
        "title: {:?} ver={} bar={} flags={:#04x} ssgtone={:#06x}",
        String::from_utf8_lossy(&hdr.title),
        hdr.version,
        hdr.bar,
        hdr.flags,
        hdr.ssgtoneptr
    );
    let names = ["FM1", "FM2", "FM3", "FM4", "FM5", "FM6", "SSG1", "SSG2", "SSG3", "RHY"];
    for (i, n) in names.iter().enumerate() {
        let (p, l) = (hdr.partptr[i], hdr.loopptr[i]);
        if p != 0xffff {
            println!("  {n}: part=0x{p:04x} loop=0x{l:04x}");
        } else {
            println!("  {n}: absent");
        }
    }

    let rate = 44100u32;
    let total = (rate as f64 * secs) as usize;
    let mut buf = vec![0i16; total * 2];
    let mut chip = opna::Opna::new();
    if !kit.is_empty() {
        let n = kit.len().min(chip.sample_memory_mut().len());
        chip.sample_memory_mut()[..n].copy_from_slice(&kit[..n]);
    }

    // Render sample-accurately: advance to just before each Timer B tick,
    // render the chip up to it, fire the tick, continue (mirrors the mixer).
    // Track the peak per 100 ms to spot long silences.
    let mut peaks: Vec<i32> = Vec::new();
    let mut acc = 0usize;
    let mut peak_cur = 0i32;
    let mut next_mark = 0usize;
    while acc < total {
        let next = driver.samples_until_next_tick(rate) as usize;
        let chunk = next.min(total - acc).max(1);
        driver.render(&mut chip, chunk as u32, rate);
        chip.generate(&mut buf[acc * 2..(acc + chunk) * 2], chunk as u32);
        let pk = buf[acc * 2..(acc + chunk) * 2]
            .iter()
            .map(|s| s.abs())
            .max()
            .unwrap_or(0) as i32;
        peak_cur = peak_cur.max(pk);
        acc += chunk;
        if acc >= next_mark + 4410 {
            peaks.push(peak_cur);
            peak_cur = 0;
            next_mark = acc;
        }
    }
    if peak_cur > 0 || acc < total {
        peaks.push(peak_cur);
    }
    wav_write(&args[3], &buf, rate);

    println!("notes per part: {:?} drums={}", driver.notes, driver.drum_keys);
    println!(
        "tempo={} loops={} stopped={}",
        driver.tempo(),
        driver.loop_count(),
        driver.stopped()
    );
    // Per-second peak profile (silence detection). Peaks are ~100 ms each.
    const BLOCK: usize = 4410;
    let per_sec: Vec<i32> = peaks
        .chunks(rate as usize / BLOCK)
        .map(|c| c.iter().copied().max().unwrap_or(0))
        .collect();
    println!("peak/sec: {per_sec:?}");
    let audible = per_sec.iter().filter(|&&p| p > 200).count();
    println!("audible seconds: {audible}/{}", per_sec.len());

    // Key-on trace for A/B against hardware rips: seconds, channel, fnum.
    // FM engine clock = master_clock / (operators * prescale) = 7987200/144.
    const FM_RATE: f64 = 7_987_200.0 / 144.0;
    let trace_path = format!("{}.trace", args[3]);
    let mut tw = std::fs::File::create(&trace_path).expect("create trace");
    for (t, ch, f) in &driver.keyon_trace {
        writeln!(tw, "{:.6}\t{ch}\t{f}", t / FM_RATE).expect("write trace");
    }
    println!("key-on trace: {} events -> {trace_path}", driver.keyon_trace.len());

    // Event trace (notes/rests/loop jumps/part stops) for drift analysis.
    let events_path = format!("{}.events", args[3]);
    let mut ew = std::fs::File::create(&events_path).expect("create events");
    for (t, p, kind, a, b) in &driver.event_trace {
        writeln!(ew, "{:.6}\t{p}\t{kind}\t{a}\t{b}", t / FM_RATE).expect("write events");
    }
    println!("event trace: {} events -> {events_path}", driver.event_trace.len());
}