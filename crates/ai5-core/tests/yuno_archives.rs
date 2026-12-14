//! Integration tests against the user's own YU-NO files.
//!
//! These are skipped unless the `YUNO_GAME_DIR` environment variable points at
//! a directory containing the original `Games/YUNO` files. Run with:
//!
//! ```sh
//! YUNO_GAME_DIR=/path/to/Games/YUNO cargo test -p ai5-core --test yuno_archives
//! ```

use std::fs::File;
use std::path::{Path, PathBuf};

use ai5_core::{Archive, Compression};

fn game_dir() -> Option<PathBuf> {
    std::env::var_os("YUNO_GAME_DIR").map(PathBuf::from)
}

fn open(dir: &Path, name: &str) -> Archive<File> {
    let file = File::open(dir.join(name)).unwrap_or_else(|e| panic!("open {name}: {e}"));
    Archive::open(file).unwrap_or_else(|e| panic!("parse {name}: {e}"))
}

#[test]
fn bg_archive_index_parses() {
    let Some(dir) = game_dir() else {
        eprintln!("YUNO_GAME_DIR not set; skipping");
        return;
    };
    let arc = open(&dir, "zBG.ARC");
    assert!(!arc.entries().is_empty());
    assert_eq!(arc.archive_size(), std::fs::metadata(dir.join("zBG.ARC")).unwrap().len());
}

#[test]
fn data_archive_reads_lzss_entry() {
    let Some(dir) = game_dir() else {
        eprintln!("YUNO_GAME_DIR not set; skipping");
        return;
    };
    let mut arc = open(&dir, "zDATA.ARC");
    let first = arc.entries()[0].name_lossy();
    let bytes = arc.read(0, Compression::Lzss).expect("read first entry");
    assert!(!bytes.is_empty(), "entry {first:?} decompressed to nothing");
}

#[test]
fn mes_archive_scripts_parse() {
    let Some(dir) = game_dir() else {
        eprintln!("YUNO_GAME_DIR not set; skipping");
        return;
    };
    let mut arc = open(&dir, "MES.ARC");
    let names: Vec<String> = arc.entries().iter().map(|e| e.name_lossy()).collect();
    let mut failures = Vec::new();
    for name in &names {
        let bytes = arc.read_by_name(name, Compression::Lzss).expect("read script");
        if let Err(e) = ai5_core::mes::parse_script(&bytes) {
            failures.push(format!("{name}: {e:?}"));
        }
    }
    assert!(failures.is_empty(), "{} of {} scripts failed:\n{}", failures.len(), names.len(), failures.join("\n"));
}

#[test]
fn bg_archive_gp8_entry_decodes() {
    let Some(dir) = game_dir() else {
        eprintln!("YUNO_GAME_DIR not set; skipping");
        return;
    };
    let mut arc = open(&dir, "BG.ARC");
    let index = arc
        .entries()
        .iter()
        .position(|e| e.name_lossy().to_ascii_uppercase().ends_with(".GP8"))
        .expect("BG.ARC has a .GP8 entry");
    let name = arc.entries()[index].name_lossy();
    // GP8 entries are stored raw: gp8::decode LZSS-decodes only the pixel tail.
    let bytes = arc.read(index, Compression::Raw).expect("read GP8 entry");
    let img = ai5_core::gp8::decode(&bytes).unwrap_or_else(|e| panic!("decode {name:?}: {e}"));
    assert!(img.width > 0 && img.height > 0, "{name:?} has zero dimension");
    assert_eq!(
        img.pixels.len(),
        img.width as usize * img.height as usize,
        "{name:?} pixel buffer length"
    );
    assert!(img.pixels.iter().any(|&p| p != 0), "{name:?} pixel buffer is all zeros");
}
