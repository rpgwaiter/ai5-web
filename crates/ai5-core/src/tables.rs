//! YU-NO SYS and UTIL dispatch tables.
//!
//! Ported from the `.sys` and `.util` initializers in `src/yuno.c` (lines
//! 1007-1059). Dispatch happens in `_vm_stmt_sys` and `vm_stmt_util`
//! (`src/vm.c`). Only slot numbers and C names are recorded here; behaviour
//! lives in `vm.rs`.

/// Number of slots in the engine's system call table (`GAME_MAX_SYS`, `include/game.h`).
pub const GAME_MAX_SYS: u32 = 256;

/// Number of slots in the engine's utility call table (`GAME_MAX_UTIL`, `include/game.h`).
pub const GAME_MAX_UTIL: u32 = 601;

/// YU-NO utility call table entry, indexed by the UTIL number.
///
/// Slots 27, 100, 101, 213 point at `util_warn_unimplemented` in `src/sys.c`
/// (warn and continue, never fail), mapped to [`YunoUtil::WarnUnimplemented`].
/// Empty and NULL slots are absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YunoUtil {
    GetTextColors,
    Noop,
    BlinkFade,
    ScaleH,
    InvertColors,
    Fade,
    SavedataStashName,
    Pixelate,
    GetTime,
    CheckCursor,
    Delay,
    SaveAnimation,
    RestoreAnimation,
    AnimSaveRunning,
    CopyProgressive,
    FadeProgressive,
    AnimRunning,
    Yume,
    WarnUnimplemented,
    Copy,
    BgmPlay,
    BgmIsPlaying,
    SeIsPlaying,
    GetTicks,
    WaitUntil,
    WaitUntil2,
    BgmIsFading,
}

impl YunoUtil {
    /// Look up a UTIL number. `None` for empty and NULL slots; the C
    /// warn-only slots (27, 100, 101, 213) map to [`YunoUtil::WarnUnimplemented`].
    pub fn from_number(no: u32) -> Option<YunoUtil> {
        Some(match no {
            1 => YunoUtil::GetTextColors,
            3 => YunoUtil::Noop,
            5 => YunoUtil::BlinkFade,
            6 => YunoUtil::ScaleH,
            8 => YunoUtil::InvertColors,
            10 => YunoUtil::Fade,
            11 => YunoUtil::SavedataStashName,
            12 => YunoUtil::Pixelate,
            14 => YunoUtil::GetTime,
            15 => YunoUtil::CheckCursor,
            16 => YunoUtil::Delay,
            17 => YunoUtil::SaveAnimation,
            18 => YunoUtil::RestoreAnimation,
            19 => YunoUtil::AnimSaveRunning,
            20 => YunoUtil::CopyProgressive,
            21 => YunoUtil::FadeProgressive,
            22 => YunoUtil::AnimRunning,
            26 => YunoUtil::Yume,
            27 => YunoUtil::WarnUnimplemented,
            100 | 101 => YunoUtil::WarnUnimplemented,
            200 => YunoUtil::Copy,
            201 => YunoUtil::BgmPlay,
            202 => YunoUtil::BgmIsPlaying,
            203 => YunoUtil::SeIsPlaying,
            210 => YunoUtil::GetTicks,
            211 => YunoUtil::WaitUntil,
            212 => YunoUtil::WaitUntil2,
            213 => YunoUtil::WarnUnimplemented,
            214 => YunoUtil::BgmIsFading,
            _ => return None,
        })
    }

    /// C function this slot dispatches to in `src/yuno.c`.
    pub fn c_name(self) -> &'static str {
        match self {
            YunoUtil::GetTextColors => "classics_get_text_colors",
            YunoUtil::Noop => "util_noop",
            YunoUtil::BlinkFade => "util_blink_fade",
            YunoUtil::ScaleH => "util_scale_h",
            YunoUtil::InvertColors => "util_invert_colors",
            YunoUtil::Fade => "util_fade",
            YunoUtil::SavedataStashName => "util_savedata_stash_name",
            YunoUtil::Pixelate => "util_pixelate",
            YunoUtil::GetTime => "util_get_time",
            YunoUtil::CheckCursor => "util_check_cursor",
            YunoUtil::Delay => "util_delay",
            YunoUtil::SaveAnimation => "util_save_animation",
            YunoUtil::RestoreAnimation => "util_restore_animation",
            YunoUtil::AnimSaveRunning => "util_anim_save_running",
            YunoUtil::CopyProgressive => "util_copy_progressive",
            YunoUtil::FadeProgressive => "util_fade_progressive",
            YunoUtil::AnimRunning => "util_anim_running",
            YunoUtil::Yume => "util_yume",
            YunoUtil::WarnUnimplemented => "util_warn_unimplemented",
            YunoUtil::Copy => "util_copy",
            YunoUtil::BgmPlay => "util_bgm_play",
            YunoUtil::BgmIsPlaying => "util_bgm_is_playing",
            YunoUtil::SeIsPlaying => "util_se_is_playing",
            YunoUtil::GetTicks => "util_get_ticks",
            YunoUtil::WaitUntil => "util_wait_until",
            YunoUtil::WaitUntil2 => "util_wait_until2",
            YunoUtil::BgmIsFading => "util_bgm_is_fading",
        }
    }
}

/// YU-NO system call table entry, indexed by the SYS number.
///
/// Empty and NULL slots (16, 17, 19, 20) have no variant. Slot 6 is absent in
/// stock `mes_sys_classics` but is `System.Voice` in the fan voice patch /
/// ai5-sdl2 (`aishimai.c` `[6] = ai_shimai_voice`), so it gets a variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YunoSys {
    SetFontSize,
    DisplayNumber,
    Cursor,
    Anim,
    Savedata,
    Audio,
    Voice,
    File,
    LoadImage,
    Palette,
    Graphics,
    Wait,
    SetTextColorsIndexed,
    Farcall,
    GetCursorSegment,
    MenuGetNo,
    CheckInput,
    Strlen,
    Sys22,
    SetScreenSurface,
}

impl YunoSys {
    /// Look up a SYS number. `None` for empty or NULL slots.
    pub fn from_number(no: u32) -> Option<YunoSys> {
        Some(match no {
            0 => YunoSys::SetFontSize,
            1 => YunoSys::DisplayNumber,
            2 => YunoSys::Cursor,
            3 => YunoSys::Anim,
            4 => YunoSys::Savedata,
            5 => YunoSys::Audio,
            6 => YunoSys::Voice,
            7 => YunoSys::File,
            8 => YunoSys::LoadImage,
            9 => YunoSys::Palette,
            10 => YunoSys::Graphics,
            11 => YunoSys::Wait,
            12 => YunoSys::SetTextColorsIndexed,
            13 => YunoSys::Farcall,
            14 => YunoSys::GetCursorSegment,
            15 => YunoSys::MenuGetNo,
            18 => YunoSys::CheckInput,
            21 => YunoSys::Strlen,
            22 => YunoSys::Sys22,
            23 => YunoSys::SetScreenSurface,
            _ => return None,
        })
    }

    /// C function this slot dispatches to in `src/yuno.c`.
    pub fn c_name(self) -> &'static str {
        match self {
            YunoSys::SetFontSize => "sys_set_font_size",
            YunoSys::DisplayNumber => "sys_display_number",
            YunoSys::Cursor => "classics_cursor",
            YunoSys::Anim => "yuno_anim",
            YunoSys::Savedata => "yuno_savedata",
            YunoSys::Audio => "classics_audio",
            // Not in stock yuno.c; the voice patch / ai5-sdl2 aishimai.c fills
            // slot 6 (`ai_shimai_voice`, libai5 `sys_voice`).
            YunoSys::Voice => "ai_shimai_voice",
            YunoSys::File => "sys_file",
            YunoSys::LoadImage => "yuno_load_image",
            YunoSys::Palette => "classics_palette",
            YunoSys::Graphics => "yuno_graphics",
            YunoSys::Wait => "sys_wait",
            YunoSys::SetTextColorsIndexed => "sys_set_text_colors_indexed",
            YunoSys::Farcall => "sys_farcall",
            YunoSys::GetCursorSegment => "classics_get_cursor_segment",
            YunoSys::MenuGetNo => "sys_menu_get_no",
            YunoSys::CheckInput => "sys_check_input",
            YunoSys::Strlen => "sys_strlen",
            YunoSys::Sys22 => "sys_22",
            YunoSys::SetScreenSurface => "yuno_set_screen_surface",
        }
    }
}
