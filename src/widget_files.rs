//! Writes a copy of the widget to disk so OBS can open it as a file even before this app starts.

use crate::assets;
use std::path::Path;
use std::{fs, io};

/// Changes whenever the widget's files change, so OBS never keeps running an older copy.
pub fn build() -> String {
    music_now_playing::hash8(&["widget.html", "widget.js", "widget.css"].map(assets::bytes))
}

pub fn config_js(port: u16) -> String {
    format!("window.ONP_PORT = {port};\nwindow.ONP_BUILD = \"{}\";\n", build())
}

/// Returns the file:/// URL of widget.html.
pub fn extract(dir: &Path, port: u16) -> io::Result<String> {
    fs::create_dir_all(dir)?;
    // OBS can keep a cached widget.js even after "Refresh cache"; a new address per build forces a fresh read.
    let mut html = assets::text("widget.html").to_string();
    for file in ["widget.css", "config.js", "widget.js"] {
        html = html.replace(&format!("\"{file}\""), &format!("\"{file}?v={}-{port}\"", build()));
    }
    fs::write(dir.join("widget.html"), html)?;
    fs::write(dir.join("widget.js"), assets::bytes("widget.js"))?;
    fs::write(dir.join("config.js"), config_js(port))?;
    // A file:// page may not load a font from a sibling file, so the font goes inside the CSS.
    let font = base64(assets::bytes("fonts/PretendardVariable.woff2"));
    let css = assets::text("widget.css")
        .replace("url(\"fonts/PretendardVariable.woff2\")", &format!("url(\"data:font/woff2;base64,{font}\")"));
    fs::write(dir.join("widget.css"), css)?;
    Ok(file_url(&dir.join("widget.html")))
}

pub fn file_url(path: &Path) -> String {
    let mut url = "file:///".to_string();
    for b in path.to_string_lossy().bytes() {
        match b {
            b'\\' => url.push('/'),
            b if b.is_ascii_alphanumeric() || b"-._~/:!$&'()*+,;=@".contains(&b) => url.push(b as char),
            b => url += &format!("%{b:02X}"),
        }
    }
    url
}

fn base64(data: &[u8]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { CHARS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    #[test]
    fn extracts_a_standalone_widget_and_overwrites() {
        let dir = test_dir("widget");
        extract(dir.path(), 1111).unwrap();
        let url = extract(dir.path(), 9123).unwrap();
        assert!(url.starts_with("file:///") && url.ends_with("/widget.html"), "{url}");
        let read = |name| fs::read_to_string(dir.path().join(name)).unwrap();
        assert!(read("config.js").contains("window.ONP_PORT = 9123;"));
        assert!(read("config.js").contains(&format!("window.ONP_BUILD = \"{}\";", build())));
        assert!(read("widget.css").contains("url(\"data:font/woff2;base64,d09GMg")); // "wOF2"
        for file in ["widget.css", "config.js", "widget.js"] {
            assert!(read("widget.html").contains(&format!("\"{file}?v={}-9123\"", build())), "{file}");
        }
    }

    #[test]
    fn urls_escape_spaces_korean_and_marks() {
        assert_eq!("file:///C:/Users/%EA%B9%80%ED%83%84/a%20b%23c%25/widget.html", file_url(Path::new(r"C:\Users\김탄\a b#c%\widget.html")));
    }

    #[test]
    fn base64_pads() {
        assert_eq!(["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="], ["", "f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())));
    }
}
