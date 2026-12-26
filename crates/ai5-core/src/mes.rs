//! MES script parser for YU-NO (elf Classics table).
//!
//! Ported from `libai5/src/mes/parse.c` (`_mes_parse_expression`,
//! `_mes_parse_statement`, `mes_parse_statements`) and the YU-NO opcode tables
//! `CLASSICS_*` in `libai5/src/mes/codes.c`.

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

impl fmt::Display for BinOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BinOp::Plus => write!(f, "+"),
            BinOp::Minus => write!(f, "-"),
            BinOp::Mul => write!(f, "*"),
            BinOp::Div => write!(f, "/"),
            BinOp::Mod => write!(f, "%"),
            BinOp::And => write!(f, "&"),
            BinOp::Or => write!(f, "|"),
            BinOp::BitAnd => write!(f, "bit&"),
            BinOp::BitIor => write!(f, "bit|"),
            BinOp::BitXor => write!(f, "^"),
            BinOp::Lt => write!(f, "<"),
            BinOp::Gt => write!(f, ">"),
            BinOp::Lte => write!(f, "<="),
            BinOp::Gte => write!(f, ">="),
            BinOp::Eq => write!(f, "=="),
            BinOp::Neq => write!(f, "!="),
        }
    }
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

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Expr::Imm(v) => write!(f, "{v:#04x}"),
            Expr::Imm16(v) => write!(f, "{v:#06x}"),
            Expr::Imm32(v) => write!(f, "{v:#08x}"),
            Expr::Var16(v) => write!(f, "VAR_16({v})"),
            Expr::Var32(v) => write!(f, "VAR_32({v})"),
            Expr::FlagConst(v) => write!(f, "FLAG({v})"),
            Expr::FlagExpr(e) => write!(f, "FLAG({e})"),
            Expr::Ptr16 { var, off, .. } => write!(f, "PTR_16({var}, {off})"),
            Expr::Ptr32 { var, off, .. } => write!(f, "PTR_32({var}, {off})"),
            Expr::Binary { op, lhs, rhs } => {
                write!(f, "({} {} {})", lhs, op, rhs)
            }
            Expr::Rand(e) => write!(f, "RAND({e})"),
        }
    }
}

/// Parameter of a `SYS`, `CALL_*`, `DEF_MENU` or `UTIL` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    /// String bytes, with `\n`/`\t`/`\\` escaped as in the reference output.
    Str(Vec<u8>),
    Expr(Expr),
}

/// Virtual opcode for expression statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ExprOp {
    /// 0x00 is reserved; immediate values use 0x80..=0xFF
    End = 0x00,
    GetVar16 = 0x80,
    Ptr16Get16 = 0xA0,
    Ptr16Get8 = 0xC0,
    Plus = 0xE0,
    Minus = 0xE1,
    Mul = 0xE2,
    Div = 0xE3,
    Mod = 0xE4,
    Rand = 0xE5,
    And = 0xE6,
    Or = 0xE7,
    BitAnd = 0xE8,
    BitIor = 0xE9,
    BitXor = 0xEA,
    Lt = 0xEB,
    Gt = 0xEC,
    Lte = 0xED,
    Gte = 0xEE,
    Eq = 0xEF,
    Neq = 0xF0,
    Imm16 = 0xF1,
    Imm32 = 0xF2,
    GetFlagConst = 0xF3,
    GetFlagExpr = 0xF4,
    Ptr32Get32 = 0xF5,
    Ptr32Get16 = 0xF6,
    Ptr32Get8 = 0xF7,
    GetVar32 = 0xF8,
    EndMarker = 0xFF,
}

/// Virtual opcode for statement types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StmtOp {
    /// Terminate script
    End = 0x00,
    /// Zenkaku (full-width) text
    Zenkaku = 0x01,
    /// Hankaku (half-width) text
    Hankaku = 0x02,
    /// Set flag with constant index
    SetFlagConst = 0x03,
    /// Set variable (16-bit) with expressions
    SetVar16 = 0x04,
    /// Set flag with expression index
    SetFlagExpr = 0x05,
    /// Pointer set (16-bit var, 8-bit size)
    Ptr16Set8 = 0x06,
    /// Pointer set (16-bit var, 16-bit size)
    Ptr16Set16 = 0x07,
    /// Pointer set (32-bit var, 32-bit size)
    Ptr32Set32 = 0x08,
    /// Pointer set (32-bit var, 16-bit size) - YU-NO specific
    Ptr32Set16 = 0x09,
    /// Pointer set (32-bit var, 8-bit size) - YU-NO specific
    Ptr32Set8 = 0x0A,
    /// Jump if expression evaluates to false
    Jz = 0x0B,
    /// Unconditional jump
    Jmp = 0x0C,
    /// System call
    Sys = 0x0D,
    /// Jump to another script
    JmpMes = 0x0E,
    /// Call a script
    CallMes = 0x0F,
    /// Define a menu
    DefMenu = 0x10,
    /// Call a procedure
    CallProc = 0x11,
    /// Utility call
    Util = 0x12,
    /// Set text color (YU-NO specific)
    Line = 0x13,
    /// Define a procedure
    DefProc = 0x14,
    /// Execute menu
    MenuExec = 0x15,
    /// Set variable (32-bit) with expressions
    SetVar32 = 0x16,
}

impl StmtOp {
    pub fn from_byte(op: u8) -> Option<StmtOp> {
        match op {
            0x00 => Some(StmtOp::End),
            0x01 => Some(StmtOp::Zenkaku),
            0x02 => Some(StmtOp::Hankaku),
            0x03 => Some(StmtOp::SetFlagConst),
            0x04 => Some(StmtOp::SetVar16),
            0x05 => Some(StmtOp::SetFlagExpr),
            0x06 => Some(StmtOp::Ptr16Set8),
            0x07 => Some(StmtOp::Ptr16Set16),
            0x08 => Some(StmtOp::Ptr32Set32),
            0x09 => Some(StmtOp::Ptr32Set16),
            0x0A => Some(StmtOp::Ptr32Set8),
            0x0B => Some(StmtOp::Jz),
            0x0C => Some(StmtOp::Jmp),
            0x0D => Some(StmtOp::Sys),
            0x0E => Some(StmtOp::JmpMes),
            0x0F => Some(StmtOp::CallMes),
            0x10 => Some(StmtOp::DefMenu),
            0x11 => Some(StmtOp::CallProc),
            0x12 => Some(StmtOp::Util),
            0x13 => Some(StmtOp::Line),
            0x14 => Some(StmtOp::DefProc),
            0x15 => Some(StmtOp::MenuExec),
            0x16 => Some(StmtOp::SetVar32),
            _ => None,
        }
    }
}

/// YU-NO-specific system variables (16-bit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysVar16 {
    Heap = 0,
    DstSurface = 1,
    Flags = 2,
    CursorX = 3,
    CursorY = 4,
    TextStartX = 5,
    TextStartY = 6,
    TextEndX = 7,
    TextEndY = 8,
    TextCursorX = 9,
    TextCursorY = 10,
    BgColor = 11,
    FgColor = 12,
    DisplayNumberFlags = 13,
    FontWidth = 14,
    FontHeight = 15,
    FontWeight = 16,
    CharSpace = 17,
    LineSpace = 18,
    CgX = 19,
    CgY = 20,
    CgW = 21,
    CgH = 22,
    MaskColor = 23,
    NrMenuEntries = 24,
    MenuNo = 25,
}

impl SysVar16 {
    pub fn from_index(index: u8) -> Option<SysVar16> {
        match index {
            0 => Some(SysVar16::Heap),
            1 => Some(SysVar16::DstSurface),
            2 => Some(SysVar16::Flags),
            3 => Some(SysVar16::CursorX),
            4 => Some(SysVar16::CursorY),
            5 => Some(SysVar16::TextStartX),
            6 => Some(SysVar16::TextStartY),
            7 => Some(SysVar16::TextEndX),
            8 => Some(SysVar16::TextEndY),
            9 => Some(SysVar16::TextCursorX),
            10 => Some(SysVar16::TextCursorY),
            11 => Some(SysVar16::BgColor),
            12 => Some(SysVar16::FgColor),
            13 => Some(SysVar16::DisplayNumberFlags),
            14 => Some(SysVar16::FontWidth),
            15 => Some(SysVar16::FontHeight),
            16 => Some(SysVar16::FontWeight),
            17 => Some(SysVar16::CharSpace),
            18 => Some(SysVar16::LineSpace),
            19 => Some(SysVar16::CgX),
            20 => Some(SysVar16::CgY),
            21 => Some(SysVar16::CgW),
            22 => Some(SysVar16::CgH),
            23 => Some(SysVar16::MaskColor),
            24 => Some(SysVar16::NrMenuEntries),
            25 => Some(SysVar16::MenuNo),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SysVar16::Heap => "heap",
            SysVar16::DstSurface => "dst_surface",
            SysVar16::Flags => "flags",
            SysVar16::CursorX => "cursor_x",
            SysVar16::CursorY => "cursor_y",
            SysVar16::TextStartX => "text_start_x",
            SysVar16::TextStartY => "text_start_y",
            SysVar16::TextEndX => "text_end_x",
            SysVar16::TextEndY => "text_end_y",
            SysVar16::TextCursorX => "text_cursor_x",
            SysVar16::TextCursorY => "text_cursor_y",
            SysVar16::BgColor => "bg_color",
            SysVar16::FgColor => "fg_color",
            SysVar16::DisplayNumberFlags => "display_number_flags",
            SysVar16::FontWidth => "font_width",
            SysVar16::FontHeight => "font_height",
            SysVar16::FontWeight => "font_weight",
            SysVar16::CharSpace => "char_space",
            SysVar16::LineSpace => "line_space",
            SysVar16::CgX => "cg_x",
            SysVar16::CgY => "cg_y",
            SysVar16::CgW => "cg_w",
            SysVar16::CgH => "cg_h",
            SysVar16::MaskColor => "mask_color",
            SysVar16::NrMenuEntries => "nr_menu_entries",
            SysVar16::MenuNo => "menu_no",
        }
    }
}

/// YU-NO-specific system variables (32-bit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysVar32 {
    Memory = 0,
    CgOffset = 1,
    DataOffset = 2,
    Palette = 5,
    FileData = 7,
    MenuEntryAddresses = 8,
    MenuEntryNumbers = 9,
}

impl SysVar32 {
    pub fn from_index(index: u8) -> Option<SysVar32> {
        match index {
            0 => Some(SysVar32::Memory),
            1 => Some(SysVar32::CgOffset),
            2 => Some(SysVar32::DataOffset),
            3 => None, // invalid for YU-NO
            4 => None, // invalid for YU-NO
            5 => Some(SysVar32::Palette),
            6 => None, // invalid for YU-NO
            7 => Some(SysVar32::FileData),
            8 => Some(SysVar32::MenuEntryAddresses),
            9 => Some(SysVar32::MenuEntryNumbers),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SysVar32::Memory => "memory",
            SysVar32::CgOffset => "cg_offset",
            SysVar32::DataOffset => "data_offset",
            SysVar32::Palette => "palette",
            SysVar32::FileData => "file_data",
            SysVar32::MenuEntryAddresses => "menu_entry_addresses",
            SysVar32::MenuEntryNumbers => "menu_entry_numbers",
        }
    }
}

/// A MES script.
#[derive(Debug)]
pub struct Script {
    pub statements: Vec<Statement>,
    pub start_address: usize,
}

/// Statement in a MES script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Statement {
    /// Terminate script
    End,
    /// Zenkaku (full-width) text
    Zenkaku { text: String, terminated: bool },
    /// Hankaku (half-width) text
    Hankaku { text: String, terminated: bool },
    /// Set flag with constant index
    SetFlagConst { var_no: u16, values: Vec<Expr> },
    /// Set variable (16-bit) with expressions
    SetVar16 { var_no: u8, values: Vec<Expr> },
    /// Set flag with expression index
    SetFlagExpr { var_expr: Box<Expr>, values: Vec<Expr> },
    /// Pointer set (16-bit var, 8-bit size)
    Ptr16Set8 { var_no: u8, off_expr: Box<Expr>, values: Vec<Expr> },
    /// Pointer set (16-bit var, 16-bit size)
    Ptr16Set16 { var_no: u8, off_expr: Box<Expr>, values: Vec<Expr> },
    /// Pointer set (32-bit var, 32-bit size)
    Ptr32Set32 { var_no: u8, off_expr: Box<Expr>, values: Vec<Expr> },
    /// Pointer set (32-bit var, 16-bit size) - YU-NO specific
    Ptr32Set16 { var_no: u8, off_expr: Box<Expr>, values: Vec<Expr> },
    /// Pointer set (32-bit var, 8-bit size) - YU-NO specific
    Ptr32Set8 { var_no: u8, off_expr: Box<Expr>, values: Vec<Expr> },
    /// Jump if expression evaluates to false
    Jz { addr: usize, expr: Box<Expr> },
    /// Unconditional jump
    Jmp { addr: usize },
    /// System call
    Sys { expr: Box<Expr>, params: Vec<Param> },
    /// Jump to another script
    JmpMes { params: Vec<Param> },
    /// Call a script
    CallMes { params: Vec<Param> },
    /// Define a menu
    DefMenu { skip_addr: usize, params: Vec<Param> },
    /// Call a procedure
    CallProc { params: Vec<Param> },
    /// Utility call
    Util { params: Vec<Param> },
    /// Set text color (YU-NO specific)
    Line { arg: u8 },
    /// Define a procedure
    DefProc { skip_addr: usize, no_expr: Box<Expr> },
    /// Execute menu
    MenuExec,
    /// Set variable (32-bit) with expressions
    SetVar32 { var_no: u8, values: Vec<Expr> },
}

impl fmt::Display for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Statement::End => write!(f, "END"),
            Statement::Zenkaku { text, .. } => write!(f, "ZENKAKU({})", text),
            Statement::Hankaku { text, .. } => write!(f, "HANKAKU({})", text),
            Statement::SetFlagConst { var_no, .. } => write!(f, "SET_FLAG_CONST({var_no:?})"),
            Statement::SetVar16 { var_no, .. } => write!(f, "SET_VAR16({:#04x})", var_no),
            Statement::SetFlagExpr { var_expr, values } => write!(f, "SET_FLAG_EXPR({}, {})", var_expr, values.len()),
            Statement::Ptr16Set8 { var_no, .. } => write!(f, "PTR16_SET8({:#04x})", var_no),
            Statement::Ptr16Set16 { var_no, .. } => write!(f, "PTR16_SET16({:#04x})", var_no),
            Statement::Ptr32Set32 { var_no, .. } => write!(f, "PTR32_SET32({:#04x})", var_no),
            Statement::Ptr32Set16 { var_no, .. } => write!(f, "PTR32_SET16({:#04x})", var_no),
            Statement::Ptr32Set8 { var_no, .. } => write!(f, "PTR32_SET8({:#04x})", var_no),
            Statement::Jz { addr, .. } => write!(f, "JZ({:#08x})", addr),
            Statement::Jmp { addr } => write!(f, "JMP {:#08x}", addr),
            Statement::Sys { expr, params } => write!(f, "SYS({}, {})", expr, params.len()),
            Statement::JmpMes { params } => write!(f, "JMP_MES({})", params.len()),
            Statement::CallMes { params } => write!(f, "CALL_MES({})", params.len()),
            Statement::DefMenu { skip_addr, .. } => write!(f, "DEF_MENU({:#08x})", skip_addr),
            Statement::CallProc { params } => write!(f, "CALL_PROC({})", params.len()),
            Statement::Util { params } => write!(f, "UTIL({})", params.len()),
            Statement::Line { arg } => write!(f, "LINE({:#04x})", arg),
            Statement::DefProc { skip_addr, .. } => write!(f, "DEF_PROC({:#08x})", skip_addr),
            Statement::MenuExec => write!(f, "MENU_EXEC"),
            Statement::SetVar32 { var_no, .. } => write!(f, "SET_VAR32({:#04x})", var_no),
        }
    }
}

/// A buffer for parsing MES scripts (public for testing).
pub struct MesBuffer<'a> {
    data: &'a [u8],
    index: usize,
}

impl<'a> MesBuffer<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, index: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.index).copied()
    }

    fn read_u8(&mut self) -> Result<u8, MesError> {
        if self.index >= self.data.len() {
            return Err(MesError {
                address: self.index,
                message: "Unexpected end of script".to_string(),
            });
        }
        let v = self.data[self.index];
        self.index += 1;
        Ok(v)
    }

    fn read_u16_le(&mut self) -> Result<u16, MesError> {
        if self.index + 2 > self.data.len() {
            return Err(MesError {
                address: self.index,
                message: "Unexpected end of script (u16)".to_string(),
            });
        }
        let v = (self.data[self.index] as u16) | ((self.data[self.index + 1] as u16) << 8);
        self.index += 2;
        Ok(v)
    }

    fn read_u32_le(&mut self) -> Result<u32, MesError> {
        if self.index + 4 > self.data.len() {
            return Err(MesError {
                address: self.index,
                message: "Unexpected end of script (u32)".to_string(),
            });
        }
        let b0 = self.data[self.index];
        let b1 = self.data[self.index + 1];
        let b2 = self.data[self.index + 2];
        let b3 = self.data[self.index + 3];
        self.index += 4;
        Ok(b0 as u32 | ((b1 as u32) << 8) | ((b2 as u32) << 16) | ((b3 as u32) << 24))
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.index
    }
}

/// Check if a byte is in the high-byte ranges for Shift-JIS full-width characters.
fn mes_char_is_zenkaku(b: u8) -> bool {
    (0x81..=0x9f).contains(&b) || (0xe0..=0xef).contains(&b) || (0xfa..=0xfc).contains(&b)
}

/// Check if a byte is in the high-byte ranges for Shift-JIS half-width characters.
fn mes_char_is_hankaku(b: u8) -> bool {
    !(0x81..=0x9f).contains(&b) && !(0xe0..=0xef).contains(&b)
}

/// Check if two bytes form a valid Shift-JIS multi-byte sequence.
fn SJIS_VALID(b1: u8, b2: u8) -> bool {
    (0x81..=0x9f).contains(&b1) && (0x40..=0x7e).contains(&b2)
        || (0xe0..=0xef).contains(&b1) && (0x40..=0x7e).contains(&b2)
}

/// Parse a single MES expression from RPN byte stream.
fn parse_expression(buffer: &mut MesBuffer) -> Result<Expr, MesError> {
    let mut stack = Vec::with_capacity(EXPR_STACK_MAX);
    
    loop {
        // Read first byte (op code or immediate value)
        let first_op = buffer.read_u8()?;

        let expr = match first_op {
            0x80 => Expr::Var16(buffer.read_u8()?),
            0xA0 => {
                let var_no = buffer.read_u8()?;
                if let Some(top) = stack.pop() {
                    Expr::Ptr16 { var: var_no, off: Box::new(top), size: PtrSize::Word }
                } else {
                    return Err(MesError {
                        address: buffer.index - 2,
                        message: "Stack underflow in Ptr16Get16".to_string(),
                    });
                }
            }
            0xC0 => {
                let var_no = buffer.read_u8()?;
                if let Some(top) = stack.pop() {
                    Expr::Ptr16 { var: var_no, off: Box::new(top), size: PtrSize::Byte }
                } else {
                    return Err(MesError {
                        address: buffer.index - 2,
                        message: "Stack underflow in Ptr16Get8".to_string(),
                    });
                }
            }
            0xE0 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Plus, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Plus".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Plus".to_string() });
                }
            }
            0xE1 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Minus, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Minus".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Minus".to_string() });
                }
            }
            0xE2 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Mul, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Mul".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Mul".to_string() });
                }
            }
            0xE3 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Div, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Div".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Div".to_string() });
                }
            }
            0xE4 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Mod, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Mod".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Mod".to_string() });
                }
            }
            0xE5 => {
                if let Some(top) = stack.pop() {
                    Expr::Rand(Box::new(top))
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Rand".to_string() });
                }
            }
            0xE6 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::And, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in And".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in And".to_string() });
                }
            }
            0xE7 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Or, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Or".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Or".to_string() });
                }
            }
            0xE8 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::BitAnd, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in BitAnd".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in BitAnd".to_string() });
                }
            }
            0xE9 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::BitIor, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in BitIor".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in BitIor".to_string() });
                }
            }
            0xEA => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::BitXor, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in BitXor".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in BitXor".to_string() });
                }
            }
            0xEB => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Lt, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Lt".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Lt".to_string() });
                }
            }
            0xEC => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Gt, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Gt".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Gt".to_string() });
                }
            }
            0xED => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Lte, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Lte".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Lte".to_string() });
                }
            }
            0xEE => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Gte, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Gte".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Gte".to_string() });
                }
            }
            0xEF => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Eq, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Eq".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Eq".to_string() });
                }
            }
            0xF0 => {
                if let Some(rhs) = stack.pop() {
                    if let Some(lhs) = stack.pop() {
                        Expr::Binary { op: BinOp::Neq, lhs: Box::new(lhs), rhs: Box::new(rhs) }
                    } else {
                        return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Neq".to_string() });
                    }
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in Neq".to_string() });
                }
            }
            0xF1 => Expr::Imm16(buffer.read_u16_le()?),
            0xF2 => Expr::Imm32(buffer.read_u32_le()?),
            0xF3 => Expr::FlagConst(buffer.read_u16_le()?),
            0xF4 => {
                if let Some(top) = stack.pop() {
                    Expr::FlagExpr(Box::new(top))
                } else {
                    return Err(MesError { address: buffer.index - 1, message: "Stack underflow in GetFlagExpr".to_string() });
                }
            }
            0xF5 => {
                let var_no = buffer.read_u8()?;
                if let Some(top) = stack.pop() {
                    Expr::Ptr32 { var: var_no, off: Box::new(top), size: PtrSize::Dword }
                } else {
                    return Err(MesError { address: buffer.index - 2, message: "Stack underflow in Ptr32Get32".to_string() });
                }
            }
            0xF6 => {
                let var_no = buffer.read_u8()?;
                if let Some(top) = stack.pop() {
                    Expr::Ptr32 { var: var_no, off: Box::new(top), size: PtrSize::Word }
                } else {
                    return Err(MesError { address: buffer.index - 2, message: "Stack underflow in Ptr32Get16".to_string() });
                }
            }
            0xF7 => {
                let var_no = buffer.read_u8()?;
                if let Some(top) = stack.pop() {
                    Expr::Ptr32 { var: var_no, off: Box::new(top), size: PtrSize::Byte }
                } else {
                    return Err(MesError { address: buffer.index - 2, message: "Stack underflow in Ptr32Get8".to_string() });
                }
            }
            0xF8 => Expr::Var32(buffer.read_u8()?),
            0xFF => {
                // C: an END with an empty stack yields IMM 0 (NAMESELECT.MES), otherwise exactly one value.
                return match stack.len() {
                    1 => Ok(stack.pop().unwrap()),
                    0 => Ok(Expr::Imm(0)),
                    _ => Err(MesError {
                        address: buffer.index - 1,
                        message: "Invalid stack size at END expression".to_string(),
                    }),
                };
            }
            op => {
                // Immediate value (lower half of byte range)
                Expr::Imm(op)
            }
        };

        stack.push(expr);
    }
}

/// Parse a list of expressions used for value assignments. Each expression is
/// followed by a continuation byte: nonzero means another expression follows
/// (`mes_parse_expression_list` in `libai5/src/mes/parse.c`).
pub fn parse_expression_list(buffer: &mut MesBuffer) -> Result<Vec<Expr>, MesError> {
    let mut exprs = Vec::new();

    loop {
        exprs.push(parse_expression(buffer)?);
        if buffer.read_u8()? == 0 {
            break;
        }
    }

    Ok(exprs)
}

/// Decode one Shift-JIS character to a `String` piece, the way `mes_parse_txt`
/// and `mes_parse_str` do: valid pairs become a character, others an `\X` escape.
fn push_sjis_pair(result: &mut String, b1: u8, b2: u8) {
    if SJIS_VALID(b1, b2) {
        match char::from_u32((((b1 & 0x1F) as u32) << 12) | ((b2 & 0x3F) as u32)) {
            Some(c) => result.push(c),
            None => result.push_str(&format!("\\X{:02x}{:02x}", b1, b2)),
        }
    } else {
        result.push_str(&format!("\\X{:02x}{:02x}", b1, b2));
    }
}

/// Parse a zenkaku (two-byte) text statement (`mes_parse_txt` in `libai5/src/mes/parse.c`).
/// Reads byte pairs until a zero byte, which is consumed. Returns whether it was terminated.
fn parse_zenkaku_text(buffer: &mut MesBuffer) -> Result<(String, bool), MesError> {
    let mut result = String::new();

    while let Some(b1) = buffer.peek() {
        if b1 == 0 {
            buffer.read_u8()?;
            return Ok((result, true));
        }
        if !mes_char_is_zenkaku(b1) {
            return Ok((result, false));
        }
        let b1 = buffer.read_u8()?;
        let b2 = buffer.read_u8()?;
        push_sjis_pair(&mut result, b1, b2);
    }

    Ok((result, false))
}

/// Parse a hankaku (single-byte) text statement (`mes_parse_str` in `libai5/src/mes/parse.c`).
/// Reads bytes until a zero byte, which is consumed. Returns whether it was terminated.
fn parse_hankaku_text(buffer: &mut MesBuffer) -> Result<(String, bool), MesError> {
    let mut result = String::new();

    while let Some(c) = buffer.peek() {
        if c == 0 {
            buffer.read_u8()?;
            return Ok((result, true));
        }
        if !mes_char_is_hankaku(c) {
            return Ok((result, false));
        }
        buffer.read_u8()?;
        match c {
            b'\n' => result.push_str("\\n"),
            b'\t' => result.push_str("\\t"),
            b'$' => result.push_str("\\$"),
            b'\\' => result.push_str("\\\\"),
            0x20..=0x7e => result.push(c as char),
            _ => result.push_str(&format!("\\x{:02x}", c)),
        }
    }

    Ok((result, false))
}

/// Parse a parameter list for SYS/CALL/DEF_MENU statements. Each parameter has
/// a type byte (`MES_PARAM_STRING` = 1 or `MES_PARAM_EXPRESSION` = 2) and the
/// list ends at a zero type byte (`mes_parse_parameter_list` in
/// `libai5/src/mes/parse.c`).
fn parse_parameter_list(buffer: &mut MesBuffer) -> Result<Vec<Param>, MesError> {
    let mut params = Vec::new();

    loop {
        let start = buffer.index;
        let kind = buffer.read_u8()?;
        match kind {
            0 => break,
            1 => {
                let mut bytes = Vec::new();
                loop {
                    let c = buffer.read_u8()?;
                    if c == 0 {
                        break;
                    }
                    bytes.push(c);
                }
                params.push(Param::Str(bytes));
            }
            2 => params.push(Param::Expr(parse_expression(buffer)?)),
            other => {
                return Err(MesError {
                    address: start,
                    message: format!("Unhandled parameter type: 0x{:02x}", other),
                })
            }
        }
    }

    Ok(params)
}

/// Parse a single MES statement.
fn parse_statement(buffer: &mut MesBuffer, _: u8) -> Result<Statement, MesError> {
    let start_index = buffer.index;
    
    let op_byte = buffer.read_u8()?;
    let stmt_op = StmtOp::from_byte(op_byte).ok_or_else(|| MesError {
        address: start_index,
        message: format!("Unrecognized statement opcode: 0x{:02x}", op_byte),
    })?;

    let stmt = match stmt_op {
        StmtOp::End => return Ok(Statement::End),
        StmtOp::Zenkaku => {
            let (text, terminated) = parse_zenkaku_text(buffer)?;
            Statement::Zenkaku { text, terminated }
        }
        StmtOp::Hankaku => {
            let (text, terminated) = parse_hankaku_text(buffer)?;
            Statement::Hankaku { text, terminated }
        }
        StmtOp::SetFlagConst => {
            let var_no = buffer.read_u16_le()?;
            let values = parse_expression_list(buffer)?;
            Statement::SetFlagConst { var_no, values }
        }
        StmtOp::SetVar16 => {
            let var_no = buffer.read_u8()?;
            let values = parse_expression_list(buffer)?;
            Statement::SetVar16 { var_no, values }
        }
        StmtOp::SetFlagExpr => {
            let var_expr = parse_expression(buffer)?;
            let values = parse_expression_list(buffer)?;
            Statement::SetFlagExpr { 
                var_expr: Box::new(var_expr),
                values 
            }
        }
        StmtOp::Ptr16Set8 | StmtOp::Ptr16Set16 | StmtOp::Ptr32Set32 | StmtOp::Ptr32Set16 | StmtOp::Ptr32Set8 => {
            let off_expr = parse_expression(buffer)?;
            let var_no = buffer.read_u8()?;
            
            // Determine which pointer operation this is (0-4)
            let offset_from_ptr16set8 = match stmt_op {
                StmtOp::Ptr16Set8 => 0,
                StmtOp::Ptr16Set16 => 1,
                StmtOp::Ptr32Set32 => 2,
                StmtOp::Ptr32Set16 => 3,
                StmtOp::Ptr32Set8 => 4,
                _ => unreachable!(),
            };
            
            let values = parse_expression_list(buffer)?;
            
            match offset_from_ptr16set8 {
                0 => Statement::Ptr16Set8 { var_no, off_expr: Box::new(off_expr), values },
                1 => Statement::Ptr16Set16 { var_no, off_expr: Box::new(off_expr), values },
                2 => Statement::Ptr32Set32 { var_no, off_expr: Box::new(off_expr), values },
                3 => Statement::Ptr32Set16 { var_no, off_expr: Box::new(off_expr), values },
                4 => Statement::Ptr32Set8 { var_no, off_expr: Box::new(off_expr), values },
                _ => unreachable!(),
            }
        }
        StmtOp::Jz => {
            let expr = parse_expression(buffer)?;
            let addr = buffer.read_u32_le()? as usize;
            Statement::Jz { addr, expr: Box::new(expr) }
        }
        StmtOp::Jmp => {
            let addr = buffer.read_u32_le()? as usize;
            Statement::Jmp { addr }
        }
        StmtOp::Sys => {
            let expr = parse_expression(buffer)?;
            let params = parse_parameter_list(buffer)?;
            Statement::Sys { expr: Box::new(expr), params }
        }
        StmtOp::JmpMes | StmtOp::CallMes => {
            let params = parse_parameter_list(buffer)?;
            match stmt_op {
                StmtOp::JmpMes => Statement::JmpMes { params },
                StmtOp::CallMes => Statement::CallMes { params },
                _ => unreachable!(),
            }
        }
        StmtOp::DefMenu => {
            let params = parse_parameter_list(buffer)?;
            let skip_addr = buffer.read_u32_le()? as usize;
            Statement::DefMenu { skip_addr, params }
        }
        StmtOp::CallProc => {
            let params = parse_parameter_list(buffer)?;
            Statement::CallProc { params }
        }
        StmtOp::Util => {
            let params = parse_parameter_list(buffer)?;
            Statement::Util { params }
        }
        StmtOp::Line => Statement::Line { arg: buffer.read_u8()? },
        StmtOp::DefProc => {
            let no_expr = parse_expression(buffer)?;
            let skip_addr = buffer.read_u32_le()? as usize;
            Statement::DefProc { skip_addr, no_expr: Box::new(no_expr) }
        }
        StmtOp::MenuExec => Statement::MenuExec,
        StmtOp::SetVar32 => {
            let var_no = buffer.read_u8()?;
            let values = parse_expression_list(buffer)?;
            Statement::SetVar32 { var_no, values }
        }
    };

    Ok(stmt)
}

/// Parse one statement from `data` starting at `offset`. Returns the
/// statement and the offset just past it. Dev-tool helper for disassembly.
pub fn parse_statement_at(data: &[u8], offset: usize) -> Result<(Statement, usize), MesError> {
    let mut buffer = MesBuffer::new(&data[offset..]);
    let stmt = parse_statement(&mut buffer, 0)?;
    Ok((stmt, offset + buffer.index))
}

/// Parse a complete MES script.
pub fn parse_script(data: &[u8]) -> Result<Script, MesError> {
    let mut buffer = MesBuffer::new(data);
    let mut statements = Vec::new();
    
    while buffer.remaining() > 0 {
        let stmt = parse_statement(&mut buffer, 0)?;
        statements.push(stmt.clone()); // Clone to allow further checks
        
        if matches!(stmt, Statement::End) {
            break;
        }
    }

    Ok(Script {
        statements,
        start_address: 0,
    })
}

/// Get system variable name from index.
pub fn sysvar16_name(index: u8) -> Option<&'static str> {
    SysVar16::from_index(index).map(|v| v.name())
}

/// Get system variable name from index (32-bit).
pub fn sysvar32_name(index: u8) -> Option<&'static str> {
    SysVar32::from_index(index).map(|v| v.name())
}
