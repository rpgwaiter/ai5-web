//! Run a MES script from a YU-NO game directory and print the syscall trace.
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example run_script -- START.MES
//! ```
//!
//! Each SYS/UTIL call prints one line with its parameters and outcome.
//! `STUB` means the step was skipped. `ERROR` means the run stopped there.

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
    let result = vm.run_mes(&script);

    for line in vm.take_trace() {
        println!("{}", line);
    }
    match result {
        Ok(()) => println!("== {} finished", script),
        Err(e) => println!("== {} stopped: {}", script, e),
    }
}
