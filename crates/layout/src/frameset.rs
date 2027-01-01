//! Legacy framesets divide the viewport into independent browsing contexts.
use crate::*;
use dom::{Document, ElementData, NodeData, NodeId};

fn element(doc: &Document, id: NodeId) -> Option<&ElementData> {
    match &doc.get(id).data {
        NodeData::Element(el) if el.namespace.is_none() => Some(el),
        _ => None,
    }
}

pub(super) fn layout(
    doc: &Document,
    styles: &HashMap<NodeId, style::ComputedStyle>,
    width: f32,
    height: f32,
) -> Option<LayoutBox> {
    let child = |id, name: &str| {
        doc.get(id)
            .children
            .iter()
            .copied()
            .find(|&n| element(doc, n).is_some_and(|el| el.tag == name))
    };
    let html = child(doc.root(), "html")?;
    let set = child(html, "frameset")?;
    // A script can insert both siblings. In that case the body still
    // participates in normal layout and can propagate viewport overflow.
    if child(html, "body").is_some() {
        return None;
    }
    let viewport = Rect {
        x: 0.,
        y: 0.,
        width,
        height,
    };
    let mut root = LayoutBox::new(BoxContent::Block, PaintStyle::default(), None);
    root.dimensions.content = viewport;
    let mut page = LayoutBox::new(BoxContent::Block, PaintStyle::default(), Some(html));
    page.dimensions.content = viewport;
    page.children.push(place(doc, styles, set, viewport, 6.));
    root.children.push(page);
    Some(root)
}

// Allocate pixels first, then percentages, then weighted star lengths.
// Keep cumulative edges integral so fractional shares tile the viewport.
fn tracks(spec: Option<&str>, size: f32, gap: f32) -> Vec<(f32, f32)> {
    let fields = spec.unwrap_or("*").trim_end_matches(',').split(',');
    let mut lengths = Vec::new();
    let mut totals = [0.; 3];
    for field in fields {
        let field = field.trim();
        let (kind, number) = if let Some(n) = field.strip_suffix('*') {
            (2, n)
        } else if let Some(n) = field.strip_suffix('%') {
            (1, n)
        } else {
            (0, field)
        };
        let mut value = number.trim().parse::<u32>().unwrap_or(0) as f64;
        if kind == 2 {
            value = value.max(1.);
        }
        totals[kind] += value;
        lengths.push((kind, value));
    }
    let available = (size - gap * (lengths.len() - 1) as f32).max(0.) as f64;
    let fixed = totals[0].min(available);
    let percent = (available * totals[1] / 100.).min(available - fixed);
    let mut budgets = [fixed, percent, available - fixed - percent];
    if totals[2] == 0. {
        if totals[1] > 0. {
            budgets[1] = available - fixed;
        } else if totals[0] > 0. {
            budgets[0] = available;
        } else {
            totals[0] = lengths.len() as f64;
            budgets[0] = available;
            lengths.fill((0, 1.));
        }
    }
    let mut edge: f64 = 0.;
    lengths
        .into_iter()
        .enumerate()
        .map(|(i, (kind, n))| {
            let start = edge.round();
            edge += budgets[kind] * n / totals[kind].max(1.);
            (start as f32 + i as f32 * gap, (edge.round() - start) as f32)
        })
        .collect()
}

fn place(
    doc: &Document,
    styles: &HashMap<NodeId, style::ComputedStyle>,
    id: NodeId,
    rect: Rect,
    inherited_gap: f32,
) -> LayoutBox {
    let el = element(doc, id).unwrap();
    let mut paint = styles.get(&id).map(paint_style_of).unwrap_or_default();
    let frame = el.tag == "frame";
    if !frame && paint.background_color.is_none() {
        paint.background_color = Some((192, 192, 192));
        paint.background_alpha = 255;
    }
    let mut bx = LayoutBox::new(
        if frame {
            BoxContent::Image(id)
        } else {
            BoxContent::Block
        },
        paint,
        Some(id),
    );
    bx.dimensions.content = rect;
    if frame {
        return bx;
    }
    let attr = |key: &str| el.attrs.get(key).map(String::as_str);
    let gap = if attr("frameborder").is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("no")) {
        0.
    } else {
        attr("border")
            .and_then(|s| s.parse::<u16>().ok())
            .map(f32::from)
            .unwrap_or(inherited_gap)
    };
    let rows = tracks(attr("rows"), rect.height, gap);
    let cols = tracks(attr("cols"), rect.width, gap);
    let cells = rows.iter().flat_map(|&(y, height)| {
        cols.iter().map(move |&(x, width)| Rect {
            x: rect.x + x,
            y: rect.y + y,
            width,
            height,
        })
    });
    let children = doc.get(id).children.iter().copied().filter(|&n| {
        element(doc, n).is_some_and(|e| matches!(e.tag.as_str(), "frame" | "frameset"))
    });
    for (child, cell) in children.zip(cells) {
        bx.children
            .push(grow_stack(|| place(doc, styles, child, cell, gap)));
    }
    bx
}

#[test]
fn fixed_percent_and_weighted_frames_share_the_remaining_area() {
    assert_eq!(
        tracks(Some("100,25%,*,2*"), 1018., 6.),
        vec![(0., 100.), (106., 250.), (362., 217.), (585., 433.)]
    );
    assert_eq!(tracks(Some("70,*"), 800., 6.), vec![(0., 70.), (76., 724.)]);
}
