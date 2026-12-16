use std::fs::File;
use ai5_core::{Archive, Compression};

/// Simple expression evaluator for constant SYS/UTIL numbers.
/// Returns Some(value) if the expression is a constant (Imm/Imm16/FlagConst), None otherwise.
fn eval_expr_const(expr: &ai5_core::mes::Expr) -> Option<u16> {
    match expr {
        ai5_core::mes::Expr::Imm(v) => Some(*v as u16),
        ai5_core::mes::Expr::Imm16(v) => Some(*v as u16),
        ai5_core::mes::Expr::FlagConst(f) => Some(*f as u16), // Flags assumed 0 for startup
        _ => None, // Binary, Var16/32, Ptr, Rand - not constant
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arc_path = &args[1];
    let name = &args[2];
    let _n: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(256);
    
    let mut arc = Archive::open(File::open(arc_path).expect("open")).expect("parse");
    let raw = arc.read_by_name(name, Compression::Raw).expect("read raw");
    let dec = arc.read_by_name(name, Compression::Lzss).expect("read lzss");
    println!("{}: raw {} bytes, decompressed {} bytes", name, raw.len(), dec.len());
    
    match ai5_core::mes::parse_script(&dec) {
        Ok(script) => {
            println!("Parsed {} statements", script.statements.len());
            
            let mut sys_numbers: Vec<(u16, bool)> = Vec::new();
            let mut util_numbers: Vec<(u16, bool)> = Vec::new();
            
            for (i, stmt) in script.statements.iter().enumerate() {
                match stmt {
                    ai5_core::mes::Statement::Sys { expr, .. } => {
                        if let Some(val) = eval_expr_const(expr) {
                            println!("SYS {} at line {}", val, i);
                            sys_numbers.push((val, true));
                        } else {
                            println!("SYS <non-const> at line {}", i);
                            sys_numbers.push((0, false));
                        }
                    },
                    ai5_core::mes::Statement::Util { params, .. } => {
                        if let Some(param) = params.first() {
                            match param {
                                ai5_core::mes::Param::Expr(e) => {
                                    if let Some(val) = eval_expr_const(e) {
                                        println!("UTIL {} at line {}", val, i);
                                        util_numbers.push((val, true));
                                    } else {
                                        println!("UTIL <non-const> at line {}", i);
                                        util_numbers.push((0, false));
                                    }
                                },
                                ai5_core::mes::Param::Str(_) => {}
                            }
                        }
                    },
                    _ => {}
                }
            }
            
            // Count distinct numbers (using actual values)
            let distinct_sys: Vec<u16> = sys_numbers.iter()
                .filter(|(n, _)| *n != 0) // Skip non-const entries
                .map(|(n, _)| *n)
                .collect();
            let distinct_util: Vec<u16> = util_numbers.iter()
                .filter(|(n, _)| *n != 0) // Skip non-const entries
                .map(|(n, _)| *n)
                .collect();
            
            println!("\n=== SUMMARY ===");
            println!("SYS count (including non-const): {}", sys_numbers.len());
            println!("Distinct SYS numbers: {:?}", distinct_sys);
            println!("UTIL count (including non-const): {}", util_numbers.len());
            println!("Distinct UTIL numbers: {:?}", distinct_util);
        },
        Err(e) => println!("Parse error: {}", e),
    }
}
