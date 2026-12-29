//! Tells which song is playing on Windows, whatever the player.
//!
//! Songs come from the Windows media sessions (the info behind the volume keys). Players that don't report
//! there can be read from their window title instead, see [`Watcher::set_title_programs`].

mod audio;
mod media;
pub mod names;
mod palette;
mod titles;

pub use palette::Palette;
pub use titles::running_programs;

use serde::Serialize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The song to show. `Default` is "nothing playing".
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The app ID Windows reports, or the process name for a song read from a window title.
    pub app_id: String,
    /// Changes with the cover; matches [`AlbumArt::version`].
    pub art_version: Option<String>,
    pub position_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    /// When `position_ms` was true, in Unix milliseconds.
    pub position_at_ms: i64,
    pub palette: Option<Palette>,
}

#[derive(Debug, PartialEq)]
pub struct AlbumArt {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub version: String,
    pub palette: Option<Palette>,
}

/// A program whose window title holds the song.
#[derive(Clone, Debug, PartialEq)]
pub struct TitleProgram {
    /// Process name without ".exe".
    pub name: String,
    /// "Artist - Title" instead of "Title - Artist".
    pub artist_first: bool,
}

pub enum Event {
    /// The song to show changed.
    Song(NowPlaying),
    /// An app has a media session. Sent on every read, so expect repeats.
    AppSeen(String),
}

/// Watches for songs until the process ends. Cheap to clone.
#[derive(Clone)]
pub struct Watcher(Arc<Shared>);

pub(crate) struct Shared {
    is_enabled: Box<dyn Fn(&str) -> bool + Send + Sync>,
    on_event: Box<dyn Fn(Event) + Send + Sync>,
    state: Mutex<State>,
    /// Held while reporting, so two threads can't report songs in the wrong order.
    sent: Mutex<NowPlaying>,
    refresh: std::sync::mpsc::Sender<media::Wake>,
    titles: titles::Programs,
}

#[derive(Default)]
struct State {
    windows: NowPlaying,
    title: NowPlaying,
    art: Option<Arc<AlbumArt>>,
}

impl Watcher {
    /// `is_enabled` decides which app IDs may show. Both callbacks run on background threads; `Event::Song` handlers
    /// must not wait for another thread that reports songs.
    pub fn start(
        is_enabled: impl Fn(&str) -> bool + Send + Sync + 'static,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> windows::core::Result<Self> {
        let (refresh, wakes) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared {
            is_enabled: Box::new(is_enabled),
            on_event: Box::new(on_event),
            state: Mutex::default(),
            sent: Mutex::default(),
            refresh,
            titles: Default::default(),
        });
        media::spawn(shared.clone(), wakes)?;
        titles::spawn(shared.clone());
        Ok(Self(shared))
    }

    pub fn current(&self) -> NowPlaying {
        self.0.current()
    }

    /// The cover of the song Windows reports, if it has one.
    pub fn art(&self) -> Option<Arc<AlbumArt>> {
        lock(&self.0.state).art.clone()
    }

    /// Reads and picks again; call it when the answer of `is_enabled` may have changed.
    pub fn refresh(&self) {
        let _ = self.0.refresh.send(media::Wake::Refresh);
    }

    /// Reads these programs' window titles once a second. Costs nothing while the list is empty.
    pub fn set_title_programs(&self, programs: Vec<TitleProgram>) {
        self.0.set_title_programs(programs);
    }
}

impl Shared {
    fn current(&self) -> NowPlaying {
        let s = lock(&self.state);
        prefer(&s.windows, &s.title).clone()
    }

    fn report(&self) {
        let mut sent = lock(&self.sent);
        let next = self.current();
        if next != *sent {
            *sent = next.clone();
            (self.on_event)(Event::Song(next));
        }
    }
}

/// A song Windows reports wins; a window title only fills in when nothing there is playing.
fn prefer<'a>(windows: &'a NowPlaying, title: &'a NowPlaying) -> &'a NowPlaying {
    if windows.playing || !title.playing { windows } else { title }
}

/// Short fingerprint (FNV-1a) as 8 hex digits, to tell versions of the same thing apart. Not for security.
pub fn hash8(parts: &[&[u8]]) -> String {
    let h = parts.iter().flat_map(|p| p.iter()).fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    format!("{:08X}", (h ^ (h >> 32)) as u32)
}

/// One panicked thread must not take the others down with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn np(title: &str) -> NowPlaying {
        NowPlaying { playing: true, title: title.into(), ..Default::default() }
    }

    #[test]
    fn windows_song_wins_and_title_fills_in() {
        assert_eq!("win", prefer(&np("win"), &np("title")).title);
        assert_eq!("title", prefer(&NowPlaying::default(), &np("title")).title);
        assert_eq!(NowPlaying::default(), *prefer(&NowPlaying::default(), &NowPlaying::default()));
    }

    #[test]
    fn hash_is_short_hex_and_tells_apart() {
        let h = hash8(&[b"a", b"b"]);
        assert!(h.len() == 8 && h.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
        assert_ne!(h, hash8(&[b"a", b"c"]));
    }
}
