//! Audio channel state, ported from `src/audio.c` + `src/audio_sdl_mixer.c`
//! (the SDL_mixer backend) and the `classics_audio` volume helpers in
//! `src/classics.c`.
//!
//! The C engine decodes WAV entries from `MUSIC.ARC` / `EFFECT.ARC` with
//! SDL_mixer and plays them on six channels (BGM, SE0-2, VOICE0-1). The port
//! has no audio backend: the VM tracks per-channel state so scripts can query
//! playback (`audio_is_playing`, fades, volume restores) and records events
//! for the host, which plays pre-extracted track WAVs through the Web Audio
//! API (divergence, docs §7). Track bytes never pass through the VM — the
//! host fetches a track by name when it sees a [`AudioEvent::Play`].

/// Number of audio channels (`enum audio_channel`, `include/audio.h`):
/// BGM, SE0-2, VOICE0-1.
pub const NR_CHANNELS: usize = 6;
/// The BGM channel — it repeats forever (C: `Mix_PlayChannel(ch, chunk, -1)`).
pub const CH_BGM: usize = 0;
/// The first sound-effect channel. `classics_audio` only uses SE0, but the
/// channel state covers all six like C.
pub const CH_SE0: usize = 1;
/// Voice channels (`AUDIO_CH_VOICE0/1`, include/audio.h). The fan-pack voice
/// overlay plays here; stock YU-NO never touches them (docs/voice-lines.md).
pub const CH_VOICE0: usize = 4;
pub const CH_VOICE1: usize = 5;

/// What happened on a channel; the worker drains these after each engine run
/// and forwards them to the main-thread audio player.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEvent {
    pub channel: usize,
    pub kind: AudioEventKind,
    /// Archive entry name (e.g. `YUNO152.WAV`) for [`AudioEventKind::Play`].
    pub name: String,
    /// Linear gain 0.0-1.0. C converts hundredths-of-dB to SDL_mixer's
    /// 0-128 scale; the ratio is the same, normalized here for Web Audio.
    pub gain: f32,
    /// Fade duration in ms (C `fade_time`: volume diff * 100 + 50).
    pub ms: u32,
    /// True when the fade should stop the channel when it reaches the end.
    pub stop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioEventKind {
    Play,
    Stop,
    SetVolume,
    Fade,
}

/// C `get_volume_db` (`src/classics.c`): the game's 0-31 volume maps to
/// hundredths-of-dB -5000..0 in increments of 156; 31 is 0 dB (full).
pub fn volume_db(vol: u8) -> i32 {
    if vol == 31 {
        0
    } else {
        -5000 + vol as i32 * 156
    }
}

/// C `get_linear_volume` (`src/audio_sdl_mixer.c`): hundredths-of-dB to
/// SDL_mixer's 0-128 linear scale — `floor(pow(10, vol/2000) * 128 + 0.5)` —
/// normalized here to a Web Audio gain of 0.0-1.0.
pub fn linear_gain(centi_db: i32) -> f32 {
    let vol = centi_db.clamp(-5000, 0);
    if vol < 0 {
        let v = 10f32.powf(vol as f32 / 2000.0);
        (v * 128.0 + 0.5).floor() / 128.0
    } else {
        1.0
    }
}

/// C `fade_time` (`src/classics.c`): fade duration in ms between two game
/// volumes — 100 ms per step of the 0-31 scale, plus 50.
pub fn fade_time(from_vol: u8, to_vol: u8) -> u32 {
    (to_vol as i32 - from_vol as i32).abs() as u32 * 100 + 50
}

/// C `struct fade` (`src/audio_sdl_mixer.c`): an in-progress volume ramp.
/// C also tracks `start_vol` for its own interpolation; the host ramps the
/// gain node itself, so the port only needs the timing and the endpoints.
// Fields are pub(crate) so the save-state codec in vm.rs can snapshot a
// channel mid-fade; nothing outside the crate reads them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fade {
    pub(crate) start_ms: u32,
    pub(crate) ms: u32,
    pub(crate) end_gain: f32,
    pub(crate) stop: bool,
}

/// One channel's playback state. Mirrors C `struct channel`
/// (`src/audio_sdl_mixer.c`) plus the `audio_vol[]` game-volume scale that
/// `classics.c` tracks per channel.
#[derive(Debug)]
// Channel and its fields are pub(crate) so the save-state codec in vm.rs
// can snapshot them; nothing outside the crate reads them.
pub(crate) struct Channel {
    /// Entry name currently loaded (cleared on stop, kept after natural end
    /// so a same-file `check_playing` still matches, like C's `file_name`).
    pub(crate) name: String,
    /// True while audio is playing (C: `Mix_Playing` / stream state).
    pub(crate) playing: bool,
    /// `now_ms` when playback started (C: `fade.start_t` uses `vm_get_ticks`).
    pub(crate) start_ms: u32,
    /// Track length in ms, reported by the host after decoding. One-shot SE
    /// playback ends after it; the BGM repeats and ignores it.
    pub(crate) duration_ms: Option<u32>,
    /// True for the BGM channel (C: `repeat = -1`).
    pub(crate) repeating: bool,
    /// Current linear gain 0.0-1.0 (C tracks chunk/channel volume).
    pub(crate) gain: f32,
    /// Game volume 0-31 (`audio_vol[]` in `src/classics.c`).
    pub(crate) vol: u8,
    pub(crate) fade: Option<Fade>,
}

impl Channel {
    fn new(repeating: bool) -> Self {
        Channel {
            name: String::new(),
            playing: false,
            start_ms: 0,
            duration_ms: None,
            repeating,
            // C plays a freshly loaded chunk at the mixer's max volume.
            gain: 1.0,
            vol: 0,
            fade: None,
        }
    }
}

/// All channel state plus the pending event queue. The [`Vm`] owns one and
/// feeds it `now_ms` from its real-time clock, like C feeds `vm_get_ticks`.
#[derive(Debug)]
pub struct AudioState {
    pub(crate) channels: [Channel; NR_CHANNELS],
    pub(crate) events: Vec<AudioEvent>,
}

impl Default for AudioState {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioState {
    pub fn new() -> Self {
        let mut state = AudioState {
            channels: [
                Channel::new(true),  // BGM repeats
                Channel::new(false), // SE0
                Channel::new(false), // SE1
                Channel::new(false), // SE2
                Channel::new(false), // VOICE0
                Channel::new(false), // VOICE1
            ],
            events: Vec::new(),
        };
        // C: `static uint8_t audio_vol[] = { [AUDIO_CH_BGM] = 31,
        // [AUDIO_CH_SE0] = 31 };` — everything else starts at 0.
        state.channels[CH_BGM].vol = 31;
        state.channels[CH_SE0].vol = 31;
        state
    }

    /// The channel's game volume (0-31, `audio_vol[]` in classics.c).
    pub fn channel_vol(&self, ch: usize) -> u8 {
        self.channels[ch].vol
    }

    /// Set the channel's game volume without touching the mixer gain.
    pub fn set_channel_vol(&mut self, ch: usize, vol: u8) {
        self.channels[ch].vol = vol;
    }

    /// C `channel_play`: with `check_playing`, a request for the file already
    /// loaded is a no-op (C compares names only — SDL_mixer knows whether the
    /// chunk still plays; BGM repeats, so loaded means playing). Otherwise
    /// stop the channel and start the new track at full gain.
    pub fn play(&mut self, ch: usize, name: &str, check_playing: bool, now_ms: u32) {
        if check_playing && self.channels[ch].name == name {
            return;
        }
        let c = &mut self.channels[ch];
        // C `channel_stop` first: a fade in progress dies with the old track.
        c.fade = None;
        c.playing = false;
        c.name.clear();
        c.name.push_str(name);
        c.playing = true;
        c.start_ms = now_ms;
        c.duration_ms = None;
        c.gain = 1.0;
        self.events.push(AudioEvent {
            channel: ch,
            kind: AudioEventKind::Play,
            name: name.to_string(),
            gain: 1.0,
            ms: 0,
            stop: false,
        });
    }

    /// C `channel_stop`.
    pub fn stop(&mut self, ch: usize) {
        let c = &mut self.channels[ch];
        c.fade = None;
        c.playing = false;
        c.name.clear();
        self.events.push(AudioEvent {
            channel: ch,
            kind: AudioEventKind::Stop,
            name: String::new(),
            gain: c.gain,
            ms: 0,
            stop: false,
        });
    }

    /// C `channel_set_volume`: an in-progress fade ends first (its `stop`
    /// flag applies), then the channel volume jumps to the new level.
    pub fn set_volume(&mut self, ch: usize, centi_db: i32, now_ms: u32) {
        if self.channels[ch].fade.is_some() {
            self.fade_end(ch, now_ms);
        }
        let gain = linear_gain(centi_db);
        self.channels[ch].gain = gain;
        self.events.push(AudioEvent {
            channel: ch,
            kind: AudioEventKind::SetVolume,
            name: String::new(),
            gain,
            ms: 0,
            stop: false,
        });
    }

    /// C `channel_mixer_fade`: ramp the channel volume from its current gain
    /// to `centi_db` over `ms`. When nothing plays, C sets the volume
    /// directly instead of fading. Divergence (docs §7): C also has
    /// `channel_fade`, which ramps the *chunk* volume instead — in the
    /// browser both are the same gain ramp, so the port folds them together;
    /// YU-NO only uses the mixer flavor anyway (`classics.c`).
    pub fn mixer_fade(&mut self, ch: usize, centi_db: i32, ms: u32, stop: bool, now_ms: u32) {
        if self.channels[ch].fade.is_some() {
            self.fade_end(ch, now_ms);
        }
        let c = &mut self.channels[ch];
        let end = linear_gain(centi_db);
        if !c.playing {
            // C: `Mix_Volume(ch, end_vol)` when the channel is idle.
            c.gain = end;
            self.events.push(AudioEvent {
                channel: ch,
                kind: AudioEventKind::SetVolume,
                name: String::new(),
                gain: end,
                ms: 0,
                stop: false,
            });
            return;
        }
        if c.gain == end {
            // C: fade to the volume already in effect is a no-op.
            return;
        }
        c.fade = Some(Fade {
            start_ms: now_ms,
            ms,
            end_gain: end,
            stop,
        });
        self.events.push(AudioEvent {
            channel: ch,
            kind: AudioEventKind::Fade,
            name: String::new(),
            gain: end,
            ms,
            stop,
        });
    }

    /// C `channel_fade_end`: a finished fade stops the channel when its
    /// `stop` flag is set, otherwise it lands on the end volume.
    fn fade_end(&mut self, ch: usize, now_ms: u32) {
        let _ = now_ms;
        let f = self.channels[ch].fade.take().expect("fade_end without fade");
        if f.stop {
            self.stop(ch);
        } else {
            self.channels[ch].gain = f.end_gain;
        }
    }

    /// C `audio_update` -> `channel_update`: finish due fades, and end
    /// one-shot playback whose host-reported duration has elapsed. C's
    /// throttle (`prev_fade_t`) is never assigned after init, so after the
    /// first 30 ms it never actually skips — the port runs the checks every
    /// call (docs §7). SDL_mixer ends chunks on its own; the host reports
    /// SE lengths through [`AudioState::set_duration`] instead.
    pub fn update(&mut self, now_ms: u32) {
        for c in self.channels.iter_mut() {
            if let Some(f) = c.fade {
                if now_ms.wrapping_sub(f.start_ms) >= f.ms {
                    if f.stop {
                        c.fade = None;
                        c.playing = false;
                        c.name.clear();
                    } else {
                        c.gain = f.end_gain;
                        c.fade = None;
                    }
                }
            }
            if c.playing && !c.repeating {
                if let Some(dur) = c.duration_ms {
                    if now_ms.wrapping_sub(c.start_ms) >= dur {
                        c.playing = false;
                    }
                }
            }
        }
    }

    /// C `channel_is_playing` (`Mix_Playing`). A one-shot track whose
    /// duration has elapsed is no longer playing even before [`update`] runs.
    pub fn is_playing(&self, ch: usize, now_ms: u32) -> bool {
        let c = &self.channels[ch];
        c.playing
            && (c.repeating || c.duration_ms.map_or(true, |d| now_ms.wrapping_sub(c.start_ms) < d))
    }

    /// C `channel_is_fading` (`fade.fading`).
    pub fn is_fading(&self, ch: usize, now_ms: u32) -> bool {
        self.channels[ch]
            .fade
            .map_or(false, |f| now_ms.wrapping_sub(f.start_ms) < f.ms)
    }

    /// The host reports the decoded track length (ms) so one-shot SE playback
    /// can end — C's mixer knows when a chunk finishes on its own. Repeating
    /// channels ignore it.
    pub fn set_duration(&mut self, ch: usize, ms: u32) {
        if let Some(c) = self.channels.get_mut(ch) {
            if c.playing {
                c.duration_ms = Some(ms);
            }
        }
    }

    /// Take (and clear) the pending events for the host.
    pub fn take_events(&mut self) -> Vec<AudioEvent> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AudioState {
        AudioState::new()
    }

    #[test]
    fn volume_db_matches_c_table() {
        // C `get_volume_db`: 31 -> 0 dB, else -5000 + vol * 156.
        assert_eq!(volume_db(31), 0);
        assert_eq!(volume_db(0), -5000);
        assert_eq!(volume_db(15), -5000 + 15 * 156); // -2660
    }

    #[test]
    fn linear_gain_matches_sdl_scale() {
        // C `get_linear_volume`: 0 dB -> 128/128; -5000 -> floor(pow(10,
        // -2.5) * 128 + 0.5) = floor(0.904) = 0.
        assert_eq!(linear_gain(0), 1.0);
        assert_eq!(linear_gain(-5000), 0.0);
        // vol 15 -> -2660 centi-dB: pow(10, -1.33) ~= 0.0468 -> 0.046875.
        let g = linear_gain(-2660);
        assert!((g - 0.046_875).abs() < 1e-6, "gain {g}");
        // Out-of-range clamps like C.
        assert_eq!(linear_gain(-9999), 0.0);
        assert_eq!(linear_gain(500), 1.0);
    }

    #[test]
    fn fade_time_is_diff_times_100_plus_50() {
        assert_eq!(fade_time(31, 30), 150);
        assert_eq!(fade_time(0, 31), 3150);
        assert_eq!(fade_time(20, 20), 50);
    }

    #[test]
    fn play_stop_emit_events_and_track_state() {
        let mut a = state();
        a.play(CH_BGM, "YUNO152.WAV", true, 100);
        let evs = a.take_events();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, AudioEventKind::Play);
        assert_eq!(evs[0].name, "YUNO152.WAV");
        assert!(a.is_playing(CH_BGM, 100));
        // BGM repeats: never ends on its own.
        assert!(a.is_playing(CH_BGM, 999_999));
        a.stop(CH_BGM);
        let evs = a.take_events();
        assert_eq!(evs[0].kind, AudioEventKind::Stop);
        assert!(!a.is_playing(CH_BGM, 200));
    }

    #[test]
    fn check_playing_same_name_is_noop() {
        // C `channel_play`: same file already loaded -> return, no event.
        let mut a = state();
        a.play(CH_BGM, "YUNO152.WAV", true, 100);
        a.take_events();
        a.play(CH_BGM, "YUNO152.WAV", true, 500);
        assert!(a.take_events().is_empty());
        // A different file replaces it.
        a.play(CH_BGM, "YUNO153.WAV", true, 600);
        let evs = a.take_events();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].name, "YUNO153.WAV");
    }

    #[test]
    fn se_playback_ends_after_reported_duration() {
        let mut a = state();
        a.play(CH_SE0, "SE16.WAV", false, 1000);
        // Duration unknown yet: still "playing" (C: the mixer would know).
        assert!(a.is_playing(CH_SE0, 5000));
        a.set_duration(CH_SE0, 500);
        assert!(a.is_playing(CH_SE0, 1400)); // 1000 + 400 < 500? no: 400 < 500
        assert!(!a.is_playing(CH_SE0, 1600)); // elapsed >= 500... 600 >= 500
        // update() clears the flag too.
        a.update(1600);
        assert!(!a.is_playing(CH_SE0, 1600));
        // BGM ignores the duration (it repeats).
        a.play(CH_BGM, "YUNO152.WAV", false, 2000);
        a.set_duration(CH_BGM, 100);
        assert!(a.is_playing(CH_BGM, 9999));
    }

    #[test]
    fn mixer_fade_ramps_and_ends() {
        let mut a = state();
        a.play(CH_BGM, "YUNO152.WAV", false, 1000);
        a.take_events();
        // Game volume 31 -> 20: -5000 + 20*156 = -1880 centi-dB, 1150 ms.
        a.mixer_fade(CH_BGM, -1880, 1150, false, 1000);
        assert!(a.is_fading(CH_BGM, 1000));
        let evs = a.take_events();
        assert_eq!(evs[0].kind, AudioEventKind::Fade);
        assert_eq!(evs[0].ms, 1150);
        assert!(!evs[0].stop);
        // Mid-fade: still fading.
        assert!(a.is_fading(CH_BGM, 1500));
        // After the fade: landed on the end gain, no longer fading.
        a.update(2200);
        assert!(!a.is_fading(CH_BGM, 2200));
        assert!(a.is_playing(CH_BGM, 2200)); // non-stop fade keeps playing
        // The end gain equals linear_gain(-1880).
        let end = linear_gain(-1880);
        assert!((a.channels[CH_BGM].gain - end).abs() < 1e-6);
    }

    #[test]
    fn mixer_fade_with_stop_ends_channel() {
        let mut a = state();
        a.play(CH_BGM, "YUNO152.WAV", false, 1000);
        a.mixer_fade(CH_BGM, volume_db(0), 100, true, 1000);
        a.update(1150);
        assert!(!a.is_playing(CH_BGM, 1150));
        assert_eq!(a.channels[CH_BGM].name, "");
    }

    #[test]
    fn mixer_fade_when_idle_sets_volume_directly() {
        // C `channel_mixer_fade`: not playing -> Mix_Volume, no fade.
        let mut a = state();
        a.mixer_fade(CH_SE0, 0, 100, false, 100);
        let evs = a.take_events();
        assert_eq!(evs[0].kind, AudioEventKind::SetVolume);
        assert_eq!(evs[0].gain, 1.0);
        assert!(!a.is_fading(CH_SE0, 100));
    }

    #[test]
    fn set_volume_ends_in_progress_fade() {
        // C `channel_set_volume`: fade_end first, then jump.
        let mut a = state();
        a.play(CH_BGM, "YUNO152.WAV", false, 1000);
        a.mixer_fade(CH_BGM, -1880, 1150, true, 1000); // fading, stop=true
        a.take_events();
        a.set_volume(CH_BGM, 0, 1100); // fade ends (stop -> channel stops), then full volume
        assert!(!a.is_fading(CH_BGM, 1100));
        assert!(!a.is_playing(CH_BGM, 1100)); // stop flag won
        let evs = a.take_events();
        assert_eq!(evs.len(), 2); // Stop then SetVolume
        assert_eq!(evs[0].kind, AudioEventKind::Stop);
        assert_eq!(evs[1].kind, AudioEventKind::SetVolume);
    }

    #[test]
    fn fade_to_current_gain_is_noop() {
        let mut a = state();
        a.play(CH_BGM, "YUNO152.WAV", false, 1000); // gain 1.0
        a.take_events();
        a.mixer_fade(CH_BGM, 0, 100, false, 1000); // end gain also 1.0
        assert!(a.take_events().is_empty());
        assert!(!a.is_fading(CH_BGM, 1000));
    }

    #[test]
    fn defaults_match_c_audio_vol() {
        // C: audio_vol[] = { [BGM] = 31, [SE0] = 31 }, rest 0.
        let a = state();
        assert_eq!(a.channel_vol(CH_BGM), 31);
        assert_eq!(a.channel_vol(CH_SE0), 31);
        assert_eq!(a.channel_vol(2), 0);
        assert_eq!(a.channel_vol(4), 0);
    }
}