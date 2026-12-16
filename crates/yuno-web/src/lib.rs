//! WebAssembly entry points for the YU-NO engine.
//!
//! wasm32-unknown-unknown has no filesystem, so game files are injected from
//! the browser (IndexedDB -> `register_file`) into an in-memory registry. The
//! engine reads them through [`GameFiles`], which opens the archives over
//! `std::io::Cursor`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;

use wasm_bindgen::prelude::*;
use ai5_core::{Archive, Compression, GameFiles, Vm};

/// Archive holding data files (`asset_data_load`).
const DATA_ARCHIVE: &str = "DATA.ARC";
/// Archive holding CG/background images (`_asset_cg_load`).
const BG_ARCHIVE: &str = "BG.ARC";

thread_local! {
    /// Registered game files: upper-case name -> raw bytes.
    static FILES: RefCell<HashMap<String, Vec<u8>>> = RefCell::new(HashMap::new());
    /// The VM from the most recent `run_script`, kept alive so the frontend
    /// debug window can pull its syscall trace afterwards.
    static LAST_VM: RefCell<Option<Vm>> = RefCell::new(None);
    /// Raw bytes of the small (size <= 18) font face, DotGothic16.
    static FONT_SMALL: RefCell<Option<Vec<u8>>> = RefCell::new(None);
    /// Raw bytes of the large font face, Kosugi.
    static FONT_LARGE: RefCell<Option<Vec<u8>>> = RefCell::new(None);
}

/// Register the small font face (DotGothic16, OFL 1.1) raw bytes. The
/// frontend fetches it once and the engine rasterizes glyphs from it.
#[wasm_bindgen]
pub fn register_font_small(data: &[u8]) {
    FONT_SMALL.with(|f| *f.borrow_mut() = Some(data.to_vec()));
}

/// Register the large font face (Kosugi, OFL 1.1) raw bytes.
#[wasm_bindgen]
pub fn register_font_large(data: &[u8]) {
    FONT_LARGE.with(|f| *f.borrow_mut() = Some(data.to_vec()));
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

/// Read one entry from a registered archive, if both exist and parse.
fn read_archive_entry(archive: &str, entry: &str, compression: Compression) -> Option<Vec<u8>> {
    let bytes = FILES.with(|files| files.borrow().get(&archive.to_ascii_uppercase()).cloned())?;
    let mut arc = Archive::open(Cursor::new(bytes)).ok()?;
    arc.read_by_name(&entry.to_ascii_uppercase(), compression).ok()
}

/// [`GameFiles`] backed by the browser-side registry.
struct WebFiles {
    mes_archive: String,
}

impl GameFiles for WebFiles {
    fn mes(&mut self, name: &str) -> Option<Vec<u8>> {
        read_archive_entry(&self.mes_archive, name, Compression::Lzss)
    }
    fn data(&mut self, name: &str) -> Option<Vec<u8>> {
        read_archive_entry(DATA_ARCHIVE, name, Compression::Lzss)
    }
    fn cg(&mut self, name: &str) -> Option<Vec<u8>> {
        read_archive_entry(BG_ARCHIVE, name, Compression::Raw)
    }
    fn save(&mut self, name: &str) -> Option<Vec<u8>> {
        FILES.with(|files| files.borrow().get(&name.to_ascii_uppercase()).cloned())
    }
}

/// Run a MES script and return the framebuffer as little-endian BGRA bytes.
///
/// `archive` is the registered MES archive (e.g. `MES.ARC`); `entry` is the
/// script inside it (e.g. `START.MES`). Execution stops at the first error.
/// The error is logged to the console, the framebuffer drawn so far is still
/// returned, and the trace is available from [`take_syscall_trace`].
#[wasm_bindgen]
pub fn run_script(archive: &str, entry: &str) -> Result<Vec<u8>, String> {
    if !FILES.with(|f| f.borrow().contains_key(&archive.to_ascii_uppercase())) {
        return Err(format!(
            "Archive not registered: {} (registered: {:?})",
            archive,
            registered_files()
        ));
    }
    let files = WebFiles { mes_archive: archive.to_ascii_uppercase() };
    let mut vm = Vm::new(Box::new(files));
    // Attach the registered font faces, if the frontend provided them.
    FONT_SMALL.with(|f| {
        if let Some(bytes) = f.borrow().as_ref() {
            if let Err(e) = vm.fonts.set_small_font(bytes) {
                web_sys::console::error_1(&format!("small font: {}", e).into());
            }
        }
    });
    FONT_LARGE.with(|f| {
        if let Some(bytes) = f.borrow().as_ref() {
            if let Err(e) = vm.fonts.set_large_font(bytes) {
                web_sys::console::error_1(&format!("large font: {}", e).into());
            }
        }
    });
    let result = vm.run_mes(entry);

    if let Err(e) = &result {
        web_sys::console::error_1(&format!("VM stopped in {}: {}", entry, e).into());
    }

    let fb = vm.graphics.to_bgra();
    let mut out = Vec::with_capacity(fb.len() * 4);
    for pixel in &fb {
        out.extend_from_slice(&pixel.to_le_bytes());
    }
    LAST_VM.with(|vm_slot| *vm_slot.borrow_mut() = Some(vm));
    Ok(out)
}

/// Take (and clear) the syscall trace log of the most recent `run_script`.
///
/// Returns one line per SYS/UTIL call with its parameters and outcome, plus warnings.
#[wasm_bindgen]
pub fn take_syscall_trace() -> Vec<String> {
    LAST_VM.with(|vm_slot| match vm_slot.borrow_mut().as_mut() {
        Some(vm) => vm.take_trace(),
        None => Vec::new(),
    })
}

/// Get the framebuffer size in bytes (640x400 BGRA).
#[wasm_bindgen]
pub fn get_framebuffer_size() -> usize {
    let (w, h) = ai5_core::graphics::SURFACE_SIZES[0];
    w as usize * h as usize * 4
}
