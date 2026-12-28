//! Each background layer contributes one entry per list, while color is
//! allowed only in the last layer and is stored once.
use super::{
    mask::{layer, Kind},
    split,
};
pub(super) const INITIAL: [&str; 8] = [
    "none",
    "0% 0%",
    "auto",
    "repeat",
    "padding-box",
    "border-box",
    "scroll",
    "transparent",
];
pub(crate) fn expand(value: &str) -> Option<Vec<String>> {
    let parts = split(value, |c| c == ',');
    let (last, rest) = parts.split_last()?;
    let mut layers = rest
        .iter()
        .map(|v| layer(v, Kind::Background))
        .collect::<Option<Vec<_>>>()?;
    let last = layer(last, Kind::FinalBackground)?;
    let color = last[7].clone();
    layers.push(last);
    let mut values = (0..7)
        .map(|i| {
            layers
                .iter()
                .map(|l| l[i].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect::<Vec<_>>();
    values.push(color);
    Some(values)
}
pub(super) fn serialize(values: &[&str]) -> String {
    let columns = values[..7]
        .iter()
        .map(|s| split(s, |c| c == ','))
        .collect::<Vec<_>>();
    let count = columns[0].len();
    if !columns.iter().all(|c| c.len() == count) {
        return String::new();
    }
    let mut layers = vec![];
    for i in 0..count {
        let v = |k: usize| columns[k][i];
        let mut parts = vec![];
        if i + 1 == count && values[7] != INITIAL[7] {
            parts.push(values[7])
        }
        if v(0) != INITIAL[0] {
            parts.push(v(0))
        }
        if v(1) != INITIAL[1] || v(2) != INITIAL[2] {
            parts.push(v(1))
        }
        if v(2) != INITIAL[2] {
            parts.extend(["/", v(2)])
        }
        for k in [3, 6] {
            if v(k) != INITIAL[k] {
                parts.push(v(k))
            }
        }
        if v(4) == v(5) {
            parts.push(v(4))
        } else if v(4) == "border-box"
            && matches!(v(5), "text" | "border-area" | "border-area text")
        {
            parts.push(v(5))
        } else if v(4) != INITIAL[4] || v(5) != INITIAL[5] {
            parts.extend([v(4), v(5)])
        }
        layers.push(if parts.is_empty() {
            "none".into()
        } else {
            parts.join(" ")
        });
    }
    layers.join(", ")
}
