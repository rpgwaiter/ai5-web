//! Integration test to find the first blocker when running START.MES title script.
//! This test loads the real title script and executes step by step, reporting where it stops.

use std::env;
use ai5_core::{arc::{Archive, Compression}, mes::{parse_script, Statement}, vm::{Vm, VmError}};

/// Run only when YUNO_GAME_DIR environment variable is set.
#[test]
#[cfg_attr(not(feature = "yuno"), ignore)]
fn title_script_first_blocker() -> Result<(), VmError> {
    let game_dir = env::var("NIX_GAME_DIR").expect("NIX_GAME_DIR must be set");
    
    let file = std::fs::File::open(format!("{}/MES.ARC", game_dir)).unwrap();
    let mut arc = Archive::open(file).unwrap();
    
    let start_entry = arc.entries().iter()
        .find(|e| String::from_utf8_lossy(&e.name).contains("START"))
        .expect("Could not find START.MES in MES.ARC");
    
    // Read and decompress the script
    let bytes = arc.read_by_name("START.MES", Compression::Lzss)
        .expect("Failed to read START.MES");
    
    // Parse the MES script
    let script = parse_script(&bytes).expect("Failed to parse START.MES");
    
    // Create VM and start executing
    let mut vm = Vm::new(script.statements);
    
    // Execute statements until blocker found or end
    let mut blocker_found = false;
    while vm.pc < vm.statements.len() {
        match vm.execute() {
            Ok(()) => {
                // Advance past END statement
                if vm.statements[vm.pc] == Statement::End {
                    break;
                }
                vm.pc += 1;
            }
            Err(e) => {
                // Blocker found - return the error
                let stmt = &vm.statements[vm.pc];
                if let Some(prev_stmt) = vm.statements.get(vm.pc - 1) {
                    println!("Previous statement: {:?}", prev_stmt);
                }
                if let Some(next_stmt) = vm.statements.get(vm.pc + 1) {
                    println!("Next statement (if any): {:?}", next_stmt);
                }
                return Err(VmError { message: format!("Blocker at {}: {}", vm.pc, e) });
            }
        }
    }
    
    Ok(())
}
