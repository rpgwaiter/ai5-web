//! Run a MES script from a YU-NO game directory and print the syscall trace.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example run_script -- START.MES
//! ```
//!
//! Each SYS/UTIL call prints one line with its parameters and outcome.
//! `STUB` means the step was skipped. `ERROR` means the run stopped there.
//! When the VM parks (waiting for input), keys are read from stdin:
//! Enter -> ACTIVATE, q/Esc -> CANCEL, w/a/s/d -> up/left/down/right.

use std::fs::File;
use std::path::PathBuf;

use ai5_core::{Archive, Compression, GameFiles, Vm};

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
    let dir = std::env::var_os("YUNO_GAME_DIR").expect("set YUNO_GAME_DIR to the game directory");
    let script = std::env::args().nth(1).unwrap_or_else(|| "START.MES".to_string());

    let files = DirFiles::open(PathBuf::from(dir)).expect("open game archives");
    let mut vm = Vm::new(Box::new(files));
    let mut result = vm.run_mes(&script);

    // Park/resume loop: while the VM waits for input, read keys from stdin.
    while vm.is_parked() {
        println!("-- parked ({:?}); keys: enter=activate q=cancel wasd=directions",
            vm.park_reason());
        // Engine state snapshot (ip, steps, call stack, menu, cursor, animation)
        // so a parked menu is diagnosable from the run output alone.
        println!("{}", vm.debug_state());
        let Some(evt) = read_key() else { break };
        vm.push_input(evt);
        result = vm.tick();
        if let Err(e) = &result {
            if !e.parked {
                println!("== {} stopped: {}", script, e);
                break;
            }
        }
    }

    for line in vm.take_trace() {
        println!("{}", line);
    }
    match result {
        Ok(()) => println!("== {} finished", script),
        Err(e) if e.parked => println!("== {} parked: {}", script, e),
        Err(e) => println!("== {} stopped: {}", script, e),
    }
}

/// Read one key from stdin and map it to an input event type.
/// Returns `None` at EOF (stdin closed).
fn read_key() -> Option<u32> {
    use ai5_core::input;
    use std::io::Read;
    let mut b = [0u8; 1];
    match std::io::stdin().read(&mut b) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(match b[0] {
            b'\n' | b'\r' => input::ACTIVATE,
            b'q' | 0x1b => input::CANCEL,
            b'w' => input::UP,
            b'a' => input::LEFT,
            b's' => input::DOWN,
            b'd' => input::RIGHT,
            b'l' => input::L,
            _ => input::SPACE,
        }),
    }
}
