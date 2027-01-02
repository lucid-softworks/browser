use crate::*;
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Block layout
// ---------------------------------------------------------------------------------------------

/// Remove a leading list-item `Marker` child from `boxx` (if present), boxed. `#[inline(never)]`
/// so its locals don't enlarge the recursive `layout_block` stack frame.
#[inline(never)]
pub(crate) fn take_marker(boxx: &mut LayoutBox) -> Option<Box<LayoutBox>> {
    if matches!(
        boxx.children.first().map(|c| &c.content),
        Some(BoxContent::Marker(_))
    ) {
        Some(Box::new(boxx.children.remove(0)))
    } else {
        None
    }
}

/// Position a previously-extracted list-item marker `mb` to the LEFT of the box's content origin
/// (`x`, `y`) — in the list's left padding — and re-insert it as the first child for painting.
/// `#[inline(never)]` to keep `layout_block`'s frame small. The `mb` is taken boxed (despite
/// clippy's `boxed_local`) deliberately: it's the boxed `Option<Box<LayoutBox>>` held in the
/// deeply-recursive `layout_block` frame, so keeping it boxed avoids inflating that frame.
#[inline(never)]
#[allow(clippy::boxed_local)]
pub(crate) fn place_marker(
    boxx: &mut LayoutBox,
    mut mb: Box<LayoutBox>,
    x: f32,
    y: f32,
    measurer: &dyn TextMeasurer,
) {
    if matches!(mb.generated_pseudo, Some(GeneratedPseudo::Marker(_))) {
        let rect = &mut mb.dimensions.content;
        rect.x = x - rect.width - mb.style.font_size * 0.5;
        rect.y = y;
    } else if let BoxContent::Marker(text) = &mb.content {
        let fs = if mb.style.font_size > 0.0 {
            mb.style.font_size
        } else {
            16.0
        };
        let fam = mb.style.font_family.as_deref();
        let lh = mb
            .style
            .line_height
            .unwrap_or_else(|| measurer.line_height(fs, fam));
        mb.dimensions.content = if matches!(text.as_ref(), "•" | "◦" | "▪") {
            // Outside geometric markers use the first line's ascent, not
            // the advance or ink bounds of the font's bullet character.
            let (ascent, descent) = measurer
                .font_extents(fs, fam)
                .unwrap_or(((fs * 0.8).round(), (fs * 0.2).round()));
            let span = (ascent * 2. / 3.).floor();
            let size = ((ascent + 1.) / 3.).floor().max(1.);
            let leading = ((lh - ascent - descent) * 0.5).floor();
            Rect {
                x: x - span - 7.,
                y: y + leading + ((ascent - span) * 1.5).floor(),
                width: size,
                height: size,
            }
        } else {
            let mw = measurer.text_width(text, fs, mb.style.font_weight, fam);
            let gap = (fs * 0.5).max(4.0);
            Rect {
                x: (x - mw - gap).max(0.),
                y,
                width: mw,
                height: lh,
            }
        };
    }
    boxx.children.insert(0, *mb);
}

/// Lay out a block box (or anonymous/root block) given its containing block's content rect.
/// Fills `boxx.dimensions.content` (position + width + height) and recurses. Dispatches to the
/// flex / grid algorithm when this box establishes such a formatting context.
/// Resolve `auto` horizontal margins (CSS 2.2 §10.3.3) once the used width is known: with an explicit
/// width the free space goes to the auto margin(s), split evenly to center when both are auto (the
/// `margin: 0 auto` idiom). Persists the resolved margins (and `used_margins` for getComputedStyle).
/// `#[inline(never)]` so it doesn't bloat the recursive `layout_block` frame.
/// Distribute `free` horizontal space to the `auto` left/right margins (CSS 2.2 §10.3.3/§10.3.7):
/// both auto → split evenly (center); one auto → it takes all of `free`; neither → unchanged.
/// `margin_auto` is `[top, right, bottom, left]`.
pub(crate) fn distribute_auto_margins(margin: &mut Edges, margin_auto: [bool; 4], free: f32) {
    match (margin_auto[3], margin_auto[1]) {
        (true, true) => {
            let half = (free * 0.5).max(0.0);
            margin.left = half;
            margin.right = (free - half).max(0.0);
        }
        (true, false) => margin.left = (free - margin.right).max(0.0),
        (false, true) => margin.right = (free - margin.left).max(0.0),
        (false, false) => {}
    }
}

#[inline(never)]
pub(crate) fn resolve_block_margins(
    boxx: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    containing_width: f32,
    content_width: f32,
    distribute_space: bool,
) {
    let border = boxx.dimensions.border;
    let padding = boxx.dimensions.padding;
    let mut margin = boxx.dimensions.margin;
    let margin_auto = style_of(boxx, styles)
        .map(|cs| cs.margin_auto)
        .unwrap_or([false; 4]);
    // A float's auto margins resolve to zero. Reserving the remaining
    // width here would force the float onto its own line.
    if distribute_space && float_of(boxx, styles) == style::Float::None {
        let free = containing_width
            - content_width
            - border.left
            - border.right
            - padding.left
            - padding.right;
        distribute_auto_margins(&mut margin, margin_auto, free);
        boxx.dimensions.margin = margin;
    }
    // Collapsing changes the spacing in the box tree, not the CSSOM margins.
    let vertical = style_of(boxx, styles)
        .map(|cs| (cs.margin.top, cs.margin.bottom))
        .unwrap_or((margin.top, margin.bottom));
    boxx.used_margins = Some([vertical.0, margin.right, vertical.1, margin.left]);
}

/// Fold adjoining positive margins while building boxes bottom-up. This lets
/// a first child's margin pass through several ancestors before sibling layout.
pub(crate) fn collapse_block_edges(
    parent: &mut LayoutBox,
    propagated_overflow: bool,
    cs: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    containing_width: Option<f32>,
) {
    if cs.display != style::Display::Block
        || (cs.overflow_scrollport && !propagated_overflow)
        || cs.line_clamp.is_some()
        || cs.auto_line_clamp()
        || matches!(cs.display_detail, Some("flow-root" | "flow-root list-item"))
        || cs.column_count.is_some()
        || cs.column_width.is_some()
        || crate::sizing::isolates_layout(cs)
        || cs.contain_height
        || cs.contain_width
        || cs.float != style::Float::None
        || is_out_of_flow(parent, styles)
    {
        return;
    }
    let in_flow = |child: &&mut LayoutBox| {
        !matches!(child.content, BoxContent::Marker(_))
            && !is_out_of_flow(child, styles)
            && float_of(child, styles) == style::Float::None
    };
    let has_float = parent
        .children
        .iter()
        .any(|child| float_of(child, styles) != style::Float::None);
    let adjoining = |child: &&mut LayoutBox| {
        matches!(child.content, BoxContent::Block)
            && clear_of(child, styles) == style::Clear::None
            && !child_is_inline_level(child, styles)
    };
    let fold = |outer: &mut f32, inner: &mut f32| {
        if *outer >= 0. && *inner > 0. {
            *outer = outer.max(*inner);
            *inner = 0.;
        }
    };
    if cs.writing_mode != style::WritingMode::HorizontalTb {
        // Margins adjoin on the physical left and right in vertical flow.
        // Fold the start edge before the parent is positioned by its own parent.
        let rl = cs.writing_mode.block_reversed();
        let d = &mut parent.dimensions;
        for start in [true, false] {
            if !start && (cs.width.is_some() || cs.width_pct.is_some() || cs.min_width.is_some()) {
                continue;
            }
            let right = start == rl;
            let mut children = parent.children.iter_mut().filter(in_flow);
            let child = if start {
                children.next()
            } else {
                children.next_back()
            };
            let Some(child) = child.filter(adjoining) else {
                continue;
            };
            if right && d.border.right == 0. && d.padding.right == 0. && cs.padding_pct.right == 0.
            {
                fold(&mut d.margin.right, &mut child.dimensions.margin.right);
            } else if !right
                && d.border.left == 0.
                && d.padding.left == 0.
                && cs.padding_pct.left == 0.
            {
                fold(&mut d.margin.left, &mut child.dimensions.margin.left);
            }
        }
        return;
    }
    // Determine empty chains bottom-up, before positioning. Floats and
    // absolutely positioned descendants do not generate a separating line.
    let through = |child: &LayoutBox| {
        margin_collapses_through(child)
            && style_of(child, styles).is_some_and(|s| {
                s.display == style::Display::Block
                    && s.height.unwrap_or(0.) == 0.
                    && s.height_pct.is_none()
                    && s.min_height.is_none()
                    && s.aspect_ratio.is_none()
                    && (cs.width == Some(0.)
                        || (s.padding_pct.top == 0. && s.padding_pct.bottom == 0.))
            })
    };
    parent.children_collapse_through = parent
        .children
        .iter_mut()
        .filter(in_flow)
        .all(|child| adjoining(&child) && through(child));
    // With a definite content width, percentage block margins are known
    // before the first child's margin joins the preceding sibling's.
    let definite_width = cs.width.filter(|_| {
        cs.box_sizing == style::BoxSizing::ContentBox
            && cs.width_math.is_none()
            && cs.min_width.is_none()
            && cs.max_width.is_none()
    });
    let d = &mut parent.dimensions;
    if d.border.top == 0. && d.padding.top == 0. {
        let available = definite_width.or_else(|| {
            containing_width
                .filter(|_| cs.width.is_none() && cs.width_pct.is_none())
                .map(|w| {
                    w - d.margin.left
                        - d.margin.right
                        - d.padding.left
                        - d.padding.right
                        - d.border.left
                        - d.border.right
                })
        });
        let float_width = |b: &LayoutBox| {
            if float_of(b, styles) == style::Float::None {
                return 0.;
            }
            let m = b.dimensions.margin;
            style_of(b, styles)
                .and_then(|s| s.width)
                .map_or(0., |w| w + m.left + m.right)
        };
        let mut obstacle = 0_f32;
        for child in &mut parent.children {
            if !in_flow(&child) {
                obstacle = obstacle.max(float_width(child));
                continue;
            }
            if !adjoining(&child) {
                break;
            }
            // A new formatting context too wide to sit beside an
            // adjoining float separates the margins just like clearance.
            // Pulling its margin up would also displace the float itself.
            if obstacle > 0. && child.dimensions.margin.top > 0. {
                let mut first = &*child;
                while !first.style.clips_overflow
                    && !style_of(first, styles)
                        .is_some_and(|s| s.display_detail == Some("flow-root"))
                {
                    let Some(next) = first.children.iter().find(|c| !is_out_of_flow(c, styles))
                    else {
                        break;
                    };
                    if !matches!(next.content, BoxContent::Block) {
                        break;
                    }
                    first = next;
                }
                if let Some(s) = style_of(first, styles) {
                    if (first.style.clips_overflow || s.display_detail == Some("flow-root"))
                        && available
                            .zip(s.width)
                            .is_some_and(|(w, width)| width + obstacle > w)
                    {
                        child.dimensions.margin.top = 0.;
                        break;
                    }
                }
            }
            if through(child) {
                for nested in &child.children {
                    obstacle = obstacle.max(float_width(nested));
                }
            }
            if let Some((width, s)) = definite_width
                .zip(style_of(child, styles))
                .filter(|(_, s)| s.margin_math.is_none())
            {
                if let Some(pct) = s.margin_pct[0] {
                    child.dimensions.margin.top = width * (pct / 100.);
                }
                if let Some(pct) = s.margin_pct[2] {
                    child.dimensions.margin.bottom = width * (pct / 100.);
                }
                child.block_margins_resolved = true;
            }
            let mut top = CollapsingMargin::default();
            top.add(d.margin.top);
            top.add(parent.collapsed_top_negative);
            top.add(std::mem::take(&mut child.dimensions.margin.top));
            top.add(std::mem::take(&mut child.collapsed_top_negative));
            let empty = through(child);
            if empty {
                // Both margins of a leading empty block adjoin the parent
                // and the following sibling's top margin.
                top.add(std::mem::take(&mut child.dimensions.margin.bottom));
            }
            d.margin.top = top.largest_positive;
            parent.collapsed_top_negative = top.smallest_negative;
            if !empty {
                break;
            }
        }
    }
    // A chain containing a cleared empty sibling may collapse internally,
    // but its trailing margin stays inside this formatting context.
    let may_clear = has_float
        && parent
            .children
            .iter_mut()
            .rev()
            .filter(in_flow)
            .take_while(|child| through(child))
            .any(|child| clear_of(child, styles) != style::Clear::None);
    parent.collapse_trailing_margin = !may_clear
        && d.margin.bottom >= 0.
        && d.border.bottom == 0.
        && d.padding.bottom == 0.
        && cs.height.is_none();
    if !may_clear
        && d.border.bottom == 0.
        && d.padding.bottom == 0.
        && cs.height.is_none()
        && cs.height_pct.is_none()
    {
        for child in parent.children.iter_mut().rev().filter(in_flow) {
            if !adjoining(&child) {
                // Clearance can also be caused by an inherited float.
                // Leave these margins intact until the float band is known.
                return;
            }
            // An empty leaf's own margins join the preceding sibling's
            // bottom edge. Keep the preceding gap for boxes with descendants
            // such as floats and list markers that still need positioning.
            if cs.min_height.is_none()
                && cs.max_height.is_none()
                && child.children.is_empty()
                && through(child)
                && child.dimensions.margin.top >= 0.
                && child.dimensions.margin.bottom >= 0.
                && (child.dimensions.margin.top > 0. || child.dimensions.margin.bottom > 0.)
            {
                fold(&mut d.margin.bottom, &mut child.dimensions.margin.top);
                fold(&mut d.margin.bottom, &mut child.dimensions.margin.bottom);
                continue;
            }
            if (cs.min_height.is_some() || cs.max_height.is_some())
                && d.margin.bottom >= 0.
                && child.dimensions.margin.bottom > 0.
            {
                // Measure content without the margin. A binding limit separates
                // the two bottom edges, otherwise the margin escapes the parent.
                parent.pending_bottom_collapse =
                    Some((d.margin.bottom, child.dimensions.margin.bottom));
                child.dimensions.margin.bottom = 0.;
            } else {
                fold(&mut d.margin.bottom, &mut child.dimensions.margin.bottom);
            }
            break;
        }
    }
}

/// Resolve percentage margins before margin collapsing or inline measurement.
pub(crate) fn resolve_margin_percentages(
    boxx: &mut LayoutBox,
    cs: &style::ComputedStyle,
    width: f32,
    measurer: &dyn TextMeasurer,
) {
    let ch = cs
        .margin_math
        .as_ref()
        .filter(|m| m.uses_ch)
        .map(|_| {
            measurer.text_width("0", cs.font_size, cs.font_weight, cs.font_family.as_deref()) as f64
        })
        .filter(|&w| w > 0.);
    let m = &mut boxx.dimensions.margin;
    for (idx, (edge, pct)) in [&mut m.top, &mut m.right, &mut m.bottom, &mut m.left]
        .into_iter()
        .zip(cs.margin_pct)
        .enumerate()
    {
        if idx % 2 == 0 && boxx.block_margins_resolved {
            continue;
        }
        if let Some(value) = cs
            .margin_math
            .as_ref()
            .and_then(|m| m.resolve(idx, width, ch))
        {
            *edge = value;
        } else if let Some(pct) = pct {
            *edge = width * (pct / 100.);
        }
    }
}

/// All four percentages use the containing block's inline size.
/// Start from computed values on every measurement pass.
pub(crate) fn resolve_padding(boxx: &mut LayoutBox, cs: &style::ComputedStyle, width: f32) {
    let pct = cs.padding_pct;
    if pct != style::Edges::default() && !crate::table::ignores_padding(cs) {
        let p = cs.padding;
        let delta = boxx.ch_advance.map_or(0., |ch| ch - cs.font_size * 0.5);
        let [t, r, b, l] = cs.padding_ch;
        boxx.dimensions.padding = Edges {
            top: (p.top + width * pct.top + t * delta).max(0.),
            right: (p.right + width * pct.right + r * delta).max(0.),
            bottom: (p.bottom + width * pct.bottom + b * delta).max(0.),
            left: (p.left + width * pct.left + l * delta).max(0.),
        };
    }
}

pub(crate) fn layout_block(
    boxx: &mut LayoutBox,
    containing: Rect,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) {
    layout_block_with_basis(boxx, containing, containing.width, ctx, styles, measurer);
}

/// Shrink-to-fit changes available space but preserves the percentage basis.
pub(crate) fn layout_block_with_basis(
    boxx: &mut LayoutBox,
    containing: Rect,
    basis_width: f32,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) {
    layout_block_beside_floats(
        boxx,
        containing,
        ctx,
        styles,
        measurer,
        None,
        BlockBasis {
            shares_flow: false,
            width: basis_width,
            definite_height: containing.height > 0.,
            fit_button: false,
            vertical_block: false,
        },
    );
}

// A float can reduce the available space without changing the containing
// block used to resolve percentage sizes.
#[derive(Clone, Copy)]
struct BlockBasis {
    shares_flow: bool,
    width: f32,
    definite_height: bool,
    // Only normal block flow sizes the control here. Flex and grid
    // item layout already assigned a width before calling layout_block.
    fit_button: bool,
    // A vertical block in normal horizontal flow has an intrinsic physical width.
    vertical_block: bool,
}

/// Reserve the scrollport's inline gutters while laying out descendants.
/// Callers retain the outer rectangle for background and border painting.
pub(crate) fn inset_scrollport(client: &mut Rect, gutter: style::Edges) {
    client.x += gutter.left;
    client.y += gutter.top;
    client.width = (client.width - gutter.left - gutter.right).max(0.);
    client.height = (client.height - gutter.top - gutter.bottom).max(0.);
}

fn layout_block_beside_floats(
    boxx: &mut LayoutBox,
    containing: Rect,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    floats: Option<&mut FloatCtx>,
    basis: BlockBasis,
) {
    let definite_cb_height = basis.definite_height;
    // A drawn form widget is replaced-like: its content size was fixed at build time. Place it like
    // an image (origin inside the containing block) and don't run block/inline formatting (which
    // would zero its pre-set height).
    if matches!(boxx.content, BoxContent::Widget(_) | BoxContent::Image(_)) {
        layout_replaced_block(boxx, containing, styles);
        apply_relative_offset(boxx, containing, &ctx, styles, definite_cb_height);
        return;
    }

    let mut margin = boxx.dimensions.margin;
    let border = boxx.dimensions.border;
    let padding = boxx.dimensions.padding;

    // Explicit sizing comes from the box's DOM node's computed style (percentage width resolves
    // against the containing block's content width).
    let explicit_w = resolved_width(boxx, styles, basis.width);
    // A definite height: an explicit px height, or a percentage height resolved against the
    // containing block's content height — but only when THAT is definite (a parent with an explicit/
    // percentage height threads its content height in via `containing.height`; an auto-height parent
    // passes 0, so the percentage stays auto). This is what lets `height: 100%` fill a sized parent.
    let explicit_h = explicit_height(boxx, styles).or_else(|| {
        let cs = style_of(boxx, styles)?;
        let fraction = cs.height_pct?;
        if containing.height > 0. {
            Some((fraction * containing.height + cs.height_pct_offset).max(0.))
        } else if cs.writing_mode != style::WritingMode::HorizontalTb
            && ctx.parent_flow.0 == style::WritingMode::HorizontalTb
        {
            // An orthogonal flow with an indefinite percentage basis
            // uses the available inline extent of its fallback containing block.
            Some((fraction * ctx.orthogonal_height + cs.height_pct_offset).max(0.))
        } else if cs.display == style::Display::Table || cs.float != style::Float::None {
            ctx.quirks_table_basis
                .map(|basis| (fraction * basis + cs.height_pct_offset).max(0.))
        } else {
            None
        }
    });

    // Content width: containing content width minus this box's horizontal margin+border+padding,
    // unless an explicit width is set. With `box-sizing: border-box`, an explicit width INCLUDES
    // padding+border, so subtract them to get the content width.
    let horizontal =
        margin.left + margin.right + border.left + border.right + padding.left + padding.right;
    let border_box = box_sizing_of(boxx, styles) == style::BoxSizing::BorderBox;
    let pb_h = padding.left + padding.right + border.left + border.right;
    let intrinsic_row = style_of(boxx, styles).filter(|cs| {
        (is_flex_row(cs)
            || matches!(
                cs.display,
                style::Display::Block
                    | style::Display::Grid
                    | style::Display::InlineGrid
                    | style::Display::InlineBlock
            ))
            && (cs.width_min_content || cs.width_max_content)
    });
    let orthogonal_horizontal = ctx.parent_flow.0 != style::WritingMode::HorizontalTb
        && boxx.node != ctx.document_element
        && style_of(boxx, styles).is_some_and(|s| {
            // An orthogonal grid also shrink-wraps its inline axis.
            // Auto-repeat first needs the containing block's constraint
            // to resolve the number of tracks.
            s.writing_mode == style::WritingMode::HorizontalTb
                && (s.display == style::Display::Block
                    || s.display == style::Display::Grid
                        && !s.grid_patterns[0]
                            .as_ref()
                            .is_some_and(|p| p.repeat.is_some()))
        });
    let tentative_width = match explicit_w {
        Some(w) if border_box => (w - pb_h).max(0.0),
        Some(w) => w,
        // A block-level select keeps the intrinsic inline size of its
        // control. Size containment can supply a replacement size.
        None if boxx.select_width.is_some() && !boxx.style.vertical_flow => style_of(boxx, styles)
            .filter(|s| s.contain_width)
            .and_then(|s| s.contain_intrinsic_width)
            .or(boxx.select_width)
            .unwrap_or_default(),
        None if orthogonal_horizontal
            || style_of(boxx, styles).is_some_and(|s| s.width_fit_content) =>
        {
            let min = if style_of(boxx, styles).is_some_and(|s| {
                matches!(s.display, style::Display::Grid | style::Display::InlineGrid)
                    && !s.grid_template_columns.is_empty()
                    && s.grid_template_columns.iter().all(|t| {
                        matches!(
                            t,
                            style::TrackSize::Px(_) | style::TrackSize::FixedRange(..)
                        )
                    })
            }) {
                intrinsic_width_for(boxx, styles, measurer, true)
            } else {
                crate::table::cell_min_content_width(boxx, styles, measurer)
            };
            let max = intrinsic_width(boxx, styles, measurer);
            let available = containing.width - margin.left - margin.right;
            (available.max(min).min(max) - pb_h).max(0.)
        }
        None if basis.vertical_block => (intrinsic_width(boxx, styles, measurer) - pb_h).max(0.),
        None => intrinsic_row
            .map(|cs| {
                let width = if cs.width_min_content && cs.display == style::Display::Block {
                    crate::table::cell_min_content_width(boxx, styles, measurer)
                } else {
                    intrinsic_width_for(boxx, styles, measurer, cs.width_min_content)
                };
                (width - pb_h).max(0.)
            })
            .or_else(|| boxx.editor_width(measurer))
            .or_else(|| {
                basis.fit_button.then(|| {
                    // Fit between the unbreakable content and the preferred
                    // width. Both intrinsic measurements include the edges.
                    let preferred = intrinsic_width(boxx, styles, measurer);
                    let available = containing.width - margin.left - margin.right;
                    let used = if preferred > available {
                        let minimum = crate::table::cell_min_content_width(boxx, styles, measurer);
                        preferred.min(available.max(minimum))
                    } else {
                        preferred
                    };
                    (used - pb_h).max(0.)
                })
            })
            .unwrap_or_else(|| (containing.width - horizontal).max(0.0)),
    };
    // Clamp the used width to min-width / max-width (resolved against the containing block).
    // A shrink-to-fit grid with a definite minimum repeats enough
    // tracks to meet that minimum, rounding up to a whole repeat.
    let grid = style_of(boxx, styles)
        .filter(|s| matches!(s.display, style::Display::Grid | style::Display::InlineGrid));
    let shrink = grid.filter(|s| {
        explicit_w.is_none()
            && (s.display == style::Display::InlineGrid
                || s.float != style::Float::None
                || s.width_max_content
                || s.width_min_content)
    });
    let min_h = grid.map_or(0., |_| clamp_height(boxx, 0., containing.height, styles));
    let min_w = grid.map_or(0., |_| clamp_width(boxx, 0., basis.width, styles));
    let repeat_min_h = grid.filter(|_| explicit_h.is_none()).map_or(0., |cs| {
        let transferred = cs
            .aspect_ratio
            .filter(|r| *r > 0.)
            .map_or(0., |r| min_w / r);
        crate::grid::intrinsic_repeat_extent(
            cs,
            false,
            min_h.max(transferred),
            (containing.height > 0.).then_some(containing.height),
            boxx,
            styles,
            measurer,
        )
    });
    let tentative_width = if let Some(cs) = shrink {
        // A preferred ratio transfers the minimum itself before
        // auto-repeat rounds the number of tracks to an integer.
        let transferred = cs.aspect_ratio.map_or(0., |r| r * min_h);
        tentative_width
            .max(crate::grid::intrinsic_repeat_extent(
                cs,
                true,
                min_w.max(transferred),
                Some(basis.width),
                boxx,
                styles,
                measurer,
            ))
            .max(transferred)
    } else {
        tentative_width
    };
    let content_width = clamp_width(boxx, tentative_width, basis.width, styles);
    let content_width = if grid.is_some_and(|s| {
        s.extra_properties
            .get("min-width")
            .is_some_and(|v| v == "max-content")
    }) {
        content_width.max(intrinsic_width(boxx, styles, measurer) - pb_h)
    } else {
        content_width
    };

    // Resolve `auto` horizontal margins now the used width is known (in a non-inlined helper so this
    // recursive frame stays small). Re-read the (possibly centered) margin for positioning.
    resolve_block_margins(
        boxx,
        styles,
        containing.width,
        content_width,
        explicit_w.is_some()
            || basis.fit_button
            || boxx.textarea_grid.is_some()
            || style_of(boxx, styles).is_some_and(|s| s.width_fit_content)
            || content_width != tentative_width,
    );
    margin = boxx.dimensions.margin;

    // Position: content origin sits inside the containing block, offset by left edges.
    let x = containing.x + margin.left + border.left + padding.left;
    let y = containing.y + margin.top + border.top + padding.top;

    // Definite content height (box-sizing aware): `border-box` heights include padding+border, so
    // strip them. Set on the content rect now — BEFORE laying out children — so a percentage-height
    // child resolves against this box's definite height (threaded as the child's `containing.height`).
    let pb_v = padding.top + padding.bottom + border.top + border.bottom;
    let mut ratio_minimum = false;
    let definite_content_h = explicit_h
        .map(|h| if border_box { (h - pb_v).max(0.0) } else { h })
        .or_else(|| boxx.select_width.filter(|_| boxx.style.vertical_flow))
        .or_else(|| {
            // An in-flow block parallel to a vertical containing block fills
            // the available inline extent, just as horizontal blocks fill width.
            let cs = style_of(boxx, styles)?;
            (ctx.parent_flow.0 != style::WritingMode::HorizontalTb
                && (cs.writing_mode != style::WritingMode::HorizontalTb
                    || boxx.node == ctx.document_element)
                && matches!(
                    cs.display,
                    style::Display::Block | style::Display::Flex | style::Display::Grid
                )
                && cs.float == style::Float::None
                && !cs.height_max_content
                && containing.height > 0.)
                .then(|| (containing.height - margin.top - margin.bottom - pb_v).max(0.))
        })
        .or_else(|| {
            let cs = style_of(boxx, styles)?;
            if shrink.is_none() {
                explicit_w?;
            }
            let preferred = ratio_content_height(cs, content_width, pb_h, pb_v)?;
            // In the ratio-dependent axis a non-scrolling grid has an
            // automatic content minimum. Fixed tracks and their gutters
            // provide a lower bound even before measuring the items.
            if grid.is_some()
                && cs.min_height.is_none()
                && !cs.contain_height
                && !boxx.style.clips_overflow
            {
                let (tracks, gap) = if cs.writing_mode == style::WritingMode::HorizontalTb {
                    (&cs.grid_template_rows, cs.row_gap)
                } else {
                    (&cs.grid_template_columns, cs.column_gap)
                };
                ratio_minimum = tracks.is_empty() || tracks.contains(&style::TrackSize::Auto);
                let floor = tracks
                    .iter()
                    .map(|track| match *track {
                        style::TrackSize::Px(v)
                        | style::TrackSize::FixedRange(v, _)
                        | style::TrackSize::MinFr(v, _)
                        | style::TrackSize::MinAuto(v)
                        | style::TrackSize::MinIntrinsic(v)
                        | style::TrackSize::MaxIntrinsic(v) => v,
                        _ => 0.,
                    })
                    .sum::<f32>()
                    + gap * tracks.len().saturating_sub(1) as f32;
                Some(preferred.max(floor))
            } else {
                Some(preferred)
            }
        })
        // Descendants resolve percentage heights against the constrained
        // definite content height, not the pre-clamp declaration.
        .map(|h| clamp_height(boxx, h, containing.height, styles));
    boxx.dimensions.content = Rect {
        x,
        y,
        width: content_width,
        height: definite_content_h.unwrap_or(0.0),
    };

    // Size descendants against the scrollport. Keep the authored outer
    // dimensions intact, including when flex sizing measures a box again.
    let gutter = style_of(boxx, styles)
        .filter(|_| boxx.style.clips_overflow)
        .map(|cs| cs.scrollbar_gutters(false, boxx.style.auto_scrollbar))
        .unwrap_or_default();
    inset_scrollport(&mut boxx.dimensions.content, gutter);

    // List-item marker: pull a leading `Marker` child out of normal flow so it doesn't flow into the
    // content as a word. Positioned (in `place_marker`) once content height is known. Boxed +
    // `#[inline(never)]` helpers so the recursive `layout_block` frame stays small.
    let marker = take_marker(boxx).map(|mb| {
        // Outside markers hang from the principal box's border edge.
        // Padding and text-indent move the content, not the marker.
        let edge = x - border.left - padding.left;
        let line_x = floats
            .as_deref()
            .map_or(edge, |ctx| edge.max(ctx.band(y, 1.).0));
        (mb, line_x)
    });

    // If this box is positioned (relative/absolute/fixed/sticky), it becomes the containing
    // block for its absolutely-positioned descendants. Update the context's `positioned` rect to
    // this box's padding box for children.
    let mut child_ctx = ctx.for_children(boxx, styles);
    boxx.clamp_lines = 0;
    boxx.was_clamped = false;
    if basis.shares_flow {
        child_ctx.clamp = ctx.clamp.map(|mut clamp| {
            if let Some(end) = &mut clamp.end {
                // At a column break adjoining margins are truncated. A trailing
                // margin alone cannot force content into an overflow column.
                let fragmented = styles.get(&clamp.owner).is_some_and(|owner| {
                    owner.column_count.is_some() || owner.column_width.is_some()
                });
                *end -=
                    padding.bottom + border.bottom + if fragmented { 0. } else { margin.bottom };
            }
            clamp
        });
    }
    if let Some((owner, cs)) = boxx
        .node
        .zip(style_of(boxx, styles))
        .filter(|(_, cs)| cs.line_clamp.is_some() || cs.auto_line_clamp())
    {
        let mut end = None;
        if cs.auto_line_clamp() {
            let limit = clamp_height(
                boxx,
                definite_content_h.unwrap_or(f32::INFINITY),
                containing.height,
                styles,
            );
            end = limit.is_finite().then_some(y + limit);
        }
        child_ctx.clamp = Some(crate::sizing::LineClamp {
            owner,
            remaining: cs.line_clamp.unwrap_or(u32::MAX),
            end,
            more: false,
        });
    }
    if child_ctx.parent_flow.0 != style::WritingMode::HorizontalTb
        && ctx.parent_flow.0 == style::WritingMode::HorizontalTb
        && definite_content_h.is_none()
    {
        let basis = if containing.height > 0. {
            containing.height
        } else {
            ctx.orthogonal_height
        };
        // Collapsed margins still count toward the outer size of the
        // orthogonal box when calculating its fit-content inline extent.
        let inline_margins = style_of(boxx, styles).map_or(margin.top + margin.bottom, |cs| {
            let top = if margin.top == 0. {
                cs.margin.top
            } else {
                margin.top
            };
            let bottom = if margin.bottom == 0. {
                cs.margin.bottom
            } else {
                margin.bottom
            };
            top + bottom
        });
        child_ctx.orthogonal_height = clamp_height(
            boxx,
            (basis - inline_margins - pb_v).max(0.),
            containing.height,
            styles,
        );
    }
    if boxx.style.quirks_body {
        // Quirks tables and floats can use the viewport minus the body's own vertical
        // edges. Do not make the auto body definite for other descendants.
        child_ctx.quirks_table_basis =
            Some(definite_content_h.unwrap_or_else(|| {
                (ctx.viewport.height - margin.top - margin.bottom - pb_v).max(0.)
            }));
    } else if ctx.quirks_table_basis.is_some() {
        child_ctx.quirks_table_basis = match display_of(boxx, styles) {
            style::Display::Block | style::Display::Inline => {
                definite_content_h.or(ctx.quirks_table_basis)
            }
            _ => None,
        };
    }
    let establishes_cb = position_of(boxx, styles) != style::Position::Static
        || style_of(boxx, styles).is_some_and(crate::contains_paint);
    if establishes_cb || style_of(boxx, styles).is_some_and(crate::sizing::isolates_layout) {
        child_ctx.positioned_grid = None;
        child_ctx.positioned = boxx.dimensions.padding_box();
        child_ctx.defer_stretch = definite_content_h.is_none();
    }
    if style_of(boxx, styles).is_some_and(|cs| cs.overflow_scrollport) {
        child_ctx.scrollport = Some(boxx.dimensions.content);
        child_ctx.scroll_height_limit = definite_content_h
            .unwrap_or_else(|| clamp_height(boxx, ctx.viewport.height, containing.height, styles))
            .min(ctx.viewport.height);
    }
    if child_ctx.parent_flow.0 == style::WritingMode::HorizontalTb {
        // A direct constraint takes precedence over a more distant scroller.
        // A minimum alone does not make an auto block size definite.
        child_ctx.orthogonal_height = if let Some(h) = definite_content_h {
            h.min(ctx.viewport.height)
        } else if style_of(boxx, styles).is_some_and(|cs| cs.max_height.is_some()) {
            clamp_height(boxx, ctx.viewport.height, containing.height, styles)
                .min(ctx.viewport.height)
        } else {
            child_ctx.scroll_height_limit
        };
    }

    // An inline table is atomic in its parent's line, but establishes
    // the same internal formatting context as a block-level table.
    let display = if boxx.anonymous_table
        || style_of(boxx, styles).is_some_and(|s| s.display_detail == Some("inline-table"))
    {
        style::Display::Table
    } else {
        display_of(boxx, styles)
    };
    let content_hidden = style_of(boxx, styles).is_some_and(|cs| {
        cs.extra_properties
            .get("content-visibility")
            .is_some_and(|v| v == "hidden")
    });
    let content_height = if content_hidden {
        0.0
    } else {
        match display {
            style::Display::Flex | style::Display::InlineFlex => {
                layout_flex_with_height(boxx, child_ctx, styles, measurer, definite_content_h)
            }
            style::Display::Grid | style::Display::InlineGrid => {
                // Fractional tracks share the used content height, after
                // border-box conversion and min/max constraints.
                let available =
                    definite_content_h.map(|h| clamp_height(boxx, h, containing.height, styles));
                layout_grid(
                    boxx,
                    child_ctx,
                    styles,
                    measurer,
                    GridSpace {
                        assigned_height: available,
                        containing_height: containing.height,
                        repeat_height: repeat_min_h,
                        ratio_minimum,
                        fit_available: grid
                            .filter(|s| s.width_fit_content)
                            .map(|_| (basis.width - margin.left - margin.right - pb_h).max(0.)),
                        ..Default::default()
                    },
                )
            }
            style::Display::Table => {
                layout_table(boxx, child_ctx, styles, measurer, Some(containing.width))
            }
            // A block containing only table parts needs an anonymous table
            // inside its own box. Keep the block width as the scrollport.
            style::Display::Block
                if !boxx.children.is_empty()
                    && boxx.children.iter().all(|child| {
                        matches!(
                            display_of(child, styles),
                            style::Display::TableCell
                                | style::Display::TableColumn
                                | style::Display::TableColumnGroup
                                | style::Display::TableRow
                                | style::Display::TableRowGroup
                                | style::Display::TableHeaderGroup
                                | style::Display::TableFooterGroup
                                | style::Display::TableCaption
                        )
                    })
                    && boxx
                        .children
                        .iter()
                        .any(|child| display_of(child, styles) != style::Display::TableCaption) =>
            {
                let width = boxx.dimensions.content.width;
                let height = layout_table(boxx, child_ctx, styles, measurer, None);
                boxx.dimensions.content.width = width;
                height
            }
            _ if style_of(boxx, styles)
                .is_some_and(|cs| cs.column_count.is_some() || cs.column_width.is_some()) =>
            {
                layout_multicol(boxx, child_ctx, styles, measurer)
            }
            _ => {
                // Block / inline-block / (anonymous, root): normal block-or-inline formatting.
                let any_block = boxx.children.iter().any(|c| {
                    matches!(c.content, BoxContent::Block | BoxContent::Anonymous)
                        || (matches!(c.content, BoxContent::Image(_) | BoxContent::Widget(_))
                            && image_is_block(c, styles))
                });
                if any_block
                    && child_ctx
                        .clamp
                        .is_some_and(|c| Some(c.owner) == boxx.node && c.end.is_some())
                {
                    layout_height_clamp(
                        boxx,
                        child_ctx,
                        styles,
                        measurer,
                        definite_content_h.is_none(),
                        explicit_w.is_some(),
                    )
                } else if any_block {
                    layout_block_children_with_floats(
                        boxx,
                        child_ctx,
                        styles,
                        measurer,
                        floats,
                        definite_content_h.is_none(),
                        explicit_w.is_some(),
                    )
                } else if !boxx.children.is_empty() {
                    let align = text_align_of(boxx.node, styles);
                    let indent = text_indent_of(boxx, styles);
                    layout_inline_children(
                        boxx,
                        align,
                        indent,
                        child_ctx,
                        styles,
                        measurer,
                        floats.as_deref().filter(|f| !f.is_empty()),
                    )
                } else {
                    0.0
                }
            }
        }
    };

    if gutter != style::Edges::default() {
        boxx.dimensions.content.x = x;
        boxx.dimensions.content.y = y;
        // Vertical grids can determine their auto block size only
        // after sizing rows. Preserve that result when restoring the
        // outer dimensions of the scroll container.
        if explicit_w.is_none() && boxx.style.vertical_flow && boxx.grid_geometry.is_some() {
            boxx.dimensions.content.width += gutter.left + gutter.right;
        } else {
            boxx.dimensions.content.width = content_width;
        }
        boxx.dimensions.content.height = definite_content_h.unwrap_or(0.);
    }
    let content_height = content_height + gutter.top + gutter.bottom;
    // An empty vertical block has no columns. Its auto block size is
    // zero before min/max constraints, even with a definite inline size.
    if child_ctx.parent_flow.0 != style::WritingMode::HorizontalTb
        && boxx.node != ctx.document_element
        && explicit_w.is_none()
        && boxx.children.is_empty()
        && !content_hidden
        && style_of(boxx, styles)
            .is_some_and(|s| s.display == style::Display::Block && s.aspect_ratio.is_none())
    {
        boxx.dimensions.content.width = clamp_width(boxx, 0., containing.width, styles);
    }

    // A definite height (explicit px or resolved percentage, box-sizing already applied) wins over the
    // content-derived height.
    let used_height = if ratio_minimum {
        Some(content_height)
    } else {
        definite_content_h.or_else(|| boxx.editor_height(measurer))
    };
    let final_height = used_height.unwrap_or_else(|| {
        if boxx.style.quirks_body
            && !is_out_of_flow(boxx, styles)
            && float_of(boxx, styles) == style::Float::None
        {
            // Stretch a short auto body without giving its children a definite
            // percentage basis. Reserve the collapsed trailing margin only once.
            let mut bottom = CollapsingMargin::default();
            bottom.add(margin.bottom);
            if padding.bottom == 0.
                && border.bottom == 0.
                && style_of(boxx, styles).is_some_and(|s| s.display == style::Display::Block)
            {
                if let Some(last) = boxx
                    .children
                    .iter()
                    .rev()
                    .find(|c| {
                        !is_out_of_flow(c, styles) && float_of(c, styles) == style::Float::None
                    })
                    .filter(|c| matches!(c.content, BoxContent::Block))
                {
                    bottom.add(last.dimensions.margin.bottom);
                }
            }
            let available =
                ctx.viewport.height - y - padding.bottom - border.bottom - bottom.value();
            return content_height.max(available);
        }
        style_of(boxx, styles)
            .filter(|cs| cs.contain_height)
            .map(|cs| cs.contain_intrinsic_height.unwrap_or_default())
            .unwrap_or(content_height)
    });
    // A table height is a minimum. Rows may require more than the percentage allocation.
    let final_height = if display == style::Display::Table {
        final_height.max(content_height)
    } else {
        final_height
    };
    // Clamp the used height to min-height / max-height (% against the containing block height).
    let unclamped = final_height;
    let final_height = clamp_height(boxx, unclamped, containing.height, styles);
    if let Some((outer, inner)) = boxx.pending_bottom_collapse {
        boxx.dimensions.margin.bottom = if final_height != unclamped {
            outer
        } else {
            outer.max(inner)
        };
    }
    boxx.dimensions.content.height = final_height;

    // Position the list-item marker (if any) in the left padding, aligned with the first line.
    if let Some((mb, line_x)) = marker {
        place_marker(boxx, mb, line_x, y, measurer);
    }

    // Resolve any out-of-flow children now that this box's geometry (and thus the containing
    // block for absolutes) is known. `child_ctx.positioned` was captured before this box's height
    // was resolved, so recompute the padding box here — otherwise `bottom`/`right` anchoring would
    // see a zero-height/zero-width containing block.
    let captures = style_of(boxx, styles).is_some_and(crate::sizing::captures_fixed);
    let resolve_ctx = if captures || !matches!(position_of(boxx, styles), style::Position::Static) {
        Ctx {
            fixed: if captures {
                boxx.dimensions.padding_box()
            } else {
                child_ctx.fixed
            },
            positioned: inline_containing_block(boxx, styles),
            defer_stretch: false,
            ..child_ctx
        }
    } else {
        child_ctx
    };
    reanchor_nested_absolutes(
        boxx,
        child_ctx.positioned,
        child_ctx.defer_stretch,
        resolve_ctx,
        styles,
        measurer,
    );
    resolve_out_of_flow(boxx, resolve_ctx, styles, measurer);

    // Apply a `position: relative` offset (after normal flow, without affecting siblings).
    apply_relative_offset(
        boxx,
        Rect {
            width: basis.width,
            ..containing
        },
        &ctx,
        styles,
        definite_cb_height,
    );
}

#[derive(Default, Clone, Copy)]
pub(crate) struct CollapsingMargin {
    largest_positive: f32,
    smallest_negative: f32,
}

impl CollapsingMargin {
    pub(crate) fn add(&mut self, margin: f32) {
        self.largest_positive = self.largest_positive.max(margin);
        self.smallest_negative = self.smallest_negative.min(margin);
    }

    pub(crate) fn value(&self) -> f32 {
        self.largest_positive + self.smallest_negative
    }

    pub(crate) fn replace(&mut self, margin: f32) {
        *self = Self::default();
        self.add(margin);
    }
}

/// A clear declaration separates adjoining margins only when the
/// hypothetical border edge would actually intersect a relevant float.
/// Check the entire leading chain before moving any margin out of it.
fn collapse_unneeded_clear(
    child: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    floats: &FloatCtx,
    anchor: f32,
    previous: &CollapsingMargin,
) {
    let mut current = &*child;
    let mut positive = current.dimensions.margin.top;
    let mut negative = current.collapsed_top_negative;
    let mut depth = 0;
    let mut required = anchor;
    let mut has_clear = false;
    while current.dimensions.border.top == 0.
        && current.dimensions.padding.top == 0.
        && !current.style.clips_overflow
        && style_of(current, styles).is_some_and(|cs| {
            cs.display == style::Display::Block
                && cs.display_detail != Some("flow-root")
                && !cs.contain_height
                && !cs.contain_width
        })
    {
        let Some(next) = current.children.first() else {
            break;
        };
        if !matches!(next.content, BoxContent::Block)
            || is_out_of_flow(next, styles)
            || float_of(next, styles) != style::Float::None
            || child_is_inline_level(next, styles)
        {
            break;
        }
        let clear = clear_of(next, styles);
        if clear != style::Clear::None {
            has_clear = true;
            required = required.max(floats.clear_to(clear, anchor));
        }
        let margin = next.dimensions.margin.top;
        positive = positive.max(margin);
        negative = negative.min(margin).min(next.collapsed_top_negative);
        current = next;
        depth += 1;
    }
    if !has_clear
        || positive <= 0.
        || anchor
            + previous.largest_positive.max(positive)
            + previous.smallest_negative.min(negative)
            < required
    {
        return;
    }
    child.dimensions.margin.top = positive;
    child.collapsed_top_negative = negative;
    let mut current = child;
    for _ in 0..depth {
        current = &mut current.children[0];
        current.dimensions.margin.top = 0.;
        current.collapsed_top_negative = 0.;
    }
}

fn margin_collapses_through(boxx: &LayoutBox) -> bool {
    let d = boxx.dimensions;
    // A scroll container establishes an independent formatting context even when empty.
    !boxx.style.clips_overflow
        && d.content.height.abs() <= f32::EPSILON
        && [
            d.padding.top,
            d.padding.bottom,
            d.border.top,
            d.border.bottom,
        ]
        .into_iter()
        .all(|v| v.abs() <= f32::EPSILON)
        && (boxx.children.is_empty() || boxx.children_collapse_through)
}

/// The part of the last in-flow block's bottom margin folded into its
/// parent by collapse_block_edges. Out-of-flow siblings still see this gap.
fn collapsed_bottom(child: &LayoutBox) -> f32 {
    // An empty block may already have transferred both margins to the top.
    if margin_collapses_through(child) {
        return 0.;
    }
    child
        .used_margins
        .map_or(0., |m| (m[2] - child.dimensions.margin.bottom).max(0.))
}

/// Lay out ordinary block siblings along a vertical writing mode's block axis.
/// Margins adjoining on that axis collapse before the physical origin is chosen.
fn vertical_block_children(
    parent: &mut LayoutBox,
    content: Rect,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    outer: Option<&mut FloatCtx>,
    assigned_width: bool,
) -> Option<f32> {
    let (mode, direction) = ctx.parent_flow;
    if mode == style::WritingMode::HorizontalTb
        || parent.children.iter().any(|child| {
            !is_out_of_flow(child, styles)
                && float_of(child, styles) == style::Float::None
                && (!matches!(
                    child.content,
                    BoxContent::Block
                        | BoxContent::Anonymous
                        | BoxContent::Image(_)
                        | BoxContent::Widget(_)
                ) || child_is_inline_level(child, styles))
        })
    {
        return None;
    }
    let rl = mode.block_reversed();
    let rtl = mode.inline_reversed(direction);
    let mut pending = CollapsingMargin::default();
    let mut cursor = 0.;
    let mut height = 0f32;
    // Grid and flex sizing can supply a definite physical width even
    // when the item's computed width is auto.
    let auto_width = !assigned_width
        && style_of(parent, styles).is_some_and(|s| s.width.is_none() && s.width_pct.is_none());
    // FloatCtx works in inline/block coordinates. In vertical flow its
    // band is measured down the page, and its clearance advances across it.
    let extent = if content.height > 0. {
        content.height
    } else {
        ctx.orthogonal_height
    };
    let mut floats = FloatCtx::new(0., extent);
    if let Some(parent_floats) = outer.as_deref() {
        floats.inherit_floats(parent_floats);
    }
    let align = text_align_of(parent.node, styles);
    let mut indent = text_indent_of(parent, styles);
    let mut last_line = None;
    for index in 0..parent.children.len() {
        let (previous, rest) = parent.children.split_at_mut(index);
        let child = &mut rest[0];
        if is_out_of_flow(child, styles) {
            continue;
        }
        if let Some(child_style) = style_of(child, styles) {
            // Resolve cyclic padding against the intrinsic inline size
            // measured with percentage padding provisionally set to zero.
            let mut basis = content.height;
            if basis == 0.
                && !ctx.measuring_cyclic_padding
                && child_style.padding_pct != style::Edges::default()
            {
                let mut probe = child.clone();
                resolve_padding(&mut probe, child_style, 0.);
                grow_stack(|| {
                    layout_block(
                        &mut probe,
                        content,
                        Ctx {
                            measuring_cyclic_padding: true,
                            ..ctx
                        },
                        styles,
                        measurer,
                    )
                });
                basis = probe.dimensions.margin_box().height;
            }
            resolve_margin_percentages(child, child_style, basis, measurer);
            resolve_padding(child, child_style, basis);
        }
        let mut containing = content;
        let side = float_of(child, styles);
        let clear = clear_of(child, styles);
        if side != style::Float::None {
            if resolved_width(child, styles, content.width).is_none() {
                let m = child.dimensions.margin;
                containing.width = intrinsic_width(child, styles, measurer) + m.left + m.right;
            }
            grow_stack(|| layout_block(child, containing, ctx, styles, measurer));
            let mb = child.dimensions.margin_box();
            // A float after text can share its last line if both fit.
            let mut start = cursor + pending.value();
            if let Some((column, advance)) = last_line {
                let (top, bottom) = floats.band(column, mb.width.max(1.));
                if clear == style::Clear::None && mb.height + advance <= bottom - top {
                    start = column;
                }
            }
            let start = floats.clear_to(clear, start);
            let (inline, block) = floats.place(mb.height, mb.width, start, side);
            // A newly placed float can narrow a line already started by
            // preceding text. Keep that line against the new start edge.
            if let Some((column, _)) = last_line {
                if block == column && (side == style::Float::Right) == rtl {
                    if let Some(line) = previous
                        .iter_mut()
                        .rev()
                        .find(|b| matches!(b.content, BoxContent::Anonymous))
                    {
                        shift_in_flow_box(
                            line,
                            0.,
                            if rtl { -mb.height } else { mb.height },
                            false,
                            styles,
                        );
                    }
                }
            }
            let x = if rl {
                content.width - block - mb.width
            } else {
                block
            };
            shift_in_flow_box(child, x, inline, false, styles);
            height = height.max(inline + mb.height);
            continue;
        }
        last_line = None;

        if matches!(child.content, BoxContent::Anonymous) {
            cursor += pending.value();
            pending = CollapsingMargin::default();
            let (mut top, mut bottom) = floats.band(cursor, 1.);
            while bottom <= top {
                let Some(next) = floats.next_bottom_below(cursor) else {
                    break;
                };
                cursor = next;
                (top, bottom) = floats.band(cursor, 1.);
            }
            containing.y += top;
            if content.height > 0. || !floats.is_empty() {
                containing.height = bottom - top;
            }
            layout_anonymous(
                child, containing, &floats, align, indent, ctx, styles, measurer,
            );
            indent = 0.;
            let size = child.dimensions.content;
            let x = if rl {
                content.width - cursor - size.width
            } else {
                cursor
            };
            shift_in_flow_box(child, x, 0., false, styles);
            cursor += size.width;
            if let Some(last) = child.children.last() {
                let r = last.dimensions.margin_box();
                let advance = if rtl {
                    content.y + bottom - r.y
                } else {
                    r.y + r.height - content.y - top
                };
                last_line = Some((cursor - r.width, advance));
            }
            height = height.max(top + size.height);
            continue;
        }
        // In an indefinite horizontal block axis, an orthogonal child
        // takes its inline constraint from the initial containing block.
        if style_of(child, styles)
            .is_some_and(|s| s.writing_mode == style::WritingMode::HorizontalTb)
            && auto_width
        {
            containing.width = ctx.viewport.width;
        }
        let shared = parent.node.is_some()
            && style_of(child, styles).is_some_and(|s| {
                s.writing_mode == mode
                    && s.display == style::Display::Block
                    && !s.overflow_scrollport
                    && !crate::sizing::isolates_layout(s)
                    && !matches!(s.display_detail, Some("flow-root" | "flow-root list-item"))
            });
        if shared {
            let d = &child.dimensions;
            let mut adjoining = pending;
            adjoining.add(if rl { d.margin.right } else { d.margin.left });
            let block = floats.clear_to(clear, cursor + adjoining.value())
                + if rl {
                    d.padding.right + d.border.right
                } else {
                    d.padding.left + d.border.left
                };
            let inline = d.margin.top + d.padding.top + d.border.top;
            let mut local = FloatCtx::default();
            local.inherit_floats(&floats);
            local.translate(-inline, -block);
            let basis = BlockBasis {
                shares_flow: true,
                width: containing.width,
                definite_height: containing.height > 0.,
                fit_button: false,
                vertical_block: false,
            };
            grow_stack(|| {
                layout_block_beside_floats(
                    child,
                    containing,
                    ctx,
                    styles,
                    measurer,
                    Some(&mut local),
                    basis,
                )
            });
            local.translate(inline, block);
            local.export_local_to(&mut floats);
        } else {
            grow_stack(|| layout_block(child, containing, ctx, styles, measurer));
        }
        let margin = child.dimensions.margin;
        let border = child.dimensions.border_box();
        let (start, end) = if rl {
            (margin.right, margin.left)
        } else {
            (margin.left, margin.right)
        };
        pending.add(start);
        // Clearance is measured from the hypothetical position after
        // margin collapse. Applying the margin again would double count it.
        let hypothetical = cursor + pending.value();
        let mut block = floats.clear_to(clear, hypothetical);
        let mut top = 0.;
        let mut bottom = extent;
        if !floats.is_empty()
            && style_of(child, styles).is_some_and(|s| {
                s.writing_mode != mode
                    || s.overflow_scrollport
                    || s.display == style::Display::Table
            })
        {
            loop {
                (top, bottom) = floats.band(block, border.width.max(1.));
                if bottom - top >= border.height + margin.top + margin.bottom {
                    break;
                }
                let Some(next) = floats.next_bottom_below(block) else {
                    break;
                };
                block = next;
            }
        }
        let x = if rl {
            content.width - block - border.width
        } else {
            block
        };
        let y = if rtl && content.height > 0. {
            bottom - margin.bottom - border.height
        } else {
            top + margin.top
        };
        // Preserve any relative positioning already applied inside layout_block.
        shift_in_flow_box(child, x - margin.left, y - margin.top, false, styles);
        height = height.max(child.dimensions.margin_box().height);
        if border.width == 0.
            && block == hypothetical
            && child
                .children
                .iter()
                .all(|c| float_of(c, styles) != style::Float::None || is_out_of_flow(c, styles))
            && matches!(child.content, BoxContent::Block)
        {
            // The two edges of an empty block adjoin both neighbours.
            pending.add(end);
        } else {
            cursor = block + border.width;
            pending.replace(end);
        }
    }
    if parent.node.is_some()
        && style_of(parent, styles).is_some_and(|s| {
            s.width.is_none()
                && s.width_pct.is_none()
                && matches!(
                    s.display,
                    style::Display::Block
                        | style::Display::InlineBlock
                        | style::Display::TableCaption
                )
        })
    {
        // Auto block size encloses the stacked columns. When stacking from
        // the right, relocate their provisional origins to the used edge.
        let used = clamp_width(
            parent,
            if outer.is_some() {
                cursor + pending.value()
            } else {
                floats.max_bottom(cursor + pending.value())
            }
            .max(0.),
            content.width,
            styles,
        );
        if rl && used != content.width {
            for child in &mut parent.children {
                shift_in_flow_box(child, used - content.width, 0., false, styles);
            }
        }
        parent.dimensions.content.width = used;
    }
    if let Some(outer) = outer {
        floats.export_local_to(outer);
    }
    Some(height)
}

/// Lay out block-level children and return the total content height.
/// Adjacent vertical margins collapse, including both margins of an empty block. Out-of-flow
/// children are skipped here (they take no space) and resolved later.
pub(crate) fn layout_block_children(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    layout_block_children_with_floats(boxx, ctx, styles, measurer, None, false, true)
}

fn continuation_after_float(
    previous: &[LayoutBox],
    next: &LayoutBox,
    trailing_space: bool,
    floats: &FloatCtx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<(f32, f32)> {
    let last = previous.last()?;
    let first = next.children.first()?;
    if !previous.iter().chain(&next.children).all(|b| {
        matches!(b.content, BoxContent::Text(_))
            && b.style.white_space == style::WhiteSpace::Normal
            && b.style.font_size == first.style.font_size
            && b.style.line_height == first.style.line_height
    }) {
        return None;
    }
    let source = if trailing_space {
        Some(&last.style)
    } else if matches!(&first.content, BoxContent::Text(text) if text.starts_with(' ')) {
        Some(&first.style)
    } else {
        None
    };
    let space = source.map_or(0., |s| crate::inline::run_width(measurer, " ", s));
    let rect = last.dimensions.content;
    let (left, right) = floats.band(rect.y, rect.height);
    let x = rect.x + rect.width + space;
    (x + intrinsic_width(next, styles, measurer) <= right).then_some((rect.y, x - left))
}

/// A rejected block can move the clamp point back onto the preceding
/// line. Reflow with that line budget so the marker participates in wrapping.
/// A break after an independent formatting context has no inline marker.
#[inline(never)]
fn layout_height_clamp(
    boxx: &mut LayoutBox,
    mut ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    auto_height: bool,
    assigned_width: bool,
) -> f32 {
    let original = boxx.children.clone();
    let height = layout_block_children_with_floats(
        boxx,
        ctx,
        styles,
        measurer,
        None,
        auto_height,
        assigned_width,
    );
    let last = boxx.children.iter().rev().find(|child| {
        !is_out_of_flow(child, styles) && float_of(child, styles) == style::Float::None
    });
    if boxx.was_clamped
        && boxx.clamp_lines > 0
        && last.is_some_and(|child| {
            child.clamp_lines > 0
                && !child.was_clamped
                && !child.style.clips_overflow
                && !style_of(child, styles).is_some_and(|s| {
                    s.display_detail == Some("flow-root") || crate::sizing::isolates_layout(s)
                })
        })
    {
        if let Some(clamp) = &mut ctx.clamp {
            clamp.remaining = boxx.clamp_lines;
        }
        boxx.children = original;
        boxx.clamp_lines = 0;
        boxx.was_clamped = false;
        return layout_block_children_with_floats(
            boxx,
            ctx,
            styles,
            measurer,
            None,
            auto_height,
            assigned_width,
        );
    }
    height
}

fn layout_block_children_with_floats(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    mut outer: Option<&mut FloatCtx>,
    auto_height: bool,
    assigned_width: bool,
) -> f32 {
    let mut content = boxx.dimensions.content;
    // The synthetic document box establishes the initial containing block.
    // Give its children a viewport basis without forcing an auto root to fill it.
    if boxx.node.is_none() && matches!(boxx.content, BoxContent::Block) {
        content.height = ctx.viewport.height;
    }
    if let Some(height) = vertical_block_children(
        boxx,
        content,
        ctx,
        styles,
        measurer,
        outer.as_deref_mut(),
        assigned_width,
    ) {
        return height;
    }
    let definite_cb_height = content.height > 0. || explicit_height(boxx, styles).is_some();
    let rtl = style_of(boxx, styles).is_some_and(|s| s.used_direction() == style::Direction::Rtl);
    let parent_align = text_align_of(boxx.node, styles);
    // `text-indent` applies to the first formatted line of the block container — i.e. the first
    // in-flow inline (anonymous) box. Tracked so later anonymous boxes aren't re-indented.
    let parent_indent = text_indent_of(boxx, styles);
    let mut indent_unused = parent_indent != 0.0;
    // Fieldset `<legend>`: laid out inside the block-start border region rather than in normal flow.
    // The remaining content is shifted down by however much the legend's margin box exceeds the
    // block-start border (CSS rendering of fieldsets), so e.g. a 20px legend over a 10px border pushes
    // the content down 10px. The legend is skipped in the flow loop below and excluded from baselines.
    let mut content_offset = 0.0f32;
    if let Some(li) = boxx
        .children
        .iter()
        .position(|c| c.style.is_legend && !is_out_of_flow(c, styles))
    {
        let containing = Rect {
            x: content.x,
            y: content.y,
            width: content.width,
            height: 0.0,
        };
        grow_stack(|| layout_block(&mut boxx.children[li], containing, ctx, styles, measurer));
        let lh = boxx.children[li].dimensions.margin_box().height;
        content_offset = (lh - boxx.dimensions.border.top).max(0.0);
    }
    let mut collapse_anchor = content.y + content_offset;
    let mut at_start = content_offset == 0.
        && boxx.dimensions.padding.top == 0.
        && boxx.dimensions.border.top == 0.;
    // A table cell discards leading quirky margins even inside its padding.
    // Keep this separate from whether margins collapse through the container.
    let mut leading = at_start || display_of(boxx, styles) == style::Display::TableCell;
    let mut pending_margin = CollapsingMargin::default();
    let mut cursor_y = collapse_anchor;
    let mut sibling_y = cursor_y;
    let mut preceding_inline = None;
    let mut trailing_space = false;
    let mut float_on_line = false;
    let mut trailing_uncleared = false;
    let mut trailing_clearance = false;
    let mut last_line: &mut [LayoutBox] = &mut [];
    // Floats placed by this container (its own block formatting context). Empty for the common
    // float-free page, in which case every helper below is a cheap no-op and the flow is unchanged.
    let mut floats = FloatCtx::new(content.x, content.x + content.width);
    if let Some(outer) = outer.as_deref() {
        floats.inherit_floats(outer);
    }
    let last_flow = ctx.clamp.and_then(|_| {
        boxx.children
            .iter()
            .rposition(|child| !is_out_of_flow(child, styles) && !child.style.is_legend)
    });
    let mut first_hidden = None;
    for (index, child) in boxx.children.iter_mut().enumerate() {
        if is_out_of_flow(child, styles) {
            continue; // resolved separately; takes no space in flow
        }
        if child.style.is_legend {
            continue; // already laid out in the block-start border above
        }
        let mut ctx = ctx;
        if let Some(clamp) = &mut ctx.clamp {
            clamp.remaining = clamp.remaining.saturating_sub(boxx.clamp_lines);
            if boxx.was_clamped || clamp.remaining == 0 {
                first_hidden = Some(index);
                boxx.was_clamped = true;
                break;
            }
            clamp.more |= last_flow.is_some_and(|last| last > index);
        }

        if let Some(cs) = style_of(child, styles) {
            resolve_margin_percentages(child, cs, content.width, measurer);
        }
        let float = float_of(child, styles);
        let clear = clear_of(child, styles);
        // A block that interrupted a relative inline is positioned in
        // normal flow first, then receives the same offset as its fragments.
        let offset_split = |child: &mut LayoutBox| {
            if let Some(parent) = child.split_inline_parent.and_then(|id| styles.get(&id)) {
                apply_positioned_offset(child, content, &ctx, styles, definite_cb_height, parent);
            }
        };

        if float != style::Float::None {
            // A last block's margin can collapse out of its parent, but
            // the float following that block still starts below the margin.
            let start_y = floats.clear_to(clear, sibling_y);
            let placed_y = layout_float_child(
                child,
                content,
                start_y,
                preceding_inline.filter(|_| clear == style::Clear::None),
                float,
                &mut floats,
                ctx,
                styles,
                measurer,
            );
            offset_split(child);
            // Reposition just the last line when a new float occupies
            // some of its space. The line may have been right-aligned.
            preceding_inline = preceding_inline.filter(|&(top, width)| {
                if clear != style::Clear::None || placed_y != top {
                    return false;
                }
                let (start, end) = floats.band(top, 1.);
                let left = last_line
                    .iter()
                    .map(|b| b.dimensions.margin_box().x)
                    .reduce(f32::min)
                    .unwrap_or(start);
                let shift = left.min(end - width).max(start) - left;
                if shift != 0. {
                    for item in last_line.iter_mut() {
                        shift_in_flow_box(item, shift, 0., false, styles);
                    }
                }
                true
            });
            float_on_line = preceding_inline.is_some();
            // A float doesn't advance normal flow. Preserve clearance
            // for subsequent siblings without charging a folded margin twice.
            if start_y > sibling_y {
                cursor_y = cursor_y.max(start_y);
            }
            sibling_y = start_y;
            continue;
        }

        let collapsible =
            matches!(child.content, BoxContent::Block) && !child_is_inline_level(child, styles);
        if collapsible && !floats.is_empty() && !child.children.is_empty() {
            collapse_unneeded_clear(child, styles, &floats, collapse_anchor, &pending_margin);
        }
        let child_top_margin = child.dimensions.margin.top;
        if collapsible {
            // The child still applies its own margin during positioning. Omit
            // only its contribution to the leading collapsed margin.
            if !leading || !style_of(child, styles).is_some_and(|s| s.quirky_margin_top) {
                pending_margin.add(child_top_margin);
                pending_margin.add(child.collapsed_top_negative);
            }
            cursor_y = collapse_anchor + pending_margin.value() - child_top_margin;
        } else {
            cursor_y = collapse_anchor + pending_margin.value();
        }
        let mut clearance = false;
        if !floats.is_empty() && clear != style::Clear::None {
            // Clearance positions the border edge, after adjoining margins
            // have determined its hypothetical position.
            let border_y = cursor_y + child_top_margin;
            // When this margin would move the float along with the
            // candidate, measuring from the hypothetical border edge can
            // never clear it. Separate their margins first. The resulting
            // clearance may be negative for a large positive margin.
            let adjoining =
                at_start && outer.is_some() && floats.adjoining_clearance(clear, collapse_anchor);
            // A preceding empty sibling may have already moved the
            // parent down by its folded margin. Measure the hypothetical
            // position with that margin and the new one adjoining, so
            // their overlap is not counted twice.
            let shared = if at_start && outer.is_some() {
                boxx.dimensions
                    .margin
                    .top
                    .max(0.)
                    .min(child_top_margin.max(0.))
            } else {
                0.
            };
            let hypothetical = border_y - shared;
            let cleared = floats.clear_to(
                clear,
                if adjoining {
                    collapse_anchor
                } else {
                    hypothetical
                },
            );
            if adjoining || cleared > hypothetical {
                clearance = true;
                // Clearance separates the preceding margins. The cleared
                // block's own margins can still collapse through an empty
                // box and adjoin the margins of subsequent siblings.
                leading = false;
                at_start = false;
                cursor_y = cleared - child_top_margin;
                collapse_anchor = cursor_y;
                pending_margin.replace(child_top_margin);
            }
        }

        // In-flow content stacks below previous siblings. A block-level box keeps the container's
        // FULL content width beside floats (per CSS, only its line boxes shorten — narrowing the box
        // would wrongly re-resolve a percentage `width` against the reduced band). But inline-level
        // atomic boxes occupy one band. Anonymous blocks query a new
        // band for every line, so retain their full containing width.
        let containing = if !floats.is_empty() && child_is_inline_level(child, styles) {
            // Query the band over a nominal 1px height at the top so a float starting exactly at this
            // y is detected; the inline content then begins at the band's left edge.
            let (l, r) = floats.band(cursor_y, 1.0);
            Rect {
                x: l,
                y: cursor_y,
                width: (r - l).max(0.0),
                height: 0.0,
            }
        } else {
            // Each child's containing block is this box's content rect, positioned so the child
            // stacks below previous siblings (the running y); the child adds its own top
            // margin/border/padding inside layout_block. `content.height` carries this box's definite
            // height (0 when auto) so a percentage-height child can resolve against it.
            Rect {
                x: content.x,
                y: cursor_y,
                width: content.width,
                height: content.height,
            }
        };
        if let Some(cs) = style_of(child, styles) {
            resolve_padding(child, cs, content.width);
        }
        let mut alignment_width = containing.width;
        let mut shares_flow = matches!(child.content, BoxContent::Anonymous);
        match &child.content {
            BoxContent::Block => {
                let display = display_of(child, styles);
                let block = display == style::Display::Block;
                let flex_or_grid = matches!(display, style::Display::Flex | style::Display::Grid);
                let independent = child.style.vertical_flow
                    || child.is_fieldset
                    || child.style.clips_overflow
                    || style_of(child, styles).is_some_and(|s| {
                        matches!(s.display_detail, Some("flow-root" | "flow-root list-item"))
                            || s.line_clamp.is_some()
                            || s.auto_line_clamp()
                            || crate::sizing::isolates_layout(s)
                            || s.contain_width
                            || s.contain_height
                    });
                shares_flow = block
                    && !independent
                    && !child.anonymous_table
                    && !style_of(child, styles)
                        .is_some_and(|cs| cs.line_clamp.is_some() || cs.auto_line_clamp());
                let basis = BlockBasis {
                    shares_flow,
                    width: containing.width,
                    definite_height: definite_cb_height,
                    fit_button: child.style.is_button && (block || flex_or_grid),
                    vertical_block: (block || flex_or_grid)
                        && style_of(child, styles).is_some_and(|s| {
                            (block || s.contain_width)
                                && s.writing_mode != style::WritingMode::HorizontalTb
                                && !s.width_min_content
                                && !s.width_max_content
                                && !s.width_fit_content
                        }),
                };
                let full = containing;
                let mut containing = containing;
                let table = display == style::Display::Table || child.anonymous_table;
                if (flex_or_grid || table || (block && independent)) && !floats.is_empty() {
                    let minimum = if table {
                        crate::table::intrinsic_grid_width(child, styles, measurer, true)
                    } else {
                        0.
                    };
                    avoid_floats(
                        child,
                        &mut containing,
                        &floats,
                        styles,
                        minimum,
                        ctx.parent_flow.1,
                        0.,
                    );
                    // An auto-height formatting context may cross a second
                    // float. Measure at the tentative width before committing
                    // the child tree, whose inline layout consumes its input.
                    if (independent || table || flex_or_grid)
                        && explicit_height(child, styles).is_none()
                        && floats.starts_below(containing.y + child_top_margin)
                    {
                        let mut trial = child.clone();
                        grow_stack(|| {
                            layout_block_beside_floats(
                                &mut trial, containing, ctx, styles, measurer, None, basis,
                            )
                        });
                        containing = full;
                        avoid_floats(
                            child,
                            &mut containing,
                            &floats,
                            styles,
                            minimum,
                            ctx.parent_flow.1,
                            trial.dimensions.border_box().height,
                        );
                    }
                    alignment_width = containing.width;
                    cursor_y = containing.y;
                }
                // The document element establishes the initial formatting context.
                let adjacent =
                    (boxx.node.is_some() && block && !independent).then_some(&mut floats);
                grow_stack(|| {
                    layout_block_beside_floats(
                        child, containing, ctx, styles, measurer, adjacent, basis,
                    )
                });
                // Auto margins are resolved in the available band, but CSSOM
                // reports the distance to the containing block's edge.
                if containing.width < full.width {
                    if let Some(cs) = style_of(child, styles) {
                        let auto = cs.margin_auto;
                        if let Some(used) = &mut child.used_margins {
                            if auto[3] {
                                used[3] += containing.x - full.x;
                            }
                            if auto[1] {
                                used[1] += full.x + full.width - containing.x - containing.width;
                            }
                        }
                    }
                }
            }
            BoxContent::Image(_) | BoxContent::Widget(_) => {
                let mut area = containing;
                if !floats.is_empty() {
                    let width = child.dimensions.content.width;
                    avoid_floats(
                        child,
                        &mut area,
                        &floats,
                        styles,
                        width,
                        ctx.parent_flow.1,
                        child.dimensions.border_box().height,
                    );
                    alignment_width = area.width;
                    cursor_y = area.y;
                }
                layout_replaced_block(child, area, styles);
                apply_relative_offset(child, containing, &ctx, styles, definite_cb_height);
            }
            BoxContent::Anonymous => {
                // Anonymous blocks inherit the establishing block's text-align; the first one also
                // carries the block's `text-indent` (consumed so siblings aren't re-indented).
                let mut indent = if indent_unused {
                    indent_unused = false;
                    parent_indent
                } else {
                    0.0
                };
                let mut containing = containing;
                // Anonymous runs on either side of a float are still one
                // inline formatting context. Continue the text at the end
                // of the preceding line when the float and run both fit.
                if float_on_line && parent_align == TextAlignLocal::Left && !rtl {
                    if let Some((top, advance)) = continuation_after_float(
                        last_line,
                        child,
                        trailing_space,
                        &floats,
                        styles,
                        measurer,
                    ) {
                        cursor_y = top;
                        containing.y = top;
                        indent = advance;
                    }
                }
                trailing_space = child
                    .children
                    .last()
                    .is_some_and(|b| matches!(&b.content, BoxContent::Text(t) if t.ends_with(' ')));
                layout_anonymous(
                    child,
                    containing,
                    &floats,
                    parent_align,
                    indent,
                    ctx,
                    styles,
                    measurer,
                )
            }
            _ => {
                let indent = if indent_unused {
                    indent_unused = false;
                    parent_indent
                } else {
                    0.0
                };
                layout_anonymous(
                    child,
                    containing,
                    &floats,
                    parent_align,
                    indent,
                    ctx,
                    styles,
                    measurer,
                );
            }
        }
        // An independent context is atomic. For a same-flow block the
        // minimum used height may likewise exclude every internal break.
        if ctx.clamp.and_then(|c| c.end).is_some_and(|end| {
            matches!(child.content, BoxContent::Block)
                && cursor_y
                    + child_top_margin
                    + child.dimensions.border_box().height
                    + child.dimensions.margin.bottom
                    > end + 0.01
                && (!shares_flow
                    || style_of(child, styles).is_some_and(|s| {
                        s.height.is_some() || s.min_height.is_some() || s.contain_height
                    }))
        }) {
            first_hidden = Some(index);
            boxx.was_clamped = true;
            break;
        }
        if ctx.clamp.is_some() && shares_flow {
            boxx.clamp_lines = boxx.clamp_lines.saturating_add(child.clamp_lines);
            boxx.was_clamped |= child.was_clamped;
            if child.was_clamped && child.clamp_lines == 0 {
                first_hidden = Some(index);
                break;
            }
        }
        offset_split(child);
        // A run of empty inline boxes produces no line box. Leave its
        // position after the preceding margin without breaking adjacency.
        if matches!(child.content, BoxContent::Anonymous)
            && child.dimensions.margin_box().height == 0.
            && child.last_line_end.is_none()
            && !child.ends_with_break
        {
            continue;
        }
        // For an over-constrained normal-flow box the end margin
        // absorbs the difference. In RTL that is the physical left.
        if rtl
            && matches!(
                child.content,
                BoxContent::Block | BoxContent::Image(_) | BoxContent::Widget(_)
            )
        {
            let dx = alignment_width - child.dimensions.margin_box().width;
            if dx != 0. {
                shift_relative_subtree(child, dx, 0., styles);
            }
        }
        trailing_uncleared = clear != style::Clear::None
            && !clearance
            && collapsible
            && margin_collapses_through(child);
        // Clearance on an empty block prevents its adjoining margins
        // from escaping the parent's bottom edge, including when the
        // float that caused clearance belongs to an ancestor.
        trailing_clearance =
            (clearance || trailing_clearance) && collapsible && margin_collapses_through(child);
        if collapsible && margin_collapses_through(child) {
            pending_margin.add(child.dimensions.margin.bottom);
            // A negative margin inside a collapsing empty chain adjoins
            // both outer margins. Combine it once with the largest positive.
            if child.children_collapse_through {
                for inner in &child.children {
                    if margin_collapses_through(inner)
                        && !is_out_of_flow(inner, styles)
                        && float_of(inner, styles) == style::Float::None
                    {
                        pending_margin.add(inner.dimensions.margin.top);
                        pending_margin.add(inner.dimensions.margin.bottom);
                    }
                }
            }
            cursor_y = collapse_anchor + pending_margin.value();
        } else if collapsible {
            leading = false;
            at_start = false;
            // Use the normal-flow position, not the box's final y: relative/sticky positioning may
            // have visually shifted its geometry but must not move following siblings.
            collapse_anchor = cursor_y + child_top_margin + child.dimensions.border_box().height;
            pending_margin.replace(child.dimensions.margin.bottom);
            cursor_y = collapse_anchor + pending_margin.value();
        } else {
            leading = false;
            at_start = false;
            collapse_anchor = cursor_y + child.dimensions.margin_box().height;
            pending_margin = CollapsingMargin::default();
            cursor_y = collapse_anchor;
        }
        sibling_y = cursor_y + collapsed_bottom(child);
        float_on_line = false;
        // Retain the fragments on the final line for a subsequent float.
        last_line = &mut [];
        preceding_inline = if child.ends_with_break {
            None
        } else if matches!(child.content, BoxContent::Anonymous) {
            if let Some(last) = child.children.last() {
                let rect = last.dimensions.margin_box();
                let start = child
                    .children
                    .iter()
                    .rposition(|item| {
                        let r = item.dimensions.margin_box();
                        r.y + r.height <= rect.y
                    })
                    .map_or(0, |i| i + 1);
                last_line = &mut child.children[start..];
                let mut top = rect.y;
                let mut right = rect.x + rect.width;
                let mut left = rect.x;
                for item in last_line.iter() {
                    let r = item.dimensions.margin_box();
                    top = top.min(r.y);
                    left = left.min(r.x);
                    right = right.max(r.x + r.width);
                }
                Some((top, right - left))
            } else {
                None
            }
        } else if child_is_inline_level(child, styles) {
            let rect = child.dimensions.margin_box();
            last_line = std::slice::from_mut(child);
            Some((rect.y, rect.width))
        } else {
            None
        };
    }
    // at_start stays true across a chain of empty, adjoining blocks. Record
    // that result for the parent instead of walking the subtree again.
    if let Some(first) = first_hidden {
        // Out-of-flow siblings whose containing block survives the clamp are
        // still positioned in the normal positioned-descendant pass.
        let mut index = 0;
        boxx.children.retain(|child| {
            index += 1;
            index <= first || is_out_of_flow(child, styles)
        });
    }
    boxx.children_collapse_through = at_start
        && style_of(boxx, styles).is_some_and(|s| {
            s.display == style::Display::Block
                && !s.overflow_scrollport
                && !s.contain_height
                && !s.contain_width
        });
    // Empty children whose clear declarations needed no clearance
    // still collapse through this box. Their margins are passed on to
    // the parent below, and cannot also increase this box's height.
    if boxx.children_collapse_through
        && outer.is_some()
        && boxx.dimensions.padding.bottom == 0.
        && boxx.dimensions.border.bottom == 0.
        && !definite_cb_height
    {
        cursor_y = content.y;
    }
    // The bottom-up pass cannot tell whether an inherited float
    // will require clearance. Fold a trailing empty block's positive
    // margin now that we know its border edge was unobstructed.
    if trailing_uncleared
        && !at_start
        && outer.is_some()
        && boxx.dimensions.padding.bottom == 0.
        && boxx.dimensions.border.bottom == 0.
        && !definite_cb_height
        && pending_margin.smallest_negative == 0.
        && style_of(boxx, styles).is_some_and(|s| s.min_height.is_none() && s.max_height.is_none())
    {
        boxx.dimensions.margin.bottom = boxx.dimensions.margin.bottom.max(pending_margin.value());
        cursor_y = collapse_anchor;
    } else if auto_height
        && boxx.collapse_trailing_margin
        && !trailing_clearance
        && !at_start
        && pending_margin.value() > 0.
    {
        // A minimum height separates the edges only when it actually
        // increases the used height. Use the same check as a margin found
        // during box construction, before a child had been laid out.
        let (outer, inner) = boxx
            .pending_bottom_collapse
            .get_or_insert((boxx.dimensions.margin.bottom, 0.));
        *inner = inner.max(pending_margin.value());
        boxx.dimensions.margin.bottom = *outer;
        cursor_y -= pending_margin.value();
    }
    // Only a formatting context root grows to enclose its floats. In a
    // normal block, later siblings wrap around any protruding floats even
    // when the block also contains in-flow children.
    let bottom = if let Some(parent) = outer {
        floats.export_local_to(parent);
        cursor_y
    } else if ctx.clamp.is_some_and(|c| Some(c.owner) == boxx.node) {
        // Floats still narrow the lines, but do not add clearance at a clamp.
        cursor_y
    } else {
        floats.max_bottom(cursor_y)
    };
    let height = bottom - content.y;
    // Match the vertical centering used for a button's inline contents.
    // Positioned decorations use the button's own containing block.
    let alignment = style_of(boxx, styles).and_then(|s| s.align_content);
    if (boxx.style.is_button || alignment.is_some()) && content.height > height {
        let offset = (content.height - height)
            * match alignment {
                Some(style::JustifyContent::FlexEnd) => 1.,
                Some(style::JustifyContent::Center) => 0.5,
                _ if boxx.style.is_button => 0.5,
                _ => 0.,
            };
        for child in &mut boxx.children {
            if !is_out_of_flow(child, styles) {
                translate_layout_subtree(child, 0., offset);
            }
        }
    }
    height
}

/// Split a laid-out block subtree at a column boundary. Descendant
/// coordinates are still in the original flow here, so an item that spans
/// several columns keeps its alignment, line gap and already-consumed height.
/// Move whole boxes where possible. Only crossing boxes need a continuation.
fn split_at_column(b: &mut LayoutBox, end: f32) -> Option<LayoutBox> {
    if !matches!(b.content, BoxContent::Block | BoxContent::Anonymous) {
        return None;
    }
    let mut later = Vec::new();
    for mut child in std::mem::take(&mut b.children) {
        if child.dimensions.border_box().y >= end {
            later.push(child);
        } else {
            if let Some(rest) = grow_stack(|| split_at_column(&mut child, end)) {
                later.push(rest);
            }
            b.children.push(child);
        }
    }
    let border = b.dimensions.border_box();
    if border.y + border.height <= end && (later.is_empty() || b.style.clips_overflow) {
        return None;
    }

    // A child may overflow a fixed-height item into the next column.
    // Keep it in paint order under a zero-height continuation in that case.
    let earlier = std::mem::take(&mut b.children);
    let mut next = b.clone();
    b.children = earlier;
    next.children = later;
    let before = &mut b.dimensions;
    let after = &mut next.dimensions;
    let bottom = before.content.y + before.content.height;
    before.content.height = (end - before.content.y).clamp(0., before.content.height);
    after.content.y = after.content.y.max(end);
    after.content.height = (bottom - after.content.y).max(0.);
    before.margin.bottom = 0.;
    before.padding.bottom = 0.;
    before.border.bottom = 0.;
    after.margin.top = 0.;
    after.padding.top = 0.;
    after.border.top = 0.;
    Some(next)
}

/// Close the auto-height column set between two spanners. Items were
/// measured at column width in one continuous flow. Balance that flow
/// before positioning the next full-width spanner or fragmenting the
/// enclosing multicolumn box.
fn balance_column_set(
    children: &mut Vec<LayoutBox>,
    start: usize,
    top: f32,
    bottom: f32,
    count: usize,
    stride: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let height = (bottom - top) / count as f32;
    if height <= 0. || count <= 1 || count > 1024 {
        return bottom;
    }
    for mut child in children.split_off(start) {
        if is_out_of_flow(&child, styles) {
            children.push(child);
            continue;
        }
        let mut col =
            (((child.dimensions.border_box().y - top) / height).floor() as usize).min(count - 1);
        loop {
            let end = top + (col + 1) as f32 * height;
            let next = if col + 1 < count {
                split_at_column(&mut child, end)
            } else {
                None
            };
            translate_layout_subtree(&mut child, col as f32 * stride, -(col as f32) * height);
            children.push(child);
            let Some(rest) = next else { break };
            child = rest;
            col += 1;
        }
    }
    top + height
}

/// Smallest block extent that accommodates a sequence of indivisible
/// boxes, discarding positive trailing margins at each column break.
fn balanced_extent(
    items: &[LayoutBox],
    n: usize,
    total: f32,
    extent: impl Fn(&LayoutBox) -> (f32, f32),
) -> f32 {
    let mut low = 0_f32;
    let mut high = total;
    for _ in 0..24 {
        let mid = (low + high) * 0.5;
        let mut used = 1;
        let mut y = 0.;
        for item in items.iter() {
            let (h, trailing) = extent(item);
            // A trailing margin at a column break is discarded.
            let required = h - trailing.max(0.);
            if required > mid {
                used = n.saturating_add(1);
                break;
            }
            if y + required > mid {
                used += 1;
                y = 0.;
            }
            y += h;
        }
        if used <= n {
            high = mid;
        } else {
            low = mid;
        }
    }
    high
}

/// Place in-flow blocks in columns. Definite-height columns fragment
/// grids, wrapped flex rows and nested multicolumn containers.
pub(crate) fn layout_multicol(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let content = boxx.dimensions.content;
    let mut cs = style_of(boxx, styles).cloned().unwrap_or_default();
    // Multicol resolves a normal column gap to one em at used-value
    // time, including when the keyword was inherited from a grid.
    if cs.column_gap_normal {
        cs.column_gap = cs.font_size;
    }
    let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
    let inline_size = if vertical {
        content.height
    } else {
        content.width
    };
    let n = if let Some(width) = cs.column_width {
        let fit = ((inline_size + cs.column_gap) / (width.max(1.) + cs.column_gap)).floor() as u32;
        fit.max(1).min(cs.column_count.unwrap_or(u32::MAX))
    } else {
        cs.column_count.unwrap_or(1)
    }
    .max(1) as usize;
    // Vertical columns divide the physical height. Balance a sequence
    // of indivisible blocks in block progression order.
    if vertical
        && content.height > 0.
        && n > 1
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && !boxx.children.is_empty()
        && boxx.children.iter().all(|child| {
            !is_out_of_flow(child, styles)
                && float_of(child, styles) == style::Float::None
                && style_of(child, styles).is_some_and(|s| {
                    s.width.is_some()
                        && !s.column_span_all
                        && !s.break_before_column
                        && !s.break_after_column
                })
        })
    {
        let column = ((inline_size + cs.column_gap) / n as f32 - cs.column_gap).max(0.);
        let area = Rect {
            height: column,
            ..content
        };
        if vertical_block_children(boxx, area, ctx, styles, measurer, None, false).is_some() {
            let rl = cs.writing_mode.block_reversed();
            let rtl = cs.writing_mode.inline_reversed(cs.direction);
            let extent = |item: &LayoutBox| {
                let d = &item.dimensions;
                (
                    d.margin_box().width,
                    if rl { d.margin.left } else { d.margin.right },
                )
            };
            let total = boxx.children.iter().map(|b| extent(b).0).sum();
            let used = balanced_extent(&boxx.children, n, total, extent);
            let mut index = 0;
            let mut offset = 0.;
            for child in &mut boxx.children {
                let rect = child.dimensions.margin_box();
                let (width, trailing) = extent(child);
                if offset + width - trailing.max(0.) > used && index + 1 < n {
                    index += 1;
                    offset = 0.;
                }
                let x = if rl { used - offset - width } else { offset };
                let advance = index as f32 * (column + cs.column_gap);
                let y = if rtl {
                    content.height - advance - rect.height
                } else {
                    advance
                };
                translate_layout_subtree(child, content.x + x - rect.x, content.y + y - rect.y);
                offset += width;
            }
            boxx.dimensions.content.width = used;
            return content.height;
        }
    }
    // One auto-height column has no fragmentation boundary. Its floats
    // share the usual exclusion bands instead of each consuming a full row.
    if n == 1
        && cs.height.is_none()
        && content.height == 0.
        && boxx
            .children
            .iter()
            .any(|child| float_of(child, styles) != style::Float::None)
    {
        return layout_block_children(boxx, ctx, styles, measurer);
    }
    // In the continuous layout pass the last allowed fragment ends
    // after all the available columns, not at the first column break.
    let mut ctx = ctx;
    if let Some(clamp) = &mut ctx.clamp {
        if let Some(end) = &mut clamp.end {
            *end += n.saturating_sub(1) as f32 * content.height;
        }
    }
    let gap = cs.column_gap;
    let col_width = ((content.width - gap * n.saturating_sub(1) as f32) / n as f32).max(0.0);
    // Direct inline content forms one continuous sequence of line boxes.
    // Wrap at the column width before distributing whole lines into columns.
    if content.height > 0.
        && n > 1
        && !boxx.children.is_empty()
        && boxx.children.iter().all(|b| {
            matches!(
                b.content,
                BoxContent::Text(_) | BoxContent::Inline | BoxContent::LineBreak
            )
        })
    {
        let line = cs
            .line_height
            .unwrap_or_else(|| measurer.line_height(cs.font_size, cs.font_family.as_deref()));
        let stride = if line > 0. {
            (content.height / line).floor().max(1.) * line
        } else {
            content.height
        };
        if let Some(clamp) = &mut ctx.clamp {
            if Some(clamp.owner) == boxx.node && clamp.end.is_some() {
                clamp.end = Some(content.y + stride * n as f32);
            }
        }
        boxx.dimensions.content.width = col_width;
        let extent = layout_inline_children(
            boxx,
            text_align_of(boxx.node, styles),
            text_indent_of(boxx, styles),
            ctx,
            styles,
            measurer,
            None,
        );
        boxx.dimensions.content = content;
        for child in &mut boxx.children {
            let col = ((child.dimensions.content.y - content.y) / stride)
                .floor()
                .max(0.);
            translate_layout_subtree(child, col * (col_width + gap), -col * stride);
        }
        boxx.column_geometry = Some((
            (extent / stride).ceil().clamp(1., 1024.) as usize,
            col_width + gap,
        ));
        return extent.min(content.height);
    }
    let avoids_column_break = |s: &style::ComputedStyle| {
        s.extra_properties
            .get("break-inside")
            .is_some_and(|v| matches!(v.as_str(), "avoid" | "avoid-column"))
    };
    // Ordinary block siblings share a formatting context across column
    // breaks. Resolve adjoining margins, floats and clearance in continuous
    // coordinates before slicing their subtrees into column fragments.
    if content.height > 0.
        && n > 1
        && boxx.children.iter().all(|b| {
            matches!(b.content, BoxContent::Block)
                && style_of(b, styles).is_some_and(|s| {
                    s.display == style::Display::Block
                        && !s.column_span_all
                        && !s.break_before_column
                        && !s.break_after_column
                        && !avoids_column_break(s)
                })
        })
    {
        boxx.dimensions.content.width = col_width;
        let extent = layout_block_children(boxx, ctx, styles, measurer);
        boxx.dimensions.content = content;
        let columns = (extent / content.height).ceil().clamp(1., 1024.) as usize;
        boxx.column_geometry = Some((columns, col_width + gap));
        balance_column_set(
            &mut boxx.children,
            0,
            content.y,
            content.y + columns as f32 * content.height,
            columns,
            col_width + gap,
            styles,
        );
        resolve_out_of_flow(boxx, ctx, styles, measurer);
        return extent.min(content.height);
    }
    let mut col_y: Vec<f32> = vec![content.y];
    let mut col_top = content.y; // top of the current column row (resets after a column-spanning box)
    let mut col = 0usize;
    let mut prev_break_after = false;
    let mut set_start = 0;
    let balance = cs.height.is_none()
        && content.height == 0.
        && boxx.children.iter().any(|child| {
            style_of(child, styles).is_some_and(|cs| cs.column_span_all)
                && !is_out_of_flow(child, styles)
        });
    let close_set = |children: &mut Vec<LayoutBox>, start: usize, top, col, columns: &[f32]| {
        let bottom = columns.iter().copied().fold(top, f32::max);
        // Explicit column breaks already determined the set's height.
        // For uniform rows, round up to a whole row instead of fragmenting
        // the middle item when the count is odd.
        let items = &mut children[start..];
        if cs.height.is_none() && col == 0 && n > 1 && items.len() > 1 {
            let row = items[0].dimensions.margin_box().height;
            if row > 0.
                && items.iter().all(|item| {
                    !is_out_of_flow(item, styles) && item.dimensions.margin_box().height == row
                })
            {
                let rows = items.len().div_ceil(n);
                let height = rows as f32 * row;
                for (i, item) in items.iter_mut().enumerate().skip(rows) {
                    let column = (i / rows) as f32;
                    translate_layout_subtree(item, column * (col_width + gap), -column * height);
                }
                return top + height;
            }
        }
        // Keep unequal, indivisible rows together. Find the smallest column height
        // that fits them in source order without splitting a result across columns.
        if cs.column_width.is_some()
            && cs.height.is_none()
            && col == 0
            && n > 1
            && items.len() > 1
            && items
                .iter()
                .all(|b| !is_out_of_flow(b, styles) && b.dimensions.margin_box().height >= 0.)
        {
            let high = balanced_extent(items, n, bottom - top, |item| {
                (
                    item.dimensions.margin_box().height,
                    item.dimensions.margin.bottom,
                )
            });
            let (mut column, mut y) = (0, 0.);
            for item in items.iter_mut() {
                let rect = item.dimensions.margin_box();
                if y + rect.height - item.dimensions.margin.bottom.max(0.) > high && column + 1 < n
                {
                    column += 1;
                    y = 0.;
                }
                translate_layout_subtree(item, column as f32 * (col_width + gap), top + y - rect.y);
                y += rect.height;
            }
            return top + high;
        }
        if balance && col == 0 {
            balance_column_set(children, start, top, bottom, n, col_width + gap, styles)
        } else {
            bottom
        }
    };
    for mut child in std::mem::take(&mut boxx.children) {
        if is_out_of_flow(&child, styles) {
            boxx.children.push(child);
            continue;
        }
        let ccs = style_of(&child, styles).cloned().unwrap_or_default();
        if ccs.column_span_all {
            // Full-width box below the current column row; content after it begins a fresh row.
            let row_bottom = close_set(&mut boxx.children, set_start, col_top, col, &col_y);
            let containing = Rect {
                x: content.x,
                y: row_bottom,
                width: content.width,
                height: 0.0,
            };
            grow_stack(|| layout_block(&mut child, containing, ctx, styles, measurer));
            let span_bottom = row_bottom + child.dimensions.margin_box().height;
            col_y = vec![span_bottom];
            col_top = span_bottom;
            col = 0;
            boxx.children.push(child);
            set_start = boxx.children.len();
            prev_break_after = false;
            continue;
        }
        let end = content.y + content.height;
        let wrapped_rows = ccs.display == style::Display::Flex
            && ccs.flex_wrap != style::FlexWrap::NoWrap
            && matches!(
                ccs.flex_direction,
                style::FlexDirection::Row | style::FlexDirection::RowReverse
            );
        let fragment_rows = content.height > 0.
            && end > col_top
            && (wrapped_rows
                || matches!(ccs.display, style::Display::Grid | style::Display::Block)
                || ccs.column_count.is_some());
        if col + 1 >= n
            && cs.auto_line_clamp()
            && (prev_break_after
                || (ccs.break_before_column && col_y[col] > col_top)
                || (fragment_rows && col_y[col] >= end))
        {
            break;
        }
        if col + 1 < n
            && (prev_break_after
                || (ccs.break_before_column && col_y[col] > col_top)
                || (fragment_rows && col_y[col] >= end))
        {
            col += 1;
            col_y.push(col_top);
        }
        let cx = content.x + col as f32 * (col_width + gap);
        let containing = Rect {
            x: cx,
            y: col_y[col],
            width: col_width,
            height: 0.0,
        };
        grow_stack(|| layout_block(&mut child, containing, ctx, styles, measurer));
        if fragment_rows {
            // Move an indivisible box to a fresh column when it fits
            // there. Oversized boxes may still fragment to make progress.
            let border = child.dimensions.border_box();
            if col_y[col] > col_top
                && col < 1023
                && border.y + border.height > end
                && border.height <= end - col_top
                && avoids_column_break(&ccs)
            {
                col += 1;
                col_y.push(col_top);
                translate_layout_subtree(&mut child, col_width + gap, col_top - border.y);
            }
            // Bound materialized overflow columns for extreme CSS lengths.
            while col < 1023 && child.dimensions.border_box().y < end {
                let Some(mut next) = split_at_column(&mut child, end) else {
                    break;
                };
                boxx.children.push(child);
                col_y[col] = end;
                col += 1;
                if col == col_y.len() {
                    col_y.push(col_top);
                }
                // Keep the original track sizes and move the grid lines by
                // the same consumed block distance as the remaining items.
                translate_layout_subtree(&mut next, col_width + gap, col_top - end);
                child = next;
            }
        }
        col_y[col] += child.dimensions.margin_box().height;
        boxx.children.push(child);
        prev_break_after = ccs.break_after_column;
    }
    let bottom = close_set(&mut boxx.children, set_start, col_top, col, &col_y);
    let count = if content.height > 0. {
        ((bottom - content.y) / content.height)
            .ceil()
            .clamp(1., 1024.) as usize
    } else {
        1
    };
    // Fragmentation assigns columns in flow order. In horizontal RTL
    // the first column starts at the right edge of the content box.
    let stride = col_width + gap;
    if !vertical && cs.direction == style::Direction::Rtl && stride > 0. {
        for child in &mut boxx.children {
            if is_out_of_flow(child, styles)
                || style_of(child, styles).is_some_and(|s| s.column_span_all)
            {
                continue;
            }
            let column = ((child.dimensions.margin_box().x - content.x) / stride).round();
            translate_layout_subtree(child, (n as f32 - 1. - 2. * column) * stride, 0.);
        }
    }
    boxx.column_geometry = Some((count.max(col + 1), stride));
    resolve_out_of_flow(boxx, ctx, styles, measurer);
    (bottom - content.y).max(0.)
}

fn needs_final_height(
    wrapper: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    wrapper.children.iter().any(|child| {
        position_of(child, styles) == style::Position::Absolute
            && matches!(child.content, BoxContent::Block)
            && style_of(child, styles).is_some_and(|cs| {
                cs.height.is_none()
                    && cs.top_spec.resolve_px(0.).or(cs.top).is_some()
                    && cs.bottom_spec.resolve_px(0.).or(cs.bottom).is_some()
            })
    })
}

/// A positioned inline split around blocks establishes a containing
/// block from its first and last inline fragments. The intervening
/// block boxes do not contribute their own full available width.
fn inline_containing_block(
    parent: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Rect {
    let mut area = parent.dimensions.padding_box();
    if let Some(cs) = style_of(parent, styles).filter(|_| parent.style.clips_overflow) {
        inset_scrollport(
            &mut area,
            cs.scrollbar_gutters(false, parent.style.auto_scrollbar),
        );
    }
    if display_of(parent, styles) != style::Display::Inline
        || !matches!(parent.content, BoxContent::Block)
    {
        return area;
    }
    let rtl = style_of(parent, styles).is_some_and(|s| s.used_direction() == style::Direction::Rtl);
    let mut fragments = parent
        .children
        .iter()
        .filter(|b| matches!(b.content, BoxContent::Anonymous))
        .flat_map(|b| &b.children)
        .filter(|b| !is_out_of_flow(b, styles))
        .map(|b| b.dimensions.margin_box());
    let pad = parent.dimensions.padding;
    if let Some(first) = fragments.next() {
        let last = fragments.next_back().unwrap_or(first);
        let (start, end) = if rtl { (last, first) } else { (first, last) };
        area.x = start.x - pad.left;
        area.width = (end.x + end.width + pad.right - area.x).max(0.);
        area.y = first.y - pad.top;
        area.height = (last.y + last.height + pad.bottom - area.y).max(0.);
    } else {
        area.width = pad.left + pad.right;
    }
    area
}

pub(crate) fn reanchor_nested_absolutes(
    boxx: &mut LayoutBox,
    previous: Rect,
    deferred: bool,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) {
    let new_height = ctx.positioned.height;
    // Grid items were laid out with the final track geometry and height.
    if boxx.grid_geometry.is_some() {
        return;
    }
    let old_height = previous.height;
    let changed_width = previous.width != ctx.positioned.width || previous.x != ctx.positioned.x;
    if !ctx.defer_stretch && (deferred || changed_width || old_height != new_height) {
        // Direct children use the final padding box below. Descendants inside static
        // wrappers already resolved their vertical insets against the provisional height.
        let mut pending: Vec<_> = boxx
            .children
            .iter_mut()
            .filter(|child| position_of(child, styles) == style::Position::Static)
            .collect();
        while let Some(wrapper) = pending.pop() {
            if style_of(wrapper, styles).is_some_and(crate::sizing::captures_fixed) {
                continue;
            }
            // Opposing insets stretch an auto-height box. Moving it alone leaves
            // its overflow clip and percentage descendants at the provisional
            // size. Resolve the wrapper's positioned children together to retain
            // their static positions and anchor order.
            if needs_final_height(wrapper, styles)
                || (changed_width
                    && wrapper
                        .children
                        .iter()
                        .any(|child| position_of(child, styles) == style::Position::Absolute))
            {
                resolve_out_of_flow(wrapper, ctx.for_children(wrapper, styles), styles, measurer);
                pending.extend(
                    wrapper
                        .children
                        .iter_mut()
                        .filter(|c| position_of(c, styles) == style::Position::Static),
                );
                continue;
            }
            for child in &mut wrapper.children {
                match position_of(child, styles) {
                    style::Position::Static => pending.push(child),
                    style::Position::Absolute => {
                        let Some(cs) = style_of(child, styles) else {
                            continue;
                        };
                        let offset = |height| {
                            cs.top_spec.resolve_px(height).or(cs.top).or_else(|| {
                                cs.bottom_spec
                                    .resolve_px(height)
                                    .or(cs.bottom)
                                    .map(|b| height - b)
                            })
                        };
                        if let (Some(old), Some(new)) = (offset(old_height), offset(new_height)) {
                            let dy = new - old;
                            if let Some([top, _, bottom, _]) = &mut child.used_insets {
                                *top += dy;
                                *bottom += new_height - old_height - dy;
                            }
                            if dy != 0. {
                                translate_layout_subtree(child, 0., dy);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// An independent formatting context excludes floats from its entire
/// border box. Drop below a float if even the minimum size cannot fit.
fn avoid_floats(
    child: &LayoutBox,
    area: &mut Rect,
    floats: &FloatCtx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    intrinsic_minimum: f32,
    direction: style::Direction,
    measured_height: f32,
) {
    let d = &child.dimensions;
    let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
    let specified = resolved_width(child, styles, area.width);
    let width = specified.unwrap_or(0.);
    let content = if box_sizing_of(child, styles) == style::BoxSizing::BorderBox {
        (width - edges).max(0.)
    } else {
        width
    };
    let required = clamp_width(child, content.max(intrinsic_minimum), area.width, styles) + edges;
    // A lower float can intersect the bottom of this box even when
    // its top edge is clear.
    let height = clamp_height(
        child,
        explicit_height(child, styles).unwrap_or_default(),
        area.height,
        styles,
    ) + d.padding.top
        + d.padding.bottom
        + d.border.top
        + d.border.bottom;
    let mut top = area.y + d.margin.top;
    loop {
        let (left, right) = floats.exclusions(top, height.max(measured_height).max(1.));
        let far = area.x + area.width;
        let rtl = direction == style::Direction::Rtl;
        let natural_start = area.x + d.margin.left;
        let natural_end = far - d.margin.right;
        // A neighboring float may lie beyond this containing block but
        // still intersect a child whose border extends past its edge.
        let outside = if rtl {
            natural_start.min(natural_end - required) >= left && natural_end <= right
        } else {
            natural_start >= left && natural_end.max(natural_start + required) <= right
        };
        if left <= area.x && right >= far && outside {
            return;
        }
        // A negative margin opposite the float can use the extra space
        // reserved by the parent within its own containing block.
        // The border box must still avoid floats from the entire context.
        let (context_left, context_right) = floats.context_edges;
        let limit_left = context_left.min(area.x);
        let limit_right = context_right.max(far);
        let mut start = natural_start.max(left).max(limit_left);
        let mut end = natural_end.min(right).min(limit_right);
        let margin_floor = if specified.is_none() {
            -(d.margin.left + d.margin.right)
        } else {
            0.
        };
        // Under overconstraint the inline-end margin yields first. The
        // border box itself must still fit in the unobstructed band.
        if end - start < required {
            if rtl {
                start = (end - required).max(area.x).max(left);
            } else {
                end = (start + required).min(far).min(right);
            }
        }
        if (end > start || specified.is_some()) && end - start >= required.max(margin_floor) {
            area.x = start - d.margin.left;
            area.width = end - start + d.margin.left + d.margin.right;
            return;
        }
        let Some(bottom) = floats.next_bottom_below(top) else {
            return;
        };
        top = bottom;
        area.y = bottom - d.margin.top;
    }
}

/// Whether an in-flow child is inline-level — so it flows beside floats (within the float band)
/// rather than spanning the container's full content width. Anonymous boxes hold inline content;
/// `inline-block`/`inline-flex`/`inline-grid` are inline-level atomic boxes.
pub(crate) fn child_is_inline_level(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    matches!(
        display_of(child, styles),
        style::Display::InlineBlock | style::Display::InlineFlex | style::Display::InlineGrid
    )
}

/// Lay out and place one floated child within `content`, using spare inline space when possible.
/// Sizes the float (explicit/percentage `width`, else shrink-to-fit), lays out its
/// subtree, then positions its margin box via the [`FloatCtx`] (packing beside earlier floats and
/// wrapping down when a row is full). Returns the placed margin-box top.
#[allow(clippy::too_many_arguments)]
fn layout_float_child(
    child: &mut LayoutBox,
    content: Rect,
    start_y: f32,
    preceding_inline: Option<(f32, f32)>,
    side: style::Float,
    floats: &mut FloatCtx,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    // Hand `layout_block` a containing rect whose width makes it resolve the float's used width
    // correctly, then reposition the result.
    //   * explicit / percentage `width`: pass the container's FULL content width so `layout_block`'s
    //     own `width` resolution matches (a percentage resolves against the containing block, not
    //     the reduced float band — passing a narrowed width would apply the percentage twice).
    //   * `auto` width: floats shrink-to-fit, which `layout_block` doesn't do, so pass a containing
    //     width equal to the shrink-to-fit margin-box width and let it fill that.
    let size_width = match resolved_width(child, styles, content.width) {
        Some(_) => content.width,
        None => {
            let b = child.dimensions.border;
            let p = child.dimensions.padding;
            let m = child.dimensions.margin;
            let own_edges = p.left + p.right + b.left + b.right;
            let h_edges = own_edges + m.left + m.right;
            let intrinsic = (intrinsic_width(child, styles, measurer) - own_edges).max(0.0);
            let avail = (content.width - h_edges).max(0.0);
            let minimum = if style_of(child, styles).is_some_and(|s| {
                ((is_flex_row(s)
                    || matches!(s.display, style::Display::Grid | style::Display::InlineGrid))
                    && avail < intrinsic)
                    || s.text_indent.resolve_px(0.).is_some_and(|v| v != 0.)
            }) {
                (intrinsic_width_for(child, styles, measurer, true) - own_edges).max(0.)
            } else {
                0.
            };
            intrinsic.min(avail).max(minimum) + h_edges
        }
    };
    let size_rc = Rect {
        x: content.x,
        y: start_y,
        width: size_width,
        // Shrink-to-fit changes the available width only. A percentage
        // float height still resolves against its definite containing block.
        height: content.height,
    };
    grow_stack(|| {
        layout_block_beside_floats(
            child,
            Rect {
                height: content.height,
                ..size_rc
            },
            ctx,
            styles,
            measurer,
            None,
            BlockBasis {
                shares_flow: false,
                width: content.width,
                definite_height: content.height > 0.,
                fit_button: false,
                vertical_block: false,
            },
        )
    });
    let mb = child.dimensions.margin_box();
    // Place the margin box and slide the whole subtree from its tentative origin to the slot.
    let slot_y = match preceding_inline {
        Some((top, width)) if top <= start_y => {
            let (left, right) = floats.band(top, mb.height.max(1.));
            if left + width + mb.width <= right {
                top
            } else {
                start_y
            }
        }
        _ => start_y,
    };
    let (fx, fy) = floats.place(mb.width, mb.height, slot_y, side);
    // Move from the tentative flow origin. The margin box already
    // includes relative offsets, which must survive float placement.
    shift_in_flow_box(child, fx - size_rc.x, fy - size_rc.y, false, styles);
    fy
}

/// Placing a static float or inline block does not move the containing block of a popup
/// anchored outside it. Auto insets still follow the static position.
pub(crate) fn shift_in_flow_box(
    boxx: &mut LayoutBox,
    mut dx: f32,
    mut dy: f32,
    inside_positioned: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    let position = position_of(boxx, styles);
    if position == style::Position::Fixed
        || (position == style::Position::Absolute && !inside_positioned)
    {
        if let Some(cs) = style_of(boxx, styles) {
            if cs.left.is_some()
                || cs.right.is_some()
                || cs.left_spec.resolve_px(0.).is_some()
                || cs.right_spec.resolve_px(0.).is_some()
            {
                dx = 0.;
            }
            if cs.top.is_some()
                || cs.bottom.is_some()
                || cs.top_spec.resolve_px(0.).is_some()
                || cs.bottom_spec.resolve_px(0.).is_some()
            {
                dy = 0.;
            }
        }
    }
    if dx == 0. && dy == 0. {
        return;
    }
    boxx.dimensions.content.x += dx;
    boxx.dimensions.content.y += dy;
    let positioned = inside_positioned
        || position != style::Position::Static
        || style_of(boxx, styles).is_some_and(crate::contains_paint);
    for child in &mut boxx.children {
        shift_in_flow_box(child, dx, dy, positioned, styles);
    }
}

/// Resolve percentage dimensions for nested SVG, video poster and iframe viewports.
pub(crate) fn size_replaced_viewport(
    boxx: &mut LayoutBox,
    containing: Rect,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    if boxx.style.is_iframe || boxx.style.is_svg || boxx.style.is_video_poster {
        resolve_replaced_percentages(boxx, containing, styles);
    }
}

pub(crate) fn resolve_replaced_percentages(
    boxx: &mut LayoutBox,
    containing: Rect,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    let Some(cs) = style_of(boxx, styles) else {
        return;
    };
    let border_box = cs.box_sizing == style::BoxSizing::BorderBox;
    if let Some(pct) = cs.width_pct {
        let edges = if border_box {
            cs.padding.left + cs.padding.right + cs.border.left + cs.border.right
        } else {
            0.0
        };
        let width = (containing.width * pct + cs.width_pct_offset - edges).max(0.0);
        let rect = &mut boxx.dimensions.content;
        if boxx.style.is_video_poster && cs.height.is_none() && rect.width > 0. {
            rect.height *= width / rect.width;
        }
        rect.width = width;
    }
    if let Some(pct) = cs
        .height_pct
        .filter(|_| containing.height > 0.0 || is_out_of_flow(boxx, styles))
    {
        let edges = if border_box {
            cs.padding.top + cs.padding.bottom + cs.border.top + cs.border.bottom
        } else {
            0.0
        };
        boxx.dimensions.content.height =
            (containing.height * pct + cs.height_pct_offset - edges).max(0.0);
    }
    // An embedded document has an independent viewport. Data visualizations
    // often use width=0 with min-width:100% so the frame can shrink to its
    // container. Resolve that minimum before starting the child realm.
    let definite_height = cs.height_pct.is_some() && containing.height > 0.;
    if boxx.style.is_iframe {
        // An iframe's 300 × 150 fallback is not an intrinsic ratio. Only
        // transfer a resolved percentage through an authored ratio.
        let horizontal = cs.padding.left + cs.padding.right + cs.border.left + cs.border.right;
        let vertical = cs.padding.top + cs.padding.bottom + cs.border.top + cs.border.bottom;
        if definite_height && cs.width.is_none() && cs.width_pct.is_none() {
            if let Some(ratio) = cs.aspect_ratio.filter(|ratio| *ratio > 0.) {
                let rect = &mut boxx.dimensions.content;
                rect.width = if border_box && !cs.aspect_ratio_auto {
                    ((rect.height + vertical) * ratio - horizontal).max(0.)
                } else {
                    rect.height * ratio
                };
            }
        }
        boxx.dimensions.content.width = clamp_width(
            boxx,
            boxx.dimensions.content.width,
            containing.width,
            styles,
        );
        if cs.width_pct.is_some() && cs.height.is_none() && !definite_height {
            if let Some(height) =
                ratio_content_height(cs, boxx.dimensions.content.width, horizontal, vertical)
            {
                boxx.dimensions.content.height =
                    clamp_height(boxx, height, containing.height, styles);
            }
        }
        return;
    }
    // Transfer a resolved dimension through the intrinsic ratio only when
    // the other dimension is auto (including an indefinite percentage).
    if let Some(ratio) = boxx.style.auto_image_ratio {
        let rect = &mut boxx.dimensions.content;
        if cs.width_pct.is_some() && cs.height.is_none() && !definite_height {
            rect.height = rect.width / ratio;
        } else if cs.width_pct.is_none() && cs.width.is_none() && definite_height {
            rect.width = rect.height * ratio;
        }
    }
}

fn layout_replaced_block(
    boxx: &mut LayoutBox,
    containing: Rect,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    if matches!(boxx.content, BoxContent::Image(_)) {
        resolve_replaced_percentages(boxx, containing, styles);
    }
    // Clamp against the actual containing block before distributing auto
    // margins. An auto height follows the scaled intrinsic aspect ratio.
    if matches!(boxx.content, BoxContent::Image(_)) && !boxx.style.is_iframe {
        if let Some(cs) = style_of(boxx, styles) {
            let max_width = boxx.max_width(cs);
            let d = &mut boxx.dimensions;
            if boxx.style.svg_ratio_only
                && cs.width.is_none()
                && cs.width_pct.is_none()
                && cs.height.is_none()
                && cs.height_pct.is_none()
            {
                let width = (containing.width
                    - d.padding.left
                    - d.padding.right
                    - d.border.left
                    - d.border.right
                    - d.margin.left
                    - d.margin.right)
                    .max(0.);
                d.content.width = width;
                if let Some(ratio) = boxx.style.auto_image_ratio {
                    d.content.height = width / ratio;
                }
            }
            limit_image_size(
                &mut d.content,
                cs,
                max_width,
                boxx.style.independent_image_axes,
                containing.width,
                containing.height,
            );
        }
    }
    // Replaced blocks have a used width even when their CSS width is auto.
    resolve_block_margins(
        boxx,
        styles,
        containing.width,
        boxx.dimensions.content.width,
        true,
    );
    layout_image_box(boxx, containing);
}

/// Position a replaced (image) box within `containing`. The content size was pre-computed at
/// box-tree build time (from CSS width/height and/or the intrinsic size); here we only place the
/// content origin inside the containing block, offset by the box's own margin/border/padding.
pub(crate) fn layout_image_box(boxx: &mut LayoutBox, containing: Rect) {
    let m = boxx.dimensions.margin;
    let b = boxx.dimensions.border;
    let p = boxx.dimensions.padding;
    let x = containing.x + m.left + b.left + p.left;
    let y = containing.y + m.top + b.top + p.top;
    boxx.dimensions.content.x = x;
    boxx.dimensions.content.y = y;
    // width/height already set at build time; leave them.
}

fn atomic_inline(b: &LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) -> bool {
    matches!(b.content, BoxContent::Block | BoxContent::Inline)
        && matches!(
            display_of(b, styles),
            style::Display::InlineBlock | style::Display::InlineFlex | style::Display::InlineGrid
        )
}

/// The (right-edge x, top y) of the last line of inline content in `b`'s subtree, or `None` when
/// `b` holds no inline content. Used as the static-position origin for an absolutely-positioned box
/// that follows inline text among its siblings (CSS 2.2 §10.3.7): such a box's hypothetical in-flow
/// position is immediately after the preceding inline content, not at the container's top-left.
fn inline_end_position(
    b: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    flow: (style::WritingMode, style::Direction),
) -> Option<(f32, f32)> {
    if !b.ends_with_break
        && matches!(b.content, BoxContent::Anonymous)
        && flow.0 == style::WritingMode::HorizontalTb
    {
        if let Some((x, y)) = b.last_line_end {
            return Some((b.dimensions.content.x + x, b.dimensions.content.y + y));
        }
    }
    if matches!(b.content, BoxContent::Anonymous) && flow.0 != style::WritingMode::HorizontalTb {
        // Vertical strips are emitted in logical order. Use the last column's
        // block-start edge and its inline end, even when it is shorter.
        let last = b.children.last()?.dimensions.border_box();
        let x = if flow.0.block_reversed() {
            last.x + last.width
        } else {
            last.x
        };
        let y = if flow.0.inline_reversed(flow.1) {
            last.y
        } else {
            last.y + last.height
        };
        return Some((x, y));
    }
    if b.ends_with_break {
        let r = b.dimensions.content;
        return Some((r.x, r.y + r.height));
    }
    fn visit(
        b: &LayoutBox,
        best: &mut Option<(f32, f32)>,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    ) {
        // An atomic inline advances the line by its whole margin box. Its
        // inner formatting context may be empty or have multiple lines.
        let atomic = atomic_inline(b, styles);
        let is_inline_leaf = matches!(
            b.content,
            BoxContent::Text(_)
                | BoxContent::Image(_)
                | BoxContent::Widget(_)
                | BoxContent::Caret
                | BoxContent::Marker(_)
        );
        if is_inline_leaf || atomic {
            let r = if atomic {
                b.dimensions.margin_box()
            } else {
                b.dimensions.border_box()
            };
            let cand = (r.x + r.width, r.y);
            // Prefer the lowest line (largest y); within the same line, the furthest-right edge.
            let take = match *best {
                Some((bx, by)) => {
                    cand.1 > by + 0.01 || ((cand.1 - by).abs() <= 0.01 && cand.0 > bx)
                }
                None => true,
            };
            if take {
                *best = Some(cand);
            }
            if atomic {
                return;
            }
        }
        for c in &b.children {
            visit(c, best, styles);
        }
    }
    let mut best = None;
    visit(b, &mut best, styles);
    best
}

/// Resolve out-of-flow (absolute / fixed) children of `boxx`: size and position them against
/// their containing block, then lay out their own children.
pub(crate) fn resolve_out_of_flow(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) {
    // Avoid repeated subtree layout at each nesting level. The positioning
    // ancestor visits this wrapper once its auto height has been resolved.
    if ctx.defer_stretch && needs_final_height(boxx, styles) {
        return;
    }
    // The out-of-flow box's static position (used for the resolved value when both opposite insets
    // are `auto`) is its hypothetical in-flow origin — approximated by this parent's content-box
    // top-left. Captured before the loop so each child sees the same parent content rect.
    let mut parent_content = boxx.dimensions.content;
    // Normal flow used the scrollport before the outer dimensions were
    // restored. Static positions use those same inline and block edges.
    if let Some(cs) = style_of(boxx, styles).filter(|_| boxx.style.clips_overflow) {
        inset_scrollport(
            &mut parent_content,
            cs.scrollbar_gutters(false, boxx.style.auto_scrollbar),
        );
    }
    let is_grid_parent = matches!(
        display_of(boxx, styles),
        style::Display::Grid | style::Display::InlineGrid
    );
    // If this box is a flex container, abspos children take their static position from its
    // justify-content / align-items (resolved per child's align-self) rather than the top-left.
    let flex_parent: Option<style::ComputedStyle> = match display_of(boxx, styles) {
        style::Display::Flex | style::Display::InlineFlex => style_of(boxx, styles).cloned(),
        _ => None,
    };
    let flex_align_for =
        |child: &LayoutBox| -> Option<(bool, bool, style::JustifyContent, style::AlignSelf)> {
            let pcs = flex_parent.as_ref()?;
            let is_row = matches!(
                pcs.flex_direction,
                style::FlexDirection::Row | style::FlexDirection::RowReverse
            );
            let reverse = matches!(
                pcs.flex_direction,
                style::FlexDirection::RowReverse | style::FlexDirection::ColumnReverse
            );
            let self_align = style_of(child, styles)
                .map(|c| c.align_self)
                .unwrap_or(style::AlignSelf::Auto);
            let align = match self_align {
                style::AlignSelf::Auto => crate::flex::align_items_to_self(pcs.align_items),
                other => other,
            };
            Some((is_row, reverse, pcs.justify_content, align))
        };
    // Tracks where in-flow inline content among the siblings ended, so an abspos that follows it
    // gets the static x/y immediately after that content (e.g. `12345<span style=position:absolute>`
    // sits after "12345", not at the container origin). Reset by a real block, which starts a line.
    let mut inline_cursor: Option<(f32, f32)> = None;
    let mut anchors = None;
    let mut block_cursor = None;
    let block_flow = flex_parent.is_none()
        && !is_grid_parent
        && style_of(boxx, styles)
            .is_some_and(|cs| cs.writing_mode == style::WritingMode::HorizontalTb);
    // A split inline only has its inline-start edges on the first line.
    // A hypothetical block after an otherwise empty decorated fragment
    // still starts below the fragment's line (CSS 2.1 §9.4.2).
    let inline_wrapper = block_flow && display_of(boxx, styles) == style::Display::Inline;
    let d = boxx.dimensions;
    let start_edge = d.border.left + d.padding.left + d.margin.left;
    let decorated_start =
        inline_wrapper && (d.margin.left != 0. || d.border.left != 0. || d.padding.left != 0.);
    for i in 0..boxx.children.len() {
        // A control's inline text and caret share its DOM node for hit testing.
        // Their positions were already resolved inside the control's line box.
        let child = &boxx.children[i];
        if child.node == boxx.node
            && matches!(child.content, BoxContent::Text(_) | BoxContent::Caret)
        {
            continue;
        }
        if !block_flow
            && flex_parent.is_none()
            && !is_grid_parent
            && !is_out_of_flow(child, styles)
            && float_of(child, styles) == style::Float::None
            && matches!(child.content, BoxContent::Block | BoxContent::Anonymous)
        {
            // Static positions advance along the parent's block axis, even
            // when the positioned containing block uses another writing mode.
            let (mode, direction) = ctx.parent_flow;
            if mode != style::WritingMode::HorizontalTb {
                let rect = child.dimensions.margin_box();
                let x = if mode.block_reversed() {
                    rect.x
                } else {
                    rect.x + rect.width
                };
                let y = if mode.inline_reversed(direction) {
                    parent_content.y + parent_content.height
                } else {
                    parent_content.y
                };
                block_cursor = Some((x, y));
            }
        }
        if block_flow
            && !is_out_of_flow(child, styles)
            && float_of(child, styles) == style::Float::None
        {
            // An absolutely positioned sibling with auto insets starts
            // where the next normal-flow block would start.
            block_cursor = if matches!(child.content, BoxContent::Block | BoxContent::Anonymous) {
                let rect = child.dimensions.margin_box();
                Some((
                    parent_content.x,
                    rect.y + rect.height + collapsed_bottom(child),
                ))
            } else {
                None
            };
        }
        match position_of(&boxx.children[i], styles) {
            position @ (style::Position::Absolute | style::Position::Fixed) => {
                let fa = flex_align_for(&boxx.children[i]);
                let owns_grid_cb = is_grid_parent
                    && (position_of(boxx, styles) != style::Position::Static
                        || style_of(boxx, styles).is_some_and(crate::sizing::captures_fixed));
                let grid_cb = if position == style::Position::Absolute {
                    let grid = if owns_grid_cb {
                        boxx.grid_geometry.as_ref()
                    } else {
                        ctx.positioned_grid
                    };
                    grid.and_then(|geometry| {
                        crate::grid::abspos_grid_containing_block(
                            geometry,
                            ctx.positioned,
                            &boxx.children[i],
                            styles,
                        )
                    })
                } else {
                    None
                };
                // Fixed boxes resolve explicit insets against the viewport,
                // but auto inset pairs still use their normal-flow position.
                let cb = if style_of(child, styles).is_some_and(|s| s.fullscreen) {
                    let (width, height, _) = style::viewport_metrics();
                    Rect {
                        x: 0.,
                        y: 0.,
                        width,
                        height,
                    }
                } else if position == style::Position::Fixed {
                    ctx.fixed
                } else {
                    grid_cb.unwrap_or(ctx.positioned)
                };
                // An intervening static subgrid supplies the static position
                // even when explicit insets resolve against an outer grid.
                let static_rect = if owns_grid_cb {
                    grid_cb.unwrap_or(parent_content)
                } else {
                    parent_content
                };
                let grid_style = is_grid_parent.then(|| style_of(boxx, styles)).flatten();
                let inline_cursor = child
                    .static_after_inline
                    .and_then(|anchor| {
                        let run = boxx.children[..i]
                            .iter()
                            .rev()
                            .find(|item| matches!(item.content, BoxContent::Anonymous))?;
                        let preceding =
                            run.children.iter().find(|item| item.node == Some(anchor))?;
                        inline_end_position(preceding, styles, ctx.parent_flow)
                    })
                    .or(inline_cursor);
                let anchors = anchors.get_or_insert_with(|| anchors::Anchors::new(boxx, styles));
                let child = &mut boxx.children[i];
                layout_out_of_flow(
                    child,
                    cb,
                    static_rect,
                    // Block-level boxes start on the next line. Only an inline outer display
                    // uses the advance of the last inline leaf as its static position.
                    if block_flow
                        && style_of(child, styles).is_some_and(|s| s.static_position_block)
                    {
                        // A first child still has a static position in its
                        // in-flow parent, even when a higher ancestor positions it.
                        let mut origin =
                            block_cursor.unwrap_or((parent_content.x, parent_content.y));
                        if decorated_start && origin.1 == parent_content.y {
                            origin.1 += boxx.style.line_height.unwrap_or_else(|| {
                                measurer.line_height(
                                    boxx.style.font_size,
                                    boxx.style.font_family.as_deref(),
                                )
                            });
                        }
                        if inline_wrapper {
                            origin.0 -= start_edge;
                        }
                        Some(origin)
                    } else {
                        // An inline-level popup can be the first child of a
                        // static wrapper below its positioned ancestor. Use
                        // the wrapper's origin on axes with both insets auto.
                        inline_cursor
                            .or(block_cursor)
                            .or_else(|| block_flow.then_some((parent_content.x, parent_content.y)))
                    },
                    fa,
                    anchors,
                    ctx,
                    styles,
                    measurer,
                );
                // A static grid may have an outer positioning ancestor.
                // Keep explicit insets relative to that ancestor, but align
                // each auto-inset pair inside the grid's static rectangle.
                if let (Some(parent), Some(item)) = (grid_style, style_of(child, styles)) {
                    let bounds = child.dimensions.margin_box();
                    let dx = if item.left.is_none()
                        && item.right.is_none()
                        && item.left_spec == style::InsetValue::Auto
                        && item.right_spec == style::InsetValue::Auto
                    {
                        static_rect.x - bounds.x
                            + crate::grid::static_alignment_offset(
                                item,
                                parent,
                                true,
                                static_rect.width - bounds.width,
                                (owns_grid_cb && grid_cb.is_some()).then(|| {
                                    let start = ctx.positioned.x - static_rect.x;
                                    (start, start + ctx.positioned.width - bounds.width)
                                }),
                            )
                    } else {
                        0.
                    };
                    let dy = if item.top.is_none()
                        && item.bottom.is_none()
                        && item.top_spec == style::InsetValue::Auto
                        && item.bottom_spec == style::InsetValue::Auto
                    {
                        static_rect.y - bounds.y
                            + crate::grid::static_alignment_offset(
                                item,
                                parent,
                                false,
                                static_rect.height - bounds.height,
                                (owns_grid_cb && grid_cb.is_some()).then(|| {
                                    let start = ctx.positioned.y - static_rect.y;
                                    (start, start + ctx.positioned.height - bounds.height)
                                }),
                            )
                    } else {
                        0.
                    };
                    if dx != 0. || dy != 0. {
                        translate_layout_subtree(child, dx, dy);
                    }
                }
                anchors.add(child, styles);
            }
            // In-flow sibling (static / relative / sticky): advance the inline cursor past its
            // inline content; a real block box resets it (the next abspos would start a new line).
            _ => match &boxx.children[i].content {
                BoxContent::Block if !atomic_inline(child, styles) => inline_cursor = None,
                _ => {
                    if let Some(mut end) =
                        inline_end_position(&boxx.children[i], styles, ctx.parent_flow)
                    {
                        if inline_wrapper && boxx.children[i].ends_with_break {
                            end.0 -= start_edge;
                        }
                        inline_cursor = Some(end);
                    }
                }
            },
        }
    }
}

/// Offset of a flex item's margin box within `free` cross-axis space, for the resolved `align`.
fn flex_align_offset(align: style::AlignSelf, free: f32) -> f32 {
    match align {
        style::AlignSelf::FlexEnd => free,
        style::AlignSelf::Center => free / 2.0,
        _ => 0.0, // FlexStart / Stretch / Baseline / Auto → start
    }
}

/// Offset of a single flex item's margin box within `free` main-axis space, for `justify`. With a
/// single (abspos) box, the distributed values collapse to start/center/end.
fn flex_justify_offset(justify: style::JustifyContent, free: f32, reverse: bool) -> f32 {
    let off = match justify {
        style::JustifyContent::FlexEnd => free,
        style::JustifyContent::Center => free / 2.0,
        style::JustifyContent::SpaceAround | style::JustifyContent::SpaceEvenly => {
            free.max(0.) / 2.0
        }
        // FlexStart / SpaceBetween → start
        _ => 0.0,
    };
    if reverse {
        free - off
    } else {
        off
    }
}

/// Lay out an out-of-flow box against `cb` (its containing block rect = padding box of the
/// nearest positioned ancestor, or the viewport). Insets resolve the position; size comes from
/// explicit width/height or content.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_out_of_flow(
    boxx: &mut LayoutBox,
    cb: Rect,
    parent_content: Rect,
    // Static-position origin from preceding inline siblings `(x, y)`, when this box follows inline
    // content. Overrides `cb`/`parent_content` for the axis (or axes) whose insets are both `auto`.
    inline_static: Option<(f32, f32)>,
    // When the containing block is a flex container, its `(is_row, reverse, justify-content,
    // resolved align-self)` — the abspos box's static position is then aligned within the container
    // per those properties (CSS Flexbox §4.1 abspos static position), instead of pinned to the top
    // -left. `None` for a non-flex containing block.
    flex_align: Option<(bool, bool, style::JustifyContent, style::AlignSelf)>,
    anchors: &anchors::Anchors,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) {
    let Some(cs) = style_of(boxx, styles) else {
        return;
    };
    let layout = |target: &mut LayoutBox, style: &style::ComputedStyle| {
        layout_position_candidate(
            target,
            cb,
            parent_content,
            inline_static,
            flex_align,
            anchors,
            ctx,
            styles,
            measurer,
            style,
        );
    };
    let original = cs.position_tries.as_ref().map(|_| boxx.clone());
    layout(boxx, cs);
    if let (Some(original), Some(options)) = (original, &cs.position_tries) {
        let fits = |b: &LayoutBox| {
            let m = b.dimensions.margin_box();
            m.x >= cb.x
                && m.y >= cb.y
                && m.x + m.width <= cb.x + cb.width
                && m.y + m.height <= cb.y + cb.height
        };
        if !fits(boxx) {
            for option in options.iter() {
                let mut candidate = original.clone();
                candidate.dimensions.margin = edges_of(option.margin);
                layout(&mut candidate, option);
                if fits(&candidate) {
                    *boxx = candidate;
                    break;
                }
            }
        }
    }
    // Resolve descendants once, using the chosen box's final containing block.
    let resolve_ctx = Ctx {
        positioned: boxx.dimensions.padding_box(),
        defer_stretch: false,
        ..ctx.for_children(boxx, styles)
    };
    resolve_out_of_flow(boxx, resolve_ctx, styles, measurer);
}

#[allow(clippy::too_many_arguments)]
fn layout_position_candidate(
    boxx: &mut LayoutBox,
    cb: Rect,
    parent_content: Rect,
    inline_static: Option<(f32, f32)>,
    flex_align: Option<(bool, bool, style::JustifyContent, style::AlignSelf)>,
    anchors: &anchors::Anchors,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    cs: &style::ComputedStyle,
) {
    resolve_padding(boxx, cs, cb.width);
    let rtl_static = ctx.parent_flow == (style::WritingMode::HorizontalTb, style::Direction::Rtl)
        && flex_align.is_none()
        && inline_static.is_some();
    let mut margin = boxx.dimensions.margin;
    let border = boxx.dimensions.border;
    let padding = boxx.dimensions.padding;
    let horizontal =
        margin.left + margin.right + border.left + border.right + padding.left + padding.right;

    // Replaced content (<img>/<canvas>/<svg>/form widget) has an intrinsic size already resolved
    // at build time (CSS width/height + intrinsic dims + aspect ratio, via `image_content_size`).
    // Out-of-flow layout must preserve those dimensions: treating the box as a container would
    // size width from `intrinsic_width` (0 for a childless box) and height from children (also 0),
    // leaving the element invisible — this is why absolutely-positioned images didn't render.
    let replaced = matches!(boxx.content, BoxContent::Image(_) | BoxContent::Widget(_));
    // Percentage SVG and iframe viewports need the positioned containing block,
    // which was not known when the intrinsic fallback size was computed.
    size_replaced_viewport(boxx, cb, styles);
    let (mut replaced_w, mut replaced_h) = (
        boxx.dimensions.content.width,
        boxx.dimensions.content.height,
    );

    // Resolve insets against the containing block. Percentage (and percentage-bearing `calc()`)
    // insets can't be resolved at cascade time because their basis — the containing block's
    // extent on the relevant axis — isn't known until now, so they're carried symbolically in
    // `*_spec` and resolved here: left/right against `cb.width`, top/bottom against `cb.height`.
    // Fall back to the pre-resolved px field for any path that set only it (e.g. the `inset`
    // shorthand, which stores absolute lengths directly without a spec).
    let deferred = |name: &str| {
        let expression = cs.extra_properties.get(name)?;
        if let Some(args) = expression
            .strip_prefix("anchor(")
            .or_else(|| expression.strip_prefix("anchor-size("))
            .and_then(|s| s.strip_suffix(')'))
        {
            return anchors.inset(cs, cb, name, args);
        }
        if expression.to_ascii_lowercase().contains("ch") {
            let mut metrics = style::math::Metrics::current(cs.font_size);
            metrics.ch = Some(f64::from(ch_advance(cs, measurer)));
            let basis = if matches!(name, "left" | "right" | "width") {
                cb.width
            } else {
                cb.height
            };
            return metrics.length(expression, Some(basis));
        }
        style::eval_with_container_height(expression, cs.font_size, Some(ctx.query_height))
    };
    let inset_left = deferred("left")
        .or_else(|| cs.left_spec.resolve_px(cb.width))
        .or(cs.left);
    let inset_right = deferred("right")
        .or_else(|| cs.right_spec.resolve_px(cb.width))
        .or(cs.right);
    let inset_top = deferred("top")
        .or_else(|| cs.top_spec.resolve_px(cb.height))
        .or(cs.top);
    let inset_bottom = deferred("bottom")
        .or_else(|| cs.bottom_spec.resolve_px(cb.height))
        .or(cs.bottom);

    let specified_w = deferred("width").or_else(|| cs.resolve_width(cb.width));
    let specified_h = deferred("height").or(cs.height).or_else(|| {
        // The positioned containing block can have a definite zero height.
        cs.height_pct
            .filter(|_| cb.height > 0.0 || !ctx.defer_stretch)
            .map(|p| (cb.height * p + cs.height_pct_offset).max(0.0))
    });
    let own_h_edges = padding.left + padding.right + border.left + border.right;
    let own_v_edges = padding.top + padding.bottom + border.top + border.bottom;
    let border_box = cs.box_sizing == style::BoxSizing::BorderBox;
    let explicit_w = specified_w.map(|width| {
        if border_box {
            (width - own_h_edges).max(0.0)
        } else {
            width
        }
    });
    let explicit_h = specified_h.map(|height| {
        if border_box {
            (height - own_v_edges).max(0.0)
        } else {
            height
        }
    });

    // Positioned images and widgets use the containing padding box for
    // percentages. Intrinsic sizes (e.g. a checkbox's 13px) are fallbacks.
    if replaced && !boxx.style.is_iframe && !boxx.style.is_svg && !boxx.style.is_video_poster {
        if cs.width_pct.is_some() {
            replaced_w = explicit_w.unwrap_or(replaced_w);
        }
        if cs.height_pct.is_some() {
            replaced_h = explicit_h.unwrap_or(replaced_h);
        }
        if let Some(ratio) = boxx
            .style
            .auto_image_ratio
            .filter(|v| v.is_finite() && *v > 0.)
        {
            if explicit_w.is_some() && explicit_h.is_none() {
                replaced_h = replaced_w / ratio;
            } else if explicit_h.is_some() && explicit_w.is_none() {
                replaced_w = replaced_h * ratio;
            }
        }
    }

    if matches!(boxx.content, BoxContent::Image(_)) && !boxx.style.is_iframe {
        let mut size = Rect {
            width: replaced_w,
            height: replaced_h,
            ..Default::default()
        };
        limit_image_size(
            &mut size,
            cs,
            boxx.max_width(cs),
            boxx.style.independent_image_axes,
            cb.width,
            cb.height,
        );
        replaced_w = size.width;
        replaced_h = size.height;
    }

    // The containing block's logical start wins when opposing insets
    // overconstrain an axis, independently of the positioned child's flow.
    let (cb_mode, cb_direction) = if cs.position == style::Position::Fixed {
        ctx.fixed_flow
    } else {
        ctx.positioned_flow
    };
    let cb_vertical = cb_mode != style::WritingMode::HorizontalTb;
    // Opposing insets stretch an automatic size only for normal or
    // stretch alignment. A baseline fallback keeps its intrinsic size.
    let (align_x, align_y) = if cb_vertical {
        (&cs.align_self_css, &cs.justify_self)
    } else {
        (&cs.justify_self, &cs.align_self_css)
    };
    let fills = |value: &str| matches!(value, "" | "auto" | "normal" | "stretch");
    // Opposing definite insets give a non-replaced auto-height box
    // a definite height before percentage descendants are laid out.
    let explicit_h = explicit_h
        .or_else(|| {
            // The UA sizes a modal dialog to its contents even with both
            // viewport insets specified. A definite author height still wins.
            if replaced || cs.modal_backdrop.is_some() || !fills(align_y) {
                return None;
            }
            Some(
                (cb.height - inset_top? - inset_bottom? - margin.top - margin.bottom - own_v_edges)
                    .max(0.0),
            )
        })
        .or_else(|| {
            // With one definite inset, vertical text fits the remaining
            // inline extent before its block width is measured.
            if cs.writing_mode == style::WritingMode::HorizontalTb
                || replaced
                || inset_top.is_some() == inset_bottom.is_some()
            {
                return None;
            }
            let available = cb.height - inset_top.or(inset_bottom)?;
            let limit = crate::grid::fit_vertical_text(boxx, available, styles, measurer)?;
            let preferred = crate::intrinsic::intrinsic_line_width(
                &boxx.children,
                boxx,
                styles,
                measurer,
                0.,
                false,
            );
            (preferred > limit).then_some(limit)
        })
        .or_else(|| boxx.editor_height(measurer))
        .map(|h| clamp_height(boxx, h, cb.height, styles));

    // Content width:
    //   * explicit `width` wins;
    //   * `left` AND `right` both set with no width => stretch to fill between them;
    //   * otherwise shrink-to-fit to the box's intrinsic (max-content) width, exactly like the
    //     inline-block path. `intrinsic_width` returns the border-box width (content + padding +
    //     border), so we strip the box's own horizontal padding/border back off to get content.
    let content_width = if replaced {
        replaced_w
    } else if let Some(w) = explicit_w {
        w
    } else if cs
        .extra_properties
        .get("width")
        .is_some_and(|v| v == "stretch")
    {
        (cb.width - horizontal).max(0.)
    } else if let Some(width) = boxx
        .editor_width(measurer)
        .filter(|_| inset_left.is_none() || inset_right.is_none())
    {
        width
    } else if let (Some(height), Some(ratio)) = (explicit_h, cs.aspect_ratio) {
        if border_box && !cs.aspect_ratio_auto {
            ((height + own_v_edges) * ratio - own_h_edges).max(0.0)
        } else {
            (height * ratio).max(0.0)
        }
    } else if let (Some(l), Some(r)) = (inset_left.filter(|_| fills(align_x)), inset_right) {
        (cb.width - l - r - horizontal).max(0.0)
    } else {
        let intrinsic = intrinsic_width(boxx, styles, measurer);
        let own_edges = padding.left + padding.right + border.left + border.right;
        // Shrink-to-fit cannot shrink below min-content. For unwrapped
        // text this is the full line, even in a zero-width positioning box.
        let preferred = (intrinsic - own_edges).max(0.);
        if matches!(
            cs.white_space,
            style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
        ) {
            preferred
        } else {
            // A single specified inset consumes space on the anchored side.
            // Opposing insets use the stretch branch above.
            let inset = inset_left.or(inset_right).unwrap_or_else(|| {
                // A descendant can start before its containing grid area.
                // Available space extends from that static position to
                // the opposite edge, including a negative start inset.
                if rtl_static {
                    cb.x + cb.width - parent_content.x - parent_content.width
                } else {
                    inline_static.map_or(0., |(x, _)| x - cb.x)
                }
            });
            let available = (cb.width - horizontal - inset).max(0.);
            if preferred <= available {
                preferred
            } else {
                // A grid's minimum includes the tracks themselves, even
                // when every descendant has a zero content width.
                let minimum = if matches!(
                    cs.display,
                    style::Display::Grid | style::Display::InlineGrid
                ) {
                    intrinsic_width_for(boxx, styles, measurer, true)
                } else {
                    crate::table::cell_min_content_width(boxx, styles, measurer)
                } - own_edges;
                preferred.min(available.max(minimum))
            }
        }
    };
    // Clamp to min/max-width against the containing block.
    let content_width = clamp_width(boxx, content_width, cb.width, styles);

    // Resolve the preferred ratio before laying out percentage-height children.
    let explicit_h = explicit_h.or_else(|| {
        if replaced || explicit_w.is_none() && (inset_left.is_none() || inset_right.is_none()) {
            return None;
        }
        ratio_content_height(cs, content_width, own_h_edges, own_v_edges)
            .map(|height| clamp_height(boxx, height, cb.height, styles))
    });

    let right_start = if cb_vertical {
        cb_mode.block_reversed()
    } else {
        cb_direction == style::Direction::Rtl
    };
    let bottom_start = cb_vertical && cb_mode.inline_reversed(cb_direction);
    // Opposing insets and a width constraint can leave free space even
    // when width is auto. Resolve margins after clamping (CSS 2.2 §10.4).
    if let (Some(l), Some(r)) = (inset_left, inset_right) {
        if cs.margin_auto[1] || cs.margin_auto[3] {
            let free = cb.width
                - l
                - r
                - content_width
                - border.left
                - border.right
                - padding.left
                - padding.right;
            // Positioned auto margins can be negative. When both are
            // auto, only the inline-end margin may absorb a deficit.
            match (cs.margin_auto[3], cs.margin_auto[1]) {
                (true, true) => {
                    margin.left = if free >= 0. || cb_vertical {
                        free / 2.
                    } else if right_start {
                        free
                    } else {
                        0.
                    };
                    margin.right = free - margin.left;
                }
                (true, false) => margin.left = free - margin.right,
                (false, true) => margin.right = free - margin.left,
                _ => {}
            }
            boxx.dimensions.margin = margin;
        }
    }
    boxx.used_margins = Some([margin.top, margin.right, margin.bottom, margin.left]);

    // Tentative content origin: relative to the containing block's top-left, offset by insets.
    // The insets address the box's *margin* box edge; we then add the box's own left/top edges.
    // Margin-box width, used to align the box's static position inside a flex containing block.
    let margin_box_w = content_width + own_h_edges + margin.left + margin.right;
    let (writing_mode, direction) = ctx.parent_flow;
    let vertical_static = writing_mode != style::WritingMode::HorizontalTb && flex_align.is_none();
    let margin_left_x =
        if let Some(l) = inset_left.filter(|_| !right_start || inset_right.is_none()) {
            cb.x + l
        } else if let Some(r) = inset_right {
            cb.x + cb.width - r - margin_box_w
        } else if let Some((is_row, reverse, justify, align)) = flex_align {
            // Flex static position (horizontal axis = main for a row container, cross for a column).
            // Center and end alignment distribute negative free space too.
            let free = parent_content.width - margin_box_w;
            let off = if is_row {
                flex_justify_offset(justify, free, reverse)
            } else {
                flex_align_offset(align, free)
            };
            parent_content.x + off
        } else if writing_mode.block_reversed() {
            inline_static
                .map(|(x, _)| x)
                .unwrap_or(parent_content.x + parent_content.width)
                - margin_box_w
        } else if vertical_static {
            inline_static.map(|(x, _)| x).unwrap_or(parent_content.x)
        } else if direction == style::Direction::Rtl {
            let right = inline_static
                .map(|(x, _)| x)
                .filter(|&x| x != parent_content.x)
                .unwrap_or(parent_content.x + parent_content.width);
            right - margin_box_w
        } else {
            // Both horizontal insets auto → static position: after preceding inline content if any.
            inline_static.map(|(x, _)| x).unwrap_or(cb.x)
        };
    let border_top_y = if let Some(t) = inset_top {
        cb.y + t
    } else if let Some(b) = inset_bottom {
        cb.y + cb.height - b // adjusted after height is known below
    } else if vertical_static {
        inline_static
            .map(|(_, y)| y)
            .unwrap_or(if writing_mode.inline_reversed(direction) {
                parent_content.y + parent_content.height
            } else {
                parent_content.y
            })
    } else {
        inline_static.map(|(_, y)| y).unwrap_or(cb.y)
    };

    let x = margin_left_x + margin.left + border.left + padding.left;
    let y = border_top_y + margin.top + border.top + padding.top;
    boxx.dimensions.content = Rect {
        x,
        y,
        width: content_width,
        height: explicit_h.unwrap_or(0.0),
    };

    let outer = boxx.dimensions.content;
    let gutter = style_of(boxx, styles)
        .filter(|_| boxx.style.clips_overflow && !replaced)
        .map(|cs| cs.scrollbar_gutters(false, boxx.style.auto_scrollbar))
        .unwrap_or_default();
    inset_scrollport(&mut boxx.dimensions.content, gutter);
    // This box is itself positioned, so it's the containing block for its abs descendants.
    let child_ctx = Ctx {
        positioned: boxx.dimensions.padding_box(),
        defer_stretch: explicit_h.is_none(),
        ..ctx.for_children(boxx, styles)
    };

    let display = display_of(boxx, styles);
    let content_height = if replaced {
        // Replaced box: its height is the build-time intrinsic height, not derived from children.
        replaced_h
    } else {
        match display {
            style::Display::Flex | style::Display::InlineFlex => {
                layout_flex_with_height(boxx, child_ctx, styles, measurer, explicit_h)
            }
            style::Display::Grid | style::Display::InlineGrid => {
                // Fractional tracks share the used content height, after
                // border-box conversion and min/max constraints.
                let available = explicit_h.map(|h| clamp_height(boxx, h, cb.height, styles));
                layout_grid(
                    boxx,
                    child_ctx,
                    styles,
                    measurer,
                    GridSpace {
                        assigned_height: available,
                        containing_height: cb.height,
                        ..Default::default()
                    },
                )
            }
            // The insets and origin have already been resolved here, so do
            // not apply the normal-flow table's auto-margin adjustment.
            style::Display::Table => layout_table(boxx, child_ctx, styles, measurer, None),
            _ => {
                let any_block = boxx.children.iter().any(|c| {
                    matches!(c.content, BoxContent::Block | BoxContent::Anonymous)
                        || (matches!(c.content, BoxContent::Image(_) | BoxContent::Widget(_))
                            && image_is_block(c, styles))
                });
                if any_block {
                    layout_block_children(boxx, child_ctx, styles, measurer)
                } else if !boxx.children.is_empty() {
                    let align = text_align_of(boxx.node, styles);
                    let indent = text_indent_of(boxx, styles);
                    layout_inline_children(boxx, align, indent, child_ctx, styles, measurer, None)
                } else {
                    0.0
                }
            }
        }
    };
    if gutter != style::Edges::default() {
        boxx.dimensions.content = outer;
    }
    let content_height = content_height + gutter.top + gutter.bottom;
    // For replaced content the build-time height already honors CSS `height`; otherwise CSS
    // `height` overrides the content-derived height.
    let final_height = if replaced {
        content_height
    } else if display == style::Display::Table {
        // Table height is a minimum, including when anchored by bottom.
        explicit_h.unwrap_or(0.).max(content_height)
    } else {
        explicit_h.unwrap_or(content_height)
    };
    let final_height = clamp_height(boxx, final_height, cb.height, styles);
    boxx.dimensions.content.height = final_height;

    reanchor_nested_absolutes(
        boxx,
        child_ctx.positioned,
        child_ctx.defer_stretch,
        Ctx {
            positioned: boxx.dimensions.padding_box(),
            defer_stretch: false,
            ..child_ctx
        },
        styles,
        measurer,
    );

    // Resolve vertical auto margins once the content height is known.
    if let (Some(top), Some(bottom)) = (inset_top, inset_bottom) {
        if cs.margin_auto[0] || cs.margin_auto[2] {
            let free =
                cb.height - top - bottom - own_v_edges - final_height - margin.top - margin.bottom;
            // Only the inline-end margin absorbs a negative inline remainder.
            let above = match (cs.margin_auto[0], cs.margin_auto[2]) {
                (true, true) if cb_vertical && free < 0. => {
                    if bottom_start {
                        free
                    } else {
                        0.
                    }
                }
                (true, true) => free / 2.,
                (true, false) => free,
                _ => 0.,
            };
            margin.top += above;
            margin.bottom += free - above;
            boxx.dimensions.margin = margin;
            boxx.used_margins = Some([margin.top, margin.right, margin.bottom, margin.left]);
            shift_subtree(boxx, 0., above);
        }
    }

    // Re-anchor to the bottom edge after solving height and auto margins.
    if inset_top.is_none() || bottom_start {
        if let Some(b) = inset_bottom {
            let new_border_top = cb.y + cb.height
                - b
                - (final_height
                    + margin.top
                    + margin.bottom
                    + border.top
                    + border.bottom
                    + padding.top
                    + padding.bottom);
            let new_y = new_border_top + margin.top + border.top + padding.top;
            shift_subtree(boxx, 0.0, new_y - boxx.dimensions.content.y);
        }
    }
    // Flex static position on the vertical axis (cross for a row container, main for a column), now
    // that the height is known. Only when both vertical insets are `auto`.
    if inset_top.is_none() && inset_bottom.is_none() {
        if vertical_static && writing_mode.inline_reversed(direction) {
            shift_subtree(boxx, 0., -boxx.dimensions.margin_box().height);
        }
        if let Some((is_row, reverse, justify, align)) = flex_align {
            let margin_box_h = final_height
                + margin.top
                + margin.bottom
                + border.top
                + border.bottom
                + padding.top
                + padding.bottom;
            let free = parent_content.height - margin_box_h;
            let off = if is_row {
                flex_align_offset(align, free)
            } else {
                flex_justify_offset(justify, free, reverse)
            };
            let new_y = parent_content.y + off + margin.top + border.top + padding.top;
            shift_subtree(boxx, 0.0, new_y - boxx.dimensions.content.y);
        }
    }
    // Similarly for `right` with no `left` already handled above for x.

    // Record the CSSOM *used* inset values. For each axis, a set side resolves to the offset from
    // the containing block edge to the box's margin-box edge; when BOTH opposite sides are `auto`
    // the box sits at its static position, so the used value is measured from the static origin
    // (the parent's content-box top-left) instead of the laid-out (cb-origin) position.
    let mb = boxx.dimensions.margin_box();
    let (vert_auto, horiz_auto) = (
        (inset_top.is_none() && inset_bottom.is_none()),
        (inset_left.is_none() && inset_right.is_none()),
    );
    // Vertical: margin-box top relative to cb top (or static origin when both auto — preceding
    // inline content if any, else the parent content-box edge).
    let mb_top = if vert_auto && !vertical_static {
        inline_static.map(|(_, y)| y).unwrap_or(parent_content.y)
    } else {
        mb.y
    };
    let mb_left = if horiz_auto && !vertical_static && !rtl_static {
        inline_static.map(|(x, _)| x).unwrap_or(parent_content.x)
    } else {
        mb.x
    };
    let used_top = mb_top - cb.y;
    let used_left = mb_left - cb.x;
    let used_bottom = (cb.y + cb.height) - (mb_top + mb.height);
    let used_right = (cb.x + cb.width) - (mb_left + mb.width);
    boxx.used_insets = Some([used_top, used_right, used_bottom, used_left]);
}

/// Apply relative or sticky positioning to `boxx` and its whole subtree without affecting siblings.
pub(crate) fn apply_relative_offset(
    boxx: &mut LayoutBox,
    containing: Rect,
    ctx: &Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    definite_cb_height: bool,
) {
    let cs = match style_of(boxx, styles) {
        Some(cs) => cs,
        None => return,
    };
    apply_positioned_offset(boxx, containing, ctx, styles, definite_cb_height, cs);
}

/// A flattened inline passes its own style while moving each fragment.
pub(crate) fn apply_positioned_offset(
    boxx: &mut LayoutBox,
    containing: Rect,
    ctx: &Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    definite_cb_height: bool,
    cs: &style::ComputedStyle,
) {
    if !matches!(
        cs.position,
        style::Position::Relative | style::Position::Sticky
    ) {
        return;
    }
    // Percentage insets resolve against the containing block (width for left/right, height for
    // top/bottom); `*_spec` carries them symbolically until now. Fall back to the pre-resolved px
    // field for any path that set only it (e.g. the `inset` shorthand).
    let inset_containing = if cs.position == style::Position::Sticky {
        ctx.scrollport.unwrap_or(containing)
    } else {
        containing
    };
    let left = cs.left_spec.resolve_px(inset_containing.width).or(cs.left);
    let right = cs
        .right_spec
        .resolve_px(inset_containing.width)
        .or(cs.right);
    // For relative positioning an unresolved percentage makes the entire
    // inset auto, including any length term in calc(). A definite zero
    // height still supplies a valid percentage basis.
    let vertical = |spec: style::InsetValue, fallback| {
        if cs.position == style::Position::Relative
            && !definite_cb_height
            && matches!(
                spec,
                style::InsetValue::Percent(_)
                    | style::InsetValue::Calc { .. }
                    | style::InsetValue::Compare { .. }
            )
        {
            None
        } else {
            spec.resolve_px(inset_containing.height).or(fallback)
        }
    };
    let top = vertical(cs.top_spec, cs.top);
    let bottom = vertical(cs.bottom_spec, cs.bottom);
    let (dx, dy) = if cs.position == style::Position::Sticky {
        let margin_box = boxx.dimensions.margin_box();
        let dx = if let Some(left) = left {
            (inset_containing.x + left - margin_box.x)
                .min(containing.x + containing.width - margin_box.x - margin_box.width)
                .max(0.0)
        } else if let Some(right) = right {
            (inset_containing.x + inset_containing.width
                - right
                - (margin_box.x + margin_box.width))
                .min(0.0)
                .max(containing.x - margin_box.x)
        } else {
            0.0
        };
        let dy = if let Some(top) = top {
            // A top inset can only push the box down. The containing
            // block may still have zero height during auto sizing.
            (inset_containing.y + top - margin_box.y)
                .min(containing.y + containing.height - margin_box.y - margin_box.height)
                .max(0.0)
        } else if let Some(bottom) = bottom {
            (inset_containing.y + inset_containing.height
                - bottom
                - (margin_box.y + margin_box.height))
                .min(0.0)
                .max(containing.y - margin_box.y)
        } else {
            0.0
        };
        (dx, dy)
    } else {
        // The containing block's logical start side wins on each
        // overconstrained axis, independent of the child's direction.
        let (mode, direction) = ctx.parent_flow;
        let (block, inline) = mode.start_edges(direction);
        let offset = |near: Option<f32>, far: Option<f32>, edge| {
            let far = far.map(|v| -v);
            if block == edge || inline == edge {
                far.or(near)
            } else {
                near.or(far)
            }
            .unwrap_or_default()
        };
        (
            offset(left, right, style::EdgeSide::Right),
            offset(top, bottom, style::EdgeSide::Bottom),
        )
    };
    if dx != 0.0 || dy != 0.0 {
        shift_relative_subtree(boxx, dx, dy, styles);
    }
}

/// Fixed descendants only follow the ancestor on axes where they use
/// their static position. Explicit insets are resolved against the viewport.
fn shift_relative_subtree(
    boxx: &mut LayoutBox,
    dx: f32,
    dy: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    boxx.dimensions.content.x += dx;
    boxx.dimensions.content.y += dy;
    for child in &mut boxx.children {
        let (mut x, mut y) = (dx, dy);
        if let Some(cs) = style_of(child, styles).filter(|s| s.position == style::Position::Fixed) {
            if cs.left.is_some()
                || cs.right.is_some()
                || cs.left_spec.resolve_px(0.).is_some()
                || cs.right_spec.resolve_px(0.).is_some()
            {
                x = 0.;
            }
            if cs.top.is_some()
                || cs.bottom.is_some()
                || cs.top_spec.resolve_px(0.).is_some()
                || cs.bottom_spec.resolve_px(0.).is_some()
            {
                y = 0.;
            }
        }
        if x != 0. || y != 0. {
            shift_relative_subtree(child, x, y, styles);
        }
    }
}

/// Translate a box and all its descendants by (dx, dy).
pub(crate) fn shift_subtree(boxx: &mut LayoutBox, dx: f32, dy: f32) {
    boxx.dimensions.content.x += dx;
    boxx.dimensions.content.y += dy;
    for c in &mut boxx.children {
        shift_subtree(c, dx, dy);
    }
}

/// An anonymous block: same geometry rules as a block but with zero margins/border/padding and
/// inline-only children.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_anonymous(
    boxx: &mut LayoutBox,
    containing: Rect,
    floats: &FloatCtx,
    align: TextAlignLocal,
    text_indent: f32,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) {
    boxx.dimensions.margin = Edges::default();
    boxx.dimensions.border = Edges::default();
    boxx.dimensions.padding = Edges::default();
    boxx.dimensions.content = Rect {
        x: containing.x,
        y: containing.y,
        width: containing.width,
        height: containing.height,
    };
    let h = layout_inline_children(
        boxx,
        align,
        text_indent,
        ctx,
        styles,
        measurer,
        Some(floats),
    );
    boxx.dimensions.content.height = h;
}
