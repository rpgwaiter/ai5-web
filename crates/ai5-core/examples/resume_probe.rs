//! Diagnostic probe for the post-resume black-screen stall.
//!
//! Unlike `idle_repro` (which uses the real wall clock, so real-time waits
//! grind for minutes), this injects a clock that advances by a fixed delta on
//! *every* `now_ms()` call. Waits therefore complete after a bounded number of
//! calls instead of real seconds, so the whole resume chain runs in seconds.
//!
//! At every park it prints the graphics state that decides what the user sees:
//! which surface is displayed (`graphics.screen`), which surface draws target
//! (`DST_SURFACE` = sys16[1]), whether the display is `hidden`, how many pixels
//! each surface actually contains, and how many palette entries are non-black.
//! It also writes the framebuffer (what `to_bgra` would show) to a PNG.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -q -p ai5-core --example resume_probe -- \
//!     START.MES --keys '\r\rs\r' --out-dir /tmp/resume_probe
//! ```

use std::collections::VecDeque;
use std::fs::{File, create_dir_all};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use ai5_core::{graphics, input, Archive, Compression, GameFiles, ParkReason, Vm};

/// Game files read from a directory of original YU-NO data.
struct DirFiles {
    dir: PathBuf,
    mes: Archive<File>,
    data: Archive<File>,
    bg: Archive<File>,
}

impl DirFiles {
    fn open(dir: PathBuf) -> Result<Self, String> {
        let open = |name: &str| -> Result<Archive<File>, String> {
            let f = File::open(dir.join(name)).map_err(|e| format!("{}: {}", name, e))?;
            Archive::open(f).map_err(|e| format!("{}: {}", name, e))
        };
        let mes = open("MES.ARC")?;
        let data = open("DATA.ARC")?;
        let bg = open("BG.ARC")?;
        Ok(Self { mes, data, bg, dir })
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
    let (mut a, mut b) = (1u64, 0u64);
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
        _ => input::SPACE,
    }
}

// ------------------------------------------------------------- state report

fn mes_name(vm: &Vm) -> String {
    // debug_state's first lines carry `mes: X`; pull it out.
    for line in vm.debug_state().lines() {
        if let Some(rest) = line.strip_prefix("mes: ") {
            return rest.trim().to_string();
        }
    }
    "?".to_string()
}

fn report(vm: &mut Vm, tag: &str, out_dir: &std::path::Path, phase: &mut u32) {
    let g = &vm.graphics;
    let dst = vm.mem.sys16(ai5_core::memory::sys16::DST_SURFACE as i64).unwrap_or(0);
    let surf_nonzero: Vec<usize> = g
        .surfaces
        .iter()
        .map(|s| s.pixels.iter().filter(|&&p| p != 0).count())
        .collect();
    let pal_nonzero = g.palette.iter().filter(|c| c[0] != 0 || c[1] != 0 || c[2] != 0).count();
    let fb = g.to_bgra();
    let fb_nonzero = fb.iter().filter(|&&p| p & 0x00FF_FFFF != 0).count();
    println!(
        "[{tag}] mes={} screen={} DST_SURFACE={} hidden={} park={:?}\n    \
         surf_nonzero={:?} pal_nonzero={}/256 fb_nonzero={} parked={}",
        mes_name(vm),
        g.screen,
        dst,
        g.hidden,
        vm.park_reason(),
        surf_nonzero,
        pal_nonzero,
        fb_nonzero,
        vm.is_parked(),
    );
    let path = out_dir.join(format!("{:02}_{}.png", *phase, tag));
    *phase += 1;
    if let Err(e) = write_png(&path.to_string_lossy(), &fb) {
        eprintln!("failed to write {}: {}", path.display(), e);
    }
}

fn main() {
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR to the game directory");
    let args: Vec<String> = std::env::args().collect();
    let script = args.get(1).cloned().unwrap_or_else(|| "START.MES".to_string());
    let mut out_dir = PathBuf::from("/tmp/resume_probe");
    let mut keys = String::new();
    let mut budget_ms = 100u32;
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
            "--budget-ms" => {
                budget_ms = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(budget_ms);
                i += 2;
            }
            _ => i += 1,
        }
    }
    create_dir_all(&out_dir).expect("create out dir");

    let files = DirFiles::open(PathBuf::from(&dir)).expect("open game archives");
    let mut vm = Vm::new(Box::new(files));
    for (path, kind) in [
        ("frontend/fonts/DotGothic16-Regular.ttf", "small"),
        ("frontend/fonts/Kosugi-Regular.ttf", "large"),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            let r = if kind == "small" {
                vm.fonts.set_small_font(&bytes)
            } else {
                vm.fonts.set_large_font(&bytes)
            };
            if let Err(e) = r {
                eprintln!("font {}: {}", kind, e);
            }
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

    // Fake clock: advance by 1 ms on every now_ms() call so real-time waits
    // complete after a bounded number of calls instead of real seconds.
    let clock = Arc::new(AtomicU32::new(0));
    let c = clock.clone();
    vm.now_ms = Box::new(move || c.fetch_add(1, Ordering::SeqCst));

    let mut phase = 0u32;

    // Initial bounded run + stream to the first real park.
    let _ = vm.run_mes_bounded(&script, budget_ms);
    stream(&mut vm, budget_ms);
    report(&mut vm, "initial", &out_dir, &mut phase);

    // Feed the resume keys, streaming to the next real park after each.
    let mut queue: VecDeque<u32> = unescape_keys(&keys).into_iter().map(map_key).collect();
    let mut fed = 0usize;
    while !queue.is_empty() {
        let evt = queue.pop_front().unwrap();
        vm.push_input(evt);
        let _ = vm.run_bounded(budget_ms);
        stream(&mut vm, budget_ms);
        fed += 1;
        report(&mut vm, &format!("press{}", fed), &out_dir, &mut phase);
        if !vm.is_parked() {
            println!("[press{}] script finished (not parked)", fed);
            break;
        }
    }

    println!("\n-- debug state --\n{}", vm.debug_state());
}

/// Stream bounded chunks until a real park (Menu/WaitKey) or the script end.
/// Each chunk advances the fake clock a little more so waits make progress.
fn stream(vm: &mut Vm, budget_ms: u32) {
    let mut chunks = 0u32;
    loop {
        let res = vm.run_bounded(budget_ms);
        let budget_stop = vm.park_reason() == Some(ParkReason::TimeBudget);
        match res {
            Ok(()) | Err(_) if !budget_stop => break,
            _ => {
                chunks += 1;
                if chunks > 200_000 {
                    println!("    [stream] hit 200k-chunk cap");
                    break;
                }
            }
        }
    }
}