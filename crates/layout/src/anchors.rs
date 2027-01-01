//! Resolve anchor() from physical border boxes once normal-flow layout is complete.
use crate::*;
use style::{ComputedStyle, Direction, WritingMode};

pub(crate) struct Anchors<'a> {
    boxes: HashMap<&'a str, Rect>,
    flow: (WritingMode, Direction),
}

impl<'a> Anchors<'a> {
    pub(crate) fn new(parent: &LayoutBox, styles: &'a HashMap<dom::NodeId, ComputedStyle>) -> Self {
        let flow = style_of(parent, styles)
            .map(|s| (s.writing_mode, s.direction))
            .unwrap_or((WritingMode::HorizontalTb, Direction::Ltr));
        let mut anchors = Self {
            boxes: HashMap::new(),
            flow,
        };
        for child in &parent.children {
            if !is_out_of_flow(child, styles) {
                anchors.add(child, styles);
            }
        }
        anchors
    }

    pub(crate) fn add(
        &mut self,
        child: &LayoutBox,
        styles: &'a HashMap<dom::NodeId, ComputedStyle>,
    ) {
        if let Some(names) =
            style_of(child, styles).and_then(|s| s.extra_properties.get("anchor-name"))
        {
            for name in names
                .split(',')
                .map(str::trim)
                .filter(|s| s.starts_with("--"))
            {
                self.boxes.insert(name, child.dimensions.border_box());
            }
        }
    }

    pub(crate) fn inset(
        &self,
        css: &ComputedStyle,
        cb: Rect,
        edge: &str,
        args: &str,
    ) -> Option<f32> {
        let (query, fallback) = args
            .split_once(',')
            .map_or((args, None), |(q, f)| (q, Some(f.trim())));
        let horizontal = matches!(edge, "left" | "right");
        let end = matches!(edge, "right" | "bottom");
        let (origin, extent) = if horizontal {
            (cb.x, cb.width)
        } else {
            (cb.y, cb.height)
        };
        let resolve = || {
            let mut name = css
                .extra_properties
                .get("position-anchor")
                .map(String::as_str);
            let mut side = None;
            for part in query.split_ascii_whitespace() {
                if part.starts_with("--") {
                    name = Some(part);
                } else {
                    side = Some(part);
                }
            }
            let rect = self.boxes.get(name?)?;
            if matches!(edge, "width" | "height") {
                return match side.unwrap_or(edge) {
                    "width" => Some(rect.width),
                    "height" => Some(rect.height),
                    "inline" | "block" => Some(
                        if (side == Some("inline")) == (self.flow.0 == WritingMode::HorizontalTb) {
                            rect.width
                        } else {
                            rect.height
                        },
                    ),
                    _ => None,
                };
            }
            let (start, size) = if horizontal {
                (rect.x, rect.width)
            } else {
                (rect.y, rect.height)
            };
            let side = side?.to_ascii_lowercase();
            let fraction = match side.as_str() {
                "left" if horizontal => 0.,
                "right" if horizontal => 1.,
                "top" if !horizontal => 0.,
                "bottom" if !horizontal => 1.,
                "center" => 0.5,
                "inside" if end => 1.,
                "outside" if !end => 1.,
                "inside" | "outside" => 0.,
                logical => {
                    let (writing, direction) = if logical.starts_with("self-") {
                        (css.writing_mode, css.direction)
                    } else {
                        self.flow
                    };
                    let reverse = match (horizontal, writing) {
                        (false, WritingMode::HorizontalTb) | (true, WritingMode::VerticalLr) => {
                            false
                        }
                        (true, WritingMode::VerticalRl) => true,
                        _ => direction == Direction::Rtl,
                    };
                    let f = match logical {
                        "start" | "self-start" => 0.,
                        "end" | "self-end" => 1.,
                        _ => logical.strip_suffix('%')?.parse::<f32>().ok()? / 100.,
                    };
                    if reverse {
                        1. - f
                    } else {
                        f
                    }
                }
            };
            let offset = start + fraction * size - origin;
            Some(if end { extent - offset } else { offset })
        };
        resolve().or_else(|| {
            let fallback = fallback?;
            if let Some(pct) = fallback.strip_suffix('%') {
                return Some(extent * pct.parse::<f32>().ok()? / 100.);
            }
            style::eval_with_container_height(fallback, css.font_size, None)
        })
    }
}
