//! Temporary diagnostic: run a MES script and print every audio event the VM
//! emits (channel, kind, track name). Mirrors engine_worker.js's drain loop;
//! parks are auto-advanced with ACTIVATE so title menus don't block.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example audio_names -- START.MES
//! ```

use std::fs::File;
use std::path::PathBuf;

use ai5_core::{input, Archive, Compression, GameFiles, Vm};

struct DirFiles {
    mes: Archive<File>,
    data: Archive<File>,
    bg: Archive<File>,
    dir: PathBuf,
}

impl DirFiles {
    fn open(dir: PathBuf) -> Result<Self, String> {
        let open = |name: &str| -> Result<Archive<File>, String> {
            let f = File::open(dir.join(name)).map_err(|e| format!("{}: {}", name, e))?;
            Archive::open(f).map_err(|e| format!("{}: {}", name, e))
        };
        Ok(Self {
            mes: open("MES.ARC")?,
            data: open("DATA.ARC")?,
            bg: open("BG.ARC")?,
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
    let script = std::env::args().nth(1).unwrap_or_else(|| "START.MES".to_string());

    let files = DirFiles::open(PathBuf::from(dir)).expect("open game archives");
    eprintln!("-- archives open");
    let mut vm = Vm::new(Box::new(files));
    eprintln!("-- vm ready");
    let mut result = vm.run_mes(&script);
    eprintln!("-- run_mes returned: {:?}", result.is_err());

    // Auto-advance past parked menus with ACTIVATE, bounded so the probe ends.
    let mut advances = 0u32;
    loop {
        for ev in vm.take_audio_events() {
            println!(
                "AUDIO ch{} {:?} name={:?} gain={:.3} ms={} stop={}",
                ev.channel, ev.kind, ev.name, ev.gain, ev.ms, ev.stop
            );
        }
        match &result {
            Err(e) if e.parked => {
                if advances >= 30 {
                    println!("-- giving up after {} auto-advances", advances);
                    break;
                }
                advances += 1;
                eprintln!("-- advance {} (parked: {:?})", advances, vm.park_reason());
                vm.push_input(input::ACTIVATE);
                result = vm.tick();
            }
            Ok(()) => break,
            Err(e) => {
                println!("== stopped: {}", e);
                break;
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
}