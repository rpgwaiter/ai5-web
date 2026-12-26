//! Native player for PC-98 PMD/M86 music modules (YU-NO's PLAY6 driver format).
//!
//! The M86 modules carry per-part byte streams (FM1-6, SSG1-3, ADPCM, rhythm)
//! interpreted by the game's sound driver. This crate reimplements that
//! driver's runtime semantics natively: a tick engine plus per-part stream
//! interpreters that emit OPNA register writes (and ADPCM sample triggers),
//! so YU-NO's music plays through the existing [`opna`] chip emulation instead
//! of through converted VGM rips.
//!
//! Format facts were derived empirically from the YU-NO module set (Hoot
//! archive) and cross-checked against published driver behavior; no code is
//! copied from any existing implementation. See `docs/m86-format.md`.
//!
//! Status: header parsing complete; ADPCM-part note/loop/command decoding in
//! place; FM/SSG part interpreters and the sample-bank loader are next.

pub mod chip;
pub mod header;
pub mod samples;
pub mod stream;

pub use chip::{apply, kit_image, load_kit, ticks_per_second};
pub use header::Header;
pub use samples::{encode, read_wav_pcm, Region, KIT};
pub use stream::{Event, Part, Player};