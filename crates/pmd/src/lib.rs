//! Native player for YU-NO's PC-98 M86 music modules (PLAY6 driver format).
//!
//! The M86 modules carry per-part byte streams (FM1-6, SSG1-3, rhythm) plus
//! an FM tone table, interpreted at runtime by the game's PLAY6 sound driver.
//! This crate is a faithful port of that driver (see `driver`): it reproduces
//! the driver's OPNA register writes tick-for-tick, so YU-NO's music plays
//! through the [`opna`] chip emulation instead of through converted VGM rips.
//!
//! Format facts and the port's provenance are documented in
//! `docs/m86-format.md`. No code is copied from any existing implementation;
//! 98fmplayer's `fmdriver_fmp.c` was consulted as a behavioural reference.

pub mod chip;
pub mod driver;
pub mod header;
pub mod samples;

pub use chip::{kit_image, load_kit};
pub use driver::{Driver, LfoF, Part};
pub use header::Header;
pub use samples::{encode, read_wav_pcm, Region, KIT};