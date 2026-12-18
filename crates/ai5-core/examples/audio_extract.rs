// Dev tool: extract the audio entries (WAV files) from a game archive
// (MUSIC.ARC / EFFECT.ARC) and write them as loose files plus a JSON
// manifest. C opens these archives with ARCHIVE_RAW and hands the entries
// straight to SDL_mixer (`Mix_LoadWAV_RW` in `src/audio_sdl_mixer.c`); the
// browser equivalent is Web Audio's decodeAudioData, fetching one track at
// a time — the 1.8 GB MUSIC.ARC never enters the page.
//
// Usage: cargo run -p ai5-core --example audio_extract -- <archive> <outdir>
// Output is game-derived and must stay out of the repo (see .gitignore).

use std::fs;
use std::path::Path;

use ai5_core::{Archive, Compression};

fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("usage: audio_extract <archive> <outdir>");
        std::process::exit(2);
    }
    let file = fs::File::open(&args[0]).unwrap_or_else(|e| {
        eprintln!("cannot open {}: {}", args[0], e);
        std::process::exit(1);
    });
    let mut arc = Archive::open(file).unwrap_or_else(|e| {
        eprintln!("cannot parse {}: {}", args[0], e);
        std::process::exit(1);
    });
    let out = Path::new(&args[1]);
    fs::create_dir_all(out).unwrap_or_else(|e| {
        eprintln!("cannot create {}: {}", args[1], e);
        std::process::exit(1);
    });

    let mut manifest = String::from("{\n  \"source\": ");
    manifest.push_str(&json_string(&Path::new(&args[0]).file_name().unwrap().to_string_lossy()));
    manifest.push_str(",\n  \"files\": [\n");

    let n = arc.entries().len();
    let mut written = 0;
    let mut total = 0u64;
    for i in 0..n {
        let name = arc.entries()[i].name_lossy();
        // C opens BGM/SE archives ARCHIVE_RAW: entries are stored
        // uncompressed and are already WAV files.
        let data = arc.read(i, Compression::Raw).unwrap_or_else(|e| {
            eprintln!("cannot read {name}: {e}");
            std::process::exit(1);
        });
        // Verify the RIFF/WAVE magic. C hands anything else to SDL_mixer,
        // but the browser decodes plain PCM WAV only.
        if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
            eprintln!("skipping {name}: not a RIFF/WAVE file");
            continue;
        }
        let path = out.join(&name);
        fs::write(&path, &data).unwrap_or_else(|e| {
            eprintln!("cannot write {}: {e}", path.display());
            std::process::exit(1);
        });
        manifest.push_str(&format!(
            "    {{ \"name\": {}, \"size\": {} }},\n",
            json_string(&name),
            data.len()
        ));
        written += 1;
        total += data.len() as u64;
    }
    if manifest.ends_with(",\n") {
        manifest.truncate(manifest.len() - 2);
    }
    manifest.push_str("\n  ]\n}\n");
    fs::write(out.join("manifest.json"), &manifest).unwrap_or_else(|e| {
        eprintln!("cannot write manifest.json: {e}");
        std::process::exit(1);
    });
    println!("wrote {written} WAV files, {total} bytes to {}", args[1]);
}