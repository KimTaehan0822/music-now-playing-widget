//! The web pages, fonts and texts inside the exe.

macro_rules! assets {
    ($($name:literal: $mime:literal),* $(,)?) => {
        /// The file and its content type.
        pub fn get(name: &str) -> Option<(&'static [u8], &'static str)> {
            match name {
                $($name => Some((include_bytes!(concat!("MusicNowPlayingWidget/wwwroot/", $name)), $mime)),)*
                _ => None,
            }
        }

        #[cfg(test)]
        const NAMES: &[&str] = &[$($name),*];
    };
}

assets! {
    "widget.html": "text/html; charset=utf-8",
    "widget.css": "text/css; charset=utf-8",
    "widget.js": "text/javascript; charset=utf-8",
    "settings.html": "text/html; charset=utf-8",
    "settings.css": "text/css; charset=utf-8",
    "settings.js": "text/javascript; charset=utf-8",
    "update-check.js": "text/javascript; charset=utf-8",
    "i18n/ko.json": "application/json; charset=utf-8",
    "i18n/en.json": "application/json; charset=utf-8",
    "i18n/ja.json": "application/json; charset=utf-8",
    "fonts/PretendardVariable.woff2": "font/woff2",
}

/// For names known to exist.
pub fn bytes(name: &str) -> &'static [u8] {
    get(name).map_or(&[], |a| a.0)
}

pub fn text(name: &str) -> &'static str {
    std::str::from_utf8(bytes(name)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn every_file_is_included() {
        fn walk(dir: &Path, prefix: &str, found: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
                let name = format!("{prefix}{}", e.file_name().to_string_lossy());
                if e.path().is_dir() { walk(&e.path(), &format!("{name}/"), found) } else { found.push(name) }
            }
        }
        let mut found = vec![];
        walk(Path::new("src/MusicNowPlayingWidget/wwwroot"), "", &mut found);
        found.sort();
        let mut names = NAMES.to_vec();
        names.sort();
        assert_eq!(found, names);
    }
}
