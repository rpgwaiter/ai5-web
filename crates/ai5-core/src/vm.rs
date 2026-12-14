//! Script Virtual Machine for YU-NO MES scripts.
//!
//! Ported from `libai5/src/vm.c` with YU-NO-specific handlers from `yuno.c`.

use std::collections::HashMap;
use crate::mes::{BinOp, Expr, Statement, SysVar16};

/// Virtual Machine error.
#[derive(Debug, Clone)]
pub struct VmError {
    pub message: String,
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for VmError {}

/// System flags (stored in flags variable).
#[derive(Debug, Default)]
pub struct Flags {
    /// Flag 1: First visit to a scene?
    pub flag_1_scene_visited: bool,
    /// Flag 2: Has the user accepted terms?
    pub flag_2_terms_accepted: bool,
}

/// Script execution state.
#[derive(Debug)]
pub struct Vm {
    /// Current script statements
    pub statements: Vec<Statement>,
    /// Current statement index
    pub pc: usize,
    /// Flags storage (flags variable)
    pub flags: Flags,
    /// Variables storage
    pub variables: HashMap<u16, u16>,
    /// Jump targets (address -> instruction offset)
    pub jump_table: HashMap<usize, usize>,
}

impl Default for Vm {
    fn default() -> Self {
        Self {
            statements: Vec::new(),
            pc: 0,
            flags: Flags::default(),
            variables: HashMap::new(),
            jump_table: HashMap::new(),
        }
    }
}

impl Vm {
    /// Create a new VM from parsed script.
    pub fn new(statements: Vec<Statement>) -> Self {
        let mut vm = Vm {
            statements,
            pc: 0,
            flags: Flags::default(),
            variables: HashMap::new(),
            jump_table: HashMap::new(),
        };

        // Build jump table for forward jumps
        vm.build_jump_table();

        vm
    }

    /// Build the jump target table.
    fn build_jump_table(&mut self) {
        for (offset, stmt) in self.statements.iter().enumerate() {
            match stmt {
                Statement::Jmp { addr } | Statement::Jz { addr, .. } => {
                    // The address is an offset from script start
                    let target = *addr;
                    // Find the instruction offset that matches this target
                    if let Some(idx) = self.find_instruction_offset(target as usize) {
                        self.jump_table.insert(target, idx);
                    }
                }
                Statement::DefMenu { skip_addr, .. } | Statement::DefProc { skip_addr, .. } => {
                    let target = *skip_addr;
                    if let Some(idx) = self.find_instruction_offset(target as usize) {
                        self.jump_table.insert(target, idx);
                    }
                }
                _ => {}
            }
        }
    }

    /// Find the instruction offset that contains a given address.
    fn find_instruction_offset(&self, addr: usize) -> Option<usize> {
        self.statements.iter()
            .enumerate()
            .find(|(_, stmt)| matches!(stmt, Statement::Jmp { addr: stored } if *stored == addr))
            .map(|(i, _)| i)
    }

    /// Execute the next statement.
    pub fn execute(&mut self) -> Result<(), VmError> {
        if self.pc >= self.statements.len() {
            return Err(VmError {
                message: "Script ended unexpectedly".to_string(),
            });
        }

        let stmt = &self.statements[self.pc];

        match stmt {
            Statement::End => {}

            // Text output statements
            Statement::Zenkaku { text, .. } | Statement::Hankaku { text, .. } => {
                // Output text to the message window
                println!("{}", text);
            }

            // Flag assignment with constant index (u16)
            Statement::SetFlagConst { var_no: _, .. } => {
                println!("SET_FLAG_CONST not implemented");
            }

            // Variable assignment (16-bit, u8 index)
            Statement::SetVar16 { var_no, .. } |
            Statement::SetVar32 { var_no, .. } => {
                self.assign_var(*var_no);
            }

            // Flag assignment with expression index
            Statement::SetFlagExpr { .. } => {
                println!("SET_FLAG_EXPR not implemented");
            }

            // Pointer set operations
            Statement::Ptr16Set8 { .. } |
            Statement::Ptr16Set16 { .. } |
            Statement::Ptr32Set32 { .. } |
            Statement::Ptr32Set16 { .. } |
            Statement::Ptr32Set8 { .. } => {
                // Not fully implemented - YU-NO uses these for special variables
                println!("PTR set operation (not fully implemented)");
            }

            // Conditional jump
            Statement::Jz { addr, expr } => {
                let idx = self.eval_expr(expr).ok();
                if let Some(idx) = idx {
                    if idx == 0 {
                        if let Some(&target_pc) = self.jump_table.get(addr) {
                            self.pc = target_pc;
                        } else {
                            // Fall through (YU-NO behavior)
                        }
                    }
                }
            }

            // Unconditional jump
            Statement::Jmp { addr } => {
                if let Some(&target_pc) = self.jump_table.get(addr) {
                    self.pc = target_pc;
                } else {
                    return Err(VmError {
                        message: format!("Jump target 0x{:08x} not found", addr),
                    });
                }
            }

            // System calls
            Statement::Sys { expr, params } => {
                let idx = self.eval_expr(expr).ok();
                if let Some(idx) = idx {
                    match SysVar16::from_index(idx as u8) {
                        Some(SysVar16::BgColor) | Some(SysVar16::FgColor) |
                        Some(SysVar16::TextStartX) | Some(SysVar16::TextStartY) => {
                            // Text positioning/color (not fully implemented)
                            println!("SYS: {} with params {:?}", SysVar16::from_index(idx as u8).map(|v| v.name()).unwrap(), params);
                        }
                        _ => {
                            return Err(VmError {
                                message: format!("SYS: Unknown system variable {}", idx),
                            });
                        }
                    }
                }
            }

            Statement::JmpMes { .. } | Statement::CallMes { .. } => {
                return Err(VmError {
                    message: "MES script call not implemented".to_string(),
                });
            }

            Statement::DefMenu { .. } | Statement::CallProc { .. } => {
                return Err(VmError {
                    message: "Procedure/menu not implemented".to_string(),
                });
            }

            Statement::Util { .. } => {
                println!("UTIL called (not fully implemented)");
            }

            Statement::Line { arg } => {
                // YU-NO specific: set text color/style
                println!("LINE({:#04x})", arg);
            }

            Statement::DefProc { .. } | Statement::MenuExec => {
                return Err(VmError {
                    message: "DEF_PROC/MENU_EXEC not implemented".to_string(),
                });
            }
        }

        self.pc += 1;
        Ok(())
    }

    /// Assign a variable with value (placeholder - full implementation pending).
    fn assign_var(&mut self, var_no: u8) {
        // Placeholder - actual implementation will depend on expression values
        println!("assign_var({}), placeholder", var_no);
    }

    /// Evaluate an expression and return its result.
    fn eval_expr(&self, expr: &Expr) -> Result<u32, VmError> {
        match expr {
            Expr::Imm(v) => Ok(*v as u32),
            Expr::Imm16(v) => Ok(*v as u32),
            Expr::Imm32(v) => Ok(*v),
            Expr::Var16(var_no) => {
                Ok(self.variables.get(&(*var_no as u16)).copied().unwrap_or(0) as u32)
            }
            Expr::Var32(_) => {
                // 32-bit vars not implemented in YU-NO VM
                Ok(0)
            }
            Expr::FlagConst(flag_no) => Ok(*flag_no as u32),
            Expr::FlagExpr(e) => self.eval_expr(e),
            Expr::Ptr16 { .. } | Expr::Ptr32 { .. } => {
                // Pointer operations - not implemented
                Ok(0)
            }
            Expr::Binary { op, lhs, rhs } => {
                let left = self.eval_expr(lhs)?;
                match op {
                    BinOp::Plus => Ok(left.wrapping_add(rhs.value())),
                    BinOp::Minus => Ok(left.wrapping_sub(rhs.value())),
                    BinOp::Mul => Ok(left.wrapping_mul(rhs.value())),
                    BinOp::Div => {
                        let r = rhs.value();
                        if r == 0 { Err(VmError { message: "Division by zero".into() }) }
                        else { Ok(left / r) }
                    }
                    BinOp::Mod => {
                        let r = rhs.value();
                        if r == 0 { Err(VmError { message: "Modulo by zero".into() }) }
                        else { Ok(left % r) }
                    }
                    BinOp::And => Ok(left & rhs.value()),
                    BinOp::Or => Ok(left | rhs.value()),
                    BinOp::BitAnd => Ok(left & rhs.value()),
                    BinOp::BitIor => Ok(left | rhs.value()),
                    BinOp::BitXor => Ok(left ^ rhs.value()),
                    BinOp::Lt => Ok((left < rhs.value()) as u32),
                    BinOp::Gt => Ok((left > rhs.value()) as u32),
                    BinOp::Lte => Ok((left <= rhs.value()) as u32),
                    BinOp::Gte => Ok((left >= rhs.value()) as u32),
                    BinOp::Eq => Ok((left == rhs.value()) as u32),
                    BinOp::Neq => Ok((left != rhs.value()) as u32),
                }
            }
            Expr::Rand(e) => self.eval_expr(e),
        }
    }

    /// Evaluate expression and return first operand (for flag indexing).
    fn eval_expr_first(&self, expr: &Expr) -> Option<u16> {
        match expr {
            Expr::Imm(v) => Some(*v as u16),
            Expr::Imm16(v) => Some(*v as u16),
            Expr::Var16(var_no) => {
                self.variables.get(&(*var_no as u16)).copied()
            }
            Expr::FlagConst(f) => Some(*f as u16),
            _ => None,
        }
    }

    /// Get value from variable by index.
    pub fn get_var(&self, var_no: u8) -> Option<u16> {
        self.variables.get(&(var_no as u16)).copied()
    }

    /// Get flags value (bits 0-7).
    pub fn get_flags(&self) -> u32 {
        // For now, return 0; implement actual flag storage later
        0
    }

    /// Set a flag at bit position.
    pub fn set_flag_bit(&mut self, bit: u8, value: bool) {
        // Not yet implemented
    }

    /// Check if all flags are zero.
    pub fn flags_are_zero(&self) -> bool {
        false
    }
}

impl Expr {
    /// Get a numeric value from expression (for binary ops).
    fn value(&self) -> u32 {
        match self {
            Expr::Imm(v) => *v as u32,
            Expr::Imm16(v) => *v as u32,
            Expr::Imm32(v) => *v,
            Expr::Var16(var_no) => 0, // Would need VM instance to evaluate
            Expr::Var32(_) => 0,
            Expr::FlagConst(f) => *f as u32,
            Expr::FlagExpr(_) => 0,
            Expr::Ptr16 { .. } | Expr::Ptr32 { .. } => 0,
            Expr::Binary { op, lhs, rhs } => {
                // This needs recursion - handled by VM.eval_expr()
                0
            }
            Expr::Rand(_) => 0,
        }
    }
}
