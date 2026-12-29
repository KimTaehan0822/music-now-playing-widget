#![windows_subsystem = "windows"]

mod assets;
mod http;
mod lang;
mod settings;
mod startup;
mod tray;
mod widget_files;

use http::{Routes, Server};
use music_now_playing::{Event, Watcher};
use settings::{Settings, SettingsHost};
use startup::StartupEntry;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::HSTRING;

const APP_NAME: &str = "Music Now Playing Widget";
const RESTART_ARG: &str = "--restart";
const RESTART_WAIT: Duration = Duration::from_secs(15);

fn main() {
    let restarted = std::env::args().any(|a| a == RESTART_ARG);
    let appdata = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    // For development: a separate copy that leaves the user's own settings, startup entry and running copy alone.
    let test_dir = std::env::var_os("MNPW_DATA_DIR").map(PathBuf::from);
    let dir = test_dir.clone().unwrap_or_else(|| appdata.join("MusicNowPlayingWidget"));
    let settings_path = dir.join("settings.json");
    if test_dir.is_none() {
        settings::migrate(&appdata.join("ObsNowPlaying").join("settings.json"), &settings_path); // the name before v0.1.0
    }
    let first_run = !settings_path.exists();
    let settings = Arc::new(SettingsHost::open(settings_path));
    let port = settings.get().port;
    let settings_url = format!("http://localhost:{port}/settings");

    if !is_only_copy(test_dir.as_deref(), restarted) {
        return tray::open(&settings_url, ""); // already running: just show its settings
    }

    // OBS opens this file, which loads even while the app is off and connects once it starts.
    let widget_url = widget_files::extract(&dir.join("widget"), port)
        .unwrap_or_else(|_| format!("http://localhost:{port}/widget")); // can't write the file: the web address still works

    let exe = std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned();
    let startup = StartupEntry::for_current_user(&exe);
    if test_dir.is_none() && !cfg!(debug_assertions) {
        startup.repair(); // the folder may have moved since the user turned this on
    }

    let server = Arc::new(OnceLock::<Server>::new());
    let (filter, seen, out) = (settings.clone(), settings.clone(), server.clone());
    let watcher = match Watcher::start(
        move |app| filter.get().is_app_enabled(app),
        move |event| match event {
            Event::Song(song) => {
                if let Some(s) = out.get() {
                    s.send("nowplaying", &song);
                }
            }
            Event::AppSeen(app) => drop(seen.remember(&app)),
        },
    ) {
        Ok(w) => w,
        Err(e) => return show_error(&e.message()), // Windows without media sessions
    };

    let (current, art) = (watcher.clone(), watcher.clone());
    let routes = Routes {
        current: Box::new(move || current.current()),
        art: Box::new(move || art.art()),
        programs: music_now_playing::running_programs,
        settings: settings.clone(),
        startup,
        widget_url: widget_url.clone(),
    };
    let started = Server::start(port, routes);
    let text_settings = settings.clone();
    let text = move |key: &str| lang::text(text_settings.get().language.as_deref(), key);
    let Ok(s) = started else {
        return show_error(&text("error.portInUse").replace("{port}", &port.to_string()));
    };
    let _ = server.set(s.clone());

    let titles = watcher.clone();
    settings.on_change(move |next: &Settings| {
        s.send("settings", next);
        watcher.refresh();
        watcher.set_title_programs(next.title_programs());
    });
    titles.set_title_programs(settings.get().title_programs());

    if first_run {
        tray::open(&settings_url, ""); // first launch: show people where things are
    }
    match tray::run(settings_url, widget_url, text) {
        Ok(true) => tray::open(&exe, RESTART_ARG), // waits for this copy to exit
        Ok(false) => {}
        Err(e) => show_error(&e.message()),
    }
}

/// False when another copy runs already. The lock lasts until this process ends.
fn is_only_copy(test_dir: Option<&Path>, wait: bool) -> bool {
    let mut name = r"Local\MusicNowPlayingWidget".to_string();
    if let Some(dir) = test_dir {
        name += &music_now_playing::hash8(&[dir.to_string_lossy().as_bytes()]);
    }
    let wait_ms = if wait { RESTART_WAIT.as_millis() as u32 } else { 0 };
    unsafe {
        CreateMutexW(None, false, &HSTRING::from(name)).is_ok_and(|m| {
            // Abandoned: the old copy exited without releasing, so it's ours.
            [WAIT_OBJECT_0, WAIT_ABANDONED].contains(&WaitForSingleObject(m, wait_ms))
        })
    }
}

fn show_error(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(APP_NAME), MB_OK | MB_ICONERROR) };
}

/// One panicked thread must not take the others down with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new empty folder, deleted afterwards.
#[cfg(test)]
fn test_dir(name: &str) -> TestDir {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("mnpw-{name}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    TestDir(dir)
}

#[cfg(test)]
struct TestDir(std::path::PathBuf);

#[cfg(test)]
impl TestDir {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
