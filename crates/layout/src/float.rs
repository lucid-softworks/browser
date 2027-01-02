/// One placed float's margin-box rectangle, recorded in the coordinate space of the block
/// formatting context that owns it.
#[derive(Clone, Copy, Debug)]
struct FloatRect {
    top: f32,
    bottom: f32,
    left: f32,
    right: f32,
}

/// Tracks the floats placed within a single block formatting context so later floats pack beside
/// earlier ones (wrapping down when a row is full) and in-flow content can be narrowed to the gap
/// the floats leave. Coordinates are absolute (the same space layout boxes use).
///
/// Blocks can borrow an outer band and return local placements when their
/// floats participate in the enclosing formatting context.
#[derive(Default)]
pub(crate) struct FloatCtx {
    /// Left content edge of the formatting context (floats can't go left of this).
    left_edge: f32,
    /// Right content edge of the formatting context (floats can't go right of this).
    right_edge: f32,
    /// A negative inline margin can reach beyond an ordinary parent
    /// into space reserved by that parent in its own containing block.
    pub(crate) context_edges: (f32, f32),
    lefts: Vec<FloatRect>,
    rights: Vec<FloatRect>,
    /// Prefix borrowed from ancestor blocks for line wrapping and clearance.
    /// Only locally placed floats contribute to this block's auto height.
    inherited_left: usize,
    inherited_right: usize,
}

impl FloatCtx {
    pub(crate) fn new(left_edge: f32, right_edge: f32) -> Self {
        FloatCtx {
            left_edge,
            right_edge,
            context_edges: (left_edge, right_edge),
            lefts: Vec::new(),
            rights: Vec::new(),
            inherited_left: 0,
            inherited_right: 0,
        }
    }

    pub(crate) fn inherit_floats(&mut self, outer: &Self) {
        self.context_edges = (outer.left_edge, outer.right_edge);
        self.lefts.extend_from_slice(&outer.lefts);
        self.rights.extend_from_slice(&outer.rights);
        self.inherited_left = self.lefts.len();
        self.inherited_right = self.rights.len();
    }

    /// Move exclusions between nested logical coordinate systems.
    pub(crate) fn translate(&mut self, inline: f32, block: f32) {
        for f in self.lefts.iter_mut().chain(&mut self.rights) {
            f.top += block;
            f.bottom += block;
            f.left += inline;
            f.right += inline;
        }
    }

    pub(crate) fn export_local_to(&self, parent: &mut Self) {
        parent
            .lefts
            .extend_from_slice(&self.lefts[self.inherited_left..]);
        parent
            .rights
            .extend_from_slice(&self.rights[self.inherited_right..]);
    }

    /// True if no floats have been placed (the common case — lets callers skip all float work).
    pub(crate) fn is_empty(&self) -> bool {
        self.lefts.is_empty() && self.rights.is_empty()
    }

    /// The available horizontal band `[left, right]` for content occupying the vertical range
    /// `[y, y + height)`, after subtracting every float that overlaps that range.
    pub(crate) fn band(&self, y: f32, height: f32) -> (f32, f32) {
        let (left, right) = self.exclusions(y, height);
        let left = self.left_edge.max(left);
        (left, self.right_edge.min(right).max(left))
    }

    /// Whether measuring only at the current top can miss a lower obstruction.
    pub(crate) fn starts_below(&self, y: f32) -> bool {
        self.lefts.last().is_some_and(|f| f.top > y)
            || self.rights.last().is_some_and(|f| f.top > y)
    }

    /// Unclipped obstacles also constrain a descendant that extends
    /// outside its own containing block via a negative margin or width.
    pub(crate) fn exclusions(&self, y: f32, height: f32) -> (f32, f32) {
        let y0 = y;
        let y1 = y + height.max(0.0);
        let overlaps = |f: &FloatRect| f.right > f.left && f.top < y1 && f.bottom > y0;
        let mut left = f32::NEG_INFINITY;
        let mut right = f32::INFINITY;
        for f in &self.lefts {
            if overlaps(f) {
                left = left.max(f.right);
            }
        }
        for f in &self.rights {
            if overlaps(f) {
                right = right.min(f.left);
            }
        }
        (left, right)
    }

    /// The smallest float bottom strictly greater than `y` — the next vertical position where the
    /// available band could widen. `None` if no float extends below `y` (caller stops searching).
    pub(crate) fn next_bottom_below(&self, y: f32) -> Option<f32> {
        self.lefts
            .iter()
            .chain(self.rights.iter())
            .map(|f| f.bottom)
            .filter(|&b| b > y + 0.01)
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
    }

    /// Only a float adjoining the parent's top margin would move with
    /// that margin. Inherited floats have already been placed independently.
    pub(crate) fn adjoining_clearance(&self, clear: style::Clear, top: f32) -> bool {
        (matches!(clear, style::Clear::Left | style::Clear::Both)
            && self.lefts[self.inherited_left..]
                .iter()
                .any(|f| f.bottom > top))
            || (matches!(clear, style::Clear::Right | style::Clear::Both)
                && self.rights[self.inherited_right..]
                    .iter()
                    .any(|f| f.bottom > top))
    }

    /// The lowest bottom edge among floats on the cleared side(s), or `min_y` if none — i.e. the y a
    /// `clear`ed box must drop to so it sits below those floats.
    pub(crate) fn clear_to(&self, clear: style::Clear, min_y: f32) -> f32 {
        let mut y = min_y;
        let want_left = matches!(clear, style::Clear::Left | style::Clear::Both);
        let want_right = matches!(clear, style::Clear::Right | style::Clear::Both);
        if want_left {
            for f in &self.lefts {
                y = y.max(f.bottom);
            }
        }
        if want_right {
            for f in &self.rights {
                y = y.max(f.bottom);
            }
        }
        y
    }

    /// Place a float of margin-box size `(width, height)` on `side`, no higher than `min_y`. Scans
    /// downward for the first band wide enough, records the float, and returns its margin-box
    /// top-left `(x, y)`. A float wider than the formatting context is placed flush to its side.
    pub(crate) fn place(
        &mut self,
        width: f32,
        height: f32,
        min_y: f32,
        side: style::Float,
    ) -> (f32, f32) {
        // A later float cannot rise above an earlier float, including one
        // placed by another block in the same formatting context.
        let mut y = self
            .lefts
            .last()
            .into_iter()
            .chain(self.rights.last())
            .fold(min_y, |top, other| top.max(other.top));
        let x = loop {
            // Even a float with a nonpositive margin height must begin
            // beside earlier floats which occupy this exact line.
            let (l, r) = self.band(y, height.max(y.next_up() - y));
            let x = if side == style::Float::Right {
                r - width
            } else {
                l
            };
            if l + width <= r {
                break x;
            }
            // An oversized float overflows away from its own side. Other
            // floats may lie outside this narrower containing block, so a
            // full-width band alone does not establish that it fits.
            let (same, opposite) = if side == style::Float::Right {
                (&self.rights, &self.lefts)
            } else {
                (&self.lefts, &self.rights)
            };
            if !same.iter().any(|f| f.right > f.left && f.bottom > y)
                && !opposite.iter().any(|f| {
                    f.right > f.left
                        && f.bottom > y
                        && if side == style::Float::Right {
                            f.right > x
                        } else {
                            f.left < x + width
                        }
                })
            {
                break x;
            }
            let Some(next) = self.next_bottom_below(y) else {
                break x;
            };
            y = next;
        };
        let rect = FloatRect {
            top: y,
            bottom: y + height.max(0.0),
            left: x,
            right: x + width.max(0.0),
        };
        match side {
            style::Float::Right => self.rights.push(rect),
            _ => self.lefts.push(rect),
        }
        (x, y)
    }

    /// The lowest bottom edge of any placed float (or `fallback` when empty) — used so a container
    /// grows tall enough to contain its floats.
    pub(crate) fn max_bottom(&self, fallback: f32) -> f32 {
        self.lefts[self.inherited_left..]
            .iter()
            .chain(self.rights[self.inherited_right..].iter())
            .map(|f| f.bottom)
            .fold(fallback, f32::max)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn overflowing_floats_wrap_in_zero_width_containers() {
        for side in [style::Float::Left, style::Float::Right] {
            let mut floats = super::FloatCtx::new(10., 10.);
            assert_eq!(floats.place(50., 50., 0., side).1, 0.);
            assert_eq!(floats.place(50., 50., 0., side).1, 50.);
            assert_eq!(floats.max_bottom(0.), 100.);
        }
    }
    use super::*;
    #[test]
    fn oversized_float_respects_real_obstacles_beyond_the_containing_block() {
        let mut outer = FloatCtx::new(0., 500.);
        outer.place(50., 100., 0., style::Float::Left);
        let mut inner = FloatCtx::new(100., 500.);
        inner.inherit_floats(&outer);
        assert_eq!(inner.place(425., 10., 0., style::Float::Right), (75., 0.));
        assert_eq!(inner.place(475., 10., 0., style::Float::Right), (25., 100.));
    }

    #[test]
    fn zero_width_float_does_not_constrain_the_opposite_band() {
        let mut floats = FloatCtx::new(20., 145.);
        floats.place(0., 50., 0., style::Float::Left);
        floats.place(25., 50., 50., style::Float::Right);
        assert_eq!(floats.band(0., 50.), (20., 145.));
        assert_eq!(floats.exclusions(0., 100.), (f32::NEG_INFINITY, 120.));
        assert_eq!(floats.exclusions(50., 50.), (f32::NEG_INFINITY, 120.));
    }

    #[test]
    fn nonpositive_margin_width_does_not_block_an_oversized_float() {
        let mut floats = FloatCtx::new(0., 200.);
        floats.place(-20., 20., 0., style::Float::Left);
        assert_eq!(floats.place(250., 10., 0., style::Float::Left), (0., 0.));
    }
}
