//! WebAssembly entry points for the YU-NO engine.
//!
//! wasm32-unknown-unknown has no filesystem, so game files are injected from
//! the browser (IndexedDB -> `register_file`) into an in-memory registry. The
//! engine reads them through [`GameFiles`], which opens the archives over
//! `std::io::Cursor`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;

use wasm_bindgen::prelude::*;
use ai5_core::{Archive, Compression, GameFiles, ParkReason, Vm};

mod mixer;

use mixer::{Mixer, MIX_RATE};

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
    /// Raw bytes of the English face (`FONT_ENG`; Kosugi on this page).
    static FONT_ENG: RefCell<Option<Vec<u8>>> = RefCell::new(None);
    /// `yuno_eng` (main.c): English TLWiki build — ENG face + ENG text path.
    static YUNO_ENG: Cell<bool> = Cell::new(false);
    /// Status of the most recent run: `parked`, `finished`, or the error text.
    static LAST_STATUS: RefCell<Option<String>> = RefCell::new(None);
    /// The engine-side audio mixer: music (YM2608 emulation), SE (PCM decoded
    /// in-engine) and voices (PCM the page pushes) mixed into one stream the
    /// page plays (TODO "VGM": all playback in-engine, per-source gains).
    static MIXER: RefCell<Mixer> = RefCell::new(Mixer::new());
}

/// Name candidates for a registry lookup: the event name as-is, upper-cased,
/// and with both separator spellings (scripts use `SFX\...`, archives `/`).
fn file_candidates(name: &str) -> Vec<String> {
    let mut out = vec![name.to_ascii_uppercase()];
    let slash = name.replace('\\', "/").to_ascii_uppercase();
    if !out.contains(&slash) {
        out.push(slash.clone());
    }
    let back = slash.replace('/', "\\");
    if !out.contains(&back) {
        out.push(back);
    }
    out
}

fn registered_file(name: &str) -> Option<Vec<u8>> {
    FILES.with(|files| {
        let files = files.borrow();
        file_candidates(name).iter().find_map(|k| files.get(k).cloned())
    })
}

/// Load a .vgm as the music source (the page fetches the rip; the engine owns
/// playback and looping from here on).
#[wasm_bindgen]
pub fn mixer_music_load(data: &[u8]) -> Result<(), String> {
    MIXER.with(|m| m.borrow_mut().music_load(data))
}

#[wasm_bindgen]
pub fn mixer_module_load(data: &[u8], kit: &[u8]) -> Result<(), String> {
    MIXER.with(|m| m.borrow_mut().music_module_load(data, kit))
}

#[wasm_bindgen]
pub fn mixer_music_stop() {
    MIXER.with(|m| m.borrow_mut().music_stop())
}

/// Per-rip loudness calibration (RMS ratio vs the known-good recording).
#[wasm_bindgen]
pub fn mixer_set_music_gain(gain: f32) {
    MIXER.with(|m| m.borrow_mut().set_music_gain(gain));
}

/// Per-channel music output gains, percent (0 = silent, 100 = unity). These
/// drive the in-game music chip (and are mirrored by the on-page M86 player
/// tool's channel mixer) so the page can tune FM1-6 / SSG / ADPCM levels live.
#[wasm_bindgen]
pub fn mixer_set_fm_gain(ch: u32, pct: u32) {
    MIXER.with(|m| m.borrow_mut().set_music_fm_gain(ch as usize, pct.min(100) as u8));
}

#[wasm_bindgen]
pub fn mixer_set_ssg_gain(pct: u32) {
    MIXER.with(|m| m.borrow_mut().set_music_ssg_gain(pct.min(100) as u8));
}

#[wasm_bindgen]
pub fn mixer_set_adpcm_a_gain(pct: u32) {
    MIXER.with(|m| m.borrow_mut().set_music_adpcm_a_gain(pct.min(100) as u8));
}

#[wasm_bindgen]
pub fn mixer_set_adpcm_b_gain(pct: u32) {
    MIXER.with(|m| m.borrow_mut().set_music_adpcm_b_gain(pct.min(100) as u8));
}

/// Play an SE clip by name: first the file registry (SFX clips the page
/// registered), then the EFFECT.ARC archive the game ships SE tracks in
/// (`SE01.WAV` & co). WAV is decoded in-engine either way.
#[wasm_bindgen]
pub fn mixer_se_play_name(ch: u32, name: &str) -> Result<(), String> {
    let bytes = registered_file(name).or_else(|| effect_archive_entry(name));
    let bytes = bytes.ok_or_else(|| format!("no registered file for SE {name:?}"))?;
    MIXER.with(|m| m.borrow_mut().se_play(ch, &bytes))
}

/// Look an SE track up inside a registered EFFECT.ARC archive, trying the
/// name as-is and with either separator (scripts use `SFX\...`, archives
/// store bare upper-case names).
fn effect_archive_entry(name: &str) -> Option<Vec<u8>> {
    let archive = FILES.with(|files| files.borrow().get("EFFECT.ARC").cloned())?;
    let entry = name.replace('\\', "/");
    let entry = entry.rsplit('/').next().unwrap_or(&entry).to_ascii_uppercase();
    let mut arc = Archive::open(Cursor::new(archive)).ok()?;
    arc.read_by_name(&entry, Compression::Raw).ok()
}

/// Load the PC-98 `EFFECT.DAT` OPNA sound-effect bank. Returns the number of
/// effects parsed. The page fetches it once at boot (like the M86 music);
/// after this, `seNN.wav` SE requests render through the OPNA chip instead of
/// the PCM path.
#[wasm_bindgen]
pub fn mixer_effect_bank_load(data: &[u8]) -> Result<usize, String> {
    MIXER.with(|m| m.borrow_mut().effect_bank_load(data))
}

/// Play PC-98 OPNA effect `id` on VM channel `ch` (see
/// [`Mixer::se_play_effect`]).
#[wasm_bindgen]
pub fn mixer_se_play_effect(ch: u32, id: u32) -> Result<(), String> {
    MIXER.with(|m| m.borrow_mut().se_play_effect(ch, id as u16))
}

/// Map an SE clip name to its `EFFECT.DAT` id. The PC-98 scripts request
/// sound effects as bare `seNN.wav` (the Windows `EFFECT.ARC` stores the same
/// slots as `SENN.WAV`); the OPNA bank indexes them by the numeric id, so
/// `se07.wav` → 7. Returns `None` for any other shape (`sfx\...`, voice, …),
/// which falls through to the PCM path.
fn se_effect_id(name: &str) -> Option<u16> {
    let base = name.replace('\\', "/");
    let base = base.rsplit('/').next().unwrap_or(&base);
    let stem = match base.rfind('.') {
        Some(dot) => &base[..dot],
        None => base,
    };
    let digits = stem.strip_prefix("se").or_else(|| stem.strip_prefix("SE"))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u16>().ok()
}

#[wasm_bindgen]
pub fn mixer_se_stop(ch: u32) {
    MIXER.with(|m| m.borrow_mut().se_stop(ch))
}

/// Store a decoded voice clip's PCM (the page decodes the fan-pack OGGs; the
/// engine mixes and gates them).
#[wasm_bindgen]
pub fn mixer_voice_push(name: &str, pcm: &[i16], rate: u32) {
    MIXER.with(|m| m.borrow_mut().voice_push(name, pcm, rate))
}

#[wasm_bindgen]
pub fn mixer_voice_play(name: &str) {
    MIXER.with(|m| m.borrow_mut().voice_play(name))
}

#[wasm_bindgen]
pub fn mixer_voice_stop(name: &str) {
    MIXER.with(|m| m.borrow_mut().voice_stop(name))
}

/// Per-source group gain (0=music, 1=SE, 2=voice): the arbitrary per-source
/// mixing the TODO asks for (voices louder than music, etc.).
#[wasm_bindgen]
pub fn mixer_set_gain(group: u32, gain: f32) {
    MIXER.with(|m| m.borrow_mut().set_gain(group, gain))
}

#[wasm_bindgen]
pub fn mixer_gain(group: u32) -> f32 {
    MIXER.with(|m| m.borrow().gain(group))
}

#[wasm_bindgen]
pub fn mixer_set_volume(ch: u32, gain: f32) {
    MIXER.with(|m| m.borrow_mut().set_volume(ch, gain))
}

#[wasm_bindgen]
pub fn mixer_set_fade(ch: u32, gain: f32, ms: u32) {
    MIXER.with(|m| m.borrow_mut().set_fade(ch, gain, ms))
}

#[wasm_bindgen]
pub fn mixer_set_voice_enabled(on: bool) {
    MIXER.with(|m| m.borrow_mut().set_voice_enabled(on));
    set_voice_enabled(on);
}

/// Render `frames` stereo frames of the mixed stream at [`MIX_RATE`].
#[wasm_bindgen]
pub fn mixer_generate(frames: u32) -> Vec<i16> {
    MIXER.with(|m| m.borrow_mut().generate(frames))
}

#[wasm_bindgen]
pub fn mixer_rate() -> u32 {
    MIX_RATE
}

/// Toggle MegaGRRL hardware passthrough: while on, music register writes are
/// captured and encoded to device bytecode instead of being rendered locally
/// (SE/voice keep mixing). The page drains the bytecode with
/// [`mixer_hw_poll`] and streams it to the device over WebSerial
/// (`frontend/megagrrl.js`, PROTOCOL.md in `external/MegaGRRL/poc`).
#[wasm_bindgen]
pub fn mixer_set_hw_capture(on: bool) {
    MIXER.with(|m| m.borrow_mut().set_hw_capture(on));
}

/// Whether hardware passthrough is active.
#[wasm_bindgen]
pub fn mixer_hw_capture_on() -> bool {
    MIXER.with(|m| m.borrow().hw_capture_on())
}

/// Drain the MegaGRRL bytecode captured since the last poll (empty when
/// capture is off or nothing new happened).
#[wasm_bindgen]
pub fn mixer_hw_poll() -> Vec<u8> {
    MIXER.with(|m| m.borrow_mut().hw_poll())
}

/// Drain the VM's audio events: the engine applies everything it can play
/// itself (SE play/stop/volume/fade, music stop/volume/fade, voice stops) and
/// returns JSON for the two events the page must serve — BGM play (fetch the
/// VGM rip) and voice play (decode the fan-pack OGG).
#[wasm_bindgen]
pub fn drain_audio_events() -> String {
    let events = LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.take_audio_events(),
        None => Vec::new(),
    });
    let mut forward = String::from("[");
    let mut n_fwd = 0;
    MIXER.with(|slot| {
        let mut m = slot.borrow_mut();
        for e in events.iter() {
            web_sys::console::log_1(
                &format!("[se-debug-all] ch={} kind={:?} name={:?} gain={} ms={} stop={}",
                    e.channel, e.kind, e.name, e.gain, e.ms, e.stop).into(),
            );
            let ch = e.channel as u32;
            let is_voice = e.channel >= 4;
            // OPNA effect SE: a bare `seNN.wav` request whose id is in the
            // loaded EFFECT.DAT bank renders through the chip in-engine, so
            // it never reaches the page (no fetch, no PCM). Anything else
            // (`sfx\` clips, ids the bank lacks) falls through to the page.
            if !is_voice
                && ch != 0
                && matches!(e.kind, ai5_core::audio::AudioEventKind::Play)
                && se_effect_id(&e.name).map_or(false, |id| m.se_play_effect(ch, id).is_ok())
            {
                web_sys::console::log_1(
                    &format!("[se-debug] {:?} ch={} -> OPNA", e.name, ch).into(),
                );
                continue;
            }
            // Every other play reaches the page: BGM needs its module
            // fetched, voices their OGG decoded, and SFX clips their bytes
            // registered before the engine can decode them.
            let needs_page = matches!(e.kind, ai5_core::audio::AudioEventKind::Play);
            if needs_page {
                if ch != 0 && !is_voice {
                    web_sys::console::log_1(
                        &format!("[se-debug] {:?} ch={} -> forwarded to page", e.name, ch).into(),
                    );
                }
                if n_fwd > 0 {
                    forward.push(',');
                }
                forward.push_str(&event_json(e));
                n_fwd += 1;
                continue;
            }
            match e.kind {
                ai5_core::audio::AudioEventKind::Play => {
                    if is_voice {
                        m.voice_play(&e.name);
                    } else if let Err(_err) =
                        m.se_play(ch, &registered_file(&e.name).unwrap_or_default())
                    {
                        web_sys::console::log_1(
                            &format!("[se-debug] {:?} ch={} -> PCM/fallthrough (err)", e.name, ch)
                                .into(),
                        );
                        // Missing or undecodable clip: stay silent, like a
                        // failed fetch on the old Web Audio path (docs §7).
                    }
                }
                ai5_core::audio::AudioEventKind::Stop => {
                    if e.channel == 0 {
                        m.music_stop();
                    } else if is_voice {
                        if e.name.is_empty() {
                            m.voice_stop_all();
                        } else {
                            m.voice_stop(&e.name);
                        }
                    } else {
                        m.se_stop(ch);
                    }
                }
                ai5_core::audio::AudioEventKind::SetVolume => m.set_volume(ch, e.gain),
                ai5_core::audio::AudioEventKind::Fade => m.set_fade(ch, e.gain, e.ms),
            }
        }
    });
    forward.push(']');
    forward
}

fn event_json(e: &ai5_core::audio::AudioEvent) -> String {
    format!(
        "{{\"channel\":{},\"kind\":\"{}\",\"name\":{},\"gain\":{},\"ms\":{},\"stop\":{}}}",
        e.channel,
        match e.kind {
            ai5_core::audio::AudioEventKind::Play => "play",
            ai5_core::audio::AudioEventKind::Stop => "stop",
            ai5_core::audio::AudioEventKind::SetVolume => "volume",
            ai5_core::audio::AudioEventKind::Fade => "fade",
        },
        json_str(&e.name),
        e.gain,
        e.ms,
        e.stop
    )
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Register the small font face (DotGothic16, OFL 1.1) raw bytes. The
/// frontend fetches it once and the engine rasterizes glyphs from it.
#[wasm_bindgen]
pub fn register_font_small(data: &[u8]) {
    console_error_panic_hook::set_once();
    FONT_SMALL.with(|f| *f.borrow_mut() = Some(data.to_vec()));
}

/// Register the large font face (Kosugi, OFL 1.1) raw bytes.
#[wasm_bindgen]
pub fn register_font_large(data: &[u8]) {
    FONT_LARGE.with(|f| *f.borrow_mut() = Some(data.to_vec()));
}

/// Register the English face raw bytes. C's `FONT_ENG`, used at every
/// size while `yuno_eng` is set.
#[wasm_bindgen]
pub fn register_font_eng(data: &[u8]) {
    FONT_ENG.with(|f| *f.borrow_mut() = Some(data.to_vec()));
}

/// Set `yuno_eng` (C's main.c global, set once for the `yuno-eng` game
/// name). The page flips it per run from the language selection; it must
/// be set before `run_script`/`run_script_bounded`, which read it here.
#[wasm_bindgen]
pub fn set_yuno_english(on: bool) {
    YUNO_ENG.with(|c| c.set(on));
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

/// Feed the mouse-cursor position (game coordinates) from a browser mouse
/// event. C reads the hardware cursor instead; the port has none, so the host
/// supplies it. No-op until a VM exists (before the first `run_script`).
#[wasm_bindgen]
pub fn set_cursor_pos(x: u32, y: u32) {
    LAST_VM.with(|slot| {
        if let Some(vm) = slot.borrow_mut().as_mut() {
            vm.set_cursor_pos(x, y);
        }
    });
}

/// Toggle the fan-pack voice overlay (docs/voice-lines.md). Stock YU-NO has
/// no voice trigger, so playback is gated by this flag and off by default.
#[wasm_bindgen]
pub fn set_voice_enabled(on: bool) {
    LAST_VM.with(|slot| {
        if let Some(vm) = slot.borrow_mut().as_mut() {
            vm.voice_enabled = on;
        }
    });
}

/// Cursor state line (`loaded= visible= current= frames= animating=`) for the
/// frontend's CSS cursor: `current` indexes the pre-extracted AI5WIN.EXE
/// cursor images (see the `cursor_extract` example and `frontend/cursors/`).
/// C hands the bitmap to the OS as a hardware cursor (`cursor.c`); the browser
/// equivalent is swapping `cursor: url(...)`. Before the first run the game
/// has no cursor of its own, so report the idle state.
#[wasm_bindgen]
pub fn get_cursor_state() -> String {
    LAST_VM.with(|slot| match slot.borrow().as_ref() {
        Some(vm) => vm.cursor_state(),
        None => "loaded=false visible=true current=0 frames=2 animating=false".to_string(),
    })
}

/// A snapshot of the current game state for the frontend HUD: instruction
/// pointer, step/clock counts, park reason, call stack (which script is
/// running), menu state, and mouse-cursor position — plus the registered
/// game files.
#[wasm_bindgen]
pub fn get_game_state() -> String {
    let files = registered_files();
    LAST_VM.with(|slot| match slot.borrow().as_ref() {
        Some(vm) => {
            let mut state = vm.debug_state();
            state.push_str("\nfiles: ");
            state.push_str(&files.join(", "));
            state
        }
        None => "no game state yet — run the title script first".to_string(),
    })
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
    // std::time::Instant panics on wasm32-unknown-unknown; drive the VM clock
    // from the page clock instead (monotonic, like SDL_GetTicks). The engine
    // runs in a Web Worker, where `web_sys::window()` is `None` (the global is
    // a WorkerGlobalScope, not a Window), so the fallback must still advance:
    // a bare `Date::now() as u32` saturates to `u32::MAX` and freezes the
    // clock, which hangs the real-time palette waits — on wasm32 they spin on
    // the clock with no step budget (`vm.rs` classics_palette crossfade). Measure
    // from `clock_base` so the fallback starts near zero and ticks in ms.
    let clock_base = js_sys::Date::now() as u64;
    vm.now_ms = Box::new(move || {
        web_sys::window()
            .and_then(|w| w.performance())
            .map(|p| p.now() as u32)
            .unwrap_or_else(|| ((js_sys::Date::now() as u64).wrapping_sub(clock_base)) as u32)
    });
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
    FONT_ENG.with(|f| {
        if let Some(bytes) = f.borrow().as_ref() {
            if let Err(e) = vm.fonts.set_eng_font(bytes) {
                web_sys::console::error_1(&format!("eng font: {}", e).into());
            }
        }
    });
    // `yuno_eng` (main.c): the page sets this per run from the language
    // selection; the ENG face and ENG text path both key off it.
    vm.yuno_eng = YUNO_ENG.with(|c| c.get());
    let result = vm.run_mes(entry);

    if let Err(e) = &result {
        web_sys::console::error_1(&format!("VM stopped in {}: {}", entry, e).into());
    }

    let fb = vm.graphics.to_bgra();
    let mut out = Vec::with_capacity(fb.len() * 4);
    for pixel in &fb {
        out.extend_from_slice(&pixel.to_le_bytes());
    }
    let status = if vm.is_parked() {
        "parked".to_string()
    } else if result.is_ok() {
        "finished".to_string()
    } else {
        result.as_ref().err().map(|e| e.message.clone()).unwrap_or_default()
    };
    LAST_VM.with(|vm_slot| *vm_slot.borrow_mut() = Some(vm));
    LAST_STATUS.with(|s| *s.borrow_mut() = Some(status));
    Ok(out)
}

/// Run a MES script in chunked (streaming) mode and return the framebuffer as
/// little-endian BGRA bytes.
///
/// Same setup as [`run_script`], but the first chunk runs under a real-time
/// budget of `chunk_ms`: the VM parks with `ParkReason::TimeBudget` at the
/// start of the next statement and the host renders what has been drawn so
/// far. Keep pulling chunks with [`run_chunk`] until [`stream_done`] is true.
#[wasm_bindgen]
pub fn run_script_bounded(archive: &str, entry: &str, chunk_ms: u32) -> Result<Vec<u8>, String> {
    if !FILES.with(|f| f.borrow().contains_key(&archive.to_ascii_uppercase())) {
        return Err(format!(
            "Archive not registered: {} (registered: {:?})",
            archive,
            registered_files()
        ));
    }
    let files = WebFiles { mes_archive: archive.to_ascii_uppercase() };
    let mut vm = Vm::new(Box::new(files));
    // Same clock as `run_script` (see the note there): `performance.now()`
    // where available, a monotonic `Date` fallback in the worker. The budget
    // is measured against this clock.
    let clock_base = js_sys::Date::now() as u64;
    vm.now_ms = Box::new(move || {
        web_sys::window()
            .and_then(|w| w.performance())
            .map(|p| p.now() as u32)
            .unwrap_or_else(|| ((js_sys::Date::now() as u64).wrapping_sub(clock_base)) as u32)
    });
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
    FONT_ENG.with(|f| {
        if let Some(bytes) = f.borrow().as_ref() {
            if let Err(e) = vm.fonts.set_eng_font(bytes) {
                web_sys::console::error_1(&format!("eng font: {}", e).into());
            }
        }
    });
    vm.yuno_eng = YUNO_ENG.with(|c| c.get());
    let result = vm.run_mes_bounded(entry, chunk_ms);

    // A budget park is the expected mid-stream yield, not a failure: only
    // real errors are logged (unlike `run_script`, which logs every Err,
    // parks included).
    if let Err(e) = &result {
        if !e.parked {
            web_sys::console::error_1(&format!("VM stopped in {}: {}", entry, e).into());
        }
    }

    let fb = vm.graphics.to_bgra();
    let mut out = Vec::with_capacity(fb.len() * 4);
    for pixel in &fb {
        out.extend_from_slice(&pixel.to_le_bytes());
    }
    let status = if vm.is_parked() {
        "parked".to_string()
    } else if result.is_ok() {
        "finished".to_string()
    } else {
        result.as_ref().err().map(|e| e.message.clone()).unwrap_or_default()
    };
    LAST_VM.with(|vm_slot| *vm_slot.borrow_mut() = Some(vm));
    LAST_STATUS.with(|s| *s.borrow_mut() = Some(status));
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

/// Queue a key press for the VM to consume at its next blocking point.
/// Codes are the `ai5_core::input` constants: ACTIVATE 0, CANCEL 1, UP 2,
/// DOWN 3, LEFT 4, RIGHT 5, SHIFT 6, CTRL 7.
#[wasm_bindgen]
pub fn push_input(code: u32) {
    LAST_VM.with(|slot| {
        if let Some(vm) = slot.borrow_mut().as_mut() {
            vm.push_input(code);
        }
    });
}

/// True while the VM waits for input at a blocking point.
#[wasm_bindgen]
pub fn is_parked() -> bool {
    LAST_VM.with(|slot| slot.borrow().as_ref().is_some_and(|vm| vm.is_parked()))
}

/// Why the VM is parked (`WaitKey` or `Menu`), if it is.
#[wasm_bindgen]
pub fn park_reason() -> Option<String> {
    LAST_VM.with(|slot| slot.borrow().as_ref().and_then(|vm| vm.park_reason()).map(|r| format!("{:?}", r)))
}

/// Status of the most recent run: `parked`, `finished`, or the stop error.
#[wasm_bindgen]
pub fn last_run_status() -> String {
    LAST_STATUS.with(|s| s.borrow().clone()).unwrap_or_else(|| "not started".to_string())
}

/// Resume a parked VM until it parks again, ends, or errors; returns the
/// framebuffer as little-endian BGRA bytes. A no-op run (not parked) returns
/// the current framebuffer without executing anything.
#[wasm_bindgen]
pub fn tick() -> Result<Vec<u8>, String> {
    let result = LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.tick().map_err(|e| e.message.clone()),
        None => Err("no script running".to_string()),
    });
    if let Err(msg) = &result {
        LAST_STATUS.with(|s| *s.borrow_mut() = Some(msg.clone()));
        return Err(msg.clone());
    }
    if is_parked() {
        LAST_STATUS.with(|s| *s.borrow_mut() = Some("parked".to_string()));
    } else {
        LAST_STATUS.with(|s| *s.borrow_mut() = Some("finished".to_string()));
    }
    Ok(framebuffer_bytes())
}

/// Resume the streaming VM for one chunk and return the framebuffer as
/// little-endian BGRA bytes. The VM runs for at most `chunk_ms` of real time
/// (or until it parks at a real blocking point, finishes, or errors). Pair
/// with [`stream_done`]: keep calling while it is false. Like [`tick`], a
/// resumed run reports parks as `Ok` — the park state tells a budget stop
/// from the end of the script.
#[wasm_bindgen]
pub fn run_chunk(chunk_ms: u32) -> Result<Vec<u8>, String> {
    let result = LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.run_bounded(chunk_ms).map_err(|e| e.message.clone()),
        None => Err("no script running".to_string()),
    });
    if let Err(msg) = &result {
        LAST_STATUS.with(|s| *s.borrow_mut() = Some(msg.clone()));
        return Err(msg.clone());
    }
    if is_parked() {
        LAST_STATUS.with(|s| *s.borrow_mut() = Some("parked".to_string()));
    } else {
        LAST_STATUS.with(|s| *s.borrow_mut() = Some("finished".to_string()));
    }
    Ok(framebuffer_bytes())
}

/// True when the streaming loop should stop: the VM is parked at a real
/// blocking point (input/menu), the run finished, or it errored. A
/// `TimeBudget` park is a mid-stream yield — keep streaming.
#[wasm_bindgen]
pub fn stream_done() -> bool {
    LAST_VM.with(|slot| match slot.borrow().as_ref() {
        Some(vm) => !matches!(vm.park_reason(), Some(ParkReason::TimeBudget)),
        None => true,
    })
}

/// Audio events the VM produced since the last call, as a JSON array:
/// `{channel, kind, name, gain, ms, stop}` per event (`kind` is "play"/
/// "stop"/"volume"/"fade"). The worker drains these after each run and
/// forwards them to the main-thread Web Audio player; the VM tracks channel
/// state (so scripts can query playback) but never plays audio itself
/// (divergence, docs §7).
#[wasm_bindgen]
pub fn take_audio_events() -> String {
    let events = LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.take_audio_events(),
        None => Vec::new(),
    });
    let mut out = String::from("[");
    for (i, e) in events.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let kind = match e.kind {
            ai5_core::audio::AudioEventKind::Play => "play",
            ai5_core::audio::AudioEventKind::Stop => "stop",
            ai5_core::audio::AudioEventKind::SetVolume => "volume",
            ai5_core::audio::AudioEventKind::Fade => "fade",
        };
        out.push_str(&format!(
            "{{\"channel\":{},\"kind\":\"{}\",\"name\":\"{}\",\"gain\":{},\"ms\":{},\"stop\":{}}}",
            e.channel,
            kind,
            json_escape(&e.name),
            e.gain,
            e.ms,
            e.stop
        ));
    }
    out.push(']');
    out
}

/// Escape a string for JSON (track names are ASCII archive entries, but be
/// safe).
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The main thread reports a decoded track's length (ms) so one-shot SE
/// playback can end — C's mixer knows when a chunk finishes on its own. The
/// BGM repeats and ignores it.
#[wasm_bindgen]
pub fn audio_set_duration(channel: u8, ms: u32) {
    LAST_VM.with(|slot| {
        if let Some(vm) = slot.borrow_mut().as_mut() {
            vm.audio_set_duration(channel as usize, ms);
        }
    });
}

/// Take (and clear) the pending save-file writes for the host:
/// `[{"name":"FLAG03","data":"<base64>"}]`. The host persists each file
/// (IndexedDB) and re-registers it with the engine, mirroring C's on-disk
/// `FLAG%02u` saves (divergence, docs §7). Save files are binary, so the
/// bytes travel base64-encoded inside JSON.
#[wasm_bindgen]
pub fn take_save_writes() -> String {
    let writes = LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.take_save_writes(),
        None => Vec::new(),
    });
    let mut out = String::from("[");
    for (i, (name, data)) in writes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"data\":\"{}\"}}",
            json_escape(name),
            base64_encode(data)
        ));
    }
    out.push(']');
    out
}

/// Save-file bytes the engine sees for `name` (this run's overlay wins over
/// the registered shipped file), base64-encoded. `None` when the slot is
/// missing. The save-manager UI downloads through this, so what it saves is
/// exactly what the game would read.
#[wasm_bindgen]
pub fn read_save(name: &str) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.save_file(&upper).map(|b| base64_encode(&b)),
        // Before the first run: fall back to the registered registry, the
        // same source `WebFiles::save` reads from.
        None => FILES.with(|files| files.borrow().get(&upper).cloned().map(|b| base64_encode(&b))),
    })
}

/// Drop this run's overlay entry for `name` so reads fall back to the
/// shipped file (or missing). The frontend clears the browser stores too.
#[wasm_bindgen]
pub fn forget_save(name: &str) -> bool {
    LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.forget_save(&name.to_ascii_uppercase()),
        None => false,
    })
}

/// Save slots the engine can see: this run's overlay entries plus shipped
/// FLAG files in the registry. JSON array of names, sorted. The save-manager
/// UI lists these.
#[wasm_bindgen]
pub fn list_saves() -> String {
    let mut names: Vec<String> = Vec::new();
    LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => names.extend(vm.save_overlay_names()),
        None => {}
    });
    FILES.with(|files| {
        names.extend(
            files
                .borrow()
                .keys()
                .filter(|k| {
                    k.starts_with("FLAG") && k[4..].chars().all(|c| c.is_ascii_digit())
                })
                .cloned(),
        );
    });
    names.sort();
    names.dedup();
    let mut out = String::from("[");
    for (i, n) in names.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("\"{}\"", json_escape(n)));
    }
    out.push(']');
    out
}

/// Snapshot the whole VM as an emulator-style save state (port-only debug
/// feature, docs §7; the C engine has no counterpart). Empty before the
/// first run.
#[wasm_bindgen]
pub fn save_state() -> Vec<u8> {
    LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => vm.save_state(),
        None => Vec::new(),
    })
}

/// Restore a save state. Returns "OK" or the error text (truncated, foreign
/// or wrong-version states fail loudly). Host-owned pieces — files, clock,
/// budget, trace — survive; the audio event queue is dropped so a restore
/// never re-plays stale notifications.
#[wasm_bindgen]
pub fn load_state(data: &[u8]) -> String {
    LAST_VM.with(|slot| match slot.borrow_mut().as_mut() {
        Some(vm) => match vm.load_state(data) {
            Ok(()) => "OK".to_string(),
            Err(e) => e.message,
        },
        None => "no VM yet — run a script first".to_string(),
    })
}

/// Base64-encode bytes (standard alphabet, padded). Save files are binary
/// and JSON is the only marshalling wasm-bindgen comfortably hands over.
fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks_exact(3) {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | chunk[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 0x3f] as char);
        out.push(ALPHABET[(n >> 12) as usize & 0x3f] as char);
        out.push(ALPHABET[(n >> 6) as usize & 0x3f] as char);
        out.push(ALPHABET[n as usize & 0x3f] as char);
    }
    match data.len() % 3 {
        1 => {
            let n = (data[data.len() - 1] as u32) << 16;
            out.push(ALPHABET[(n >> 18) as usize & 0x3f] as char);
            out.push(ALPHABET[(n >> 12) as usize & 0x3f] as char);
            out.push_str("==");
        }
        2 => {
            let n = ((data[data.len() - 2] as u32) << 16) | ((data[data.len() - 1] as u32) << 8);
            out.push(ALPHABET[(n >> 18) as usize & 0x3f] as char);
            out.push(ALPHABET[(n >> 12) as usize & 0x3f] as char);
            out.push(ALPHABET[(n >> 6) as usize & 0x3f] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// The current framebuffer of the stored VM as little-endian BGRA bytes.
fn framebuffer_bytes() -> Vec<u8> {
    LAST_VM.with(|slot| match slot.borrow().as_ref() {
        Some(vm) => {
            let fb = vm.graphics.to_bgra();
            let mut out = Vec::with_capacity(fb.len() * 4);
            for pixel in &fb {
                out.extend_from_slice(&pixel.to_le_bytes());
            }
            out
        }
        None => Vec::new(),
    })
}

/// The OPNA (Yamaha YM2608) sound chip, exposed to the frontend for the
/// PC-98 sound-engine path. The emulator itself lives in `crates/opna`
/// (ported from ymfm); this is a thin wasm-bindgen wrapper so the page can
/// drive the chip and pull rendered samples.
///
/// Register writes follow the YM2608 bus: `write(addr, data)` where `addr`
/// is the address-port offset — `0`/`2` select the lower/upper address port
/// and `1`/`3` the lower/upper data port. A sound driver writes the address
/// port first, then the data port, per chip datasheet.
#[wasm_bindgen]
pub struct OpnaChip {
    chip: opna::Opna,
}

#[wasm_bindgen]
impl OpnaChip {
    /// A freshly-reset chip (FM registers cleared except channel output
    /// enables, ADPCM idle, SSG silent).
    #[wasm_bindgen(constructor)]
    pub fn new() -> OpnaChip {
        OpnaChip { chip: opna::Opna::new() }
    }

    /// Reset the chip to power-on state, discarding any register writes and
    /// scheduled ADPCM playback.
    pub fn reset(&mut self) {
        self.chip.reset();
    }

    /// Write one byte. `addr` is the YM2608 address-port offset (0-3);
    /// `data` is the byte. Drivers write address port then data port.
    pub fn write(&mut self, addr: u32, data: u8) {
        self.chip.write(addr, data);
    }

    /// Load the chip's ADPCM/percussion sample ROM (up to 64 KB). The chip
    /// reads percussion one-shots and ADPCM data from this window.
    pub fn set_sample_memory(&mut self, data: &[u8]) {
        let mem = self.chip.sample_memory_mut();
        let n = data.len().min(mem.len());
        mem[..n].copy_from_slice(&data[..n]);
    }

    /// Render `frames` stereo frames and return them interleaved L/R as a
    /// flat list of i16 (length `frames * 2`). Sample rate is the chip's
    /// configured output rate (master clock / prescale, see `crates/opna`).
    pub fn generate(&mut self, frames: usize) -> Vec<i16> {
        let mut buf = vec![0i16; frames.saturating_mul(2)];
        self.chip.generate(&mut buf, frames as u32);
        buf
    }
}

/// A VGM file played back through the OPNA chip, exposed for the on-page
/// VGM player test tool (`frontend/vgm-player.js`). Wraps
/// `opna::vgm::VgmPlayer` — the sample-accurate YM2608 register-write log
/// reader — so the page can fetch a .vgm/.vgz from the dev server, gunzip
/// it in JS, and pump generated frames into Web Audio.
///
/// Timing: `generate()` emits at the recording's header `rate` (normally
/// 44 100; `rate()` reports it) and the chip engine resamples internally
/// to its native rate, so pitch stays correct (see `crates/opna/src/vgm.rs`).
/// The page resamples to its AudioContext rate. Tracks with a loop offset
/// rewind at the end of their data and play forever; tracks without one
/// finish and `done()` turns true.
#[wasm_bindgen]
pub struct VgmPlayerWasm {
    player: Option<opna::vgm::VgmPlayer>,
    rate: u32,
    total_samples: u32,
    finished: bool,
}

#[wasm_bindgen]
impl VgmPlayerWasm {
    /// An empty player; `load()` a raw .vgm before generating. (Gzip is the
    /// page's job — `DecompressionStream` unwraps .vgz before this.)
    #[wasm_bindgen(constructor)]
    pub fn new() -> VgmPlayerWasm {
        VgmPlayerWasm { player: None, rate: 0, total_samples: 0, finished: false }
    }

    /// Parse and load a raw .vgm. Throws the parser's error text when the
    /// bytes are not a playable VGM.
    pub fn load(&mut self, data: &[u8]) -> Result<(), String> {
        let header = opna::vgm::VgmHeader::parse(data).map_err(|e| format!("{e:?}"))?;
        let player = opna::vgm::VgmPlayer::new(data.to_vec()).map_err(|e| format!("{e:?}"))?;
        self.player = Some(player);
        self.rate = header.rate;
        self.total_samples = header.total_samples;
        self.finished = false;
        Ok(())
    }

    /// Playback rate in Hz (header `rate`, normalized 0 -> 44 100 by the
    /// parser). `generate()` emits samples at this rate.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Total samples declared by the header (0 when the rip omits it) —
    /// the track length at `rate()`. Looping tracks exceed it.
    pub fn total_samples(&self) -> u32 {
        self.total_samples
    }

    /// True once the command stream has run out: the player hit its end
    /// marker (0x66 without a loop) or `generate()` produced nothing more
    /// (data block ended without one). Looping tracks rewind instead and
    /// never finish.
    pub fn done(&self) -> bool {
        self.finished
    }

    /// Mixer gain for FM channel `ch` (0-5), in percent (0 = silent,
    /// 100 = unity; values above 100 clamp). Takes effect immediately —
    /// the next `generate()` uses it. No effect with nothing loaded.
    pub fn set_fm_gain(&mut self, ch: u32, pct: u32) {
        if let Some(player) = self.player.as_mut() {
            player.set_fm_gain(ch, pct.min(100) as u8);
        }
    }

    /// Mixer gain for ADPCM-A (the percussion/sample engine), in percent.
    pub fn set_adpcm_a_gain(&mut self, pct: u32) {
        if let Some(player) = self.player.as_mut() {
            player.set_adpcm_a_gain(pct.min(100) as u8);
        }
    }

    /// Mixer gain for ADPCM-B, in percent.
    pub fn set_adpcm_b_gain(&mut self, pct: u32) {
        if let Some(player) = self.player.as_mut() {
            player.set_adpcm_b_gain(pct.min(100) as u8);
        }
    }

    /// Mixer gain for the SSG channels (all twelve share this one control),
    /// in percent.
    pub fn set_ssg_gain(&mut self, pct: u32) {
        if let Some(player) = self.player.as_mut() {
            player.set_ssg_gain(pct.min(100) as u8);
        }
    }

    /// Render `frames` stereo frames (interleaved i16 L/R), applying the
    /// VGM's register writes and waits in order. Returns only the frames
    /// actually produced (`produced * 2` values), so the caller can tell
    /// when the stream ran out. With nothing loaded, returns silence.
    pub fn generate(&mut self, frames: usize) -> Vec<i16> {
        match self.player.as_mut() {
            None => vec![0i16; frames.saturating_mul(2)],
            Some(player) => {
                let mut buf = vec![0i16; frames.saturating_mul(2)];
                let produced = player.generate(&mut buf, frames as u32);
                if produced == 0 || player.done() {
                    self.finished = true;
                }
                buf.truncate(produced as usize * 2);
                buf
            }
        }
    }
}

/// An M86 music module played back natively — the PLAY6 driver port driving
/// the OPNA chip — exposed for the on-page music player test tool. This is
/// the game's own native music path, standalone: the page fetches a .M86 and
/// the drum kit from the dev server and pumps generated frames into Web
/// Audio, with the same per-channel mixer gains the game uses.
///
/// Playback is sample-accurate interleaving (the driver's Timer B ticks fired
/// against the chip at their true sample positions), exactly as the game's
/// mixer does it, so what the tool shows is what the game plays. Output is at
/// the chip's 44 100 Hz rate; looping tracks never finish (`done()` stays
/// false) and play until stopped.
#[wasm_bindgen]
pub struct M86PlayerWasm {
    driver: Option<pmd::Driver>,
    chip: opna::Opna,
    // Per-channel gains (percent), stored so they apply to a freshly loaded
    // module and to the chip live.
    fm_gains: [u8; 6],
    ssg_gain: u8,
    adpcm_a_gain: u8,
    adpcm_b_gain: u8,
    // Overall music trim (multiplier, 1.0 = unity), applied to the mixed
    // output in `generate`. The game's mixer scales music by the per-track
    // loudness calibration (`music_gain`); the tool applies the same so it
    // shows the level the game actually plays rather than raw chip scale.
    music_gain: f32,
    // MegaGRRL hardware passthrough (see `set_hw_capture`): while on, the
    // chip's register-write trace feeds encoded bytecode to the device
    // instead of local samples, and the chip clock advances through
    // `advance_output` so capture timestamps track musical time.
    hw_capture: bool,
    // Capture-start native-sample position: the device's stream starts from
    // zero, so `hw_encode` timestamps are relative to this.
    hw_base: u64,
    // Previous encoded write's device-sample position, kept across `hw_poll`
    // calls so chunk-boundary waits survive (see `mixer::hw_encode`).
    hw_last: Option<u64>,
    // Encoded bytecode waiting to be drained by `hw_poll`.
    hw_pending: Vec<u8>,
}

#[wasm_bindgen]
impl M86PlayerWasm {
    /// An empty player; `load()` an M86 (plus the drum kit image) before
    /// generating.
    #[wasm_bindgen(constructor)]
    pub fn new() -> M86PlayerWasm {
        M86PlayerWasm {
            driver: None,
            chip: opna::Opna::new(),
            fm_gains: [100; 6],
            ssg_gain: 100,
            adpcm_a_gain: 100,
            adpcm_b_gain: 100,
            music_gain: 1.0,
            hw_capture: false,
            hw_base: 0,
            hw_last: None,
            hw_pending: Vec::new(),
        }
    }

    /// Load an M86 module and the drum kit image (the SAMPLE_MEM_SIZE bytes
    /// the dev server serves at `/m86/kit.bin`). Throws the parser's error
    /// text on bytes that are not a playable module.
    pub fn load(&mut self, m86: &[u8], kit: &[u8]) -> Result<(), String> {
        let driver = pmd::Driver::load(m86)?;
        let n = kit.len().min(self.chip.sample_memory_mut().len());
        self.chip.sample_memory_mut()[..n].copy_from_slice(&kit[..n]);
        // Apply any channel gains set before the load.
        for (i, g) in self.fm_gains.iter().enumerate() {
            self.chip.set_fm_gain(i, *g);
        }
        self.chip.set_ssg_gain(self.ssg_gain);
        self.chip.set_adpcm_a_gain(self.adpcm_a_gain);
        self.chip.set_adpcm_b_gain(self.adpcm_b_gain);
        self.driver = Some(driver);
        Ok(())
    }

    /// Mixer gain for FM channel `ch` (0-5), in percent (0 = silent,
    /// 100 = unity; values above 100 clamp). Takes effect immediately.
    pub fn set_fm_gain(&mut self, ch: u32, pct: u32) {
        let ch = (ch as usize).min(5);
        let pct = pct.min(100) as u8;
        self.fm_gains[ch] = pct;
        self.chip.set_fm_gain(ch, pct);
    }

    /// Mixer gain for the SSG channels (all three share this control), in
    /// percent.
    pub fn set_ssg_gain(&mut self, pct: u32) {
        let pct = pct.min(100) as u8;
        self.ssg_gain = pct;
        self.chip.set_ssg_gain(pct);
    }

    /// Mixer gain for ADPCM-A (the percussion/sample engine), in percent.
    pub fn set_adpcm_a_gain(&mut self, pct: u32) {
        let pct = pct.min(100) as u8;
        self.adpcm_a_gain = pct;
        self.chip.set_adpcm_a_gain(pct);
    }

    /// Mixer gain for ADPCM-B, in percent.
    pub fn set_adpcm_b_gain(&mut self, pct: u32) {
        let pct = pct.min(100) as u8;
        self.adpcm_b_gain = pct;
        self.chip.set_adpcm_b_gain(pct);
    }

    /// Overall music trim (multiplier, 1.0 = unity), applied to the mixed
    /// output. Mirrors the game mixer's per-track `music_gain` so the tool
    /// plays at the level the game does.
    pub fn set_music_gain(&mut self, gain: f32) {
        self.music_gain = gain.clamp(0.0, 8.0);
    }

    /// Render `frames` stereo frames (interleaved i16 L/R) at the chip's
    /// 44 100 Hz output rate, advancing the driver and the chip in lockstep.
    /// With nothing loaded, returns silence.
    ///
    /// Under hardware passthrough (`set_hw_capture`) the local buffer stays
    /// silent: the chip clock still advances (through `advance_output`, so
    /// capture timestamps track musical time) and the driver's writes are
    /// logged for `hw_poll`, while the device's real YM2608 synthesizes.
    pub fn generate(&mut self, frames: usize) -> Vec<i16> {
        let mut buf = vec![0i16; frames.saturating_mul(2)];
        if let Some(driver) = self.driver.as_mut() {
            const RATE: u32 = 44_100;
            let mut done = 0usize;
            while done < frames {
                let next = driver.samples_until_next_tick(RATE) as usize;
                let chunk = next.min(frames - done).max(1);
                driver.render(&mut self.chip, chunk as u32, RATE);
                if self.hw_capture {
                    // Hardware passthrough: no local samples — advance the
                    // chip clock so the captured write timestamps (and the
                    // position invariant `generate` relies on) track musical
                    // time while the device synthesizes.
                    self.chip.advance_output(chunk as u32, RATE);
                } else {
                    self.chip.generate(&mut buf[done * 2..(done + chunk) * 2], chunk as u32);
                }
                done += chunk;
            }
        }
        // Hardware passthrough: encode whatever the chip logged this block
        // and queue it for `hw_poll`. Runs after the loop so the writes above
        // are already in the log.
        if self.hw_capture {
            let log = self.chip.take_write_log();
            if !log.is_empty() {
                self.hw_pending.extend(mixer::hw_encode(&log, self.hw_base, &mut self.hw_last));
            }
        }
        // Apply the overall music trim (the game's per-track loudness
        // calibration) so the tool plays at the level the game does.
        let g = self.music_gain;
        if g != 1.0 {
            for s in buf.iter_mut() {
                *s = ((*s as f32) * g).clamp(-32768.0, 32767.0) as i16;
            }
        }
        buf
    }

    /// Toggle MegaGRRL hardware passthrough (see the `hw_capture` field).
    ///
    /// Turning capture on mid-track detaches the driver
    /// ([`pmd::Driver::detach`]), so the next render re-applies the init-time
    /// chip writes and the device receives the current patch/tempo state
    /// instead of a reset chip. Turning it off stops logging; the chip clock
    /// has been advanced through [`opna::Opna::advance_output`] all along, so
    /// local playback resumes in sync. A freshly loaded driver applies its
    /// init writes on the first render anyway, so `detach` is only load-
    /// bearing when capture starts partway through a track.
    pub fn set_hw_capture(&mut self, on: bool) {
        if on == self.hw_capture {
            return;
        }
        self.hw_capture = on;
        self.hw_pending.clear();
        if on {
            if let Some(d) = self.driver.as_mut() {
                d.detach();
            }
        }
        self.chip.set_trace_writes(on);
        self.chip.take_write_log();
        if on {
            self.hw_base = self.chip.position().1;
            self.hw_last = None;
        }
    }

    /// Whether hardware passthrough is active.
    pub fn hw_capture_on(&self) -> bool {
        self.hw_capture
    }

    /// Drain the encoded MegaGRRL bytecode captured since the last poll
    /// (empty when capture is off or nothing new happened). The page chunks
    /// it into ≤480-byte CMD packets and sends them stop-and-wait
    /// (`external/MegaGRRL/poc/PROTOCOL.md` §4).
    pub fn hw_poll(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.hw_pending)
    }

    /// Output rate in Hz (the chip's configured rate). `generate()` emits at
    /// this rate; the page resamples to its AudioContext rate.
    pub fn rate(&self) -> u32 {
        44_100
    }

    /// True once the module has finished: every part ended without looping.
    /// Looping tracks never finish and keep playing until stopped.
    pub fn done(&self) -> bool {
        match &self.driver {
            Some(d) => d.stopped(),
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{base64_encode, drain_audio_events, se_effect_id, M86PlayerWasm, VgmPlayerWasm, LAST_VM, MIXER};

    #[test]
    fn base64_encodes_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"foobarbaz"), "Zm9vYmFyYmF6");
        // Binary bytes, including the high range.
        assert_eq!(base64_encode(&[0x00, 0xff, 0x80]), "AP+A");
    }

    #[test]
    fn vgm_player_wasm_loads_and_tracks_stream() {
        // Minimal VGM 1.71: rate 44 100, one "wait 16 samples" then end of
        // data (no loop). Mirrors the build_vgm helper in opna's tests.
        let mut v = vec![0u8; 0x100];
        v[0..4].copy_from_slice(b"Vgm ");
        v[0x08..0x0c].copy_from_slice(&0x0000_0171u32.to_le_bytes());
        v[0x18..0x1c].copy_from_slice(&16u32.to_le_bytes());
        v[0x24..0x28].copy_from_slice(&44_100u32.to_le_bytes());
        v[0x34..0x38].copy_from_slice(&(0x100u32 - 0x34).to_le_bytes());
        v.extend_from_slice(&[0x61, 0x10, 0x00, 0x66]);
        let eof = v.len() as u32 - 0x04;
        v[0x04..0x08].copy_from_slice(&eof.to_le_bytes());

        let mut p = VgmPlayerWasm::new();
        assert_eq!(p.rate(), 0, "no rate before load");
        assert!(p.load(&v).is_ok());
        assert_eq!(p.rate(), 44_100);
        assert_eq!(p.total_samples(), 16);
        assert!(!p.done());

        // 32 requested, 16 produced: the wait fills 16 frames, then 0x66
        // ends the stream (no loop), so the player reports done.
        let out = p.generate(32);
        assert_eq!(out.len(), 32, "16 stereo frames");
        assert!(p.done());

        // A finished stream produces nothing more.
        assert!(p.generate(32).is_empty());

        // Bad bytes are rejected, not panicked on.
        let mut bad = VgmPlayerWasm::new();
        assert!(bad.load(b"not a vgm at all").is_err());
    }

    #[test]
    fn m86_player_wasm_loads_and_plays() {
        // Env-gated: needs the Hoot M86 set (git-ignored user files), the same
        // source the game and the on-page M86 player tool use.
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let m86 = std::fs::read(format!("{dir}/YUNO152B.M86")).expect("read module");
        // The drum kit ships next to the modules; an empty kit is also fine
        // (drums stay silent, the FM/SSG layers still play).
        let kit = std::fs::read(format!("{dir}/kit.bin")).unwrap_or_default();

        let mut p = M86PlayerWasm::new();
        assert!(p.done(), "empty player reports done");
        assert!(p.load(&m86, &kit).is_ok());
        assert!(!p.done(), "loaded module is playing");
        assert_eq!(p.rate(), 44_100);

        // 1 s of audio: the menu track's FM/SSG layers must produce sound.
        let out = p.generate(44_100);
        assert_eq!(out.len(), 44_100 * 2, "stereo frames");
        let peak = out.iter().map(|s| s.abs()).max().unwrap_or(0);
        assert!(peak > 100, "module rendered silence (peak {peak})");

        // A muted FM channel still renders (the rest of the mix carries on).
        p.set_fm_gain(0, 0);
        let out2 = p.generate(44_100);
        assert_eq!(out2.len(), 44_100 * 2);

        // Bad bytes are rejected, not panicked on.
        let mut bad = M86PlayerWasm::new();
        assert!(bad.load(b"not an m86", &[]).is_err());
    }

    #[test]
    fn m86_player_wasm_hw_capture_emits_bytecode() {
        // Env-gated: needs a real module (same source as the on-page tool).
        // Mirrors the engine mixer's hardware passthrough: with capture on the
        // local buffer goes silent and the chip's register writes are encoded
        // into MegaGRRL bytecode for `hw_poll`.
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let m86 = std::fs::read(format!("{dir}/YUNO152B.M86")).expect("read module");
        let kit = std::fs::read(format!("{dir}/kit.bin")).unwrap_or_default();

        let mut p = M86PlayerWasm::new();
        p.load(&m86, &kit).expect("load");

        // Capture off: local audio renders, nothing is captured.
        assert!(!p.hw_capture_on());
        let out = p.generate(44_100);
        let peak = out.iter().map(|s| s.abs()).max().unwrap_or(0);
        assert!(peak > 100, "local playback renders sound (peak {peak})");
        assert!(p.hw_poll().is_empty(), "no bytecode while capture is off");

        // Capture on: local output is silent, the chip's writes are captured.
        // The driver was detached, so the next render re-applies the init-time
        // writes — the first captured write is therefore a port-0 register
        // write (opcode 0x56), never a forbidden stream command.
        p.set_hw_capture(true);
        assert!(p.hw_capture_on());
        let out2 = p.generate(44_100);
        assert!(out2.iter().all(|s| *s == 0), "local output silent under capture");
        let bc = p.hw_poll();
        assert!(!bc.is_empty(), "capture produced bytecode");
        assert!(bc[0] == 0x56 || bc[0] == 0x57, "first opcode is a chip write, got {:02x}", bc[0]);
        // Draining twice yields nothing new (the log was already taken).
        assert!(p.hw_poll().is_empty(), "hw_poll drains the pending bytecode");

        // Capture off again: local playback resumes in sync.
        p.set_hw_capture(false);
        let out3 = p.generate(44_100);
        let peak3 = out3.iter().map(|s| s.abs()).max().unwrap_or(0);
        assert!(peak3 > 100, "local playback resumes after capture (peak {peak3})");
    }

    #[test]
    fn se_effect_id_maps_script_names() {
        // The PC-98 scripts request SE as bare `seNN.wav`; the OPNA bank
        // indexes those by id. Anything else falls through to the PCM path.
        assert_eq!(se_effect_id("se01.wav"), Some(1));
        assert_eq!(se_effect_id("se66.wav"), Some(66));
        assert_eq!(se_effect_id("SE07.WAV"), Some(7));
        assert_eq!(se_effect_id("SFX\\se12.wav"), Some(12));
        assert_eq!(se_effect_id("se100.wav"), Some(100));
        // Not OPNA effect slots.
        assert_eq!(se_effect_id("sfx\\SFX001.wav"), None);
        assert_eq!(se_effect_id("VOICE_A\\0001.wav"), None);
        assert_eq!(se_effect_id("seX.wav"), None);
        assert_eq!(se_effect_id("se.wav"), None);
        assert_eq!(se_effect_id("yuno_50.wav"), None);
        assert_eq!(se_effect_id(""), None);
    }

    #[test]
    fn drain_routes_se_names_through_the_opna_bank() {
        use ai5_core::vm::{GameFiles, Vm};
        use crate::mixer::testutil::{synth_effect_bank, synth_finite_module};

        struct NoFiles;
        impl GameFiles for NoFiles {
            fn mes(&mut self, _name: &str) -> Option<Vec<u8>> { None }
            fn data(&mut self, _name: &str) -> Option<Vec<u8>> { None }
            fn cg(&mut self, _name: &str) -> Option<Vec<u8>> { None }
            fn save(&mut self, _name: &str) -> Option<Vec<u8>> { None }
        }

        // Bank holding effect 7: a `se07.wav` request must be consumed
        // in-engine (rendered through the chip), never forwarded to the page.
        let bank = synth_effect_bank(&[(7, synth_finite_module())]);
        MIXER.with(|m| m.borrow_mut().effect_bank_load(&bank).unwrap());

        let mut vm = Vm::new(Box::new(NoFiles));
        vm.audio.play(1, "se07.wav", false, 0);
        LAST_VM.with(|s| *s.borrow_mut() = Some(vm));
        let forwarded = drain_audio_events();
        assert_eq!(forwarded, "[]", "OPNA effect SE must not reach the page: {forwarded}");
        assert!(MIXER.with(|m| m.borrow().sfx_active()), "effect slot is playing");
        // It renders: audio comes out of the mixer.
        let mut peak = 0i32;
        for _ in 0..10 {
            let out = MIXER.with(|m| m.borrow_mut().generate(4410));
            peak = peak.max(out.iter().map(|&s| s.abs() as i32).max().unwrap_or(0));
        }
        assert!(peak > 200, "OPNA effect must carry signal: {peak}");

        // Ids the bank lacks (`se08`) and `sfx\` clip names fall through to
        // the page (fetch + PCM there), as JSON.
        let mut vm = Vm::new(Box::new(NoFiles));
        vm.audio.play(1, "se08.wav", false, 0);
        vm.audio.play(1, "sfx\\SFX001.wav", false, 0);
        LAST_VM.with(|s| *s.borrow_mut() = Some(vm));
        let forwarded = drain_audio_events();
        assert!(forwarded.contains("se08.wav"), "unknown id forwards: {forwarded}");
        assert!(forwarded.contains("SFX001.wav"), "sfx clip forwards: {forwarded}");
    }
}
