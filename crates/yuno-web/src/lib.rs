//! WebAssembly entry points for the YU-NO engine.

use wasm_bindgen::prelude::*;
use ai5_core::Config;

/// Version of the engine crate, for display in the web shell.
#[wasm_bindgen]
pub fn engine_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Parse an INI file and return the value for `section`/`key`, or `undefined`
/// in JavaScript if it is missing or the file is invalid.
#[wasm_bindgen]
pub fn ini_get(text: &str, section: &str, key: &str) -> Option<String> {
    Config::parse(text)
        .ok()?
        .get(section, key)
        .map(str::to_string)
}
