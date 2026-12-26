//! Programmatic game player: step through YU-NO one input at a time and
//! inspect the result, so the game can be "played" without a browser.
//!
//! VM execution state is persisted between invocations with
//! [`Vm::save_state`]/[`Vm::load_state`] (a file under `$PLAY_STATE`, default
//! `/tmp/yuno_play.state`). Host-owned pieces — game files, fonts, clock,
//! trace — are rebuilt each call; everything else (memory, ip, call stack,
//! menu, animation, graphics) round-trips, so `key` advances the parked VM by
//! exactly one input and dumps the new state.
//!
//! ```text
//! export YUNO_GAME_DIR="$PWD/Games/YUNO"
//! cargo run -p ai5-core --example play -- init                 # boot the title script
//! cargo run -p ai5-core --example play -- key ret              # one input, then dump
//! cargo run -p ai5-core --example play -- keys ret down ret    # several inputs, dump each
//! cargo run -p ai5-core --example play -- state                # dump VM state only
//! cargo run -p ai5-core --example play -- shot /tmp/x.png      # dump the framebuffer
//! ```
//!
//! Defaults to the English (TLWiki) build — zMES/zDATA/zBG + `yuno_eng` — to
//! match how the page is played; `--jp` selects the original archives.
//!
//! Key names: ret/enter, esc/cancel, up/down/left/right (or w/a/s/d), space,
//! ctrl, l. Anything unrecognised maps to SPACE (as in `run_script`).

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use ai5_core::{graphics, input, Archive, Compression, GameFiles, Vm};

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
        Ok(Self {
            mes: open(mes)?,
            data: open(data)?,
            bg: open(bg)?,
            dir,
        })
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
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            if c & 1 != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
        }
        table[i as usize] = c;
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
    const BASE: u32 = 65521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % BASE;
        b = (b + a) % BASE;
    }
    (b << 16) | a
}

/// Wrap raw bytes in a zlib stream using *stored* (uncompressed) deflate
/// blocks. Valid PNG input, no dependencies.
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65535;
    let mut out = Vec::with_capacity(raw.len() + 32 + raw.len() / MAX_BLOCK * 5);
    out.push(0x78);
    out.push(0x01);
    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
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
    crc_input.extend_from_slice(typ);
    crc_input.extend_from_slice(data);
    file.write_all(&crc32(table, &crc_input).to_be_bytes())?;
    Ok(())
}

/// Write the engine framebuffer (640x400, `0xAARRGGBB` pixels) as an 8-bit
/// RGB PNG.
fn write_png(path: &str, pixels: &[u32]) -> std::io::Result<()> {
    write_png_sized(path, graphics::SURFACE_SIZES[0].0 as usize, graphics::SURFACE_SIZES[0].1 as usize, pixels)
}

fn write_png_sized(path: &str, w: usize, h: usize, pixels: &[u32]) -> std::io::Result<()> {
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

/// Map a key name (or single character) to an engine input code.
fn map_key_name(s: &str) -> u32 {
    match s.to_ascii_lowercase().as_str() {
        "ret" | "enter" | "return" | "\r" | "\n" => input::ACTIVATE,
        "esc" | "escape" | "cancel" | "q" => input::CANCEL,
        "up" | "w" => input::UP,
        "down" | "s" => input::DOWN,
        "left" | "a" => input::LEFT,
        "right" | "d" => input::RIGHT,
        "ctrl" | "control" => input::CTRL,
        "space" | "sp" => input::SPACE,
        "l" => input::L,
        _ => match s.as_bytes().first() {
            Some(b'\n') | Some(b'\r') => input::ACTIVATE,
            Some(b'\x1b') => input::CANCEL,
            _ => input::SPACE,
        },
    }
}

fn key_name(code: u32) -> &'static str {
    match code {
        input::ACTIVATE => "ACTIVATE",
        input::CANCEL => "CANCEL",
        input::UP => "UP",
        input::DOWN => "DOWN",
        input::LEFT => "LEFT",
        input::RIGHT => "RIGHT",
        input::SHIFT => "SHIFT",
        input::CTRL => "CTRL",
        input::SPACE => "SPACE",
        input::L => "L",
        input::S => "S",
        _ => "?",
    }
}

// ------------------------------------------------------------- VM setup

fn state_path() -> PathBuf {
    std::env::var_os("PLAY_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/yuno_play.state"))
}

/// Screenshot output directory. Defaults to the project's git-ignored
/// `screenshots/` folder; override with `$PLAY_SHOT_DIR`. Created on demand so
/// `shot` and the per-step dumps always have somewhere to write.
fn shot_dir() -> PathBuf {
    let dir = std::env::var_os("PLAY_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("screenshots"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Full path of screenshot `name` inside [`shot_dir`].
fn shot_path(name: &str) -> String {
    shot_dir().join(name).to_string_lossy().into_owned()
}

/// Build a VM with the game files + fonts registered (the host-owned pieces
/// that `save_state` does not carry).
fn build_vm(eng: bool) -> Vm {
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR to the game directory");
    let dir = PathBuf::from(&dir);
    let mut vm = Vm::new(Box::new(DirFiles::open(dir.clone(), eng).expect("open game archives")));
    if eng {
        vm.yuno_eng = true;
        let bytes = std::fs::read(dir.join("msgothic.ttc"))
            .or_else(|_| std::fs::read("frontend/fonts/Kosugi-Regular.ttf"))
            .expect("eng font: msgothic.ttc or Kosugi-Regular.ttf");
        if let Err(e) = vm.fonts.set_eng_font(&bytes) {
            eprintln!("font eng: {}", e);
        }
    }
    for (path, small) in [
        ("frontend/fonts/DotGothic16-Regular.ttf", true),
        ("frontend/fonts/Kosugi-Regular.ttf", false),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            let r = if small {
                vm.fonts.set_small_font(&bytes)
            } else {
                vm.fonts.set_large_font(&bytes)
            };
            if let Err(e) = r {
                eprintln!("font {}: {}", path, e);
            }
        }
    }
    vm
}

/// Load the persisted state into a fresh VM (fonts/files rebuilt first).
fn load_vm(eng: bool) -> Vm {
    let mut vm = build_vm(eng);
    let path = state_path();
    let data = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("no saved state at {} ({}) — run `init` first", path.display(), e));
    vm.load_state(&data)
        .unwrap_or_else(|e| panic!("load_state failed: {}", e.message));
    vm
}

fn save_vm(vm: &Vm) {
    let path = state_path();
    std::fs::write(&path, vm.save_state())
        .unwrap_or_else(|e| panic!("save_state to {} failed: {}", path.display(), e));
}

/// Install a fast-forwarding clock so real-time waits (the opening animation,
/// fades) burn through VM time instead of wall-clock seconds. `wait_real`
/// spin-waits on `now_ms`, so a clock that advances on every read races
/// through them. It continues from the restored `clock_ms` so successive
/// invocations stay consistent (`clock_ms` is serialized with the state).
fn install_fast_clock(vm: &mut Vm, step_ms: u32) {
    use std::cell::Cell;
    use std::rc::Rc;
    let t = Rc::new(Cell::new(vm.clock_ms()));
    vm.now_ms = Box::new(move || {
        let v = t.get().wrapping_add(step_ms);
        t.set(v);
        v
    });
}

/// Print the current park/status, VM state and this step's syscall trace, and
/// write the framebuffer to `png`.
fn dump(vm: &mut Vm, png: &str) {
    let status = if vm.is_parked() {
        format!("parked ({:?})", vm.park_reason())
    } else {
        "running/finished".to_string()
    };
    println!("status : {}", status);
    if let Err(e) = write_png(png, &vm.graphics.to_bgra()) {
        eprintln!("png {} failed: {}", png, e);
    } else {
        println!("png    : {}", png);
    }
    println!("\n--- debug state ---\n{}", vm.debug_state());
    let trace = vm.take_trace();
    if !trace.is_empty() {
        println!("\n--- syscall trace ({} lines) ---", trace.len());
        for line in &trace {
            println!("{}", line);
        }
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1).cloned())
}

/// Tick until the VM parks again (or the script ends/errors), with a safety
/// valve — the same run loop the `key` command uses.
fn tick_until_park(vm: &mut Vm) {
    let mut ticks = 0;
    loop {
        let r = vm.tick();
        ticks += 1;
        match &r {
            Ok(()) => {
                if !vm.is_parked() {
                    println!("(script ended / not parked after {} tick(s))", ticks);
                    break;
                }
            }
            Err(e) if e.parked => {}
            Err(e) => {
                println!("stopped: {}", e.message);
                break;
            }
        }
        if vm.is_parked() {
            break;
        }
        if ticks > 100_000 {
            println!("(tick safety limit reached)");
            break;
        }
    }
}

/// Print drained audio events so script-driven BGM/SE names are visible.
fn drain_audio(vm: &mut Vm) {
    for ev in vm.take_audio_events() {
        println!("audio: ch{} {:?} {:?} gain={:.2}", ev.channel, ev.kind, ev.name, ev.gain);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let eng = !args.iter().any(|a| a == "--jp");
    let fast = args.iter().any(|a| a == "--fast");
    let fast_ms: u32 = arg_value(&args, "--fast-ms")
        .and_then(|v| v.parse().ok())
        .unwrap_or(32);
    // The command is the first argument; flags (--jp, --script, --out) follow.
    let cmd = args.first().cloned().unwrap_or_default();
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();

    match cmd.as_str() {
        "init" => {
            let script = arg_value(&args, "--script").unwrap_or_else(|| "START.MES".to_string());
            let mut vm = build_vm(eng);
            if fast {
                install_fast_clock(&mut vm, fast_ms);
            }
            println!("== init: run {} ==", script);
            let result = vm.run_mes(&script);
            match &result {
                Ok(()) => println!("run_mes: finished (not parked)"),
                Err(e) if e.parked => println!("run_mes: parked ({})", e.message),
                Err(e) => println!("run_mes: stopped: {}", e.message),
            }
            dump(&mut vm, &shot_path("yuno_play.png"));
            save_vm(&vm);
            drain_audio(&mut vm);
            println!("\nstate saved to {}", state_path().display());
        }
        "load" => {
            // Run another script on the persisted VM without rebuilding it,
            // so the procedure table and memory persist across the chain
            // (as in a real session).
            let script = arg_value(&args, "--script").unwrap_or_else(|| "START.MES".to_string());
            let mut vm = load_vm(eng);
            if fast {
                install_fast_clock(&mut vm, fast_ms);
            }
            println!("== load: run {} on existing vm ==", script);
            let result = vm.run_mes(&script);
            match &result {
                Ok(()) => println!("run_mes: finished (not parked)"),
                Err(e) if e.parked => println!("run_mes: parked ({})", e.message),
                Err(e) => println!("run_mes: stopped: {}", e.message),
            }
            dump(&mut vm, &shot_path("yuno_play.png"));
            save_vm(&vm);
            println!("state saved to {}", state_path().display());
        }
        "key" | "keys" => {
            // Collect the key names: everything after the command that isn't a flag/value.
            let keys: Vec<String> = {
                let mut v = Vec::new();
                let mut it = rest.iter();
                while let Some(a) = it.next() {
                    if a == "--script" || a == "--out" {
                        it.next();
                        continue;
                    }
                    if a.starts_with("--") {
                        continue;
                    }
                    v.push(a.clone());
                }
                v
            };
            if keys.is_empty() {
                eprintln!("usage: play key|keys <keyname>...");
                std::process::exit(1);
            }
            let mut vm = load_vm(eng);
            if fast {
                install_fast_clock(&mut vm, fast_ms);
            }
            for (n, k) in keys.iter().enumerate() {
                let code = map_key_name(k);
                println!("\n===== step: {} ({}) =====", k, key_name(code));
                vm.push_input(code);
                // Run until the VM parks again (or ends/errors). One tick per
                // park; a bounded safety valve avoids an infinite loop.
                let mut ticks = 0;
                loop {
                    let r = vm.tick();
                    ticks += 1;
                    match &r {
                        Ok(()) => {
                            if !vm.is_parked() {
                                println!("(script ended / not parked after {}) tick(s)", ticks);
                                break;
                            }
                        }
                        Err(e) if e.parked => {}
                        Err(e) => {
                            println!("stopped: {}", e.message);
                            break;
                        }
                    }
                    if vm.is_parked() {
                        break;
                    }
                    if ticks > 100_000 {
                        println!("(tick safety limit reached)");
                        break;
                    }
                }
                drain_audio(&mut vm);
                let png = if keys.len() == 1 {
                    shot_path("yuno_play.png")
                } else {
                    shot_path(&format!("yuno_play_{:03}.png", n))
                };
                dump(&mut vm, &png);
            }
            save_vm(&vm);
            println!("\nstate saved to {}", state_path().display());
        }
        "cursor" => {
            let x: u32 = arg_value(&args, "--x").and_then(|v| v.parse().ok()).unwrap_or(0);
            let y: u32 = arg_value(&args, "--y").and_then(|v| v.parse().ok()).unwrap_or(0);
            let mut vm = load_vm(eng);
            vm.set_cursor_pos(x, y);
            println!("cursor -> ({}, {})", x, y);
            dump(&mut vm, &shot_path("yuno_play.png"));
            save_vm(&vm);
        }
        "click" => {
            let x: u32 = arg_value(&args, "--x").and_then(|v| v.parse().ok()).unwrap_or(0);
            let y: u32 = arg_value(&args, "--y").and_then(|v| v.parse().ok()).unwrap_or(0);
            let settle: usize =
                arg_value(&args, "--settle").and_then(|v| v.parse().ok()).unwrap_or(8);
            let mut vm = load_vm(eng);
            if fast {
                install_fast_clock(&mut vm, fast_ms);
            }
            vm.set_cursor_pos(x, y);
            println!("click -> ({}, {}), settle={} neutral presses", x, y, settle);
            // C's menu_exec idles through vm_delay(16), re-running proc 39
            // ("update menu") every frame; the port parks instead. Feed neutral
            // presses the dispatch ignores (`_ => continue`) so proc 39 re-runs
            // under the new cursor and check_cursor can settle (var16[18]) the
            // way C's idle loop does — then confirm with ACTIVATE.
            for _ in 0..settle {
                vm.push_input(input::SHIFT);
            }
            tick_until_park(&mut vm);
            vm.push_input(input::ACTIVATE);
            tick_until_park(&mut vm);
            dump(&mut vm, &shot_path("yuno_play.png"));
            save_vm(&vm);
            println!("state saved to {}", state_path().display());
        }
        "proc" => {
            let no: u32 = rest.first().and_then(|v| v.parse().ok()).unwrap_or(32);
            let mut vm = load_vm(eng);
            match vm.procedure_bytes(no, 8192) {
                Some(bytes) => {
                    println!("procedure {}: {} bytes", no, bytes.len());
                    match ai5_core::mes::parse_script(&bytes) {
                        Ok(script) => {
                            for (i, stmt) in script.statements.iter().enumerate() {
                                println!("[{:3}] {:?}", i, stmt);
                            }
                        }
                        Err(e) => eprintln!("parse_script failed: {:?}", e),
                    }
                }
                None => eprintln!("procedure {} is not defined", no),
            }
        }
        "poke" => {
            // Debug: seed memory the scene scripts read back (menu geometry
            // slots etc.) without replaying the scenes that would set it.
            let mut vm = load_vm(eng);
            let val: u32 = arg_value(&args, "--v").and_then(|v| v.parse().ok()).unwrap_or(0);
            let var: Option<u32> = arg_value(&args, "--var").and_then(|v| v.parse().ok());
            let var4: Option<u32> = arg_value(&args, "--var4").and_then(|v| v.parse().ok());
            let off: Option<u32> = arg_value(&args, "--off").and_then(|v| v.parse().ok());
            if let Some(n) = var {
                vm.poke_var16(n as u8, val as u16);
                println!("var16[{n}] = {val}");
            }
            if let Some(n) = var4 {
                vm.poke_var4(n, val as u8);
                println!("var4[{n}] = {val}");
            }
            if let Some(n) = off {
                vm.poke_flat_word(n, val as u16);
                println!("flat sysvar16[{n}] = {val}");
            }
            save_vm(&vm);
            println!("state saved to {}", state_path().display());
        }
        "state" => {
            let vm = load_vm(eng);
            println!("{}", vm.debug_state());
        }
        "surf" => {
            // Render one graphics surface to a PNG (double-buffer debugging).
            let i: usize = arg_value(&args, "--i").and_then(|v| v.parse().ok()).unwrap_or(0);
            let out = arg_value(&args, "--out").unwrap_or_else(|| shot_path(&format!("surf_{i}.png")));
            let vm = load_vm(eng);
            let gs = &vm.graphics;
            let Some(s) = gs.surfaces.get(i) else {
                eprintln!("surf: no surface {i} ({} exist)", gs.surfaces.len());
                std::process::exit(1);
            };
            let px: Vec<u32> = s
                .pixels
                .iter()
                .map(|&idx| {
                    let [b, g, r, _] = gs.palette[idx as usize];
                    0xFF00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32
                })
                .collect();
            write_png_sized(&out, s.width as usize, s.height as usize, &px).expect("png");
            println!("surface {i}: {}x{} -> {out}", s.width, s.height);
        }
        "trace" => {
            // Drain the syscall trace (like the frontend debug dump does) so
            // menu/redraw sequences can be inspected offline.
            let mut vm = load_vm(eng);
            for line in vm.take_trace() {
                println!("{line}");
            }
            save_vm(&vm);
        }
        "shot" => {
            let out = arg_value(&args, "--out").unwrap_or_else(|| shot_path("yuno_play.png"));
            let mut vm = load_vm(eng);
            match write_png(&out, &vm.graphics.to_bgra()) {
                Ok(()) => println!("wrote {}", out),
                Err(e) => eprintln!("png {} failed: {}", out, e),
            }
        }
        other => {
            eprintln!(
                "unknown command {:?} — use init | key | keys | click | cursor | state | shot",
                other
            );
            std::process::exit(1);
        }
    }
}