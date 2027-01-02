//! Scan MES scripts for Audio syscalls (SYS 5) and dump their params.
//! Usage: cargo run -p ai5-core --example se_scan -- <file-or-dir> [...]

use ai5_core::mes;
use std::path::Path;

fn scan(data: &[u8], label: &str, out: &mut Vec<String>) {
    // Walk the script: MES scripts are a sequence of statements from
    // start_address; use the parser's statement-at walker like the VM does.
    // Simplest robust approach: try parse_statement_at at each offset the
    // parser chain yields. But we don't have a full-script parser entry here,
    // so scan linearly for Sys statements via the public parser.
    let mut off = 0usize;
    // MES files start with a header? The VM runs from Memory at an offset;
    // try parsing statements from 0 and also from common header sizes.
    for start in [0usize] {
        let mut cur = start;
        let mut guard = 0;
        while cur < data.len() && guard < 100_000 {
            guard += 1;
            match mes::parse_statement_at(data, cur) {
                Ok((stmt, next)) => {
                    if let mes::Statement::Sys { expr, params } = &stmt {
                        // expr should be Imm(5) for Audio
                        let is_audio = matches!(expr.as_ref(), mes::Expr::Imm(5));
                        if is_audio {
                            let mut parts = vec![format!("{label}@{cur:#x} SYS5")];
                            for p in params {
                                match p {
                                    mes::Param::Str(s) => {
                                        parts.push(format!(
                                            "STR({})",
                                            String::from_utf8_lossy(s)
                                                .replace('\n', "\\n")
                                        ));
                                    }
                                    mes::Param::Expr(e) => parts.push(format!("EXPR({e})")),
                                }
                            }
                            out.push(parts.join(" "));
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
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = Vec::new();
    for a in &args {
        let p = Path::new(a);
        if p.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(p)
                .expect("read dir")
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .collect();
            entries.sort();
            for f in entries {
                if f.extension().map(|x| x == "MES").unwrap_or(false) {
                    let raw = std::fs::read(&f).expect("read");
                    // PC-98 container MES files are byte-aligned LZSS like
                    // the Windows MES.ARC entries; decompress, fall back raw.
                    let dec = ai5_core::lzss::decompress(&raw);
                    let data = if dec.len() > raw.len() / 4 || !dec.is_empty() && raw[0] >= 0x80 {
                        &dec[..]
                    } else {
                        &raw[..]
                    };
                    scan(data, &f.file_name().unwrap().to_string_lossy(), &mut out);
                }
            }
        } else {
            let raw = std::fs::read(p).expect("read");
            let dec = ai5_core::lzss::decompress(&raw);
            let data = if raw[0] >= 0x80 { &dec[..] } else { &raw[..] };
            scan(data, a, &mut out);
        }
    }
    for line in &out {
        println!("{line}");
    }
    eprintln!("{} audio syscalls", out.len());
}