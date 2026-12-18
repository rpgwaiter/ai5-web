//! Dump every statement of a MES script, one per line, with full detail for
//! SYS/UTIL params.
use std::fs::File;
use ai5_core::{Archive, Compression};
use ai5_core::mes::{Expr, Param, Statement};

fn fmt_expr(e: &Expr) -> String {
    match e {
        Expr::Imm(v) => format!("imm({v})"),
        Expr::Imm16(v) => format!("imm16({v})"),
        Expr::Imm32(v) => format!("imm32({v:#010x})"),
        Expr::Var16(v) => format!("var16({v})"),
        Expr::Var32(v) => format!("var32({v})"),
        Expr::FlagConst(f) => format!("flag({f})"),
        Expr::FlagExpr(e2) => format!("flag_expr({})", fmt_expr(e2)),
        Expr::Ptr16 { var, off, size } => {
            format!("ptr16(var={var}, off={}, size={size:?})", fmt_expr(off))
        }
        Expr::Ptr32 { var, off, size } => {
            format!("ptr32(var={var}, off={}, size={size:?})", fmt_expr(off))
        }
        Expr::Binary { op, lhs, rhs } => {
            format!("bin({op} {} {})", fmt_expr(lhs), fmt_expr(rhs))
        }
        Expr::Rand(e2) => format!("rand({})", fmt_expr(e2)),
    }
}

fn fmt_param(p: &Param) -> String {
    match p {
        Param::Str(b) => format!("str({:?})", String::from_utf8_lossy(b)),
        Param::Expr(e) => fmt_expr(e),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arc_path = &args[1];
    let name = &args[2];
    // Optional `--from N`: parse from a byte offset (procedure bodies live
    // after the main flow's END).
    let mut from = 0usize;
    if let Some(pos) = args.iter().position(|a| a == "--from") {
        from = args.get(pos + 1).and_then(|v| v.parse().ok()).expect("usage: --from N");
    }
    let mut arc = Archive::open(File::open(arc_path).expect("open")).expect("parse");
    let dec = arc.read_by_name(name, Compression::Lzss).expect("read lzss");
    let script = ai5_core::mes::parse_script(&dec[from..]).expect("parse");
    println!("{}: {} statements", name, script.statements.len());
    for (i, stmt) in script.statements.iter().enumerate() {
        let detail = match stmt {
            Statement::Sys { expr, params } => {
                let ps: Vec<String> = params.iter().map(fmt_param).collect();
                format!("SYS expr={} params=[{}]", fmt_expr(expr), ps.join(", "))
            }
            Statement::Util { params } => {
                let ps: Vec<String> = params.iter().map(fmt_param).collect();
                format!("UTIL params=[{}]", ps.join(", "))
            }
            Statement::JmpMes { params } | Statement::CallMes { params } => {
                let ps: Vec<String> = params.iter().map(fmt_param).collect();
                format!("MES params=[{}]", ps.join(", "))
            }
            Statement::CallProc { params } => {
                let ps: Vec<String> = params.iter().map(fmt_param).collect();
                format!("CALL_PROC params=[{}]", ps.join(", "))
            }
            Statement::DefMenu { skip_addr, params } => {
                let ps: Vec<String> = params.iter().map(fmt_param).collect();
                format!("DEF_MENU skip={skip_addr:#08x} params=[{}]", ps.join(", "))
            }
            _ => format!("{stmt}"),
        };
        println!("[{i:4}] {detail}");
    }
}
