//! Inline `<svg>` rasterizer: walks the parsed SVG DOM subtree directly (no JS round-trip — SVG
//! children are ordinary elements in the DOM snapshot) and rasterizes the common SVG primitives into
//! a straight-alpha RGBA bitmap that the engine composites exactly like a decoded `<img>` / canvas.
//!
//! Pipeline: **parse → flatten → rasterize**.
//!   * *Parse*: read presentation attributes (and inline `style=`) for paint state (fill/stroke/
//!     widths/opacities/fill-rule), plus the per-shape geometry attributes and `transform=`.
//!   * *Flatten*: every shape becomes one or more polylines in user space — curves/arcs/circles/
//!     ellipses are tessellated to short segments. The current affine transform (viewBox scale +
//!     ancestor `transform`s) maps user space → device pixels before rasterization.
//!   * *Rasterize*: reuse canvas-style primitives — even-odd / nonzero scanline polygon fill and a
//!     thick-quad polyline stroke — over a transparent RGBA surface.
//!
//! ## Supported
//! - Container: `<svg>` with `width`/`height` (px or unitless) + `viewBox="minx miny w h"`.
//!   viewBox mapping honors every `preserveAspectRatio` alignment with `meet` and `slice`.
//! - Shapes: `<rect>` (x/y/width/height, rx/ry), `<circle>` (cx/cy/r), `<ellipse>` (cx/cy/rx/ry),
//!   `<line>`, `<polyline>`, `<polygon>`, `<path>`, `<text>` (x/y + text content).
//! - Path commands: M/m L/l H/h V/v C/c S/s Q/q T/t Z/z, **and A/a elliptical arcs** (flattened).
//! - Grouping: `<g>` applies its `transform` + inherited paint to children; paint inherits down the
//!   whole tree. `transform="translate|scale|rotate|matrix|skewX|skewY"` on any element.
//! - Paint: `fill` (color | `none`, default black), `stroke` (color | `none`), `stroke-width`
//!   (default 1), `stroke-linecap`, `stroke-linejoin`, `stroke-miterlimit`, `stroke-dasharray`, `fill-opacity` / `stroke-opacity` / `opacity`, `fill-rule` (nonzero | evenodd).
//!
//! - Pattern fills with user-space tile coordinates, including patternTransform.
//!
//! ## Skipped
//! Filters other than a single isotropic Gaussian blur, object-bounding-box patterns,
//! `currentColor` (treated as black), external stylesheet loading and percentage lengths
//! outside rectangle geometry.

use dom::{Document, NodeData, NodeId};
use layout::svg::geometry::{flatten_ellipse, flatten_path, flatten_rect, parse_transform, Affine};
use layout::svg::{attr, parse_len, parse_numbers};
pub(crate) use layout::svg::{intrinsic_ratio, intrinsic_size};
use paint::{Color, GlyphRasterizer};
use std::collections::HashMap;

use crate::canvas::parse_css_color_pub as parse_css_color;
use crate::font::SystemFont;
use crate::DecodedImage;

pub(crate) const MAX_DIM: u32 = 4096;
// Inherited paint state (cloned + overridden per element).
// ----------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, PartialEq)]
enum Join {
    Miter,
    Round,
    Bevel,
}

/// How a stroke ends, turns and repeats. Dash lengths are in user units.
#[derive(Clone)]
struct StrokeStyle {
    cap: Cap,
    join: Join,
    miter_limit: f32,
    dashes: std::rc::Rc<[f32]>,
    dash_offset: f32,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 4.,
            dashes: [].into(),
            dash_offset: 0.,
        }
    }
}

impl StrokeStyle {
    fn apply(&mut self, prop: impl Fn(&str) -> Option<String>) {
        let keyword = |name| prop(name).map(|v| v.trim().to_ascii_lowercase());
        match keyword("stroke-linecap").as_deref() {
            Some("butt") => self.cap = Cap::Butt,
            Some("round") => self.cap = Cap::Round,
            Some("square") => self.cap = Cap::Square,
            _ => {}
        }
        match keyword("stroke-linejoin").as_deref() {
            Some("miter") => self.join = Join::Miter,
            Some("round") => self.join = Join::Round,
            Some("bevel") => self.join = Join::Bevel,
            _ => {}
        }
        if let Some(limit) = prop("stroke-miterlimit").and_then(|v| v.trim().parse::<f32>().ok()) {
            if limit >= 0. {
                self.miter_limit = limit;
            }
        }
        if let Some(offset) = prop("stroke-dashoffset").as_deref().and_then(parse_len) {
            self.dash_offset = offset;
        }
        if let Some(value) = prop("stroke-dasharray").filter(|v| v != "inherit") {
            let lengths: Option<Vec<f32>> = if value.trim().eq_ignore_ascii_case("none") {
                Some(Vec::new())
            } else {
                // A comma needs a length on both sides.
                value
                    .split(',')
                    .map(|part| {
                        part.split_ascii_whitespace()
                            .map(|v| parse_len(v).filter(|v| *v >= 0.))
                            .collect::<Option<Vec<_>>>()
                            .filter(|lengths| !lengths.is_empty())
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(|parts| parts.concat())
            };
            // An invalid list is no declaration, so the inherited dashes stay.
            if let Some(mut lengths) = lengths {
                // `none` and a list without ink give a solid line.
                if lengths.iter().sum::<f32>() <= 0. {
                    lengths.clear();
                } else if lengths.len() % 2 == 1 {
                    lengths.extend_from_within(..);
                }
                self.dashes = lengths.into();
            }
        }
    }
}

#[derive(Clone)]
struct PaintState {
    fill: Option<Color>,   // None => fill:none
    stroke: Option<Color>, // None => stroke:none
    /// `fill="url(#id)"` reference (gradient). Takes precedence over `fill` when the id resolves to
    /// a gradient; otherwise `fill` is the solid fallback.
    fill_url: Option<String>,
    stroke_url: Option<String>,
    stroke_width: f32,
    stroke_style: StrokeStyle,
    /// The author's own measure of the current shape, which dashes are relative to.
    path_length: Option<f32>,
    fill_opacity: f32,
    stroke_opacity: f32,
    /// Group/element `opacity` accumulates multiplicatively down the tree.
    opacity: f32,
    evenodd: bool,
    /// In forced colors mode (and not forced-color-adjust:none), the element's forced `currentColor`
    /// — gradient stops authored with non-system colors resolve to it (so the gradient goes solid).
    force_stops: Option<(u8, u8, u8)>,
    /// The inherited `color` (for `currentColor` resolution) set via the `color` presentation
    /// attribute — which the CSS cascade does not currently carry into SVG painting.
    current_color: Option<Color>,
}

impl Default for PaintState {
    fn default() -> Self {
        PaintState {
            fill: Some(Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            }),
            stroke: None,
            fill_url: None,
            stroke_url: None,
            stroke_width: 1.0,
            stroke_style: StrokeStyle::default(),
            path_length: None,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            opacity: 1.0,
            evenodd: false,
            force_stops: None,
            current_color: None,
        }
    }
}

impl PaintState {
    /// The effective fill color, folding in fill-opacity and the accumulated element opacity.
    fn fill_color(&self) -> Option<Color> {
        self.fill
            .map(|c| apply_alpha(c, self.fill_opacity * self.opacity))
    }
    fn stroke_color(&self) -> Option<Color> {
        self.stroke
            .map(|c| apply_alpha(c, self.stroke_opacity * self.opacity))
    }
}

fn apply_alpha(c: Color, alpha: f32) -> Color {
    Color {
        a: ((c.a as f32) * alpha.clamp(0.0, 1.0))
            .round()
            .clamp(0.0, 255.0) as u8,
        ..c
    }
}

// ----------------------------------------------------------------------------------------------
// RGBA surface (transparent; straight-alpha source-over) + scanline fill + thick stroke.
// ----------------------------------------------------------------------------------------------

struct Surface {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Surface {
    fn new(w: u32, h: u32) -> Self {
        Surface {
            w,
            h,
            px: vec![0u8; (w as usize) * (h as usize) * 4],
        }
    }
    #[inline]
    fn blend(&mut self, x: i32, y: i32, c: Color) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || c.a == 0 {
            return;
        }
        let i = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        let d = &mut self.px[i..i + 4];
        if c.a == 255 || d[3] == 0 {
            // Opaque source, OR painting onto a still-transparent pixel: store the source color
            // straight (its own alpha). Avoids the straight-alpha darkening that source-over toward
            // a transparent-black backdrop would otherwise cause on the first paint.
            d[0] = c.r;
            d[1] = c.g;
            d[2] = c.b;
            d[3] = c.a;
            return;
        }
        let sa = c.a as u32;
        let ia = 255 - sa;
        d[0] = ((c.r as u32 * sa + d[0] as u32 * ia) / 255) as u8;
        d[1] = ((c.g as u32 * sa + d[1] as u32 * ia) / 255) as u8;
        d[2] = ((c.b as u32 * sa + d[2] as u32 * ia) / 255) as u8;
        d[3] = (sa + d[3] as u32 * ia / 255).min(255) as u8;
    }
}

/// Scanline-fill one or more (closed) subpaths in device space with `evenodd`/nonzero winding.
fn fill_subpaths(surf: &mut Surface, subpaths: &[Vec<(f32, f32)>], color: Color, evenodd: bool) {
    if color.a == 0 {
        return;
    }
    fill_sampled(surf, subpaths, evenodd, |_, _| color);
}

fn fill_sampled(
    surf: &mut Surface,
    subpaths: &[Vec<(f32, f32)>],
    evenodd: bool,
    sample: impl Fn(i32, i32) -> Color,
) {
    let mut miny = f32::MAX;
    let mut maxy = f32::MIN;
    for p in subpaths {
        for &(_, y) in p {
            miny = miny.min(y);
            maxy = maxy.max(y);
        }
    }
    if !miny.is_finite() || !maxy.is_finite() {
        return;
    }
    let y0 = miny.floor().max(0.0) as i32;
    let y1 = (maxy.ceil() as i32).min(surf.h as i32);
    if y1 <= y0 {
        return;
    }
    // Only visit edges that straddle this pixel centre. Interpolate from the
    // original endpoints so tall edges accumulate no rounding drift.
    // Bucket by the first covered pixel centre. Detailed curves often
    // contain thousands of segments shorter than a pixel. Skip those
    // between samples instead of sorting all of their endpoints.
    let mut starts = vec![usize::MAX; (y1 - y0) as usize];
    let mut edges = Vec::new();
    for poly in subpaths {
        let Some(&last) = poly.last() else { continue };
        let mut a = last;
        for &b in poly {
            if a.1 != b.1 && a.1.is_finite() && b.1.is_finite() {
                let low = a.1.min(b.1);
                let high = a.1.max(b.1);
                let first = ((low - 0.5).ceil() as i32).max(y0);
                if first < y1 && first as f32 + 0.5 < high {
                    let head = &mut starts[(first - y0) as usize];
                    edges.push((*head, (high, a, b)));
                    *head = edges.len() - 1;
                }
            }
            a = b;
        }
    }
    let mut active = Vec::new();
    let mut xs: Vec<(f32, i32)> = Vec::new();
    for (offset, mut edge) in starts.into_iter().enumerate() {
        let y = y0 + offset as i32;
        let py = y as f32 + 0.5;
        xs.clear();
        while edge != usize::MAX {
            let (next, segment) = edges[edge];
            active.push(segment);
            edge = next;
        }
        active.retain(|&(end, (ax, ay), (bx, by))| {
            if end <= py {
                return false;
            }
            let t = (py - ay) / (by - ay);
            let dir = if by > ay { 1 } else { -1 };
            xs.push((ax + t * (bx - ax), dir));
            true
        });
        xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if evenodd {
            let mut i = 0;
            while i + 1 < xs.len() {
                span(surf, xs[i].0, xs[i + 1].0, y, &sample);
                i += 2;
            }
        } else {
            // Nonzero: accumulate winding; a span is inside while the running count != 0.
            let mut wind = 0;
            let mut i = 0;
            while i < xs.len() {
                let prev = wind;
                wind += xs[i].1;
                if prev == 0 && wind != 0 {
                    // span starts at xs[i].0; find where winding returns to 0.
                    let start = xs[i].0;
                    let mut j = i + 1;
                    let mut w2 = wind;
                    while j < xs.len() && w2 != 0 {
                        w2 += xs[j].1;
                        j += 1;
                    }
                    if j >= 1 {
                        span(surf, start, xs[j - 1].0, y, &sample);
                    }
                    wind = w2;
                    i = j;
                    continue;
                }
                i += 1;
            }
        }
    }
}

#[inline]
fn span(surf: &mut Surface, sx: f32, ex: f32, y: i32, sample: &impl Fn(i32, i32) -> Color) {
    let sxi = sx.round().max(0.0) as i32;
    let exi = (ex.round() as i32).min(surf.w as i32);
    for x in sxi..exi {
        surf.blend(x, y, sample(x, y));
    }
}

fn line_length(pts: &[(f32, f32)], closed: bool) -> f32 {
    let close = closed.then(|| pts.first()).flatten();
    pts.iter()
        .zip(pts.iter().skip(1).chain(close))
        .map(|(a, b)| (b.0 - a.0).hypot(b.1 - a.1))
        .sum()
}

/// A stroke in device space. `dash_scale` maps dash lengths to device pixels.
struct Stroker<'a> {
    style: &'a StrokeStyle,
    half_width: f32,
    dash_scale: f32,
}

impl Stroker<'_> {
    /// Outline all segments, joins and caps with the same winding. Filled together they cover
    /// gaps on the outside of curves without blending translucent overlaps twice.
    fn outline(&self, pts: &[(f32, f32)], closed: bool) -> Vec<Vec<(f32, f32)>> {
        let mut parts = Vec::new();
        if self.style.dashes.is_empty() {
            self.line(&mut parts, pts, closed);
        } else {
            for (dash, closed) in self.dashes(pts, closed) {
                self.line(&mut parts, &dash, closed);
            }
        }
        parts
    }

    /// Cut a line into its visible dashes. One that covers a whole closed line stays closed.
    fn dashes(&self, pts: &[(f32, f32)], closed: bool) -> Vec<(Vec<(f32, f32)>, bool)> {
        let lengths: Vec<f32> = self
            .style
            .dashes
            .iter()
            .map(|v| v * self.dash_scale)
            .collect();
        let period: f32 = lengths.iter().sum();
        let close = closed.then(|| pts.first()).flatten();
        let line = || pts.iter().chain(close).copied();
        let total = line_length(pts, closed);
        // Dashes shorter than a fraction of a pixel look solid. Do not cut millions of them.
        // An author length of zero stretches them to infinity.
        if !(total / period).is_finite()
            || !period.is_finite()
            || total / period * lengths.len() as f32 > 100_000.
        {
            return vec![(pts.to_vec(), closed)];
        }
        let mut left = (self.style.dash_offset * self.dash_scale).rem_euclid(period);
        let mut index = 0;
        // A zero-length dash at the start is still a dot.
        while left > lengths[index] || left > 0. && left == lengths[index] {
            left -= lengths[index];
            index = (index + 1) % lengths.len();
        }
        let mut left = lengths[index] - left;
        let mut dashes = Vec::new();
        let mut dash: Vec<(f32, f32)> = Vec::new();
        for (a, b) in line().zip(line().skip(1)) {
            let length = (b.0 - a.0).hypot(b.1 - a.1);
            let mut at = 0.;
            let point = |at: f32| {
                let t = if length > 0. { at / length } else { 0. };
                (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
            };
            while length - at > left {
                at += left;
                if index % 2 == 0 {
                    if dash.is_empty() {
                        dash.push(point(at - left));
                    }
                    // A dot keeps a trace of the direction, which its caps follow.
                    let end = if lengths[index] > 0. || self.style.cap == Cap::Butt {
                        at
                    } else {
                        (at + 0.01).min(length)
                    };
                    dash.push(point(end));
                    dashes.push((std::mem::take(&mut dash), false));
                }
                index = (index + 1) % lengths.len();
                left = lengths[index];
            }
            left -= length - at;
            if index % 2 == 0 {
                if dash.is_empty() {
                    dash.push(point(at));
                }
                dash.push(b);
            }
        }
        if dash.len() > 1 {
            // On a closed line, a dash that reaches the start turns the corner into the first one.
            let start = closed.then(|| pts.first()).flatten();
            match dashes.first() {
                Some((first, _)) if first.first() == start => dash.extend(dashes.remove(0).0),
                None if dash.first() == start => return vec![(pts.to_vec(), true)],
                _ => {}
            }
            dashes.push((dash, false));
        }
        dashes
    }

    fn line(&self, parts: &mut Vec<Vec<(f32, f32)>>, pts: &[(f32, f32)], closed: bool) {
        let hw = self.half_width;
        let mut first = None;
        let mut previous = None;
        for k in 0..pts.len().saturating_sub(usize::from(!closed)) {
            let (ax, ay) = pts[k];
            let (bx, by) = pts[(k + 1) % pts.len()];
            let dx = bx - ax;
            let dy = by - ay;
            let len = (dx * dx + dy * dy).sqrt();
            if len <= 1e-4 {
                continue;
            }
            let normal = (-dy / len, dx / len);
            first.get_or_insert(((ax, ay), normal));
            if let Some((_, prev)) = previous {
                self.join(parts, (ax, ay), prev, normal);
            }
            previous = Some(((bx, by), normal));
            let (nx, ny) = (normal.0 * hw, normal.1 * hw);
            parts.push(vec![
                (ax + nx, ay + ny),
                (bx + nx, by + ny),
                (bx - nx, by - ny),
                (ax - nx, ay - ny),
            ]);
        }
        match (first, previous) {
            (Some((_, start)), Some((_, last))) if closed => self.join(parts, pts[0], last, start),
            (Some((start, normal)), Some((end, last))) => {
                self.cap(parts, end, last);
                self.cap(parts, start, (-normal.0, -normal.1));
            }
            // A zero-length line has no direction, but its caps still draw a dot.
            _ => {
                if let Some(&dot) = pts.first().filter(|_| closed || pts.len() > 1) {
                    self.cap(parts, dot, (0., 1.));
                    self.cap(parts, dot, (0., -1.));
                }
            }
        }
    }

    /// Extend the end of a line. `n` is the unit normal of a segment that points out of the line.
    fn cap(&self, parts: &mut Vec<Vec<(f32, f32)>>, (x, y): (f32, f32), n: (f32, f32)) {
        let hw = self.half_width;
        let at = |u: f32, v: f32| (x + (n.0 * u + n.1 * v) * hw, y + (n.1 * u - n.0 * v) * hw);
        match self.style.cap {
            Cap::Butt => {}
            Cap::Square => parts.push(vec![at(1., 0.), at(1., 1.), at(-1., 1.), at(-1., 0.)]),
            Cap::Round => {
                let steps = self.arc_steps(std::f32::consts::PI);
                parts.push(
                    (0..=steps)
                        .map(|i| {
                            let angle = std::f32::consts::PI * i as f32 / steps as f32;
                            at(angle.cos(), angle.sin())
                        })
                        .collect(),
                );
            }
        }
    }

    /// Segments that keep a round edge within a tenth of a pixel of the true arc.
    fn arc_steps(&self, angle: f32) -> usize {
        let step = 2. * (1. - 0.1 / self.half_width.max(0.2)).acos();
        (angle / step).ceil().clamp(2., 64.) as usize
    }

    fn join(
        &self,
        parts: &mut Vec<Vec<(f32, f32)>>,
        (x, y): (f32, f32),
        a: (f32, f32),
        b: (f32, f32),
    ) {
        let turn = a.0 * b.1 - a.1 * b.0;
        let cos = a.0 * b.0 + a.1 * b.1;
        if turn == 0.0 && cos > 0. {
            return;
        }
        let offset = if turn > 0. {
            -self.half_width
        } else {
            self.half_width
        };
        let mut join = vec![(x, y), (x + a.0 * offset, y + a.1 * offset)];
        // The squared miter ratio is 2 / (1 + cos(turn)). Flattened curves meet at
        // shallow angles, where a miter and an arc cover the same pixels.
        let denom = 1.0 + cos;
        let shallow = cos > 0.97;
        let limit = self.style.miter_limit;
        if self.style.join == Join::Round && !shallow {
            // An exact reversal has no side. Go around the end of the line, as `offset` does.
            let angle = if turn == 0. {
                -std::f32::consts::PI
            } else {
                turn.atan2(cos)
            };
            let steps = self.arc_steps(angle.abs());
            for i in 1..steps {
                let (sin, cos) = (angle * i as f32 / steps as f32).sin_cos();
                let n = (a.0 * cos - a.1 * sin, a.0 * sin + a.1 * cos);
                join.push((x + n.0 * offset, y + n.1 * offset));
            }
        } else if shallow
            || self.style.join == Join::Miter && denom > 0. && 2. <= denom * limit * limit
        {
            let scale = offset / denom;
            join.push((x + (a.0 + b.0) * scale, y + (a.1 + b.1) * scale));
        }
        join.push((x + b.0 * offset, y + b.1 * offset));
        if turn > 0.0 {
            join.reverse();
        }
        parts.push(join);
    }
}

// ----------------------------------------------------------------------------------------------
// Attribute helpers.
// ----------------------------------------------------------------------------------------------

/// Number attribute (strips a trailing `px`); default `d`.
fn num_attr(el: &dom::ElementData, name: &str, d: f32) -> f32 {
    attr(el, name)
        .map(|s| parse_len(s).unwrap_or(d))
        .unwrap_or(d)
}

/// Look up a presentation property: inline `style="..."` wins over the attribute of the same name.
fn prop<'a>(el: &'a dom::ElementData, name: &str, style: &'a Option<String>) -> Option<String> {
    if let Some(st) = style {
        if let Some(v) = style_prop(st, name) {
            return Some(v);
        }
    }
    attr(el, name).map(|s| s.trim().to_string())
}

fn style_prop(style: &str, name: &str) -> Option<String> {
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Resolve a paint value (`fill`/`stroke`): `none` → None paint; otherwise parse the color.
fn resolve_paint(val: &str, inherited: Option<Color>, current: Option<Color>) -> Option<Color> {
    let v = val.trim();
    if v.eq_ignore_ascii_case("none") {
        return None;
    }
    // `currentColor` resolves to the element's `color` property (not the inherited fill/stroke).
    if v.eq_ignore_ascii_case("currentcolor") {
        return current.or(inherited);
    }
    if v.eq_ignore_ascii_case("inherit") {
        return inherited;
    }
    // url(#...) paint reference: use the explicit fallback after it when present, else (an
    // unresolved reference with no fallback) the paint is `none`.
    if v.starts_with("url(") {
        return match paint_url_fallback(v) {
            Some(fb) => resolve_paint(&fb, inherited, current),
            None => None,
        };
    }
    parse_css_color(v).or(inherited)
}

type StyleMap = std::collections::HashMap<NodeId, style::ComputedStyle>;

/// Apply this element's presentation attributes/style onto an inherited paint state. `cs` is the
/// element's cascaded style (CSS `fill`/`stroke` override presentation attributes; forced colors
/// maps a painted fill/stroke to the element's `currentColor`, which the cascade already forced).
fn apply_paint(
    el: &dom::ElementData,
    cs: Option<&style::ComputedStyle>,
    mut st: PaintState,
) -> PaintState {
    let style = attr(el, "style").map(|s| s.to_string());
    let paint = |name| {
        let value = prop(el, name, &style)?;
        Some(if let Some(cs) = cs.filter(|_| value.contains("var(")) {
            style::resolve_declaration_value(name, &value, &cs.custom_props)
        } else {
            value
        })
    };
    // SVG `currentColor` resolves to the element's CSS `color` property. Inside a visited link, the
    // computed LinkText is mapped to VisitedText for painting (matching the painter's text mapping).
    let cur_rgb = cs.map(|c| {
        if c.visited_link && c.color == (0, 0, 238) {
            (85, 26, 139) // VisitedText
        } else {
            c.color
        }
    });
    let cascade_current = cur_rgb.map(|(r, g, b)| Color { r, g, b, a: 255 });
    // The `color` presentation attribute updates the inherited current color (the cascade doesn't
    // carry SVG presentation attributes). Track it through the PaintState so `currentColor` on this
    // element and its descendants resolves correctly.
    if let Some(v) = paint("color") {
        let base = st.current_color.or(cascade_current);
        if let Some(c) = resolve_paint(&v, base, base) {
            st.current_color = Some(c);
        }
    }
    let current = st.current_color.or(cascade_current);
    if let Some(v) = paint("fill") {
        if let Some(id) = paint_url_id(&v) {
            // A `url(#id)` paint (gradient/pattern): remember the ref. If it doesn't resolve to a
            // gradient we support, use the explicit fallback paint when given (e.g.
            // `url(#x) currentColor`), else a gray solid so the shape stays visible.
            st.fill_url = Some(id);
            // If the reference doesn't resolve to a gradient we support, use the explicit fallback
            // paint when given (`url(#x) green`), else `none` (an unresolved reference paints nothing).
            st.fill = match paint_url_fallback(&v) {
                Some(fb) => resolve_paint(&fb, st.fill, current),
                None => None,
            };
        } else {
            st.fill_url = None;
            st.fill = resolve_paint(&v, st.fill, current);
        }
    }
    if let Some(v) = paint("stroke") {
        st.stroke_url = paint_url_id(&v);
        st.stroke = if st.stroke_url.is_some() {
            paint_url_fallback(&v).and_then(|fb| resolve_paint(&fb, st.stroke, current))
        } else {
            resolve_paint(&v, st.stroke, current)
        };
    }
    if let Some(v) = prop(el, "stroke-width", &style) {
        if let Some(w) = parse_len(&v).filter(|w| *w >= 0.) {
            st.stroke_width = w;
        }
    }
    st.stroke_style.apply(|name| prop(el, name, &style));
    st.path_length = attr(el, "pathLength")
        .and_then(|v| v.trim().parse().ok())
        .filter(|v| *v >= 0.);
    if let Some(v) = prop(el, "fill-opacity", &style) {
        if let Ok(o) = v.trim().parse::<f32>() {
            st.fill_opacity = o.clamp(0.0, 1.0);
        }
    }
    if let Some(v) = prop(el, "stroke-opacity", &style) {
        if let Ok(o) = v.trim().parse::<f32>() {
            st.stroke_opacity = o.clamp(0.0, 1.0);
        }
    }
    if let Some(v) = prop(el, "opacity", &style) {
        if let Ok(o) = v.trim().parse::<f32>() {
            st.opacity *= o.clamp(0.0, 1.0);
        }
    }
    if let Some(v) = prop(el, "fill-rule", &style) {
        st.evenodd = v.trim().eq_ignore_ascii_case("evenodd");
    }
    // CSS `fill`/`stroke` (from author `<style>` rules / inline `style`, resolved by the cascade)
    // override the SVG presentation attributes above.
    if let Some(cs) = cs {
        let (cr, cg, cb) = cur_rgb.unwrap_or(cs.color);
        if let Some(extra) = &cs.extra_colors {
            if let Some(&style::Rgba { r, g, b, a }) = extra.get("fill") {
                st.fill = Some(Color { r, g, b, a });
                st.fill_url = None;
            }
            if let Some(&style::Rgba { r, g, b, a }) = extra.get("stroke") {
                st.stroke_url = None;
                st.stroke = Some(Color { r, g, b, a });
            }
        }
        // `fill/stroke: currentColor` follows the element's (possibly forced) color, not the value
        // frozen at cascade time.
        if cs.svg_fill_current {
            st.fill = Some(Color {
                r: cr,
                g: cg,
                b: cb,
                a: cs.color_alpha,
            });
            st.fill_url = None;
        }
        if cs.svg_stroke_current {
            st.stroke_url = None;
            st.stroke = Some(Color {
                r: cr,
                g: cg,
                b: cb,
                a: cs.color_alpha,
            });
        }
        // Explicitly unpainted CSS paths (e.g. an open outline) must not
        // acquire the default black fill when the path closes for filling.
        if let Some(fill) = cs.extra_properties.get("fill") {
            st.fill_url = paint_url_id(fill);
            st.fill = resolve_paint(fill, st.fill, current);
        }
        // Forced colors: a painted fill/stroke resolves to the element's (already-forced)
        // currentColor, unless the element opted out with forced-color-adjust:none. A `url()` paint
        // (gradient/pattern) is left alone — its own stops carry the forced/system colors.
        if style::forced_colors_active() && !cs.forced_color_adjust_off {
            let cc = Color {
                r: cr,
                g: cg,
                b: cb,
                a: 255,
            };
            if st.fill.is_some() && st.fill_url.is_none() {
                st.fill = Some(cc);
            }
            if st.stroke.is_some() {
                st.stroke = Some(cc);
            }
            st.force_stops = Some((cr, cg, cb));
        } else {
            st.force_stops = None;
        }
    }
    st
}

// ----------------------------------------------------------------------------------------------
// Recursive renderer over the SVG DOM subtree.
// ----------------------------------------------------------------------------------------------

/// Rasterize an inline `<svg>` DOM subtree into an RGBA [`DecodedImage`] of `out_w`×`out_h` device
/// pixels (the box's content size). Walks the subtree directly; honors `viewBox`, transforms, and
/// inherited paint.
pub fn rasterize_svg(
    doc: &Document,
    svg_id: NodeId,
    out_w: u32,
    out_h: u32,
    font: Option<&SystemFont>,
    styles: Option<&StyleMap>,
) -> DecodedImage {
    rasterize_region(doc, svg_id, RasterRegion::full(out_w, out_h), font, styles)
}

/// The surface can cover just a window into a larger SVG viewport. Keep
/// viewBox fitting and percentage lengths relative to the full viewport.
pub(crate) struct RasterRegion {
    pub size: (u32, u32),
    pub viewport: (f32, f32),
    pub offset: (f32, f32),
}

impl RasterRegion {
    pub fn full(w: u32, h: u32) -> Self {
        let size = (w.clamp(1, MAX_DIM), h.clamp(1, MAX_DIM));
        Self {
            size,
            viewport: (size.0 as f32, size.1 as f32),
            offset: (0., 0.),
        }
    }
}

pub(crate) fn rasterize_region(
    doc: &Document,
    svg_id: NodeId,
    region: RasterRegion,
    font: Option<&SystemFont>,
    styles: Option<&StyleMap>,
) -> DecodedImage {
    // Standalone SVG images do not have the embedding document's cascade.
    // Apply their own style elements without fetching external resources.
    let embedded = if styles.is_none() {
        let sheets = crate::collect_inline_stylesheets(doc, "about:blank");
        (!sheets.is_empty()).then(|| style::cascade(doc, &sheets))
    } else {
        None
    };
    rasterize_with_ids(
        &SvgIds::new(doc),
        svg_id,
        region,
        font,
        styles.or(embedded.as_ref()),
        styles.is_none(),
    )
}

pub(crate) fn rasterize_with_ids(
    ids: &SvgIds<'_>,
    svg_id: NodeId,
    region: RasterRegion,
    font: Option<&SystemFont>,
    styles: Option<&StyleMap>,
    standalone: bool,
) -> DecodedImage {
    let doc = ids.doc;
    let (out_w, out_h) = region.size;
    let (vw, vh) = region.viewport;
    let mut surf = Surface::new(out_w, out_h);

    let el = match &doc.get(svg_id).data {
        // A zero viewBox extent disables rendering, even for percentage geometry.
        NodeData::Element(e)
            if !attr(e, "viewbox")
                .map(parse_numbers)
                .as_deref()
                .is_some_and(empty_viewbox) =>
        {
            e
        }
        _ => {
            return DecodedImage {
                half: Default::default(),
                vector_size: None,
                svg_bytes: None,
                animation: None,
                rgba: surf.px,
                w: out_w,
                h: out_h,
            }
        }
    };

    // Map the root SVG viewport to device pixels.
    let (base, viewport) = if standalone && attr(el, "viewbox").is_none() {
        // Sampling a large image into a bounded bitmap must preserve the
        // drawing's coordinate space, including percentage geometry.
        let scale = |axis, extent: f32| {
            attr(el, axis)
                .and_then(parse_len)
                .filter(|v| *v > 0.)
                .map_or(1., |v| extent / v)
        };
        let base = Affine::scale(scale("width", vw), scale("height", vh));
        (base, (vw / base.a, vh / base.d))
    } else {
        viewbox_mapping(el, vw, vh)
    };

    let root_state = apply_paint(
        el,
        styles.and_then(|m| m.get(&svg_id)),
        PaintState::default(),
    );
    let mut context = RenderContext {
        ids,
        font,
        styles,
        viewport,
        active: Vec::new(),
        clipping: false,
        pattern_pixels: MAX_DIM * MAX_DIM,
    };
    // Bound supersampling to small inline and standalone artwork. Magnify the final
    // transform, keeping SVG lengths and the viewport in user space.
    let base = Affine::translate(region.offset.0, region.offset.1).then(base);
    if out_w <= 128 && out_h <= 128 && attr(el, "shape-rendering") != Some("crispEdges") {
        // An eighth-pixel step preserves narrow stems on toolbar icons.
        // Keep their intermediate surfaces within the existing 512px cap.
        let scale = if out_w.max(out_h) <= 32 { 8 } else { 4 };
        let mut high = Surface::new(out_w * scale, out_h * scale);
        let magnified = Affine::scale(scale as f32, scale as f32).then(base);
        render_children(
            doc,
            svg_id,
            magnified,
            &root_state,
            &mut high,
            &mut context,
            0,
        );
        resolve_coverage(&high, &mut surf, scale as usize);
    } else {
        render_children(doc, svg_id, base, &root_state, &mut surf, &mut context, 0);
    }

    DecodedImage {
        half: Default::default(),
        vector_size: None,
        svg_bytes: None,
        animation: None,
        rgba: surf.px,
        w: out_w,
        h: out_h,
    }
}

/// Average coverage and alpha-weighted colors over each sample grid.
fn resolve_coverage(high: &Surface, out: &mut Surface, scale: usize) {
    let samples = (scale * scale) as u32;
    let stride = high.w as usize * 4;
    for (y, row) in out.px.chunks_exact_mut(out.w as usize * 4).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let mut rgb = [0u32; 3];
            let mut alpha = 0;
            for dy in 0..scale {
                let i = (y * scale + dy) * stride + x * scale * 4;
                for sample in high.px[i..i + scale * 4].as_chunks::<4>().0 {
                    let a = u32::from(sample[3]);
                    alpha += a;
                    for c in 0..3 {
                        rgb[c] += u32::from(sample[c]) * a;
                    }
                }
            }
            if alpha >= samples / 2 {
                // Smaller coverage rounds to transparent.
                for c in 0..3 {
                    pixel[c] = ((rgb[c] + alpha / 2) / alpha) as u8;
                }
                pixel[3] = ((alpha + samples / 2) / samples) as u8;
            }
        }
    }
}

fn empty_viewbox(vb: &[f32]) -> bool {
    vb.len() == 4 && (vb[2] == 0. || vb[3] == 0.)
}

/// Parse `preserveAspectRatio` into the share of free space before the content on each axis, or
/// `None` to stretch, and whether to slice. An invalid part invalidates the whole value, which
/// then means xMidYMid meet.
fn parse_aspect(value: &str) -> (Option<(f32, f32)>, bool) {
    const DEFAULT: (Option<(f32, f32)>, bool) = (Some((0.5, 0.5)), false);
    let mut parts = value.split_ascii_whitespace();
    let align = match parts.next() {
        Some("none") => None,
        Some("xMinYMin") => Some((0., 0.)),
        Some("xMidYMin") => Some((0.5, 0.)),
        Some("xMaxYMin") => Some((1., 0.)),
        Some("xMinYMid") => Some((0., 0.5)),
        Some("xMidYMid") => Some((0.5, 0.5)),
        Some("xMaxYMid") => Some((1., 0.5)),
        Some("xMinYMax") => Some((0., 1.)),
        Some("xMidYMax") => Some((0.5, 1.)),
        Some("xMaxYMax") => Some((1., 1.)),
        _ => return DEFAULT,
    };
    let slice = match parts.next() {
        None | Some("meet") => false,
        Some("slice") => true,
        _ => return DEFAULT,
    };
    if parts.next().is_some() {
        return DEFAULT;
    }
    (align, slice)
}

/// The scale and offset that fit `content` into `space` under a `preserveAspectRatio` value.
fn fit_aspect(aspect: &str, content: (f32, f32), space: (f32, f32)) -> ((f32, f32), (f32, f32)) {
    let (sx, sy) = (space.0 / content.0, space.1 / content.1);
    let (align, slice) = parse_aspect(aspect);
    let Some((x, y)) = align else {
        return ((sx, sy), (0., 0.));
    };
    let scale = if slice { sx.max(sy) } else { sx.min(sy) };
    let offset = (
        (space.0 - scale * content.0) * x,
        (space.1 - scale * content.1) * y,
    );
    ((scale, scale), offset)
}

/// Map user space to the viewport and return the reference size for
/// percentage lengths. Letterboxing leaves the viewBox dimensions intact.
fn viewbox_mapping(el: &dom::ElementData, out_w: f32, out_h: f32) -> (Affine, (f32, f32)) {
    if let Some(vb) = attr(el, "viewbox").map(parse_numbers) {
        if vb.len() == 4 && vb[2] > 0.0 && vb[3] > 0.0 {
            let (minx, miny, vw, vh) = (vb[0], vb[1], vb[2], vb[3]);
            let aspect = attr(el, "preserveaspectratio").unwrap_or_default();
            let ((sx, sy), (tx, ty)) = fit_aspect(aspect, (vw, vh), (out_w, out_h));
            // translate(tx,ty) ∘ scale(s) ∘ translate(-minx,-miny)
            return (
                Affine::translate(tx, ty)
                    .then(Affine::scale(sx, sy))
                    .then(Affine::translate(-minx, -miny)),
                (vw, vh),
            );
        }
    }
    (Affine::identity(), (out_w, out_h))
}

/// External SVG documents are inert and scoped to one page. Fetch during
/// resource discovery, never from the rasterizer or a nested sprite.
#[derive(Default)]
pub(crate) struct SpriteSheets {
    sheets: HashMap<String, Option<Document>>,
    uses: HashMap<NodeId, String>,
}

fn sprite_url(page: &str, base: &str, path: &str) -> Option<String> {
    let page = wurl::Url::parse(page).ok()?;
    let base = wurl::Url::parse(base).ok()?;
    let url = wurl::Url::parse_with_base(path, &base).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.origin() == page.origin()
        && url.username().is_empty()
        && url.password().is_empty())
    .then(|| url.href())
}

fn fetch_sprite(url: &str) -> Option<Document> {
    // Avoid following redirects across origins, including via the body cache.
    let response = net::request_ext(
        "GET",
        url,
        None,
        &[],
        net::RequestOpts {
            follow_redirects: false,
            ..Default::default()
        },
    )
    .ok()?;
    if !(200..300).contains(&response.status)
        || !response
            .content_type
            .split(';')
            .next()?
            .trim()
            .eq_ignore_ascii_case("image/svg+xml")
    {
        return None;
    }
    Some(html::parse(std::str::from_utf8(&response.body).ok()?))
}

impl SpriteSheets {
    pub(crate) fn refresh(&mut self, doc: &Document, base: &str, page: &str) {
        self.discover(doc, base, page);
        self.load_pending();
    }

    pub(crate) fn discover(&mut self, doc: &Document, base: &str, page: &str) -> bool {
        self.uses.clear();
        let mut pending = vec![(doc.root(), false)];
        let mut live = std::collections::HashSet::new();
        while let Some((id, mut in_svg)) = pending.pop() {
            let node = doc.get(id);
            if let NodeData::Element(el) = &node.data {
                in_svg |= el.tag.eq_ignore_ascii_case("svg");
                pending.extend(node.children.iter().rev().map(|&child| (child, in_svg)));
                if !in_svg || !el.tag.eq_ignore_ascii_case("use") {
                    continue;
                }
                let Some((path, fragment)) = attr(el, "href")
                    .or_else(|| attr(el, "xlink:href"))
                    .and_then(|href| href.trim().split_once('#'))
                else {
                    continue;
                };
                if path.is_empty() || fragment.is_empty() {
                    continue;
                }
                if let Some(url) = sprite_url(page, base, path) {
                    if live.len() < crate::MAX_SPRITE_SHEETS || live.contains(&url) {
                        live.insert(url.clone());
                        self.uses.insert(id, url);
                    }
                }
            } else {
                pending.extend(node.children.iter().rev().map(|&child| (child, in_svg)));
            }
        }
        self.sheets.retain(|url, _| live.contains(url));
        self.sheets.len() != live.len()
    }

    pub(crate) fn load_pending(&mut self) {
        for url in self.uses.values() {
            if !self.sheets.contains_key(url) {
                self.sheets.insert(url.clone(), fetch_sprite(url));
            }
        }
    }
}

/// Share one lazy fragment index across the SVGs in a layout pass. Borrowing
/// the document prevents retaining stale entries across DOM mutations.
pub(crate) struct SvgIds<'a> {
    pub(crate) images: Option<&'a crate::PageImages>,
    doc: &'a Document,
    sheets: HashMap<&'a str, SvgIds<'a>>,
    uses: Option<&'a HashMap<NodeId, String>>,
    index: std::cell::OnceCell<std::collections::HashMap<&'a str, NodeId>>,
}

impl<'a> SvgIds<'a> {
    pub(crate) fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            images: None,
            sheets: HashMap::new(),
            uses: None,
            index: Default::default(),
        }
    }

    pub(crate) fn attach_sprites(&mut self, sprites: &'a SpriteSheets) {
        self.uses = Some(&sprites.uses);
        for (url, doc) in &sprites.sheets {
            if let Some(doc) = doc {
                self.sheets.insert(url, Self::new(doc));
            }
        }
    }

    fn find(&self, id: &str) -> Option<NodeId> {
        self.index
            .get_or_init(|| {
                // Visit connected nodes in tree order. A later duplicate or a
                // detached template clone must never shadow the first match.
                let mut index = std::collections::HashMap::new();
                let mut pending = vec![self.doc.root()];
                while let Some(node) = pending.pop() {
                    let entry = self.doc.get(node);
                    if let NodeData::Element(el) = &entry.data {
                        if let Some(key) = el.id() {
                            index.entry(key).or_insert(node);
                        }
                    }
                    pending.extend(entry.children.iter().rev().copied());
                }
                index
            })
            .get(id)
            .copied()
    }
}

struct RenderContext<'a, 'doc> {
    ids: &'a SvgIds<'doc>,
    font: Option<&'a SystemFont>,
    styles: Option<&'a StyleMap>,
    // Percentage lengths use the nearest SVG viewport in local user units.
    viewport: (f32, f32),
    // Only references on the current branch are active. Siblings may reuse a resource.
    active: Vec<NodeId>,
    clipping: bool,
    // Bound the combined allocation of nested pattern tiles.
    pattern_pixels: u32,
}

/// Recurse over an element's children, rendering each shape / group. `depth` guards runaway nesting.
fn render_children(
    doc: &Document,
    parent: NodeId,
    m: Affine,
    state: &PaintState,
    surf: &mut Surface,
    context: &mut RenderContext,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    for &child in &doc.get(parent).children {
        render_element(doc, child, m, state, surf, context, depth);
    }
}

/// Render a single SVG element (and its subtree) at the current transform `m` + inherited paint.
/// SVG conditional processing: an element renders only when its `requiredExtensions` /
/// `systemLanguage` (and the always-true-in-SVG2 `requiredFeatures`) are satisfied. We support no
/// extensions, so any non-empty `requiredExtensions` fails; `systemLanguage` matches the UA's `en`.
fn conditional_ok(el: &dom::ElementData) -> bool {
    if let Some(re) = attr(el, "requiredExtensions") {
        if !re.trim().is_empty() {
            return false;
        }
    }
    if let Some(sl) = attr(el, "systemLanguage") {
        let ok = sl.split(',').any(|t| {
            let t = t.trim().to_ascii_lowercase();
            t == "en" || t.starts_with("en-")
        });
        if !ok {
            return false;
        }
    }
    true
}

/// Render an element, applying `clip-path` / `mask` if present: the element's output is rendered to
/// a temporary surface, intersected with the clip coverage / mask luminance, then composited.
fn render_element(
    doc: &Document,
    child: NodeId,
    m: Affine,
    state: &PaintState,
    surf: &mut Surface,
    context: &mut RenderContext,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let (clip_id, mask_id, child_m, blend, blur) = match &doc.get(child).data {
        NodeData::Element(el) => {
            let style = attr(el, "style").map(|s| s.to_string());
            let url_of = |name: &str| {
                prop(el, name, &style).and_then(|v| {
                    if v.trim().eq_ignore_ascii_case("none") {
                        None
                    } else {
                        paint_url_id(&v)
                    }
                })
            };
            let cm = match attr(el, "transform") {
                Some(t) => m.then(parse_transform(t)),
                None => m,
            };
            let blend = match prop(el, "mix-blend-mode", &style).as_deref() {
                Some("screen") => Some(Blend::Screen),
                Some("multiply") => Some(Blend::Multiply),
                Some("soft-light") => Some(Blend::SoftLight),
                _ => None,
            };
            let blur = url_of("filter").and_then(|id| blur_sigma(context.ids, &id, cm));
            (url_of("clip-path"), url_of("mask"), cm, blend, blur)
        }
        _ => (None, None, m, None, None),
    };
    if clip_id.is_none() && mask_id.is_none() && blend.is_none() && blur.is_none() {
        render_element_body(doc, child, m, state, surf, context, depth);
        return;
    }
    let mut temp = Surface::new(surf.w, surf.h);
    render_element_body(doc, child, m, state, &mut temp, context, depth);
    if let Some(sigma) = blur {
        blur_surface(&mut temp, sigma);
    }
    if let Some(id) = clip_id {
        apply_clip(&mut temp, doc, &id, child_m, context, depth + 1);
    }
    if let Some(id) = mask_id {
        apply_mask(&mut temp, doc, &id, child_m, context, depth + 1);
    }
    composite_over(surf, &temp, blend);
}

/// Multiply each pixel's alpha in `temp` by the coverage of a `<clipPath>` (rendered in white).
fn apply_clip(
    temp: &mut Surface,
    doc: &Document,
    clip_id: &str,
    m: Affine,
    context: &mut RenderContext,
    depth: usize,
) {
    let cid = match context.ids.find(clip_id) {
        Some(n) => n,
        None => return,
    };
    if !matches!(&doc.get(cid).data, NodeData::Element(e) if e.tag.eq_ignore_ascii_case("clippath"))
    {
        // An invalid clip-path reference makes the element not render at all.
        for i in (3..temp.px.len()).step_by(4) {
            temp.px[i] = 0;
        }
        return;
    }
    // Ignore only the cyclic reference. The shape still contributes its silhouette.
    if context.active.contains(&cid) {
        return;
    }
    let mut mask = Surface::new(temp.w, temp.h);
    let white = PaintState {
        fill: Some(Color {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        }),
        stroke: None,
        fill_url: None,
        stroke_url: None,
        ..PaintState::default()
    };
    context.active.push(cid);
    let clipping = context.clipping;
    context.clipping = true;
    render_children(doc, cid, m, &white, &mut mask, context, depth);
    context.clipping = clipping;
    context.active.pop();
    for i in (0..temp.px.len()).step_by(4) {
        let cov = mask.px[i + 3] as u32;
        temp.px[i + 3] = (temp.px[i + 3] as u32 * cov / 255) as u8;
    }
}

/// Multiply each pixel's alpha in `temp` by the luminance×alpha of a `<mask>`.
fn apply_mask(
    temp: &mut Surface,
    doc: &Document,
    mask_id: &str,
    m: Affine,
    context: &mut RenderContext,
    depth: usize,
) {
    let mid = match context.ids.find(mask_id) {
        Some(n) => n,
        None => return,
    };
    if !matches!(&doc.get(mid).data, NodeData::Element(e) if e.tag.eq_ignore_ascii_case("mask")) {
        return;
    }
    if context.active.contains(&mid) {
        return;
    }
    let mut msurf = Surface::new(temp.w, temp.h);
    context.active.push(mid);
    let clipping = context.clipping;
    context.clipping = false;
    render_children(
        doc,
        mid,
        m,
        &PaintState::default(),
        &mut msurf,
        context,
        depth,
    );
    context.clipping = clipping;
    context.active.pop();
    for i in (0..temp.px.len()).step_by(4) {
        let r = msurf.px[i] as u32;
        let g = msurf.px[i + 1] as u32;
        let b = msurf.px[i + 2] as u32;
        let a = msurf.px[i + 3] as u32;
        // sRGB luminance × alpha (per the SVG mask luminance formula, ×1000 fixed-point).
        let lum = (2126 * r + 7152 * g + 722 * b) / 10000;
        let cov = lum * a / 255;
        temp.px[i + 3] = (temp.px[i + 3] as u32 * cov / 255) as u8;
    }
}

fn blur_sigma(ids: &SvgIds<'_>, id: &str, m: Affine) -> Option<f32> {
    let filter = ids.doc.get(ids.find(id)?);
    if !matches!(&filter.data, NodeData::Element(e) if e.tag.eq_ignore_ascii_case("filter")) {
        return None;
    }
    let mut primitives =
        filter
            .children
            .iter()
            .filter_map(|&child| match &ids.doc.get(child).data {
                NodeData::Element(e) => Some(e),
                _ => None,
            });
    let blur = primitives.next()?;
    if primitives.next().is_some()
        || !blur.tag.eq_ignore_ascii_case("feGaussianBlur")
        || attr(blur, "in").is_some_and(|input| input != "SourceGraphic")
    {
        return None;
    }
    let values = parse_numbers(attr(blur, "stdDeviation")?);
    let sigma = match values.as_slice() {
        [s] => *s,
        [x, y] if x == y => *x,
        _ => return None,
    } * m.a.hypot(m.b);
    (sigma.is_finite() && sigma > 0.).then_some(sigma)
}

fn blur_surface(surface: &mut Surface, sigma: f32) {
    let (w, h) = (surface.w as usize, surface.h as usize);
    if w * h < 4096 {
        return blur_full(surface, sigma);
    }
    // fast_blur uses three box passes per axis. Each radius rounds up
    // to at most ceil(sigma) + 2, including rounding to an odd radius.
    // Leave one more clear pixel so a cropped edge cannot extend color.
    let pad = 3 * (sigma.min(w.max(h) as f32).ceil() as usize + 2) + 1;
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
    for (y, row) in surface.px.as_chunks::<4>().0.chunks_exact(w).enumerate() {
        if let Some(x) = row.iter().position(|p| p[3] != 0) {
            left = left.min(x);
            right = right.max(row.iter().rposition(|p| p[3] != 0).unwrap() + 1);
            top = top.min(y);
            bottom = y + 1;
        }
    }
    if right == 0 {
        surface.px.fill(0);
        return;
    }
    left = left.saturating_sub(pad);
    top = top.saturating_sub(pad);
    right = (right + pad).min(w);
    bottom = (bottom + pad).min(h);
    let width = right - left;
    let height = bottom - top;
    // Avoid copying nearly full surfaces.
    if width * height >= w * h * 3 / 4 {
        return blur_full(surface, sigma);
    }
    let mut region = Surface::new(width as u32, height as u32);
    let rows = &mut surface.px[top * w * 4..bottom * w * 4];
    for (src, dst) in rows
        .chunks_exact(w * 4)
        .zip(region.px.chunks_exact_mut(width * 4))
    {
        dst.copy_from_slice(&src[left * 4..right * 4]);
    }
    blur_full(&mut region, sigma);
    surface.px.fill(0);
    for (dst, src) in surface.px[top * w * 4..bottom * w * 4]
        .chunks_exact_mut(w * 4)
        .zip(region.px.chunks_exact(width * 4))
    {
        dst[left * 4..right * 4].copy_from_slice(src);
    }
}

fn blur_full(surface: &mut Surface, sigma: f32) {
    // Convolve premultiplied colors so neighboring transparent pixels
    // soften the edge without turning bright highlights black.
    for p in surface.px.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    let input =
        image::RgbaImage::from_raw(surface.w, surface.h, std::mem::take(&mut surface.px)).unwrap();
    surface.px =
        image::imageops::fast_blur(&input, sigma.min(surface.w.max(surface.h) as f32)).into_raw();
    for p in surface.px.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        if let Some(a) = std::num::NonZeroU16::new(a) {
            for c in &mut p[..3] {
                *c = ((u16::from(*c) * 255 + a.get() / 2) / a).min(255) as u8;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Blend {
    Screen,
    Multiply,
    SoftLight,
}

impl Blend {
    fn channel(self, b: f32, s: f32) -> f32 {
        match self {
            Self::Screen => b + s - b * s,
            Self::Multiply => b * s,
            Self::SoftLight if s <= 0.5 => b - (1. - 2. * s) * b * (1. - b),
            Self::SoftLight => {
                let d = if b <= 0.25 {
                    ((16. * b - 12.) * b + 4.) * b
                } else {
                    b.sqrt()
                };
                b + (2. * s - 1.) * (d - b)
            }
        }
    }
}

/// Blend only the overlap, then composite the isolated shape or group.
fn composite_over(dst: &mut Surface, src: &Surface, blend: Option<Blend>) {
    for (d, s) in dst
        .px
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.px.as_chunks::<4>().0)
    {
        if s[3] == 0 {
            continue;
        }
        if d[3] == 0 {
            d.copy_from_slice(s);
            continue;
        }
        let ab = f32::from(d[3]) / 255.;
        let a = f32::from(s[3]) / 255.;
        let out = a + ab * (1. - a);
        for i in 0..3 {
            let b = f32::from(d[i]) / 255.;
            let source = f32::from(s[i]) / 255.;
            let mixed = blend.map_or(source, |mode| {
                source * (1. - ab) + ab * mode.channel(b, source)
            });
            d[i] = ((a * mixed + ab * (1. - a) * b) / out * 255.).round() as u8;
        }
        d[3] = (out * 255.).round() as u8;
    }
}

fn render_element_body(
    doc: &Document,
    child: NodeId,
    m: Affine,
    state: &PaintState,
    surf: &mut Surface,
    context: &mut RenderContext,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    {
        let el = match &doc.get(child).data {
            NodeData::Element(e) => e,
            _ => return,
        };
        let tag = el.tag.to_ascii_lowercase();
        // Inline SVG descendants share the root layout box. Prune hidden
        // shapes and groups here, while leaving definitions available by ID.
        if context
            .styles
            .and_then(|styles| styles.get(&child))
            .is_some_and(|s| s.display == style::Display::None)
        {
            return;
        }
        // Conditional processing: an element with unsatisfied requiredExtensions/systemLanguage is
        // not rendered (and prunes its subtree).
        if !conditional_ok(el) {
            return;
        }
        // Skip non-rendered defs/metadata/etc. (gradients/clipPath are resolved on demand, not drawn
        // directly here). `<use>`/`<svg>`/`<symbol>` ARE handled below.
        if matches!(
            tag.as_str(),
            "defs"
                | "clippath"
                | "mask"
                | "lineargradient"
                | "radialgradient"
                | "pattern"
                | "filter"
                | "metadata"
                | "title"
                | "desc"
                | "style"
        ) {
            return;
        }
        let child_m = match attr(el, "transform") {
            Some(t) => m.then(parse_transform(t)),
            None => m,
        };
        // A clip uses geometry even when the referenced shape has fill="none".
        let child_state = if context.clipping {
            state.clone()
        } else {
            apply_paint(
                el,
                context.styles.and_then(|mm| mm.get(&child)),
                state.clone(),
            )
        };

        let mut paint =
            |context: &mut RenderContext, subpaths: &[Vec<(f32, f32)>], closed: &[bool]| {
                let pattern = child_state
                    .fill_url
                    .as_deref()
                    .and_then(|id| render_pattern(doc, id, child_m, context, depth + 1));
                let gradient = child_state
                    .fill_url
                    .as_deref()
                    .and_then(|id| resolve_gradient(context.ids, id, context.styles));
                let stroke = child_state
                    .stroke_url
                    .as_deref()
                    .and_then(|id| resolve_gradient(context.ids, id, context.styles));
                paint_shape(
                    (gradient, stroke),
                    surf,
                    subpaths,
                    closed,
                    &child_state,
                    &child_m,
                    pattern.as_ref(),
                );
            };
        match tag.as_str() {
            "g" | "a" => {
                render_children(doc, child, child_m, &child_state, surf, context, depth + 1);
            }
            // `<switch>` renders only its first child whose conditional-processing attributes pass.
            "switch" => {
                for &c in &doc.get(child).children {
                    if let NodeData::Element(ce) = &doc.get(c).data {
                        if conditional_ok(ce) {
                            render_element(doc, c, child_m, &child_state, surf, context, depth + 1);
                            break;
                        }
                    }
                }
            }
            // A nested `<svg>` / `<symbol>` establishes its own viewport at (x,y) with its own
            // viewBox — the structure SVG sprite sheets use (one inner <svg> per icon).
            "svg" | "symbol" => {
                let x = num_attr(el, "x", 0.0);
                let y = num_attr(el, "y", 0.0);
                let vb = attr(el, "viewbox").map(parse_numbers);
                if vb.as_deref().is_some_and(empty_viewbox) {
                    return;
                }
                let (vw, vh) = vb
                    .as_ref()
                    .filter(|v| v.len() == 4)
                    .map(|v| (v[2], v[3]))
                    .unwrap_or((0.0, 0.0));
                let w = attr(el, "width").and_then(parse_len).unwrap_or(vw);
                let h = attr(el, "height").and_then(parse_len).unwrap_or(vh);
                let outer = context.viewport;
                let inner = if w > 0.0 && h > 0.0 {
                    let (transform, viewport) = viewbox_mapping(el, w, h);
                    context.viewport = viewport;
                    child_m.then(Affine::translate(x, y)).then(transform)
                } else {
                    child_m.then(Affine::translate(x, y))
                };
                render_children(doc, child, inner, &child_state, surf, context, depth + 1);
                context.viewport = outer;
            }
            // `<use xlink:href="#id">`: render the referenced element at this use's (x,y).
            "use" => {
                let href = attr(el, "href").or_else(|| attr(el, "xlink:href"));
                let Some((path, id)) = href.and_then(|h| h.trim().split_once('#')) else {
                    return;
                };
                let use_m = child_m.then(Affine::translate(
                    num_attr(el, "x", 0.),
                    num_attr(el, "y", 0.),
                ));
                if path.is_empty() {
                    if let Some(target) = context.ids.find(id) {
                        if target != child && !context.active.contains(&target) {
                            context.active.push(target);
                            render_element(
                                doc,
                                target,
                                use_m,
                                &child_state,
                                surf,
                                context,
                                depth + 1,
                            );
                            context.active.pop();
                        }
                    }
                } else if let Some(ids) = context
                    .ids
                    .uses
                    .and_then(|uses| uses.get(&child))
                    .and_then(|url| context.ids.sheets.get(url.as_str()))
                {
                    let Some(target) = ids.find(id) else {
                        return;
                    };
                    // Node IDs and author styles belong to the referenced document.
                    let mut nested = RenderContext {
                        ids,
                        font: context.font,
                        styles: None,
                        viewport: context.viewport,
                        active: vec![target],
                        clipping: context.clipping,
                        pattern_pixels: context.pattern_pixels,
                    };
                    if let NodeData::Element(symbol) = &ids.doc.get(target).data {
                        if symbol.tag.eq_ignore_ascii_case("symbol") {
                            let w = num_attr(el, "width", context.viewport.0);
                            let h = num_attr(el, "height", context.viewport.1);
                            if w <= 0. || h <= 0. {
                                return;
                            }
                            let (transform, viewport) = viewbox_mapping(symbol, w, h);
                            nested.viewport = viewport;
                            let state = apply_paint(symbol, None, child_state);
                            render_children(
                                ids.doc,
                                target,
                                use_m.then(transform),
                                &state,
                                surf,
                                &mut nested,
                                depth + 1,
                            );
                        } else {
                            render_element(
                                ids.doc,
                                target,
                                use_m,
                                &child_state,
                                surf,
                                &mut nested,
                                depth + 1,
                            );
                        }
                    }
                    context.pattern_pixels = nested.pattern_pixels;
                }
            }
            "rect" | "image" => {
                let length = |name, extent: f32| {
                    attr(el, name)
                        .and_then(|s| match s.trim().strip_suffix('%') {
                            Some(pct) => Some(pct.parse::<f32>().ok()? / 100. * extent),
                            None => parse_len(s),
                        })
                        .unwrap_or(0.)
                };
                let (vw, vh) = context.viewport;
                let x = length("x", vw);
                let y = length("y", vh);
                let w = length("width", vw);
                let h = length("height", vh);
                if w <= 0.0 || h <= 0.0 {
                    return;
                }
                if tag == "image" {
                    if !context.clipping {
                        if let Some(image) =
                            context.ids.images.and_then(|images| images.get(&child))
                        {
                            draw_image(
                                surf,
                                image,
                                child_m.then(Affine::translate(x, y)),
                                (w, h),
                                attr(el, "preserveaspectratio").unwrap_or("xMidYMid meet"),
                                child_state.opacity,
                            );
                        }
                    }
                    return;
                }
                let mut rx = attr(el, "rx").and_then(parse_len);
                let mut ry = attr(el, "ry").and_then(parse_len);
                if rx.is_none() {
                    rx = ry;
                }
                if ry.is_none() {
                    ry = rx;
                }
                let pts = flatten_rect(x, y, w, h, rx.unwrap_or(0.0), ry.unwrap_or(0.0), &child_m);
                paint(context, &[pts], &[true]);
            }
            "circle" => {
                let cx = num_attr(el, "cx", 0.0);
                let cy = num_attr(el, "cy", 0.0);
                let r = num_attr(el, "r", 0.0);
                if r <= 0.0 {
                    return;
                }
                let pts = flatten_ellipse(cx, cy, r, r, &child_m);
                paint(context, &[pts], &[true]);
            }
            "ellipse" => {
                let cx = num_attr(el, "cx", 0.0);
                let cy = num_attr(el, "cy", 0.0);
                let rx = num_attr(el, "rx", 0.0);
                let ry = num_attr(el, "ry", 0.0);
                if rx <= 0.0 || ry <= 0.0 {
                    return;
                }
                let pts = flatten_ellipse(cx, cy, rx, ry, &child_m);
                paint(context, &[pts], &[true]);
            }
            "line" => {
                let x1 = num_attr(el, "x1", 0.0);
                let y1 = num_attr(el, "y1", 0.0);
                let x2 = num_attr(el, "x2", 0.0);
                let y2 = num_attr(el, "y2", 0.0);
                let pts = vec![child_m.apply(x1, y1), child_m.apply(x2, y2)];
                // Two points enclose no fill area.
                paint(context, &[pts], &[false]);
            }
            "polyline" | "polygon" => {
                let nums = attr(el, "points").map(parse_numbers).unwrap_or_default();
                let mut pts = Vec::with_capacity(nums.len() / 2);
                let mut k = 0;
                while k + 1 < nums.len() {
                    pts.push(child_m.apply(nums[k], nums[k + 1]));
                    k += 2;
                }
                if pts.len() < 2 {
                    return;
                }
                let closed = tag == "polygon";
                paint(context, &[pts], &[closed]);
            }
            "path" => {
                if let Some(d) = attr(el, "d") {
                    let (subpaths, closed) = flatten_path(d, &child_m);
                    paint(context, &subpaths, &closed);
                }
            }
            "text" | "tspan" => {
                if let Some(font) = context.font {
                    draw_text(
                        doc,
                        child,
                        el,
                        &child_m,
                        &child_state,
                        surf,
                        font,
                        context.styles.and_then(|map| map.get(&child)),
                    );
                }
                // Recurse for nested tspans.
                render_children(doc, child, child_m, &child_state, surf, context, depth + 1);
            }
            _ => {
                // Unknown element: recurse in case it wraps shapes (defensive, e.g. <switch>).
                render_children(doc, child, child_m, &child_state, surf, context, depth + 1);
            }
        }
    }
}

// Map device pixel centers back into the image viewport. The transformed
// rectangle clips slice-mode images and bounds work to the visible surface.
fn draw_image(
    surf: &mut Surface,
    image: &DecodedImage,
    m: Affine,
    (w, h): (f32, f32),
    aspect: &str,
    opacity: f32,
) {
    let det = m.a * m.d - m.b * m.c;
    if !det.is_finite() || det == 0. || image.w == 0 || image.h == 0 {
        return;
    }
    let ((sx, sy), (ox, oy)) = fit_aspect(aspect, (image.w as f32, image.h as f32), (w, h));
    let rect = vec![
        m.apply(0., 0.),
        m.apply(w, 0.),
        m.apply(w, h),
        m.apply(0., h),
    ];
    fill_sampled(surf, &[rect], false, |x, y| {
        let (x, y) = (x as f32 + 0.5 - m.e, y as f32 + 0.5 - m.f);
        let u = ((m.d * x - m.c * y) / det - ox) / sx;
        let v = ((m.a * y - m.b * x) / det - oy) / sy;
        if !(0. ..image.w as f32).contains(&u) || !(0. ..image.h as f32).contains(&v) {
            return Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            };
        }
        let i = (v as usize * image.w as usize + u as usize) * 4;
        let px = &image.rgba[i..i + 4];
        apply_alpha(
            Color {
                r: px[0],
                g: px[1],
                b: px[2],
                a: px[3],
            },
            opacity,
        )
    });
}

/// Extract the fallback paint after a `url(...)` reference (e.g. the `currentColor` in
/// `fill="url(#x) currentColor"`), or `None` when only the reference is given.
fn paint_url_fallback(v: &str) -> Option<String> {
    let t = v.trim();
    if !t.starts_with("url(") {
        return None;
    }
    let after = t.split_once(')')?.1.trim();
    if after.is_empty() {
        None
    } else {
        Some(after.to_string())
    }
}

/// Extract the `#id` from a `url(#id)` paint value (quotes/whitespace stripped), or `None`.
fn paint_url_id(v: &str) -> Option<String> {
    let t = v.trim();
    let inner = t.strip_prefix("url(")?;
    let inner = inner.split(')').next()?.trim();
    let inner = inner.trim_matches(|c| c == '"' || c == '\'').trim();
    let id = inner.strip_prefix('#').unwrap_or(inner).trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

/// A parsed gradient color stop.
#[derive(Clone, Copy)]
struct GradStop {
    offset: f32, // 0..1
    color: Color,
    /// Whether `stop-color` was a CSS system color keyword — forced colors preserves it.
    is_system: bool,
}

enum GradKind {
    Linear { x1: f32, y1: f32, x2: f32, y2: f32 },
    Radial { cx: f32, cy: f32, r: f32 },
}

/// A resolved SVG gradient (linear/radial). Coordinates are in either userSpace or the shape's
/// objectBoundingBox (0..1) per `user_space`.
struct Gradient {
    kind: GradKind,
    stops: Vec<GradStop>,
    user_space: bool,
    transform: Affine,
}

/// A gradient coordinate attribute: a raw number, or a percentage (→ fraction).
fn grad_coord(el: &dom::ElementData, name: &str, default: f32) -> f32 {
    match attr(el, name) {
        Some(s) => {
            let s = s.trim();
            if let Some(p) = s.strip_suffix('%') {
                p.trim()
                    .parse::<f32>()
                    .map(|v| v / 100.0)
                    .unwrap_or(default)
            } else {
                s.parse::<f32>().unwrap_or(default)
            }
        }
        None => default,
    }
}

/// Resolve a gradient element (by id) into a [`Gradient`]: its stops (following one level of
/// `xlink:href` stop inheritance), geometry, units, and `gradientTransform`. `None` if the id isn't a
/// gradient or has no stops.
fn resolve_gradient(ids: &SvgIds<'_>, id: &str, styles: Option<&StyleMap>) -> Option<Gradient> {
    let doc = ids.doc;
    let node = ids.find(id)?;
    let el = match &doc.get(node).data {
        NodeData::Element(e) => e,
        _ => return None,
    };
    let tag = el.tag.to_ascii_lowercase();
    let is_linear = tag == "lineargradient";
    let is_radial = tag == "radialgradient";
    if !is_linear && !is_radial {
        return None;
    }
    let user_space = attr(el, "gradientunits")
        .map(|u| u.trim().eq_ignore_ascii_case("userSpaceOnUse"))
        .unwrap_or(false);
    let transform = attr(el, "gradienttransform")
        .map(parse_transform)
        .unwrap_or_else(Affine::identity);

    // Stops: this element's <stop> children, else inherited via xlink:href (one hop).
    let mut stops = collect_stops(doc, node, styles);
    if stops.is_empty() {
        if let Some(href) = attr(el, "href").or_else(|| attr(el, "xlink:href")) {
            if let Some(rid) = href.trim().strip_prefix('#') {
                if let Some(rnode) = ids.find(rid) {
                    stops = collect_stops(doc, rnode, styles);
                }
            }
        }
    }
    if stops.is_empty() {
        return None;
    }

    let kind = if is_linear {
        GradKind::Linear {
            x1: grad_coord(el, "x1", 0.0),
            y1: grad_coord(el, "y1", 0.0),
            x2: grad_coord(el, "x2", if user_space { 0.0 } else { 1.0 }),
            y2: grad_coord(el, "y2", 0.0),
        }
    } else {
        GradKind::Radial {
            cx: grad_coord(el, "cx", 0.5),
            cy: grad_coord(el, "cy", 0.5),
            r: grad_coord(el, "r", 0.5),
        }
    };
    Some(Gradient {
        kind,
        stops,
        user_space,
        transform,
    })
}

/// Collect `<stop>` children (offset + resolved color incl. stop-opacity) of a gradient element.
fn collect_stops(doc: &Document, grad: NodeId, styles: Option<&StyleMap>) -> Vec<GradStop> {
    let mut out = Vec::new();
    for &c in &doc.get(grad).children {
        let el = match &doc.get(c).data {
            NodeData::Element(e) if e.tag.eq_ignore_ascii_case("stop") => e,
            _ => continue,
        };
        let style = attr(el, "style").map(|s| s.to_string());
        let offset =
            match prop(el, "offset", &style).or_else(|| attr(el, "offset").map(str::to_string)) {
                Some(s) => {
                    let s = s.trim();
                    s.strip_suffix('%')
                        .and_then(|p| p.trim().parse::<f32>().ok().map(|v| v / 100.0))
                        .or_else(|| s.parse::<f32>().ok())
                        .unwrap_or(0.0)
                }
                None => 0.0,
            };
        let stop_color_str = prop(el, "stop-color", &style);
        let is_system = stop_color_str
            .as_deref()
            .is_some_and(|c| style::is_system_color_keyword(&c.trim().to_ascii_lowercase()));
        // CSS may supply the stop through a class or custom property on
        // the gradient definition, independently of the referencing shape.
        let computed = styles
            .and_then(|map| map.get(&c))
            .and_then(|cs| cs.extra_colors.as_ref()?.get("stop-color"))
            .map(|&style::Rgba { r, g, b, a }| Color { r, g, b, a });
        let mut color = computed
            .or_else(|| stop_color_str.and_then(|c| parse_css_color(c.trim())))
            .unwrap_or(Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            });
        if let Some(o) = prop(el, "stop-opacity", &style).and_then(|o| o.trim().parse::<f32>().ok())
        {
            color = apply_alpha(color, o);
        }
        out.push(GradStop {
            offset: offset.clamp(0.0, 1.0),
            color,
            is_system,
        });
    }
    out
}

/// The gradient color at parameter `t` (0..1), interpolating between the surrounding stops.
fn gradient_color_at(stops: &[GradStop], t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].offset {
        return stops[0].color;
    }
    let last = stops[stops.len() - 1];
    if t >= last.offset {
        return last.color;
    }
    for w in stops.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t >= a.offset && t <= b.offset {
            let span = (b.offset - a.offset).max(1e-6);
            let f = (t - a.offset) / span;
            return Color {
                r: lerp_u8(a.color.r, b.color.r, f),
                g: lerp_u8(a.color.g, b.color.g, f),
                b: lerp_u8(a.color.b, b.color.b, f),
                a: lerp_u8(a.color.a, b.color.a, f),
            };
        }
    }
    last.color
}

fn lerp_u8(a: u8, b: u8, f: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * f)
        .round()
        .clamp(0.0, 255.0) as u8
}

/// Fill the device-space `subpaths` with a gradient. For each covered pixel, the device point is
/// mapped back to gradient space (via the inverse shape transform `m` and, for objectBoundingBox
/// units, the shape's user-space bbox), the gradient parameter `t` computed, and the interpolated
/// stop color blended. `extra_alpha` folds in fill-opacity × element opacity.
fn fill_subpaths_gradient(
    surf: &mut Surface,
    subpaths: &[Vec<(f32, f32)>],
    geometry: &[Vec<(f32, f32)>],
    grad: &Gradient,
    m: &Affine,
    evenodd: bool,
    extra_alpha: f32,
) {
    let Some(inv) = m.invert() else { return };
    // Scan the painted outline, but map objectBoundingBox gradients against
    // the original geometry before stroke expansion.
    let (mut miny, mut maxy) = (f32::MAX, f32::MIN);
    for &(_, y) in subpaths.iter().flatten() {
        miny = miny.min(y);
        maxy = maxy.max(y);
    }
    let (mut bb_x, mut bb_y) = (f32::MAX, f32::MAX);
    let (mut right, mut bottom) = (f32::MIN, f32::MIN);
    for &(x, y) in geometry.iter().flatten() {
        let (u, v) = inv.apply(x, y);
        bb_x = bb_x.min(u);
        bb_y = bb_y.min(v);
        right = right.max(u);
        bottom = bottom.max(v);
    }
    let (bb_w, bb_h) = (right - bb_x, bottom - bb_y);
    if !grad.user_space && (bb_w <= 0. || bb_h <= 0.) {
        return;
    }
    // Sample in gradient coordinates. Transforming only the center
    // ignores the rotation and independent scales of an elliptical ramp.
    let units = if grad.user_space {
        Affine::identity()
    } else {
        Affine::translate(bb_x, bb_y).then(Affine::scale(bb_w, bb_h))
    };
    let Some(device_to_gradient) = m.then(units).then(grad.transform).invert() else {
        return;
    };
    // A linear ramp straight down the surface has one color per row.
    let uniform_rows = matches!(grad.kind, GradKind::Linear { x1, y1, x2, y2 }
        if device_to_gradient.a * (x2 - x1) == 0. && device_to_gradient.b * (y2 - y1) == 0.);

    let y0 = miny.floor().max(0.0) as i32;
    let y1 = (maxy.ceil() as i32).min(surf.h as i32);
    let mut xs: Vec<(f32, i32)> = Vec::new();
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        xs.clear();
        for poly in subpaths {
            let n = poly.len();
            if n < 2 {
                continue;
            }
            for i in 0..n {
                let (x0, yy0) = poly[i];
                let (x1p, yy1) = poly[(i + 1) % n];
                if (yy0 <= py && yy1 > py) || (yy1 <= py && yy0 > py) {
                    let t = (py - yy0) / (yy1 - yy0);
                    let x = x0 + t * (x1p - x0);
                    let dir = if yy1 > yy0 { 1 } else { -1 };
                    xs.push((x, dir));
                }
            }
        }
        if xs.is_empty() {
            continue;
        }
        xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // Walk spans; inside-ness per even-odd or nonzero winding.
        let mut wind = 0;
        for i in 0..xs.len() - 1 {
            if evenodd {
                wind ^= 1;
            } else {
                wind += xs[i].1;
            }
            // Inside the shape when the winding (even-odd toggle or nonzero count) is non-zero.
            if wind == 0 {
                continue;
            }
            let xa = xs[i].0;
            let xb = xs[i + 1].0;
            let xstart = (xa - 0.5).ceil().max(0.0) as i32;
            let xend = ((xb - 0.5).ceil() as i32).min(surf.w as i32);
            let color_at = |x: i32| {
                let (gx, gy) = device_to_gradient.apply(x as f32 + 0.5, py);
                let t = match grad.kind {
                    GradKind::Linear { x1, y1, x2, y2 } => {
                        let (dx, dy) = (x2 - x1, y2 - y1);
                        let len2 = dx * dx + dy * dy;
                        if len2 == 0. {
                            1.
                        } else {
                            ((gx - x1) * dx + (gy - y1) * dy) / len2
                        }
                    }
                    GradKind::Radial { cx, cy, r } => {
                        if r <= 0. {
                            1.
                        } else {
                            (gx - cx).hypot(gy - cy) / r
                        }
                    }
                };
                apply_alpha(gradient_color_at(&grad.stops, t), extra_alpha)
            };
            let row_color = (uniform_rows && xstart < xend).then(|| color_at(xstart));
            for x in xstart..xend {
                surf.blend(x, y, row_color.unwrap_or_else(|| color_at(x)));
            }
        }
    }
}

struct Pattern {
    tile: Surface,
    device_to_tile: Affine,
}

impl Pattern {
    fn sample(&self, x: i32, y: i32) -> Color {
        let (u, v) = self.device_to_tile.apply(x as f32 + 0.5, y as f32 + 0.5);
        let col = u.floor().rem_euclid(self.tile.w as f32) as u32;
        let row = v.floor().rem_euclid(self.tile.h as f32) as u32;
        let i = ((row * self.tile.w + col) * 4) as usize;
        let px = &self.tile.px[i..];
        Color {
            r: px[0],
            g: px[1],
            b: px[2],
            a: px[3],
        }
    }
}

/// Rasterize one repeating tile, then map device pixel centers back through
/// the complete shape and pattern transforms. Reflections, translations and
/// shears affect the paint exactly as they affect the shape.
fn render_pattern(
    doc: &Document,
    id: &str,
    m: Affine,
    context: &mut RenderContext,
    depth: usize,
) -> Option<Pattern> {
    let node = context.ids.find(id)?;
    let NodeData::Element(el) = &doc.get(node).data else {
        return None;
    };
    if !el.tag.eq_ignore_ascii_case("pattern")
        || context.active.contains(&node)
        || !attr(el, "patternUnits")
            .is_some_and(|units| units.eq_ignore_ascii_case("userSpaceOnUse"))
        || attr(el, "patternContentUnits")
            .is_some_and(|units| units.eq_ignore_ascii_case("objectBoundingBox"))
    {
        return None;
    }
    let (width, height) = (num_attr(el, "width", 0.), num_attr(el, "height", 0.));
    if !(width > 0. && height > 0. && width.is_finite() && height.is_finite()) {
        return None;
    }
    let pattern = attr(el, "patternTransform")
        .map(parse_transform)
        .unwrap_or_else(Affine::identity);
    let to_device = m.then(pattern).then(Affine::translate(
        num_attr(el, "x", 0.),
        num_attr(el, "y", 0.),
    ));
    let inverse = to_device.invert()?;
    // Size the tile along each transformed basis vector independently.
    let extent = |v: f32| v.ceil().clamp(1., MAX_DIM as f32) as u32;
    let w = extent(width * to_device.a.hypot(to_device.b));
    let h = extent(height * to_device.c.hypot(to_device.d));
    if w == 0 || h == 0 {
        return None;
    }
    context.pattern_pixels = context.pattern_pixels.checked_sub(w * h)?;
    let mut tile = Surface::new(w, h);
    let scale = Affine::scale(w as f32 / width, h as f32 / height);
    let state = apply_paint(
        el,
        context.styles.and_then(|s| s.get(&node)),
        PaintState::default(),
    );
    context.active.push(node);
    render_children(
        doc,
        node,
        scale.then(viewbox_mapping(el, width, height).0),
        &state,
        &mut tile,
        context,
        depth,
    );
    context.active.pop();
    context.pattern_pixels += w * h;
    Some(Pattern {
        tile,
        device_to_tile: scale.then(inverse),
    })
}

/// Fill (all subpaths together, honoring fill-rule) then stroke (each subpath) a flattened shape.
fn paint_shape(
    (mut gradient, mut stroke): (Option<Gradient>, Option<Gradient>),
    surf: &mut Surface,
    subpaths: &[Vec<(f32, f32)>],
    closed: &[bool],
    state: &PaintState,
    m: &Affine,
    pattern: Option<&Pattern>,
) {
    // Forced colors: a non-system gradient stop resolves to the shape's forced currentColor (so a
    // gradient of author colors collapses to solid); system-color stops are preserved.
    if let Some((r, gn, b)) = state.force_stops {
        for stop in gradient
            .iter_mut()
            .chain(stroke.iter_mut())
            .flat_map(|g| &mut g.stops)
        {
            if !stop.is_system {
                stop.color = Color {
                    r,
                    g: gn,
                    b,
                    a: stop.color.a,
                };
            }
        }
    }
    // A gradient whose stops are all the same color (e.g. after the forced-colors collapse above)
    // renders as a SOLID fill, so its edge anti-aliasing matches a plain solid rect (the WPT refs
    // use one) rather than the gradient rasterizer's.
    let solid_stop = gradient.as_ref().and_then(|g| {
        let first = g.stops.first()?.color;
        g.stops.iter().all(|s| s.color == first).then_some(first)
    });
    if let Some(col) = solid_stop {
        fill_subpaths(
            surf,
            subpaths,
            apply_alpha(col, state.fill_opacity * state.opacity),
            state.evenodd,
        );
    } else if let Some(g) = gradient {
        fill_subpaths_gradient(
            surf,
            subpaths,
            subpaths,
            &g,
            m,
            state.evenodd,
            state.fill_opacity * state.opacity,
        );
    } else if let Some(pattern) = pattern {
        fill_sampled(surf, subpaths, state.evenodd, |x, y| {
            apply_alpha(pattern.sample(x, y), state.fill_opacity * state.opacity)
        });
    } else if let Some(col) = state.fill_color() {
        fill_subpaths(surf, subpaths, col, state.evenodd);
    }
    let stroke_color = state.stroke_color().filter(|c| c.a != 0);
    if state.stroke_width <= 0. || stroke.is_none() && stroke_color.is_none() {
        return;
    }
    let scale = m.mean_scale();
    let stroker = Stroker {
        style: &state.stroke_style,
        half_width: (state.stroke_width * scale).max(0.1) / 2.,
        dash_scale: state.path_length.map_or(scale, |authored| {
            let lengths = subpaths
                .iter()
                .enumerate()
                .map(|(i, sp)| line_length(sp, closed.get(i) == Some(&true)));
            lengths.sum::<f32>() / authored
        }),
    };
    // Fill all subpaths at once, so that a translucent stroke does not darken where they cross.
    let outlines = subpaths
        .iter()
        .enumerate()
        .flat_map(|(i, sp)| stroker.outline(sp, closed.get(i).copied().unwrap_or(false)))
        .collect::<Vec<_>>();
    if let Some(g) = stroke {
        fill_subpaths_gradient(
            surf,
            &outlines,
            subpaths,
            &g,
            m,
            false,
            state.stroke_opacity * state.opacity,
        );
    } else if let Some(col) = stroke_color {
        fill_subpaths(surf, &outlines, col, false);
    }
}

/// Draw `<text>` content at (x,y) (alphabetic baseline) using the engine font, filled with the
/// element's fill color. Text-anchor (start/middle/end) is honored; no per-glyph kerning/rotation.
fn draw_text(
    doc: &Document,
    node: NodeId,
    el: &dom::ElementData,
    m: &Affine,
    state: &PaintState,
    surf: &mut Surface,
    font: &SystemFont,
    style: Option<&style::ComputedStyle>,
) {
    let text = collect_text(doc, node);
    if text.trim().is_empty() {
        return;
    }
    // The first nested span starts at its parent's text position.
    // A wrapping tspan often supplies the coordinates and the outer text
    // element supplies the font size.
    let (mut x, mut y, mut size) = (None, None, None);
    let mut current = node;
    let mut at_start = true;
    while let NodeData::Element(span) = &doc.get(current).data {
        if !matches!(span.tag.as_str(), "text" | "tspan") {
            break;
        }
        if at_start {
            x = x.or_else(|| attr(span, "x").and_then(parse_len));
            y = y.or_else(|| attr(span, "y").and_then(parse_len));
        }
        size = size.or_else(|| {
            prop(span, "font-size", &attr(span, "style").map(str::to_owned))
                .as_deref()
                .and_then(parse_len)
        });
        let Some(parent) = doc.get(current).parent else {
            break;
        };
        at_start &= doc.get(parent).children.first() == Some(&current);
        current = parent;
    }
    let (x, y) = (x.unwrap_or(0.), y.unwrap_or(0.));
    let scale = m.mean_scale();
    let size = size
        .or_else(|| style.map(|s| s.font_size))
        .unwrap_or(16.)
        .max(1.)
        * scale;
    if !size.is_finite() || size > MAX_DIM as f32 {
        return;
    }
    let (dx, dy) = m.apply(x, y);
    let col = match state.fill_color() {
        Some(c) => c,
        None => Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        },
    };
    let css = |name: &str| {
        style
            .and_then(|s| s.extra_properties.get(name))
            .map(String::as_str)
    };
    let spacing = css("word-spacing").and_then(parse_len).unwrap_or_default() * scale;
    let gap = |ch: char| if ch == ' ' { spacing } else { 0. };
    let advance: f32 = text
        .chars()
        .map(|ch| font.advance(ch, size) + gap(ch))
        .sum();
    let anchor = css("text-anchor")
        .or_else(|| attr(el, "text-anchor"))
        .unwrap_or("start");
    let mut pen = match anchor {
        "middle" => -advance / 2.0,
        "end" => -advance,
        _ => 0.,
    };
    for ch in text.chars() {
        if let Some(g) = font.rasterize(ch, size) {
            for row in 0..g.height {
                for col_i in 0..g.width {
                    let cov = g.coverage[row * g.width + col_i];
                    if cov == 0 {
                        continue;
                    }
                    // Rasterization already applied the mean scale. Carry the
                    // remaining transform through to each glyph pixel.
                    let u = (pen + (g.left + col_i as i32) as f32 + 0.5) / scale;
                    let v = ((g.top + row as i32) as f32 + 0.5) / scale;
                    let gx = (dx + m.a * u + m.c * v).floor() as i32;
                    let gy = (dy + m.b * u + m.d * v).floor() as i32;
                    let cc = Color {
                        a: ((col.a as u16 * cov as u16) / 255) as u8,
                        ..col
                    };
                    surf.blend(gx, gy, cc);
                }
            }
            pen += g.advance;
        } else {
            pen += font.advance(ch, size);
        }
        pen += gap(ch);
    }
}

/// Concatenate the direct text-node children of `node` (immediate text content of a `<text>`).
fn collect_text(doc: &Document, node: NodeId) -> String {
    let mut out = String::new();
    for &c in &doc.get(node).children {
        if let NodeData::Text(t) = &doc.get(c).data {
            out.push_str(t);
        }
    }
    // Collapse runs of whitespace to single spaces (SVG default xml:space).
    let mut s = String::with_capacity(out.len());
    let mut prev_ws = false;
    for ch in out.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                s.push(' ');
            }
            prev_ws = true;
        } else {
            s.push(ch);
            prev_ws = false;
        }
    }
    s.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke_polyline(
        surf: &mut Surface,
        pts: &[(f32, f32)],
        width: f32,
        color: Color,
        closed: bool,
    ) {
        let stroker = Stroker {
            style: &StrokeStyle::default(),
            half_width: width / 2.,
            dash_scale: 1.,
        };
        fill_subpaths(surf, &stroker.outline(pts, closed), color, false);
    }

    #[test]
    fn stroke_caps_extend_open_ends_and_draw_dots() {
        let alpha = |attrs: &str, d: &str, x, y| {
            let html = format!(
                r#"<svg width="200" height="200"><path d="{d}" stroke="red" stroke-width="40" {attrs}/></svg>"#
            );
            px(&render(&html, 200, 200), x, y).3
        };
        let line = "M60 100H140";
        for (cap, middle, corner) in [
            ("", 0, 0),
            (r#"stroke-linecap="butt""#, 0, 0),
            (r#"stroke-linecap="round""#, 255, 0),
            (r#"stroke-linecap="square""#, 255, 255),
            (r#"stroke-linecap="SQUARE""#, 255, 255),
            (r#"stroke-linecap="bogus""#, 0, 0),
        ] {
            for x in [44, 155] {
                assert_eq!(alpha(cap, line, x, 100), middle, "{cap} {x}");
                assert_eq!(alpha(cap, line, x, 82), corner, "{cap} {x}");
            }
            // Closed lines have no ends, and a move alone draws nothing.
            assert_eq!(alpha(cap, "M100 100", 100, 100), 0);
            assert_eq!(alpha(cap, "M100 100z", 110, 100), middle, "{cap}");
        }
        // A line that turns straight back ends in an arc, and a square dot follows its line.
        let round = r#"stroke-linejoin="round""#;
        assert_eq!(alpha(round, "M60 100H140L60 100", 155, 100), 255);
        let dots = r#"stroke-linecap="square" stroke-dasharray="0 1000""#;
        assert_eq!(alpha(dots, "M100 100l50 50", 100, 75), 255);
        assert_eq!(alpha(dots, "M100 100l50 50", 118, 82), 0);
    }

    #[test]
    fn stroke_joins_follow_the_style_and_miter_limit() {
        let alpha = |attrs: &str, y| {
            let html = format!(
                r#"<svg width="200" height="200"><path d="M40 160L100 100L160 160" fill="none" stroke="red" stroke-width="40" {attrs}/></svg>"#
            );
            px(&render(&html, 200, 200), 100, y).3
        };
        // The outer corner reaches 28px for a miter, 20px for an arc and 14px for a bevel.
        for (join, miter, arc) in [
            ("", 255, 255),
            (r#"stroke-linejoin="round""#, 0, 255),
            (r#"stroke-linejoin="bevel""#, 0, 0),
            (r#"stroke-miterlimit="1""#, 0, 0),
            (r#"stroke-miterlimit="0.5""#, 0, 0),
            (r#"stroke-miterlimit="-1""#, 255, 255),
            (r#"stroke-linejoin="BEVEL""#, 0, 0),
        ] {
            assert_eq!(alpha(join, 75), miter, "{join}");
            assert_eq!(alpha(join, 82), arc, "{join}");
            assert_eq!(alpha(join, 88), 255, "{join}");
        }
    }

    #[test]
    fn dashes_join_only_the_corners_they_cross() {
        let alpha = |dashes: &str, x, y| {
            let html = format!(
                r#"<svg width="200" height="200"><path d="M50 50H150V100H50z" fill="none" stroke="red" stroke-width="40" stroke-dasharray="{dashes}"/></svg>"#
            );
            px(&render(&html, 200, 200), x, y).3
        };
        // The corner squares outside the line: its start, and the end of a 100 unit dash.
        assert_eq!((alpha("1000", 35, 35), alpha("1000", 165, 35)), (255, 255));
        assert_eq!(alpha("100 50", 165, 35), 0);
        assert_eq!(alpha("100 150 50 1", 35, 35), 255);
    }

    #[test]
    fn dashes_repeat_from_the_offset_and_scale_with_the_viewbox() {
        let row = |attrs: &str| {
            let html = format!(
                r#"<svg viewBox="0 0 100 10"><path d="M0 5H100" stroke="red" stroke-width="10" {attrs}/></svg>"#
            );
            let image = render(&html, 200, 20);
            [5, 25, 45, 65, 85].map(|x| px(&image, x, 10).3 != 0)
        };
        let solid = [true; 5];
        assert_eq!(row(""), solid);
        assert_eq!(
            row(r#"stroke-dasharray="10""#),
            [true, false, true, false, true]
        );
        assert_eq!(
            row(r#"stroke-dasharray="10 10" stroke-dashoffset="10""#),
            [false, true, false, true, false]
        );
        assert_eq!(
            row(r#"stroke-dasharray="20,10""#),
            [true, true, false, true, true]
        );
        // `pathLength` restates the 100 units of the line as 10.
        assert_eq!(
            row(r#"stroke-dasharray="1" pathLength="10""#),
            [true, false, true, false, true]
        );
        assert_eq!(row(r#"stroke-dasharray="1" pathLength="0""#), solid);
        for list in ["none", "0", "5 -5", "a"] {
            assert_eq!(
                row(&format!(r#"stroke-dasharray="{list}""#)),
                solid,
                "{list}"
            );
        }
    }

    #[test]
    fn negative_stroke_width_keeps_the_inherited_width() {
        let alpha = |width: &str| {
            let html = format!(
                r#"<svg width="200" height="200"><g stroke-width="40"><path d="M0 100H200" stroke="red" stroke-width="{width}"/></g></svg>"#
            );
            px(&render(&html, 200, 200), 100, 85).3
        };
        assert_eq!([alpha("-5"), alpha("10"), alpha("0")], [255, 0, 0]);
    }

    #[test]
    fn invalid_dashes_keep_the_inherited_pattern() {
        let row = |attrs: &str| {
            let html = format!(
                r#"<svg viewBox="0 0 100 10"><g stroke-dasharray="10 10"><path d="M0 5H100" stroke="red" stroke-width="10" {attrs}/></g></svg>"#
            );
            let image = render(&html, 200, 20);
            [5, 25, 45, 65, 85].map(|x| px(&image, x, 10).3 != 0)
        };
        let dashed = [true, false, true, false, true];
        assert_eq!(row(""), dashed);
        for invalid in ["5 -5", "a", "5 a", "", "5,,5", ",5", "5,"] {
            let attrs = format!(r#"stroke-dasharray="{invalid}""#);
            assert_eq!(row(&attrs), dashed, "{invalid}");
        }
        for solid in ["none", "NONE", "0", "0 0"] {
            let attrs = format!(r#"stroke-dasharray="{solid}""#);
            assert_eq!(row(&attrs), [true; 5], "{solid}");
        }
    }

    #[test]
    fn path_length_calibrates_dashes() {
        // 50 of the 100 units are ink, and 50 are clear.
        let image = render(
            r#"<svg width="100" height="10"><path d="M0 5H100" stroke="red" stroke-width="10" stroke-dasharray="5 5" pathLength="10"/></svg>"#,
            200,
            20,
        );
        for (x, inked) in [
            (2, true),
            (50, true),
            (97, true),
            (103, false),
            (150, false),
            (197, false),
        ] {
            assert_eq!(px(&image, x, 10).3 != 0, inked, "{x}");
        }
    }

    #[test]
    fn crossing_subpaths_blend_a_translucent_stroke_once() {
        let image = render(
            r#"<svg width="200" height="200"><path d="M0 100H200M100 0V200" stroke="red" stroke-width="20" stroke-opacity=".5"/></svg>"#,
            200,
            200,
        );
        let arm = px(&image, 30, 100);
        assert!((127..=128).contains(&arm.3), "{arm:?}");
        assert_eq!(px(&image, 100, 30), arm);
        assert_eq!(px(&image, 100, 100), arm);
    }

    #[test]
    fn dashes_on_a_rounded_rect_start_on_the_top_left() {
        let image = render(
            r#"<svg width="100" height="100"><rect x="10" y="10" width="80" height="80" rx="20" fill="none" stroke="red" stroke-width="4" stroke-dasharray="20 1000"/></svg>"#,
            200,
            200,
        );
        assert!(px(&image, 80, 20).3 != 0);
        assert_eq!(px(&image, 120, 20).3, 0);
    }

    #[test]
    fn stroke_joins_cover_outer_corners_and_blend_once() {
        let mut surf = Surface::new(20, 20);
        let color = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 128,
        };
        let square = [
            (5., 5.),
            (15., 5.),
            (15., 5.),
            (15., 15.),
            (5., 15.),
            (5., 5.),
        ];
        for points in [square.to_vec(), square.into_iter().rev().collect()] {
            surf.px.fill(0);
            stroke_polyline(&mut surf, &points, 4., color, true);
            for y in 0..20 {
                for x in 0..20 {
                    let inside = |r: std::ops::Range<usize>| r.contains(&x) && r.contains(&y);
                    let alpha = if inside(3..17) && !inside(7..13) {
                        128
                    } else {
                        0
                    };
                    assert_eq!(surf.px[(y * 20 + x) * 4 + 3], alpha, "at {x}, {y}");
                }
            }
        }
    }

    #[test]
    fn sharp_stroke_turn_bevels_without_a_spike() {
        let mut surf = Surface::new(40, 20);
        stroke_polyline(
            &mut surf,
            &[(2., 9.), (20., 10.), (2., 11.)],
            6.,
            Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
            false,
        );
        assert_eq!(surf.px[(10 * 40 + 19) * 4 + 3], 255);
        assert_eq!(surf.px[(10 * 40 + 30) * 4 + 3], 0);
    }

    #[test]
    fn scanlines_admit_and_retire_edges_at_pixel_centres() {
        let outer = vec![(1., -2.), (7., -2.), (7., 6.5), (1., 6.5)];
        let inner = vec![(3., 1.5), (5., 1.5), (5., 4.5), (3., 4.5)];
        for evenodd in [false, true] {
            let mut surf = Surface::new(8, 8);
            fill_subpaths(
                &mut surf,
                &[outer.clone(), inner.clone()],
                Color {
                    r: 1,
                    g: 2,
                    b: 3,
                    a: 255,
                },
                evenodd,
            );
            for y in 0..8 {
                for x in 0..8 {
                    let hole = evenodd && (3..5).contains(&x) && (1..4).contains(&y);
                    assert_eq!(
                        surf.px[(y * 8 + x) * 4 + 3] != 0,
                        (1..7).contains(&x) && y < 6 && !hole
                    );
                }
            }
        }
    }

    #[test]
    fn narrow_edges_crossing_a_sample_row_survive_bucketing() {
        let mut surf = Surface::new(5, 4);
        let rect = |y, end| vec![(1., y), (4., y), (4., end), (1., end)];
        fill_subpaths(
            &mut surf,
            &[
                rect(-5., 0.51),
                rect(1.01, 1.49),
                rect(2.49, 2.51),
                rect(3.51, 5.),
            ],
            Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            false,
        );
        for y in 0..4 {
            assert_eq!(surf.px[(y * 5 + 2) * 4 + 3] != 0, y == 0 || y == 2);
        }
    }

    #[test]
    fn parses_transform_translate_scale() {
        let m = parse_transform("translate(10 20) scale(2)");
        let (x, y) = m.apply(1.0, 1.0);
        assert_eq!((x, y), (12.0, 22.0));
    }

    #[test]
    fn parses_numbers_with_commas_and_signs() {
        assert_eq!(parse_numbers("0 0 10,10"), vec![0.0, 0.0, 10.0, 10.0]);
        assert_eq!(parse_numbers("-1.5e1 .5"), vec![-15.0, 0.5]);
    }

    #[test]
    fn flattens_a_triangle_path() {
        let (subs, closed) = flatten_path("M0 0 L10 0 L5 10 Z", &Affine::identity());
        assert_eq!(subs.len(), 1);
        assert!(closed[0]);
        assert_eq!(subs[0][0], (0.0, 0.0));
    }

    /// Find the `<svg>` node id in a parsed document.
    fn svg_id(doc: &Document) -> NodeId {
        (0..doc.len())
            .map(NodeId)
            .find(|&id| {
                matches!(&doc.get(id).data,
                NodeData::Element(e) if e.tag.eq_ignore_ascii_case("svg"))
            })
            .expect("an <svg> element")
    }

    /// RGBA pixel at (x,y) in a `DecodedImage`.
    fn px(img: &DecodedImage, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let i = ((y * img.w + x) * 4) as usize;
        (
            img.rgba[i],
            img.rgba[i + 1],
            img.rgba[i + 2],
            img.rgba[i + 3],
        )
    }

    fn render(html: &str, w: u32, h: u32) -> DecodedImage {
        let doc = html::parse(html);
        let id = svg_id(&doc);
        rasterize_svg(&doc, id, w, h, None, None)
    }

    #[test]
    fn inline_icon_preserves_color_at_fractional_edges() {
        let doc = html::parse(r#"<svg><rect x="0.5" width="1" height="1" fill="red"/></svg>"#);
        let image = rasterize_with_ids(
            &SvgIds::new(&doc),
            svg_id(&doc),
            RasterRegion::full(3, 1),
            None,
            None,
            false,
        );
        assert_eq!(px(&image, 0, 0), (255, 0, 0, 128));
        assert_eq!(px(&image, 1, 0), (255, 0, 0, 128));
        assert_eq!(px(&image, 2, 0).3, 0);
    }

    #[test]
    fn small_icons_retain_eighth_pixel_strokes() {
        let icon = render(
            r#"<svg viewBox="0 0 24 24"><rect width=".125" height="24" fill="red"/></svg>"#,
            24,
            24,
        );
        assert_eq!(px(&icon, 0, 12), (255, 0, 0, 32));
        assert_eq!(px(&icon, 1, 12).3, 0);
    }

    #[test]
    fn standalone_icon_preserves_partial_coverage_unless_crisp_edges_are_requested() {
        let icon = render(
            r#"<svg viewBox="0 0 3 1"><rect x=".5" width="1" height="1" fill="red"/></svg>"#,
            3,
            1,
        );
        assert_eq!(px(&icon, 0, 0), (255, 0, 0, 128));
        assert_eq!(px(&icon, 1, 0), (255, 0, 0, 128));
        let crisp = render(
            r#"<svg shape-rendering="crispEdges" viewBox="0 0 3 1"><rect x=".5" width="1" height="1" fill="red"/></svg>"#,
            3,
            1,
        );
        assert!((0..3).all(|x| matches!(px(&crisp, x, 0).3, 0 | 255)));
    }

    #[test]
    fn external_symbol_scopes_ids_and_inherits_use_paint() {
        let page = "https://example.org/page";
        let doc = html::parse(
            r##"<svg><defs><rect id="mark" fill="red" width="8" height="8"/></defs>
            <use href="icons.svg#mark" x="2" width="8" height="8" fill="blue"/>
            <use xlink:href="icons.svg#mark" x="10" width="8" height="8" fill="red"/>
            <use href="https://other.example/icons.svg#mark"/></svg>"##,
        );
        let mut sprites = SpriteSheets::default();
        assert!(sprites.discover(&doc, page, page));
        assert_eq!(sprites.uses.len(), 2);
        let sprite = html::parse(
            r##"<svg><defs><symbol id="mark" viewBox="0 0 4 4"><use href="#shape"/></symbol><rect id="shape" width="4" height="4"/></defs></svg>"##,
        );
        sprites
            .sheets
            .insert("https://example.org/icons.svg".into(), Some(sprite));
        assert!(!sprites.discover(&doc, page, page));
        let mut ids = SvgIds::new(&doc);
        ids.attach_sprites(&sprites);
        let image = rasterize_with_ids(
            &ids,
            svg_id(&doc),
            RasterRegion::full(20, 8),
            None,
            None,
            false,
        );
        assert_eq!(px(&image, 1, 6).3, 0);
        assert_eq!(px(&image, 9, 6), (0, 0, 255, 255));
        assert_eq!(px(&image, 16, 6), (255, 0, 0, 255));
        assert!(sprite_url(page, "https://other.example/", "icons.svg").is_none());
        assert!(sprite_url(page, page, "file:///icons.svg").is_none());
    }

    #[test]
    fn standalone_svg_uses_embedded_class_fill() {
        let image = render(
            r#"<svg viewBox="0 0 8 8"><defs><style>.logo,.text {fill:white}</style></defs><rect class="logo" width="8" height="8"/></svg>"#,
            8,
            8,
        );
        assert_eq!(px(&image, 4, 4), (255, 255, 255, 255));
    }

    #[test]
    fn matrix_scales_and_translates_pattern_and_shape_together() {
        for (scale, width) in [(2., 8), (0.5, 2)] {
            let image = render(
                &format!(
                    r##"<svg>
                <defs><pattern id="stripe" patternUnits="userSpaceOnUse" width="4" height="3">
                    <rect width="2" height="3" fill="red"/>
                    <rect x="2" width="2" height="3" fill="blue"/>
                </pattern></defs>
                <g transform="translate(1 1)">
                    <rect width="4" height="3" fill="url(#stripe)" transform="matrix({scale} 0 0 1 2 1)"/>
                </g>
            </svg>"##
                ),
                12,
                6,
            );
            for y in 0..6 {
                for x in 0..12 {
                    let expected = if !(2..5).contains(&y) || !(3..3 + width).contains(&x) {
                        (0, 0, 0, 0)
                    } else if x < 3 + width / 2 {
                        (255, 0, 0, 255)
                    } else {
                        (0, 0, 255, 255)
                    };
                    assert_eq!(px(&image, x, y), expected, "scale {scale} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn repeated_pattern_survives_a_cyclic_child_and_sibling_reuse() {
        let image = render(
            r##"<svg>
            <pattern id="p" patternUnits="userSpaceOnUse" width="2" height="2">
                <rect width="2" height="2" fill="url(#p)"/>
                <rect width="1" height="2" fill="blue"/>
            </pattern>
            <rect width="4" height="2" fill="url(#p)"/>
            <rect width="4" height="2" fill="url(#p)" transform="matrix(-1 0 0 1 4 2)"/>
        </svg>"##,
            4,
            4,
        );
        for y in 0..4 {
            for x in 0..4 {
                let opaque = (x % 2 == 0) == (y < 2);
                assert_eq!(px(&image, x, y).3, if opaque { 255 } else { 0 });
            }
        }
    }

    #[test]
    fn recursive_clips_preserve_geometry_and_allow_independent_reuse() {
        let img = render(
            r##"<svg>
                <defs>
                    <clipPath id="direct">
                        <rect width="3" height="2" clip-path="url(#direct)"/>
                    </clipPath>
                    <rect id="shape" width="3" height="2" fill="none" clip-path="url(#indirect)"/>
                    <clipPath id="indirect"><use xlink:href="#shape"/></clipPath>
                </defs>
                <rect width="6" height="2" fill="red" clip-path="url(#direct)"/>
                <rect transform="translate(0 2)" width="6" height="2" fill="red" clip-path="url(#indirect)"/>
                <rect transform="translate(0 4)" width="6" height="2" fill="red" clip-path="url(#direct)"/>
            </svg>"##,
            6,
            6,
        );
        for y in 0..6 {
            assert_eq!(px(&img, 1, y), (255, 0, 0, 255));
            assert_eq!(px(&img, 4, y).3, 0);
        }
    }

    #[test]
    fn recursive_clips_inside_a_mask_preserve_its_luminance() {
        let img = render(
            r#"<svg>
                <defs>
                    <clipPath id="a"><rect width="4" height="4" clip-path="url(#b)"/></clipPath>
                    <clipPath id="b"><rect width="2" height="4" clip-path="url(#a)"/></clipPath>
                    <mask id="m">
                        <rect width="4" height="4" clip-path="url(#a)"/>
                        <rect width="4" height="2" fill="white" clip-path="url(#a)"/>
                    </mask>
                </defs>
                <rect width="4" height="4" mask="url(#m)"/>
            </svg>"#,
            4,
            4,
        );
        assert_eq!(px(&img, 1, 1).3, 255);
        assert_eq!(px(&img, 3, 1).3, 0);
        assert_eq!(px(&img, 1, 3).3, 0);
    }

    #[test]
    fn rect_circle_path_at_expected_locations() {
        // 100x100 svg: a red rect (top-left quadrant), a blue circle (top-right), a green
        // triangle path (bottom). Assert each primitive's color lands where expected, transparent
        // elsewhere.
        let img = render(
            r#"<svg width="100" height="100">
                 <rect x="0" y="0" width="40" height="40" fill="red"/>
                 <circle cx="75" cy="25" r="20" fill="blue"/>
                 <path d="M30 70 L70 70 L50 95 Z" fill="green"/>
               </svg>"#,
            100,
            100,
        );
        // Red rect interior.
        let (r, g, b, a) = px(&img, 20, 20);
        assert_eq!((r, g, b), (255, 0, 0), "rect should be red");
        assert_eq!(a, 255);
        // Blue circle center.
        let (r, g, b, a) = px(&img, 75, 25);
        assert_eq!((r, g, b), (0, 0, 255), "circle should be blue");
        assert_eq!(a, 255);
        // Green triangle interior (near its top edge center).
        let (r, g, b, a) = px(&img, 50, 75);
        assert_eq!((r, g, b), (0, 128, 0), "triangle should be green");
        assert_eq!(a, 255);
        // Empty corner is transparent.
        let (.., a) = px(&img, 95, 95);
        assert_eq!(a, 0, "empty area transparent");
    }

    #[test]
    fn percentage_lengths_exclude_letterboxing() {
        let img = render(
            r#"<svg viewBox="0 0 10 20"><rect x="100%" width="50%" height="100%" fill="red"/></svg>"#,
            20,
            20,
        );
        assert_eq!(px(&img, 14, 10).3, 0);
        assert_eq!(px(&img, 15, 10), (255, 0, 0, 255));
        assert_eq!(px(&img, 19, 10), (255, 0, 0, 255));
    }

    #[test]
    fn zero_viewbox_extent_disables_percentage_shapes() {
        for vb in ["0 0 0 8", "0 0 8 0"] {
            let img = render(
                &format!(r#"<svg viewBox="{vb}"><rect width="100%" height="100%"/></svg>"#),
                8,
                8,
            );
            assert!(img.rgba.iter().all(|v| *v == 0));
        }
    }

    #[test]
    fn viewbox_scales_shape_to_fill() {
        // A rect filling a 10x10 viewBox should fill a 100x100 svg after scale-to-fit.
        let img = render(
            r#"<svg width="100" height="100" viewBox="0 0 10 10">
                 <rect x="0" y="0" width="10" height="10" fill="red"/>
               </svg>"#,
            100,
            100,
        );
        // Center and a far corner should both be red (the 10x10 shape scaled 10x covers the box).
        assert_eq!(px(&img, 50, 50).0, 255);
        assert_eq!(px(&img, 95, 95).0, 255);
        assert_eq!(px(&img, 95, 95).3, 255);
    }

    #[test]
    fn preserve_aspect_ratio_aligns_and_slices_the_viewbox() {
        // A 10×10 drawing with a green left half, shown in a 40×20 viewport.
        let at = |aspect: &str, x, y| {
            let html = format!(
                r#"<svg viewBox="0 0 10 10" preserveAspectRatio="{aspect}"><rect width="5" height="10" fill="lime"/><rect x="5" width="5" height="10" fill="red"/></svg>"#
            );
            px(&render(&html, 40, 20), x, y)
        };
        let (green, red, clear) = ((0, 255, 0, 255), (255, 0, 0, 255), (0, 0, 0, 0));
        assert_eq!(at("xMidYMid", 5, 10), clear);
        assert_eq!(at("xMidYMid", 15, 10), green);
        assert_eq!(at("xMinYMid meet", 5, 10), green);
        assert_eq!(at("xMinYMid meet", 25, 10), clear);
        assert_eq!(at("xMaxYMid meet", 15, 10), clear);
        assert_eq!(at("xMaxYMid meet", 35, 10), red);
        assert_eq!(at("xMaxYMid slice", 1, 1), green);
        assert_eq!(at("xMaxYMid slice", 38, 18), red);
        assert_eq!(at("none", 1, 1), green);
        assert_eq!(at("none", 38, 18), red);
        // One invalid part invalidates the whole value.
        for invalid in [
            "xMaxBogus slice",
            "xMaxYMid bogus",
            "xMaxYMid slice x",
            "xmaxymid",
        ] {
            assert_eq!(at(invalid, 5, 10), clear, "{invalid}");
            assert_eq!(at(invalid, 15, 10), green, "{invalid}");
        }

        // A green top half, sliced to twice the height of the viewport.
        let at = |aspect: &str, y| {
            let html = format!(
                r#"<svg viewBox="0 0 10 10" preserveAspectRatio="{aspect}"><rect width="10" height="5" fill="lime"/><rect y="5" width="10" height="5" fill="red"/></svg>"#
            );
            px(&render(&html, 40, 20), 20, y)
        };
        assert_eq!([2, 18].map(|y| at("xMidYMin slice", y)), [green, green]);
        assert_eq!([2, 18].map(|y| at("xMidYMid slice", y)), [green, red]);
        assert_eq!([2, 18].map(|y| at("xMidYMax slice", y)), [red, red]);
    }

    #[test]
    fn group_transform_translate_offsets_shape() {
        // A rect at (0,0) inside a g translated by (50,50) must appear at the box center, not origin.
        let img = render(
            r#"<svg width="100" height="100">
                 <g transform="translate(50,50)">
                   <rect x="0" y="0" width="20" height="20" fill="red"/>
                 </g>
               </svg>"#,
            100,
            100,
        );
        // Origin is now empty (transparent), the translated location is red.
        assert_eq!(
            px(&img, 5, 5).3,
            0,
            "origin should be empty after translate"
        );
        assert_eq!(
            px(&img, 55, 55),
            (255, 0, 0, 255),
            "rect shifted to (50,50)"
        );
    }

    #[test]
    fn scaled_circle_has_no_gaps_between_stroke_segments() {
        let img = render(
            r#"<svg viewBox="0 0 160 160">
                <circle cx="80" cy="80" r="58" fill="none" stroke="black" stroke-width="34"/>
            </svg>"#,
            50,
            50,
        );
        for y in 0..50 {
            for x in 0..50 {
                let radius = (x as f32 - 24.5).hypot(y as f32 - 24.5);
                if (14.0..22.0).contains(&radius) {
                    assert_eq!(px(&img, x, y).3, 255, "gap at {x}, {y}");
                }
            }
        }
    }

    #[test]
    fn stroke_only_circle_outline_no_fill() {
        // fill:none stroke: the center is transparent, the rim is colored.
        let img = render(
            r#"<svg width="100" height="100">
                 <circle cx="50" cy="50" r="40" fill="none" stroke="black" stroke-width="4"/>
               </svg>"#,
            100,
            100,
        );
        assert_eq!(px(&img, 50, 50).3, 0, "unfilled center transparent");
        // A point on the rim (top, y≈10) should be black-ish.
        let rim = px(&img, 50, 10);
        assert!(rim.3 > 0, "rim should be stroked");
    }

    #[test]
    fn blends_svg_layers_and_preserves_transparent_backdrops() {
        for (mode, expected) in [("multiply", 64), ("screen", 192), ("soft-light", 128)] {
            let img = render(
                &format!(
                    r##"<svg width="20" height="20"><rect width="10" height="20" fill="#808080"/><g style="mix-blend-mode:{mode}"><rect width="20" height="20" fill="#808080"/></g></svg>"##
                ),
                20,
                20,
            );
            assert!(px(&img, 5, 5).0.abs_diff(expected) <= 1, "{mode}");
            assert_eq!(px(&img, 15, 5), (128, 128, 128, 255));
        }
    }

    #[test]
    fn cropped_blur_matches_full_surface_at_edges_and_inside() {
        for sigma in [0.5, 2., 4.3, 5., 12.] {
            for (x, y) in [(0, 0), (110, 57), (225, 105)] {
                let mut region = Surface::new(241, 121);
                for row in y..y + 16 {
                    for col in x..x + 16 {
                        region.blend(
                            col,
                            row,
                            Color {
                                r: 242,
                                g: 56,
                                b: 128,
                                a: 197,
                            },
                        );
                    }
                }
                let mut full = Surface::new(region.w, region.h);
                full.px.copy_from_slice(&region.px);
                blur_surface(&mut region, sigma);
                blur_full(&mut full, sigma);
                assert!(region.px == full.px, "{sigma} at {x},{y}");
            }
        }
    }

    #[test]
    fn gaussian_blur_spreads_alpha_without_darkening_the_source() {
        let img = render(
            r##"<svg width="40" height="40"><defs><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs><rect x="10" y="10" width="20" height="20" fill="red" filter="url(#f)"/></svg>"##,
            40,
            40,
        );
        let (r, _, _, a) = px(&img, 9, 20);
        assert!(a > 0 && a < 128);
        assert_eq!(r, 255);
    }

    #[test]
    fn fill_opacity_is_applied() {
        let img = render(
            r#"<svg width="20" height="20">
                 <rect x="0" y="0" width="20" height="20" fill="red" fill-opacity="0.5"/>
               </svg>"#,
            20,
            20,
        );
        let (r, _, _, a) = px(&img, 10, 10);
        assert_eq!(r, 255);
        assert!((120..=135).contains(&a), "alpha ~128, got {a}");
    }

    #[test]
    fn handles_no_attrs_without_crashing() {
        // Degenerate: empty svg, zero-size shapes, unknown elements — must not panic.
        let img = render(
            r##"<svg width="10" height="10">
                 <rect/><circle/><defs><linearGradient/></defs><use href="#x"/>
                 <path d="garbage Z M"/>
               </svg>"##,
            10,
            10,
        );
        assert_eq!(img.w, 10);
        assert_eq!(px(&img, 5, 5).3, 0);
    }

    #[test]
    fn arc_command_renders_pixels() {
        // A path using an arc (A) command should produce filled pixels (arc flattening works).
        let img = render(
            r#"<svg width="50" height="50">
                 <path d="M5 25 A20 20 0 1 1 45 25 L45 45 L5 45 Z" fill="red"/>
               </svg>"#,
            50,
            50,
        );
        // Somewhere inside the half-disc + base should be red.
        assert_eq!(px(&img, 25, 35).0, 255, "arc-bounded shape filled");
    }

    #[test]
    fn path_packed_decimals_parse_as_separate_numbers() {
        // SVG path data may omit separators where a second `.` starts a new number: `.5.5` = 0.5,0.5.
        // Square corners (0.5,0.5),(19.5,0.5),(19.5,19.5),(0.5,19.5). Before the fix the tokenizer
        // swallowed both dots into one unparseable token and the path produced nothing.
        let img = render(
            r#"<svg width="20" height="20"><path d="M.5.5 19.5.5 19.5 19.5.5 19.5Z" fill="red"/></svg>"#,
            20,
            20,
        );
        assert_eq!(
            px(&img, 10, 10).0,
            255,
            "packed-decimal path coords should produce a filled square"
        );
    }

    #[test]
    fn nested_svg_positions_and_scales_inner_viewport() {
        // Outer 100x100; an inner <svg> at (10,10) sized 40x40 with its own 0..10 viewBox holds a
        // full red rect. The inner content should fill (10,10)..(50,50) and nothing outside it.
        let img = render(
            r#"<svg width="100" height="100" viewBox="0 0 100 100">
                 <svg x="10" y="10" width="40" height="40" viewBox="0 0 10 10">
                   <rect width="10" height="10" fill="red"/>
                 </svg>
               </svg>"#,
            100,
            100,
        );
        assert_eq!(
            px(&img, 30, 30).0,
            255,
            "inner rect red inside the nested viewport"
        );
        assert_eq!(px(&img, 30, 30).3, 255);
        assert_eq!(
            px(&img, 5, 5).3,
            0,
            "above/left of the nested viewport is empty"
        );
        assert_eq!(
            px(&img, 70, 70).3,
            0,
            "below/right of the nested viewport is empty"
        );
    }

    #[test]
    fn use_renders_referenced_element_at_offset() {
        // A <rect> defined in <defs> is drawn by <use> translated to (60,60).
        let img = render(
            r##"<svg width="100" height="100" viewBox="0 0 100 100" xmlns:xlink="http://www.w3.org/1999/xlink">
                 <defs><rect id="r" width="20" height="20" fill="blue"/></defs>
                 <use xlink:href="#r" x="60" y="60"/>
               </svg>"##,
            100,
            100,
        );
        assert_eq!(
            px(&img, 70, 70),
            (0, 0, 255, 255),
            "use'd rect drawn at its offset"
        );
        assert_eq!(
            px(&img, 10, 10).3,
            0,
            "the original defs rect is not drawn in place"
        );
    }

    #[test]
    fn hidden_svg_groups_and_paths_do_not_paint() {
        let doc = html::parse(
            r#"<svg width="30" height="10"><g class="off"><rect width="10" height="10"/></g>
            <path class="off" d="M10 0H20V10H10Z"/><rect x="20" width="10" height="10"/></svg>"#,
        );
        let styles = style::cascade(&doc, &[css::parse(".off { display:none }")]);
        let img = rasterize_svg(&doc, svg_id(&doc), 30, 10, None, Some(&styles));
        assert_eq!(px(&img, 5, 5).3, 0);
        assert_eq!(px(&img, 15, 5).3, 0);
        assert_eq!(px(&img, 25, 5).3, 255);
    }

    #[test]
    fn presentation_paint_resolves_inherited_variables_and_fallbacks() {
        let doc = html::parse(
            r#"<svg style="--ink:blue" width="20" height="10"><rect width="10" height="10" fill="var(--ink, red)"/><rect x="10" width="10" height="10" fill="var(--missing, white)"/></svg>"#,
        );
        let styles = style::cascade(&doc, &[]);
        let img = rasterize_svg(&doc, svg_id(&doc), 20, 10, None, Some(&styles));
        assert_eq!(px(&img, 5, 5), (0, 0, 255, 255));
        assert_eq!(px(&img, 15, 5), (255, 255, 255, 255));
    }

    #[test]
    fn css_gradient_stops_and_unfilled_outlines_preserve_the_background() {
        let mut doc = html::parse(
            r##"<svg width="50" height="10">
          <defs><linearGradient id="snow"><stop offset="0" stop-color="red"/></linearGradient>
          <linearGradient id="snow"><stop class="top" offset="0" stop-color="black"/>
          <stop class="bottom" offset="1"/></linearGradient></defs>
          <rect fill="url(#snow)" width="20" height="10"/>
          <rect class="paint" x="20" width="20" height="10"/>
          <path class="outline" d="M0 0H50V10H0Z" fill="black"/>
        </svg>"##,
        );
        let stale = SvgIds::new(&doc).find("snow").unwrap();
        let parent = doc.get(stale).parent.unwrap();
        doc.get_mut(parent).children.retain(|&id| id != stale);
        doc.get_mut(stale).parent = None;
        let sheet = css::parse(
            "svg{--ice:#cceeff}
            .top{stop-color:white}.bottom{stop-color:var(--ice)}
            .paint{fill:url(#snow)}.outline{fill:none;stroke:blue}",
        );
        let styles = style::cascade(&doc, &[sheet]);
        let img = rasterize_svg(&doc, svg_id(&doc), 50, 10, None, Some(&styles));
        for x in [0, 20] {
            assert!(px(&img, x + 2, 5).0 > 240);
            assert!(px(&img, x + 18, 5).0 < 220);
            assert_eq!(px(&img, x + 18, 5).2, 255);
        }
        assert_eq!(px(&img, 45, 5).3, 0);
    }

    #[test]
    fn rotated_radial_gradient_uses_both_transformed_axes() {
        let img = render(
            r##"<svg width="64" height="64"><defs>
            <radialGradient id="g" gradientUnits="userSpaceOnUse" cx="0" cy="0" r="1"
              gradientTransform="translate(32 32) rotate(90) scale(24 8)">
            <stop stop-color="white"/><stop offset="1" stop-color="black"/>
            </radialGradient></defs><rect width="64" height="64" fill="url(#g)"/></svg>"##,
            64,
            64,
        );
        assert!(px(&img, 32, 32).0 > 220);
        assert!((105..145).contains(&px(&img, 32, 44).0));
        assert_eq!(px(&img, 44, 32).0, 0);
    }

    #[test]
    fn gradient_stroke_preserves_the_unpainted_center() {
        let img = render(
            r##"<svg width="40" height="40">
              <defs><linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" x2="40">
                <stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/>
              </linearGradient></defs>
              <g fill="none" stroke="url(#g)" stroke-width="4">
                <circle cx="20" cy="20" r="14"/>
                <line x1="0" x2="40" y1="2" y2="2"/>
              </g></svg>"##,
            40,
            40,
        );
        assert!(px(&img, 6, 20).0 > 180);
        assert!(px(&img, 34, 20).2 > 180);
        assert_eq!(px(&img, 20, 20).3, 0);
        assert!(px(&img, 36, 2).2 > 180);
    }

    #[test]
    fn vertical_gradient_varies_along_a_row_only_when_skewed() {
        let draw = |transform: &str| {
            let svg = format!(
                r##"<svg width="200" height="200"><linearGradient id="g" x1="0" y1="0" x2="0" y2="1" gradientTransform="{transform}"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient><rect width="200" height="200" fill="url(#g)"/></svg>"##
            );
            render(&svg, 200, 200)
        };
        let straight = draw("");
        assert!(px(&straight, 0, 5).0 > 240 && px(&straight, 0, 195).2 > 240);
        for y in [5, 100, 195] {
            assert_eq!(px(&straight, 0, y), px(&straight, 199, y));
        }
        let skewed = draw("skewY(30)");
        assert!(px(&skewed, 0, 100).0.abs_diff(px(&skewed, 199, 100).0) > 50);
    }

    #[test]
    fn linear_gradient_fill_interpolates_left_to_right() {
        // A 100x100 rect filled with a userSpaceOnUse red→blue horizontal gradient: left edge red,
        // right edge blue.
        let img = render(
            r##"<svg width="100" height="100" viewBox="0 0 100 100">
                 <defs>
                   <linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="100" y2="0">
                     <stop offset="0%" stop-color="#ff0000"/>
                     <stop offset="100%" stop-color="#0000ff"/>
                   </linearGradient>
                 </defs>
                 <rect width="100" height="100" fill="url(#g)"/>
               </svg>"##,
            100,
            100,
        );
        let left = px(&img, 3, 50);
        let right = px(&img, 96, 50);
        assert!(left.0 > 200 && left.2 < 60, "left edge red, got {left:?}");
        assert!(
            right.2 > 200 && right.0 < 60,
            "right edge blue, got {right:?}"
        );
        assert_eq!(left.3, 255);
    }

    #[test]
    fn use_references_group_with_transform() {
        // <use> of a <g> containing a rect, with the use translated — the group's contents appear
        // at the use offset (covers the Commons-logo pattern of <use> + transformed groups).
        let img = render(
            r##"<svg width="100" height="100" viewBox="0 0 100 100" xmlns:xlink="http://www.w3.org/1999/xlink">
                 <defs><g id="g"><rect width="10" height="10" fill="red"/></g></defs>
                 <use xlink:href="#g" x="40" y="40"/>
               </svg>"##,
            100,
            100,
        );
        assert_eq!(px(&img, 44, 44).0, 255, "group drawn via use at offset");
    }
}
