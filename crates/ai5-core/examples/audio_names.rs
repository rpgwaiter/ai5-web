//! Temporary diagnostic: run a MES script and print every audio event the VM
//! emits (channel, kind, track name), plus the syscall trace. Mirrors
//! engine_worker.js's drain loop; parks are auto-advanced with ACTIVATE so
//! title menus don't block.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example audio_names -- START.MES
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example audio_names -- --eng --voice 01.MES
//! ```
//!
//! `--eng` runs the English TLWiki build (z* archives, `yuno_eng`, msgothic);
//! `--voice` sets the fan-pack voice overlay flag so `System.Voice` (SYS 6)
//! and voice-channel events are not gated off.

use std::fs::File;
use std::path::PathBuf;

use ai5_core::{input, Archive, Compression, GameFiles, ParkReason, Vm};

const CHUNK_MS: u32 = 5_000;

/// Game files read from a directory of original YU-NO data.
struct DirFiles {
    mes: Archive<File>,
    data: Archive<File>,
    bg: Archive<File>,
    dir: PathBuf,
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

fn main() {
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR");
    let mut args = std::env::args().skip(1).peekable();
    let mut eng = false;
    let mut voice = false;
    let mut script = String::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--eng" => eng = true,
            "--voice" => voice = true,
            _ => {
                script = a;
                break;
            }
        }
    }
    if script.is_empty() {
        script = "START.MES".to_string();
    }

    let files = DirFiles::open(PathBuf::from(&dir), eng).expect("open game archives");
    eprintln!("-- archives open ({})", if eng { "eng" } else { "jp" });
    let mut vm = Vm::new(Box::new(files));
    vm.voice_enabled = voice;
    if eng {
        vm.yuno_eng = true;
        // Same wiring as debug_run: msgothic.ttc face for the ENG build.
        let bytes = std::fs::read(PathBuf::from(&dir).join("msgothic.ttc"))
            .or_else(|_| std::fs::read("frontend/fonts/Kosugi-Regular.ttf"))
            .expect("eng font");
        if let Err(e) = vm.fonts.set_eng_font(&bytes) {
            eprintln!("font eng: {}", e);
        }
    }
    // Stream in bounded chunks like the browser does, so a long intro does
    // not block the probe. Drive the loop off the park state: a fresh run
    // surfaces a park as `Err(parked)`, a resumed one as `Ok` + parked.
    let mut result = vm.run_mes_bounded(&script, CHUNK_MS);
    eprintln!("-- run_mes_bounded returned: {:?}", result.is_err());

    let mut advances = 0u32;
    let mut resumes = 0u64;
    loop {
        for ev in vm.take_audio_events() {
            println!(
                "AUDIO ch{} {:?} name={:?} gain={:.3} ms={} stop={}",
                ev.channel, ev.kind, ev.name, ev.gain, ev.ms, ev.stop
            );
        }
        // Stream the syscall trace as we go so a long run still shows it.
        for line in vm.take_trace() {
            println!("TRACE {}", line);
        }
        if !vm.is_parked() {
            if let Err(e) = &result {
                println!("== stopped: {}", e);
            }
            break;
        }
        match vm.park_reason() {
            Some(ParkReason::TimeBudget) => {
                resumes += 1;
                if resumes > 500_000 {
                    println!("-- giving up after {} budget resumes", resumes);
                    break;
                }
                result = vm.run_bounded(CHUNK_MS);
            }
            _ => {
                if advances >= 40 {
                    println!("-- giving up after {} auto-advances", advances);
                    break;
                }
                advances += 1;
                eprintln!("-- advance {} (parked: {:?})", advances, vm.park_reason());
                vm.push_input(input::ACTIVATE);
                result = vm.run_bounded(CHUNK_MS);
            }
        }
    }
    // Final drain
    for ev in vm.take_audio_events() {
        println!(
            "AUDIO ch{} {:?} name={:?} gain={:.3} ms={} stop={}",
            ev.channel, ev.kind, ev.name, ev.gain, ev.ms, ev.stop
        );
    }
    // The syscall trace: every SYS/UTIL call with parsed params and outcome.
    for line in vm.take_trace() {
        println!("TRACE {}", line);
    }
}
