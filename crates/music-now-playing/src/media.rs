//! Reads the Windows media sessions and picks the one to show.

use crate::{AlbumArt, Event, NowPlaying, Palette, Shared, hash8, lock};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionMediaProperties as Props, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Result;

/// Some players publish the new title a moment before its cover; keep re-reading the cover this long.
const ART_SETTLE: Duration = Duration::from_secs(5);

pub enum Wake {
    Refresh,
    SessionsChanged,
}

#[derive(Clone, Default)]
struct Info {
    app_id: String,
    title: String,
    artist: String,
    album: String,
    /// When it started playing; None while paused.
    started: Option<Instant>,
    position_ms: Option<i64>,
    duration_ms: Option<i64>,
    position_at_ms: i64,
}

/// Returns once the first read is done.
pub fn spawn(shared: Arc<Shared>, wakes: Receiver<Wake>) -> Result<()> {
    let (ready, started) = channel();
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut reader = match Reader::new(&shared) {
            Ok(r) => r,
            Err(e) => return drop(ready.send(Err(e))),
        };
        reader.resubscribe();
        let _ = reader.refresh(&shared); // one bad read must not stop later ones
        let _ = ready.send(Ok(()));
        while let Ok(first) = wakes.recv() {
            // Bursts of events collapse into one read.
            let sessions_changed = std::iter::once(first).chain(wakes.try_iter()).filter(|w| matches!(w, Wake::SessionsChanged)).count() > 0;
            if sessions_changed {
                reader.resubscribe();
            }
            let _ = reader.refresh(&shared);
        }
    });
    started.recv().unwrap_or_else(|_| Err(windows::Win32::Foundation::E_FAIL.into()))
}

struct Reader {
    manager: Manager,
    wake: Sender<Wake>,
    subscribed: Vec<(Session, [Option<i64>; 3])>,
    // Keyed by app + title + artist, so two tabs of the same browser don't overwrite each other.
    started: HashMap<[String; 3], Instant>,
    art_key: Option<([String; 4], Instant)>,
}

impl Reader {
    fn new(shared: &Shared) -> Result<Self> {
        let manager = Manager::RequestAsync()?.join()?;
        let wake = shared.refresh.clone();
        let w = wake.clone();
        manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = w.send(Wake::SessionsChanged);
            Ok(())
        }))?;
        let w = wake.clone();
        manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = w.send(Wake::Refresh);
            Ok(())
        }))?;
        Ok(Self { manager, wake, subscribed: vec![], started: HashMap::new(), art_key: None })
    }

    fn sessions(&self) -> Vec<Session> {
        self.manager.GetSessions().map(|s| s.into_iter().collect()).unwrap_or_default()
    }

    fn resubscribe(&mut self) {
        for (s, [media, playback, timeline]) in self.subscribed.drain(..) {
            let _ = media.map(|t| s.RemoveMediaPropertiesChanged(t));
            let _ = playback.map(|t| s.RemovePlaybackInfoChanged(t));
            let _ = timeline.map(|t| s.RemoveTimelinePropertiesChanged(t));
        }
        for s in self.sessions() {
            macro_rules! handler {
                () => {{
                    let w = self.wake.clone();
                    TypedEventHandler::new(move |_, _| {
                        let _ = w.send(Wake::Refresh);
                        Ok(())
                    })
                }};
            }
            let tokens = [
                s.MediaPropertiesChanged(&handler!()).ok(),
                s.PlaybackInfoChanged(&handler!()).ok(),
                s.TimelinePropertiesChanged(&handler!()).ok(),
            ];
            self.subscribed.push((s, tokens));
        }
    }

    fn refresh(&mut self, shared: &Shared) -> Result<()> {
        let mut started = HashMap::new();
        let mut infos = Vec::new();
        for s in self.sessions() {
            // A session that vanished mid-read is simply skipped.
            let Ok((mut info, playing, props)) = read_session(&s) else { continue };
            if playing {
                let key = [info.app_id.clone(), info.title.clone(), info.artist.clone()];
                let at = *self.started.get(&key).unwrap_or(&Instant::now());
                info.started = Some(at);
                started.insert(key, at);
            }
            (shared.on_event)(Event::AppSeen(info.app_id.clone()));
            infos.push((info, props));
        }
        self.started = started;

        let current = self.manager.GetCurrentSession().and_then(|s| s.SourceAppUserModelId()).map(|s| s.to_string_lossy()).ok();
        let picked = pick(&infos, |i| &i.0, current.as_deref(), &shared.is_enabled);
        let next = match picked {
            Some((info, props)) if !info.title.is_empty() => {
                self.load_art(shared, info, props.as_ref());
                let art = lock(&shared.state).art.clone();
                let info = info.clone();
                NowPlaying {
                    playing: true,
                    title: info.title,
                    artist: info.artist,
                    album: info.album,
                    app_id: info.app_id,
                    art_version: art.as_ref().map(|a| a.version.clone()),
                    position_ms: info.position_ms,
                    duration_ms: info.duration_ms,
                    position_at_ms: info.position_at_ms,
                    palette: art.and_then(|a| a.palette.clone()),
                }
            }
            _ => NowPlaying::default(),
        };
        lock(&shared.state).windows = next;
        shared.report();
        Ok(())
    }

    fn load_art(&mut self, shared: &Shared, s: &Info, props: Option<&Props>) {
        let key = [s.app_id.clone(), s.title.clone(), s.artist.clone(), s.album.clone()];
        match &self.art_key {
            Some((k, at)) if *k == key => {
                if at.elapsed() > ART_SETTLE && lock(&shared.state).art.is_some() {
                    return; // settled: no need to re-read the same cover
                }
            }
            _ => {
                self.art_key = Some((key, Instant::now()));
                lock(&shared.state).art = None;
            }
        }
        // On failure keep what we have (text only if nothing); the next change tries again.
        let Some(Ok((bytes, content_type))) = props.map(read_cover) else { return };
        if bytes.is_empty() {
            return;
        }
        let version = hash8(&[&bytes]);
        if lock(&shared.state).art.as_ref().is_none_or(|a| a.version != version) {
            let palette = Palette::from_image(&bytes); // once per cover
            lock(&shared.state).art = Some(Arc::new(AlbumArt { bytes, content_type, version, palette }));
        }
    }
}

fn read_session(s: &Session) -> Result<(Info, bool, Option<Props>)> {
    let props = s.TryGetMediaPropertiesAsync()?.join().ok();
    let playing = s.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).is_ok_and(|p| p == Status::Playing);
    let timeline = s.GetTimelineProperties()?;
    let duration_ms = (timeline.EndTime()?.ticks() - timeline.StartTime()?.ticks()) / 10_000;
    let known = duration_ms > 0;
    let text = |get: fn(&Props) -> Result<windows::core::HSTRING>| {
        props.as_ref().and_then(|p| get(p).ok()).map(|s| s.to_string_lossy()).unwrap_or_default()
    };
    let info = Info {
        app_id: s.SourceAppUserModelId()?.to_string_lossy(),
        title: text(Props::Title),
        artist: text(Props::Artist),
        album: text(Props::AlbumTitle),
        started: None,
        position_ms: if known { Some(timeline.Position()?.ticks() / 10_000) } else { None },
        duration_ms: known.then_some(duration_ms),
        position_at_ms: timeline.LastUpdatedTime()?.unix_millis(),
    };
    Ok((info, playing, props))
}

fn read_cover(props: &Props) -> Result<(Vec<u8>, String)> {
    let stream = props.Thumbnail()?.OpenReadAsync()?.join()?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let loaded = reader.LoadAsync(stream.Size()? as u32)?.join()?;
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes)?;
    let content_type = stream.ContentType().map(|t| t.to_string_lossy()).unwrap_or_default();
    Ok((bytes, if content_type.is_empty() { "image/jpeg".into() } else { content_type }))
}

/// Among the playing sessions the user allows: Windows' current one, else the one that started last.
fn pick<'a, T>(sessions: &'a [T], info: impl Fn(&T) -> &Info, current: Option<&str>, is_enabled: impl Fn(&str) -> bool) -> Option<&'a T> {
    let playing: Vec<&T> = sessions.iter().filter(|s| info(s).started.is_some() && is_enabled(&info(s).app_id)).collect();
    let is_current = playing.iter().find(|s| Some(info(s).app_id.as_str()) == current);
    is_current.or_else(|| playing.iter().rev().max_by_key(|s| info(s).started)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(app: &str, started_sec: Option<u64>) -> Info {
        static T0: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        Info { app_id: app.into(), started: started_sec.map(|n| *T0 + Duration::from_secs(n)), ..Default::default() }
    }

    fn picked(sessions: &[Info], current: Option<&str>) -> Option<String> {
        pick(sessions, |i| i, current, |app| app != "chrome.exe").map(|i| i.app_id.clone())
    }

    #[test]
    fn picks_the_session_to_show() {
        let (spotify, melon) = (Some("Spotify.exe".to_string()), Some("Melon.exe".to_string()));
        assert_eq!(None, picked(&[], None));
        assert_eq!(None, picked(&[s("chrome.exe", Some(0))], Some("chrome.exe"))); // disabled
        assert_eq!(None, picked(&[s("Spotify.exe", None), s("Melon.exe", None)], Some("Spotify.exe")));
        assert_eq!(melon, picked(&[s("Spotify.exe", None), s("Melon.exe", Some(0))], Some("Spotify.exe")));
        assert_eq!(spotify, picked(&[s("Melon.exe", Some(10)), s("Spotify.exe", Some(0))], Some("Spotify.exe")));
        assert_eq!(melon, picked(&[s("Spotify.exe", Some(0)), s("Melon.exe", Some(10)), s("chrome.exe", Some(20))], Some("chrome.exe")));
    }
}
