//! A small vocabulary for drawing interface: rounded boxes, text, icons, rings, charts.
//! All coordinates are device-independent pixels.
use crate::gfx::Gfx;
use smooth_shapes::color::{rgb, Color};
use smooth_shapes::{rect, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use windows::core::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

const ICONS: &str = "Segoe Fluent Icons";
const ICONS_FALLBACK: &str = "Segoe MDL2 Assets";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub align: Align,
    pub color: Color,
    /// Break into lines instead of ending with an ellipsis.
    pub wrap: bool,
}

type Key = (u32, u16, Align, bool, bool);

/// Cached single-line layout for O(1) hit-testing, caret positioning, and editing draw.
struct LineCache {
    key: (String, u32, u16),
    layout: IDWriteTextLayout,
    width: f32,
    height: f32,
}

/// Cached wrapped paragraph layout so measure + draw share one DirectWrite layout.
struct WrappedCache {
    key: (String, u32, u16, u32),
    layout: IDWriteTextLayout,
    width: f32,
    height: f32,
}

const LINE_CACHE_CAP: usize = 8;
const WRAPPED_CACHE_CAP: usize = 16;

/// Fonts; the same for every device.
pub struct Shared {
    dwrite: IDWriteFactory,
    formats: RefCell<HashMap<Key, IDWriteTextFormat>>,
    edit_formats: RefCell<HashMap<(u32, u16), IDWriteTextFormat>>,
    family: RefCell<(HSTRING, HSTRING)>,
    /// The language of the texts. It decides which typeface stands in for signs that the chosen one does not have.
    locale: RefCell<HSTRING>,
    round: ID2D1StrokeStyle,
    /// Figures of equal width, so clocks and percentages do not wobble.
    tabular: IDWriteTypography,
    widths: RefCell<Widths>,
    lines: RefCell<Vec<LineCache>>,
    wrapped: RefCell<Vec<WrappedCache>>,
    /// Texts that did not fit where they were drawn, once somebody asked for them.
    cut: RefCell<Option<std::collections::BTreeSet<String>>>,
}

/// The size of a line of text, by its text, size and weight.
type Widths = HashMap<(String, u32, u16), (f32, f32)>;

impl Shared {
    pub(crate) fn new(factory: &ID2D1Factory1) -> Result<Self> {
        unsafe {
            let cap = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, miterLimit: 1.0, ..Default::default() };
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let tabular = dwrite.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
            Ok(Self {
                dwrite,
                tabular,
                widths: Default::default(),
                lines: Default::default(),
                wrapped: Default::default(),
                cut: Default::default(),
                formats: Default::default(),
                edit_formats: Default::default(),
                family: RefCell::new(("Segoe UI Variable Text".into(), "Segoe UI Variable Display".into())),
                locale: Default::default(),
                round: factory.cast::<ID2D1Factory>()?.CreateStrokeStyle(&cap, None)?,
            })
        }
    }
    /// Empty name: the system's own typeface.
    pub fn set_family(&self, name: &str) {
        let sys = name.is_empty() || !self.has_family(name);
        *self.family.borrow_mut() = if sys { ("Segoe UI Variable Text".into(), "Segoe UI Variable Display".into()) } else { (name.into(), name.into()) };
        self.formats.borrow_mut().clear();
        self.edit_formats.borrow_mut().clear();
        self.widths.borrow_mut().clear();
        self.lines.borrow_mut().clear();
        self.wrapped.borrow_mut().clear();
    }
    /// Texts that were drawn since the last call and had to be cut. Nothing is collected before the first one.
    pub fn cut(&self) -> Vec<String> {
        self.cut.replace(Some(Default::default())).into_iter().flatten().collect()
    }
    /// A tag such as `ja-JP`.
    pub fn set_locale(&self, tag: &str) {
        if *self.locale.borrow() != tag {
            *self.locale.borrow_mut() = tag.into();
            self.formats.borrow_mut().clear();
            self.edit_formats.borrow_mut().clear();
            self.widths.borrow_mut().clear();
            self.lines.borrow_mut().clear();
            self.wrapped.borrow_mut().clear();
        }
    }
    pub fn has_family(&self, name: &str) -> bool {
        unsafe {
            let mut c = None;
            let (mut i, mut ok) = (0, BOOL(0));
            self.dwrite.GetSystemFontCollection(&mut c, false).is_ok() && c.is_some_and(|c: IDWriteFontCollection| c.FindFamilyName(&HSTRING::from(name), &mut i, &mut ok).is_ok()) && ok.as_bool()
        }
    }
    fn format(&self, size: f32, weight: u16, align: Align, wrap: bool, icon: bool) -> Result<IDWriteTextFormat> {
        let key = ((size * 100.0) as u32, weight, align, wrap, icon);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        unsafe {
            let fam = self.family.borrow();
            let name = if icon {
                HSTRING::from(if self.has_family(ICONS) { ICONS } else { ICONS_FALLBACK })
            } else if size >= 18.0 {
                fam.1.clone()
            } else {
                fam.0.clone()
            };
            let f = self.dwrite.CreateTextFormat(&name, None, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, &*self.locale.borrow())?;
            f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            f.SetParagraphAlignment(if wrap { DWRITE_PARAGRAPH_ALIGNMENT_NEAR } else { DWRITE_PARAGRAPH_ALIGNMENT_CENTER })?;
            f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
            if !icon {
                let dots = self.dwrite.CreateEllipsisTrimmingSign(&f)?;
                f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &dots)?;
            }
            self.formats.borrow_mut().insert(key, f.clone());
            Ok(f)
        }
    }
    fn edit_format(&self, size: f32, weight: u16) -> Result<IDWriteTextFormat> {
        let key = ((size * 100.0) as u32, weight);
        if let Some(f) = self.edit_formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        unsafe {
            let fam = self.family.borrow();
            let name = if size >= 18.0 { fam.1.clone() } else { fam.0.clone() };
            let f = self.dwrite.CreateTextFormat(&name, None, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, &*self.locale.borrow())?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            self.edit_formats.borrow_mut().insert(key, f.clone());
            Ok(f)
        }
    }
    fn line_layout(&self, text: &str, size: f32, weight: u16) -> Result<(IDWriteTextLayout, f32, f32)> {
        let size_100 = (size * 100.0) as u32;
        {
            let mut cache = self.lines.borrow_mut();
            if let Some(pos) = cache.iter().position(|e| e.key.1 == size_100 && e.key.2 == weight && e.key.0 == text) {
                let entry = cache.remove(pos);
                let out = (entry.layout.clone(), entry.width, entry.height);
                cache.push(entry);
                return Ok(out);
            }
        }
        unsafe {
            let f = self.edit_format(size, weight)?;
            let utf: Vec<u16> = text.encode_utf16().collect();
            let l = self.dwrite.CreateTextLayout(&utf, &f, 1e5, 1e5)?;
            l.SetTypography(&self.tabular, DWRITE_TEXT_RANGE { startPosition: 0, length: utf.len() as u32 })?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            let (w, h) = (m.widthIncludingTrailingWhitespace, m.height);
            let mut cache = self.lines.borrow_mut();
            if cache.len() >= LINE_CACHE_CAP {
                cache.remove(0);
            }
            cache.push(LineCache { key: (text.to_string(), size_100, weight), layout: l.clone(), width: w, height: h });
            Ok((l, w, h))
        }
    }
    fn wrapped_layout(&self, text: &str, size: f32, weight: u16, wrap: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        let size_100 = (size * 100.0) as u32;
        let wrap_100 = (wrap * 100.0).round() as u32;
        {
            let mut cache = self.wrapped.borrow_mut();
            if let Some(pos) = cache.iter().position(|e| e.key.1 == size_100 && e.key.2 == weight && e.key.3 == wrap_100 && e.key.0 == text) {
                let entry = cache.remove(pos);
                let out = (entry.layout.clone(), entry.width, entry.height);
                cache.push(entry);
                return Ok(out);
            }
        }
        unsafe {
            let f = self.format(size, weight, Align::Left, true, false)?;
            let utf: Vec<u16> = text.encode_utf16().collect();
            let l = self.dwrite.CreateTextLayout(&utf, &f, wrap, 1e5)?;
            l.SetTypography(&self.tabular, DWRITE_TEXT_RANGE { startPosition: 0, length: utf.len() as u32 })?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            let (w, h) = (m.widthIncludingTrailingWhitespace, m.height);
            let mut cache = self.wrapped.borrow_mut();
            if cache.len() >= WRAPPED_CACHE_CAP {
                cache.remove(0);
            }
            cache.push(WrappedCache { key: (text.to_string(), size_100, weight, wrap_100), layout: l.clone(), width: w, height: h });
            Ok((l, w, h))
        }
    }
    fn layout(&self, text: &str, size: f32, weight: u16, wrap: Option<f32>) -> Result<IDWriteTextLayout> {
        unsafe {
            let f = self.format(size, weight, Align::Left, wrap.is_some(), false)?;
            let l = self.dwrite.CreateTextLayout(&text.encode_utf16().collect::<Vec<_>>(), &f, wrap.unwrap_or(1e5), 1e5)?;
            l.SetTypography(&self.tabular, DWRITE_TEXT_RANGE { startPosition: 0, length: u32::MAX })?;
            Ok(l)
        }
    }
    /// Width and height of one line, or of a wrapped paragraph.
    pub fn measure(&self, text: &str, size: f32, weight: u16, wrap: Option<f32>) -> (f32, f32) {
        if let Some(w) = wrap {
            return self.wrapped_layout(text, size, weight, w).map_or((0.0, 0.0), |(_, w, h)| (w, h));
        }
        let key = (text.to_string(), (size * 100.0) as u32, weight);
        if let Some(m) = self.widths.borrow().get(&key) {
            return *m;
        }
        let mut m = DWRITE_TEXT_METRICS::default();
        let Ok(()) = self.layout(text, size, weight, None).and_then(|l| unsafe { l.GetMetrics(&mut m) }) else { return (0.0, 0.0) };
        let out = (m.widthIncludingTrailingWhitespace, m.height);
        let mut w = self.widths.borrow_mut();
        if w.len() > 2000 {
            w.clear();
        }
        w.insert(key, out);
        out
    }
    /// Horizontal caret offset in DIPs for character index `char_pos` on a single cached line.
    pub fn x_at(&self, text: &str, size: f32, weight: u16, char_pos: usize) -> f32 {
        if text.is_empty() || char_pos == 0 {
            return 0.0;
        }
        let Ok((l, width, _)) = self.line_layout(text, size, weight) else { return 0.0 };
        let mut u16_pos = 0usize;
        let mut chars = 0usize;
        for ch in text.chars() {
            if chars == char_pos {
                break;
            }
            u16_pos += ch.len_utf16();
            chars += 1;
        }
        if chars < char_pos || text.chars().nth(char_pos).is_none() {
            return width;
        }
        unsafe {
            let (mut px, mut py, mut m) = (0.0f32, 0.0f32, DWRITE_HIT_TEST_METRICS::default());
            if l.HitTestTextPosition(u16_pos as u32, false, &mut px, &mut py, &mut m).is_ok() {
                px
            } else {
                width
            }
        }
    }
    /// Which character is at `x`.
    pub fn char_at(&self, text: &str, size: f32, weight: u16, x: f32) -> usize {
        unsafe {
            let (mut trail, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
            let Ok((l, _, _)) = self.line_layout(text, size, weight) else { return 0 };
            if l.HitTestPoint(x, 1.0, &mut trail, &mut inside, &mut m).is_err() {
                return 0;
            }
            let u16s = m.textPosition as usize + if trail.as_bool() { m.length as usize } else { 0 };
            let mut n = 0;
            text.chars()
                .take_while(|c| {
                    n += c.len_utf16();
                    n <= u16s
                })
                .count()
        }
    }
}

/// An image in main memory; uploaded once per device.
pub struct Bitmap {
    pub w: u32,
    pub h: u32,
    /// Premultiplied BGRA.
    pub bgra: Vec<u8>,
    gpu: RefCell<Option<(u64, ID2D1Bitmap1)>>,
}

impl Bitmap {
    pub fn new(w: u32, h: u32, bgra: Vec<u8>) -> Rc<Bitmap> {
        assert_eq!(bgra.len(), (w * h * 4) as usize);
        Rc::new(Bitmap { w, h, bgra, gpu: RefCell::new(None) })
    }
}

pub struct Painter<'a> {
    dc: &'a ID2D1DeviceContext,
    gfx: &'a Gfx,
    base: Matrix3x2,
    pub scale: f32,
    pub size: (f32, f32),
    /// What can be seen of the area; anything outside is not worth drawing.
    seen: Rect,
    clips: Vec<Rect>,
}

fn c(v: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: v.r, g: v.g, b: v.b, a: v.a }
}
fn r(v: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: v.x, top: v.y, right: v.right(), bottom: v.bottom() }
}
fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

impl<'a> Painter<'a> {
    pub(crate) fn new(dc: &'a ID2D1DeviceContext, gfx: &'a Gfx, base: Matrix3x2, scale: f32, size: (f32, f32)) -> Self {
        Self::with_seen(dc, gfx, base, scale, size, rect(0.0, 0.0, size.0, size.1))
    }
    pub(crate) fn with_seen(dc: &'a ID2D1DeviceContext, gfx: &'a Gfx, base: Matrix3x2, scale: f32, size: (f32, f32), seen: Rect) -> Self {
        unsafe {
            dc.SetTransform(&base);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        Self { dc, gfx, base, scale, size, seen, clips: vec![] }
    }
    pub fn shared(&self) -> &'a Shared {
        &self.gfx.shared
    }
    pub fn area(&self) -> Rect {
        rect(0.0, 0.0, self.size.0, self.size.1)
    }
    /// Whether any of `a` shows.
    pub fn sees(&self, a: Rect) -> bool {
        a.x < self.seen.right() && a.right() > self.seen.x && a.y < self.seen.bottom() && a.bottom() > self.seen.y
    }
    fn brush(&self, col: Color) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.dc.CreateSolidColorBrush(&c(col), None).ok() }
    }
    fn gradient(&self, stops: &[(f32, Color)], a: (f32, f32), b: (f32, f32)) -> Option<ID2D1LinearGradientBrush> {
        unsafe {
            let s: Vec<_> = stops.iter().map(|s| D2D1_GRADIENT_STOP { position: s.0, color: c(s.1) }).collect();
            let col = self.dc.cast::<ID2D1RenderTarget>().ok()?.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
            self.dc.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(a.0, a.1), endPoint: v2(b.0, b.1) }, None, &col).ok()
        }
    }
    pub fn fill(&self, a: Rect, radius: f32, col: Color) {
        if col.a <= 0.0 || a.w <= 0.0 || a.h <= 0.0 || !self.sees(a) {
            return;
        }
        let q = radius.min(a.w / 2.0).min(a.h / 2.0);
        if let Some(b) = self.brush(col) {
            unsafe { self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r(a), radiusX: q, radiusY: q }, &b) }
        }
    }
    pub fn fill_gradient(&self, a: Rect, radius: f32, stops: &[(f32, Color)], horizontal: bool) {
        let q = radius.min(a.w / 2.0).min(a.h / 2.0);
        let end = if horizontal { (a.right(), a.y) } else { (a.x, a.bottom()) };
        if let Some(b) = self.gradient(stops, (a.x, a.y), end) {
            unsafe { self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r(a), radiusX: q, radiusY: q }, &b) }
        }
    }
    pub fn stroke(&self, a: Rect, radius: f32, width: f32, col: Color) {
        let a = a.inset(width / 2.0, width / 2.0);
        let q = (radius - width / 2.0).max(0.0).min(a.w / 2.0).min(a.h / 2.0);
        if let Some(b) = self.brush(col) {
            unsafe { self.dc.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r(a), radiusX: q, radiusY: q }, &b, width, None) }
        }
    }
    pub fn circle(&self, x: f32, y: f32, radius: f32, col: Color) {
        if let Some(b) = self.brush(col) {
            unsafe { self.dc.FillEllipse(&D2D1_ELLIPSE { point: v2(x, y), radiusX: radius, radiusY: radius }, &b) }
        }
    }
    fn path(&self, build: impl FnOnce(&ID2D1GeometrySink)) -> Option<ID2D1PathGeometry1> {
        unsafe {
            let g = self.gfx.factory.CreatePathGeometry().ok()?;
            let s = g.Open().ok()?;
            build(&s);
            s.Close().ok()?;
            Some(g)
        }
    }
    /// An arc from twelve o'clock, clockwise; `from` and `to` in 0..=1.
    #[allow(clippy::too_many_arguments)]
    pub fn arc(&self, x: f32, y: f32, radius: f32, width: f32, from: f32, to: f32, col: Color) {
        let len = (to - from).clamp(0.0, 1.0);
        if len <= 0.002 {
            return;
        }
        if len >= 0.999 {
            if let Some(b) = self.brush(col) {
                unsafe { self.dc.DrawEllipse(&D2D1_ELLIPSE { point: v2(x, y), radiusX: radius, radiusY: radius }, &b, width, None) }
            }
            return;
        }
        let at = |t: f32| {
            let (s, c) = (t * std::f32::consts::TAU).sin_cos();
            v2(x + radius * s, y - radius * c)
        };
        let g = self.path(|s| unsafe {
            s.BeginFigure(at(from), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: at(from + len),
                size: D2D_SIZE_F { width: radius, height: radius },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if len > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        });
        if let (Some(g), Some(b)) = (g, self.brush(col)) {
            unsafe { self.dc.DrawGeometry(&g, &b, width, &self.gfx.shared.round) }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn ring(&self, x: f32, y: f32, radius: f32, width: f32, value: f32, col: Color, track: Color) {
        self.arc(x, y, radius, width, 0.0, 1.0, track);
        self.arc(x, y, radius, width, 0.0, value.clamp(0.0, 1.0), col);
    }
    /// Crisp vector Google Gemini four-point sparkle logo filled with Gemini blue.
    pub fn gemini_logo(&self, a: Rect) {
        if a.w <= 0.0 || a.h <= 0.0 || !self.sees(a) {
            return;
        }
        let side = a.w.min(a.h) * 0.92;
        let (cx, cy, r) = (a.cx(), a.cy(), side / 2.0);
        let k = r * 0.4477;
        let g = self.path(|s| unsafe {
            s.BeginFigure(v2(cx, cy - r), D2D1_FIGURE_BEGIN_FILLED);
            s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx, cy - k), point2: v2(cx + k, cy), point3: v2(cx + r, cy) });
            s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx + k, cy), point2: v2(cx, cy + k), point3: v2(cx, cy + r) });
            s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx, cy + k), point2: v2(cx - k, cy), point3: v2(cx - r, cy) });
            s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx - k, cy), point2: v2(cx, cy - k), point3: v2(cx, cy - r) });
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        });
        let stops = [(0.0, rgb(0x1BA1E3)), (0.52, rgb(0x4285F4)), (1.0, rgb(0x6E7BF2))];
        if let (Some(g), Some(b)) = (g, self.gradient(&stops, (cx - r, cy - r), (cx + r, cy + r))) {
            unsafe { self.dc.FillGeometry(&g, &b, None) }
        }
    }
    /// Crisp vector Anthropic `A\` monogram inside a terracotta-orange rounded-square badge.
    pub fn anthropic_logo(&self, a: Rect) {
        if a.w <= 0.0 || a.h <= 0.0 || !self.sees(a) {
            return;
        }
        let side = a.w.min(a.h);
        let box_r = a.center(side, side);
        self.fill_gradient(box_r, side * 0.25, &[(0.0, rgb(0xE28462)), (1.0, rgb(0xCE6846))], false);
        let inner = box_r.inset(side * 0.14, side * 0.14);
        let p = |u: f32, v: f32| v2(inner.x + inner.w * u / 24.0, inner.y + inner.h * v / 24.0);
        let poly = |s: &ID2D1GeometrySink, pts: &[(f32, f32)]| unsafe {
            let Some(&(x0, y0)) = pts.first() else { return };
            s.BeginFigure(p(x0, y0), D2D1_FIGURE_BEGIN_FILLED);
            for &(u, v) in &pts[1..] {
                s.AddLine(p(u, v));
            }
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        };
        let g = self.path(|s| unsafe {
            s.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            // Outer `A` contour.
            poly(s, &[(7.3, 4.5), (10.2, 4.5), (16.0, 19.5), (13.0, 19.5), (11.8, 16.4), (5.7, 16.4), (4.5, 19.5), (1.5, 19.5)]);
            // Inner triangle counter of `A`.
            poly(s, &[(8.75, 8.2), (6.65, 13.7), (10.85, 13.7)]);
            // Parallel slanted right stroke `\`.
            poly(s, &[(13.8, 4.5), (16.7, 4.5), (22.5, 19.5), (19.6, 19.5)]);
        });
        if let (Some(g), Some(b)) = (g, self.brush(Color::WHITE)) {
            unsafe { self.dc.FillGeometry(&g, &b, None) }
        }
    }
    /// Monochrome four-point sparkle with a tiny companion star, for the prompt enhancer icon.
    pub fn sparkle(&self, a: Rect, col: Color) {
        if a.w <= 0.0 || a.h <= 0.0 || col.a <= 0.0 || !self.sees(a) {
            return;
        }
        let s = a.w.min(a.h) / 24.0;
        let ox = a.x + (a.w - 24.0 * s) * 0.5;
        let oy = a.y + (a.h - 24.0 * s) * 0.5;
        let p = |x: f32, y: f32| v2(ox + x * s, oy + y * s);
        let star = |sink: &ID2D1GeometrySink, cx: f32, cy: f32, r: f32| unsafe {
            let k = r * 0.24;
            sink.BeginFigure(p(cx, cy - r), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(cx + k, cy - k), point2: p(cx + k, cy - k), point3: p(cx + r, cy) });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(cx + k, cy + k), point2: p(cx + k, cy + k), point3: p(cx, cy + r) });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(cx - k, cy + k), point2: p(cx - k, cy + k), point3: p(cx - r, cy) });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(cx - k, cy - k), point2: p(cx - k, cy - k), point3: p(cx, cy - r) });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        };
        let g = self.path(|sink| {
            star(sink, 10.2, 13.0, 8.2);
            star(sink, 18.6, 5.8, 3.6);
        });
        if let (Some(g), Some(b)) = (g, self.brush(col)) {
            unsafe { self.dc.FillGeometry(&g, &b, None) }
        }
    }
    /// Tapered progress slice hugging the bottom of capsule `a` whose flat top edge meets the
    /// rising left and right corner arcs at two sharp points (no blunt rounded ends).
    #[allow(clippy::too_many_arguments)]
    pub fn capsule_bottom_bar(&self, a: Rect, inset: f32, thickness: f32, progress: f32, fill: Color, track: Color) {
        if a.w <= 0.0 || a.h <= 0.0 || !self.sees(a) {
            return;
        }
        let Some(s) = capsule_bottom_slice(a, inset, thickness) else { return };
        let g = self.path(|k| unsafe {
            k.BeginFigure(v2(s.x_left, s.y_top), D2D1_FIGURE_BEGIN_FILLED);
            k.AddArc(&D2D1_ARC_SEGMENT {
                point: v2(s.cx_l, s.y_bot),
                size: D2D_SIZE_F { width: s.rad, height: s.rad },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            if s.cx_r > s.cx_l {
                k.AddLine(v2(s.cx_r, s.y_bot));
            }
            k.AddArc(&D2D1_ARC_SEGMENT {
                point: v2(s.x_right, s.y_top),
                size: D2D_SIZE_F { width: s.rad, height: s.rad },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        });
        let Some(g) = g else { return };
        if track.a > 0.0 {
            if let Some(b) = self.brush(track) {
                unsafe { self.dc.FillGeometry(&g, &b, None) }
            }
        }
        let p = progress.clamp(0.0, 1.0);
        if p > 0.0 && fill.a > 0.0 {
            if let Some(b) = self.brush(fill) {
                if p < 0.999 {
                    let split_x = s.x_left + (s.x_right - s.x_left) * p;
                    let clip = rect(s.x_left - 1.0, s.y_top - 1.0, (split_x - s.x_left + 1.0).max(0.0), s.y_bot - s.y_top + 2.0);
                    unsafe {
                        self.dc.PushAxisAlignedClip(&r(clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                        self.dc.FillGeometry(&g, &b, None);
                        self.dc.PopAxisAlignedClip();
                    }
                } else {
                    unsafe { self.dc.FillGeometry(&g, &b, None) }
                }
            }
        }
    }
    /// A smooth line through `values` (0..=1, left to right), optionally with a soft fill below.
    pub fn chart(&self, a: Rect, values: &[f32], width: f32, col: Color, fill: bool) {
        if values.len() < 2 {
            return;
        }
        let step = a.w / (values.len() - 1) as f32;
        let p = |i: usize| (a.x + i as f32 * step, a.bottom() - values[i].clamp(0.0, 1.0) * a.h);
        let curve = |s: &ID2D1GeometrySink| unsafe {
            for i in 1..values.len() {
                let (p0, p1) = (p(i - 1), p(i));
                let mx = (p0.0 + p1.0) / 2.0;
                s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(mx, p0.1), point2: v2(mx, p1.1), point3: v2(p1.0, p1.1) });
            }
        };
        if fill {
            let g = self.path(|s| unsafe {
                s.BeginFigure(v2(a.x, a.bottom()), D2D1_FIGURE_BEGIN_FILLED);
                s.AddLine(v2(p(0).0, p(0).1));
                curve(s);
                s.AddLine(v2(a.right(), a.bottom()));
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
            });
            if let (Some(g), Some(b)) = (g, self.gradient(&[(0.0, col.alpha(col.a * 0.35)), (1.0, col.alpha(0.0))], (a.x, a.y), (a.x, a.bottom()))) {
                unsafe { self.dc.FillGeometry(&g, &b, None) }
            }
        }
        let g = self.path(|s| unsafe {
            s.BeginFigure(v2(p(0).0, p(0).1), D2D1_FIGURE_BEGIN_HOLLOW);
            curve(s);
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        });
        if let (Some(g), Some(b)) = (g, self.brush(col)) {
            unsafe { self.dc.DrawGeometry(&g, &b, width, &self.gfx.shared.round) }
        }
    }
    /// One line, vertically centred in `a`, ending with an ellipsis when it does not fit.
    pub fn text(&self, s: &str, a: Rect, t: TextStyle) {
        if let Some(cut) = self.gfx.shared.cut.borrow_mut().as_mut() {
            let (w, h) = self.gfx.shared.measure(s, t.size, t.weight, t.wrap.then_some(a.w));
            if a.w > 0.0 && if t.wrap { h > a.h + 0.5 } else { w > a.w + 0.5 } {
                cut.insert(s.to_string());
            }
        }
        if s.is_empty() || a.w <= 0.0 || !self.sees(a) {
            return;
        }
        let Some(b) = self.brush(t.color) else { return };
        unsafe {
            let sh = &self.gfx.shared;
            if t.wrap && t.align == Align::Left {
                if let Ok((l, _, h)) = sh.wrapped_layout(s, t.size, t.weight, a.w) {
                    if h <= a.h + 0.5 {
                        self.dc.DrawTextLayout(v2(a.x, a.y), &l, &b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT | D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        return;
                    }
                }
            }
            let Ok(f) = sh.format(t.size, t.weight, t.align, t.wrap, false) else { return };
            let utf: Vec<u16> = s.encode_utf16().collect();
            let Ok(l) = sh.dwrite.CreateTextLayout(&utf, &f, a.w, a.h) else { return };
            let _ = l.SetTypography(&sh.tabular, DWRITE_TEXT_RANGE { startPosition: 0, length: utf.len() as u32 });
            self.dc.DrawTextLayout(v2(a.x, a.y), &l, &b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT | D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }
    /// Draw a single-line text field using the cached layout (caller clips to `a`).
    pub fn edit_text(&self, s: &str, a: Rect, shift: f32, size: f32, weight: u16, color: Color) {
        if s.is_empty() || a.w <= 0.0 || !self.sees(a) {
            return;
        }
        let Some(b) = self.brush(color) else { return };
        let Ok((l, _, h)) = self.gfx.shared.line_layout(s, size, weight) else { return };
        unsafe {
            self.dc.DrawTextLayout(v2(a.x - shift, a.y + (a.h - h) * 0.5), &l, &b, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }
    pub fn measure(&self, s: &str, size: f32, weight: u16) -> f32 {
        self.gfx.shared.measure(s, size, weight, None).0
    }
    /// How high the text gets when it is broken into lines of this width.
    pub fn height(&self, s: &str, size: f32, weight: u16, w: f32) -> f32 {
        self.gfx.shared.measure(s, size, weight, Some(w)).1
    }
    /// A glyph from the system icon font, centred in `a`.
    pub fn icon(&self, glyph: char, a: Rect, size: f32, col: Color) {
        if !self.sees(a) {
            return;
        }
        let Some(b) = self.brush(col) else { return };
        unsafe {
            let Ok(f) = self.gfx.shared.format(size, 400, Align::Center, false, true) else { return };
            let mut buf = [0u16; 2];
            let grow = a.inset(-size, -size);
            self.dc.DrawText(glyph.encode_utf16(&mut buf), &f, &r(grow), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }
    fn upload(&self, b: &Bitmap) -> Option<ID2D1Bitmap1> {
        let gen = self.gfx.generation();
        if let Some((g, x)) = b.gpu.borrow().as_ref() {
            if *g == gen {
                return Some(x.clone());
            }
        }
        let made = unsafe {
            self.dc.CreateBitmap(
                D2D_SIZE_U { width: b.w, height: b.h },
                Some(b.bgra.as_ptr() as _),
                b.w * 4,
                &D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                },
            )
        }
        .ok()?;
        *b.gpu.borrow_mut() = Some((gen, made.clone()));
        Some(made)
    }
    /// The image covering `a` (cropped, never stretched), with rounded corners.
    pub fn image(&self, b: &Bitmap, a: Rect, radius: f32, opacity: f32) {
        if !self.sees(a) {
            return;
        }
        let Some(img) = self.upload(b) else { return };
        let k = (a.w / b.w as f32).max(a.h / b.h as f32);
        let (w, h) = (b.w as f32 * k, b.h as f32 * k);
        let m = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: a.cx() - w / 2.0, M32: a.cy() - h / 2.0 };
        unsafe {
            let props = D2D1_BITMAP_BRUSH_PROPERTIES1 { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC };
            let bp = D2D1_BRUSH_PROPERTIES { opacity, transform: m };
            if let Ok(br) = self.dc.CreateBitmapBrush(&img, Some(&props), Some(&bp)) {
                self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r(a), radiusX: radius, radiusY: radius }, &br);
            }
        }
    }
    /// The whole image inside `a`, keeping its shape.
    pub fn image_fit(&self, b: &Bitmap, a: Rect, opacity: f32) {
        if !self.sees(a) {
            return;
        }
        let Some(img) = self.upload(b) else { return };
        let k = (a.w / b.w as f32).min(a.h / b.h as f32);
        let to = r(a.center(b.w as f32 * k, b.h as f32 * k));
        unsafe { self.dc.DrawBitmap(&img, Some(&to), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) }
    }
    /// Draw inside `r` as if it were a painter of its own.
    pub fn inner(&mut self, r: Rect, draw: impl FnOnce(&mut Painter)) {
        let base = Matrix3x2 { M31: self.base.M31 + r.x * self.scale, M32: self.base.M32 + r.y * self.scale, ..self.base };
        let mut p = Painter::new(self.dc, self.gfx, base, self.scale, (r.w, r.h));
        // Things may stick out of `r`, so only the outer limits count.
        p.seen = self.seen.offset(-r.x, -r.y);
        draw(&mut p);
        drop(p);
        unsafe { self.dc.SetTransform(&self.base) }
    }
    pub fn clip(&mut self, a: Rect) {
        unsafe { self.dc.PushAxisAlignedClip(&r(a), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) }
        self.clips.push(self.seen);
        let s = self.seen;
        let (x, y) = (s.x.max(a.x), s.y.max(a.y));
        self.seen = rect(x, y, (s.right().min(a.right()) - x).max(0.0), (s.bottom().min(a.bottom()) - y).max(0.0));
    }
    pub fn unclip(&mut self) {
        if let Some(s) = self.clips.pop() {
            self.seen = s;
            unsafe { self.dc.PopAxisAlignedClip() }
        }
    }
    /// Black pixels of a rounded, blurred box: the shadow texture.
    pub(crate) fn raw(&self, w: u32, h: u32, bgra: &[u8]) {
        let b = Bitmap { w, h, bgra: bgra.to_vec(), gpu: RefCell::new(None) };
        if let Some(img) = self.upload(&b) {
            unsafe { self.dc.DrawBitmap(&img, Some(&r(rect(0.0, 0.0, w as f32 / self.scale, h as f32 / self.scale))), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None) }
        }
    }
}

impl Drop for Painter<'_> {
    fn drop(&mut self) {
        while !self.clips.is_empty() {
            self.unclip();
        }
    }
}

struct CapsuleBottomSlice {
    rad: f32,
    cx_l: f32,
    cx_r: f32,
    y_bot: f32,
    y_top: f32,
    x_left: f32,
    x_right: f32,
}

fn capsule_bottom_slice(a: Rect, inset: f32, thickness: f32) -> Option<CapsuleBottomSlice> {
    let cap = (a.h / 2.0).min(a.w / 2.0);
    let rad = cap - inset;
    if rad <= 1.0 || thickness <= 0.0 {
        return None;
    }
    let t = thickness.min(rad);
    let cy = a.y + cap;
    let y_bot = cy + rad;
    let y_top = y_bot - t;
    let dy = y_top - cy;
    let dx = (rad * rad - dy * dy).max(0.0).sqrt();
    let (cx_l, cx_r) = (a.x + cap, a.right() - cap);
    let (x_left, x_right) = (cx_l - dx, cx_r + dx);
    if x_right <= x_left {
        return None;
    }
    Some(CapsuleBottomSlice { rad, cx_l, cx_r, y_bot, y_top, x_left, x_right })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_bottom_slice_tips_lie_on_corner_circles() {
        let a = rect(0.0, 0.0, 220.0, 46.0);
        let (inset, thickness) = (0.75, 2.5);
        let s = capsule_bottom_slice(a, inset, thickness).unwrap();
        let cy = a.y + 23.0;

        let dl = (s.x_left - s.cx_l).hypot(s.y_top - cy);
        let dr = (s.x_right - s.cx_r).hypot(s.y_top - cy);
        assert!((dl - s.rad).abs() < 0.001);
        assert!((dr - s.rad).abs() < 0.001);
        assert!(((a.w - s.x_right) - s.x_left).abs() < 0.001);
        assert!(((s.y_bot - s.y_top) - thickness).abs() < 0.001);
        assert!(s.x_left < s.cx_l && s.x_right > s.cx_r);
    }

    #[test]
    fn capsule_bottom_slice_rejects_invalid_dimensions() {
        let a = rect(0.0, 0.0, 200.0, 46.0);
        assert!(capsule_bottom_slice(a, 0.75, 0.0).is_none());
        assert!(capsule_bottom_slice(a, 0.75, -1.0).is_none());
        assert!(capsule_bottom_slice(a, 23.0, 2.5).is_none());
    }

    #[test]
    fn x_at_matches_prefix_measure_across_scripts() {
        let sh = crate::gfx::Gfx::fonts().expect("DirectWrite fonts");
        let samples = ["Hello world!   ", "Été à Paris, façade & cœur", "zażółć gęślą jaźń", "日本語テスト文字列", "Prompt 🚀✨ done "];
        for s in samples {
            let total = s.chars().count();
            for i in 0..=total {
                let prefix: String = s.chars().take(i).collect();
                let got = sh.x_at(s, 13.0, 400, i);
                let want = sh.measure(&prefix, 13.0, 400, None).0;
                assert!((got - want).abs() < 0.5, "mismatch at char {i} of {s:?}: x_at={got} measure={want}");
            }
        }
    }

    #[test]
    fn cached_hit_test_and_wrapped_measure_scale_smoothly() {
        let sh = crate::gfx::Gfx::fonts().expect("DirectWrite fonts");
        let chunk = "Enhance this prompt for clarity, structure, and verifiable output. ";
        let long: String = chunk.repeat(30);
        assert!(long.chars().count() >= 1900);
        // Warm cache once (mirrors opening the panel).
        let _ = sh.x_at(&long, 13.0, 400, long.chars().count());
        let _ = sh.measure(&long, 13.0, 400, Some(396.0));
        let start = std::time::Instant::now();
        let mut last_idx = 0usize;
        for step in 0..200 {
            let target = (step * 9) % long.chars().count();
            let px = sh.x_at(&long, 13.0, 400, target);
            let idx = sh.char_at(&long, 13.0, 400, px + 0.1);
            let _ = sh.x_at(&long, 13.0, 400, idx);
            let _ = sh.x_at(&long, 13.0, 400, 0);
            let _ = sh.measure(&long, 13.0, 400, Some(396.0));
            last_idx = idx;
            assert!(idx.abs_diff(target) <= 1, "step {step}: target={target} px={px} got={idx}");
        }
        let elapsed = start.elapsed();
        eprintln!("200 cached drag-select iterations on {} chars: {:?} (last_idx={last_idx})", long.chars().count(), elapsed);
        assert!(elapsed.as_millis() < 500, "cached hit-test too slow: {elapsed:?}");
    }
}
