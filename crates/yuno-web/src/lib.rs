//! WebAssembly entry points for the YU-NO engine.
//!
//! wasm32-unknown-unknown has no filesystem, so game files are injected from
//! the browser (IndexedDB -> `register_file`) into an in-memory registry that
//! the engine reads through `std::io::Cursor`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;

use wasm_bindgen::prelude::*;
use ai5_core::{Archive, Compression, Vm};

thread_local! {
    /// Registered game files: upper-case name -> raw bytes.
    static FILES: RefCell<HashMap<String, Vec<u8>>> = RefCell::new(HashMap::new());
    /// The VM from the most recent `run_script`, kept alive so the frontend
    /// debug window can pull its syscall trace afterwards.
    static LAST_VM: RefCell<Option<Vm>> = RefCell::new(None);
}

/// Register a game file's raw bytes so the engine can read it.
///
/// Names are matched case-insensitively (the archive index upper-cases entry
/// names anyway). The frontend calls this with blobs read from IndexedDB.
#[wasm_bindgen]
pub fn register_file(name: &str, data: &[u8]) {
    FILES.with(|files| {
        files
            .borrow_mut()
            .insert(name.to_ascii_uppercase(), data.to_vec());
    });
}

/// Drop a registered file. Returns true if it was present.
#[wasm_bindgen]
pub fn unregister_file(name: &str) -> bool {
    FILES.with(|files| files.borrow_mut().remove(&name.to_ascii_uppercase()).is_some())
}

/// List registered file names.
#[wasm_bindgen]
pub fn registered_files() -> Vec<String> {
    FILES.with(|files| files.borrow().keys().cloned().collect())
}

/// Execute a MES script and return the framebuffer as a flat byte vector.
///
/// `archive` is the name of a registered archive (e.g. `MES.ARC`); `entry` is
/// the script entry inside it (e.g. `START.MES`). Execution stops at the first
/// VM error; the trace up to that point is available via [`take_syscall_trace`].
#[wasm_bindgen]
pub fn run_script(archive: &str, entry: &str) -> Result<Vec<u8>, String> {
    let bytes = FILES.with(|files| {
        files
            .borrow()
            .get(&archive.to_ascii_uppercase())
            .cloned()
    })
    .ok_or_else(|| {
        format!(
            "Archive not registered: {} (registered: {:?})",
            archive,
            registered_files()
        )
    })?;

    let mut archive =
        Archive::open(Cursor::new(bytes)).map_err(|e| format!("Archive open error: {}", e))?;

    let script_bytes = archive
        .read_by_name(entry, Compression::Lzss)
        .map_err(|e| format!("Failed to read entry {} from archive: {}", entry, e))?;

    let script = ai5_core::mes::parse_script(&script_bytes)
        .map_err(|e| format!("MES parse error: {}", e))?;

    let mut vm = Vm::new(script.statements);

    // Run until the script ends or the first VM error. Errors do not advance
    // the pc, so looping on them would spin forever.
    let mut error: Option<String> = None;
    while vm.pc < vm.statements.len() {
        if let Err(e) = vm.execute() {
            error = Some(format!("VM error at stmt[{}]: {}", vm.pc, e));
            break;
        }
    }

    // Keep the VM alive for trace inspection; extract the framebuffer now.
    let fb = vm.graphics.pixel_data().to_vec();
    LAST_VM.with(|vm_slot| *vm_slot.borrow_mut() = Some(vm));

    if let Some(msg) = error {
        // Surface the error but still return the framebuffer drawn so far.
        // The frontend reads the trace via take_syscall_trace().
        web_sys::console::error_1(&msg.into());
    }

    let mut result = Vec::with_capacity(fb.len() * 4);
    for pixel in fb {
        result.extend_from_slice(&pixel.to_le_bytes());
    }
    Ok(result)
}

/// Take (and clear) the syscall trace log of the most recent `run_script`.
///
/// Returns one line per traced event: syscall dispatches with their parameters
/// and outcome, plus statements the VM skipped as unimplemented.
#[wasm_bindgen]
pub fn take_syscall_trace() -> Vec<String> {
    LAST_VM.with(|vm_slot| match vm_slot.borrow_mut().as_mut() {
        Some(vm) => vm.take_trace(),
        None => Vec::new(),
    })
}

/// Get the framebuffer size in bytes (320x240 RGBA).
#[wasm_bindgen]
pub fn get_framebuffer_size() -> usize {
    ai5_core::graphics::SCREEN_WIDTH as usize * ai5_core::graphics::SCREEN_HEIGHT as usize * 4
}