//! Reads the song from the window titles of programs that don't report to Windows.

use crate::{NowPlaying, Shared, TitleProgram, audio, lock, names};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

const INTERVAL: Duration = Duration::from_secs(1);
const GRACE: Duration = Duration::from_secs(3); // gaps between songs don't hide the widget

#[derive(Default)]
pub struct Programs {
    list: Mutex<Arc<Vec<TitleProgram>>>,
    changed: Condvar,
}

impl Shared {
    pub(crate) fn set_title_programs(&self, programs: Vec<TitleProgram>) {
        let empty = programs.is_empty();
        {
            let mut list = lock(&self.titles.list);
            if **list == programs {
                return;
            }
            *list = Arc::new(programs);
            if empty {
                lock(&self.state).title = NowPlaying::default();
            }
        }
        self.titles.changed.notify_one();
        if empty {
            self.report();
        }
    }
}

pub fn spawn(shared: Arc<Shared>) {
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut silence = HashMap::new();
        loop {
            let programs = {
                let list = lock(&shared.titles.list);
                shared.titles.changed.wait_while(list, |l| l.is_empty()).unwrap_or_else(PoisonError::into_inner).clone()
            };
            let next = read(&programs, &mut silence);
            let list = lock(&shared.titles.list);
            // A result from a list that has since been replaced is dropped, so a removed program can't come back.
            if Arc::ptr_eq(&list, &programs) {
                lock(&shared.state).title = next;
                drop(list);
                shared.report();
                let list = lock(&shared.titles.list);
                if Arc::ptr_eq(&list, &programs) {
                    let _ = shared.titles.changed.wait_timeout(list, INTERVAL);
                }
            }
        }
    });
}

fn read(programs: &[TitleProgram], silence: &mut HashMap<String, Silence>) -> NowPlaying {
    let audio = audio::read().ok();
    let processes = processes();
    let windows = main_windows();
    let mut found = NowPlaying::default();
    for p in programs {
        // All its processes: helpers may play the sound while another one owns the window.
        let name = p.name.to_lowercase();
        let pids: Vec<u32> = processes.iter().filter(|(_, n)| n.to_lowercase() == name).map(|(pid, _)| *pid).collect();
        let song = pids
            .iter()
            .filter_map(|pid| windows.get(pid))
            .find_map(|w| names::parse_title(&window_text(*w), &p.name, p.artist_first));
        let sound = audio.as_ref().and_then(|a| a.sound_of(&pids));
        let playing = silence.entry(name).or_default().is_playing(sound, song.is_some(), Instant::now());
        if let Some((title, artist)) = song
            && playing
            && !found.playing
        {
            found = NowPlaying { playing: true, title, artist, app_id: p.name.clone(), ..Default::default() };
        }
    }
    found
}

/// A program counts as playing while it makes sound, and for a short grace after.
#[derive(Default)]
struct Silence {
    last_heard: Option<Instant>,
}

impl Silence {
    /// `audible` is None when its sound can't be seen: then a song title alone means playing.
    fn is_playing(&mut self, audible: Option<bool>, has_title: bool, now: Instant) -> bool {
        match audible {
            None => return has_title,
            Some(true) => self.last_heard = Some(now),
            Some(false) => {}
        }
        self.last_heard.is_some_and(|t| now - t < GRACE)
    }
}

/// Names of the programs that have a window open (without this one), for a user to pick from.
/// Names only: window titles may hold private text.
pub fn running_programs() -> Vec<String> {
    let windows = main_windows();
    let processes = processes();
    let own = std::process::id();
    let own_name = processes.iter().find(|(pid, _)| *pid == own).map(|(_, n)| n.to_lowercase());
    let mut names: Vec<String> =
        processes.into_iter().filter(|(pid, _)| windows.contains_key(pid)).map(|(_, name)| name).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by_key(|n| n.to_lowercase());
    names.retain(|n| Some(n.to_lowercase()) != own_name);
    names
}

/// (pid, name without ".exe") of every process.
fn processes() -> Vec<(u32, String)> {
    let mut all = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            let mut name = String::from_utf16_lossy(&e.szExeFile[..len]);
            if name.to_ascii_lowercase().ends_with(".exe") {
                name.truncate(name.len() - 4);
            }
            all.push((e.th32ProcessID, name));
            more = Process32NextW(snapshot, &mut e).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    all
}

/// The first visible top-level window of each process.
fn main_windows() -> HashMap<u32, HWND> {
    unsafe extern "system" fn add(hwnd: HWND, map: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).is_err() {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                (*(map.0 as *mut HashMap<u32, HWND>)).entry(pid).or_insert(hwnd);
            }
        }
        true.into()
    }
    let mut map = HashMap::new();
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut map as isize)) };
    map
}

fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_keeps_playing_within_grace() {
        let (mut s, t0) = (Silence::default(), Instant::now());
        assert!(!s.is_playing(Some(false), true, t0)); // never heard
        assert!(s.is_playing(Some(true), true, t0));
        assert!(s.is_playing(Some(false), true, t0 + Duration::from_secs(2)));
        assert!(!s.is_playing(Some(false), true, t0 + Duration::from_secs(3)));
    }

    #[test]
    fn unknown_audio_follows_title() {
        let mut s = Silence::default();
        assert!(s.is_playing(None, true, Instant::now()));
        assert!(!s.is_playing(None, false, Instant::now()));
    }

    #[test]
    fn lists_processes_without_exe() {
        let own = std::env::current_exe().unwrap().file_stem().unwrap().to_string_lossy().into_owned();
        assert!(processes().contains(&(std::process::id(), own)));
    }
}
