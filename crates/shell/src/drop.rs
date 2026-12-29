//! Things dragged onto the bar from other programs.
use crate::win::{push, Ev};
use smooth_platform::util::hwnd;
use smooth_platform::{apps, clipboard};
use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering::Relaxed;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;

/// What is being dragged, as far as it matters to us.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Load {
    Files,
    /// Files that start something.
    Programs,
    Text,
    /// Nothing that can be kept, but it may be on its way to a window.
    Other,
}

/// Which sign stands before the words.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    Copy,
    Link,
    Move,
}
/// What letting go would do, for the words next to the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub does: Does,
    pub text: String,
}
thread_local!(static HINT: RefCell<Option<Hint>> = const { RefCell::new(None) });
/// Shown from the next step of the pointer on.
pub fn hint(h: Option<Hint>) {
    HINT.set(h);
}

#[implement(IDropTarget)]
struct Target {
    win: isize,
    load: Cell<Load>,
    /// Draws the dragged picture under the pointer, as Explorer does.
    helper: Option<IDropTargetHelper>,
    /// What is over the window, and what was said about it.
    data: RefCell<Option<IDataObject>>,
    said: RefCell<Option<Hint>>,
}

fn format(cf: CLIPBOARD_FORMAT) -> FORMATETC {
    FORMATETC { cfFormat: cf.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}
fn files(d: &IDataObject) -> Vec<String> {
    unsafe {
        let Ok(mut m) = d.GetData(&format(CF_HDROP)) else { return vec![] };
        let v = if m.tymed == TYMED_HGLOBAL.0 as u32 { clipboard::dropped(HDROP(m.u.hGlobal.0)) } else { vec![] };
        ReleaseStgMedium(&mut m);
        v
    }
}
fn text(d: &IDataObject) -> Option<String> {
    unsafe {
        let mut m = d.GetData(&format(CF_UNICODETEXT)).ok()?;
        let s = if m.tymed == TYMED_HGLOBAL.0 as u32 { clipboard::text_in(m.u.hGlobal) } else { None };
        ReleaseStgMedium(&mut m);
        s
    }
}
fn load(d: &IDataObject) -> Load {
    let has = |f| unsafe { d.QueryGetData(&format(f)) }.is_ok();
    if crate::take::OURS.load(Relaxed) {
        Load::Other
    } else if has(CF_HDROP) {
        let f = files(d);
        if !f.is_empty() && f.iter().all(|f| apps::starts_something(f)) {
            Load::Programs
        } else {
            Load::Files
        }
    } else if has(CF_UNICODETEXT) {
        Load::Text
    } else {
        Load::Other
    }
}
/// Write the words next to the pointer. Programs that show none take no notice.
fn describe(d: &IDataObject, h: Option<&Hint>) {
    let mut say = DROPDESCRIPTION { r#type: DROPIMAGE_INVALID, ..Default::default() };
    if let Some(h) = h {
        say.r#type = match h.does {
            Does::Copy => DROPIMAGE_COPY,
            Does::Link => DROPIMAGE_LINK,
            Does::Move => DROPIMAGE_MOVE,
        };
        let mut words = [0u16; 260];
        // A sign of its own there means whatever is filled in.
        let text = h.text.replace('%', "%%");
        words.iter_mut().take(259).zip(text.encode_utf16()).for_each(|(to, c)| *to = c);
        say.szMessage = words;
    }
    unsafe {
        let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPDESCRIPTION>()) else { return };
        let p = GlobalLock(g) as *mut DROPDESCRIPTION;
        if !p.is_null() {
            p.write_unaligned(say);
            let _ = GlobalUnlock(g);
        }
        let kind = format(CLIPBOARD_FORMAT(RegisterClipboardFormatW(CFSTR_DROPDESCRIPTION) as u16));
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: g }, ..Default::default() };
        // It belongs to the object from here on, unless that refuses.
        if p.is_null() || d.SetData(&kind, &medium, true).is_err() {
            let _ = GlobalFree(Some(g));
        }
    }
}

impl Target {
    fn effect(&self) -> DROPEFFECT {
        if self.load.get() == Load::Other {
            DROPEFFECT_NONE
        } else {
            DROPEFFECT_COPY
        }
    }
    fn say(&self, h: Option<Hint>) {
        if let (Some(d), true) = (&*self.data.borrow(), *self.said.borrow() != h) {
            describe(d, h.as_ref());
            *self.said.borrow_mut() = h;
        }
    }
    fn over(&self, pt: &POINTL) {
        push(Ev::Drag(self.win, self.load.get(), Some((pt.x, pt.y))));
    }
}
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        self.load.set(d.as_ref().map_or(Load::Other, load));
        self.data.replace(d.as_ref().cloned());
        self.said.take();
        hint(None);
        unsafe {
            *out = self.effect();
            if let (Some(h), Some(d)) = (&self.helper, d.as_ref()) {
                let _ = h.DragEnter(hwnd(self.win), d, &POINT { x: pt.x, y: pt.y }, self.effect());
            }
        }
        self.over(pt);
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        self.say(HINT.with_borrow(|h| h.clone()));
        unsafe {
            *out = self.effect();
            if let Some(h) = &self.helper {
                let _ = h.DragOver(&POINT { x: pt.x, y: pt.y }, self.effect());
            }
        }
        self.over(pt);
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        // The next window has words of its own, or none.
        self.say(None);
        self.data.take();
        if let Some(h) = &self.helper {
            unsafe {
                let _ = h.DragLeave();
            }
        }
        push(Ev::Drag(self.win, self.load.get(), None));
        Ok(())
    }
    fn Drop(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        unsafe { *out = self.effect() };
        self.say(None);
        self.data.take();
        if let Some(d) = d.as_ref() {
            if let Some(h) = &self.helper {
                unsafe {
                    let _ = h.Drop(d, &POINT { x: pt.x, y: pt.y }, self.effect());
                }
            }
            let f = files(d);
            let t = if f.is_empty() { text(d) } else { None };
            push(Ev::Drop(self.win, self.load.get(), (pt.x, pt.y), f, t));
        }
        Ok(())
    }
}

/// Let things be dropped on a window.
pub fn accept(win: isize) {
    unsafe {
        let helper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok();
        let t: IDropTarget = Target { win, load: Cell::new(Load::Other), helper, data: Default::default(), said: Default::default() }.into();
        let _ = RegisterDragDrop(hwnd(win), &t);
    }
}
pub fn refuse(win: isize) {
    unsafe {
        let _ = RevokeDragDrop(hwnd(win));
    }
}
