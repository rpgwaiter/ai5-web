//! Temporary diagnostic: decompress every script in a MES archive and collect
//! the audio-style track names it references (runs of ASCII that end in
//! .wav/.ogg or mention VOICE/SFX). Answers "which audio clips do the scripts
//! actually ask for, and on whose behalf".
//!
//! ```text
//! YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -p ai5-core --example voice_scan -- Games/YUNO/zMES.ARC
//! ```

use std::collections::BTreeMap;
use std::fs::File;

use ai5_core::{Archive, Compression};

fn main() {
    let path = std::env::args().nth(1).expect("usage: voice_scan <archive>");
    let mut arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    let n = arc.entries().len();

    // name -> number of scripts referencing it
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    for i in 0..n {
        // Scripts are LZSS; tolerate raw/uncompressed entries by falling back.
        let data = arc
            .read(i, Compression::Lzss)
            .unwrap_or_else(|_| arc.read(i, Compression::Raw).unwrap_or_default());

        // Walk runs of audio-name characters; NUL / Shift-JIS bytes break them.
        let mut run = String::new();
        let flush = |run: &mut String, counts: &mut BTreeMap<String, usize>| {
            if run.len() >= 3 {
                let lower = run.to_lowercase();
                let audio = lower.ends_with(".wav")
                    || lower.ends_with(".ogg")
                    || lower.contains("voice")
                    || lower.contains("sfx")
                    || lower.contains("bgm")
                    || lower.contains("se");
                if audio {
                    *counts.entry(run.clone()).or_insert(0) += 1;
                }
            }
            run.clear();
        };
        for &b in &data {
            if b.is_ascii_graphic() || b == b'\\' || b == b'_' || b == b'.' || b == b'/' || b == b'-' {
                run.push(b as char);
            } else {
                flush(&mut run, &mut counts);
            }
        }
        flush(&mut run, &mut counts);
    }

    println!("{} entries scanned", n);
    // Most-referenced first; show the reference count.
    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (name, c) in rows {
        println!("{:4}  {}", c, name);
    }
}
