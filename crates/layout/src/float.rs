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
            lefts: Vec::new(),
            rights: Vec::new(),
            inherited_left: 0,
            inherited_right: 0,
        }
    }

    pub(crate) fn inherit_floats(&mut self, outer: &Self) {
        self.lefts.extend_from_slice(&outer.lefts);
        self.rights.extend_from_slice(&outer.rights);
        self.inherited_left = self.lefts.len();
        self.inherited_right = self.rights.len();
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
        let (left, right) = self.exclusion_edges(y, height);
        (left, right.max(left))
    }

    // Keep crossed edges for float placement. A clamped zero-width band
    // cannot distinguish an empty container from an overflowing float.
    fn exclusion_edges(&self, y: f32, height: f32) -> (f32, f32) {
        let y0 = y;
        let y1 = y + height.max(0.0);
        let overlaps = |f: &FloatRect| f.top < y1 && f.bottom > y0;
        let mut left = self.left_edge;
        let mut right = self.right_edge;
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
        let mut y = min_y;
        let (x, y) = loop {
            let (l, r) = self.exclusion_edges(y, height);
            // Compare the same rounded edge that intrinsic sizing used when summing widths.
            // Subtracting the occupied span can lose enough precision to wrap an exact fit.
            if l + width <= r || (l == self.left_edge && r == self.right_edge) {
                // Fits in this band (or the band is already the full width — nothing more to gain
                // by dropping further, so place it and let it overflow).
                let x = match side {
                    style::Float::Right => r - width,
                    _ => l,
                };
                break (x, y);
            }
            match self.next_bottom_below(y) {
                Some(next) => y = next,
                None => {
                    // No float extends below; place flush to the side at this y.
                    let x = match side {
                        style::Float::Right => r - width,
                        _ => l,
                    };
                    break (x, y);
                }
            }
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
}
