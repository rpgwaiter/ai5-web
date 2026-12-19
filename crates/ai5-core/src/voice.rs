//! Fan-pack voice overlay: name rewriting for voice asset opens.
//!
//! Stock YU-NO never asks for voice (docs/voice-lines.md), so this layer
//! mirrors the fan pack's `oggjack.dll` `myCreateFile` hook instead of game
//! data: any open whose *lowercased* name contains `"voice"` and does not
//! already contain `.ogg` gets its extension spliced to `.ogg` (the hook
//! lowercases the string in place, then searches, then splices from the
//! last dot), and the decoded OGG is served in its place. Anything else
//! passes through untouched.
//!
//! Pure and testable: no filesystem, no decoding. The host maps the
//! rewritten name to bytes (browser: `decodeAudioData`).

/// The hook's rule, verbatim in spirit (oggjack.dll `myCreateFile`):
/// lowercase in place; no `"voice"` substring -> pass through; an `.ogg`
/// substring -> pass through; otherwise splice the extension from the last
/// dot to `.ogg` (append when the name has no dot).
pub fn rewrite_voice_name(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    if !lower.contains("voice") || lower.contains(".ogg") {
        return None;
    }
    match lower.rfind('.') {
        Some(dot) => Some(format!("{}.ogg", &lower[..dot])),
        None => Some(format!("{}.ogg", lower)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_voice_names_to_ogg() {
        // Lowercased in place, extension spliced from the last dot.
        assert_eq!(rewrite_voice_name("voice01.wav"), Some("voice01.ogg".to_string()));
        assert_eq!(rewrite_voice_name("Voice0000.WAV"), Some("voice0000.ogg".to_string()));
        assert_eq!(rewrite_voice_name("VOICE_A/0001"), Some("voice_a/0001.ogg".to_string()));
        assert_eq!(rewrite_voice_name("voice"), Some("voice.ogg".to_string()));
        // No dot: append.
        assert_eq!(rewrite_voice_name("voice01"), Some("voice01.ogg".to_string()));
    }

    #[test]
    fn passes_through_other_names() {
        assert_eq!(rewrite_voice_name("bg.arc"), None);
        assert_eq!(rewrite_voice_name("MUSIC.ARC"), None);
        // Already OGG: the hook passes through.
        assert_eq!(rewrite_voice_name("voice01.ogg"), None);
        assert_eq!(rewrite_voice_name("VOICE_A/0001.OGG"), None);
    }
}