//! Unit tests for MES script parsing.

use ai5_core::mes::{parse_script, parse_expression_list};

/// Test that we can parse a simple END statement.
#[test]
fn test_parse_end_statement() {
    let data = vec![0x00];
    let script = parse_script(&data).expect("failed to parse END");
    assert_eq!(script.statements.len(), 1);
    match &script.statements[0] {
        ai5_core::mes::Statement::End => {}
        _ => panic!("Expected END statement"),
    }
}

/// Test that we can parse a JMP instruction.
#[test]
fn test_parse_jmp_statement() {
    let addr = 0x12345678u32;
    let mut data = vec![0x0C];
    for b in addr.to_le_bytes() {
        data.push(b);
    }
    
    let script = parse_script(&data).expect("failed to parse JMP");
    assert_eq!(script.statements.len(), 1);
    match &script.statements[0] {
        ai5_core::mes::Statement::Jmp { addr: parsed_addr } => {
            assert_eq!(*parsed_addr, addr as usize);
        }
        _ => panic!("Expected JMP statement"),
    }
}

/// Test expression parsing: immediate value.
#[test]
fn test_parse_expr_imm() {
    let data = vec![0x42, 0xFF, 0x00]; // Immediate 0x42, END, no further expression
    let expr = parse_expression_list(&mut ai5_core::mes::MesBuffer::new(&data)).unwrap();
    assert_eq!(expr.len(), 1);
    match &expr[0] {
        ai5_core::mes::Expr::Imm(0x42) => {}
        _ => panic!("Expected Imm(0x42)"),
    }
}

/// Test expression parsing: IMM16.
#[test]
fn test_parse_expr_imm16() {
    let data = vec![0xF1, 0x34, 0x12, 0xFF, 0x00]; // IMM16(0x1234) in little-endian, END, no further expression
    let expr = parse_expression_list(&mut ai5_core::mes::MesBuffer::new(&data)).unwrap();
    assert_eq!(expr.len(), 1);
    match &expr[0] {
        ai5_core::mes::Expr::Imm16(0x1234) => {}
        _ => panic!("Expected Imm16(0x1234)"),
    }
}

/// Test expression parsing: pointer read.
#[test]
fn test_parse_expr_ptr() {
    let data = vec![
        0x80, 0x03,      // GET_VAR16(3): pushed as the index
        0xA0, 0x05,      // Ptr16Get16: pops index, base variable is byte 0x05
        0xFF,            // END
        0x00,            // no further expression
    ];

    let expr = parse_expression_list(&mut ai5_core::mes::MesBuffer::new(&data)).unwrap();
    assert_eq!(expr.len(), 1);
    match &expr[0] {
        ai5_core::mes::Expr::Ptr16 { var: 5, off: _, .. } => {}
        _ => panic!("Expected Ptr16Read"),
    }
}

/// Test parsing a complete script with multiple statements.
#[test]
fn test_parse_multiple_statements() {
    let data = vec![
        // JMP to 0x00000000
        0x0C, 0x00, 0x00, 0x00, 0x00,
        // END
        0x00,
    ];
    
    let script = parse_script(&data).expect("failed to parse");
    assert_eq!(script.statements.len(), 2);
    
    match &script.statements[0] {
        ai5_core::mes::Statement::Jmp { addr } => {
            assert_eq!(*addr, 0);
        }
        _ => panic!("Expected JMP"),
    }
    
    match &script.statements[1] {
        ai5_core::mes::Statement::End => {}
        _ => panic!("Expected END"),
    }
}

/// Test sysvar name lookup.
#[test]
fn test_sysvar_name() {
    assert_eq!(ai5_core::mes::sysvar16_name(3), Some("cursor_x"));
    assert_eq!(ai5_core::mes::sysvar16_name(11), Some("bg_color"));
    assert_eq!(ai5_core::mes::sysvar16_name(0), Some("heap"));
}
