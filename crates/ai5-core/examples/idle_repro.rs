//! Repro harness for the idle→cutscene→menu corruption: drives the VM the
//! way the web worker does — `run_bounded` in 33 ms chunks, an idle tick
//! every ~33 ms while parked at `Menu` (the `frontend/main.js` idle ticker),
//! and presses via push_input + stream — dumping the framebuffer after each
//! phase so the corruption can be compared against an unbounded run.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -q -p ai5-core --example idle_repro -- \
//!     START.MES --keys '\r' --idle 20 --out-dir /tmp/menu_repro
//! ```

use std::collections::VecDeque;
use std::fs::{File, create_dir_all};
use std::io::Write;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use ai5_core::{graphics, input, Archive, Compression, GameFiles, ParkReason, Vm};

const DEFAULT_CHUNK_MS: u32 = 33;

/// Game files read from a directory of original YU-NO data.
struct DirFiles {
    dir: PathBuf,
    mes: Archive<File>,
    data: Archive<File>,
    bg: Archive<File>,
}

impl DirFiles {
    fn open(dir: PathBuf, eng: bool) -> Result<Self, String> {
        let open = |name: &str| -> Result<Archive<File>, String> {
            let f = File::open(dir.join(name)).map_err(|e| format!("{}: {}", name, e))?;
            Archive::open(f).map_err(|e| format!("{}: {}", name, e))
        };
        let (mes, data, bg) = if eng {
            ("zMES.ARC", "zDATA.ARC", "zBG.ARC")
        } else {
            ("MES.ARC", "DATA.ARC", "BG.ARC")
        };
        Ok(Self { mes: open(mes)?, data: open(data)?, bg: open(bg)?, dir })
    }
}

fn entry(arc: &mut Archive<File>, name: &str, compression: Compression) -> Option<Vec<u8>> {
    arc.read_by_name(&name.to_ascii_uppercase(), compression).ok()
}

impl GameFiles for DirFiles {
    fn mes(&mut self, name: &str) -> Option<Vec<u8>> {
        entry(&mut self.mes, name, Compression::Lzss)
    }
    fn data(&mut self, name: &str) -> Option<Vec<u8>> {
        entry(&mut self.data, name, Compression::Lzss)
    }
    fn cg(&mut self, name: &str) -> Option<Vec<u8>> {
        entry(&mut self.bg, name, Compression::Raw)
    }
    fn save(&mut self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(name.to_ascii_uppercase())).ok()
    }
}

// ------------------------------------------------------------- minimal PNG

fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for i in 0..256usize {
        let mut c = i as u32;
        for _ in 0..8 {
            if c & 1 != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
        }
        table[i] = c;
    }
    table
}

fn crc32(table: &[u32; 256], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const BASE: u64 = 65521;
    let mut a = 1u64;
    let mut b = 0u64;
    for &byte in data {
        a = (a + byte as u64) % BASE;
        b = (b + a) % BASE;
    }
    ((b << 16) | a) as u32
}

fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65535;
    let mut out = Vec::with_capacity(raw.len() + 32 + raw.len() / MAX_BLOCK * 5);
    out.push(0x78);
    out.push(0x01);
    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0xFF, 0xFF]);
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let len = (raw.len() - offset).min(MAX_BLOCK);
            let last = offset + len >= raw.len();
            out.push(if last { 0x01 } else { 0x00 });
            let nlen = (len as u16) ^ 0xFFFF;
            out.extend_from_slice(&(len as u16).to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(&raw[offset..offset + len]);
            offset += len;
        }
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

fn write_chunk(file: &mut File, typ: &[u8; 4], data: &[u8], table: &[u32; 256]) -> std::io::Result<()> {
    file.write_all(&(data.len() as u32).to_be_bytes())?;
    file.write_all(typ)?;
    file.write_all(data)?;
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(&typ[..]);
    crc_input.extend_from_slice(data);
    file.write_all(&crc32(table, &crc_input).to_be_bytes())?;
    Ok(())
}

fn write_png(path: &str, pixels: &[u32]) -> std::io::Result<()> {
    let w = graphics::SURFACE_SIZES[0].0 as usize;
    let h = graphics::SURFACE_SIZES[0].1 as usize;
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            let p = pixels[y * w + x];
            raw.push(((p >> 16) & 0xFF) as u8);
            raw.push(((p >> 8) & 0xFF) as u8);
            raw.push((p & 0xFF) as u8);
        }
    }
    let mut file = File::create(path)?;
    file.write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])?;
    let table = crc_table();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.push(8);
    ihdr.push(2);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut file, b"IHDR", &ihdr, &table)?;
    write_chunk(&mut file, b"IDAT", &zlib_stored(&raw), &table)?;
    write_chunk(&mut file, b"IEND", b"", &table)?;
    Ok(())
}

// ------------------------------------------------------------- input mapping

fn unescape_keys(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut it = s.as_bytes().iter().copied().peekable();
    while let Some(b) = it.next() {
        if b == b'\\' {
            match it.next() {
                Some(b'n') => out.push(b'\n'),
                Some(b'r') => out.push(b'\r'),
                Some(b'e') => out.push(0x1b),
                Some(other) => out.push(other),
                None => out.push(b'\\'),
            }
        } else {
            out.push(b);
        }
    }
    out
}

fn map_key(b: u8) -> u32 {
    match b {
        b'\n' | b'\r' => input::ACTIVATE,
        b'q' | 0x1b => input::CANCEL,
        b'w' => input::UP,
        b'a' => input::LEFT,
        b's' => input::DOWN,
        b'd' => input::RIGHT,
        b'l' => input::L,
        _ => input::SPACE,
    }
}

fn main() {
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR to the game directory");
    let args: Vec<String> = std::env::args().collect();
    let script = args.get(1).cloned().unwrap_or_else(|| "START.MES".to_string());
    let mut out_dir = PathBuf::from("/tmp/menu_repro");
    let mut keys = String::new();
    let mut idle_ticks = 0u32;
    let mut eng = false;
    let mut chunk_ms = DEFAULT_CHUNK_MS;
    let mut hover = false;
    let mut i = 2usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" => {
                out_dir = args.get(i + 1).cloned().map(PathBuf::from).unwrap_or(out_dir);
                i += 2;
            }
            "--keys" => {
                keys = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            "--idle" => {
                idle_ticks = args.get(i + 1).cloned().and_then(|s| s.parse().ok()).unwrap_or(0);
                i += 2;
            }
            "--eng" => {
                eng = true;
                i += 1;
            }
            "--chunk-ms" => {
                chunk_ms = args.get(i + 1).cloned().and_then(|s| s.parse().ok()).unwrap_or(chunk_ms);
                i += 2;
            }
            "--hover" => {
                hover = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    create_dir_all(&out_dir).expect("create out dir");

    let files = DirFiles::open(PathBuf::from(&dir), eng).expect("open game archives");
    let mut vm = Vm::new(Box::new(files));
    if eng {
        vm.yuno_eng = true;
    }
    for (path, kind) in [
        ("frontend/fonts/DotGothic16-Regular.ttf", "small"),
        ("frontend/fonts/Kosugi-Regular.ttf", "large"),
    ] {
        match std::fs::read(path) {
            Ok(bytes) => {
                let r = if kind == "small" {
                    vm.fonts.set_small_font(&bytes)
                } else {
                    vm.fonts.set_large_font(&bytes)
                };
                if let Err(e) = r {
                    eprintln!("font {}: {}", kind, e);
                }
            }
            Err(e) => eprintln!("font {} ({}): {}", kind, path, e),
        }
    }
    let msgothic = std::path::Path::new(&dir).join("msgothic.ttc");
    if msgothic.exists() {
        if let Ok(bytes) = std::fs::read(&msgothic) {
            vm.yuno_eng = true;
            if let Err(e) = vm.fonts.set_eng_font(&bytes) {
                eprintln!("font eng: {}", e);
            }
        }
    }

    let mut phase = 0u32;
    let mut chunk_counter = 0u32;

    // Initial bounded run, like `run_script_bounded` + streaming.
    let res = vm.run_mes_bounded(&script, chunk_ms);
    if let Err(e) = &res {
        println!("initial run result: parked={} {}", e.parked, e.message);
    }
    stream_chunks(&mut vm, &out_dir, &mut phase, &mut chunk_counter, 40, chunk_ms);
    dump_png(&vm, &out_dir, &mut phase, "initial");
    println!("initial park: {:?}", vm.park_reason());

    // Idle ticks while parked at Menu, like the frontend idle ticker: one
    // bounded chunk per ~33 ms of real time, streamed to the next host
    // boundary. With --hover, feed the mouse down the menu each tick so the
    // hover-highlight redraw path (proc 39 reading cursor_x/cursor_y) is
    // exercised across transitions — the corruption suspect.
    let mut parked_menu = vm.park_reason() == Some(ParkReason::Menu);
    let mut idle_done = 0u32;
    while parked_menu && idle_done < idle_ticks {
        if hover {
            let hy = 100 + (idle_done % 8) * 18;
            vm.set_cursor_pos(240, hy);
        }
        sleep(Duration::from_millis(chunk_ms as u64));
        stream_chunks(&mut vm, &out_dir, &mut phase, &mut chunk_counter, 0, chunk_ms);
        idle_done += 1;
        // Dump every few ticks to watch for drift.
        if idle_done % 5 == 0 || idle_done == idle_ticks {
            dump_png(&vm, &out_dir, &mut phase, &format!("idle{}", idle_done));
        }
        parked_menu = vm.park_reason() == Some(ParkReason::Menu);
    }

    // Presses: push_input + stream, like `handleInput`'s `press`.
    let mut queue: VecDeque<u32> = unescape_keys(&keys).into_iter().map(map_key).collect();
    let mut fed = 0usize;
    while !queue.is_empty() {
        let evt = queue.pop_front().unwrap();
        vm.push_input(evt);
        // One `press` chunk, then stream the resume like streamParkedChunks.
        let res = vm.run_bounded(chunk_ms);
        stream_chunks(&mut vm, &out_dir, &mut phase, &mut chunk_counter, 0, chunk_ms);
        fed += 1;
        dump_png(&vm, &out_dir, &mut phase, &format!("press{}", fed));
        println!("press{}: parked={} park={:?}{}", fed, vm.is_parked(), vm.park_reason(),
            match &res { Err(e) if !e.parked => format!(" (stopped: {})", e.message), _ => String::new() });
        if !vm.is_parked() {
            break; // script finished
        }
    }

    println!("\n-- debug state --\n{}", vm.debug_state());
    println!("\n-- syscall trace --");
    for line in vm.take_trace() {
        println!("{}", line);
    }
}
/// Dump the framebuffer to a numbered PNG and report the park state.
fn dump_png(vm: &Vm, out_dir: &std::path::Path, phase: &mut u32, tag: &str) {
    let fb = vm.graphics.to_bgra();
    let path = out_dir.join(format!("{:02}_{}.png", *phase, tag));
    *phase += 1;
    if let Err(e) = write_png(&path.to_string_lossy(), &fb) {
        eprintln!("failed to write {}: {}", path.display(), e);
    }
    println!(
        "dump {:02} {} -> {} | parked={} park={:?}",
        *phase - 1, tag, path.display(), vm.is_parked(), vm.park_reason()
    );
}

/// The worker's stream loop: keep pulling bounded chunks while the stop is a
/// TimeBudget park (mid-stream yield); a real park or the script end ends the
/// stream. A *resumed* run returns Ok even when it parks again, so the park
/// reason — not the result — decides. `dump_every` of 0 disables periodic
/// dumps; otherwise a PNG is dumped every `dump_every` budget chunks.
fn stream_chunks(vm: &mut Vm, out_dir: &std::path::Path, phase: &mut u32, counter: &mut u32, dump_every: u32, chunk_ms: u32) {
    let mut chunks = 0u32;
    loop {
        let res = vm.run_bounded(chunk_ms);
        let budget_stop = vm.park_reason() == Some(ParkReason::TimeBudget);
        match res {
            Ok(()) | Err(_) if !budget_stop => {
                if let Err(e) = res {
                    println!("STREAM ERROR: {}", e.message);
                }
                break; // real park (Menu/WaitKey) or script end
            }
            _ => {
                // budget park: keep streaming
                chunks += 1;
                if dump_every > 0 && chunks % dump_every == 0 {
                    dump_png(vm, out_dir, phase, &format!("chunk{}", counter));
                    *counter += 1;
                }
            }
        }
    }
}
