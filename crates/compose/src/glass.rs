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

/// One drop-shadow preset: nine-grid brush, reach and 2D drop (negative = up/left), in physical pixels.
#[derive(Clone)]
pub struct Shadow {
    pub brush: CompositionNineGridBrush,
    pub reach: f32,
    pub drop: (f32, f32),
}

impl Shadow {
    fn new(gfx: &Rc<Gfx>, reach: f32, corner: f32, drop: (f32, f32), strength: f32) -> Result<Shadow> {
        let (adx, ady) = (drop.0.abs(), drop.1.abs());
        let left_right = reach + adx + corner;
        let top_bot = reach + ady + corner;
        let w = (left_right * 2.0).round() as u32 + 2;
        let h = (top_bot * 2.0).round() as u32 + 2;
        let px = shadow_pixels(w, h, reach, corner, drop, strength);
        let layer = gfx.layer()?;
        layer.paint(w as f32, h as f32, 1.0, |p| p.raw(w, h, &px))?;
        layer.stretch()?;
        let brush = gfx.compositor.CreateNineGridBrush()?;
        brush.SetLeftInset(left_right)?;
        brush.SetRightInset(left_right)?;
        brush.SetTopInset(top_bot)?;
        brush.SetBottomInset(top_bot)?;
        brush.SetSource(layer.brush())?;
        Ok(Shadow { brush, reach, drop })
    }
}

/// Which drop-shadow preset a glass surface uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowKind {
    Panel,
    Island,
    Compact,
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
    /// Floating panels and sheets (radius 24–28).
    pub shadow: Option<Shadow>,
    /// Tighter, subtler shadow for bar islands (radius 20–23).
    pub close: Option<Shadow>,
    /// Smaller-corner shadow for menus, carried previews and tooltips (radius 11–18).
    pub compact: Option<Shadow>,
}

impl GlassStyle {
    /// `round`: 1 for a shadow of round corners, 0 for one of square ones. `way`: where it falls, `(0, 1)` is down.
    pub fn new(gfx: &Rc<Gfx>, backdrop: Backdrop, look: GlassLook, scale: f32, (strength, round): (f32, f32), way: (f32, f32)) -> Result<GlassStyle> {
        let s = shadow_strength(look, matches!(backdrop, Backdrop::Solid), strength);
        let d_panel = (2.0 * scale).round();
        let d_small = (1.5 * scale).round();
        let (shadow, close, compact) = if s > 0.0 {
            (
                Some(Shadow::new(gfx, (18.0 * scale).round(), (24.0 * scale * round).round(), (way.0 * d_panel, way.1 * d_panel), s * 0.76)?),
                Some(Shadow::new(gfx, (14.0 * scale).round(), (20.0 * scale * round).round(), (way.0 * d_small, way.1 * d_small), s * 0.64)?),
                Some(Shadow::new(gfx, (14.0 * scale).round(), (11.0 * scale * round).round(), (way.0 * d_small, way.1 * d_small), s * 0.68)?),
            )
        } else {
            (None, None, None)
        };
        Ok(GlassStyle { backdrop, look, scale, shadow, close, compact })
    }
}

fn rounded_box_sdf(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let (hx, hy) = ((x1 - x0) * 0.5, (y1 - y0) * 0.5);
    let (qx, qy) = ((px - cx).abs() - hx + r, (py - cy).abs() - hy + r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn shadow_pixels(w: u32, h: u32, reach: f32, corner: f32, drop: (f32, f32), strength: f32) -> Vec<u8> {
    let (wf, hf) = (w as f32, h as f32);
    let (gx0, gx1, sx0, sx1) = if drop.0 >= 0.0 {
        (reach, wf - reach - drop.0, reach + drop.0, wf - reach)
    } else {
        let ad = -drop.0;
        (reach + ad, wf - reach, reach, wf - reach - ad)
    };
    let (gy0, gy1, sy0, sy1) = if drop.1 >= 0.0 {
        (reach, hf - reach - drop.1, reach + drop.1, hf - reach)
    } else {
        let ad = -drop.1;
        (reach + ad, hf - reach, reach, hf - reach - ad)
    };
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let d_glass = rounded_box_sdf(px, py, gx0, gy0, gx1, gy1, corner);
            let d_shadow = rounded_box_sdf(px, py, sx0, sy0, sx1, sy1, corner);
            // Strictly punch out the interior and anti-aliased edge so transparent glass stays crystal clean.
            let outside = (d_glass - 0.25).clamp(0.0, 1.0);
            let soft = (1.0 - (d_shadow / reach).clamp(0.0, 1.0)).powi(3) * 0.62;
            let near = (1.0 - (d_shadow / (reach * 0.38)).clamp(0.0, 1.0)).powi(2) * 0.14;
            let a = ((soft + near) * outside * strength).clamp(0.0, 1.0);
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

struct BeatLayer {
    /// Soft album-coloured glow inside the clipped glass, behind text and cover.
    aura: SpriteVisual,
    aura_stops: [CompositionColorGradientStop; 3],
    /// Album-coloured highlight over the 1px rim.
    rim: ShapeVisual,
    rim_stops: [CompositionColorGradientStop; 2],
    color: Cell<Color>,
    dark: Cell<bool>,
    first_color: Cell<bool>,
    active: Cell<bool>,
}

struct ShineLayer {
    /// Subtle specular reflection inside the clipped glass following the pointer.
    glow: SpriteVisual,
    glow_brush: CompositionRadialGradientBrush,
    /// Matching specular highlight along the 1px glass rim.
    rim: ShapeVisual,
    rim_brush: CompositionRadialGradientBrush,
    dark: Cell<bool>,
    scale: Cell<f32>,
    active: Cell<bool>,
}

pub struct Glass {
    gfx: Rc<Gfx>,
    pub root: ContainerVisual,
    props: CompositionPropertySet,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
    /// Hardly a trace of white, and only while the glass is drawn anew.
    veil: SpriteVisual,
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
    bare: Cell<bool>,
    lifted: Cell<(f32, f32)>,
    fade_until: Cell<Option<Instant>>,
    /// Blurs what other glass of the same window shows underneath.
    frost: RefCell<Option<SpriteVisual>>,
    beat: RefCell<Option<BeatLayer>>,
    shine: RefCell<Option<ShineLayer>>,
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
        let radius = expr(h!("Vector2(Min(g.r, Min(g.w, g.h) / 2), Min(g.r, Min(g.w, g.h) / 2))"))?;

        let geo = c.CreateRoundedRectangleGeometry()?;
        geo.StartAnimation(h!("Offset"), &pos2)?;
        geo.StartAnimation(h!("Size"), &size)?;
        geo.StartAnimation(h!("CornerRadius"), &radius)?;

        let root = c.CreateContainerVisual()?;
        let shadow = c.CreateSpriteVisual()?;
        let body = c.CreateContainerVisual()?;
        body.SetSize(Vector2 { X: overlay.0, Y: overlay.1 })?;
        body.SetClip(&c.CreateGeometricClipWithGeometry(&geo)?)?;
        let (backdrop, tint, veil) = (c.CreateSpriteVisual()?, c.CreateSpriteVisual()?, c.CreateSpriteVisual()?);
        veil.SetBrush(&c.CreateColorBrushWithColor(windows::UI::Color { A: 1, R: 255, G: 255, B: 255 })?)?;
        veil.SetOpacity(0.0)?;
        for v in [&backdrop, &tint, &veil] {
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
        line.StartAnimation(h!("CornerRadius"), &expr(h!("Vector2(Max(Min(g.r, Min(g.w, g.h) / 2) - 0.5, 0), Max(Min(g.r, Min(g.w, g.h) / 2) - 0.5, 0))"))?)?;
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
            veil,
            shadow,
            rim,
            content,
            above,
            anchor: Cell::new((0.0, 0.0)),
            values: RefCell::new([Animated::new(0.0); 5]),
            visible: Cell::new(false),
            pressed: Cell::new(false),
            bare: Cell::new(false),
            lifted: Cell::new((0.0, 0.0)),
            fade_until: Cell::new(None),
            frost: RefCell::new(None),
            beat: RefCell::new(None),
            shine: RefCell::new(None),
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

    pub fn style(&self, s: &GlassStyle, p: &Palette, kind: ShadowKind) -> Result<()> {
        let c = &self.gfx.compositor;
        let params = backdrop_params(s.look, s.scale, p.dark);
        let solid = matches!(s.backdrop, Backdrop::Solid) || p.edge.is_some();
        match &s.backdrop {
            Backdrop::Live if p.edge.is_none() => {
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
            Backdrop::Wallpaper(b) if p.edge.is_none() => {
                if params.opacity <= 0.001 {
                    self.backdrop.SetIsVisible(false)?;
                    self.backdrop.SetOpacity(0.0)?;
                } else {
                    self.backdrop.SetBrush(b)?;
                    self.backdrop.SetIsVisible(true)?;
                    self.backdrop.SetOpacity(params.opacity)?;
                }
            }
            _ => {
                self.backdrop.SetBrush(&c.CreateColorBrushWithColor(ui_color(p.solid))?)?;
                self.backdrop.SetIsVisible(true)?;
                self.backdrop.SetOpacity(1.0)?;
            }
        }
        if let Some(f) = &*self.frost.borrow() {
            let live = matches!(s.backdrop, Backdrop::Live) && p.edge.is_none();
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
        let no_border = p.rim.0.a <= 0.0 && p.rim.1.a <= 0.0;
        if p.edge.is_some() || no_border {
            rim.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
            rim.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
            r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(p.rim.0))?)?;
            r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(p.rim.1))?)?;
        } else if solid {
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
                    r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, ui_color(p.rim.0))?)?;
                    r_stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, ui_color(p.rim.1))?)?;
                }
            }
        }
        let line = self.rim.Shapes()?.GetAt(0)?.cast::<CompositionSpriteShape>()?;
        line.SetStrokeBrush(&rim)?;
        line.SetStrokeThickness(if p.edge.is_some() { 2.0 } else { 1.0 })?;

        if let Some(sh) = &*self.shine.borrow() {
            sh.active.set(false);
            let _ = fade(&sh.glow, None, 0.0, Duration::ZERO, Duration::ZERO);
            let _ = fade(&sh.rim, None, 0.0, Duration::ZERO, Duration::ZERO);
            sh.scale.set(-1.0);
        }

        let sh = match kind {
            ShadowKind::Panel => s.shadow.as_ref(),
            ShadowKind::Island => s.close.as_ref(),
            ShadowKind::Compact => s.compact.as_ref(),
        };
        self.set_shadow(sh)
    }

    pub fn set_shadow(&self, s: Option<&Shadow>) -> Result<()> {
        let Some(s) = s else {
            return self.shadow.SetBrush(None::<&CompositionBrush>);
        };
        self.shadow.SetBrush(&s.brush)?;
        let (r, dx, dy) = (s.reach, s.drop.0, s.drop.1);
        let (left, ext_x) = if dx >= 0.0 { (r, dx) } else { (r - dx, -dx) };
        let (top, ext_y) = if dy >= 0.0 { (r, dy) } else { (r - dy, -dy) };
        self.shadow.StartAnimation(h!("Offset"), &self.expr(&HSTRING::from(format!("Vector3(g.px - g.w * g.ax - {left}, g.py - g.h * g.ay - {top}, 0)")))?)?;
        self.shadow.StartAnimation(h!("Size"), &self.expr(&HSTRING::from(format!("Vector2(g.w + {}, g.h + {})", r * 2.0 + ext_x, r * 2.0 + ext_y)))?)
    }

    pub fn resize_overlay(&self, w: f32, h: f32) -> Result<()> {
        let s = Vector2 { X: w, Y: h };
        self.rim.SetSize(s)?;
        if let Some(b) = &*self.beat.borrow() {
            b.rim.SetSize(s)?;
        }
        self.content.Parent()?.cast::<Visual>()?.SetSize(s)
    }

    /// Subtle Liquid Glass specular highlight following the pointer `(lx, ly)` in glass-local physical pixels.
    pub fn shine_at(&self, lx: f32, ly: f32, scale: f32, dark: bool) -> Result<()> {
        if !self.visible() || self.leaving() {
            return Ok(());
        }
        let c = &self.gfx.compositor;
        if self.shine.borrow().is_none() {
            let glow = c.CreateSpriteVisual()?;
            glow.StartAnimation(h!("Offset"), &self.expr(h!("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?)?;
            glow.StartAnimation(h!("Size"), &self.expr(h!("Vector2(g.w, g.h)"))?)?;
            glow.SetOpacity(0.0)?;
            let glow_brush = c.CreateRadialGradientBrush()?;
            glow_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
            glow.SetBrush(&glow_brush)?;
            self.tint.Parent()?.Children()?.InsertAbove(&glow, &self.tint)?;

            let rim = c.CreateShapeVisual()?;
            rim.StartAnimation(h!("Offset"), &self.expr(h!("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?)?;
            rim.StartAnimation(h!("Size"), &self.expr(h!("Vector2(g.w, g.h)"))?)?;
            rim.SetOpacity(0.0)?;
            let line = c.CreateRoundedRectangleGeometry()?;
            line.SetOffset(Vector2 { X: 0.5, Y: 0.5 })?;
            line.StartAnimation(h!("Size"), &self.expr(h!("Vector2(Max(g.w - 1, 0), Max(g.h - 1, 0))"))?)?;
            line.StartAnimation(h!("CornerRadius"), &self.expr(h!("Vector2(Max(Min(g.r, Min(g.w, g.h) / 2) - 0.5, 0), Max(Min(g.r, Min(g.w, g.h) / 2) - 0.5, 0))"))?)?;
            let shape = c.CreateSpriteShapeWithGeometry(&line)?;
            shape.SetStrokeThickness(1.0)?;
            let rim_brush = c.CreateRadialGradientBrush()?;
            rim_brush.SetMappingMode(CompositionMappingMode::Absolute)?;
            shape.SetStrokeBrush(&rim_brush)?;
            rim.Shapes()?.Append(&shape)?;
            self.root.Children()?.InsertAbove(&rim, &self.rim)?;

            self.shine.replace(Some(ShineLayer { glow, glow_brush, rim, rim_brush, dark: Cell::new(!dark), scale: Cell::new(-1.0), active: Cell::new(false) }));
        }
        if let Some(s) = &*self.shine.borrow() {
            if s.dark.get() != dark || (s.scale.get() - scale).abs() > 0.001 {
                let glow_r = 120.0 * scale;
                let rim_r = 95.0 * scale;
                s.glow_brush.SetEllipseRadius(Vector2 { X: glow_r, Y: glow_r })?;
                s.rim_brush.SetEllipseRadius(Vector2 { X: rim_r, Y: rim_r })?;
                let glow_stops = if dark { [(0.0, 0.05), (0.38, 0.02), (0.72, 0.005), (1.0, 0.0)] } else { [(0.0, 0.15), (0.38, 0.065), (0.72, 0.015), (1.0, 0.0)] };
                let rim_stops = if dark { [(0.0, 0.26), (0.36, 0.11), (0.70, 0.025), (1.0, 0.0)] } else { [(0.0, 0.45), (0.36, 0.20), (0.70, 0.045), (1.0, 0.0)] };
                let g_list = s.glow_brush.ColorStops()?;
                g_list.Clear()?;
                for (at, a) in glow_stops {
                    g_list.Append(&c.CreateColorGradientStopWithOffsetAndColor(at, ui_color(Color::WHITE.alpha(a)))?)?;
                }
                let r_list = s.rim_brush.ColorStops()?;
                r_list.Clear()?;
                for (at, a) in rim_stops {
                    r_list.Append(&c.CreateColorGradientStopWithOffsetAndColor(at, ui_color(Color::WHITE.alpha(a)))?)?;
                }
                s.dark.set(dark);
                s.scale.set(scale);
            }
            let pt = Vector2 { X: lx, Y: ly };
            s.glow_brush.SetEllipseCenter(pt)?;
            s.rim_brush.SetEllipseCenter(pt)?;
            if !s.active.replace(true) {
                fade(&s.glow, None, 1.0, Duration::from_millis(130), Duration::ZERO)?;
                fade(&s.rim, None, 1.0, Duration::from_millis(130), Duration::ZERO)?;
            }
        }
        Ok(())
    }

    pub fn shine_off(&self, time: Duration) -> Result<()> {
        if let Some(s) = &*self.shine.borrow() {
            if s.active.replace(false) {
                fade(&s.glow, None, 0.0, time, Duration::ZERO)?;
                fade(&s.rim, None, 0.0, time, Duration::ZERO)?;
            }
        }
        Ok(())
    }

    /// Pulse the glass softly with the music without repainting its content.
    #[allow(clippy::too_many_arguments)]
    pub fn beat(&self, col: Color, dark: bool, aura: f32, rim: f32, kick: f32, time: Duration, crossfade: Duration) -> Result<()> {
        if !self.visible() || self.leaving() {
            return Ok(());
        }
        let c = &self.gfx.compositor;
        if self.beat.borrow().is_none() {
            let aura_v = c.CreateSpriteVisual()?;
            aura_v.StartAnimation(h!("Offset"), &self.expr(h!("Vector3(g.px - g.w * g.ax, g.py - g.h * g.ay, 0)"))?)?;
            aura_v.StartAnimation(h!("Size"), &self.expr(h!("Vector2(g.w, g.h)"))?)?;
            aura_v.SetOpacity(0.0)?;
            let aura_brush = c.CreateLinearGradientBrush()?;
            aura_brush.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
            aura_brush.SetEndPoint(Vector2 { X: 1.0, Y: 0.0 })?;
            let zero = ui_color(Color::BLACK.alpha(0.0));
            let s0 = c.CreateColorGradientStopWithOffsetAndColor(0.0, zero)?;
            let s1 = c.CreateColorGradientStopWithOffsetAndColor(0.48, zero)?;
            let s2 = c.CreateColorGradientStopWithOffsetAndColor(1.0, zero)?;
            aura_brush.ColorStops()?.Append(&s0)?;
            aura_brush.ColorStops()?.Append(&s1)?;
            aura_brush.ColorStops()?.Append(&s2)?;
            aura_v.SetBrush(&aura_brush)?;
            self.tint.Parent()?.Children()?.InsertAbove(&aura_v, &self.tint)?;

            let rim_v = c.CreateShapeVisual()?;
            rim_v.SetSize(self.rim.Size()?)?;
            rim_v.SetOpacity(0.0)?;
            let line = c.CreateRoundedRectangleGeometry()?;
            line.StartAnimation(h!("Offset"), &self.expr(h!("Vector2(g.px - g.w * g.ax + 0.5, g.py - g.h * g.ay + 0.5)"))?)?;
            line.StartAnimation(h!("Size"), &self.expr(h!("Vector2(Max(g.w - 1, 0), Max(g.h - 1, 0))"))?)?;
            line.StartAnimation(h!("CornerRadius"), &self.expr(h!("Vector2(Max(Min(g.r, Min(g.w, g.h) / 2) - 0.5, 0), Max(Min(g.r, Min(g.w, g.h) / 2) - 0.5, 0))"))?)?;
            let shape = c.CreateSpriteShapeWithGeometry(&line)?;
            shape.SetStrokeThickness(1.25)?;
            let rim_brush = c.CreateLinearGradientBrush()?;
            rim_brush.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 })?;
            rim_brush.SetEndPoint(Vector2 { X: 0.0, Y: 1.0 })?;
            let r0 = c.CreateColorGradientStopWithOffsetAndColor(0.0, zero)?;
            let r1 = c.CreateColorGradientStopWithOffsetAndColor(1.0, zero)?;
            rim_brush.ColorStops()?.Append(&r0)?;
            rim_brush.ColorStops()?.Append(&r1)?;
            shape.SetStrokeBrush(&rim_brush)?;
            rim_v.Shapes()?.Append(&shape)?;
            self.root.Children()?.InsertAbove(&rim_v, &self.rim)?;

            self.beat.replace(Some(BeatLayer {
                aura: aura_v,
                aura_stops: [s0, s1, s2],
                rim: rim_v,
                rim_stops: [r0, r1],
                color: Cell::new(Color::BLACK.alpha(0.0)),
                dark: Cell::new(!dark),
                first_color: Cell::new(true),
                active: Cell::new(false),
            }));
        }
        if let Some(b) = &*self.beat.borrow() {
            if b.color.get() != col || b.dark.get() != dark {
                let aura_cols = [ui_color(col.alpha(if dark { 0.34 } else { 0.24 })), ui_color(col.alpha(if dark { 0.11 } else { 0.08 })), ui_color(col.alpha(if dark { 0.28 } else { 0.20 }))];
                let rim_cols = [ui_color(col.alpha(if dark { 0.85 } else { 0.72 })), ui_color(col.alpha(if dark { 0.30 } else { 0.25 }))];
                let instant = b.first_color.replace(false) || crossfade.is_zero();
                let set_stop = |stop: &CompositionColorGradientStop, target: windows::UI::Color| -> Result<()> {
                    if instant {
                        stop.SetColor(target)
                    } else {
                        let a = c.CreateColorKeyFrameAnimation()?;
                        a.InsertKeyFrameWithEasingFunction(1.0, target, &ease(c)?)?;
                        a.SetDuration(span(crossfade))?;
                        stop.StartAnimation(h!("Color"), &a)
                    }
                };
                for (s, target) in b.aura_stops.iter().zip(aura_cols) {
                    set_stop(s, target)?;
                }
                for (s, target) in b.rim_stops.iter().zip(rim_cols) {
                    set_stop(s, target)?;
                }
                b.color.set(col);
                b.dark.set(dark);
            }
            let linear = c.CreateLinearEasingFunction()?;
            let dur = span(time.max(Duration::from_millis(1)));
            for (v, target) in [(b.aura.cast::<Visual>()?, aura), (b.rim.cast::<Visual>()?, rim)] {
                let a = c.CreateScalarKeyFrameAnimation()?;
                a.InsertKeyFrameWithEasingFunction(1.0, target.clamp(0.0, 1.0), &linear)?;
                a.SetDuration(dur)?;
                v.StartAnimation(h!("Opacity"), &a)?;
            }
            b.active.set(true);
        }
        if kick > 0.0 && !self.pressed.get() {
            let r = self.target().rect;
            self.root.SetCenterPoint(Vector3 { X: r.cx(), Y: r.cy(), Z: 0.0 })?;
            let peak = 1.0 + 0.022 * kick.clamp(0.0, 1.0);
            let e = ease(c)?;
            let a = c.CreateScalarKeyFrameAnimation()?;
            a.InsertKeyFrameWithEasingFunction(0.14, peak, &e)?;
            a.InsertKeyFrameWithEasingFunction(1.0, 1.0, &e)?;
            a.SetDuration(span(Duration::from_millis(180)))?;
            SIDES.iter().try_for_each(|n| self.root.StartAnimation(n, &a))?;
        }
        Ok(())
    }

    pub fn beat_off(&self, time: Duration) -> Result<()> {
        if let Some(b) = &*self.beat.borrow() {
            if b.active.replace(false) {
                fade(&b.aura, None, 0.0, time, Duration::ZERO)?;
                fade(&b.rim, None, 0.0, time, Duration::ZERO)?;
            }
        }
        Ok(())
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
    /// Put what has arrived where it belongs once more. A spring that runs while the screen is off can get
    /// stuck on its way, and nothing tells.
    pub fn settle(&self) -> Result<()> {
        let now = Instant::now();
        for (a, name) in self.values.borrow_mut().iter_mut().zip(NAMES) {
            if a.settled(now) {
                let to = a.target();
                drive(&self.gfx.compositor, &self.props, name, a, to, None, now)?;
            }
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
    /// Have all of it drawn again for a moment. Windows keeps the blur it has until something in front of
    /// it changes, even one that was made while other glass was open.
    pub fn freshen(&self) -> Result<()> {
        fade(&self.veil, Some(1.0), 0.0, Duration::from_millis(1500), Duration::ZERO)
    }
    /// Only what is in it can be seen, because it lies on glass that is there for several.
    pub fn bare(&self, on: bool, time: Duration) -> Result<()> {
        if self.bare.replace(on) == on {
            return Ok(());
        }
        let parts: [Visual; 4] = [self.shadow.cast()?, self.backdrop.cast()?, self.tint.cast()?, self.rim.cast()?];
        parts.iter().try_for_each(|v| fade(v, None, if on { 0.0 } else { 1.0 }, time, Duration::ZERO))
    }
    /// It ends where windows begin, so it throws no shadow on them.
    pub fn flat(&self) -> Result<()> {
        self.shadow.SetIsVisible(false)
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
    /// Rise towards the pointer by so many pixels; none to lie down again.
    pub fn lift(&self, by: (f32, f32), on: Option<Spring>) -> Result<()> {
        let was = self.lifted.replace(by);
        if was.0 != by.0 {
            go(&self.root, h!("Offset.X"), None, by.0, on, Duration::ZERO)?;
        }
        if was.1 != by.1 {
            go(&self.root, h!("Offset.Y"), None, by.1, on, Duration::ZERO)?;
        }
        Ok(())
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
        self.fade_out(time)?;
        zoom(&self.root, None, 0.96, time)
    }
    /// Appear in place. On its way out it turns around where it is.
    pub fn fade_in(&self, time: Duration) -> Result<()> {
        let from = (!self.leaving()).then_some(0.0);
        self.visible.set(true);
        self.fade_until.set(None);
        self.root.SetIsVisible(true)?;
        fade(&self.root, from, 1.0, time, Duration::ZERO)
    }
    pub fn fade_out(&self, time: Duration) -> Result<()> {
        self.visible.set(false);
        self.fade_until.set(Some(Instant::now() + time));
        fade(&self.root, None, 0.0, time, Duration::ZERO)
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
    fade_by(ease, v, from, to, time, delay)
}
/// Stays in sight for most of the time, for what should be seen leaving.
pub fn fade_late(v: &impl Interface, to: f32, time: Duration, delay: Duration) -> Result<()> {
    fade_by(|c| c.CreateCubicBezierEasingFunction(Vector2 { X: 0.4, Y: 0.0 }, Vector2 { X: 0.85, Y: 1.0 }), v, None, to, time, delay)
}
fn fade_by(ease: impl Fn(&Compositor) -> Result<CubicBezierEasingFunction>, v: &impl Interface, from: Option<f32>, to: f32, time: Duration, delay: Duration) -> Result<()> {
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
    go_at(o, name, from, to, on, after, None)
}
/// The same with a speed of its own to set out with.
pub fn go_at(o: &impl Interface, name: &HSTRING, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration, speed: Option<f32>) -> Result<()> {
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
    if let Some(v) = speed {
        a.SetInitialVelocity(v)?;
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

    fn alpha_at(px: &[u8], w: u32, x: u32, y: u32) -> u8 {
        px[((y * w + x) * 4 + 3) as usize]
    }

    #[test]
    fn backdrop_params_differentiate_all_finishes() {
        let p = |finish, blur, dark| backdrop_params(GlassLook { finish, blur, tint: 0.5 }, 1.25, dark);

        assert_eq!(p(Finish::Crystal, 0.0, true).opacity, 0.0);
        assert_eq!(p(Finish::Crystal, 2.0, true).opacity, 0.0);
        assert!(p(Finish::Crystal, 18.0, true).opacity > 0.0 && p(Finish::Crystal, 18.0, true).opacity < 0.20);
        assert!(p(Finish::Crystal, 48.0, true).opacity < 0.30);
        assert_eq!(p(Finish::Crystal, 48.0, true).sigma, 0.0);

        assert_eq!(p(Finish::Liquid, 0.0, true).opacity, 0.0);
        assert_eq!(p(Finish::Liquid, 0.0, true).sigma, 0.0);
        assert_eq!(p(Finish::Liquid, 18.0, true).opacity, 1.0);
        assert!(p(Finish::Liquid, 18.0, true).sigma > 0.0);
        assert!(p(Finish::Liquid, 36.0, true).sigma > p(Finish::Liquid, 18.0, true).sigma);
        assert!(p(Finish::Liquid, 18.0, true).saturation > p(Finish::Classic, 18.0, true).saturation);

        assert_eq!(p(Finish::Frosted, 0.0, true).opacity, 1.0);
        assert!(p(Finish::Frosted, 0.0, true).sigma > 0.0);
        assert!(p(Finish::Frosted, 18.0, true).sigma > p(Finish::Liquid, 18.0, true).sigma);
        assert!(p(Finish::Frosted, 18.0, true).saturation < 1.0);
        assert!(p(Finish::Frosted, 18.0, false).saturation < 1.0);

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
    fn shadow_pixels_is_strictly_zero_inside_glass_and_at_edges() {
        for (reach, corner, drop, strength) in
            [(18.0f32, 24.0f32, (0.0f32, 2.0f32), 0.76f32), (14.0, 20.0, (0.0, 1.5), 0.64), (14.0, 11.0, (0.0, -1.5), 0.68), (14.0, 20.0, (1.5, 0.0), 0.64), (14.0, 20.0, (-1.5, 0.0), 0.64)]
        {
            let lr = reach + drop.0.abs() + corner;
            let tb = reach + drop.1.abs() + corner;
            let w = (lr * 2.0).round() as u32 + 2;
            let h = (tb * 2.0).round() as u32 + 2;
            let px = shadow_pixels(w, h, reach, corner, drop, strength);

            let (gx0, gx1) = if drop.0 >= 0.0 { (reach, w as f32 - reach - drop.0) } else { (reach - drop.0, w as f32 - reach) };
            let (gy0, gy1) = if drop.1 >= 0.0 { (reach, h as f32 - reach - drop.1) } else { (reach - drop.1, h as f32 - reach) };
            for y in 0..h {
                for x in 0..w {
                    let a = alpha_at(&px, w, x, y);
                    if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                        assert_eq!(a, 0, "outer border pixel ({x}, {y}) must be transparent");
                    }
                    let d_glass = rounded_box_sdf(x as f32 + 0.5, y as f32 + 0.5, gx0, gy0, gx1, gy1, corner);
                    if d_glass <= 0.0 {
                        assert_eq!(a, 0, "interior pixel ({x}, {y}) with d_glass={d_glass} must be 0");
                    }
                }
            }
            let (out_x, out_y) = if drop.1 > 0.0 {
                (w / 2, (gy1 + 2.0) as u32)
            } else if drop.1 < 0.0 {
                (w / 2, (gy0 - 2.0) as u32)
            } else if drop.0 > 0.0 {
                ((gx1 + 2.0) as u32, h / 2)
            } else {
                ((gx0 - 2.0) as u32, h / 2)
            };
            assert!(alpha_at(&px, w, out_x, out_y) > 0, "expected positive shadow outside glass edge for drop={drop:?}");

            let softer = shadow_pixels(w, h, reach, corner, drop, strength * 0.4);
            assert!(alpha_at(&softer, w, out_x, out_y) < alpha_at(&px, w, out_x, out_y));
        }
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
