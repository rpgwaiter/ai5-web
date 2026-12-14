//! Example to find the first blocker when running START.MES title script.
//! This example loads the real title script and executes step by step, reporting where it stops.

use std::env;
use ai5_core::{arc::{Archive, Compression}, mes::{parse_script, Statement, Param}};
use ai5_core::vm::Vm;

fn main() {
    let game_dir = env::var("YUNO_GAME_DIR").expect("YUNO_GAME_DIR must be set");
    
    // For YU-NO English (AI5ENG.INI), the archives are prefixed with "z"
    let file = std::fs::File::open(format!("{}/zMES.ARC", game_dir)).unwrap();
    let mut arc = Archive::open(file).unwrap();
    
    // Find START.MES entry by searching for names containing "START"
    let start_entry = arc.entries().iter()
        .find(|e| String::from_utf8_lossy(&e.name).contains("START"))
        .expect("Could not find START.MES in zMES.ARC");
    
    println!("Found START.MES: name={:?}, offset=0x{:x}, size=0x{:x}", 
             start_entry.name, start_entry.offset, start_entry.size);
    
    // Read and decompress the script
    let bytes = arc.read_by_name("START.MES", Compression::Lzss)
        .expect("Failed to read START.MES");
    
    println!("Decompressed {} bytes from START.MES", bytes.len());
    
    // Parse the MES script
    let script = parse_script(&bytes).expect("Failed to parse START.MES");
    
    println!("Parsed {} statements from START.MES", script.statements.len());
    
    // Display all SYS and UTIL calls with their indices
    for (i, stmt) in script.statements.iter().enumerate() {
        if matches!(stmt, Statement::Sys { .. } | Statement::Util { .. }) {
            println!("[{:3}] SYS/UTIL at index {} - {:?}", i, i, stmt);
        }
    }
    
    // Create VM and start executing
    let mut vm = Vm::new(script.statements.clone());
    
    // Execute statements one at a time until we hit an error
    println!("\n=== Executing script step by step ===\n");
    
    while vm.pc < vm.statements.len() {
        let stmt = vm.statements[vm.pc].clone();
        println!("Executing statement {}: {:?}", vm.pc, stmt);
        
        match vm.execute() {
            Ok(()) => {
                println!("  -> Success, advancing to statement {}", vm.pc + 1);
                
                // Exit cleanly if we hit END
                if matches!(stmt, Statement::End) {
                    println!("\n=== Script completed successfully ===");
                    return;
                }
            }
            Err(e) => {
                println!("\n=== BLOCKER FOUND ===");
                println!("Statement address (index): {}", vm.pc);
                println!("Error: {}", e);
                
                // Show context around the blocker
                if let Some(prev_stmt) = vm.statements.get(vm.pc - 1) {
                    println!("Previous statement: {:?}", prev_stmt);
                }
                if let Some(next_stmt) = vm.statements.get(vm.pc + 1) {
                    println!("Next statement (if any): {:?}", next_stmt);
                }
                
                println!("\n=== Analysis ===");
                let sys_or_util = match &stmt {
                    Statement::Sys { expr, .. } => {
                        let no = vm.eval_expr(expr).unwrap_or(0);
                        format!("SYS({})", no)
                    }
                    Statement::Util { params } => {
                        let params_count = params.len();
                        if params.is_empty() {
                            "UTIL(no params)".to_string()
                        } else {
                            let Param::Expr(expr) = &params[0] else {
                                return; // Should not happen with current code
                            };
                            let no = vm.eval_expr(expr).unwrap_or(0);
                            format!("UTIL({})", no)
                        }
                    }
                    _ => stmt.to_string(),
                };
                
                println!("Unimplemented syscall: {}", sys_or_util);
                
                return; // Report and stop
            }
        }
    }
    
    println!("\n=== Script completed successfully ===");
}
