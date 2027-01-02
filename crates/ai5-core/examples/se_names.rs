//! Scan a MES archive for Audio syscalls (SYS 5) that request `seNN.wav`
//! names; histogram the requested ids. Usage:
//!   cargo run -p ai5-core --example se_names -- Games/YUNO/MES.ARC
use ai5_core::{lzss, mes, Archive};
use std::collections::BTreeMap;
use std::fs::File;

fn scan(data: &[u8], out: &mut BTreeMap<u16, u32>, other: &mut Vec<String>) {
    let mut cur = 0usize;
    let mut guard = 0;
    while cur < data.len() && guard < 100_000 {
        guard += 1;
        match mes::parse_statement_at(data, cur) {
            Ok((stmt, next)) => {
                if let mes::Statement::Sys { expr, params } = &stmt {
                    if matches!(expr.as_ref(), mes::Expr::Imm(5)) {
                        for p in params {
                            if let mes::Param::Str(s) = p {
                                let name = String::from_utf8_lossy(s).to_lowercase();
                                // bare seNN.wav -> id NN
                                let stem = name.trim_end_matches(".wav");
                                if let Some(d) = stem.strip_prefix("se") {
                                    if !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) {
                                        *out.entry(d.parse().unwrap()).or_default() += 1;
                                    }
                                } else {
                                    other.push(name);
                                }
                            }
                        }
                    }
                }
                if next <= cur {
                    break;
                }
                cur = next;
            }
            Err(_) => break,
        }
    }
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: se_names <MES.ARC>");
    let mut arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    let mut ids: BTreeMap<u16, u32> = BTreeMap::new();
    let mut other: Vec<String> = Vec::new();
    for i in 0..arc.entries().len() {
        let raw = arc.read(i, ai5_core::Compression::Lzss).expect("read");
        scan(&raw, &mut ids, &mut other);
    }
    let total: u32 = ids.values().sum();
    println!("seNN.wav requests: {total} across {} distinct ids", ids.len());
    for (id, n) in &ids {
        println!("  se{id:02}.wav  x{n}");
    }
    if !other.is_empty() {
        other.sort();
        other.dedup();
        println!("other SE names: {other:?}");
    }
}