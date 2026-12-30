//! Client-side image map hit testing in CSS pixels relative to the image.
use dom::{Document, NodeData, NodeId};

pub(super) fn hit(doc: &Document, name: &str, x: f32, y: f32) -> Option<NodeId> {
    if name.is_empty() || x < 0. || y < 0. {
        return None;
    }
    let mut stack = vec![doc.root()];
    while let Some(id) = stack.pop() {
        let node = doc.get(id);
        if let NodeData::Element(e) = &node.data {
            if e.tag == "map" && e.attrs.get("name").is_some_and(|n| n == name) {
                return node.children.iter().copied().find(|&child| {
                    let NodeData::Element(area) = &doc.get(child).data else {
                        return false;
                    };
                    area.tag == "area"
                        && contains(
                            area.attrs.get("shape").map_or("rect", String::as_str),
                            area.attrs.get("coords").map_or("", String::as_str),
                            x,
                            y,
                        )
                });
            }
        }
        stack.extend(node.children.iter().rev().copied());
    }
    None
}

fn contains(shape: &str, raw: &str, x: f32, y: f32) -> bool {
    if shape.eq_ignore_ascii_case("default") {
        return true;
    }
    let Ok(points) = raw
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    if !points.iter().all(|p| p.is_finite()) {
        return false;
    }
    match (shape.to_ascii_lowercase().as_str(), points.as_slice()) {
        ("circle" | "circ", [cx, cy, r, ..]) => *r > 0. && (x - cx).hypot(y - cy) <= *r,
        ("poly" | "polygon", p) if p.len() >= 6 => {
            let pairs = p.as_chunks::<2>().0.iter();
            let mut prev = pairs.clone().next_back().unwrap();
            let mut inside = false;
            for next in pairs {
                if (prev[1] > y) != (next[1] > y)
                    && x < (next[0] - prev[0]) * (y - prev[1]) / (next[1] - prev[1]) + prev[0]
                {
                    inside = !inside;
                }
                prev = next;
            }
            inside
        }
        ("poly" | "polygon" | "circle" | "circ", _) => false,
        (_, [l, t, r, b, ..]) => {
            (l.min(*r)..=l.max(*r)).contains(&x) && (t.min(*b)..=t.max(*b)).contains(&y)
        }
        _ => false,
    }
}

#[test]
fn image_map_regions() {
    assert!(contains("rect", "178,136,33,92", 40., 100.));
    assert!(contains("circle", "10 10 5", 13., 14.));
    assert!(contains("poly", "0,0,20,0,0,20", 4., 5.));
    assert!(!contains("poly", "0,0,20,0,0,20", 15., 15.));
    assert!(!contains("rect", "1,2,invalid,3,4", 2., 3.));
}
