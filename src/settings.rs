//! The user's settings: reading, checking, merging and saving `settings.json`.

use crate::lock;
use music_now_playing::{TitleProgram, names};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::{fs, io};

/// Parts of the app IDs browsers report to Windows; 308046b0af4a39cb is Firefox's.
const BROWSER_MARKS: [&str; 9] =
    ["chrome", "msedge", "microsoftedge", "whale", "firefox", "308046b0af4a39cb", "opera", "brave", "vivaldi"];

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub port: u16,
    pub language: Option<String>,
    pub default_style: String,
    pub text_color: String,
    pub background_color: String,
    pub accent_color: String,
    pub show_art: bool,
    pub show_progress: bool,
    pub show_time: bool,
    /// Follow each album cover's colors; off until the user opts in.
    pub auto_colors: bool,
    pub apps: NameMap<bool>,
    pub programs: NameMap<Program>,
}

/// A program the user picked from the running ones, keyed by its process name.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Program {
    pub enabled: bool,
    pub mode: Mode,
    pub order: Order,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Wait for it in the Windows media sessions.
    Windows,
    /// Read the song from its window title.
    Title,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Order {
    TitleArtist,
    ArtistTitle,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: 8976,
            language: None,
            default_style: "A".into(),
            text_color: "#FFFFFF".into(),
            background_color: "#14161C".into(),
            accent_color: "#1DB954".into(),
            show_art: true,
            show_progress: true,
            show_time: true,
            auto_colors: false,
            apps: NameMap::default(),
            programs: NameMap::default(),
        }
    }
}

/// A small map that ignores case in names and keeps their order.
#[derive(Clone, Debug, PartialEq)]
pub struct NameMap<T>(Vec<(String, T)>);

impl<T> Default for NameMap<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> NameMap<T> {
    fn index(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.0.iter().position(|(n, _)| n.to_lowercase() == name)
    }

    pub fn get(&self, name: &str) -> Option<&T> {
        self.index(name).map(|i| &self.0[i].1)
    }

    pub fn set(&mut self, name: &str, value: T) {
        match self.index(name) {
            Some(i) => self.0[i].1 = value,
            None => self.0.push((name.into(), value)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &(String, T)> {
        self.0.iter()
    }
}

impl<T: Serialize> Serialize for NameMap<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(self.0.iter().map(|(k, v)| (k, v)))
    }
}

/// The value has a type its field can't take.
#[derive(Debug)]
struct WrongType;

impl Settings {
    /// Sets the field a JSON name (any case) stands for. A value of the right type but out of range becomes the
    /// default; unknown names are ignored.
    fn set_field(&mut self, name: &str, v: &Value) -> Result<(), WrongType> {
        let d = Settings::default();
        let bool = || v.as_bool().ok_or(WrongType);
        match name.to_lowercase().as_str() {
            "port" => {
                let n = v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()).ok_or(WrongType)?;
                self.port = u16::try_from(n).ok().filter(|p| *p >= 1024).unwrap_or(d.port);
            }
            "language" => self.language = text(v)?.filter(|l| matches!(*l, "ko" | "en" | "ja")).map(Into::into),
            "defaultstyle" => self.default_style = text(v)?.filter(|s| matches!(*s, "A" | "B" | "C")).map_or(d.default_style, Into::into),
            "textcolor" => self.text_color = color(v, d.text_color)?,
            "backgroundcolor" => self.background_color = color(v, d.background_color)?,
            "accentcolor" => self.accent_color = color(v, d.accent_color)?,
            "showart" => self.show_art = bool()?,
            "showprogress" => self.show_progress = bool()?,
            "showtime" => self.show_time = bool()?,
            "autocolors" => self.auto_colors = bool()?,
            "apps" => self.apps = name_map(v, |v| v.as_bool().map(Some).ok_or(WrongType))?,
            "programs" => self.programs = name_map(v, program)?,
            _ => {}
        }
        Ok(())
    }

    /// Drops picked programs whose app is already in the list, which decides from now on: they would never do anything.
    fn tidy(&mut self) {
        let apps = &self.apps;
        self.programs.0.retain(|(name, p)| p.mode != Mode::Windows || !apps.iter().any(|(id, _)| names::matches(name, id)));
    }

    /// Field by field, so one mistyped value (e.g. edited in Notepad) only resets that field.
    pub fn load(path: &Path) -> Self {
        let mut s = Self::default();
        if let Ok(bytes) = fs::read(path)
            && let Ok(Value::Object(json)) = serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
        {
            for (k, v) in json.iter().filter(|(_, v)| !v.is_null()) {
                let _ = s.set_field(k, v);
            }
        }
        s.tidy();
        s
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, path) // write-then-rename so a crash never leaves half a file
    }

    pub fn is_app_enabled(&self, app_id: &str) -> bool {
        self.apps.get(app_id).copied().unwrap_or_else(|| match self.picked_ahead(app_id) {
            Some(i) => self.programs.0[i].1.enabled,
            None => !is_known_browser(app_id),
        })
    }

    fn picked_ahead(&self, app_id: &str) -> Option<usize> {
        self.programs.iter().position(|(name, p)| p.mode == Mode::Windows && names::matches(name, app_id))
    }

    /// First sight of an app: a row the user picked ahead for it decides, then joins the app list.
    fn remember_app(&mut self, app_id: &str) -> bool {
        if self.apps.get(app_id).is_some() {
            return false;
        }
        self.apps.set(app_id, self.is_app_enabled(app_id));
        if let Some(i) = self.picked_ahead(app_id) {
            self.programs.0.remove(i);
        }
        self.tidy();
        true
    }

    pub fn title_programs(&self) -> Vec<TitleProgram> {
        let mut list: Vec<_> = self
            .programs
            .iter()
            .filter(|(_, p)| p.enabled && p.mode == Mode::Title)
            .map(|(name, p)| TitleProgram { name: name.clone(), artist_first: p.order == Order::ArtistTitle })
            .collect();
        list.sort_by_key(|p| p.name.to_lowercase());
        list
    }
}

fn is_known_browser(app_id: &str) -> bool {
    let id = app_id.to_lowercase();
    BROWSER_MARKS.iter().any(|m| id.contains(m))
}

fn text(v: &Value) -> Result<Option<&str>, WrongType> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s)),
        _ => Err(WrongType),
    }
}

fn color(v: &Value, default: String) -> Result<String, WrongType> {
    let valid = |s: &&str| s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit());
    Ok(text(v)?.filter(valid).map_or(default, Into::into))
}

fn name_map<T>(v: &Value, parse: impl Fn(&Value) -> Result<Option<T>, WrongType>) -> Result<NameMap<T>, WrongType> {
    let mut map = NameMap::default();
    match v {
        Value::Null => {}
        Value::Object(o) => {
            for (name, v) in o {
                if let Some(item) = parse(v)? {
                    map.set(name, item);
                }
            }
        }
        _ => return Err(WrongType),
    }
    Ok(map)
}

fn program(v: &Value) -> Result<Option<Program>, WrongType> {
    let o = match v {
        Value::Null => return Ok(None),
        Value::Object(o) => o,
        _ => return Err(WrongType),
    };
    let mut p = Program { enabled: true, mode: Mode::Windows, order: Order::TitleArtist };
    for (k, v) in o {
        match k.to_lowercase().as_str() {
            "enabled" => p.enabled = v.as_bool().ok_or(WrongType)?,
            "mode" => p.mode = if text(v)? == Some("title") { Mode::Title } else { Mode::Windows },
            "order" => p.order = if text(v)? == Some("artist-title") { Order::ArtistTitle } else { Order::TitleArtist },
            _ => {}
        }
    }
    Ok(Some(p))
}

/// Copies settings from an older location once, never over existing ones. The old file stays.
pub fn migrate(old: &Path, new: &Path) -> bool {
    if new.exists() || !old.exists() {
        return false;
    }
    // Unreadable old file: start fresh rather than fail to launch.
    new.parent().is_some_and(|dir| fs::create_dir_all(dir).is_ok()) && fs::copy(old, new).is_ok()
}

#[derive(Debug)]
pub enum MergeError {
    Invalid,
    NotSaved,
}

/// The settings in use, shared by all threads.
pub struct SettingsHost {
    path: PathBuf,
    current: Mutex<Settings>,
    on_change: OnceLock<Box<dyn Fn(&Settings) + Send + Sync>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    pub app_id: String,
    pub enabled: bool,
}

impl SettingsHost {
    pub fn open(path: PathBuf) -> Self {
        Self { current: Mutex::new(Settings::load(&path)), path, on_change: OnceLock::new() }
    }

    /// Can be set once. Runs on the thread that made the change, with nothing locked.
    pub fn on_change(&self, f: impl Fn(&Settings) + Send + Sync + 'static) {
        let _ = self.on_change.set(Box::new(f));
    }

    fn changed(&self, s: &Settings) {
        if let Some(f) = self.on_change.get() {
            f(s);
        }
    }

    pub fn get(&self) -> Settings {
        lock(&self.current).clone()
    }

    /// Overlays the JSON fields that are present onto the current settings, all or nothing.
    pub fn merge(&self, json: &[u8]) -> Result<Settings, MergeError> {
        let patch: Map<String, Value> = serde_json::from_slice(json).map_err(|_| MergeError::Invalid)?;
        let next = {
            let mut current = lock(&self.current);
            let mut next = current.clone();
            for (k, v) in &patch {
                next.set_field(k, v).map_err(|_| MergeError::Invalid)?;
            }
            next.tidy();
            next.save(&self.path).map_err(|_| MergeError::NotSaved)?;
            *current = next.clone();
            next
        };
        self.changed(&next);
        Ok(next)
    }

    /// Adds an app to the list the first time it is seen.
    pub fn remember(&self, app_id: &str) -> bool {
        let next = {
            let mut current = lock(&self.current);
            if !current.remember_app(app_id) {
                return false;
            }
            let _ = current.save(&self.path); // not saved: it is simply remembered again next time
            current.clone()
        };
        self.changed(&next);
        true
    }

    pub fn apps(&self) -> Vec<AppEntry> {
        let mut apps: Vec<_> =
            lock(&self.current).apps.iter().map(|(id, on)| AppEntry { app_id: id.clone(), enabled: *on }).collect();
        apps.sort_by_key(|a| a.app_id.to_lowercase());
        apps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;

    const MELON_ID: &str = "com.kakaoent.melon.player";

    fn from(json: &str) -> Settings {
        let dir = test_dir("settings");
        let path = dir.path().join("settings.json");
        fs::write(&path, json).unwrap();
        Settings::load(&path)
    }

    #[test]
    fn browsers_default_off_and_music_apps_on() {
        for app in ["Chrome", "msedge.exe", "Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe!App", "308046B0AF4A39CB",
            r"C:\Program Files\Naver\Naver Whale\Application\whale.exe"] {
            assert!(!Settings::default().is_app_enabled(app), "{app}");
        }
        for app in ["Spotify.exe", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App", "Melon.exe"] {
            assert!(Settings::default().is_app_enabled(app), "{app}");
        }
    }

    #[test]
    fn explicit_choice_wins_whatever_the_case() {
        let s = from(r#"{"apps":{"chrome.exe":true,"Spotify.exe":false}}"#);
        assert!(s.is_app_enabled("CHROME.EXE"));
        assert!(!s.is_app_enabled("Spotify.exe"));
    }

    #[test]
    fn remembers_an_app_once() {
        let mut s = Settings::default();
        assert!(s.remember_app("chrome.exe"));
        assert!(!s.remember_app("Chrome.exe"));
        assert_eq!(Some(&false), s.apps.get("chrome.exe"));
    }

    #[test]
    fn bad_values_become_defaults() {
        let s = from(r##"{"defaultStyle":"Z","textColor":"red","backgroundColor":"#12345G","accentColor":"#abcdef","language":"fr","port":80}"##);
        assert_eq!(Settings { accent_color: "#abcdef".into(), ..Default::default() }, s);
        assert_eq!(8976, from(r#"{"port":70000}"#).port);
    }

    #[test]
    fn one_bad_field_keeps_the_rest() {
        let s = from(r##"{"port":"abc","accentColor":"#112233","showTime":false,"apps":{"Melon.exe":false}}"##);
        assert_eq!((8976, "#112233", false), (s.port, s.accent_color.as_str(), s.show_time));
        assert!(!s.is_app_enabled("Melon.exe"));
    }

    #[test]
    fn missing_corrupt_or_old_files_load() {
        assert_eq!(Settings::default(), Settings::load(Path::new(r"C:\none\settings.json")));
        assert_eq!(Settings::default(), from("{oops"));
        assert_eq!(Settings::default(), from(r#"{"port":8976}"#));
        assert_eq!(Settings::default(), from(r#"{"apps":null,"programs":null}"#));
    }

    #[test]
    fn hand_edited_files_load() {
        assert_eq!(8977, from(r#"{"port":"8977"}"#).port);
        assert_eq!(8977, from("\u{feff}{\"Port\":8977}").port); // saved with a byte order mark
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = test_dir("settings");
        let path = dir.path().join("new folder").join("settings.json");
        let mut s = Settings { default_style: "C".into(), language: Some("ja".into()), show_art: false, auto_colors: true, ..Default::default() };
        s.apps.set("chrome.exe", true);
        s.programs.set("foobar2000", Program { enabled: true, mode: Mode::Title, order: Order::ArtistTitle });
        s.save(&path).unwrap();
        assert_eq!(s, Settings::load(&path));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"defaultStyle\"") && text.contains("\"artist-title\""), "{text}");
    }

    #[test]
    fn migrates_old_settings_once() {
        let dir = test_dir("migrate");
        let (old, new) = (dir.path().join("old.json"), dir.path().join("new").join("settings.json"));
        assert!(!migrate(&old, &new)); // nothing to copy
        fs::write(&old, r##"{"accentColor":"#112233"}"##).unwrap();
        assert!(migrate(&old, &new));
        assert_eq!("#112233", Settings::load(&new).accent_color);
        assert!(old.exists()); // going back to an old version still works
        fs::write(&new, r##"{"accentColor":"#445566"}"##).unwrap();
        assert!(!migrate(&old, &new));
        assert_eq!("#445566", Settings::load(&new).accent_color);
    }

    #[test]
    fn bad_program_values_become_defaults() {
        let s = from(r#"{"programs":{"foobar2000":{"mode":"x","order":"y"},"gone":null}}"#);
        assert_eq!(Some(&Program { enabled: true, mode: Mode::Windows, order: Order::TitleArtist }), s.programs.get("FOOBAR2000"));
        assert_eq!(None, s.programs.get("gone"));
    }

    #[test]
    fn a_picked_row_decides_then_joins_the_app_list() {
        let mut s = from(r#"{"programs":{"Melon Player":{"enabled":false}}}"#);
        assert!(!s.is_app_enabled(MELON_ID));
        assert!(s.remember_app(MELON_ID));
        assert_eq!(Some(&false), s.apps.get(MELON_ID));
        assert_eq!(None, s.programs.get("Melon Player"));
    }

    #[test]
    fn title_rows_stay_beside_the_app_list() {
        let mut s = from(r#"{"programs":{"Melon Player":{"enabled":false,"mode":"title"}}}"#);
        s.remember_app(MELON_ID);
        assert_eq!(Some(&true), s.apps.get(MELON_ID));
        assert!(s.programs.get("Melon Player").is_some());
    }

    #[test]
    fn windows_rows_for_listed_apps_are_dropped() {
        let s = from(r#"{"apps":{"com.kakaoent.melon.player":false},"programs":{"Melon Player":{},"foobar2000":{}}}"#);
        assert_eq!(None, s.programs.get("Melon Player"));
        assert!(s.programs.get("foobar2000").is_some());
        assert_eq!(Some(&false), s.apps.get(MELON_ID));
    }

    #[test]
    fn merge_is_all_or_nothing_and_saves() {
        let dir = test_dir("merge");
        let path = dir.path().join("settings.json");
        let host = SettingsHost::open(path.clone());
        assert!(host.remember("Spotify.exe"));
        host.merge(br#"{"showArt":false,"language":null}"#).unwrap();
        assert!(!Settings::load(&path).show_art);
        assert!(host.get().apps.get("spotify.exe").is_some()); // a partial change keeps the other fields
        assert!(matches!(host.merge(br#"{"showTime":false,"showArt":"yes"}"#), Err(MergeError::Invalid)));
        assert!(matches!(host.merge(b"[1]"), Err(MergeError::Invalid)));
        assert!(host.get().show_time);
    }

    #[test]
    fn a_failed_save_changes_nothing() {
        let dir = test_dir("nosave");
        let blocked = dir.path().join("file");
        fs::write(&blocked, "").unwrap();
        let host = SettingsHost::open(blocked.join("settings.json")); // its "folder" is a file
        assert!(matches!(host.merge(br#"{"showArt":false}"#), Err(MergeError::NotSaved)));
        assert!(host.get().show_art);
    }
}
