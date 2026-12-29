//! Texts for the tray and messages, from the same files the settings page uses.

use crate::assets;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// The chosen language, or the one Windows uses.
fn resolve(setting: Option<&str>, windows_language: u16) -> &'static str {
    match (setting, windows_language & 0x3ff) {
        (Some("ko"), _) | (None, 0x12) => "ko",
        (Some("ja"), _) | (None, 0x11) => "ja",
        _ => "en",
    }
}

pub fn text(setting: Option<&str>, key: &str) -> String {
    let file = format!("i18n/{}.json", resolve(setting, unsafe { GetUserDefaultUILanguage() }));
    let all: serde_json::Value = serde_json::from_slice(assets::bytes(&file)).unwrap_or_default();
    all[key].as_str().unwrap_or(key).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn follows_the_setting_then_windows() {
        assert_eq!("ja", resolve(Some("ja"), 0x409));
        for (id, expected) in [(0x412, "ko"), (0x411, "ja"), (0x407, "en")] {
            assert_eq!(expected, resolve(None, id));
        }
    }

    #[test]
    fn all_languages_have_the_same_texts() {
        let load = |l| serde_json::from_str::<BTreeMap<String, String>>(assets::text(&format!("i18n/{l}.json"))).unwrap();
        let ko = load("ko");
        for l in ["en", "ja"] {
            let other = load(l);
            assert_eq!(ko.keys().collect::<Vec<_>>(), other.keys().collect::<Vec<_>>());
            assert!(other.values().all(|v| !v.trim().is_empty()));
        }
        // What the pages and the tray ask for.
        let sources = [assets::text("settings.html"), assets::text("settings.js"), include_str!("tray.rs"), include_str!("main.rs")];
        for source in sources {
            for quote in ['"', '\''] {
                for word in source.split(quote).filter(|w| w.starts_with("settings.") || w.starts_with("tray.") || w.starts_with("error.")) {
                    let is_key = word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.') && !["settings.css", "settings.js", "settings.json"].contains(&word);
                    assert!(!is_key || word.ends_with('.') || ko.contains_key(word), "{word}");
                }
            }
        }
    }
}
