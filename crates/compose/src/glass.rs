//! A piece of glass: backdrop, tint, rim, shadow and content that all follow one shape.
//!
//! The shape is five numbers in one property set. Springs run on those numbers inside the
//! compositor, and everything else is an expression of them, so no part can lag behind another.
use crate::effect::Effect;
use crate::gfx::Gfx;
use smooth_motion::{Animated, Spring};
use smooth_shapes::color::{Color, Palette};
use smooth_shapes::{rect, Rect};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Foundation::{IReference, PropertyValue, TimeSpan};
use windows::Graphics::Effects::IGraphicsEffectSource;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

pub fn ui_color(c: Color) -> windows::UI::Color {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    windows::UI::Color { A: q(c.a), R: q(c.r), G: q(c.g), B: q(c.b) }
}
pub fn single(v: f32) -> Result<IReference<f32>> {
    PropertyValue::CreateSingle(v)?.cast()
}
pub fn span(d: Duration) -> TimeSpan {
    TimeSpan { Duration: (d.as_nanos() / 100) as i64 }
}

/// How the glass is made; shared by all pieces on one screen.
#[derive(Clone)]
pub enum Backdrop {
    /// What is behind the window, blurred live by the compositor.
    Live,
    /// The wallpaper, blurred once. Placed at the origin of the overlay.
    Wallpaper(CompositionBrush),
    Solid,
}

/// Optical finish of translucent glass surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Finish {
    #[default]
    Liquid,
    Crystal,
    Frosted,
    Classic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassLook {
    pub finish: Finish,
    /// Gaussian blur sigma in DIPs (scaled by monitor DPI in the compositor).
    pub blur: f32,
    /// Configured tint strength (`0.05..=0.95`), used to adapt shadow weight to glass clarity.
    pub tint: f32,
}

impl Default for GlassLook {
    fn default() -> Self {
        Self { finish: Finish::Liquid, blur: 18.0, tint: 0.62 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropParams {
    /// Opacity of the live/wallpaper backdrop visual (`0.0` = pure clear unblurred glass, `1.0` = full backdrop).
    pub opacity: f32,
    /// Extra Gaussian blur sigma in physical pixels applied on top of DWM's live backdrop.
    pub sigma: f32,
    /// Saturation multiplier for `Effect::saturation`.
    pub saturation: f32,
}

/// Returns backdrop opacity, extra Gaussian blur sigma (px), and saturation for a glass surface.
pub fn backdrop_params(look: GlassLook, scale: f32, dark: bool) -> BackdropParams {
    let blur = look.blur.clamp(0.0, 48.0);
    match look.finish {
        Finish::Crystal => {
            let opacity = if blur <= 2.0 { 0.0 } else { ((blur - 2.0) / 46.0 * 0.28).clamp(0.0, 0.28) };
            BackdropParams { opacity, sigma: 0.0, saturation: if dark { 1.12 } else { 1.08 } }
        }
        Finish::Liquid => {
            let (opacity, sigma) = if blur <= 0.5 { (0.0, 0.0) } else { (1.0, (blur * 0.9 * scale).max(0.0)) };
            BackdropParams { opacity, sigma, saturation: if dark { 1.68 } else { 1.46 } }
        }
        Finish::Frosted => BackdropParams { opacity: 1.0, sigma: ((16.0 + blur * 1.6) * scale).max(0.0), saturation: if dark { 0.82 } else { 0.86 } },
        Finish::Classic => BackdropParams { opacity: 1.0, sigma: 0.0, saturation: if dark { 1.55 } else { 1.35 } },
    }
}

/// Adapts drop-shadow strength to surface tint and glass finish so clear glass never shows a heavy dark halo.
pub fn shadow_strength(look: GlassLook, solid: bool, base: f32) -> f32 {
    let tint_eff = if solid { 1.0 } else { look.tint.clamp(0.0, 1.0) };
    let body = 0.28 + 0.72 * tint_eff;
    let finish = if solid {
        0.90
    } else {
        match look.finish {
            Finish::Crystal => 0.55,
            Finish::Liquid => 0.75,
            Finish::Frosted => 0.85,
            Finish::Classic => 0.90,
        }
    };
    (base * body * finish).clamp(0.0, 1.0)
}

pub struct GlassStyle {
    pub backdrop: Backdrop,
    pub look: GlassLook,
    pub scale: f32,
    pub shadow: CompositionNineGridBrush,
    pub shadow_reach: f32,
}

impl GlassStyle {
    pub fn new(gfx: &Rc<Gfx>, backdrop: Backdrop, look: GlassLook, scale: f32, strength: f32) -> Result<GlassStyle> {
        let s = shadow_strength(look, matches!(backdrop, Backdrop::Solid), strength);
        let (reach, corner) = ((34.0 * scale).round(), (22.0 * scale).round());
        let inset = reach + corner;
        let n = (inset * 2.0) as u32 + 2;
        let px = shadow_pixels(n, reach, corner, s);
        let layer = gfx.layer()?;
        layer.paint(n as f32, n as f32, 1.0, |p| p.raw(n, n, &px))?;
        layer.stretch()?;
        let nine = gfx.compositor.CreateNineGridBrush()?;
        nine.SetInsets(inset)?;
        nine.SetSource(layer.brush())?;
        Ok(GlassStyle { backdrop, look, scale, shadow: nine, shadow_reach: reach })
    }
}

fn shadow_pixels(n: u32, reach: f32, corner: f32, strength: f32) -> Vec<u8> {
    let half = n as f32 / 2.0;
    let edge = half - reach;
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (px, py) = ((x as f32 + 0.5 - half).abs(), (y as f32 + 0.5 - half).abs());
            let (qx, qy) = (px - edge + corner, py - edge + corner);
            let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner;
            // A wide soft fall-off plus a tight contact shadow.
            let soft = (1.0 - (d / reach + 0.12).clamp(0.0, 1.0)).powi(3) * 0.62;
            let tight = (1.0 - (d / (reach * 0.22)).clamp(0.0, 1.0)).powi(2) * 0.30;
            let a = ((soft + tight) * strength).clamp(0.0, 1.0);
            out.extend_from_slice(&[0, 0, 0, (a * 255.0).round() as u8]);
        }
    }
    out
}

/// Where a piece of glass is, in physical pixels of its overlay. `ax`/`ay` say which point of it
/// stays put while it grows: `(0.5, 1.0)` is the middle of the bottom edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub rect: Rect,
    pub radius: f32,
}

pub struct Glass {
    gfx: Rc<Gfx>,
    pub root: ContainerVisual,
    props: CompositionPropertySet,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
    shadow: SpriteVisual,
    rim: ShapeVisual,
    /// Clipped to the shape; its origin is the overlay's origin.
    pub content: ContainerVisual,
    /// Not clipped; its origin is the overlay's origin too.
    pub above: ContainerVisual,
    anchor: Cell<(f32, f32)>,
    values: RefCell<[Animated; 5]>,
    visible: Cell<bool>,
    pressed: Cell<bool>,
    lifted: Cell<f32>,
    fade_until: Cell<Option<Instant>>,
    /// Blurs what other glass of the same window shows underneath.
    frost: RefCell<Option<SpriteVisual>>,
}

const NAMES: [&HSTRING; 5] = [h!("px"), h!("py"), h!("w"), h!("h"), h!("r")];

impl Glass {
    pub fn new(gfx: &Rc<Gfx>, overlay: (f32, f32)) -> Result<Glass> {
        let c = &gfx.compositor;
        let props = c.CreatePropertySet()?;
        for n in NAMES.iter().chain(&[h!("ax"), h!("ay")]) {
            props.InsertScalar(n, 0.0)?;
        }
        let expr = |e: &HSTRING| -> Result<ExpressionAnimation> {
            let x = c.CreateExpressionAnimationWithExpression(e)?;
            x.SetReferenceParameter(h!("g"), &props)?;
            Ok(x)
        };
        const POS: &str = "Vector2(g.px - g.w * g.ax, g.py - g.h * g.ay)";
        let pos2 = expr(&HSTRING::from(POS))?;
        let pos3 = expr(&HSTRING::from("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?;
        let size = expr(h!("Vector2(g.w, g.h)"))?;
        let radius = expr(h!("Vector2(Min(g.r, g.h / 2), Min(g.r, g.h / 2))"))?;

        let geo = c.CreateRoundedRectangleGeometry()?;
        geo.StartAnimation(h!("Offset"), &pos2)?;
        geo.StartAnimation(h!("Size"), &size)?;
        geo.StartAnimation(h!("CornerRadius"), &radius)?;

        let root = c.CreateContainerVisual()?;
        let shadow = c.CreateSpriteVisual()?;
        let body = c.CreateContainerVisual()?;
        body.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        body.SetClip(&c.CreateGeometricClipWithGeometry(&geo)?)?;
        let (backdrop, tint) = (c.CreateSpriteVisual()?, c.CreateSpriteVisual()?);
        for v in [&backdrop, &tint] {
            v.StartAnimation(h!("Offset"), &pos3)?;
            v.StartAnimation(h!("Size"), &size)?;
            body.Children()?.InsertAtTop(v)?;
        }
        let content = c.CreateContainerVisual()?;
        body.Children()?.InsertAtTop(&content)?;
        let above = c.CreateContainerVisual()?;

        let rim = c.CreateShapeVisual()?;
        rim.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        let line = c.CreateRoundedRectangleGeometry()?;
        line.StartAnimation(h!("Offset"), &expr(h!("Vector2(g.px - g.w * g.ax + 0.5, g.py - g.h * g.ay + 0.5)"))?)?;
        line.StartAnimation(h!("Size"), &expr(h!("Vector2(Max(g.w - 1, 0), Max(g.h - 1, 0))"))?)?;
        line.StartAnimation(h!("CornerRadius"), &expr(h!("Vector2(Min(g.r, g.h / 2) - 0.5, Min(g.r, g.h / 2) - 0.5)"))?)?;
        let shape = c.CreateSpriteShapeWithGeometry(&line)?;
        shape.SetStrokeThickness(1.0)?;
        rim.Shapes()?.Append(&shape)?;

        let kids = root.Children()?;
        kids.InsertAtTop(&shadow)?;
        kids.InsertAtTop(&body)?;
        kids.InsertAtTop(&rim)?;
        kids.InsertAtTop(&above)?;
        root.SetIsVisible(false)?;
        Ok(Glass {
            gfx: gfx.clone(),
            root,
            props,
            backdrop,
            tint,
            shadow,
            rim,
            content,
            above,
            anchor: Cell::new((0.0, 0.0)),
            values: RefCell::new([Animated::new(0.0); 5]),
            visible: Cell::new(false),
            pressed: Cell::new(false),
            lifted: Cell::new(0.0),
            fade_until: Cell::new(None),
            frost: RefCell::new(None),
        })
    }

    /// For glass that lies on other glass. The live backdrop only knows what is behind the window, so
    /// without this the text underneath would shine through. Call it before `style`.
    pub fn over(&self) -> Result<()> {
        let v = self.gfx.compositor.CreateSpriteVisual()?;
        v.StartAnimation(h!("Offset"), &self.expr(h!("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?)?;
        v.StartAnimation(h!("Size"), &self.expr(h!("Vector2(g.w, g.h)"))?)?;
        self.backdrop.Parent()?.Children()?.InsertAbove(&v, &self.backdrop)?;
        self.frost.replace(Some(v));
        Ok(())
    }
    /// A formula in which `g` is the shape.
    fn expr(&self, e: &HSTRING) -> Result<ExpressionAnimation> {
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(e)?;
        x.SetReferenceParameter(h!("g"), &self.props)?;
        Ok(x)
    }

    pub fn style(&self, s: &GlassStyle, p: &Palette) -> Result<()> {
        let c = &self.gfx.compositor;
        let params = backdrop_params(s.look, s.scale, p.dark);
        let solid = matches!(s.backdrop, Backdrop::Solid);
        match &s.backdrop {
            Backdrop::Live => {
                if params.opacity <= 0.001 {
                    self.backdrop.SetIsVisible(false)?;
                    self.backdrop.SetOpacity(0.0)?;
                } else if let Ok(behind) = c.CreateHostBackdropBrush() {
                    let make_brush = |with_blur: bool| -> Result<CompositionEffectBrush> {
                        let src = CompositionEffectSourceParameter::Create(h!("behind"))?;
                        let input: IGraphicsEffectSource = src.cast()?;
                        let fx = if with_blur && params.sigma >= 0.5 {
                            let blurred: IGraphicsEffectSource = Effect::blur(input, params.sigma).cast()?;
                            Effect::saturation(blurred, params.saturation)
                        } else {
                            Effect::saturation(input, params.saturation)
                        };
                        let brush = c.CreateEffectFactory(&fx)?.CreateBrush()?;
                        brush.SetSourceParameter(h!("behind"), &behind)?;
                        Ok(brush)
                    };
                    let brush = make_brush(true).or_else(|_| make_brush(false))?;
                    self.backdrop.SetBrush(&brush)?;
                    self.backdrop.SetIsVisible(true)?;
                    self.backdrop.SetOpacity(params.opacity)?;
                } else {
                    self.backdrop.SetBrush(&c.CreateColorBrushWithColor(ui_color(p.solid))?)?;
                    self.backdrop.SetIsVisible(true)?;
                    self.backdrop.SetOpacity(1.0)?;
                }
            }
            Backdrop::Wallpaper(b) => {
                if params.opacity <= 0.001 {
                    self.backdrop.SetIsVisible(false)?;
                    self.backdrop.SetOpacity(0.0)?;
                } else {
                    self.backdrop.SetBrush(b)?;
                    self.backdrop.SetIsVisible(true)?;
                    self.backdrop.SetOpacity(params.opacity)?;
                }
            }
            Backdrop::Solid => {
                self.backdrop.SetBrush(&c.CreateColorBrushWithColor(ui_color(p.solid))?)?;
                self.backdrop.SetIsVisible(true)?;
                self.backdrop.SetOpacity(1.0)?;
            }
        }
        if let Some(f) = &*self.frost.borrow() {
            let live = matches!(s.backdrop, Backdrop::Live);
            if live {
                let src = CompositionEffectSourceParameter::Create(h!("below"))?;
                let sigma = (s.look.blur * s.scale).max(10.0 * s.scale);
                let brush = c.CreateEffectFactory(&Effect::blur(src.cast::<IGraphicsEffectSource>()?, sigma))?.CreateBrush()?;
                brush.SetSourceParameter(h!("below"), &c.CreateBackdropBrush()?)?;
                f.SetBrush(&brush)?;
            }
            f.SetIsVisible(live)?;
        }
        // The wallpaper is drawn as if the sprite were the whole screen.
        let expr = |e: &HSTRING| self.expr(e);
        if let Backdrop::Wallpaper(_) = s.backdrop {
            self.backdrop.StopAnimation(h!("Offset"))?;
            self.backdrop.StopAnimation(h!("Size"))?;
            self.backdrop.SetOffset(Vector3::default())?;
            self.backdrop.SetSize(self.rim.Size()?)?;
        } else {
            self.backdrop.StartAnimation(h!("Offset"), &expr(h!("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?)?;
            self.backdrop.StartAnimation(h!("Size"), &expr(h!("Vector2(g.w, g.h)"))?)?;
        }
        let tint = c.CreateLinearGradientBrush()?;
        tint.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
        tint.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
        let t_stops = tint.ColorStops()?;
        if solid {
            t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(p.tint.0))?)?;
            t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(p.tint.1))?)?;
        } else {
            match s.look.finish {
                Finish::Crystal => {
                    let top = p.tint.0.alpha(p.tint.0.a * 0.58);
                    let bot = p.tint.1.alpha(p.tint.1.a * 0.72);
                    let top_gloss = top.mix(Color::WHITE, if p.dark { 0.07 } else { 0.16 }).alpha((top.a + if p.dark { 0.04 } else { 0.08 }).min(0.95));
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(top_gloss))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.18, ui_color(top))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(bot))?)?;
                }
                Finish::Liquid => {
                    let gloss = p.tint.0.mix(Color::WHITE, if p.dark { 0.16 } else { 0.30 }).alpha((p.tint.0.a + if p.dark { 0.08 } else { 0.12 }).min(0.96));
                    let mid = p.tint.0.mix(Color::WHITE, if p.dark { 0.04 } else { 0.08 });
                    let bot = p.tint.1;
                    let bounce = p.tint.1.mix(Color::WHITE, if p.dark { 0.05 } else { 0.12 }).alpha((p.tint.1.a + if p.dark { 0.03 } else { 0.05 }).min(0.96));
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(gloss))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.14, ui_color(mid))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.36, ui_color(p.tint.0))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.86, ui_color(bot))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(bounce))?)?;
                }
                Finish::Frosted => {
                    let veil = if p.dark { Color { r: 0.78, g: 0.80, b: 0.84, a: 1.0 } } else { Color::WHITE };
                    let (lift_top, lift_bot) = if p.dark { (0.11, 0.08) } else { (0.24, 0.18) };
                    let t0 = p.tint.0.mix(veil, lift_top).alpha((p.tint.0.a * 0.92 + if p.dark { 0.10 } else { 0.14 }).min(0.97));
                    let t1 = p.tint.1.mix(veil, lift_bot).alpha((p.tint.1.a * 0.92 + if p.dark { 0.08 } else { 0.12 }).min(0.97));
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(t0))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(t1))?)?;
                }
                Finish::Classic => {
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(p.tint.0))?)?;
                    t_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(p.tint.1))?)?;
                }
            }
        }
        self.tint.SetBrush(&tint)?;

        let rim = c.CreateLinearGradientBrush()?;
        let r_stops = rim.ColorStops()?;
        if solid {
            rim.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
            rim.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
            let (top, bot) = if p.dark { (Color::WHITE.alpha(0.12), Color::WHITE.alpha(0.05)) } else { (Color::BLACK.alpha(0.10), Color::BLACK.alpha(0.06)) };
            r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(top))?)?;
            r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(bot))?)?;
        } else {
            let append_white = |stops: &[(f32, f32)]| -> Result<()> {
                for &(at, a) in stops {
                    r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(at, ui_color(Color::WHITE.alpha(a)))?)?;
                }
                Ok(())
            };
            match s.look.finish {
                Finish::Liquid => {
                    rim.SetStartPoint(Vector2 { X: 0.18, Y: 0.0 })?;
                    rim.SetEndPoint(Vector2 { X: 0.82, Y: 1.0 })?;
                    if p.dark {
                        append_white(&[(0.0, 0.34), (0.22, 0.14), (0.55, 0.06), (0.85, 0.09), (1.0, 0.22)])?;
                    } else {
                        append_white(&[(0.0, 0.92), (0.25, 0.55), (0.65, 0.28), (1.0, 0.62)])?;
                    }
                }
                Finish::Crystal => {
                    rim.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
                    rim.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
                    if p.dark {
                        append_white(&[(0.0, 0.38), (0.18, 0.19), (0.82, 0.12), (1.0, 0.24)])?;
                    } else {
                        append_white(&[(0.0, 0.95), (0.20, 0.62), (0.80, 0.42), (1.0, 0.70)])?;
                    }
                }
                Finish::Frosted => {
                    rim.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
                    rim.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
                    if p.dark {
                        append_white(&[(0.0, 0.13), (0.50, 0.08), (1.0, 0.06)])?;
                    } else {
                        append_white(&[(0.0, 0.60), (0.50, 0.42), (1.0, 0.32)])?;
                    }
                }
                Finish::Classic => {
                    rim.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
                    rim.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
                    r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(p.rim))?)?;
                    r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(p.rim.alpha(p.rim.a * 0.32)))?)?;
                }
            }
        }
        self.rim.Shapes()?.GetAt(0)?.cast::<CompositionSpriteShape>()?.SetStrokeBrush(&rim)?;

        self.shadow.SetBrush(&s.shadow)?;
        let r = s.shadow_reach;
        self.shadow.StartAnimation(h!("Offset"), &expr(&HSTRING::from(format!("Vector3(g.px - g.w * g.ax - {r}, g.py - g.h * g.ay - {r} + {}, 0)", (r * 0.18).round())))?)?;
        self.shadow.StartAnimation(h!("Size"), &expr(&HSTRING::from(format!("Vector2(g.w + {}, g.h + {})", r * 2.0, r * 2.0)))?)
    }

    pub fn resize_overlay(&self, w: f32, h: f32) -> Result<()> {
        let s = Vector2 { X: w, Y: h };
        self.rim.SetSize(s)?;
        self.content.Parent()?.cast::<Visual>()?.SetSize(s)
    }

    /// Tie content of size `w`×`h` to the resting point: while the glass grows from its bottom
    /// edge the content stays on that edge and is only uncovered.
    pub fn pin(&self, v: &ContainerVisual, w: f32, h: f32) -> Result<()> {
        v.SetSize(Vector2 { X: w, Y: h })?;
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3(g.px - {w} * g.ax, g.py - {h} * g.ay, 0)")))?;
        x.SetReferenceParameter(h!("g"), &self.props)?;
        v.StartAnimation(h!("Offset"), &x)
    }

    fn numbers(&self, s: Shape) -> [f32; 5] {
        let (ax, ay) = self.anchor.get();
        [s.rect.x + s.rect.w * ax, s.rect.y + s.rect.h * ay, s.rect.w, s.rect.h, s.radius]
    }

    /// Change the resting point without moving anything.
    pub fn set_anchor(&self, ax: f32, ay: f32) -> Result<()> {
        if self.anchor.get() == (ax, ay) {
            return Ok(());
        }
        let now = Instant::now();
        let shape = self.shape(now);
        self.anchor.set((ax, ay));
        self.props.InsertScalar(h!("ax"), ax)?;
        self.props.InsertScalar(h!("ay"), ay)?;
        self.move_to(shape, None)
    }

    /// Head for a shape. `None` jumps there.
    pub fn move_to(&self, s: Shape, spring: Option<Spring>) -> Result<()> {
        let now = Instant::now();
        let target = self.numbers(s);
        let mut vals = self.values.borrow_mut();
        for (i, a) in vals.iter_mut().enumerate() {
            if a.target() == target[i] && (spring.is_some() || a.settled(now)) {
                continue;
            }
            drive(&self.gfx.compositor, &self.props, NAMES[i], a, target[i], spring, now)?;
        }
        Ok(())
    }
    /// Where it is on screen right now.
    pub fn shape(&self, now: Instant) -> Shape {
        let v = self.values.borrow();
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| v[i].value(now));
        let (ax, ay) = self.anchor.get();
        Shape { rect: rect(px - w * ax, py - h * ay, w, h), radius: r }
    }
    pub fn target(&self) -> Shape {
        let v = self.values.borrow();
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| v[i].target());
        let (ax, ay) = self.anchor.get();
        Shape { rect: rect(px - w * ax, py - h * ay, w, h), radius: r }
    }
    /// How long until nothing of it is more than a pixel from where it belongs.
    pub fn left(&self, now: Instant) -> Duration {
        self.values.borrow().iter().map(|v| v.left(now, 1.0)).max().unwrap_or_default()
    }
    pub fn settled(&self, now: Instant) -> bool {
        self.values.borrow().iter().all(|v| v.settled(now))
    }
    pub fn visible(&self) -> bool {
        self.visible.get()
    }
    pub fn show(&self) -> Result<()> {
        self.visible.set(true);
        self.fade_until.set(None);
        self.root.SetIsVisible(true)?;
        fade(&self.root, None, 1.0, Duration::ZERO, Duration::ZERO)?;
        scale(&self.root, None, 1.0, None, Duration::ZERO)
    }
    pub fn hide(&self) -> Result<()> {
        self.visible.set(false);
        self.fade_until.set(None);
        self.root.SetIsVisible(false)
    }
    /// Give way a little under the finger.
    pub fn press(&self, down: bool, on: Option<Spring>) -> Result<()> {
        if self.pressed.replace(down) == down {
            return Ok(());
        }
        let r = self.target().rect;
        self.root.SetCenterPoint(Vector3 { X: r.cx(), Y: r.cy(), Z: 0.0 })?;
        scale(&self.root, None, if down { 0.955 } else { 1.0 }, on, Duration::ZERO)
    }
    /// Rise towards the pointer by `dy` pixels; 0 to lie down again.
    pub fn lift(&self, dy: f32, on: Option<Spring>) -> Result<()> {
        if self.lifted.replace(dy) == dy {
            return Ok(());
        }
        go(&self.root, h!("Offset.Y"), None, dy, on, Duration::ZERO)
    }
    /// The point that stays while the glass grows, for expressions about it.
    pub(crate) fn rest(&self, v: &Visual) -> Result<()> {
        let x = self.gfx.compositor.CreateExpressionAnimationWithExpression(h!("Vector3(g.px, g.py, 0)"))?;
        x.SetReferenceParameter(h!("g"), &self.props)?;
        v.StartAnimation(h!("CenterPoint"), &x)
    }
    pub fn anchor(&self) -> (f32, f32) {
        self.anchor.get()
    }
    /// Fade and scale in from the point nearest its owner.
    pub fn pop_in(&self, from: (f32, f32), time: Duration) -> Result<()> {
        self.show()?;
        if time.is_zero() {
            return Ok(());
        }
        self.root.SetCenterPoint(Vector3 { X: from.0, Y: from.1, Z: 0.0 })?;
        fade(&self.root, Some(0.0), 1.0, time, Duration::ZERO)?;
        zoom(&self.root, Some(0.93), 1.0, time)
    }
    pub fn pop_out(&self, time: Duration) -> Result<()> {
        if time.is_zero() || !self.visible() {
            return self.hide();
        }
        self.visible.set(false);
        self.fade_until.set(Some(Instant::now() + time));
        fade(&self.root, None, 0.0, time, Duration::ZERO)?;
        zoom(&self.root, None, 0.96, time)
    }
    /// On its way out, but still to be seen.
    pub fn leaving(&self) -> bool {
        self.fade_until.get().is_some()
    }
    /// Finish a `pop_out`. Returns when to call again.
    pub fn tick(&self, now: Instant) -> Result<Option<Instant>> {
        match self.fade_until.get() {
            Some(t) if now >= t => self.hide().map(|_| None),
            other => Ok(other),
        }
    }
}

/// Run one number on a spring in the compositor, starting from where it is and how fast it moves.
pub fn drive(c: &Compositor, props: &CompositionPropertySet, name: &HSTRING, a: &mut Animated, target: f32, spring: Option<Spring>, now: Instant) -> Result<()> {
    let from = a.value(now);
    let v = a.go(now, target, spring);
    match spring {
        Some(s) if !a.settled(now) => {
            let x = c.CreateSpringScalarAnimation()?;
            x.SetDampingRatio(s.zeta)?;
            x.SetPeriod(span(s.period()))?;
            x.SetInitialValue(&single(from)?)?;
            x.SetInitialVelocity(v)?;
            x.SetFinalValue(&single(target)?)?;
            props.StartAnimation(name, &x)
        }
        _ => {
            props.InsertScalar(name, target)?;
            put(props, name, target)
        }
    }
}

pub fn fade(v: &impl Interface, from: Option<f32>, to: f32, time: Duration, delay: Duration) -> Result<()> {
    let v: Visual = v.cast()?;
    if time.is_zero() {
        v.SetOpacity(to)?;
        return put(&v, h!("Opacity"), to);
    }
    let c = v.Compositor()?;
    let a = c.CreateScalarKeyFrameAnimation()?;
    if let Some(f) = from {
        a.InsertKeyFrame(0.0, f)?;
    }
    a.InsertKeyFrameWithEasingFunction(1.0, to, &ease(&c)?)?;
    a.SetDuration(span(time))?;
    if !delay.is_zero() {
        a.SetDelayTime(span(delay))?;
        a.SetDelayBehavior(AnimationDelayBehavior::SetInitialValueBeforeDelay)?;
    }
    v.StartAnimation(h!("Opacity"), &a)
}

/// Both sides of a visual's size, each animated on its own: other movements touch only one of them.
const SIDES: [&HSTRING; 2] = [h!("Scale.X"), h!("Scale.Y")];

pub fn zoom(v: &impl Interface, from: Option<f32>, to: f32, time: Duration) -> Result<()> {
    let v: Visual = v.cast()?;
    let c = v.Compositor()?;
    let a = c.CreateScalarKeyFrameAnimation()?;
    if let Some(f) = from {
        a.InsertKeyFrame(0.0, f)?;
    }
    a.InsertKeyFrameWithEasingFunction(1.0, to, &ease(&c)?)?;
    a.SetDuration(span(time.max(Duration::from_millis(1))))?;
    SIDES.iter().try_for_each(|n| v.StartAnimation(n, &a))
}

/// Set one number of something that may be moving, at once. An animation surely takes the place of
/// the one before. A value set after stopping that one can get lost, because the compositor skips
/// what it believes to be there already and does not know where the animation has got to.
pub fn put(o: &impl Interface, name: &HSTRING, v: f32) -> Result<()> {
    let o: CompositionObject = o.cast()?;
    let a = o.Compositor()?.CreateScalarKeyFrameAnimation()?;
    a.InsertKeyFrame(0.0, v)?;
    a.InsertKeyFrame(1.0, v)?;
    a.SetDuration(span(Duration::from_millis(1)))?;
    o.StartAnimation(name, &a)
}

/// Send one number of something to a value: on a spring that starts from where it is, as fast as it
/// moves, or from `from`; without a spring at once. It sets out `after` a while.
pub fn go(o: &impl Interface, name: &HSTRING, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration) -> Result<()> {
    let o: CompositionObject = o.cast()?;
    let c = o.Compositor()?;
    // A spring without a way to go would not even start, and leave everything as it is.
    let Some(s) = on.filter(|_| from != Some(to)) else {
        return put(&o, name, to);
    };
    let a = c.CreateSpringScalarAnimation()?;
    a.SetDampingRatio(s.zeta)?;
    a.SetPeriod(span(s.period()))?;
    a.SetFinalValue(&single(to)?)?;
    if let Some(f) = from {
        a.SetInitialValue(&single(f)?)?;
    }
    if !after.is_zero() {
        a.SetDelayTime(span(after))?;
        a.SetDelayBehavior(AnimationDelayBehavior::SetInitialValueBeforeDelay)?;
    }
    o.StartAnimation(name, &a)
}
pub fn scale(v: &impl Interface, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration) -> Result<()> {
    SIDES.iter().try_for_each(|n| go(v, n, from, to, on, after))
}

/// Quick start, long soft landing.
pub fn ease(c: &Compositor) -> Result<CubicBezierEasingFunction> {
    c.CreateCubicBezierEasingFunction(Vector2 { X: 0.16, Y: 1.0 }, Vector2 { X: 0.3, Y: 1.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_params_differentiate_all_finishes() {
        let p = |finish, blur, dark| backdrop_params(GlassLook { finish, blur, tint: 0.5 }, 1.25, dark);

        // Crystal: pure clear glass at low blur, strictly low opacity across entire slider range.
        assert_eq!(p(Finish::Crystal, 0.0, true).opacity, 0.0);
        assert_eq!(p(Finish::Crystal, 2.0, true).opacity, 0.0);
        assert!(p(Finish::Crystal, 18.0, true).opacity > 0.0 && p(Finish::Crystal, 18.0, true).opacity < 0.20);
        assert!(p(Finish::Crystal, 48.0, true).opacity < 0.30);
        assert_eq!(p(Finish::Crystal, 48.0, true).sigma, 0.0);

        // Liquid: 0 px turns pure clear, > 0 px uses full opaque backdrop + rising Gaussian blur.
        assert_eq!(p(Finish::Liquid, 0.0, true).opacity, 0.0);
        assert_eq!(p(Finish::Liquid, 0.0, true).sigma, 0.0);
        assert_eq!(p(Finish::Liquid, 18.0, true).opacity, 1.0);
        assert!(p(Finish::Liquid, 18.0, true).sigma > 0.0);
        assert!(p(Finish::Liquid, 36.0, true).sigma > p(Finish::Liquid, 18.0, true).sigma);
        assert!(p(Finish::Liquid, 18.0, true).saturation > p(Finish::Classic, 18.0, true).saturation);

        // Frosted: always opaque, heavier blur than Liquid, muted satin saturation (< 1.0).
        assert_eq!(p(Finish::Frosted, 0.0, true).opacity, 1.0);
        assert!(p(Finish::Frosted, 0.0, true).sigma > 0.0);
        assert!(p(Finish::Frosted, 18.0, true).sigma > p(Finish::Liquid, 18.0, true).sigma);
        assert!(p(Finish::Frosted, 18.0, true).saturation < 1.0);
        assert!(p(Finish::Frosted, 18.0, false).saturation < 1.0);

        // Classic: opaque DWM backdrop with zero extra Gaussian blur.
        assert_eq!(p(Finish::Classic, 18.0, true).opacity, 1.0);
        assert_eq!(p(Finish::Classic, 18.0, true).sigma, 0.0);
    }

    #[test]
    fn shadow_strength_scales_with_tint_and_finish() {
        let low = |finish| shadow_strength(GlassLook { finish, blur: 18.0, tint: 0.05 }, false, 1.0);
        let high = |finish| shadow_strength(GlassLook { finish, blur: 18.0, tint: 0.85 }, false, 1.0);
        assert!(low(Finish::Crystal) < low(Finish::Liquid));
        assert!(low(Finish::Liquid) < low(Finish::Frosted));
        assert!(low(Finish::Frosted) < low(Finish::Classic));
        assert!(low(Finish::Crystal) < high(Finish::Crystal));
        assert!(low(Finish::Liquid) < high(Finish::Liquid));
        let solid = shadow_strength(GlassLook { finish: Finish::Crystal, blur: 0.0, tint: 0.05 }, true, 1.0);
        assert!(solid > high(Finish::Crystal));
    }

    #[test]
    fn live_blur_and_saturation_effect_factory_compiles() {
        use windows::Win32::System::WinRT::*;
        let _ = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
        let _queue =
            unsafe { CreateDispatcherQueueController(DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA }) };
        let gfx = Gfx::new().expect("Gfx::new failed");
        let c = &gfx.compositor;
        let Ok(behind) = c.CreateHostBackdropBrush() else {
            return;
        };
        let src = CompositionEffectSourceParameter::Create(h!("behind")).unwrap();
        let input: IGraphicsEffectSource = src.cast().unwrap();
        let blurred: IGraphicsEffectSource = Effect::blur(input, 16.0).cast().unwrap();
        let fx = Effect::saturation(blurred, 1.4);
        let factory = c.CreateEffectFactory(&fx).expect("CreateEffectFactory rejected blur + saturation chain");
        let brush = factory.CreateBrush().expect("CreateBrush failed");
        brush.SetSourceParameter(h!("behind"), &behind).expect("SetSourceParameter failed");
    }
}
