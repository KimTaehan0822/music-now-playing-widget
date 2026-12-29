//! Starting with Windows: one value under HKCU. The registry is the source of truth.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;
use windows::core::HSTRING;

const NAME: &str = "MusicNowPlayingWidget";

pub struct StartupEntry {
    key: HSTRING,
    approved_key: HSTRING,
    name: HSTRING,
    /// Quoted so paths with spaces still run.
    command: String,
}

impl StartupEntry {
    pub fn for_current_user(exe: &str) -> Self {
        Self::new(
            r"Software\Microsoft\Windows\CurrentVersion\Run",
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
            exe,
        )
    }

    pub fn new(key: &str, approved_key: &str, exe: &str) -> Self {
        Self { key: key.into(), approved_key: approved_key.into(), name: NAME.into(), command: format!("\"{exe}\"") }
    }

    fn command(&self) -> Option<String> {
        let bytes = read(&self.key, &self.name, RRF_RT_REG_SZ)?;
        let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        Some(String::from_utf16_lossy(&wide).trim_end_matches('\0').into())
    }

    pub fn is_enabled(&self) -> bool {
        // Task Manager's "Disable" keeps the Run value and marks it here: an odd first byte means off.
        let disabled = || read(&self.approved_key, &self.name, RRF_RT_REG_BINARY).is_some_and(|b| b.first().is_some_and(|f| f & 1 == 1));
        self.command().is_some() && !disabled()
    }

    fn write(&self) {
        let data = HSTRING::from(&self.command);
        let bytes = (data.len() as u32 + 1) * 2; // with the closing zero
        let _ = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &self.key, &self.name, REG_SZ.0, Some(data.as_ptr().cast()), bytes) };
    }

    /// Turns the entry on or off and returns what the registry actually holds afterwards (a policy may block it).
    pub fn set(&self, on: bool) -> bool {
        if on {
            self.write();
            // Clear a "Disable" from Task Manager, or Windows keeps skipping it.
            let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &self.approved_key, &self.name) };
        } else {
            let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &self.key, &self.name) };
        }
        self.is_enabled()
    }

    /// After the folder moved: points an existing entry at this exe. Never creates one.
    pub fn repair(&self) {
        if self.command().is_some_and(|c| c.to_lowercase() != self.command.to_lowercase()) {
            self.write();
        }
    }
}

fn read(key: &HSTRING, name: &HSTRING, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut data = vec![0u8; 4096];
    let mut len = data.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, kind, None, Some(data.as_mut_ptr().cast()), Some(&mut len)) };
    data.truncate(len as usize);
    (r == ERROR_SUCCESS).then_some(data)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const EXE: &str = r"C:\w\MusicNowPlayingWidget.exe";

    /// A registry key of its own, deleted afterwards.
    pub struct TestKey(String);

    impl TestKey {
        pub fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            Self(format!(r"Software\MusicNowPlayingWidgetTests-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
        }

        pub fn entry(&self, exe: &str) -> StartupEntry {
            StartupEntry::new(&self.0, &format!(r"{}\approved", self.0), exe)
        }

        /// What Task Manager writes when the user turns an app off under "Startup apps".
        fn disable_in_task_manager(&self) {
            let data = [3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let e = self.entry(EXE);
            let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &e.approved_key, &e.name, REG_BINARY.0, Some(data.as_ptr().cast()), 12) };
            assert_eq!(ERROR_SUCCESS, r);
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.0)) };
        }
    }

    #[test]
    fn turns_on_with_a_quoted_path_and_off() {
        let key = TestKey::new();
        let e = key.entry(r"C:\My Tools\MusicNowPlayingWidget.exe");
        assert!(!e.is_enabled());
        assert!(!e.set(false)); // nothing there yet
        assert!(e.set(true));
        assert_eq!(Some(r#""C:\My Tools\MusicNowPlayingWidget.exe""#.into()), e.command());
        assert!(!e.set(false));
        assert_eq!(None, e.command());
    }

    #[test]
    fn task_manager_disable_reads_off_until_turned_on_again() {
        let key = TestKey::new();
        let e = key.entry(EXE);
        e.set(true);
        key.disable_in_task_manager();
        assert!(!e.is_enabled());
        assert!(e.set(true));
    }

    #[test]
    fn repair_follows_a_moved_folder_but_never_turns_on() {
        let key = TestKey::new();
        let moved = key.entry(r"D:\새 폴더\MusicNowPlayingWidget.exe");
        moved.repair();
        assert_eq!(None, moved.command());
        key.entry(EXE).set(true);
        moved.repair();
        assert_eq!(Some(r#""D:\새 폴더\MusicNowPlayingWidget.exe""#.into()), moved.command());
    }

    #[test]
    fn repair_leaves_the_same_path_alone() {
        let key = TestKey::new();
        key.entry(EXE).set(true);
        key.entry(&EXE.to_uppercase()).repair();
        assert_eq!(Some(format!("\"{EXE}\"")), key.entry(EXE).command());
    }
}
