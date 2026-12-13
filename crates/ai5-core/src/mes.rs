//! MES script parser for YU-NO (elf Classics table).
//!
//! Ported from `libai5/src/mes/parse.c` (`_mes_parse_expression`,
//! `_mes_parse_statement`, `mes_parse_statements`) and the YU-NO opcode tables
//! `CLASSICS_*` in `libai5/src/mes/codes.c`. Only the elf Classics (YU-NO)
//! tables are implemented; the AIWIN (`aiw_*`) format is not.
//!
//! Scripts are a flat byte stream of statements. Each statement starts with a
//! one-byte opcode. Expressions are postfix (RPN) byte streams, terminated by
//! `0xFF`. Jump addresses are absolute byte offsets within the script.

use std::fmt;

/// Maximum expression stack depth (matches the reference parser).
const EXPR_STACK_MAX: usize = 4096;

/// Parse error with the script address where it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MesError {
    pub address: usize,
    pub message: String,
}

impl fmt::Display for MesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at 0x{:08x}: {}", self.address, self.message)
    }
}

impl std::error::Error for MesError {}

/// Width of a memory read or write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrSize {
    Byte,
    Word,
    Dword,
}

/// Binary or unary operator of an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    And,
    Or,
    BitAnd,
    BitIor,
    BitXor,
    Lt,
    Gt,
    Lte,
    Gte,
    Eq,
    Neq,
}

/// Expression tree node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// Immediate byte. Opcodes `0x00..=0x7f` are literal values.
    Imm(u8),
    Imm16(u16),
    Imm32(u32),
    /// Variable reads (`GET_VAR16` / `GET_VAR32`), 8-bit index.
    Var16(u8),
    Var32(u8),
    /// Flag read with a constant 16-bit index.
    FlagConst(u16),
    /// Flag read with an expression-computed index.
    FlagExpr(Box<Expr>),
    /// Memory read through a pointer variable.
    Ptr16 { var: u8, off: Box<Expr>, size: PtrSize },
    Ptr32 { var: u8, off: Box<Expr>, size: PtrSize },
    /// Binary operator: `lhs OP rhs`. `lhs` was pushed first in RPN.
    Binary { op: BinOp, lhs: Box<Expr>, rhs: Box<Expr> },
    /// `RAND`: a single operand in YU-NO.
    Rand(Box<Expr>),
}

/// Parameter of a `SYS`, `CALL_*`, `DEF_MENU` or `UTIL` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    /// String bytes, with `\n`/`\t`/`\\` escaped as in the reference output.
    Str(Vec<u8>),
    Expr(Expr),
}
