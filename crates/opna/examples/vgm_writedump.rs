//! Dump a VGM rip's YM2608 register-write stream for A/B replay through
//! another emulator — e.g. libopna from 98fmplayer, to compare how the two
//! code paths scale FM vs SSG on the same data.
//!
//! Usage:
//!   vgm_writedump <track.vgm> [--out OUT.txt] [--secs N]
//!
//! Output: one line per chip write, `<frame> <addr> <data>`, where `frame`
//! is the libopna frame index (libopna runs at SRATE = 55467 = the FM-engine
//! rate; frame = native_sample * 55467 / 998400), in playback order. A final
//! `TOTAL <frames>` line gives the rendered length. Writes land on frame
//! boundaries exactly the way the rip's waits schedule them.

use opna::vgm::{VgmHeader, VgmPlayer};
use std::path::PathBuf;

const NATIVE_RATE: u64 = 998_400;
/// libopna's playback rate: `SRATE = 55467` in 98fmplayer's
/// `common/fmplayer_work_opna.c` (the FM-engine clock, 998400/18).
const LIBOPNA_RATE: u64 = 55_467;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut vgm_path: Option<PathBuf> = None;
    let mut out_path = PathBuf::from("vgm_writes.txt");
    let mut secs: f64 = 60.0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out_path = PathBuf::from(&args[i]);
            }
            "--secs" => {
                i += 1;
                secs = args[i].parse().unwrap_or(60.0);
            }
            other => vgm_path = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    let vgm_path = match vgm_path {
        Some(p) => p,
        None => {
            eprintln!("usage: vgm_writedump <track.vgm> [--out OUT.txt] [--secs N]");
            std::process::exit(2);
        }
    };
    let data = std::fs::read(&vgm_path).expect("read vgm");
    let header = VgmHeader::parse(&data).expect("parse vgm header");
    let rate = if header.rate == 0 { 44100 } else { header.rate };
    // Same bounded window vgm_compare uses, so the two renders line up.
    let cap = (rate * secs as u32).min(rate * 60);
    let frames = if header.total_samples > 0 && header.total_samples < rate * 600 {
        header.total_samples.min(cap)
    } else {
        cap
    };

    let mut p = VgmPlayer::new(data).expect("player");
    p.chip_mut().set_trace_writes(true);
    let mut buf = vec![0i16; frames as usize * 2];
    let got = p.generate(&mut buf, frames);

    let log = p.chip_mut().take_write_log();
    let mut out = String::with_capacity(log.len() * 24 + 32);
    for (nat, addr, d) in &log {
        let frame = (nat * LIBOPNA_RATE / NATIVE_RATE) as u32;
        out.push_str(&format!("{frame} {addr:#05x} {d:#04x}\n"));
    }
    // `got` counts output frames at the VGM's rate; convert to libopna frames.
    out.push_str(&format!("TOTAL {}\n", got as u64 * LIBOPNA_RATE / u64::from(rate)));
    std::fs::write(&out_path, out).expect("write");
    println!(
        "wrote {} writes + TOTAL to {} ({} output frames @ {} Hz)",
        log.len(),
        out_path.display(),
        got,
        rate
    );
}