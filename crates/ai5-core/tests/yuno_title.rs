//! Runs the real START.MES title script, when game files are available.
//!
//! Skips cleanly unless `YUNO_GAME_DIR` points at a directory holding the
//! original `MES.ARC`, `DATA.ARC` and `BG.ARC`. The run is allowed to stop
//! early, since many syscalls are still stubs. The test checks the trace
//! prefix and that the script reaches the first farcall.

use std::fs::File;
use std::path::PathBuf;

use ai5_core::{Archive, Compression, GameFiles, Vm};

struct DirFiles {
    dir: PathBuf,
    mes: Archive<File>,
    data: Archive<File>,
    bg: Archive<File>,
}

impl DirFiles {
    fn open(dir: PathBuf) -> Self {
        let open = |name: &str| Archive::open(File::open(dir.join(name)).unwrap()).unwrap();
        Self {
            mes: open("MES.ARC"),
            data: open("DATA.ARC"),
            bg: open("BG.ARC"),
            dir,
        }
    }
}

fn entry(arc: &mut Archive<File>, name: &str, c: Compression) -> Option<Vec<u8>> {
    arc.read_by_name(&name.to_ascii_uppercase(), c).ok()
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

#[test]
fn start_script_reaches_farcall() {
    let Some(dir) = std::env::var_os("YUNO_GAME_DIR") else {
        eprintln!("YUNO_GAME_DIR not set; skipping START.MES run");
        return;
    };
    let mut vm = Vm::new(Box::new(DirFiles::open(PathBuf::from(dir))));
    let result = vm.run_mes("START.MES");
    let trace = vm.take_trace();
    for line in &trace {
        eprintln!("{}", line);
    }
    eprintln!("result: {:?}", result.as_ref().err().map(|e| e.message.clone()));

    assert!(trace.first().is_some_and(|l| l.starts_with("SYS 9 ")), "trace: {:?}", trace);
    assert!(trace.iter().any(|l| l.starts_with("SYS 7 ")), "def.mes was not loaded");
    assert!(trace.iter().any(|l| l.starts_with("SYS 13 ")), "farcall into def.mes not reached");
}
