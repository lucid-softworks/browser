//! Resolve CSS2 table borders before assigning track sizes. Each grid line
//! is shared by both adjacent cells, with half its width inside each track.
use super::*;
use style::{BorderStyle, ComputedStyle, Rgba};

#[derive(Clone, Copy)]
struct Stroke {
    width: f32,
    kind: BorderStyle,
    color: Rgba,
    origin: u8,
}

impl Stroke {
    fn outranks(self, other: Self) -> bool {
        (
            self.kind == BorderStyle::Hidden,
            self.width,
            self.kind,
            self.origin,
        ) > (
            other.kind == BorderStyle::Hidden,
            other.width,
            other.kind,
            other.origin,
        )
    }
}

type Origin = (Option<dom::NodeId>, Option<dom::NodeId>);

/// (vertical, grid line, offset along line)
type Segment = (bool, usize, usize);

#[derive(Default)]
struct Grid(HashMap<Segment, Stroke>);

impl Grid {
    // At a junction, resolve all four incident segments. In a tie
    // the cell earlier in row order owns the crossing, independently of
    // the order in which the painter visits the other three cells.
    fn junction(&self, row: usize, col: usize) -> Option<Rgba> {
        [
            (false, row, col.wrapping_sub(1)),
            (true, col, row.wrapping_sub(1)),
            (false, row, col),
            (true, col, row),
        ]
        .iter()
        .filter_map(|key| self.0.get(key).copied())
        .filter(|s| s.kind != BorderStyle::Hidden && s.width > 0.)
        .reduce(|best, next| if next.outranks(best) { next } else { best })
        .map(|s| s.color)
    }

    fn offer(&mut self, key: Segment, s: Option<&ComputedStyle>, side: usize, origin: u8) {
        let Some(s) = s else { return };
        let b = s.border;
        let width = [b.top, b.right, b.bottom, b.left][side];
        let kind = s.border_styles[side];
        if width == 0. && kind != BorderStyle::Hidden {
            return;
        }
        let (r, g, b) = s.border_color;
        let color = s
            .border_colors
            .map_or(Rgba { r, g, b, a: 255 }, |c| c[side]);
        let stroke = Stroke {
            kind,
            width,
            color,
            origin,
        };
        self.0
            .entry(key)
            .and_modify(|old| {
                if stroke.outranks(*old) {
                    *old = stroke
                }
            })
            .or_insert(stroke);
    }
}

fn parts(cell: &TableCell) -> [(bool, usize, std::ops::Range<usize>); 4] {
    let rows = cell.row..cell.row + cell.rowspan;
    let cols = cell.col..cell.col + cell.colspan;
    [
        (false, rows.start, cols.clone()),
        (true, cols.end, rows.clone()),
        (false, rows.end, cols),
        (true, cell.col, rows),
    ]
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve(
    table: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, ComputedStyle>,
    rows: &[Origin],
    columns: &[Column<'_>],
    cells: &mut [TableCell],
    height: usize,
    width: usize,
) {
    let mut grid = Grid::default();
    let get = |id: Option<dom::NodeId>| id.and_then(|i| styles.get(&i));
    let table_style = style_of(table, styles);
    let track = |vertical: bool, index: usize| -> Origin {
        if vertical {
            columns
                .get(index)
                .map(|c| (c.node, c.group))
                .unwrap_or_default()
        } else {
            rows.get(index).copied().unwrap_or_default()
        }
    };
    for cell in cells.iter() {
        for (side, (vertical, line, range)) in parts(cell).into_iter().enumerate() {
            let outer = line == 0 || line == if vertical { width } else { height };
            let (inside, outside) = if side == 0 || side == 3 {
                (line, line.wrapping_sub(1))
            } else {
                (line - 1, line)
            };
            let (owner, group) = track(vertical, inside);
            let (other, next_group) = track(vertical, outside);
            for offset in range {
                let key = (vertical, line, offset);
                // Ties between equal sources go to the earlier cell.
                grid.offer(key, style_of(&cell.boxx, styles), side, 5);
                let rank = if vertical { 2 } else { 4 };
                if owner != other {
                    grid.offer(key, get(owner), side, rank);
                }
                if group != next_group {
                    grid.offer(key, get(group), side, rank - 1);
                }
                if outer {
                    let (cross, cross_group) = track(!vertical, offset);
                    let rank = if vertical { 4 } else { 2 };
                    grid.offer(key, get(cross), side, rank);
                    grid.offer(key, get(cross_group), side, rank - 1);
                    grid.offer(key, table_style, side, 0);
                }
            }
        }
    }
    if grid.0.is_empty() {
        return;
    }
    let transparent = Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    let mut outer = [0f32; 4];
    for cell in cells {
        let mut colors = [transparent; 4];
        let mut widths = [0f32; 4];
        for (i, (vertical, line, range)) in parts(cell).into_iter().enumerate() {
            let mut best = None;
            for index in range {
                if let Some(&stroke) = grid.0.get(&(vertical, line, index)) {
                    if best.is_none_or(|prev| stroke.outranks(prev)) {
                        best = Some(stroke);
                    }
                }
            }
            if let Some(stroke) = best {
                colors[i] = stroke.color;
                widths[i] = stroke.width * 0.5;
                if line == 0 || line == if vertical { width } else { height } {
                    outer[i] = outer[i].max(widths[i]);
                }
            }
        }
        let (top, left) = (cell.row, cell.col);
        let (bottom, right) = (top + cell.rowspan, left + cell.colspan);
        let corners = [(top, left), (top, right), (bottom, right), (bottom, left)]
            .map(|(row, col)| grid.junction(row, col).unwrap_or(transparent));
        // The painter ordinarily draws top, right, bottom, then left.
        // Keep metadata only for crossings where that order is wrong.
        if corners != [colors[3], colors[1], colors[2], colors[3]] {
            cell.boxx
                .style
                .extras
                .get_or_insert_with(Default::default)
                .collapsed_corners = Some(corners);
        }
        cell.boxx.style.border_colors = Some(colors);
        cell.boxx.style.is_table_cell = true;
        cell.boxx.style.border_collapse = style::BorderCollapse::Collapse;
        cell.boxx.dimensions.border = Edges {
            top: widths[0],
            right: widths[1],
            bottom: widths[2],
            left: widths[3],
        };
    }
    // The other half of the perimeter belongs to the table. The cells
    // paint the winning color, so the table must not paint it again.
    let d = &mut table.dimensions;
    let old = d.border;
    let [top, right, bottom, left] = outer;
    d.border = Edges {
        top,
        right,
        bottom,
        left,
    };
    d.content.x += left - old.left;
    d.content.y += top - old.top;
    d.content.width += (old.left + old.right) * 0.5;
    table.style.border_colors = Some([transparent; 4]);
}
