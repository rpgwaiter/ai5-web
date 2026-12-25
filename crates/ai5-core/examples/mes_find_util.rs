//! Dev tool: histogram every UTIL number seen in an archive's main flows,
//! plus sample params (encoding sanity check) and hits for requested numbers.
//!
//! Usage: mes_find_util <archive> [util_no ...]
//! Caveat: `mes::parse_script` stops at the main flow's END, so procedure
//! bodies that live after END are NOT searched.

use std::collections::HashMap;
use std::env;
use std::fs::File;
use ai5_core::{Archive, Compression};
use ai5_core::mes::{Expr, Param, Statement};

fn util_const(p: &Param) -> Option<u32> {
    match p {
        Param::Expr(Expr::Imm(v)) => Some(*v as u32),
        Param::Expr(Expr::Imm16(v)) => Some(*v as u32),
        Param::Expr(Expr::Imm32(v)) => Some(*v),
        _ => None,
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let path = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .expect("usage: mes_find_util <archive> [util_no ...]");
    let targets: Vec<u32> = args[1..].iter().filter_map(|a| a.parse().ok()).collect();
    let mut arc = Archive::open(File::open(&path).expect("open")).expect("parse");
    let names: Vec<String> = arc.entries().iter().map(|e| e.name_lossy()).collect();
    let mut hist: HashMap<u32, usize> = HashMap::new();
    let mut nonconst = 0usize;
    let mut samples = 0usize;
    let mut target_hits: Vec<(String, u32)> = Vec::new();
    for name in &names {
        let dec = match arc.read_by_name(name.as_str(), Compression::Lzss) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let script = match ai5_core::mes::parse_script(&dec) {
            Ok(s) => s,
            Err(_) => continue,
        };
        for stmt in script.statements.iter() {
            if let Statement::Util { params } = stmt {
                if samples < 5 {
                    println!("SAMPLE {name}: {params:?}");
                    samples += 1;
                }
                match params.first().and_then(util_const) {
                    Some(no) => {
                        *hist.entry(no).or_default() += 1;
                        if targets.contains(&no) {
                            target_hits.push((name.clone(), no));
                        }
                    }
                    None => nonconst += 1,
                }
            }
        }
    }
    let mut keys: Vec<u32> = hist.keys().copied().collect();
    keys.sort();
    for k in keys {
        println!("UTIL {k}: {}", hist[&k]);
    }
    println!("--- const total: {}, non-const: {} ---", hist.values().sum::<usize>(), nonconst);
    for (name, no) in &target_hits {
        println!("HIT {name} UTIL {no}");
    }
}