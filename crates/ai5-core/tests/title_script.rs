//! Integration test to find the first blocker when running START.MES title script.
//! This test loads the real title script and executes step by step, reporting where it stops.

use std::env;
use ai5_core::{arc::{Archive, Compression}, mes::parse_script, vm::Vm};

/// Run only when YUNO_GAME_DIR environment variable is set.
#[test]
#[cfg_attr(not(feature = "yuno"), ignore)]
fn title_script_first_blocker() {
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
    
    // Display the first few statements
    for (i, stmt) in script.statements.iter().take(20).enumerate() {
        println!("[{:3}] {:?}", i, stmt);
    }
    
    // Create VM and start executing
    let mut vm = Vm::new(script.statements);
    
    // Execute statements one at a time until we hit an error
    while vm.pc < vm.statements.len() {
        println!("\nExecuting statement {}: {:?}", vm.pc, vm.statements[vm.pc]);
        match vm.execute() {
            Ok(()) => {
                println!("  -> Success, advancing to statement {}", vm.pc + 1);
            }
            Err(e) => {
                println!("\n=== BLOCKER FOUND ===");
                println!("Statement address (index): {}", vm.pc);
                println!("Error: {}", e);
                
                // Also show context around the blocker
                let stmt = &vm.statements[vm.pc];
                if let Some(prev_stmt) = vm.statements.get(vm.pc - 1) {
                    println!("Previous statement: {:?}", prev_stmt);
                }
                if let Some(next_stmt) = vm.statements.get(vm.pc + 1) {
                    println!("Next statement (if any): {:?}", next_stmt);
                }
                
                return; // Report and stop
            }
        }
    }
    
    println!("\n=== Script completed successfully ===");
}
