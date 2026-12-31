//! Open windows: which there are, whose they are, and what can be done with them.
use crate::image::{self, Pixels};
use crate::util::{file_stem, hwnd, id, process_path, reg_keys, reg_text, reg_u32, text};
use crate::Post;
use smooth_core::config::Profile;
use smooth_core::layout::{follow_room, land, Sides};
use smooth_core::tasks::Aside;
use smooth_core::{rect, Rect};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::EnhancedStorage::*;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Win {
    pub hwnd: isize,
    pub title: String,
    /// The app's own id if it has one.
    pub aumid: String,
    pub exe: String,
    pub pid: u32,
    pub minimized: bool,
    pub monitor: isize,
}

#[derive(Clone)]
struct Owner {
    aumid: String,
    exe: String,
    pid: u32,
}

/// Remembers who owns which window, so listing them is cheap.
#[derive(Default)]
pub struct Lister {
    owners: RefCell<HashMap<isize, Owner>>,
    /// Those found on other virtual desktops.
    away: RefCell<HashSet<isize>>,
    desktops: OnceCell<Option<IVirtualDesktopManager>>,
}

pub fn class(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
fn cloaked(h: HWND) -> bool {
    cloak(h) != 0
}
/// Why a window that says it is visible cannot be seen, or 0.
fn cloak(h: HWND) -> u32 {
    let mut v = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut _ as _, 4);
    }
    v
}
/// Is a window of the list on another virtual desktop?
pub fn elsewhere(h: isize) -> bool {
    cloaked(hwnd(h)) && !set_aside(hwnd(h))
}
/// Whether the taskbar and Alt+Tab are to show the windows of all virtual desktops, as set in Windows under Multitasking.
pub fn all_desktops() -> (bool, bool) {
    let all = |name| reg_u32(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", name) == Some(0);
    (all("VirtualDesktopTaskbarFilter"), all("VirtualDesktopAltTabFilter"))
}
pub fn title(h: isize) -> String {
    let mut b = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd(h), &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// A transparent window that lets clicks through.
fn click_through(ex: WINDOW_EX_STYLE) -> bool {
    ex.contains(WS_EX_TRANSPARENT | WS_EX_LAYERED)
}
/// Overlays that never take focus or clicks do not count as full-screen apps, nor do see-through tools that keep off the
/// taskbar. Such a tool may well be in front, when the program before it was minimised.
fn overlay_style(ex: WINDOW_EX_STYLE) -> bool {
    click_through(ex) || ex.contains(WS_EX_NOACTIVATE) || ex.contains(WS_EX_TOOLWINDOW | WS_EX_LAYERED) && !ex.contains(WS_EX_APPWINDOW)
}

/// A Store app in full screen, or a small one that stays on top.
fn store_app_above(h: HWND) -> bool {
    WINDOW_EX_STYLE(unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32).contains(WS_EX_TOPMOST) && class(h) == "ApplicationFrameWindow"
}
/// Windows lets no other program take the front from such an app; only its own Alt+Tab can, or a click on another window.
pub fn front_is_locked() -> bool {
    store_app_above(hwnd(foreground()))
}
/// Windows hides a Store app in full screen while another window is in use, just as it hides those of other desktops and what
/// is left of some that were closed. Only the first can be gone back to from here, and it stays above all others.
fn set_aside(h: HWND) -> bool {
    let ask = || unsafe { CoCreateInstance::<_, IVirtualDesktopManager>(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER).and_then(|m| m.IsWindowOnCurrentVirtualDesktop(h)) };
    store_app_above(h) && ask().is_ok_and(|here| here.as_bool())
}

/// A window that is there to stay, and not a menu or the like?
pub fn stays(h: isize) -> bool {
    on_taskbar(hwnd(h), || false) == Some(None)
}
/// Would the taskbar show it? `None` for what is no window of an app at all, otherwise whether something speaks against it.
/// `away`: whether a hidden one counts nevertheless.
fn on_taskbar(h: HWND, away: impl FnOnce() -> bool) -> Option<Option<Aside>> {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return None;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
        let forced = ex.contains(WS_EX_APPWINDOW);
        if !forced && (ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE) || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid())) {
            return None;
        }
        // The last one is what Windows leaves behind of a file dialog, without any size and with the icon of nothing.
        let theirs = matches!(class(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Shell_SystemDialogProxy");
        if theirs || cloaked(h) && !set_aside(h) && !away() {
            return None;
        }
        // Apps may ask the taskbar to leave a window out (`ITaskbarList::DeleteTab`), and the mark for it may stay behind.
        let asked = !GetPropW(h, w!("ITaskList_Deleted")).is_invalid();
        Some(if asked { Some(Aside::Asked) } else { click_through(ex).then_some(Aside::ClickThrough) })
    }
}

fn window_aumid(h: HWND) -> Option<String> {
    unsafe {
        let s: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let v = s.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let t = v.to_string();
        (!t.is_empty()).then_some(t)
    }
}
/// What a window of the browser `app` says about its profile: it tells the taskbar how to start its like again.
pub fn profile(h: isize, app: &str) -> Option<Profile> {
    unsafe {
        let s: IPropertyStore = SHGetPropertyStoreForWindow(hwnd(h)).ok()?;
        let get = |k: &PROPERTYKEY| s.GetValue(k).map(|v| v.to_string()).unwrap_or_default();
        let (name, command) = (get(&PKEY_AppUserModel_RelaunchDisplayNameResource), get(&PKEY_AppUserModel_RelaunchCommand));
        let icon = get(&PKEY_AppUserModel_RelaunchIconResource);
        let icon = Some(smooth_core::tasks::icon_file(&icon)).filter(|f| f.ends_with(".ico") && std::path::Path::new(f).is_file());
        // A name can also be a reference to a text in some file.
        let whole = !command.is_empty() && !name.is_empty() && !name.starts_with('@');
        whole.then(|| Profile { app: app.into(), name, icon: icon.unwrap_or_default().into(), command })
    }
}
fn process_aumid(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut b, mut n) = ([0u16; 256], 256u32);
        let r = GetApplicationUserModelId(p, &mut n, Some(PWSTR(b.as_mut_ptr())));
        let _ = CloseHandle(p);
        r.is_ok().then(|| text(&b))
    }
}
fn owner_of(h: HWND) -> Owner {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        // Store apps live inside a frame that belongs to someone else, and are not in it while they are out of sight. The one
        // whose frame it is must not be taken for them: ending it would close them all.
        if class(h) == "ApplicationFrameWindow" {
            pid = FindWindowExW(Some(h), None, w!("Windows.UI.Core.CoreWindow"), None).map_or(0, self::pid);
        }
        Owner { aumid: window_aumid(h).or_else(|| process_aumid(pid)).unwrap_or_default(), exe: process_path(pid).unwrap_or_default(), pid }
    }
}

impl Lister {
    /// Windows hides the windows of other virtual desktops, but also those of store apps it has put to sleep.
    fn away(&self, h: HWND) -> bool {
        if cloak(h) & DWM_CLOAKED_SHELL == 0 {
            return false;
        }
        if self.away.borrow().contains(&id(h)) {
            return true;
        }
        let ask = || unsafe {
            let d = self.desktops.get_or_init(|| CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER).ok()).as_ref()?;
            let here = d.IsWindowOnCurrentVirtualDesktop(h).ok()?.as_bool();
            Some(!here && d.GetWindowDesktopId(h).ok()? != GUID::zeroed())
        };
        let away = ask().unwrap_or(false);
        if away {
            self.away.borrow_mut().insert(id(h));
        }
        away
    }
    /// Front to back, with those that are to be left out and why. `all_desktops`: also the windows on other virtual desktops.
    pub fn list(&self, all_desktops: bool) -> Vec<(Win, Option<Aside>)> {
        let mut owners = self.owners.borrow_mut();
        self.away.borrow_mut().retain(|h| elsewhere(*h));
        let out: Vec<(Win, Option<Aside>)> = all()
            .into_iter()
            .filter_map(|h| Some((h, on_taskbar(h, || all_desktops && self.away(h))?)))
            .filter_map(|(h, aside)| {
                let t = title(id(h));
                if t.is_empty() {
                    return None;
                }
                let o = owners.entry(id(h)).or_insert_with(|| owner_of(h)).clone();
                let monitor = monitor_of(id(h));
                Some((Win { hwnd: id(h), title: t, aumid: o.aumid, exe: o.exe, pid: o.pid, minimized: minimized(id(h)), monitor }, aside))
            })
            .collect();
        let live: std::collections::HashSet<isize> = out.iter().map(|w| w.0.hwnd).collect();
        // Without a process it was out of sight, so ask again.
        owners.retain(|h, o| live.contains(h) && o.pid != 0);
        out
    }
}

/// The icon a window shows for itself. It may have to answer first, so not for the thread of the interface.
pub fn icon(h: isize) -> Option<Pixels> {
    let w = hwnd(h);
    let asked = |kind: u32| unsafe {
        let mut out = 0usize;
        SendMessageTimeoutW(w, WM_GETICON, WPARAM(kind as usize), LPARAM(0), SMTO_ABORTIFHUNG, 300, Some(&mut out));
        out
    };
    let of_class = |i| unsafe { GetClassLongPtrW(w, i) };
    // These belong to the window and are not ours to destroy.
    let read = |i: usize| (i != 0).then(|| image::from_hicon(HICON(i as _))).flatten();
    let own = [ICON_BIG, ICON_SMALL2, ICON_SMALL].into_iter().find_map(|k| read(asked(k)));
    own.or_else(|| [GCLP_HICON, GCLP_HICONSM].into_iter().find_map(|i| read(of_class(i)))).map(image::trim)
}

pub fn monitor_of(h: isize) -> isize {
    id_of(unsafe { MonitorFromWindow(hwnd(h), MONITOR_DEFAULTTONEAREST) })
}
pub fn foreground() -> isize {
    unsafe { id(GetForegroundWindow()) }
}
/// Does the program in front show a menu? `known` are the windows on the taskbar, which are none.
pub fn menu_of(process: u32, known: impl Fn(isize) -> bool) -> bool {
    let h = foreground();
    if process == 0 || pid(hwnd(h)) != process {
        return false;
    }
    unsafe {
        // An ordinary menu belongs to a window that stays hidden, others are a window themselves.
        let mut i = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let open = GetGUIThreadInfo(GetWindowThreadProcessId(hwnd(h), None), &mut i).is_ok() && (i.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE)).0 != 0;
        open || !known(h) && IsWindowVisible(hwnd(h)).as_bool() && !IsIconic(hwnd(h)).as_bool()
    }
}
/// The window itself, or the main one if it is a dialog of it.
pub fn root_owner(h: isize) -> isize {
    unsafe { id(GetAncestor(hwnd(h), GA_ROOTOWNER)) }
}
/// Every top-level window, seen or not.
pub fn all() -> Vec<HWND> {
    unsafe extern "system" fn add(h: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::with_capacity(256);
    unsafe {
        let _ = EnumWindows(Some(add), LPARAM(&mut all as *mut _ as isize));
    }
    // Windows puts a Store app in full screen, such as a game, into a layer above the others and does not list it.
    let mut above: Vec<HWND> = vec![];
    while let Ok(h) = unsafe { FindWindowExW(None, above.last().copied(), w!("ApplicationFrameWindow"), None) } {
        // The order can change while we walk through it.
        if above.contains(&h) {
            break;
        }
        above.push(h);
    }
    above.retain(|h| !all.contains(h));
    above.append(&mut all);
    above
}
pub fn pid(h: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
    p
}
pub fn exists(h: isize) -> bool {
    unsafe { IsWindow(Some(hwnd(h))).as_bool() }
}
/// Out of sight, although it is still open.
pub fn minimized(h: isize) -> bool {
    unsafe { IsIconic(hwnd(h)).as_bool() || cloaked(hwnd(h)) && set_aside(hwnd(h)) }
}
/// Is it the question of Windows whether a program may run as administrator? Asked for in the background it waits minimized.
pub fn is_consent(h: isize) -> bool {
    minimized(h) && class(hwnd(h)) == "Credential Dialog Xaml Host"
}
pub fn activate(h: isize) {
    unsafe {
        let w = hwnd(h);
        // Windows refuses this for programs that run as administrator, but lets us switch to them,
        // which brings them back as well. The question of Windows about an administrator takes neither, only the
        // command of its own menu.
        if IsIconic(w).as_bool() && !ShowWindowAsync(w, SW_RESTORE).as_bool() {
            let _ = PostMessageW(Some(w), WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0));
            crate::util::foreground(w);
            SwitchToThisWindow(w, true);
        }
    }
    front(h);
}
/// Give it the keyboard, whatever state it is in.
pub fn front(h: isize) {
    // Bring its open dialog, if there is one.
    crate::util::foreground(unsafe { GetLastActivePopup(hwnd(h)) });
}

/// Move what is maximised to the room there is now, for each screen: its number, the old room and the new one. Windows does that by
/// itself, but not always, and not always all the way. What is full screen stays as it is.
pub fn follow(rooms: &[(isize, Sides, Sides)]) {
    for h in all() {
        unsafe {
            let mut r = RECT::default();
            let filled = IsWindowVisible(h).as_bool() && IsZoomed(h).as_bool() && !IsIconic(h).as_bool();
            if !filled || pid(h) == GetCurrentProcessId() || GetWindowRect(h, &mut r).is_err() || fullscreen(h.0 as isize).is_some() {
                continue;
            }
            let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let Some((_, old, new)) = rooms.iter().find(|x| x.0 == monitor.0 as isize) else { continue };
            if !GetMonitorInfoW(monitor, &mut m).as_bool() {
                continue;
            }
            let (now, s) = ([r.left, r.top, r.right, r.bottom], m.rcMonitor);
            let most = 20 * GetDpiForWindow(h).max(96) as i32 / 96;
            // On the way from one room to the other all of the screen is free for a moment. Whoever covers that without a border
            // may do so on purpose.
            let between = || (now[0] < s.left).then(|| follow_room(now, [s.left, s.top, s.right, s.bottom], *new, most)).flatten();
            if let Some([x, y, right, bottom]) = follow_room(now, *old, *new, most).or_else(between) {
                // It stays maximised and keeps the size it goes back to.
                let _ = SetWindowPos(h, None, x, y, right - x, bottom - y, SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        }
    }
}

/// Let whoever wants to come to the front, as far as this is ours to give.
pub fn let_forward() {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// Where a window ends up when it is dropped somewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landing {
    pub monitor: isize,
    /// What will be seen of it, on the desktop.
    pub seen: Rect,
    /// Its real place, which includes the invisible edges that are there to be grabbed.
    place: Rect,
    maximized: bool,
}
fn from(r: RECT) -> Rect {
    rect(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32)
}
/// Where window `h` goes when it is dropped at that point of the desktop. A maximised one stays
/// maximised and a full-screen one full-screen, so on the screen they are on they go nowhere.
/// Others keep their size.
pub fn landing(h: isize, x: i32, y: i32) -> Option<Landing> {
    unsafe {
        let w = hwnd(h);
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        GetWindowPlacement(w, &mut p).ok()?;
        let info = |m: HMONITOR| {
            let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(m, &mut i).as_bool().then_some(i)
        };
        let dpi = |m: HMONITOR| {
            let (mut x, mut y) = (96, 96);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            x as f32
        };
        let (was, to) = (MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST));
        let (old, new) = (info(was)?, info(to)?);
        let hidden = IsIconic(w).as_bool();
        let maximized = IsZoomed(w).as_bool() || hidden && p.flags.contains(WPF_RESTORETOMAXIMIZED);
        if maximized && !hidden && was == to {
            return None;
        }
        let mut place = from(p.rcNormalPosition);
        let mut edges = [0.0; 4];
        if !hidden && !maximized {
            let mut r = RECT::default();
            GetWindowRect(w, &mut r).ok()?;
            place = from(r);
            if r == old.rcMonitor {
                let all = from(new.rcMonitor);
                return (was != to).then_some(Landing { monitor: id_of(to), seen: all, place: all, maximized });
            }
            let mut q = RECT::default();
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut q as *mut _ as _, size_of::<RECT>() as u32).is_ok() {
                edges = [q.left - r.left, q.top - r.top, r.right - q.right, r.bottom - q.bottom].map(|e| e.max(0) as f32);
            }
        }
        let k = dpi(to) / dpi(was);
        let [l, t, r, b] = edges;
        let seen = land(((place.w - l - r) * k, (place.h - t - b) * k), (x as f32, y as f32), from(new.rcWork));
        let place = rect(seen.x - l * k, seen.y - t * k, seen.w + (l + r) * k, seen.h + (t + b) * k);
        Some(Landing { monitor: id_of(to), seen: if maximized { from(new.rcWork) } else { seen }, place, maximized })
    }
}
/// Move it there. `false` when Windows does not allow it, because the program
/// runs as administrator. A program that hangs moves when it is back.
pub fn move_to(h: isize, l: &Landing) -> bool {
    unsafe {
        let (w, r) = (hwnd(h), l.place);
        if IsIconic(w).as_bool() || IsZoomed(w).as_bool() {
            let p = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                flags: WPF_ASYNCWINDOWPLACEMENT,
                showCmd: SW_SHOWNOACTIVATE.0 as u32,
                rcNormalPosition: RECT { left: r.x as i32, top: r.y as i32, right: r.right() as i32, bottom: r.bottom() as i32 },
                ..Default::default()
            };
            if SetWindowPlacement(w, &p).is_err() {
                return false;
            }
        }
        // On a screen with another scale it changes its size by itself, so it is told twice.
        for _ in 0..2 {
            if SetWindowPos(w, None, r.x as i32, r.y as i32, r.w as i32, r.h as i32, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS).is_err() {
                return false;
            }
        }
        if l.maximized {
            let _ = ShowWindowAsync(w, SW_MAXIMIZE);
        }
        true
    }
}
fn id_of(m: HMONITOR) -> isize {
    m.0 as isize
}
/// Show one window as it is and the others as glass, without touching any of them. `target`: the
/// window, or 0 for the desktop, and ours that stays above it; `None` ends it. Windows gives this away only by its number.
pub fn peek(target: Option<(isize, isize)>) -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    type Preview = unsafe extern "system" fn(BOOL, HWND, HWND, u32, *const RECT) -> HRESULT;
    let (window, above) = target.unwrap_or_default();
    unsafe {
        // DwmpActivateLivePreview
        let Some(entry) = GetModuleHandleW(w!("dwmapi.dll")).ok().and_then(|m| GetProcAddress(m, PCSTR(113 as _))) else { return false };
        let preview = std::mem::transmute::<unsafe extern "system" fn() -> isize, Preview>(entry);
        preview(target.is_some().into(), hwnd(window), hwnd(above), if window == 0 { 1 } else { 3 }, std::ptr::null()).is_ok()
    }
}

pub fn minimize(h: isize) {
    unsafe {
        // A program that runs as administrator does not take this from us, but it does take the command of its own menu.
        if !ShowWindowAsync(hwnd(h), SW_MINIMIZE).as_bool() {
            let _ = PostMessageW(Some(hwnd(h)), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
        }
    }
}
/// Win+Up and Win+Down, for a window that has the buttons for it.
pub fn resize(h: isize, up: bool) {
    unsafe {
        let w = hwnd(h);
        let style = GetWindowLongW(w, GWL_STYLE) as u32;
        let (needs, to) = match (up, IsZoomed(w).as_bool()) {
            (true, _) => (WS_MAXIMIZEBOX, SW_MAXIMIZE),
            (false, true) => (WS_MAXIMIZEBOX, SW_RESTORE),
            (false, false) => (WS_MINIMIZEBOX, SW_MINIMIZE),
        };
        if style & needs.0 != 0 {
            let _ = ShowWindowAsync(w, to);
        }
    }
}
/// Win+Left and Win+Right: over one half of its screen. Waits for the window, so not for the interface.
pub fn halve(h: isize, right: bool) {
    unsafe {
        let w = hwnd(h);
        if GetWindowLongW(w, GWL_STYLE) as u32 & WS_THICKFRAME.0 == 0 || hung(h) || fullscreen(h).is_some() {
            return;
        }
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut i).as_bool() {
            return;
        }
        if IsZoomed(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        let mut r = RECT::default();
        if let (Ok(_), Some(q)) = (GetWindowRect(w, &mut r), seen(w)) {
            let (work, middle) = (i.rcWork, (i.rcWork.left + i.rcWork.right) / 2);
            let (left, end) = if right { (middle, work.right) } else { (work.left, middle) };
            // With its invisible edges around that.
            let (x, y) = (left - (q.left - r.left), work.top - (q.top - r.top));
            let _ = SetWindowPos(w, None, x, y, end + r.right - q.right - x, work.bottom + r.bottom - q.bottom - y, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}
/// Win+Shift+Left and Win+Shift+Right: to the next screen on that side, and after the last to the first.
pub fn next_screen(h: isize, right: bool) {
    let all = crate::util::monitors();
    if let Some(l) = beside(&all, monitor_of(h), right).and_then(|m| landing(h, m.x + m.w / 2, m.y + m.h / 2)) {
        move_to(h, &l);
    }
}
fn beside(all: &[crate::util::Monitor], from: isize, right: bool) -> Option<&crate::util::Monitor> {
    let mut all: Vec<_> = all.iter().collect();
    all.sort_by_key(|m| (m.x, m.y));
    let at = all.iter().position(|m| m.id == from)?;
    (all.len() > 1).then(|| all[(at + if right { 1 } else { all.len() - 1 }) % all.len()])
}
pub fn close(h: isize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd(h)), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
    }
}
pub fn hung(h: isize) -> bool {
    unsafe { IsHungAppWindow(hwnd(h)).as_bool() }
}
/// The process that draws the desktop.
pub fn is_shell(pid: u32) -> bool {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut p)) };
    pid == 0 || pid == p
}
/// End a program, but never the desktop.
pub fn end_task(pid: u32) -> bool {
    !is_shell(pid) && end(pid)
}
pub fn end(pid: u32) -> bool {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_TERMINATE, false, pid) else { return false };
        let r = TerminateProcess(p, 1).is_ok();
        let _ = CloseHandle(p);
        r
    }
}
pub fn elevated(pid: u32) -> bool {
    use windows::Win32::Security::*;
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true };
        let mut t = HANDLE::default();
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        let ok = OpenProcessToken(p, TOKEN_QUERY, &mut t).is_ok() && GetTokenInformation(t, TokenElevation, Some(&mut e as *mut _ as _), size_of::<TOKEN_ELEVATION>() as u32, &mut n).is_ok();
        let _ = CloseHandle(t);
        let _ = CloseHandle(p);
        !ok || e.TokenIsElevated != 0
    }
}

/// `exclusive`: Windows says that this window has the screen to itself. Asked only when the frame says otherwise.
fn is_fullscreen_window(class: &str, style: WINDOW_STYLE, zoomed: bool, r: RECT, q: RECT, exclusive: impl FnOnce() -> bool) -> bool {
    if matches!(
        class,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "XamlExplorerHostIslandWindow"
            | "IslandWindow"
            | "Windows.UI.Core.CoreWindow"
            | "ForegroundStaging"
            | "MultitaskingViewFrame"
    ) {
        return false;
    }
    if r.left > q.left || r.top > q.top || r.right < q.right || r.bottom < q.bottom {
        return false;
    }
    // Programs that draw their own title bar clear `WS_CAPTION`, or resize to `rcWork` without
    // `WS_MAXIMIZE`, and while the taskbar is hidden `rcWork` is the whole screen.
    // Being maximised alone says nothing: a browser that was maximised still is while it plays a video in full
    // screen, but it has taken its frame off.
    let resizable = style.contains(WS_THICKFRAME);
    let maximised = zoomed || style.contains(WS_MAXIMIZE);
    let framed = maximised && (resizable || style.contains(WS_CAPTION)) || resizable && !style.contains(WS_POPUP);
    // Some games keep the frame of their window when they take the screen for themselves.
    !framed || exclusive()
}

/// Windows behind the desktop. There are none, until Win+D raises it over a game that does not let itself be minimised.
pub fn behind_desktop() -> Vec<isize> {
    let below = |h: &HWND| unsafe { GetWindow(*h, GW_HWNDNEXT).ok() };
    let desktop = Some(unsafe { GetShellWindow() }).filter(|h| !h.is_invalid());
    std::iter::successors(desktop, below).skip(1).take(1000).map(id).collect()
}

/// The monitor a window covers completely, taskbar area included.
pub fn fullscreen(h: isize) -> Option<isize> {
    unsafe {
        let w = hwnd(h);
        // The property is how a window says itself that it is not one in full screen.
        if h == 0 || !IsWindowVisible(w).as_bool() || cloaked(w) || !GetPropW(w, w!("NonRudeHWND")).is_invalid() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(w, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return None;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongW(w, GWL_EXSTYLE) as u32);
        if overlay_style(ex) {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(w, &mut r).ok()?;
        let m = MonitorFromWindow(w, MONITOR_DEFAULTTONULL);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(m, &mut i).as_bool() {
            return None;
        }
        let style = WINDOW_STYLE(GetWindowLongW(w, GWL_STYLE) as u32);
        is_fullscreen_window(&class(w), style, IsZoomed(w).as_bool(), r, i.rcMonitor, || GetForegroundWindow() == w && game_running()).then_some(m.0 as isize)
    }
}
/// Is this a window for a moment, right over `ours`? A screenshot tool puts one over everything, and the taskbar would not show
/// it. It hides the bar without any help. One that left for it would come back afterwards, as if something had happened.
pub fn lies_over(h: isize, ours: isize) -> bool {
    let top = WINDOW_EX_STYLE(unsafe { GetWindowLongW(hwnd(h), GWL_EXSTYLE) } as u32).contains(WS_EX_TOPMOST);
    top && !stays(h) && above(h, ours) && !game_running()
}
fn above(h: isize, other: isize) -> bool {
    let next = |w: &HWND| unsafe { GetWindow(*w, GW_HWNDNEXT).ok() };
    // The order can change while we walk through it.
    std::iter::successors(Some(hwnd(h)), next).skip(1).take(1000).any(|w| id(w) == other)
}
/// The monitors filled with the picture of a smaller game. Lossless Scaling shows it in a window like those of the overlays that
/// `fullscreen` leaves out, and nothing but the name of the program tells them apart.
pub fn scaled() -> Vec<isize> {
    let on = |w: HWND| unsafe {
        let ex = WINDOW_EX_STYLE(GetWindowLongW(w, GWL_EXSTYLE) as u32);
        // What takes longer comes last. Few windows are above all others, and hardly one of them is as large as this.
        if !ex.contains(WS_EX_TOPMOST) || !IsWindowVisible(w).as_bool() || cloaked(w) {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(w, &mut r).ok()?;
        let m = MonitorFromWindow(w, MONITOR_DEFAULTTONULL);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let there = GetMonitorInfoW(m, &mut i).as_bool() && is_fullscreen_window(&class(w), WINDOW_STYLE(GetWindowLongW(w, GWL_STYLE) as u32), IsZoomed(w).as_bool(), r, i.rcMonitor, || false);
        (there && process_path(pid(w)).is_some_and(|exe| is_scaler(&exe))).then_some(m.0 as isize)
    };
    all().into_iter().filter_map(on).collect()
}
fn is_scaler(exe: &str) -> bool {
    file_stem(exe).eq_ignore_ascii_case("LosslessScaling")
}
/// Does what is visible of a window reach into this part of a monitor (`left, top, right, bottom`)?
pub fn reaches(h: isize, monitor: isize, (l, t, r, b): (i32, i32, i32, i32)) -> bool {
    unsafe {
        let w = hwnd(h);
        if cloaked(w) {
            return false;
        }
        // A maximised window hangs a little over the edges, into the next monitor.
        if IsZoomed(w).as_bool() && MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST).0 as isize != monitor {
            return false;
        }
        seen(w).is_some_and(|q| q.left < r && q.right > l && q.top < b && q.bottom > t)
    }
}
/// Where a window is, without the invisible edges that are there to be grabbed.
fn seen(w: HWND) -> Option<RECT> {
    let mut q = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut q as *mut _ as _, size_of::<RECT>() as u32).is_err() {
            GetWindowRect(w, &mut q).ok()?;
        }
    }
    Some(q)
}
fn covers(r: RECT, q: RECT) -> bool {
    r.left <= q.left && r.top <= q.top && r.right >= q.right && r.bottom >= q.bottom
}
/// Does a window take all the room there is for windows on a monitor? Most are maximised then, but some that draw their own
/// title bar only make themselves that large.
pub fn fills(h: isize, monitor: isize) -> bool {
    unsafe {
        let w = hwnd(h);
        let m = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
        if m.0 as isize != monitor || IsIconic(w).as_bool() || cloaked(w) {
            return false;
        }
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        IsZoomed(w).as_bool() || GetMonitorInfoW(m, &mut i).as_bool() && seen(w).is_some_and(|r| covers(r, i.rcWork))
    }
}
fn is_shell_overlay(class: &str, exe: &str) -> bool {
    if matches!(class, "MultitaskingViewFrame" | "XamlExplorerHostIslandWindow" | "ForegroundStaging") {
        return true;
    }
    is_start_host(exe) || file_stem(exe).eq_ignore_ascii_case("ShellExperienceHost")
}
fn is_start_host(exe: &str) -> bool {
    ["StartMenuExperienceHost", "SearchHost", "SearchApp", "SearchUI"].iter().any(|n| file_stem(exe).eq_ignore_ascii_case(n))
}
/// Does this window belong to the Start menu of Windows, or to its search? While Start is open, the search has the keyboard.
pub fn start_host(h: isize) -> bool {
    h != 0 && process_path(pid(hwnd(h))).is_some_and(|p| is_start_host(&p))
}
/// Is the Start menu of Windows open?
pub fn start_open() -> bool {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    unsafe { CoCreateInstance::<_, IAppVisibility>(&AppVisibility, None, CLSCTX_ALL).and_then(|v| v.IsLauncherVisible()) }.is_ok_and(|v| v.as_bool())
}

/// Whether `h` belongs to a native Windows shell overlay (Start menu, Search, Task View, etc.).
pub fn shell_overlay(h: isize) -> bool {
    if h == 0 {
        return false;
    }
    unsafe {
        let w = hwnd(h);
        let mut p = 0;
        GetWindowThreadProcessId(w, Some(&mut p));
        if p == 0 || p == GetCurrentProcessId() {
            return false;
        }
        let c = class(w);
        if c == "ApplicationFrameWindow" {
            if let Ok(inner) = FindWindowExW(Some(w), None, w!("Windows.UI.Core.CoreWindow"), None) {
                GetWindowThreadProcessId(inner, Some(&mut p));
            }
        }
        let exe = process_path(p).unwrap_or_default();
        is_shell_overlay(&c, &exe)
    }
}

/// Windows itself says a full-screen game is running.
pub fn game_running() -> bool {
    unsafe { SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) }
}
/// Did somebody tell Windows that this is a presentation?
pub fn presenting() -> bool {
    unsafe { SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_PRESENTATION_MODE) }
}
/// Says whether Windows is in Xbox mode, the full screen experience for games: now, and whenever that changes.
/// Says nothing on a Windows that does not have it.
pub fn watch_xbox(post: Post<bool>) {
    type Active = unsafe extern "system" fn() -> BOOL;
    type Changed = unsafe extern "system" fn(*const Watch);
    type Register = unsafe extern "system" fn(Changed, *const Watch, *mut isize) -> HRESULT;
    struct Watch(Active, Post<bool>);
    unsafe extern "system" fn changed(w: *const Watch) {
        let w = unsafe { &*w };
        (w.1)(unsafe { (w.0)() }.as_bool());
    }
    unsafe {
        // Older versions of Windows have no such library, so it cannot be linked.
        let Ok(m) = LoadLibraryExW(w!("api-ms-win-gaming-experience-l1-1-0.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        let Some(active) = GetProcAddress(m, s!("IsGamingFullScreenExperienceActive")) else { return };
        let Some(register) = GetProcAddress(m, s!("RegisterGamingFullScreenExperienceChangeNotification")) else { return };
        let active = std::mem::transmute::<unsafe extern "system" fn() -> isize, Active>(active);
        let register = std::mem::transmute::<unsafe extern "system" fn() -> isize, Register>(register);
        // Watched until the program ends, so it is never given back.
        let watch: *const Watch = Box::leak(Box::new(Watch(active, post)));
        let mut registration = 0;
        let _ = register(changed, watch, &mut registration);
        changed(watch);
    }
}
/// Windows keeps a list of the games it has seen, for its Game Bar and Game Mode. It knows those that come from no shop
/// and those that fill the screen with an ordinary window. `exe` is a full path in small letters.
pub fn listed_game(exe: &str) -> bool {
    const LIST: &str = r"System\GameConfigStore\Children";
    /// A game started for the first time may join the list a moment later, so a no is asked about again.
    const AGAIN: Duration = Duration::from_secs(5);
    thread_local!(static LAST: RefCell<(String, bool, Option<Instant>)> = const { RefCell::new((String::new(), false, None)) });
    if exe.is_empty() {
        return false;
    }
    LAST.with_borrow_mut(|last| {
        if last.0 != exe || !last.1 && last.2.is_none_or(|t| t.elapsed() > AGAIN) {
            let yes = reg_keys(HKEY_CURRENT_USER, LIST).iter().any(|k| reg_text(HKEY_CURRENT_USER, &format!("{LIST}\\{k}"), "MatchedExeFullPath").is_some_and(|p| p.to_lowercase() == exe));
            *last = (exe.into(), yes, Some(Instant::now()));
        }
        last.1
    })
}

/// What Explorer puts its own surfaces in: the bubbles for volume and brightness, but also Alt+Tab and Task View.
pub(crate) const ISLAND: &str = "XamlExplorerHostIslandWindow";
/// Small enough for a bubble. The others cover the screen, or most of it.
fn bubble_size(r: RECT, screen: RECT) -> bool {
    let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
    let ((w, h), (sw, sh)) = (size(r), size(screen));
    w > 0 && h > 0 && w * 3 < sw && h * 6 < sh
}
fn is_bubble(h: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetWindowRect(h, &mut r).is_ok() && GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() && bubble_size(r, m.rcMonitor)
    }
}
/// Hide it, if it is still what it was. Explorer shows it again by itself the next time, whether we are there or not.
pub fn hide_bubble(h: isize) {
    let h = hwnd(h);
    unsafe {
        if IsWindowVisible(h).as_bool() && class(h) == ISLAND && is_bubble(h) {
            // Not waiting: if Explorer hangs, the bar must not hang with it.
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// Something appeared, disappeared, moved between desktops, was dropped somewhere or minimised.
    List,
    /// Another process took the foreground.
    Foreground,
    /// The window in front moved or changed size; only with `FOLLOW`.
    Moved,
    /// A taskbar window of Explorer was shown.
    Taskbar,
    /// A banner of Windows was put away.
    Banner,
    /// A window like the one Windows shows the volume in; which one.
    Bubble(isize),
}

/// Keep the banners of Windows off the screen, because we show what they say.
pub static NO_BANNERS: AtomicBool = AtomicBool::new(false);
/// A window, and where it stood.
type Stood = (isize, i32, i32);
/// The banner that was put away with the place it had, and the one that was needed and stays until it goes.
static BANNER: Mutex<(Option<Stood>, isize)> = Mutex::new((None, 0));
/// Below every screen.
const BELOW: i32 = 30000;

/// The window all banners share. Its name depends on the language, and the notification centre belongs to the same
/// program, but is narrower.
fn is_banner(h: HWND) -> bool {
    unsafe {
        let (mut r, mut p) = (RECT::default(), 0);
        if class(h) != "Windows.UI.Core.CoreWindow" || GetWindowRect(h, &mut r).is_err() || !banner_wide(r.right - r.left, GetDpiForWindow(h)) {
            return false;
        }
        GetWindowThreadProcessId(h, Some(&mut p));
        process_path(p).is_some_and(|e| file_stem(&e).eq_ignore_ascii_case("ShellExperienceHost"))
    }
}
fn banner_wide(w: i32, dpi: u32) -> bool {
    (w * 96 - 396 * dpi as i32).abs() <= 2 * 96
}
fn put(h: HWND, x: i32, y: i32) {
    let _ = unsafe { SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
}
/// Windows gives a banner its place again each time, so nothing has to be put back when we end, however that happens.
/// Returns whether one has just been put away.
fn put_away(h: HWND) -> bool {
    let mut r = RECT::default();
    let mut b = BANNER.lock().unwrap();
    if b.1 == id(h) || cloaked(h) || unsafe { GetWindowRect(h, &mut r) }.is_err() || r.top >= BELOW {
        return false;
    }
    put(h, r.left, BELOW);
    b.0.replace((id(h), r.left, r.top)).is_none()
}
/// Bring back the banner that was just put away. `false` if there is none.
pub fn let_banner() -> bool {
    let mut b = BANNER.lock().unwrap();
    let Some((h, x, y)) = b.0.take().filter(|b| !cloaked(hwnd(b.0))) else { return false };
    b.1 = h;
    put(hwnd(h), x, y);
    true
}

/// Report `Change::Moved` as well.
pub static FOLLOW: AtomicBool = AtomicBool::new(false);
/// While a window is dragged it moves with every step of the mouse; this often is enough.
const MOVES: Duration = Duration::from_millis(50);

thread_local! {
    static POST: RefCell<Option<Post<Change>>> = const { RefCell::new(None) };
    static FOLLOWED: Cell<Option<HWINEVENTHOOK>> = const { Cell::new(None) };
    /// Listens to the thread of the banner that is there.
    static BANNERS: Cell<Option<HWINEVENTHOOK>> = const { Cell::new(None) };
    static MOVED: Cell<Option<Instant>> = const { Cell::new(None) };
    static SHOWN: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Watch for what the shell hook does not report. Runs on its own thread; costs nothing while nothing happens.
pub fn watch(post: Post<Change>) {
    unsafe extern "system" fn hook(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
        if obj != OBJID_WINDOW.0 || child != 0 || h.is_invalid() {
            return;
        }
        let what = match ev {
            EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED if (NO_BANNERS.load(Relaxed) || BANNERS.get().is_some()) && is_banner(h) => return banner(h, ev == EVENT_OBJECT_UNCLOAKED),
            EVENT_SYSTEM_FOREGROUND => {
                follow(h);
                Change::Foreground
            }
            // It may be on another screen now, which changes the list.
            EVENT_SYSTEM_MOVESIZEEND => Change::List,
            EVENT_OBJECT_LOCATIONCHANGE => {
                let now = Instant::now();
                if unsafe { GetAncestor(h, GA_ROOT) } != h || MOVED.get().is_some_and(|t| now - t < MOVES) {
                    return;
                }
                MOVED.set(Some(now));
                Change::Moved
            }
            EVENT_OBJECT_SHOW => {
                match class(h).as_str() {
                    "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" => {}
                    ISLAND if is_bubble(h) => return tell(Change::Bubble(id(h))),
                    _ => return,
                }
                // Explorer may show it as often as we hide it. Whoever hears of it looks again a little later.
                let now = Instant::now();
                if SHOWN.get().is_some_and(|t| now - t < MOVES) {
                    return;
                }
                SHOWN.set(Some(now));
                // Here already: the interface may be busy with the same change of windows.
                crate::taskbar::cover();
                Change::Taskbar
            }
            _ => Change::List,
        };
        tell(what);
    }
    fn tell(what: Change) {
        POST.with_borrow(|p| {
            if let Some(p) = p {
                p(what)
            }
        });
    }
    /// It gets its place, and another for each that joins it, after it is there.
    unsafe extern "system" fn moved(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
        if obj == OBJID_WINDOW.0 && child == 0 && NO_BANNERS.load(Relaxed) && is_banner(h) && put_away(h) {
            tell(Change::Banner);
        }
    }
    fn banner(h: HWND, there: bool) {
        if let Some(old) = BANNERS.take() {
            let _ = unsafe { UnhookWinEvent(old) };
        }
        if !there || !NO_BANNERS.load(Relaxed) {
            *BANNER.lock().unwrap() = (None, 0);
            return;
        }
        let e = EVENT_OBJECT_LOCATIONCHANGE;
        BANNERS.set(Some(unsafe { SetWinEventHook(e, e, None, Some(moved), 0, GetWindowThreadProcessId(h, None), WINEVENT_OUTOFCONTEXT) }));
        if put_away(h) {
            tell(Change::Banner);
        }
    }
    /// Places are reported for everything that moves, the pointer included, so listen to one thread only.
    fn follow(h: HWND) {
        unsafe {
            if let Some(old) = FOLLOWED.take() {
                let _ = UnhookWinEvent(old);
            }
            if FOLLOW.load(Relaxed) {
                let thread = GetWindowThreadProcessId(h, None);
                if thread != 0 {
                    let e = EVENT_OBJECT_LOCATIONCHANGE;
                    FOLLOWED.set(Some(SetWinEventHook(e, e, None, Some(hook), 0, thread, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)));
                }
            }
        }
    }
    crate::util::thread("windows", move || unsafe {
        POST.set(Some(post));
        for (a, b) in [
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
        ] {
            SetWinEventHook(a, b, None, Some(hook), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        }
        follow(GetForegroundWindow());
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
}

/// A readable name for a program without one: its file description, else the file name.
pub fn describe(exe: &str) -> String {
    says(exe, "FileDescription").unwrap_or_else(|| file_stem(exe))
}
/// What a program says about itself in its file: `ProductName`, `ProductVersion` and so on.
pub fn says(exe: &str, what: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::*;
    unsafe {
        let p = HSTRING::from(exe);
        let n = GetFileVersionInfoSizeW(&p, None);
        if n == 0 {
            return None;
        }
        let mut b = vec![0u8; n as usize];
        GetFileVersionInfoW(&p, None, n, b.as_mut_ptr() as _).ok()?;
        let (mut q, mut len) = (std::ptr::null_mut(), 0u32);
        if !VerQueryValueW(b.as_ptr() as _, w!(r"\VarFileInfo\Translation"), &mut q, &mut len).as_bool() || len < 4 {
            return None;
        }
        let t = std::slice::from_raw_parts(q as *const u16, 2);
        let key = HSTRING::from(format!(r"\StringFileInfo\{:04x}{:04x}\{what}", t[0], t[1]));
        if !VerQueryValueW(b.as_ptr() as _, &key, &mut q, &mut len).as_bool() || len < 2 {
            return None;
        }
        let s = text(std::slice::from_raw_parts(q as *const u16, len as usize));
        (!s.trim().is_empty()).then(|| s.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_banner_is_wider_than_the_notification_centre() {
        // As measured at 175 %.
        assert!(banner_wide(693, 168) && !banner_wide(630, 168) && !banner_wide(1, 168));
        assert!(banner_wide(396, 96) && banner_wide(495, 120) && !banner_wide(360, 96));
    }
    #[test]
    fn the_next_screen_goes_round() {
        let at = |id: isize, x: i32| crate::util::Monitor { id, name: String::new(), x, y: 0, w: 1920, h: 1080, scale: 1.0, primary: x == 0 };
        // The one on the left was plugged in last.
        let all = [at(1, 0), at(2, 1920), at(3, -1920)];
        let to = |from, right| beside(&all, from, right).map(|m| m.id);
        assert_eq!([to(3, true), to(1, true), to(2, true)], [Some(1), Some(2), Some(3)]);
        assert_eq!([to(3, false), to(1, false), to(9, false)], [Some(2), Some(3), None]);
        assert_eq!(beside(&all[..1], 1, true), None, "nowhere to go");
    }
    #[test]
    fn a_window_shows_the_icon_it_was_given() {
        unsafe {
            let w = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("icon"), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap();
            assert!(icon(id(w)).is_none());
            let i = LoadIconW(None, IDI_WARNING).unwrap();
            SendMessageW(w, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(i.0 as isize)));
            assert!(icon(id(w)).is_some_and(|p| p.w > 0 && p.bgra.iter().any(|b| *b != 0)));
            DestroyWindow(w).unwrap();
            assert!(icon(id(w)).is_none(), "gone");
        }
    }
    #[test]
    fn a_window_left_out_says_why() {
        unsafe {
            let window = |ex| CreateWindowExW(ex, w!("STATIC"), w!("aside"), WS_POPUP | WS_VISIBLE, -9000, -9000, 10, 10, None, None, None, None).unwrap();
            let mark = w!("ITaskList_Deleted");
            let plain = window(WS_EX_NOACTIVATE | WS_EX_APPWINDOW);
            assert_eq!(on_taskbar(plain, || false), Some(None));
            SetPropW(plain, mark, Some(HANDLE(1 as _))).unwrap();
            assert_eq!(on_taskbar(plain, || false), Some(Some(Aside::Asked)));
            RemovePropW(plain, mark).unwrap();
            assert_eq!(on_taskbar(plain, || false), Some(None));
            let glass = window(WS_EX_APPWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT);
            assert_eq!(on_taskbar(glass, || false), Some(Some(Aside::ClickThrough)));
            let tool = window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
            SetPropW(tool, mark, Some(HANDLE(1 as _))).unwrap();
            assert_eq!(on_taskbar(tool, || false), None, "a helper, and nobody is asked about it");
            RemovePropW(tool, mark).unwrap();
            for w in [plain, glass, tool] {
                DestroyWindow(w).unwrap();
            }
        }
    }
    #[test]
    fn a_program_windows_never_saw_as_a_game_is_not_listed() {
        assert!(!listed_game(""));
        assert!(!listed_game(r"c:\windows\explorer.exe"));
    }
    #[test]
    #[ignore = "needs a computer that has played something"]
    fn games_windows_has_seen_are_listed() {
        let list = r"System\GameConfigStore\Children";
        let all: Vec<_> = reg_keys(HKEY_CURRENT_USER, list).iter().filter_map(|k| reg_text(HKEY_CURRENT_USER, &format!("{list}\\{k}"), "MatchedExeFullPath")).collect();
        assert!(!all.is_empty());
        for p in all {
            assert!(listed_game(&p.to_lowercase()), "{p}");
        }
    }
    #[test]
    fn borderless_maximised_windows_are_not_full_screen() {
        let screen = RECT { left: 0, top: 0, right: 2560, bottom: 1600 };
        let over = RECT { left: -7, top: -7, right: 2567, bottom: 1607 };
        assert!(is_fullscreen_window("Chrome_WidgetWin_1", WS_POPUP, false, screen, screen, || false));
        assert!(is_fullscreen_window("UnityWndClass", WINDOW_STYLE(0), false, screen, screen, || false));
        assert!(is_fullscreen_window("Chrome_WidgetWin_1", WS_MAXIMIZE | WS_SYSMENU, true, screen, screen, || false), "a video in a browser that was maximised");
        assert!(!is_fullscreen_window("Chrome_WidgetWin_1", WS_CAPTION | WS_THICKFRAME | WS_MAXIMIZE, true, over, screen, || false));
        assert!(!is_fullscreen_window("Chrome_WidgetWin_1", WS_POPUP | WS_THICKFRAME | WS_MAXIMIZE, true, screen, screen, || false));
        assert!(!is_fullscreen_window("Chrome_WidgetWin_1", WS_THICKFRAME, false, screen, screen, || false));
        assert!(!is_fullscreen_window("IslandWindow", WS_POPUP, false, screen, screen, || false));
        assert!(!is_fullscreen_window("Windows.UI.Core.CoreWindow", WS_POPUP, false, screen, screen, || false));
    }
    #[test]
    fn a_game_that_keeps_its_frame_is_full_screen_when_windows_says_so() {
        let screen = RECT { left: 0, top: 0, right: 2304, bottom: 1440 };
        let part = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        for (style, zoomed) in [(WS_CAPTION | WS_THICKFRAME, false), (WS_CAPTION | WS_MAXIMIZE, true), (WS_POPUP | WS_THICKFRAME | WS_MAXIMIZE, true)] {
            assert!(is_fullscreen_window("UnityWndClass", style, zoomed, screen, screen, || true));
            assert!(!is_fullscreen_window("UnityWndClass", style, zoomed, screen, screen, || false));
            assert!(!is_fullscreen_window("UnityWndClass", style, zoomed, part, screen, || true), "a window next to the game");
        }
        assert!(!is_fullscreen_window("WorkerW", WS_POPUP, false, screen, screen, || true), "the desktop");
    }
    #[test]
    fn a_bubble_is_small() {
        let screen = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(bubble_size(RECT { left: 2734, top: 960, right: 3026, bottom: 1037 }, screen));
        assert!(!bubble_size(screen, screen), "Task View");
        assert!(!bubble_size(RECT { left: 2200, top: 300, right: 3500, bottom: 700 }, screen), "Alt+Tab");
        assert!(!bubble_size(RECT::default(), screen));
    }
    #[test]
    fn what_lies_over_the_bar_does_not_move_it() {
        let make = |ex| id(unsafe { CreateWindowExW(ex, w!("STATIC"), None, WS_POPUP, 0, 0, 10, 10, None, None, None, None) }.unwrap());
        let bar = make(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
        let (shot, low) = (make(WS_EX_TOPMOST | WS_EX_TOOLWINDOW), make(WS_EX_TOOLWINDOW));
        assert!(lies_over(shot, bar));
        assert!(!lies_over(bar, shot), "the bar would be seen in front of it");
        assert!(!lies_over(low, bar), "not above it by itself");
        for h in [bar, shot, low] {
            let _ = unsafe { DestroyWindow(hwnd(h)) };
        }
    }
    #[test]
    fn one_program_scales_games() {
        assert!(is_scaler(r"C:\SteamLibrary\steamapps\common\Lossless Scaling\LosslessScaling.exe") && is_scaler(r"d:\losslessscaling.exe"));
        for other in [r"C:\Discord\Discord.exe", r"C:\Games\FakeLosslessScaling.exe", ""] {
            assert!(!is_scaler(other), "{other}");
        }
    }
    #[test]
    fn click_through_and_overlay_styles() {
        assert!(click_through(WS_EX_TRANSPARENT | WS_EX_LAYERED));
        assert!(click_through(WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST));
        assert!(!click_through(WS_EX_TRANSPARENT));
        assert!(!click_through(WS_EX_LAYERED));
        assert!(!click_through(WINDOW_EX_STYLE(0)));
        assert!(overlay_style(WS_EX_TRANSPARENT | WS_EX_LAYERED));
        assert!(overlay_style(WS_EX_NOACTIVATE));
        assert!(overlay_style(WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TOPMOST));
        assert!(!overlay_style(WS_EX_TOOLWINDOW | WS_EX_TOPMOST), "some players show a film in one");
        assert!(!overlay_style(WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_APPWINDOW));
        assert!(!overlay_style(WS_EX_TOPMOST));
    }
    #[test]
    fn shell_overlay_identifies_windows_start_and_excludes_desktop_and_apps() {
        // Notifications are no Start, nor is a folder.
        assert!(is_start_host(r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\searchhost.exe"));
        assert!(!is_start_host(r"C:\Windows\SystemApps\ShellExperienceHost_cw5n1h2txyewy\ShellExperienceHost.exe") && !is_start_host(r"C:\Windows\explorer.exe"));
        assert!(is_shell_overlay("Windows.UI.Core.CoreWindow", r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"));
        assert!(is_shell_overlay("Windows.UI.Core.CoreWindow", r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\SearchHost.exe"));
        assert!(is_shell_overlay("Windows.UI.Core.CoreWindow", r"C:\Windows\SystemApps\ShellExperienceHost_cw5n1h2txyewy\ShellExperienceHost.exe"));
        assert!(is_shell_overlay("MultitaskingViewFrame", r"C:\Windows\explorer.exe"));
        assert!(is_shell_overlay("XamlExplorerHostIslandWindow", r"C:\Windows\explorer.exe"));
        assert!(!is_shell_overlay("Progman", r"C:\Windows\explorer.exe"));
        assert!(!is_shell_overlay("WorkerW", r"C:\Windows\explorer.exe"));
        assert!(!is_shell_overlay("CabinetWClass", r"C:\Windows\explorer.exe"));
        assert!(!is_shell_overlay("Chrome_WidgetWin_1", r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
        assert!(!is_shell_overlay("GLFW30", r"C:\Program Files\Java\bin\javaw.exe"));
    }
}
