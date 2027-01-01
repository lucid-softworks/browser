//! Clip geometry is evaluated once per layout snapshot. Descendants share
//! ancestor clips via indices, so deep trees need no recursive traversal.
use super::{client_transform, Affine, LayoutBox, Rect};
use crate::svg::geometry::flatten_path;

type Point = (f32, f32);
type Corners = [Point; 4];

enum Shape {
    Axis(Rect, bool),
    Box(Rect, Corners),
    Ellipse(Point, Point),
    Path(Vec<Vec<Point>>, bool),
}

fn dimension(s: &str, size: f32, scale: f32) -> Option<f32> {
    if let Some(pct) = s.strip_suffix('%') {
        Some(pct.parse::<f32>().ok()? * size / 100.)
    } else {
        Some(s.strip_suffix("px")?.parse::<f32>().ok()? * scale)
    }
}

fn four(s: &str) -> Option<[&str; 4]> {
    Some(
        match s.split_ascii_whitespace().collect::<Vec<_>>().as_slice() {
            [a] => [*a; 4],
            [a, b] => [*a, *b, *a, *b],
            [a, b, c] => [*a, *b, *c, *b],
            [a, b, c, d] => [*a, *b, *c, *d],
            _ => return None,
        },
    )
}

fn rounded(rect: Rect, mut radii: Corners) -> Shape {
    let [tl, tr, br, bl] = radii;
    // Reduce all radii proportionally until adjacent corners do not overlap.
    let factor = (rect.width / (tl.0 + tr.0).max(bl.0 + br.0))
        .min(rect.height / (tl.1 + bl.1).max(tr.1 + br.1))
        .clamp(0., 1.);
    for (rx, ry) in &mut radii {
        *rx *= factor;
        *ry *= factor;
    }
    Shape::Box(rect, radii)
}

fn shape(value: &str, rect: Rect, scale: f32) -> Option<Shape> {
    let (name, body) = value.strip_suffix(')')?.split_once('(')?;
    let Rect {
        x,
        y,
        width: w,
        height: h,
    } = rect;
    let dx = |v: &str| dimension(v, w, scale);
    let dy = |v: &str| dimension(v, h, scale);
    let point = |s: &str| {
        let (a, b) = s.trim().split_once(' ')?;
        Some((x + dx(a)?, y + dy(b)?))
    };
    match name {
        "circle" | "ellipse" => {
            let (radii, pos) = body.split_once("at ").unwrap_or((body, "50% 50%"));
            let (cx, cy) = point(pos)?;
            let sides = |s: &str, a: f32, b: f32, size: f32| match s {
                "closest-side" => Some(a.min(b)),
                "farthest-side" => Some(a.max(b)),
                _ => dimension(s, size, scale),
            };
            let mut tokens = radii.split_ascii_whitespace();
            let a = tokens.next().unwrap_or("closest-side");
            let (rx, ry) = if name == "circle" {
                let extreme = if a == "farthest-side" {
                    f32::max
                } else {
                    f32::min
                };
                let r = sides(
                    a,
                    extreme((cx - x).abs(), (cy - y).abs()),
                    extreme((x + w - cx).abs(), (y + h - cy).abs()),
                    w.hypot(h) / std::f32::consts::SQRT_2,
                )?;
                (r, r)
            } else {
                (
                    sides(a, (cx - x).abs(), (x + w - cx).abs(), w)?,
                    sides(
                        tokens.next().unwrap_or("closest-side"),
                        (cy - y).abs(),
                        (y + h - cy).abs(),
                        h,
                    )?,
                )
            };
            Some(Shape::Ellipse((cx, cy), (rx, ry)))
        }
        "inset" | "xywh" => {
            let (edges, round) = body.split_once(" round ").unwrap_or((body, "0px"));
            let [a, b, c, d] = four(edges)?;
            let inner = if name == "xywh" {
                Rect {
                    x: x + dx(a)?,
                    y: y + dy(b)?,
                    width: dx(c)?,
                    height: dy(d)?,
                }
            } else {
                let (top, right, bottom, left) = (dy(a)?, dx(b)?, dy(c)?, dx(d)?);
                Rect {
                    x: x + left,
                    y: y + top,
                    width: w - left - right,
                    height: h - top - bottom,
                }
            };
            let (rx, ry) = round.split_once(" / ").unwrap_or((round, round));
            let (rx, ry) = (four(rx)?, four(ry)?);
            let mut corners = [(0., 0.); 4];
            for i in 0..4 {
                corners[i] = (
                    dimension(rx[i], inner.width, scale)?,
                    dimension(ry[i], inner.height, scale)?,
                );
            }
            Some(rounded(inner, corners))
        }
        "polygon" | "path" => {
            let even = body.starts_with("evenodd,");
            let body = body
                .strip_prefix("evenodd,")
                .or_else(|| body.strip_prefix("nonzero,"))
                .unwrap_or(body)
                .trim();
            let contours = if name == "polygon" {
                vec![body.split(',').map(point).collect::<Option<Vec<_>>>()?]
            } else {
                let m = Affine::translate(x, y).then(Affine::scale(scale, scale));
                flatten_path(body.trim_matches(['"', '\'']), &m).0
            };
            Some(Shape::Path(contours, even))
        }
        _ => None,
    }
}

fn inside(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

impl Shape {
    fn contains(&self, x: f32, y: f32) -> bool {
        let ellipse =
            |dx: f32, dy: f32, rx: f32, ry: f32| (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.;
        match self {
            Self::Axis(r, horizontal) => {
                if *horizontal {
                    x >= r.x && x < r.x + r.width
                } else {
                    y >= r.y && y < r.y + r.height
                }
            }
            Self::Box(r, corners) => {
                let (left, top, right, bottom) =
                    (x - r.x, y - r.y, r.x + r.width - x, r.y + r.height - y);
                inside(*r, x, y)
                    && [(left, top), (right, top), (right, bottom), (left, bottom)]
                        .into_iter()
                        .zip(corners)
                        .all(|((u, v), &(rx, ry))| {
                            u >= rx || v >= ry || ellipse(u - rx, v - ry, rx, ry)
                        })
            }
            Self::Ellipse((cx, cy), (rx, ry)) => ellipse(x - cx, y - cy, *rx, *ry),
            Self::Path(paths, even) => {
                let mut winding = 0;
                for path in paths {
                    let Some(&(mut a, mut b)) = path.last() else {
                        continue;
                    };
                    for &(c, d) in path {
                        if (b > y) != (d > y) && x < a + (c - a) * (y - b) / (d - b) {
                            winding += if d > b { 1 } else { -1 };
                        }
                        (a, b) = (c, d);
                    }
                }
                if *even {
                    winding % 2 != 0
                } else {
                    winding != 0
                }
            }
        }
    }
}

struct Clip {
    parent: Option<usize>,
    inverse: Affine,
    shape: Shape,
}

/// Individual boxes in paint order. Keep fragments separate so gaps
/// between lines cannot receive a text hit.
#[derive(Default)]
pub struct HitRegions {
    regions: Vec<(dom::NodeId, Rect, Option<usize>)>,
    clips: Vec<Clip>,
    to_css: f32,
}

impl HitRegions {
    pub fn from_layout(root: &LayoutBox, to_css: f32) -> Self {
        let mut out = Self {
            to_css,
            ..Default::default()
        };
        let scale = 1. / to_css;
        let mut pending = vec![(root, None, None)];
        while let Some((b, mut clip, parent)) = pending.pop() {
            let extras = b.style.extras.as_deref();
            if extras.is_some_and(|e| e.backface_hidden) {
                continue;
            }
            let matrix = client_transform(b, parent);
            let Some(inverse) = matrix.unwrap_or_else(Affine::identity).invert() else {
                continue;
            };
            let mut push = |parent, shape| {
                out.clips.push(Clip {
                    parent,
                    inverse,
                    shape,
                });
                Some(out.clips.len() - 1)
            };
            let border = b.dimensions.border_box();
            let square = [(0., 0.); 4];
            if let Some(rect) = b.clip_rect() {
                clip = push(clip, Shape::Box(rect, square));
            }
            if let Some(path) = extras
                .and_then(|e| e.clip_path.as_deref())
                .and_then(|s| shape(s, border, scale))
            {
                clip = push(clip, path);
            }
            let corners = extras
                .and_then(|e| e.hit_corner_radii.as_deref())
                .map(|radii| {
                    radii.each_ref().map(|s| {
                        let (u, v) = s.split_once(' ').unwrap_or((s, s));
                        (
                            dimension(u, border.width, scale).unwrap_or_default(),
                            dimension(v, border.height, scale).unwrap_or_default(),
                        )
                    })
                })
                .unwrap_or(square);
            let mut add = |id, rect: Rect, corners| {
                if rect.width > 0. && rect.height > 0. {
                    let precise = if matrix.is_some() || corners != square {
                        push(clip, rounded(rect, corners))
                    } else {
                        clip
                    };
                    out.regions
                        .push((id, super::projected_bounds(rect, matrix), precise));
                }
            };
            if let Some(id) = b.split_inline_parent {
                add(id, b.dimensions.margin_box(), square);
            }
            if let Some(id) = b
                .pointer_node()
                .filter(|_| b.style.accepts_pointer_events())
            {
                add(id, border, corners);
            }
            let axes = b.style.overflow_clip_axes();
            if axes[0] != axes[1] {
                clip = push(clip, Shape::Axis(b.overflow_clip_geometry().0, axes[0]));
            } else if axes[0] {
                let (padding, edge) = b.overflow_clip_geometry();
                let sides = [
                    (edge.left, edge.top),
                    (edge.right, edge.top),
                    (edge.right, edge.bottom),
                    (edge.left, edge.bottom),
                ];
                let inner = std::array::from_fn(|i| {
                    (
                        (corners[i].0 - sides[i].0).max(0.),
                        (corners[i].1 - sides[i].1).max(0.),
                    )
                });
                clip = push(clip, rounded(padding, inner));
            }
            pending.extend(b.children.iter().rev().map(|child| (child, clip, matrix)));
        }
        out
    }

    pub fn node_at(&self, x: f32, y: f32) -> Option<dom::NodeId> {
        let (x, y) = (x / self.to_css, y / self.to_css);
        self.regions.iter().rev().find_map(|&(id, r, mut index)| {
            if !inside(r, x, y) {
                return None;
            }
            while let Some(i) = index {
                let clip = &self.clips[i];
                let (u, v) = clip.inverse.apply(x, y);
                if !clip.shape.contains(u, v) {
                    return None;
                }
                index = clip.parent;
            }
            Some(id)
        })
    }
}
