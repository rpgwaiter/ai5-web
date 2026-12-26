//! Bake the Hoot drum kit into a sample-memory image for the web player.
//!
//! Usage: kit_encode <drum_samples_dir> <out.bin>
//! Reads 2608_<name>.wav for each kit drum, delta-encodes them into the
//! chip's preset percussion regions, and writes a SAMPLE_MEM_SIZE image.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args.first().cloned().unwrap_or_else(|| "drum_samples".into());
    let out = args.get(1).cloned().unwrap_or_else(|| "kit.bin".into());
    let names = ["bd", "sd", "top", "hh", "tom", "rim"];
    let mut wavs: Vec<(&str, Vec<u8>)> = Vec::new();
    for name in names {
        let path = format!("{dir}/2608_{name}.wav");
        wavs.push((Box::leak(name.to_string().into_boxed_str()), std::fs::read(&path)
            .unwrap_or_else(|e| panic!("read {path}: {e}"))));
    }
    let refs: Vec<(&str, &[u8])> = wavs.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let img = pmd::kit_image(&refs).expect("kit image");
    std::fs::write(&out, &img).expect("write");
    eprintln!("wrote {out} ({} bytes)", img.len());
}
