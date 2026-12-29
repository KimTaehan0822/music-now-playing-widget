//! Comparing program names with app IDs, and reading songs from window titles.

/// True when a process name spells out one or more whole words of the app ID Windows reports, in a row:
/// "Melon Player" matches "com.kakaoent.melon.player", "foo" doesn't match "foobar.exe".
/// A site installed from a browser ("Chrome._crx_...") never matches: its process is the browser.
pub fn matches(program: &str, app_id: &str) -> bool {
    let name: String = program.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let id = app_id.to_lowercase();
    if name.is_empty() || id.contains("_crx_") {
        return false;
    }
    let words: Vec<&str> = id.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    (0..words.len()).any(|i| {
        let mut run = String::new();
        for w in &words[i..] {
            run += w;
            if run.len() >= name.len() {
                break;
            }
        }
        run == name
    })
}

/// The same program written either way round, e.g. "Melon" in a window title for the process "Melon Player".
fn same_program(a: &str, b: &str) -> bool {
    matches(a, b) || matches(b, a)
}

/// (title, artist) from a "Song - Artist" style window title; None for an idle player.
pub(crate) fn parse_title(window_title: &str, program: &str, artist_first: bool) -> Option<(String, String)> {
    let mut s = window_title.trim();
    // Many players append their own name: "Song - Artist - foobar2000".
    let last_dash = [" - ", " — "].into_iter().filter_map(|dash| s.rsplit_once(dash)).max_by_key(|(rest, _)| rest.len());
    if let Some((rest, last)) = last_dash
        && same_program(last, program)
    {
        s = rest.trim_end();
    }
    if s.is_empty() || same_program(s, program) {
        return None;
    }
    // Song names contain " - " more often than artist names, so split next to the artist.
    let split = if artist_first { s.split_once(" - ").map(|(a, t)| (t, a)) } else { s.rsplit_once(" - ") };
    let (title, artist) = split.unwrap_or((s, ""));
    Some((title.trim().into(), artist.trim().into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_ignores_case_spaces_and_dots() {
        assert!(matches("Melon Player", "com.kakaoent.melon.player"));
        assert!(matches("Spotify", "Spotify.exe"));
        assert!(!matches("foobar2000", "Spotify.exe"));
        assert!(!matches("...", "anything"));
    }

    #[test]
    fn matches_whole_words_only() {
        for (name, id, expected) in [
            ("chrome", "Chrome", true),
            ("chrome", "Chrome._crx_cinhimbnkkghhklpknlkffjgod", false), // a site installed from Chrome is not Chrome
            ("music", "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App", false),
            ("foo", "foobar.exe", false),
            ("Spotify", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", true),
            ("Melon Player", r"C:\Program Files\Kakao\Melon\Melon Player.exe", true),
        ] {
            assert_eq!(expected, matches(name, id), "{name} / {id}");
        }
    }

    #[test]
    fn parses_titles() {
        for (window, program, artist_first, expected) in [
            ("Finest Thing - RESCENE (리센느)", "Melon", false, Some(("Finest Thing", "RESCENE (리센느)"))),
            ("Lil Baby - Dead Fresh", "x", true, Some(("Dead Fresh", "Lil Baby"))),
            ("Song - Remastered - Artist", "x", false, Some(("Song - Remastered", "Artist"))),
            ("Artist - Song - Live", "x", true, Some(("Song - Live", "Artist"))),
            ("Song - Artist - foobar2000", "foobar2000", false, Some(("Song", "Artist"))),
            ("Song - Artist — foobar2000", "foobar2000", false, Some(("Song", "Artist"))),
            ("Song - Artist - Melon", "Melon Player", false, Some(("Song", "Artist"))),
            ("Just a title", "x", false, Some(("Just a title", ""))),
            ("Melon", "Melon Player", false, None),
            ("TIDAL", "TIDAL", false, None),
            ("", "x", false, None),
            ("  ", "x", false, None),
        ] {
            let got = parse_title(window, program, artist_first);
            assert_eq!(expected.map(|(t, a)| (t.to_string(), a.to_string())), got, "{window}");
        }
    }
}
