//! Runs the real START.MES title script, when game files are available.
//!
//! Skips cleanly unless `YUNO_GAME_DIR` points at a directory holding the
//! original `MES.ARC`, `DATA.ARC` and `BG.ARC`. The run is allowed to stop
//! early, since many syscalls are still stubs. The test checks the trace
//! prefix and that the script reaches the first farcall.

use std::fs::File;
use std::path::PathBuf;

use ai5_core::{Archive, Compression, GameFiles, ParkReason, Vm};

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

// The same script driven in bounded chunks — the streaming path the wasm host
// uses (docs §7, row 27). Budget stops must resume cleanly: the chunked run
// must reach the same park (or finish) as one unbounded run, with the same
// syscall trace.
#[test]
fn start_script_streams_in_chunks() {
    let Some(dir) = std::env::var_os("YUNO_GAME_DIR") else {
        eprintln!("YUNO_GAME_DIR not set; skipping chunked START.MES run");
        return;
    };
    let mut vm = Vm::new(Box::new(DirFiles::open(PathBuf::from(dir.clone()))));
    let mut budget_parks = 0u32;
    let mut chunks = 0u32;
    let mut stop_err: Option<String> = None;
    let mut first = true;
    loop {
        chunks += 1;
        assert!(chunks < 100_000, "chunked START.MES run did not terminate");
        // 1 ms chunks: the whole script runs in ~10 ms, so the budget fires
        // several times mid-run and the resume path gets exercised.
        let r = if first {
            first = false;
            vm.run_mes_bounded("START.MES", 1)
        } else {
            vm.run_bounded(1)
        };
        // A park surfaces as Err(parked) on a fresh run and Ok on a resumed
        // one; the park state tells budget stops from the end either way.
        match r {
            Ok(()) if !vm.is_parked() => break, // script finished
            Err(e) if !e.parked => {
                stop_err = Some(e.message);
                break;
            }
            _ => {
                // Parked: a budget stop keeps streaming; a real park (the
                // menu input wait at the end of the intro) is the end.
                if vm.park_reason() == Some(ParkReason::TimeBudget) {
                    budget_parks += 1;
                } else {
                    break;
                }
            }
        }
    }
    let trace = vm.take_trace();
    eprintln!("chunked: {} chunks, {} budget parks, stop: {:?}",
        chunks, budget_parks, stop_err);

    let mut plain = Vm::new(Box::new(DirFiles::open(PathBuf::from(dir))));
    let plain_result = plain.run_mes("START.MES");
    let plain_trace = plain.take_trace();

    // Same stop, same trace: budget stops changed nothing observable.
    match &stop_err {
        Some(msg) => assert_eq!(
            plain_result.as_ref().err().map(|e| e.message.as_str()),
            Some(msg.as_str()),
            "chunked and unbounded runs stopped with different errors"
        ),
        None => assert_eq!(vm.park_reason(), plain.park_reason()),
    }
    assert_eq!(trace, plain_trace);
    assert!(budget_parks > 0 || chunks == 1, "the budget never fired; the test proves nothing");
}
