//! Which programs are using the microphone or the camera right now.
use crate::audio::Ears;
use crate::Post;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::{GetSystemTimeAsFileTime, GetTickCount64};
use windows::Win32::System::Threading::*;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct InUse {
    /// Program paths or app ids.
    pub microphone: Vec<String>,
    pub camera: Vec<String>,
}
const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
const WEBCAM: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam";

fn children(path: &str) -> Vec<String> {
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut k).is_err() {
            return vec![];
        }
        let mut out = vec![];
        for i in 0.. {
            let (mut b, mut n) = ([0u16; 256], 256u32);
            if RegEnumKeyExW(k, i, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&b[..n as usize]));
        }
        let _ = RegCloseKey(k);
        out
    }
}
/// Returns Windows startup time as a file time.
fn boot() -> u64 {
    let now = unsafe { GetSystemTimeAsFileTime() };
    ((now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64).saturating_sub(unsafe { GetTickCount64() } * 10_000)
}
/// If a computer goes down while a program is watching, the end is never written.
fn open(start: Option<u64>, stop: Option<u64>, boot: u64) -> bool {
    start.is_some_and(|v| v > boot) && stop == Some(0)
}
fn using(what: &str) -> Vec<String> {
    let boot = boot();
    let base = format!("{STORE}\\{what}");
    let active = |p: &str| {
        let q = |n: &str| crate::util::reg_bytes(HKEY_CURRENT_USER, p, n).filter(|b| b.len() == 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        open(q("LastUsedTimeStart"), q("LastUsedTimeStop"), boot)
    };
    let mut out: Vec<String> = children(&base).into_iter().filter(|c| c != "NonPackaged" && active(&format!("{base}\\{c}"))).collect();
    let desktop = format!("{base}\\NonPackaged");
    out.extend(children(&desktop).into_iter().filter(|c| active(&format!("{desktop}\\{c}"))).map(|c| c.replace('#', "\\")));
    out
}

fn refresh_targets(initial: bool, woke_registry: bool, woke_mic: bool) -> (bool, bool) {
    (initial || woke_registry, initial || woke_mic)
}

/// Reports now and on every change - sleeps in between.
pub fn watch(post: Post<InUse>) {
    crate::util::thread("privacy", move || unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(WEBCAM), None, KEY_NOTIFY | KEY_READ, &mut k).is_err()
            && RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(STORE), None, KEY_NOTIFY | KEY_READ, &mut k).is_err()
        {
            return;
        }
        let (Ok(e), Ok(mic)) = (CreateEventW(None, false, false, None), CreateEventW(None, false, false, None)) else { return };
        // Not every version of Windows writes down who uses the microphone, so we check the sound system.
        let mut ears = Ears::new(move || drop(SetEvent(mic))).ok();
        let mut last = InUse::default();
        let mut now = InUse::default();
        let (mut initial, mut woke_registry, mut woke_mic) = (true, false, false);
        loop {
            if (initial || woke_registry) && RegNotifyChangeKeyValue(k, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(e), true).is_err() {
                return;
            }
            let (check_cam, check_mic) = refresh_targets(initial, woke_registry, woke_mic);
            if check_cam {
                now.camera = using("webcam");
                now.camera.retain(|p| !p.to_lowercase().contains("\\windows\\system32\\"));
            }
            if check_mic {
                now.microphone = ears.as_mut().map(|e| e.recording()).unwrap_or_default();
                now.microphone.retain(|p| !p.to_lowercase().contains("\\windows\\system32\\"));
            }
            if now != last {
                last = now.clone();
                post(now.clone());
            }
            let woke = WaitForMultipleObjects(&[e, mic], false, INFINITE);
            if woke == WAIT_FAILED {
                return;
            }
            initial = false;
            woke_registry = woke == WAIT_OBJECT_0;
            woke_mic = woke == WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakeups_refresh_only_their_own_source() {
        assert_eq!(refresh_targets(true, false, false), (true, true));
        assert_eq!(refresh_targets(false, true, false), (true, false));
        assert_eq!(refresh_targets(false, false, true), (false, true));
        assert_eq!(refresh_targets(false, false, false), (false, false));
    }
    #[test]
    fn what_was_open_before_the_start_is_not_in_use() {
        assert!(open(Some(200), Some(0), 100));
        assert!(!open(Some(200), Some(300), 100));
        assert!(!open(Some(50), Some(0), 100));
        assert!(!open(None, Some(0), 100));
    }
}
