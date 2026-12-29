//! Which processes are making sound right now, from the Windows audio sessions of every active output device
//! (players often play to an audio interface or virtual mixer rather than the default device).

use std::collections::HashSet;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{Interface, Result};

const SILENCE: f32 = 0.0001;

#[derive(Default)]
pub struct Snapshot {
    with_session: HashSet<u32>,
    audible: HashSet<u32>,
}

impl Snapshot {
    /// Some(true) if any of the processes makes sound, Some(false) if they have a session but are silent,
    /// None if none has a session (ASIO or exclusive drivers play outside Windows audio sessions).
    pub fn sound_of(&self, pids: &[u32]) -> Option<bool> {
        if pids.iter().any(|p| self.audible.contains(p)) {
            Some(true)
        } else if pids.iter().any(|p| self.with_session.contains(p)) {
            Some(false)
        } else {
            None
        }
    }
}

/// An error means Windows audio can't be read at all; a single device or session that vanished is skipped.
pub fn read() -> Result<Snapshot> {
    let mut snap = Snapshot::default();
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let _ = devices.Item(d).and_then(|device| read_device(&device, &mut snap));
        }
    }
    Ok(snap)
}

unsafe fn read_device(device: &IMMDevice, snap: &mut Snapshot) -> Result<()> {
    unsafe {
        let sessions = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            let Ok(control) = sessions.GetSession(i).and_then(|c| c.cast::<IAudioSessionControl2>()) else { continue };
            let Ok(pid) = control.GetProcessId() else { continue };
            if pid == 0 {
                continue; // system sounds
            }
            snap.with_session.insert(pid);
            if control.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue()).is_ok_and(|p| p > SILENCE) {
                snap.audible.insert(pid);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_of_processes() {
        let snap = Snapshot { with_session: [10, 11, 20].into(), audible: [11].into() };
        assert_eq!(Some(true), snap.sound_of(&[10, 11]));
        assert_eq!(Some(false), snap.sound_of(&[20]));
        assert_eq!(None, snap.sound_of(&[30, 31])); // ASIO: unknown, so the window title decides
        assert_eq!(None, snap.sound_of(&[]));
    }
}
