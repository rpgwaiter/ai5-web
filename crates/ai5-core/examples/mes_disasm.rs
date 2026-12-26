//! Dev tool: disassemble a MES script with byte addresses, following jumps.
//!
//! Usage: mes_disasm <archive> <entry> [--from N]
//!
//! Parses linearly from each entry point until END, then follows every
//! JZ/JMP/DEF_PROC/DEF_MENU target so procedure bodies and jump tables get
//! disassembled too.

use std::fs::File;
use ai5_core::{Archive, Compression};
use ai5_core::mes::{self, Expr, Param, Statement};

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

fn fmt_text(s: &str) -> String {
    // Best-effort render: printable ASCII passes through.
    s.chars()
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '\u{fffd}' })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arc_path = &args[1];
    let name = &args[2];
    let mut from = 0usize;
    if let Some(pos) = args.iter().position(|a| a == "--from") {
        from = args.get(pos + 1).and_then(|v| v.parse().ok()).expect("usage: --from N");
    }
    let mut arc = Archive::open(File::open(arc_path).expect("open")).expect("parse");
    let dec = arc.read_by_name(name, Compression::Lzss).expect("read lzss");

    // Worklist of entry points; `done` holds addresses already parsed.
    let mut queue: Vec<usize> = vec![from];
    let mut done: Vec<usize> = Vec::new();
    let mut out: Vec<String> = Vec::new();

    while let Some(start) = queue.pop() {
        if done.contains(&start) || start > dec.len() {
            continue;
        }
        done.push(start);
        let mut addr = start;
        loop {
            let (stmt, next) = match mes::parse_statement_at(&dec, addr) {
                Ok(v) => v,
                Err(e) => {
                    out.push(format!("{addr:08x}  <parse error: {}>", e.message));
                    break;
                }
            };
            let mut line = format!("{addr:08x}  {stmt}");
            match &stmt {
                Statement::Zenkaku { text, .. } => {
                    line = format!("{addr:08x}  ZENKAKU {:?}", fmt_text(text));
                }
                Statement::Hankaku { text, .. } => {
                    line = format!("{addr:08x}  HANKAKU {:?}", fmt_text(text));
                }
                Statement::Jz { addr: t, expr } => {
                    line = format!("{addr:08x}  JZ({}) -> {t:#08x}", fmt_expr(expr));
                    queue.push(*t);
                }
                Statement::Jmp { addr: t } => {
                    line = format!("{addr:08x}  JMP -> {t:#08x}");
                    queue.push(*t);
                }
                Statement::DefMenu { skip_addr, params } => {
                    line = format!(
                        "{addr:08x}  DEF_MENU({}) skip={skip_addr:#08x}",
                        params.iter().map(fmt_param).collect::<Vec<_>>().join(", ")
                    );
                    queue.push(*skip_addr);
                }
                Statement::DefProc { skip_addr, no_expr } => {
                    line = format!(
                        "{addr:08x}  DEF_PROC(no={}) body={next:#08x} skip={skip_addr:#08x}",
                        fmt_expr(no_expr)
                    );
                    queue.push(*skip_addr);
                    queue.push(next); // body starts right after the statement
                }
                Statement::Sys { expr, params } => {
                    line = format!(
                        "{addr:08x}  SYS {} params=[{}]",
                        fmt_expr(expr),
                        params.iter().map(fmt_param).collect::<Vec<_>>().join(", ")
                    );
                }
                Statement::CallProc { params } => {
                    line = format!(
                        "{addr:08x}  CALL_PROC params=[{}]",
                        params.iter().map(fmt_param).collect::<Vec<_>>().join(", ")
                    );
                }
                Statement::Util { params } => {
                    line = format!(
                        "{addr:08x}  UTIL params=[{}]",
                        params.iter().map(fmt_param).collect::<Vec<_>>().join(", ")
                    );
                }
                Statement::SetVar16 { var_no, values } => {
                    line = format!(
                        "{addr:08x}  SET_VAR16({var_no:#04x}) = [{}]",
                        values.iter().map(fmt_expr).collect::<Vec<_>>().join(", ")
                    );
                }
                Statement::Ptr16Set16 { var_no, off_expr, values } => {
                    line = format!(
                        "{addr:08x}  PTR16_SET16(var={var_no:#04x}, off={}) = [{}]",
                        fmt_expr(off_expr),
                        values.iter().map(fmt_expr).collect::<Vec<_>>().join(", ")
                    );
                }
                _ => {}
            }
            out.push(line);
            addr = next;
            if matches!(stmt, Statement::End) {
                break;
            }
            if addr >= dec.len() {
                break;
            }
        }
    }

    out.sort();
    for l in out {
        println!("{l}");
    }
}