//! Scan one MES archive entry for Audio syscalls (SYS 5) and print each with
//! a little surrounding context. Usage:
//!   cargo run -p ai5-core --example mes_se -- Games/YUNO/MES.ARC MENU.MES
use ai5_core::{mes, Archive, Compression};
use std::fs::File;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: mes_se <archive> <entry>");
    let entry = args.next().expect("usage: mes_se <archive> <entry>");
    let mut arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    let data = arc.read_by_name(&entry, Compression::Lzss).expect("read entry");
    println!("{}: {} bytes, scanning…", entry, data.len());
    let mut cur = 0usize;
    let mut guard = 0;
    let mut hits = 0;
    while cur < data.len() && guard < 200_000 {
        guard += 1;
        match mes::parse_statement_at(&data, cur) {
            Ok((stmt, next)) => {
                if let mes::Statement::Sys { expr, params } = &stmt {
                    if matches!(expr.as_ref(), mes::Expr::Imm(5)) {
                        // Audio syscall: dump the params (first string = name).
                        let mut parts = vec![format!("@{cur:#06x} SYS5")];
                        for p in params {
                            match p {
                                mes::Param::Str(s) => parts.push(format!(
                                    "STR({:?})",
                                    String::from_utf8_lossy(s)
                                )),
                                mes::Param::Expr(e) => parts.push(format!("EXPR({e})")),
                            }
                        }
                        println!("{}", parts.join(" "));
                        hits += 1;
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
    eprintln!("{hits} audio syscalls in {entry}");
}