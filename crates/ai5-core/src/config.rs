//! Parser for the `AI5WIN.INI` / `AI5ENG.INI` files shipped with the game.
//!
//! The format is a plain INI file: `[SECTION]` headers followed by `KEY=VALUE`
//! lines. Keys are case-sensitive in the originals (`bARCBG`, `ARCBGNAME`), so
//! lookups are exact. Text is expected to be decoded to UTF-8 by the caller;
//! the Japanese `AI5WIN.INI` is Shift-JIS and must be decoded first.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// A non-empty, non-comment line that is neither a section header nor `KEY=VALUE`.
    MalformedLine { line: usize, text: String },
    /// A key appeared before any `[SECTION]` header.
    KeyOutsideSection { line: usize, key: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::MalformedLine { line, text } => {
                write!(f, "line {line}: malformed entry: {text:?}")
            }
            ConfigError::KeyOutsideSection { line, key } => {
                write!(f, "line {line}: key {key:?} appears outside any section")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// Parsed INI file: section name -> key -> value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl Config {
    /// Parse the textual contents of an INI file.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut current: Option<String> = None;

        for (idx, raw) in text.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw.trim();

            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }

            if let Some(rest) = line.strip_prefix('[') {
                let name = rest
                    .strip_suffix(']')
                    .ok_or_else(|| ConfigError::MalformedLine {
                        line: line_no,
                        text: raw.to_string(),
                    })?;
                let name = name.trim().to_string();
                sections.entry(name.clone()).or_default();
                current = Some(name);
                continue;
            }

            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| ConfigError::MalformedLine {
                    line: line_no,
                    text: raw.to_string(),
                })?;

            let section = current.as_ref().ok_or_else(|| ConfigError::KeyOutsideSection {
                line: line_no,
                key: key.trim().to_string(),
            })?;

            sections
                .get_mut(section)
                .expect("section inserted when header was parsed")
                .insert(key.trim().to_string(), value.trim().to_string());
        }

        Ok(Config { sections })
    }

    /// Raw string value for `section`/`key`, if present.
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections.get(section)?.get(key).map(String::as_str)
    }

    /// Value parsed as a boolean. The engine uses `0`/`1` flags.
    pub fn get_bool(&self, section: &str, key: &str) -> Option<bool> {
        match self.get(section, key)? {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        }
    }

    /// Whether the named section exists, even if empty.
    pub fn has_section(&self, section: &str) -> bool {
        self.sections.contains_key(section)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "[CONFIG]\r\n\
TITLE=YU-NO - The Girl that Chants Love at the Edge of the World\r\n\
STARTMES=start.mes\r\n\
bNOTIFY=1\r\n\
\r\n\
[FILE]\r\n\
bARCBG=1\r\n\
ARCBGNAME=zBG.ARC\r\n\
bARCEFFECT=0\r\n\
\r\n\
[MONITOR]\r\n\
SCREEN=0\r\n";

    #[test]
    fn parses_sections_and_values() {
        let cfg = Config::parse(SAMPLE).unwrap();
        assert_eq!(cfg.get("CONFIG", "STARTMES"), Some("start.mes"));
        assert_eq!(cfg.get("FILE", "ARCBGNAME"), Some("zBG.ARC"));
        assert_eq!(cfg.get("MONITOR", "SCREEN"), Some("0"));
    }

    #[test]
    fn title_keeps_spaces_and_dashes() {
        let cfg = Config::parse(SAMPLE).unwrap();
        assert_eq!(
            cfg.get("CONFIG", "TITLE"),
            Some("YU-NO - The Girl that Chants Love at the Edge of the World")
        );
    }

    #[test]
    fn boolean_flags() {
        let cfg = Config::parse(SAMPLE).unwrap();
        assert_eq!(cfg.get_bool("FILE", "bARCBG"), Some(true));
        assert_eq!(cfg.get_bool("FILE", "bARCEFFECT"), Some(false));
        assert_eq!(cfg.get_bool("FILE", "ARCBGNAME"), None);
    }

    #[test]
    fn keys_are_case_sensitive_and_missing_is_none() {
        let cfg = Config::parse(SAMPLE).unwrap();
        assert_eq!(cfg.get("FILE", "arcbgname"), None);
        assert_eq!(cfg.get("NOPE", "X"), None);
        assert!(cfg.has_section("MONITOR"));
        assert!(!cfg.has_section("NOPE"));
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let cfg = Config::parse("; comment\n# also\n\n[A]\nK=V\n").unwrap();
        assert_eq!(cfg.get("A", "K"), Some("V"));
    }

    #[test]
    fn rejects_key_outside_section() {
        let err = Config::parse("K=V\n").unwrap_err();
        assert_eq!(
            err,
            ConfigError::KeyOutsideSection {
                line: 1,
                key: "K".to_string()
            }
        );
    }

    #[test]
    fn rejects_malformed_line() {
        let err = Config::parse("[A]\nnot an entry\n").unwrap_err();
        assert!(matches!(err, ConfigError::MalformedLine { line: 2, .. }));
    }
}
