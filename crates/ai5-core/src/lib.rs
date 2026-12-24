//! Platform-independent core of the ai5-sdl2 engine, ported to Rust.
//!
//! This crate must not depend on browser APIs so it can be tested natively.
//! Game-specific data (YU-NO and friends) is loaded from the user's own files.

pub mod anim;
pub mod arc;
pub mod audio;
pub mod config;
pub mod cursor;
pub mod effects;
pub mod font;
pub mod gp8;
pub mod graphics;
pub mod input;
pub mod mes;
pub mod memory;
pub mod s2u;
pub mod state;
pub mod tables;
pub mod voice;
pub mod vm;
pub mod lzss;

pub use arc::{Archive, ArcError, Compression, Entry};
pub use config::{Config, ConfigError};
pub use mes::{MesError, Expr, BinOp, Statement};
pub use vm::{GameFiles, ParkReason, Vm, VmError};
