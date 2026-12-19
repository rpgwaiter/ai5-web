//! Dev tool: play a VGM through the OPNA and report what came out.
//!
//! Usage: `cargo run -p opna --example vgm_probe -- <file.vgm> [seconds]`
//!
//! Prints per-second RMS of the stereo mix and a crude pitch estimate
//! (zero-crossing rate of the left channel). Use it to sanity-check a rip:
//! music should show varying energy and zero-crossing rates in musical
//! ranges, not flat silence or noise-like values.

use opna::vgm::VgmPlayer;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: vgm_probe <file.vgm> [seconds]");
    let seconds: u32 = args.next().map(|s| s.parse().unwrap_or(30)).unwrap_or(30);

    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        std::process::exit(1);
    });
    let mut player = match VgmPlayer::new(bytes) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cannot parse {path}: {e:?}");
            std::process::exit(1);
        }
    };

    // 44.1 kHz VGM samples; the chip emits one output sample per VGM sample.
    let rate = 44_100usize;
    let chunk = 4096usize;
    let mut buf = vec![0i16; chunk * 2];
    let mut left_prev = 0i16;
    let mut crossings = 0u64;
    let mut samples_in_sec = 0usize;
    let mut sec = 0u32;
    let mut rms_acc = 0f64;
    let mut n_acc = 0u64;

    println!("sec   rms     zcr_hz");
    loop {
        let n = player.generate(&mut buf, chunk as u32);
        if n == 0 {
            break; // end of stream (no loop set)
        }
        let frames = n as usize;
        for i in 0..frames {
            let l = buf[2 * i];
            let r = buf[2 * i + 1];
            rms_acc += ((l as f64) * (l as f64) + (r as f64) * (r as f64)) / 2.0;
            n_acc += 1;
            // crude pitch: count sign changes of the left channel
            if (l >= 0) != (left_prev >= 0) {
                crossings += 1;
            }
            left_prev = l;
            samples_in_sec += 1;
            if samples_in_sec == rate {
                samples_in_sec = 0;
                let rms = (rms_acc / n_acc as f64).sqrt();
                // zero crossings happen twice per cycle
                let hz = crossings as f64 * rate as f64 / 2.0 / rate as f64;
                let _ = hz;
                println!(
                    "{sec:3}   {:7.1}   {:7.1}",
                    rms,
                    crossings as f64 / 2.0 // cycles in the window ~ Hz at 44.1k/2 crossings-per-cycle... see below
                );
                crossings = 0;
                rms_acc = 0.0;
                n_acc = 0;
                sec += 1;
                if sec >= seconds {
                    break;
                }
            }
        }
        if sec >= seconds {
            break;
        }
    }
    // NOTE: zero crossings per second = 2 * frequency, so Hz = crossings/2.
    // (The printed column is already crossings/2.)
}