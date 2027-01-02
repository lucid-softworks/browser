//! Selector matching + the cascade.
//!
//! [`cascade`] walks a [`dom::Document`], matches a built-in user-agent stylesheet plus the
//! author `<style>` sheets and inline `style="…"` attributes against each element, resolves
//! the winning declarations by origin + specificity + source order, applies inheritance, and
//! returns a [`ComputedStyle`] per element [`dom::NodeId`].
//!
//! Supported selectors are *simple*: type/tag (`p`), class (`.x`), id (`#id`), the universal
//! selector (`*`), and grouped comma lists. A single compound like `p.note` (a tag plus one
//! class/id) is also handled. Descendant combinators (`div p`) are NOT supported.

mod absolute_color;
pub use absolute_color::serialize_absolute_color;
mod cascade;
mod color_mix;
mod colors;
mod computed_style;
mod counters;
mod cursor;
pub use cursor::serialize_cursor;
mod declaration;
mod display;
mod effects;
pub use display::display_value;
mod filters;
mod grid_lines;
mod grid_shorthand;
pub use filters::{serialize_filter, ColorMatrix};
pub use grid_lines::{resolved_subgrid, serialize_grid_template_tracks, GridPattern};
pub use grid_shorthand::{
    expand_grid, expand_lanes, serialize_grid, serialize_lanes, GRID_KEYS, LANE_KEYS,
};
mod font_face;
pub use font_face::font_face_range;
mod gradient;
pub use gradient::serialize_gradient;
mod animations;
mod lengths;
pub mod line_clamp;
pub mod math;
pub use animations::{
    discrete_animation_property, ease as animation_ease, interpolate_css, AnimationEvent,
    AnimationSample, AnimationTarget, Animations,
};
pub mod overflow;
mod parse_props;
mod position_area;
mod property;
pub use position_area::position_area;
mod queries;
pub mod registration;
mod relative_rgb;
pub mod scroll_padding;
mod selector;
mod serialize;
mod shapes;
mod values;
mod variables;

pub use cascade::*;
pub use color_mix::serialize_color_mix;
pub use colors::is_system_color_keyword;
pub use colors::named_color;
pub use colors::system_color;
pub use colors::{parse_rgba_ctx, serialize_legacy_rgb};
pub use computed_style::*;
pub use declaration::{
    canvas_font, parse_font_shorthand, parse_grid_lanes_direction, parse_place_content,
    selected_image_source, serialize_grid_areas, serialize_grid_auto_flow,
    serialize_grid_auto_tracks, FontShorthand, MAX_GRID_TRACKS,
};
pub use lengths::*;
pub use parse_props::serialize_box_shadow;
use property::computed_registration;
pub use property::property_descriptors;
pub use relative_rgb::serialize_relative_rgb;
pub use selector::*;
pub use serialize::*;
pub use shapes::{set_font_unit_resolver, shape_outside};
pub use values::*;

pub(crate) use colors::*;
pub(crate) use declaration::*;
pub(crate) use parse_props::*;
pub(crate) use queries::*;
pub(crate) use variables::*;
pub use variables::{resolve_declaration_value, set_supports_declaration};

#[cfg(test)]
mod concurrency;

#[cfg(test)]
mod tests {
    use super::*;
    use dom::NodeData;
    use std::collections::HashMap;

    fn elem(doc: &dom::Document, tag_and_pred: impl Fn(&dom::ElementData) -> bool) -> dom::NodeId {
        // Find first element matching predicate (depth-first).
        fn walk(
            doc: &dom::Document,
            id: dom::NodeId,
            pred: &dyn Fn(&dom::ElementData) -> bool,
        ) -> Option<dom::NodeId> {
            if let NodeData::Element(e) = &doc.get(id).data {
                if pred(e) {
                    return Some(id);
                }
            }
            for &c in &doc.get(id).children {
                if let Some(found) = walk(doc, c, pred) {
                    return Some(found);
                }
            }
            None
        }
        walk(doc, doc.root(), &tag_and_pred).expect("element not found")
    }

    // ------------------------------------------------------------------------------------------
    // Gradient / box-shadow / transform value parsing
    // ------------------------------------------------------------------------------------------

    fn grad(val: &str) -> Gradient {
        parse_gradient(val, (0, 0, 0), (0, 0, 0)).expect("expected a gradient")
    }

    #[test]
    fn grid_area_spans_and_invalid_numbers() {
        let mut s = ComputedStyle::default();
        apply_declaration(
            &mut s,
            "grid-area",
            "span 2 / span 3",
            &ComputedStyle::default(),
            (0, 0, 0),
            (0, 0, 0),
            None,
        );
        assert_eq!(s.grid_row.unwrap().start_span, Some(2));
        assert_eq!(s.grid_column.unwrap().start_span, Some(3));
        let before = (s.grid_row, s.grid_column);
        for bad in ["0", "span 0", "span -2", "span2", "1 / 0", "1 / span0"] {
            apply_declaration(
                &mut s,
                "grid-area",
                bad,
                &ComputedStyle::default(),
                (0, 0, 0),
                (0, 0, 0),
                None,
            );
            assert_eq!((s.grid_row, s.grid_column), before, "{bad}");
        }
    }

    #[test]
    fn double_position_gradient_stops_preserve_hard_edges() {
        let Gradient::Linear { stops, .. } =
            grad("linear-gradient(#00b952 0 95%, rgb(55, 140, 204) 95% 100%)")
        else {
            panic!("expected linear gradient")
        };
        assert_eq!(
            stops.iter().map(|s| s.pos).collect::<Vec<_>>(),
            [0., 0.95, 0.95, 1.]
        );
        assert_eq!(stops[0].color, stops[1].color);
        assert_ne!(stops[1].color, stops[2].color);
        assert_eq!(stops[2].color, stops[3].color);
    }

    #[test]
    fn linear_gradient_angle_two_stops() {
        match grad("linear-gradient(90deg, red, blue)") {
            Gradient::Linear { angle_deg, stops } => {
                assert_eq!(angle_deg, 90.0);
                assert_eq!(stops.len(), 2);
                assert!((stops[0].pos - 0.0).abs() < 1e-6);
                assert!((stops[1].pos - 1.0).abs() < 1e-6);
                assert_eq!(
                    stops[0].color,
                    Rgba {
                        r: 255,
                        g: 0,
                        b: 0,
                        a: 255
                    }
                );
                assert_eq!(
                    stops[1].color,
                    Rgba {
                        r: 0,
                        g: 0,
                        b: 255,
                        a: 255
                    }
                );
            }
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn linear_gradient_to_right_with_percent_stops() {
        match grad("linear-gradient(to right, #fff 0%, #000 100%)") {
            Gradient::Linear { angle_deg, stops } => {
                assert_eq!(angle_deg, 90.0); // to right == 90deg
                assert_eq!(stops.len(), 2);
                assert_eq!(
                    stops[0].color,
                    Rgba {
                        r: 255,
                        g: 255,
                        b: 255,
                        a: 255
                    }
                );
                assert!((stops[0].pos - 0.0).abs() < 1e-6);
                assert!((stops[1].pos - 1.0).abs() < 1e-6);
            }
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn linear_gradient_distributes_three_unpositioned_stops() {
        match grad("linear-gradient(red, green, blue)") {
            Gradient::Linear { stops, .. } => {
                assert_eq!(stops.len(), 3);
                assert!((stops[0].pos - 0.0).abs() < 1e-6);
                assert!((stops[1].pos - 0.5).abs() < 1e-6);
                assert!((stops[2].pos - 1.0).abs() < 1e-6);
            }
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn radial_gradient_parses() {
        match grad("radial-gradient(red, blue)") {
            Gradient::Radial { stops, .. } => {
                assert_eq!(stops.len(), 2);
                assert_eq!(
                    stops[0].color,
                    Rgba {
                        r: 255,
                        g: 0,
                        b: 0,
                        a: 255
                    }
                );
            }
            _ => panic!("expected radial"),
        }
    }

    #[test]
    fn repeating_linear_treated_as_linear() {
        assert!(matches!(
            grad("repeating-linear-gradient(0deg, red, blue)"),
            Gradient::Linear { .. }
        ));
    }

    #[test]
    fn box_shadow_single_with_rgba() {
        let s = parse_box_shadows("2px 4px 8px rgba(0,0,0,.5)", (0, 0, 0), (0, 0, 0), 16.);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].dx, 2.0);
        assert_eq!(s[0].dy, 4.0);
        assert_eq!(s[0].blur, 8.0);
        assert_eq!(s[0].spread, 0.0);
        assert!(!s[0].inset);
        assert_eq!(s[0].color.a, 128);
    }

    #[test]
    fn box_shadow_two_layers() {
        let s = parse_box_shadows("2px 2px 4px black, 0 0 10px red", (0, 0, 0), (0, 0, 0), 16.);
        assert_eq!(s.len(), 2);
        assert_eq!(s[1].blur, 10.0);
        assert_eq!(
            s[1].color,
            Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
    }

    #[test]
    fn box_shadow_inset_with_spread() {
        let s = parse_box_shadows("inset 1px 2px 3px 4px #000", (0, 0, 0), (0, 0, 0), 16.);
        assert_eq!(s.len(), 1);
        assert!(s[0].inset);
        assert_eq!(s[0].spread, 4.0);
    }

    #[test]
    fn transform_translate_scale_composes() {
        let (m, _) = parse_transform("translate(10px, 20px) scale(2)", 16.).expect("matrix");
        // Composed: first translate then scale (translate outermost). Apply to origin (0,0):
        // result = T * S * (0,0) = (10, 20). Apply to (1,1): T*S = scale then translate.
        // x' = a*x + c*y + e = 2*1 + 0 + 10 = 12; y' = b*x + d*y + f = 0 + 2*1 + 20 = 22.
        assert_eq!(m[0], 2.0); // a (scale x)
        assert_eq!(m[3], 2.0); // d (scale y)
        assert_eq!(m[4], 10.0); // e
        assert_eq!(m[5], 20.0); // f
    }

    #[test]
    fn adjacent_variables_keep_separate_translation_axes() {
        let doc = html::parse("<div style='--x:-50%;--y:-50%;translate:var(--x)var(--y)'></div>");
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&div].translate, Some([0., 0., -0.5, -0.5]));
    }

    #[test]
    fn translation_uses_the_elements_computed_font_size() {
        let doc = html::parse(
            "<div style='font-size:15px'><span style='transform:translateX(-3em)'></span></div>",
        );
        let map = cascade(&doc, &[]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].transform.unwrap()[4], -45.);
    }

    #[test]
    fn planar_translate3d_preserves_pixel_and_percentage_offsets() {
        for depth in ["0", "0px"] {
            let value = format!("translate3d(159px, 50%, {depth})");
            assert_eq!(
                parse_transform(&value, 16.),
                parse_transform("translate(159px, 50%)", 16.)
            );
        }
    }

    #[test]
    fn transform_percentages_follow_the_composed_axes() {
        let (m, pct) = parse_transform(
            "translateX(10px) matrix(0,2,-3,0,0,0) translate(50%,25%) translateY(-50%)",
            16.,
        )
        .unwrap();
        assert_eq!(m[4..], [10., 0.]);
        assert_eq!(pct, [0., 1., 0.75, 0.]);
    }

    #[test]
    fn transform_rotate_90_matrix() {
        let (m, _) = parse_transform("rotate(90deg)", 16.).expect("matrix");
        // rotate(90deg): cos=0, sin=1 → [0, 1, -1, 0, 0, 0].
        assert!((m[0] - 0.0).abs() < 1e-5, "a={}", m[0]);
        assert!((m[1] - 1.0).abs() < 1e-5, "b={}", m[1]);
        assert!((m[2] - (-1.0)).abs() < 1e-5, "c={}", m[2]);
        assert!((m[3] - 0.0).abs() < 1e-5, "d={}", m[3]);
    }

    #[test]
    fn transform_matrix_passthrough() {
        let (m, _) = parse_transform("matrix(1,2,3,4,5,6)", 16.).expect("matrix");
        assert_eq!(m, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn transform_origin_keyword_order() {
        let origin = parse_transform_origin("-48px 2em", 12.);
        assert_eq!(origin.offset, (-48., 24.));
        assert_eq!(origin.fraction, (0., 0.));
        let parse_transform_origin = |s: &str| parse_transform_origin(s, 16.).fraction;
        assert_eq!(parse_transform_origin("top center"), (0.5, 0.0));
        assert_eq!(parse_transform_origin("bottom center"), (0.5, 1.0));
        assert_eq!(parse_transform_origin("center left"), (0.0, 0.5));
        assert_eq!(parse_transform_origin("center right"), (1.0, 0.5));
        assert_eq!(parse_transform_origin("top left"), (0.0, 0.0));
        assert_eq!(parse_transform_origin("left top"), (0.0, 0.0));
        assert_eq!(parse_transform_origin("bottom right"), (1.0, 1.0));
        assert_eq!(parse_transform_origin("center"), (0.5, 0.5));
        assert_eq!(parse_transform_origin("50% 50%"), (0.5, 0.5));
    }

    #[test]
    fn gradient_applied_via_cascade_background() {
        let doc = html::parse(
            r#"<html><body><div style="background: linear-gradient(to right, red, blue)">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        assert!(map[&div].background_gradient.is_some());
        // Solid background-color must remain unset when a gradient is used.
        assert!(map[&div].background_color.is_none());
    }

    #[test]
    fn inline_writing_mode_uses_the_nearest_box_parent() {
        let doc = html::parse(
            r#"<div style="writing-mode:vertical-lr"><span style="display:contents;writing-mode:horizontal-tb"><b>atomic</b><i style="writing-mode:vertical-lr">inline</i></span></div>"#,
        );
        let map = cascade(&doc, &[]);
        let bold = elem(&doc, |e| e.tag == "b");
        let italic = elem(&doc, |e| e.tag == "i");
        assert_eq!(map[&bold].get_property("display"), "inline-block");
        assert_eq!(map[&italic].get_property("display"), "inline");
    }

    #[test]
    fn author_button_borders_replace_the_native_bezel() {
        for (declarations, expected) in [
            ("color:blue", 3.),
            ("border:2px solid", 0.),
            ("background:transparent", 0.),
            ("border:2px solid;border-radius:8px", 8.),
        ] {
            let doc = html::parse(&format!(r#"<button style="{declarations}">ok</button>"#));
            let map = cascade(&doc, &[]);
            let button = elem(&doc, |e| e.tag == "button");
            assert_eq!(map[&button].border_radius, expected, "{declarations}");
        }
    }

    #[test]
    fn logical_margin_pairs_follow_vertical_writing_mode_and_direction() {
        let doc = html::parse(
            r#"<div style="writing-mode:vertical-rl;direction:rtl;margin-block:3px 5px;margin-inline:7px auto"></div>"#,
        );
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        let style = &map[&div];
        assert_eq!((style.margin.right, style.margin.left), (3., 5.));
        assert_eq!(style.margin.bottom, 7.);
        assert_eq!(style.margin_auto, [true, false, false, false]);
    }

    #[test]
    fn logical_margin_padding_longhands_map_to_physical_sides() {
        // margin-block-start/-end and margin-inline-start/-end (and the padding equivalents) map to
        // physical top/bottom/left/right under the engine's LTR horizontal-tb assumption. A negative
        // value is honored (used by overflow baseline tests that push content out of a scroll box).
        let doc = html::parse(
            r#"<html><body><div style="margin-block-start:-200px;margin-block-end:5px;margin-inline-start:7px;margin-inline-end:9px;padding-block-start:11px;padding-inline-end:13px">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        let s = &map[&div];
        assert_eq!(s.margin.top, -200.0);
        assert_eq!(s.margin.bottom, 5.0);
        assert_eq!(s.margin.left, 7.0);
        assert_eq!(s.margin.right, 9.0);
        assert_eq!(s.padding.top, 11.0);
        assert_eq!(s.padding.right, 13.0);
    }

    #[test]
    fn prefixed_text_orientation_inherits_and_cascades_with_unprefixed_values() {
        let doc = html::parse(
            r#"<div style="-webkit-text-orientation:sideways">
           <span></span>
           <b style="-webkit-text-orientation:upright;text-orientation:mixed"></b>
        </div>"#,
        );
        let map = cascade(&doc, &[]);
        let span = &map[&elem(&doc, |e| e.tag == "span")];
        assert_eq!(span.get_property("text-orientation"), "sideways");
        let b = &map[&elem(&doc, |e| e.tag == "b")];
        assert_eq!(b.get_property("-webkit-text-orientation"), "mixed");
    }

    #[test]
    fn writing_modes_inherit_reset_and_validate_digit_counts() {
        let doc = html::parse(
            r#"<div style="writing-mode:vertical-rl;text-orientation:sideways-right;text-combine-upright:digits calc(1 + 2)">
           <span style="writing-mode:initial;text-combine-upright:digits 5"></span>
           <b style="writing-mode:horizontal-tb;writing-mode:inherit;text-orientation:initial;text-combine-upright:digits"></b>
        </div>"#,
        );
        let map = cascade(&doc, &[]);
        let span = &map[&elem(&doc, |e| e.tag == "span")];
        assert_eq!(span.display, Display::InlineBlock);
        assert_eq!(span.get_property("writing-mode"), "horizontal-tb");
        assert_eq!(span.get_property("text-orientation"), "sideways");
        assert_eq!(span.get_property("text-combine-upright"), "digits 3");
        let b = &map[&elem(&doc, |e| e.tag == "b")];
        assert_eq!(b.get_property("writing-mode"), "vertical-rl");
        assert_eq!(b.get_property("text-orientation"), "mixed");
        assert_eq!(b.get_property("text-combine-upright"), "digits 2");
    }

    #[test]
    fn logical_margin_pairs_use_final_axes_and_direction() {
        let doc = html::parse(
            r#"<div style="margin-inline: 1px 2px; margin-block: 3px 4px; direction:rtl; writing-mode:vertical-rl"><p>x</p></div>"#,
        );
        let styles = cascade(&doc, &[]);
        let m = styles[&elem(&doc, |e| e.tag == "div")].margin;
        assert_eq!((m.top, m.right, m.bottom, m.left), (2., 3., 1., 4.));
        let p = &styles[&elem(&doc, |e| e.tag == "p")];
        assert_eq!((p.margin.left, p.margin.right), (p.font_size, p.font_size));
        assert_eq!((p.margin.top, p.margin.bottom), (0., 0.));
    }

    #[test]
    fn logical_border_edges_follow_writing_mode_and_direction() {
        let doc = html::parse(
            r#"<div style="direction:rtl;border-block-end:solid 1px red;border-inline-start:2px solid green"></div>
            <section style="writing-mode:vertical-rl;border-block-end:3px solid blue"></section>"#,
        );
        let styles = cascade(&doc, &[]);
        let div = &styles[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(div.border.bottom, 1.);
        assert_eq!(div.border.right, 2.);
        assert_eq!(styles[&elem(&doc, |e| e.tag == "section")].border.left, 3.);
    }

    #[test]
    fn logical_padding_preserves_math_arguments() {
        let doc = html::parse(
            r#"<div style="font-size:20px;padding-block:clamp(48px, 56px, 80px);padding-inline:calc(1em + 4px) 8px;padding-block:10px invalid;padding-inline:1px 2px 3px"></div>"#,
        );
        let map = cascade(&doc, &[]);
        let p = map[&elem(&doc, |e| e.tag == "div")].padding;
        assert_eq!((p.top, p.bottom, p.left, p.right), (56., 56., 24., 8.));
    }

    #[test]
    fn logical_size_longhands_map_to_physical_width_height() {
        // inline-size/block-size (and their min/max) resolve to physical width/height under the
        // engine's LTR horizontal-tb assumption — incl. percentages routed through the width arm.
        let doc = html::parse(
            r#"<html><body><div style="inline-size:300px;block-size:80px;min-block-size:20px;max-inline-size:50%">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let s = &map[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(s.width, Some(300.0));
        assert_eq!(s.height, Some(80.0));
        assert!(s.min_height.is_some(), "min-block-size → min-height");
        assert!(s.max_width.is_some(), "max-inline-size → max-width");
    }

    #[test]
    fn rem_resolves_against_root_font_size() {
        // html{font-size:62.5%} → root font-size = 10px, so a child's 1.6rem = 16px (not 25.6).
        let doc = html::parse(
            r#"<html style="font-size:62.5%"><body><div style="font-size:1.6rem">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        assert!(
            (map[&div].font_size - 16.0).abs() < 0.5,
            "1.6rem against a 10px root should be 16px, got {}",
            map[&div].font_size
        );
    }

    #[test]
    fn light_dark_feature_query_preserves_dynamic_theme_variables() {
        let doc = html::parse(
            "<html><head><meta name=color-scheme content=dark></head><body></body></html>",
        );
        let sheet = css::parse(
            ":root{color-scheme:light dark;--bg:light-dark(white,#333);--fg:light-dark(black,#eee)}
            :root:has(>head>meta[content=dark]){color-scheme:dark}
            @supports not (color:light-dark(#000,#fff)){:root{--bg:white;--fg:black}}
            body{color:var(--fg);background-color:var(--bg)}",
        );
        let styles = cascade(&doc, &[sheet]);
        let body = &styles[&elem(&doc, |e| e.tag == "body")];
        assert_eq!(body.background_color, Some((51, 51, 51)));
        assert_eq!(body.color, (238, 238, 238));
    }

    #[test]
    fn light_dark_background_uses_the_cascaded_scheme() {
        let doc = html::parse("<div><p></p><span></span><i></i></div>");
        let sheet = css::parse(
            "div { background: light-dark(#eee, #222); color-scheme:dark }
             p { background-color: LIGHT-DARK(red, rgba(1,2,3,0.5)) }
             span { color-scheme:light !important; background:light-dark(#eee,#222); color-scheme:dark }
             i { background:blue; background:light-dark(bogus,red); background:light-dark(red,green,blue) }",
        );
        let map = cascade(&doc, &[sheet]);
        let style = |tag: &str| &map[&elem(&doc, |e| e.tag == tag)];
        assert_eq!(style("div").background_color, Some((34, 34, 34)));
        assert_eq!(style("p").background_color, Some((1, 2, 3)));
        assert_eq!(style("p").background_alpha, 128);
        assert_eq!(style("span").background_color, Some((238, 238, 238)));
        assert_eq!(style("i").background_color, Some((0, 0, 255)));
    }

    #[test]
    fn background_inherit_copies_the_parent_layer_instead_of_text_color() {
        let doc = html::parse("<div><p></p><span></span></div><section><i></i></section>");
        let sheet = css::parse(
            "div { color:red; background:rgba(1,2,3,0.5) url(tile.png) no-repeat center / cover }
             p { background:inherit }
             span { background:url(local.png); background-color:INHERIT }
             section { color:blue }
             i { background:red; background-color:inherit }",
        );
        let map = cascade(&doc, &[sheet]);
        let style = |tag: &str| &map[&elem(&doc, |e| e.tag == tag)];
        for tag in ["span", "p"] {
            assert_eq!(style(tag).background_color, Some((1, 2, 3)));
            assert_eq!(style(tag).background_alpha, 128);
        }
        assert_eq!(style("p").background_image_url.as_deref(), Some("tile.png"));
        assert_eq!(style("p").background_repeat, BgRepeat::NoRepeat);
        assert_eq!(style("p").background_size, BgSize::Cover);
        assert_eq!(
            style("span").background_image_url.as_deref(),
            Some("local.png")
        );
        assert_eq!(style("i").background_color, None);
    }

    #[test]
    fn size_inheritance_keeps_percentages_and_ignores_negative_limits() {
        let doc = html::parse("<div><p></p></div>");
        let sheet = css::parse(
            "div {width:50%;height:40px;max-height:30px;max-height:-1px}
            p {width:inherit;height:inherit;max-height:inherit;max-width:-1em}",
        );
        let map = cascade(&doc, &[sheet]);
        let child = &map[&elem(&doc, |e| e.tag == "p")];
        assert_eq!(child.resolve_width(300.), Some(150.));
        assert_eq!(child.height, Some(40.));
        assert_eq!(child.max_height, Some(SizeConstraint::Px(30.)));
        assert_eq!(child.max_width, None);
    }

    #[test]
    fn background_image_longhands_inherit_independently() {
        let doc = html::parse("<div><p></p></div>");
        let sheet = css::parse(
            "div { background: url(tile.png) no-repeat 21px 30px }
             p { background: red; background-image:inherit; background-repeat:inherit;
                 background-position:inherit; background-image:url(other.png) repeat }",
        );
        let map = cascade(&doc, &[sheet]);
        let child = &map[&elem(&doc, |e| e.tag == "p")];
        assert_eq!(child.background_image_url.as_deref(), Some("tile.png"));
        assert_eq!(child.background_repeat, BgRepeat::NoRepeat);
        assert_eq!(child.background_position, (BgLen::Px(21.), BgLen::Px(30.)));
        assert_eq!(child.background_color, Some((255, 0, 0)));
    }

    #[test]
    fn background_shorthand_resets_only_after_successful_parse() {
        let doc = html::parse("<button>Menu</button><div></div><p></p><span></span><i></i>");
        let sheet = css::parse(
            "button { background: 0 0 }
            div, p, span, i { background-color: red }
            div { background: center no-repeat }
            p { background: 0 0 invalid; background: left right; background: blue green; background: 0 0 / -1px; background: red, blue }
            span { background: url(icon.png) 0 0/cover no-repeat repeat, #00ff0080 }
            i { background: transparent }",
        );
        let map = cascade(&doc, &[sheet]);
        let style = |tag: &str| &map[&elem(&doc, |e| e.tag == tag)];
        for tag in ["button", "div", "i"] {
            assert_eq!(style(tag).background_color, None);
            assert_eq!(style(tag).background_alpha, 0);
        }
        assert_eq!(style("p").background_color, Some((255, 0, 0)));
        assert_eq!(style("span").background_color, Some((0, 255, 0)));
        assert_eq!(style("span").background_alpha, 128);
        assert_eq!(style("span").background_repeat, BgRepeat::RepeatY);
        assert_eq!(
            style("span").background_image_url.as_deref(),
            Some("icon.png")
        );
    }

    #[test]
    fn background_url_can_touch_position_or_repeat() {
        for suffix in ["100% 0 no-repeat", "no-repeat 100% 0"] {
            let doc = html::parse(&format!(
                r#"<div style="background:url(bg.png){suffix}"></div>"#
            ));
            let map = cascade(&doc, &[]);
            let cs = &map[&elem(&doc, |e| e.tag == "div")];
            assert_eq!(cs.background_image_url.as_deref(), Some("bg.png"));
            assert_eq!(cs.background_repeat, BgRepeat::NoRepeat);
            assert_eq!(cs.background_position.0, BgLen::Pct(1.0));
        }
    }

    #[test]
    fn background_shorthand_with_image_url() {
        let doc = html::parse(
            r#"<html><body><div style="background: url(bg.png) no-repeat center / cover">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        let cs = &map[&div];
        assert_eq!(cs.background_image_url.as_deref(), Some("bg.png"));
        assert_eq!(cs.background_repeat, BgRepeat::NoRepeat);
        assert_eq!(cs.background_size, BgSize::Cover);
        assert_eq!(cs.background_position, (BgLen::Pct(0.5), BgLen::Pct(0.5)));
    }

    #[test]
    fn object_and_background_positions_resolve_edge_offsets() {
        use BgLen::{Calc, Pct, Px};
        for (text, position) in [
            ("top right", (Pct(1.), Pct(0.))),
            ("bottom 1px right 2px", (Calc(1., -2.), Calc(1., -1.))),
            ("top 3px center", (Pct(0.5), Px(3.))),
            ("center right 25%", (Pct(0.75), Pct(0.5))),
            ("left 10% bottom 20%", (Pct(0.1), Pct(0.8))),
        ] {
            let doc = html::parse("<div><img><span></span></div>");
            let sheet = css::parse(&format!("div {{ object-position:{text}; background-position:{text} }} img {{object-position:inherit}}"));
            let styles = cascade(&doc, &[sheet]);
            let get = |tag: &str| &styles[&elem(&doc, |e| e.tag == tag)];
            assert_eq!(get("div").background_position, position);
            assert_eq!(get("img").object_position(), Some(position));
            assert_eq!(get("span").object_position(), None);
        }
    }

    #[test]
    fn background_longhand_image_props() {
        let doc = html::parse(
            r#"<html><body><div style="background-image: url('a.svg'); background-repeat: repeat-x; background-position: right top">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let cs = &map[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(cs.background_image_url.as_deref(), Some("a.svg"));
        assert_eq!(cs.background_repeat, BgRepeat::RepeatX);
        assert_eq!(cs.background_position, (BgLen::Pct(1.0), BgLen::Pct(0.0)));
    }

    #[test]
    fn box_shadow_and_transform_via_cascade() {
        let doc = html::parse(
            r#"<html><body><div style="box-shadow: 2px 4px 8px black; transform: translate(10px,20px) scale(2); transform-origin: top left">x</div></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&div].box_shadows.len(), 1);
        assert_eq!(map[&div].transform, Some([2.0, 0.0, 0.0, 2.0, 10.0, 20.0]));
        assert_eq!(map[&div].transform_origin.fraction, (0.0, 0.0));
    }

    #[test]
    fn filtered_sibling_positions_and_live_form_states() {
        let doc = html::parse(
            r#"<div dir="rtl"><b class="pick"></b><em></em><input class="pick" type="number" min="2" max="10" value="1"><input required placeholder="name"></div>"#,
        );
        let inputs = query_descendants(&doc, doc.root(), "input", None).unwrap();
        for selector in [
            ":nth-child(2 of .pick)",
            ":nth-last-child(1 of b, .pick)",
            ":dir(rtl)",
            ":out-of-range",
            ":invalid",
            ":read-write",
        ] {
            assert_eq!(
                element_matches(&doc, inputs[0], selector),
                Some(true),
                "{selector}"
            );
        }
        for selector in [":valid", ":in-range", ":placeholder-shown", ":read-only"] {
            assert_eq!(
                element_matches(&doc, inputs[0], selector),
                Some(false),
                "{selector}"
            );
        }
        assert_eq!(
            element_matches(&doc, inputs[1], ":invalid:placeholder-shown"),
            Some(true)
        );
    }

    #[test]
    fn layer_precedence_scope_and_computed_arguments() {
        let doc = html::parse(
            r#"<main><section><div id="target" data-width="14"></div></section></main>"#,
        );
        let id = elem(&doc, |e| e.id() == Some("target"));
        for (source,width) in [
            ("@layer first,second; @layer second{div{width:32px}} @layer first{#target{width:76px}}",32.),
            ("@layer first,second; @layer second{#target{width:32px!important}} @layer first{div{width:76px!important}}",76.),
            ("@layer a{div{width:33px}} @layer b{div{width:44px;width:revert-layer}}",33.),
            ("@scope (section){:scope > div{width:42px}} @scope (main){:scope div{width:79px}}",42.),
            ("@scope (aside){div{width:12px}} div{width:attr(data-width px, 3px)}",14.),
            ("@function --triple(--x <length>) returns <length> {result:calc(var(--x) * 3)} div{width:--triple(7px)}",21.),
            ("section{--measure:12px} div{--measure:inherit;width:env(unknown,var(--measure))}",12.),
            ("main{container:outer / size;width:400px} section{container:inner / size;width:100px} @container outer (width > 300px){div{width:23px}} @container missing (width > 1px){div{width:74px}}",23.),
            ("section{container:inner / size;width:120px;font-size:12px;--state:on} @container (width = 10em) and style(--state:on){div{width:18px}} @container style(--state:off){div{width:43px}}",18.),
            ("section{width:120px;height:48px;container-type:size} @container (width < 140px){div{width:50cqmin}}",24.),
            ("div{width:calc(sibling-count() * 32px * sin(30deg))}",16.),
        ] {
            let styles=cascade(&doc,&[css::parse(source)]);
            assert_eq!(styles[&id].width,Some(width),"{source}");
        }
    }

    #[test]
    fn cascade_runs_on_empty_inputs() {
        let doc = dom::Document::new();
        let map = cascade(&doc, &[]);
        assert!(map.is_empty());
    }

    #[test]
    fn namespace_type_selector_matches_only_svg() {
        // With a default (xhtml) @namespace and a `svg` prefix, `svg|*` matches the SVG element but
        // not the HTML one; an unprefixed selector is constrained to the default (xhtml) namespace.
        let doc = html::parse("<html><body><div class=x></div><svg class=x></svg></body></html>");
        let sheet = css::parse(
            "@namespace url(http://www.w3.org/1999/xhtml); \
             @namespace svg url(http://www.w3.org/2000/svg); \
             svg|*.x { color: rgb(1, 2, 3); } \
             .x { background-color: rgb(4, 5, 6); }",
        );
        let map = cascade(&doc, std::slice::from_ref(&sheet));
        let svg = elem(&doc, |e| e.tag == "svg");
        let div = elem(&doc, |e| e.tag == "div");
        // svg|*.x matched the SVG element (color set), not the HTML div.
        assert_eq!(map[&svg].color, (1, 2, 3));
        assert_ne!(map[&div].color, (1, 2, 3));
        // The unprefixed `.x` is constrained to the default xhtml namespace -> matches the HTML div,
        // not the SVG element.
        assert_eq!(map[&div].background_color, Some((4, 5, 6)));
        assert_eq!(map[&svg].background_color, None);
    }

    #[test]
    fn unchanged_registered_values_share_the_inherited_map() {
        let doc = html::parse("<body><section><div><span></span></div></section><p></p></body>");
        let sheet = css::parse(
            r#"
            @property --size { syntax: "<length>"; inherits: false; initial-value: 7px; }
            @property --local { syntax: "*"; inherits: false; }
            body { --theme: sky; }
            section { --size: 9px; --local: token; }
            p { --theme: sky; --size: 7px; }
        "#,
        );
        let map = cascade(&doc, &[sheet]);
        let props = |tag: &str| &map[&elem(&doc, |e| e.tag == tag)].custom_props;
        assert_eq!(props("section")["--size"], "9px");
        assert_eq!(props("section")["--local"], "token");
        assert_eq!(props("div")["--size"], "7px");
        assert!(!props("div").contains_key("--local"));
        assert_eq!(props("span")["--theme"], "sky");
        assert!(std::sync::Arc::ptr_eq(props("div"), props("span")));
        assert!(std::sync::Arc::ptr_eq(props("body"), props("p")));
    }

    #[test]
    fn registered_property_seeds_initial_value() {
        let doc = html::parse("<html><body><div id=t></div></body></html>");
        let sheet = css::parse(
            "@property --reg { syntax: \"<length>\"; inherits: false; initial-value: 7px; }",
        );
        let map = cascade(&doc, std::slice::from_ref(&sheet));
        let div = elem(&doc, |e| {
            e.attrs.get("id").map(|s| s == "t").unwrap_or(false)
        });
        // The registered property's initial value is present in the element's custom-prop env even
        // though it was never explicitly set.
        assert_eq!(
            map[&div].custom_props.get("--reg").map(String::as_str),
            Some("7px")
        );
    }

    #[test]
    fn ua_defaults_make_h1_big_and_bold() {
        let doc = html::parse("<html><body><h1>Hi</h1></body></html>");
        let map = cascade(&doc, &[]);
        let h1 = elem(&doc, |e| e.tag == "h1");
        let s = &map[&h1];
        assert_eq!(s.font_size, 32.0);
        assert!(s.is_bold());
        assert!(s.display_block);
    }

    #[test]
    fn ua_default_p_margin_is_one_em() {
        // The UA sheet gives <p> `margin: 1em 0`; with the default 16px font that's 16px top/bottom.
        let doc = html::parse("<html><body><p>x</p></body></html>");
        let map = cascade(&doc, &[]);
        let p = elem(&doc, |e| e.tag == "p");
        let s = &map[&p];
        assert_eq!(s.margin.top, 16.0, "p margin-top should be 1em = 16px");
        assert_eq!(s.margin.bottom, 16.0);
        assert_eq!(s.margin.left, 0.0);
        // getComputedStyle string form.
        assert_eq!(s.get_property("margin-top"), "16px");
    }

    #[test]
    fn ua_heading_sizes_follow_the_parent_font_size() {
        for size in [16., 20.] {
            let doc = html::parse(&format!(
                "<div style='font-size:{size}px'><h1>A</h1><h2>B</h2><h3>C</h3><h4>D</h4><h5>E</h5><h6>F</h6></div>"
            ));
            let map = cascade(&doc, &[]);
            for (level, scale) in [2., 1.5, 1.17, 1., 0.83, 0.67].into_iter().enumerate() {
                let tag = format!("h{}", level + 1);
                let id = elem(&doc, |e| e.tag == tag);
                assert!(
                    (map[&id].font_size - size * scale).abs() < 0.01,
                    "{tag} at {size}px"
                );
            }
        }
    }

    #[test]
    fn ua_em_margin_scales_with_heading_font_size() {
        // h1 has font-size 32px and `margin: 0.67em 0` → 0.67 * 32 ≈ 21.44px (resolved against the
        // element's OWN font size, not the 16px default).
        let doc = html::parse("<html><body><h1>Hi</h1></body></html>");
        let map = cascade(&doc, &[]);
        let h1 = elem(&doc, |e| e.tag == "h1");
        let mt = map[&h1].margin.top;
        assert!(
            (mt - 0.67 * 32.0).abs() < 0.01,
            "h1 margin-top {mt} should be 0.67em of 32px"
        );
    }

    #[test]
    fn nested_lists_drop_default_vertical_margins_but_keep_author_spacing() {
        for outer in ["ul", "ol", "menu"] {
            for inner in ["ul", "ol"] {
                let markup = format!(
                    "<{outer}><li><div><{inner} id='tags'><li>Tag</li></{inner}></div></li></{outer}>"
                );
                let tags = cs_of(
                    &markup,
                    "li #tags { display: inline-block; margin-right: .25em }",
                    |e| e.attrs.contains_key("id"),
                );
                assert_eq!(
                    (tags.margin.top, tags.margin.bottom),
                    (0., 0.),
                    "{outer} {inner}"
                );
                assert_eq!(tags.margin.right, 4.);
                assert_eq!(tags.padding.left, 40.);
                let custom = cs_of(&markup, "#tags { margin-block: 3px 7px }", |e| {
                    e.attrs.contains_key("id")
                });
                assert_eq!((custom.margin.top, custom.margin.bottom), (3., 7.));
            }
        }
        for tag in ["ul", "ol"] {
            let top = cs_of(&format!("<{tag}><li>Item</li></{tag}>"), "", |e| {
                e.tag == tag
            });
            assert_eq!((top.margin.top, top.margin.bottom), (16., 16.));
        }
    }

    #[test]
    fn ua_ul_padding_and_list_style_and_pre_white_space() {
        let doc = html::parse(
            "<html><body><ul><li>a</li></ul><ol><li>b</li></ol><pre>code</pre></body></html>",
        );
        let map = cascade(&doc, &[]);
        let ul = elem(&doc, |e| e.tag == "ul");
        assert_eq!(map[&ul].padding.left, 40.0, "ul padding-left 40px");
        assert_eq!(map[&ul].list_style_type, ListStyleType::Disc);
        let ol = elem(&doc, |e| e.tag == "ol");
        assert_eq!(map[&ol].list_style_type, ListStyleType::Decimal);
        let pre = elem(&doc, |e| e.tag == "pre");
        assert_eq!(map[&pre].white_space, WhiteSpace::Pre);
        assert_eq!(map[&pre].get_property("white-space"), "pre");
    }

    #[test]
    fn ua_hr_has_height_and_background() {
        let doc = html::parse("<html><body><hr></body></html>");
        let map = cascade(&doc, &[]);
        let hr = elem(&doc, |e| e.tag == "hr");
        let s = &map[&hr];
        assert_eq!(
            s.height,
            Some(1.0),
            "hr should have a 1px height so it paints"
        );
        assert!(
            s.background_color.is_some(),
            "hr should have a visible background fill"
        );
    }

    #[test]
    fn language_pragma_and_transport_are_fallbacks_only() {
        let mut doc = html::parse(
            "<meta http-equiv='Content-Language' content='fr'><p lang='ES'></p><div></div>",
        );
        doc.content_language = Some("en".into());
        let p = elem_nth(&doc, 0, |e| e.tag == "p");
        let div = elem_nth(&doc, 0, |e| e.tag == "div");
        assert_eq!(element_matches(&doc, p, "[lang|=es]:lang(es)"), Some(true));
        assert_eq!(element_matches(&doc, p, "[lang=es s]"), Some(false));
        assert_eq!(element_matches(&doc, div, ":lang(fr)"), Some(true));
        let mut doc = html::parse("<p></p>");
        doc.content_language = Some("en-US".into());
        let p = elem_nth(&doc, 0, |e| e.tag == "p");
        assert_eq!(element_matches(&doc, p, ":lang(en)"), Some(true));
    }

    #[test]
    fn lang_pseudo_class_matches_inherited_language() {
        // `:lang(zh)` and `:lang(zh-CN)` both match an element whose inherited lang is `zh-CN`;
        // `:lang(tr)` does not.
        let sheet = css::parse(
            ":lang(zh) { color: #010101 }
             :lang(zh-CN) { background-color: #020202 }
             :lang(tr) { font-size: 99px }",
        );
        let doc =
            html::parse(r#"<html><body><div lang="zh-CN"><span>x</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let span = elem(&doc, |e| e.tag == "span");
        // Inherited lang from the ancestor div: :lang(zh) and :lang(zh-CN) match (color/bg set),
        // :lang(tr) does not (font-size stays the inherited default, not 99px).
        assert_eq!(
            map[&span].color,
            (1, 1, 1),
            "span :lang(zh) should set color"
        );
        assert_eq!(
            map[&span].background_color,
            Some((2, 2, 2)),
            "span :lang(zh-CN) should set bg"
        );
        assert!(
            (map[&span].font_size - 99.0).abs() > 0.5,
            ":lang(tr) must not match"
        );
    }

    #[test]
    fn word_spacing_inherits_resolved_absolute_and_relative_lengths() {
        for unit in ["6pc", "1in", "2.54cm", "25.4mm", "6em"] {
            let s = cs_of(
                "<div><span>x</span></div>",
                &format!("div{{font-size:16px;word-spacing:{unit}}}span{{font-size:12px}}"),
                |e| e.tag == "span",
            );
            assert!((s.word_spacing - 96.).abs() < 0.001, "{unit}");
            assert_eq!(s.get_property("word-spacing"), "96px", "{unit}");
        }
    }

    #[test]
    fn spacing_percentages_follow_the_descendant_font_size() {
        let css = "div{letter-spacing:200%;word-spacing:-50%;font-size:30px}span{font-size:12px}";
        for (tag, size) in [("div", 30.), ("span", 12.)] {
            let s = cs_of("<div><span>x</span></div>", css, |e| e.tag == tag);
            assert_eq!(s.letter_spacing, 2. * size);
            assert_eq!(s.word_spacing, -0.5 * size);
            assert_eq!(s.get_property("letter-spacing"), "200%");
            assert_eq!(s.get_property("word-spacing"), "-50%");
        }
    }

    #[test]
    fn em_letter_spacing_uses_computed_size_and_inherits_as_a_length() {
        let css = "div{letter-spacing:-.0625em;font-size:64px}span{font-size:12px}";
        for tag in ["div", "span"] {
            let s = cs_of("<div><span>x</span></div>", css, |e| e.tag == tag);
            assert_eq!(s.letter_spacing, -4.);
            assert_eq!(s.get_property("letter-spacing"), "-4px");
        }
        let reset = cs_of(
            "<div><span>x</span></div>",
            &format!("{css}span{{letter-spacing:initial}}"),
            |e| e.tag == "span",
        );
        assert_eq!(reset.letter_spacing, 0.);
    }

    #[test]
    fn font_family_serializes_with_canonical_quoting() {
        // Generic families/CSS-wide keywords stay quoted; valid ident sequences unquote.
        assert_eq!(
            serialize_font_family("'Times New Roman'").as_deref(),
            Some("Times New Roman")
        );
        assert_eq!(
            serialize_font_family("\"serif\"").as_deref(),
            Some("\"serif\"")
        );
        assert_eq!(serialize_font_family("'34J'").as_deref(), Some("\"34J\""));
        assert_eq!(serialize_font_family("'A  B'").as_deref(), Some("\"A  B\""));
        assert_eq!(
            serialize_font_family("Veronica").as_deref(),
            Some("Veronica")
        );
        assert_eq!(
            serialize_font_family("Twisty Tie, '34J', \"serif\", Veronica, sans-serif").as_deref(),
            Some("Twisty Tie, \"34J\", \"serif\", Veronica, sans-serif")
        );
        // A quoted string followed by more content (or an unterminated quote) is invalid -> dropped.
        assert_eq!(
            serialize_font_family("arial, \"times\" new roman, sans-serif"),
            None
        );
        assert_eq!(serialize_font_family("'times' new roman"), None);
        assert_eq!(serialize_font_family("\"unterminated"), None);
        // An escaped quote inside a properly-closed string stays valid (closing quote is the last
        // char; the `\"` is part of the body, not a terminator).
        assert!(serialize_font_family("'\\\"times new roman'").is_some());
    }

    #[test]
    fn break_spaces_inherits_and_preserves_source_newlines() {
        let doc = html::parse("<div><span>x</span></div>");
        for decl in [
            "white-space: break-spaces",
            "white-space-collapse: break-spaces",
        ] {
            let map = cascade(&doc, &[css::parse(&format!("div {{ {decl} }}"))]);
            let mode = map[&elem(&doc, |el| el.tag == "span")].white_space;
            assert_eq!(mode, WhiteSpace::BreakSpaces);
            assert!(mode.preserves_spaces());
            assert!(mode.preserves_newlines());
        }
    }

    #[test]
    fn text_wrap_controls_inherited_layout_and_preserves_collapse() {
        for (decl, layout, wrap, whitespace) in [
            ("text-wrap:nowrap", WhiteSpace::Nowrap, "nowrap", "nowrap"),
            (
                "white-space:pre;text-wrap:pretty",
                WhiteSpace::PreWrap,
                "pretty",
                "pre-wrap",
            ),
            (
                "text-wrap:nowrap balance;white-space:normal",
                WhiteSpace::Normal,
                "balance",
                "normal",
            ),
            (
                "text-wrap:pretty;text-wrap:nowrap",
                WhiteSpace::Nowrap,
                "nowrap",
                "nowrap",
            ),
        ] {
            let cs = cs_of(
                "<div><span>Install RubyGems</span></div>",
                &format!("div {{ {decl} }}"),
                |e| e.tag == "span",
            );
            assert_eq!(cs.white_space, layout, "{decl}");
            assert_eq!(cs.get_property("text-wrap"), wrap, "{decl}");
            assert_eq!(cs.get_property("white-space"), whitespace, "{decl}");
        }
    }

    #[test]
    fn white_space_pre_parses() {
        let doc =
            html::parse(r#"<html><body><span style="white-space: pre">x</span></body></html>"#);
        let map = cascade(&doc, &[]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].white_space, WhiteSpace::Pre);
    }

    #[test]
    fn word_break_parses_and_inherits() {
        let doc = html::parse(
            r#"<html><body style="word-break: keep-all"><span>x</span>
               <p style="word-break: break-all">y</p></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        // The span sets nothing, so it must pick `keep-all` up from body — inheritance is the whole
        // reason the property is usable, since it is nearly always set on a container.
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].word_break, WordBreak::KeepAll);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].word_break, WordBreak::BreakAll);
        // An unknown or unsupported value (`auto-phrase` needs phrase analysis we don't do) must
        // leave the initial value in place rather than being treated as a break-anywhere mode.
        let doc2 =
            html::parse(r#"<html><body><i style="word-break: auto-phrase">z</i></body></html>"#);
        let map2 = cascade(&doc2, &[]);
        let i = elem(&doc2, |e| e.tag == "i");
        assert_eq!(map2[&i].word_break, WordBreak::Normal);
    }

    #[test]
    fn id_beats_class_beats_type() {
        let sheet = css::parse("p { color: red } .c { color: green } #x { color: blue }");
        let doc = html::parse(r#"<html><body><p id="x" class="c">t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        // id selector (#x) wins → blue.
        assert_eq!(map[&p].color, (0, 0, 255));
    }

    #[test]
    fn incremental_cascade_matches_full_inheritance_and_appended_siblings() {
        let mut doc =
            html::parse("<html><body><section><p>one</p></section><aside></aside></body></html>");
        let section = elem(&doc, |e| e.tag == "section");
        let aside = elem(&doc, |e| e.tag == "aside");
        let sheets = [css::parse(
            "section p:last-child { color:red } section p { font-size:var(--size) }",
        )];
        let mut map = cascade(&doc, &sheets);
        let old = doc.clone();
        let NodeData::Element(e) = &mut doc.get_mut(section).data else {
            unreachable!()
        };
        e.attrs.insert("style".into(), "--size:24px".into());
        doc.append_element(section, "p");
        let untouched = map[&aside].custom_props.clone();
        assert_eq!(restyle_edits(&doc, &old, &sheets, &mut map), Some(true));
        assert!(std::sync::Arc::ptr_eq(
            &untouched,
            &map[&aside].custom_props
        ));
        assert_eq!(map, cascade(&doc, &sheets));
        let old = doc.clone();
        let NodeData::Element(e) = &mut doc.get_mut(section).data else {
            unreachable!()
        };
        e.attrs.insert("aria-valuetext".into(), "2 seconds".into());
        e.attrs.insert("tabindex".into(), "-1".into());
        e.attrs.insert("role".into(), "option".into());
        assert_eq!(restyle_edits(&doc, &old, &sheets, &mut map), Some(false));
        assert_eq!(map, cascade(&doc, &sheets));
    }

    #[test]
    fn incremental_cascade_replaces_prebuilt_branches_and_evicts_descendants() {
        let mut doc = html::parse(
            "<html><body><section><p><span>old</span></p></section><aside></aside></body></html>",
        );
        let section = elem(&doc, |e| e.tag == "section");
        let p = elem(&doc, |e| e.tag == "p");
        let fragment = doc.alloc(NodeData::DocumentFragment, None);
        let article = doc.append_element(fragment, "article");
        doc.append_element(article, "b");
        let sheets = [css::parse(
            "section article:first-child {color:red} section:empty {background:green}",
        )];
        let mut map = cascade(&doc, &sheets);
        let old = doc.clone();
        doc.get_mut(section).children = vec![article];
        doc.get_mut(p).parent = None;
        doc.get_mut(fragment).children.clear();
        doc.get_mut(article).parent = Some(section);
        assert_eq!(restyle_edits(&doc, &old, &sheets, &mut map), Some(true));
        assert_eq!(map, cascade(&doc, &sheets));
        let old = doc.clone();
        doc.get_mut(section).children.clear();
        doc.get_mut(article).parent = None;
        assert_eq!(restyle_edits(&doc, &old, &sheets, &mut map), Some(true));
        assert_eq!(map, cascade(&doc, &sheets));
        for selector in ["section:empty + aside", "section:has(article)"] {
            let sheets = [css::parse(&format!("{selector} {{color:red}}"))];
            let mut map = cascade(&old, &sheets);
            assert_eq!(restyle_edits(&doc, &old, &sheets, &mut map), None);
            assert_eq!(map, cascade(&old, &sheets));
        }
    }

    #[test]
    fn incremental_cascade_checks_changed_class_tokens_for_sibling_rules() {
        let mut doc = html::parse("<html><body><section></section><aside></aside></body></html>");
        let section = elem(&doc, |e| e.tag == "section");
        let sheets = [css::parse(".active + aside {color:blue}")];
        let mut map = cascade(&doc, &sheets);
        for (class, expected) in [("other", Some(false)), ("active", None)] {
            let old = doc.clone();
            let NodeData::Element(e) = &mut doc.get_mut(section).data else {
                unreachable!()
            };
            e.attrs.insert("class".into(), class.into());
            assert_eq!(restyle_edits(&doc, &old, &sheets, &mut map), expected);
            assert_eq!(map, cascade(&old, &sheets));
        }
    }

    #[test]
    fn incremental_cascade_checks_relative_anchors_outside_the_edit() {
        let mut doc = html::parse(
            "<html><body><header></header><section><div></div></section></body></html>",
        );
        let div = elem(&doc, |e| e.tag == "div");
        let old = doc.clone();
        doc.append_element(div, "b");
        for (selector, expected) in [
            ("header:has(+ section b)", None),
            ("header:has(~ section b)", None),
            ("body:not(:has(section b))", None),
            ("header:has(b)", Some(true)),
            ("section.unrelated:has(b)", Some(true)),
            ("section:has(> b)", None),
            ("section:has(div)", None),
        ] {
            let sheets = [css::parse(&format!("{selector} {{ color:red }}"))];
            let mut map = cascade(&old, &sheets);
            assert_eq!(
                restyle_edits(&doc, &old, &sheets, &mut map),
                expected,
                "{selector}"
            );
            assert_eq!(
                map,
                cascade(if expected.is_some() { &doc } else { &old }, &sheets)
            );
        }
    }

    #[test]
    fn incremental_cascade_rejects_edits_affecting_relatives_without_partial_updates() {
        for selector in [
            "section:has([role])",
            "div[tabindex] + p",
            "section:has([aria-expanded])",
            "div:is([aria-expanded]) + p",
            "div:where([aria-expanded]) ~ p span",
        ] {
            let mut doc = html::parse(
                "<html><body><section><div></div><p><span>text</span></p></section></body></html>",
            );
            let id = elem(&doc, |e| e.tag == "div");
            let sheets = [css::parse(&format!("{selector} {{ color:red }}"))];
            let mut map = cascade(&doc, &sheets);
            let old = doc.clone();
            let NodeData::Element(e) = &mut doc.get_mut(id).data else {
                unreachable!()
            };
            e.attrs.insert("aria-expanded".into(), "true".into());
            e.attrs.insert("tabindex".into(), "-1".into());
            e.attrs.insert("role".into(), "option".into());
            assert_eq!(
                restyle_edits(&doc, &old, &sheets, &mut map),
                None,
                "{selector}"
            );
            assert_eq!(map, cascade(&old, &sheets));
            assert_ne!(map, cascade(&doc, &sheets));
        }
    }

    #[test]
    fn class_dependencies_follow_nested_selectors_and_raw_attributes() {
        let doc = html::parse("<main><div></div></main>");
        let sheet = css::parse(
            r#"
            :is(.outer, :where(.parent)) > div:not(.inactive) { display:none }
            .badge + span { color:red }
            [class] { padding:1px }
            [class*="dark" i] { color:white }
        "#,
        );
        let (_, classes) = cascade_with_class_dependencies(&doc, &[sheet]);
        assert!(classes.affected(None, ""));
        for name in ["outer", "parent", "inactive", "badge", "theme-DARK"] {
            assert!(classes.affected(Some("unused"), name), "{name}");
            assert!(classes.affected(Some(name), "unused"), "{name}");
        }
        assert!(!classes.affected(Some("outer parent"), "parent observer outer"));
    }

    #[test]
    fn class_beats_type() {
        let sheet = css::parse("p { color: red } .c { color: green }");
        let doc = html::parse(r#"<html><body><p class="c">t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 128, 0));
    }

    #[test]
    fn inline_beats_sheet() {
        let sheet = css::parse("#x { color: blue }");
        let doc = html::parse(r#"<html><body><p id="x" style="color: red">t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (255, 0, 0));
    }

    #[test]
    fn color_and_font_size_inherit_to_children() {
        let sheet = css::parse("#wrap { color: #ff0000; font-size: 24px }");
        let doc =
            html::parse(r#"<html><body><div id="wrap"><span>child</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].color, (255, 0, 0));
        assert_eq!(map[&span].font_size, 24.0);
    }

    #[test]
    fn display_none_propagates_to_subtree() {
        let sheet = css::parse("#h { display: none }");
        let doc =
            html::parse(r#"<html><body><div id="h"><p>hidden</p></div><p>shown</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let hidden_div = elem(&doc, |e| e.id() == Some("h"));
        assert!(map[&hidden_div].display_none);
        // The nested <p> inherits hidden-ness.
        let inner = elem(&doc, |e| {
            e.tag == "p"
            // the hidden one is the first <p>
        });
        // First matching p in doc order is the hidden one.
        assert!(map[&inner].display_none);
    }

    #[test]
    fn compound_selector_matches() {
        let sheet = css::parse("p.note { color: orange }");
        let doc = html::parse(r#"<html><body><p class="note">a</p><p>b</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let note = elem(&doc, |e| e.tag == "p" && e.classes().any(|c| c == "note"));
        assert_eq!(map[&note].color, (255, 165, 0));
    }

    #[test]
    fn named_and_hex_colors_parse() {
        assert_eq!(parse_color("#f00"), Some((255, 0, 0)));
        assert_eq!(parse_color("#00ff00"), Some((0, 255, 0)));
        assert_eq!(parse_color("blue"), Some((0, 0, 255)));
        assert_eq!(parse_color("nope"), None);
    }

    #[test]
    fn font_sizes_parse() {
        assert_eq!(parse_font_size("0", 16.0), Some(0.0));
        assert_eq!(parse_font_size("0%", 16.0), Some(0.0));
        assert_eq!(parse_font_size("20px", 16.0), Some(20.0));
        assert_eq!(parse_font_size("12pt", 16.0), Some(16.0));
        assert_eq!(parse_font_size("2em", 16.0), Some(32.0));
    }

    #[test]
    fn absolute_font_size_keywords_parse() {
        assert_eq!(parse_font_size("medium", 40.0), Some(16.0));
        assert_eq!(parse_font_size("x-large", 40.0), Some(24.0));
        // Absolute, so the parent size doesn't enter into it — unlike `smaller`/`larger`.
        assert_eq!(parse_font_size("small", 100.0), Some(13.0));
    }

    #[test]
    fn inherited_size_overrides_shorthand_before_resolving_em() {
        for keyword in ["inherit", "unset"] {
            let cs = cs_of(
                "<div><i>x</i></div>",
                &format!(
                    "div {{font-size:42px}} i {{margin:1em;font:14px/1 serif;font-size:{keyword}}}"
                ),
                |e| e.tag == "i",
            );
            assert_eq!(cs.font_size, 42.);
            assert_eq!(cs.line_height, Some(42.));
            assert_eq!(cs.get_property("margin-top"), "42px");
        }
    }

    #[test]
    fn font_shorthand_cascades_size_before_relative_properties() {
        for (decls, size, height) in [
            ("font:20px/2 serif; font-size:30px", 30.0, 60.0),
            ("font-size:30px; font:20px/2 serif", 20.0, 40.0),
            ("font:20px/2 serif!important; font-size:30px", 20.0, 40.0),
            ("font:20px/2 serif; font-size:30px!important", 30.0, 60.0),
            ("font-size:30px!important; font:20px/2 serif", 30.0, 60.0),
            (
                "font:20px/2 serif!important; font-size:30px!important",
                30.0,
                60.0,
            ),
            (
                "font-size:30px!important; font:20px/2 serif!important",
                20.0,
                40.0,
            ),
            ("font:20px/1.5em serif; font-size:30px", 30.0, 45.0),
            ("font:20px/150% serif; font-size:30px", 30.0, 45.0),
            ("line-height:2; font:20px/1.5 serif", 20.0, 30.0),
            ("font:20px serif; line-height:2", 20.0, 40.0),
        ] {
            let cs = cs_of(
                "<div>x</div>",
                &format!("div {{ margin:1em; {decls} }}"),
                |e| e.tag == "div",
            );
            assert_eq!(cs.font_size, size, "{decls}");
            assert_eq!(cs.line_height, Some(height), "{decls}");
            assert_eq!(
                cs.get_property("margin-top"),
                format!("{size}px"),
                "{decls}"
            );
        }
    }

    #[test]
    fn numeric_and_relative_font_weights() {
        for (specified, expected) in [
            ("1", "1"),
            ("150.25", "150.25"),
            ("1000", "1000"),
            ("calc(0)", "1"),
            ("calc(900 + 300)", "1000"),
            ("calc(100 + (sign(20cqw - 10px) * 5))", "95"),
            ("lighter", "400"),
            ("bolder", "900"),
            ("inherit", "550"),
            ("initial", "400"),
            ("0", "550"),
            ("1001", "550"),
            ("calc(500px)", "550"),
        ] {
            let s = cs_of(
                "<div><p>x</p></div>",
                &format!("div {{width:10px;font-weight:550}} p{{font-weight:{specified}}}"),
                |e| e.tag == "p",
            );
            assert_eq!(s.get_property("font-weight"), expected, "{specified}");
        }
        for (parent, lighter, bolder) in [
            (1., 1., 400.),
            (349., 100., 400.),
            (350., 100., 700.),
            (549., 100., 700.),
            (550., 400., 900.),
            (750., 700., 900.),
            (950., 700., 950.),
        ] {
            assert_eq!(parse_font_weight("lighter", parent), Some(lighter));
            assert_eq!(parse_font_weight("bolder", parent), Some(bolder));
        }
        let s = cs_of("<p>x</p>", "p{font: 542.5 20px serif}", |e| e.tag == "p");
        assert_eq!(s.font_weight, 542.5);
    }

    #[test]
    fn font_shorthand_percentages_in_math_use_font_metrics() {
        let cs = cs_of(
            "<div>x</div>",
            "div { font: calc(50% + 2px)/calc(120% + 1em) serif }",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("font"), "10px / 22px serif");
    }

    #[test]
    fn font_shorthand_prefix_categories_and_math() {
        for prefix in ["bold normal", "normal bold", "normal normal bold normal"] {
            let cs = cs_of(
                "<div>x</div>",
                &format!("div {{ font:{prefix} calc(10px + 2px)/calc(1em + 2px) serif }}"),
                |e| e.tag == "div",
            );
            assert!(cs.is_bold(), "{prefix}");
            assert_eq!(cs.font_size, 12.0);
            assert_eq!(cs.line_height, Some(14.0));
        }
    }

    #[test]
    fn font_shorthand_invalid_values_preserve_all_longhands() {
        for value in [
            "italic oblique 16px serif",
            "bold 700 16px serif",
            "condensed expanded 16px serif",
            "small-caps small-caps 16px serif",
            "normal normal normal bold italic 16px serif",
            "-10px serif",
            "infpx serif",
            "NaNpx serif",
            "10px/-1 serif",
            "10px/-2px serif",
            "10px/NaN serif",
            "10px/infpx serif",
        ] {
            let cs = cs_of(
                "<div>x</div>",
                &format!("div {{ font:italic bold 18px/2 monospace; font:{value} }}"),
                |e| e.tag == "div",
            );
            assert_eq!(
                (cs.font_size, cs.line_height, cs.is_bold(), cs.italic),
                (18.0, Some(36.0), true, true),
                "{value}"
            );
            assert_eq!(cs.font_family.as_deref(), Some("monospace"), "{value}");
        }
    }

    #[test]
    fn font_shorthand_sets_size_and_family() {
        // The WPT idiom: without the shorthand these tests measure at the default 16px, so every
        // Ahem-based geometry assertion in the suite silently compares the wrong numbers.
        let sheet = css::parse("p { font: 10px/1 Ahem }");
        let doc = html::parse("<html><body><p>t</p></body></html>");
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].font_size, 10.0);
        assert_eq!(map[&p].font_family.as_deref(), Some("Ahem"));
        // Unitless line-height multiplies this declaration's own size, not the one it replaced.
        assert_eq!(map[&p].line_height, Some(10.0));
    }

    #[test]
    fn font_shorthand_accepts_the_optional_prefixes() {
        let sheet = css::parse(
            "#a { font: italic bold 12px serif }\
             #b { font: small-caps 700 condensed 2em / 150% \"Some Font\", sans-serif }\
             #c { font: 16px sans-serif }",
        );
        let doc = html::parse("<html><body><p id=a>t</p><p id=b>t</p><p id=c>t</p></body></html>");
        let map = cascade(&doc, &[sheet]);

        let a = &map[&elem(&doc, |e| e.id() == Some("a"))];
        assert_eq!((a.font_size, a.is_bold(), a.italic), (12.0, true, true));

        // Prefixes in any order, a numeric weight, an unmodelled stretch keyword, `em` size and a
        // percentage line-height all in one; the quoted family keeps its case.
        let b = &map[&elem(&doc, |e| e.id() == Some("b"))];
        assert_eq!(b.font_size, 32.0);
        assert!(b.is_bold());
        assert_eq!(b.font_family.as_deref(), Some("Some Font, sans-serif"));
        assert_eq!(b.line_height, Some(48.0));

        // No prefixes and no line-height: both must come out at their initial values.
        let c = &map[&elem(&doc, |e| e.id() == Some("c"))];
        assert_eq!((c.is_bold(), c.italic, c.line_height), (false, false, None));
    }

    #[test]
    fn font_shorthand_resets_longhands_it_covers() {
        // Being a shorthand, it must reset what it doesn't mention. Order matters: the longhands
        // come first, so the shorthand overrides them.
        let sheet = css::parse(
            "p { font-weight: bold; font-style: italic; line-height: 3; font: 20px serif }",
        );
        let doc = html::parse("<html><body><p>t</p></body></html>");
        let map = cascade(&doc, &[sheet]);
        let p = &map[&elem(&doc, |e| e.tag == "p")];
        assert!(!p.is_bold(), "font shorthand should reset font-weight");
        assert!(!p.italic, "font shorthand should reset font-style");
        assert_eq!(
            p.line_height, None,
            "font shorthand should reset line-height"
        );

        // A longhand after the shorthand still wins.
        let sheet = css::parse("p { font: 20px serif; font-weight: bold }");
        let map = cascade(&doc, &[sheet]);
        assert!(map[&elem(&doc, |e| e.tag == "p")].is_bold());
    }

    #[test]
    fn invalid_font_shorthand_is_ignored_entirely() {
        // Size and family are both required. A value missing either is invalid, and an invalid
        // declaration must leave every longhand it would have set untouched — including the ones a
        // partial parse would have been tempted to write.
        for bad in [
            "font: serif",       // no size
            "font: 12px",        // no family
            "font: bold serif",  // prefix but no size
            "font: 12px/ serif", // slash with no line-height
            "font: nonsense serif; ",
        ] {
            let sheet = css::parse(&format!(
                "p {{ font-size: 30px; font-weight: bold; {bad} }}"
            ));
            let doc = html::parse("<html><body><p>t</p></body></html>");
            let map = cascade(&doc, &[sheet]);
            let p = &map[&elem(&doc, |e| e.tag == "p")];
            assert_eq!(p.font_size, 30.0, "{bad:?} should not change font-size");
            assert!(p.is_bold(), "{bad:?} should not reset font-weight");
        }
    }

    #[test]
    fn font_shorthand_slash_spacing_variants_agree() {
        let doc = html::parse("<html><body><p>t</p></body></html>");
        for v in [
            "10px/2 serif",
            "10px/ 2 serif",
            "10px /2 serif",
            "10px / 2 serif",
        ] {
            let sheet = css::parse(&format!("p {{ font: {v} }}"));
            let map = cascade(&doc, &[sheet]);
            let p = &map[&elem(&doc, |e| e.tag == "p")];
            assert_eq!(p.font_size, 10.0, "{v:?}");
            assert_eq!(p.line_height, Some(20.0), "{v:?}");
            assert_eq!(p.font_family.as_deref(), Some("serif"), "{v:?}");
        }
    }

    #[test]
    fn font_shorthand_inherit_and_system_keywords() {
        let sheet = css::parse(
            "body { font: italic 24px/2 serif }\
             #i { font: inherit }\
             #s { font: menu }",
        );
        let doc = html::parse("<html><body><p id=i>t</p><p id=s>t</p></body></html>");
        let map = cascade(&doc, &[sheet]);

        let i = &map[&elem(&doc, |e| e.id() == Some("i"))];
        assert_eq!(
            (i.font_size, i.italic, i.line_height),
            (24.0, true, Some(48.0))
        );

        // We can't ask the platform what `menu` is, so it lands on the UA default — but it still
        // resets, rather than inheriting body's italic 24px.
        let s = &map[&elem(&doc, |e| e.id() == Some("s"))];
        assert_eq!((s.font_size, s.italic, s.line_height), (16.0, false, None));
    }

    #[test]
    fn inherited_spacing_preserves_computed_lengths_auto_and_percentages() {
        let doc = html::parse("<div><span></span></div>");
        let sheet = css::parse(
            "div {font-size:20px;margin:1em 10% auto 7px;padding:2em 15%}
            span {font-size:30px;margin:inherit;margin-left:4px;padding:1px;
                  padding-top:inherit;padding-right:inherit}",
        );
        let styles = cascade(&doc, &[sheet]);
        let child = &styles[&elem(&doc, |e| e.tag == "span")];
        assert_eq!((child.margin.top, child.margin.left), (20., 4.));
        assert_eq!(child.margin_pct[1], Some(10.));
        assert!(child.margin_auto[2]);
        assert_eq!((child.padding.top, child.padding.bottom), (40., 1.));
        assert_eq!(child.padding_pct.right, 0.15);
    }

    #[test]
    fn margin_shorthand_one_value() {
        assert_eq!(parse_edges_shorthand("10px", 16.0), Some(Edges::all(10.0)));
        assert_eq!(
            parse_edges_shorthand(".3em.3em 0", 20.),
            Some(Edges {
                top: 6.,
                right: 6.,
                bottom: 0.,
                left: 6.
            })
        );
    }

    #[test]
    fn margin_shorthand_two_values() {
        // vertical horizontal
        assert_eq!(
            parse_edges_shorthand("10px 20px", 16.0),
            Some(Edges {
                top: 10.0,
                bottom: 10.0,
                right: 20.0,
                left: 20.0
            })
        );
    }

    #[test]
    fn margin_shorthand_four_values() {
        // top right bottom left
        assert_eq!(
            parse_edges_shorthand("1px 2px 3px 4px", 16.0),
            Some(Edges {
                top: 1.0,
                right: 2.0,
                bottom: 3.0,
                left: 4.0
            })
        );
    }

    #[test]
    fn margin_keeps_nested_math_and_auto_on_their_own_sides() {
        let sheet = css::parse(
            "h1 { --space:clamp(10px, calc(12px + 4px), 20px); margin:0 auto var(--space) }",
        );
        let doc = html::parse("<h1>Heading</h1>");
        let map = cascade(&doc, &[sheet]);
        let h = elem(&doc, |e| e.tag == "h1");
        assert_eq!(map[&h].margin.bottom, 16.);
        assert_eq!(map[&h].margin_auto, [false, true, false, true]);
    }

    #[test]
    fn margin_applied_via_cascade() {
        let sheet = css::parse("p { margin: 5px 10px }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(
            map[&p].margin,
            Edges {
                top: 5.0,
                bottom: 5.0,
                right: 10.0,
                left: 10.0
            }
        );
    }

    #[test]
    fn per_side_override_and_specificity() {
        // The longhand override and a higher-specificity rule both apply on top of shorthand.
        let sheet = css::parse("p { margin: 4px; margin-left: 12px } .x { margin-top: 20px }");
        let doc = html::parse(r#"<html><body><p class="x">t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        let m = map[&p].margin;
        assert_eq!(m.left, 12.0); // longhand overrode shorthand
        assert_eq!(m.top, 20.0); // higher specificity .x rule wins
        assert_eq!(m.right, 4.0); // untouched shorthand value
        assert_eq!(m.bottom, 4.0);
    }

    #[test]
    fn padding_shorthand_three_values() {
        let sheet = css::parse("div { padding: 1px 2px 3px }");
        let doc = html::parse(r#"<html><body><div>t</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(
            map[&d].padding,
            Edges {
                top: 1.0,
                right: 2.0,
                left: 2.0,
                bottom: 3.0
            }
        );
    }

    #[test]
    fn border_shorthand_width_and_color() {
        let sheet = css::parse("div { border: 2px solid #ff0000 }");
        let doc = html::parse(r#"<html><body><div>t</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&d].border, Edges::all(2.0));
        assert_eq!(map[&d].border_color, (255, 0, 0));
    }

    #[test]
    fn border_shorthand_resets_omitted_style_on_controls() {
        let doc = html::parse("<button></button><input><select></select><textarea></textarea>");
        let sheet = css::parse(
            "button { border: medium }
             input { border: 4px red }
             select { border-top: hidden 2px; border-left: blue }",
        );
        let map = cascade(&doc, &[sheet]);
        let border = |tag: &str| map[&elem(&doc, |e| e.tag == tag)].border;
        assert_eq!(border("button"), Edges::all(0.0));
        assert_eq!(border("input"), Edges::all(0.0));
        assert_eq!(
            border("select"),
            Edges {
                top: 0.,
                left: 0.,
                ..Edges::all(1.)
            }
        );
        assert_eq!(border("textarea"), Edges::all(1.0));
    }

    #[test]
    fn visible_border_shorthands_resolve_keyword_and_default_widths() {
        let doc = html::parse("<button></button>");
        let sheet = css::parse(
            "button { border: solid; border-right: thin dotted; border-bottom: thick solid;
                      border-left: medium dashed; border-top: invalid }",
        );
        let map = cascade(&doc, &[sheet]);
        let b = elem(&doc, |e| e.tag == "button");
        assert_eq!(
            map[&b].border,
            Edges {
                top: 3.,
                right: 1.,
                bottom: 5.,
                left: 3.
            }
        );
    }

    #[test]
    fn border_none_is_zero() {
        let sheet = css::parse("div { border: none }");
        let doc = html::parse(r#"<html><body><div>t</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&d].border, Edges::all(0.0));
    }

    #[test]
    fn ua_table_display_values() {
        // The UA stylesheet maps table tags to their table-* display values, and styles <th>.
        let doc = html::parse(
            r#"<html><body><table>
                <caption>Cap</caption>
                <thead><tr><th>H</th></tr></thead>
                <tbody><tr><td>D</td></tr></tbody>
                <tfoot><tr><td>F</td></tr></tfoot>
                <colgroup><col></colgroup>
            </table></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let d = |tag: &str| map[&elem(&doc, |e| e.tag == tag)].display;
        assert_eq!(d("table"), Display::Table);
        assert_eq!(d("tr"), Display::TableRow);
        assert_eq!(d("td"), Display::TableCell);
        assert_eq!(d("th"), Display::TableCell);
        assert_eq!(d("thead"), Display::TableHeaderGroup);
        assert_eq!(d("tbody"), Display::TableRowGroup);
        assert_eq!(d("tfoot"), Display::TableFooterGroup);
        assert_eq!(d("caption"), Display::TableCaption);
        assert_eq!(d("colgroup"), Display::TableColumnGroup);
        assert_eq!(d("col"), Display::TableColumn);
        // <th> defaults: bold + centered + 1px padding (the cells get a little padding).
        let th = map[&elem(&doc, |e| e.tag == "th")].clone();
        assert!(th.is_bold(), "th should be bold");
        assert_eq!(th.text_align, TextAlign::Center);
        assert_eq!(th.padding, Edges::all(1.0));
        // getComputedStyle reports the table display string.
        assert_eq!(
            map[&elem(&doc, |e| e.tag == "table")].get_property("display"),
            "table"
        );
    }

    #[test]
    fn width_parses_to_some() {
        let sheet = css::parse("div { width: 200px; height: auto }");
        let doc = html::parse(r#"<html><body><div>t</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&d].width, Some(200.0));
        assert_eq!(map[&d].height, None);
    }

    #[test]
    fn percentage_and_garbage_ignored() {
        assert_eq!(parse_length("50%"), None);
        assert_eq!(parse_length("auto"), None);
        assert_eq!(parse_length("garbage"), None);
        assert_eq!(parse_length("12px"), Some(12.0));
        assert_eq!(parse_length("0"), Some(0.0));
    }

    #[test]
    fn display_and_position_parse() {
        let sheet = css::parse(
            "#a { display: flex; position: relative } \
             #b { display: grid } \
             #c { display: inline-block; position: absolute }",
        );
        let doc = html::parse(
            r#"<html><body><div id="a"></div><div id="b"></div><span id="c"></span></body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        let b = elem(&doc, |e| e.id() == Some("b"));
        let c = elem(&doc, |e| e.id() == Some("c"));
        assert_eq!(map[&a].display, Display::Flex);
        assert_eq!(map[&a].position, Position::Relative);
        assert_eq!(map[&b].display, Display::Grid);
        assert_eq!(map[&c].display, Display::Block);
        assert_eq!(map[&c].position, Position::Absolute);
    }

    #[test]
    fn display_default_per_tag() {
        let doc = html::parse(r#"<html><body><div></div><span></span></body></html>"#);
        let map = cascade(&doc, &[]);
        let div = elem(&doc, |e| e.tag == "div");
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&div].display, Display::Block);
        assert!(map[&div].display_block);
        assert_eq!(map[&span].display, Display::Inline);
        assert!(!map[&span].display_block);
    }

    #[test]
    fn flex_shorthand_expands() {
        assert_eq!(parse_flex_test("1"), (1.0, 1.0, Some(0.0)));
        assert_eq!(parse_flex_test("2 3 40px"), (2.0, 3.0, Some(40.0)));
        assert_eq!(parse_flex_test("none"), (0.0, 0.0, None));
        assert_eq!(parse_flex_test("auto"), (1.0, 1.0, None));
        assert_eq!(parse_flex_test("0 0 100px"), (0.0, 0.0, Some(100.0)));
    }

    fn parse_flex_test(v: &str) -> (f32, f32, Option<f32>) {
        let mut s = ComputedStyle::default();
        apply_flex_shorthand(&mut s, v);
        (s.flex_grow, s.flex_shrink, s.flex_basis)
    }

    #[test]
    fn flex_grow_and_basis_longhand() {
        let sheet = css::parse("#a { flex-grow: 2; flex-basis: 50px }");
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].flex_grow, 2.0);
        assert_eq!(map[&a].flex_basis, Some(50.0));
        assert_eq!(map[&a].flex_shrink, 1.0); // default
    }

    #[test]
    fn gap_one_and_two_values() {
        let length = |px| (px, Some(0.));
        assert_eq!(
            parse_gap("10% normal", 16.),
            Some(((0., Some(0.1)), (0., None)))
        );
        assert_eq!(
            parse_gap("calc(0.25rem * 10) calc(2px + 3px)", 16.),
            Some((length(40.), length(5.)))
        );
        assert_eq!(parse_gap("10px invalid", 16.), None);
        assert_eq!(parse_gap("10px", 16.), Some((length(10.), length(10.))));
        assert_eq!(
            parse_gap("10px 20px", 16.),
            Some((length(10.), length(20.)))
        );
    }

    #[test]
    fn grid_template_columns_track_parsing() {
        assert_eq!(
            parse_track_list("100px 1fr 50% auto"),
            vec![
                TrackSize::Px(100.0),
                TrackSize::Fr(1.0),
                TrackSize::Pct(50.0),
                TrackSize::Auto
            ]
        );
        // repeat() expansion.
        assert_eq!(
            parse_track_list("repeat(3, 1fr)"),
            vec![TrackSize::Fr(1.0), TrackSize::Fr(1.0), TrackSize::Fr(1.0)]
        );
        assert_eq!(
            parse_track_list("repeat(auto-fill, 10px) repeat(auto-fit, 20px)"),
            vec![
                TrackSize::AutoRepeatFill(10.0),
                TrackSize::AutoRepeatFit(20.0)
            ]
        );
        assert_eq!(
            parse_track_list("repeat(auto-fit, minmax(50px, 1fr))"),
            vec![TrackSize::AutoRepeatMinFr {
                fit: true,
                min: 50.,
                fr: 1.
            }]
        );
        assert!(parse_track_list("repeat(auto-fit, 1fr)").is_empty());
        // Pathological input (grid-template-columns-crash.html builds 100k chained repeats) must not
        // expand without bound: the total track count is capped instead of exhausting memory.
        assert_eq!(parse_track_list("repeat(9999, 1px)").len(), 9999);
        assert_eq!(
            parse_track_list("1px repeat(99999, 1px 2px)").len(),
            MAX_GRID_TRACKS
        );
        let mut huge = String::new();
        for i in 0..2000 {
            huge.push_str(&format!(" repeat(1000, {i}px)"));
        }
        let tracks = parse_track_list(&huge);
        assert!(
            tracks.len() <= 10_000,
            "track count not capped: {}",
            tracks.len()
        );
    }

    #[test]
    fn insets_and_z_index_parse() {
        let sheet =
            css::parse("#a { top: 10px; left: 20px; right: auto; bottom: 5px; z-index: 7 }");
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].top, Some(10.0));
        assert_eq!(map[&a].left, Some(20.0));
        assert_eq!(map[&a].right, None); // auto
        assert_eq!(map[&a].bottom, Some(5.0));
        assert_eq!(map[&a].z_index, Some(7));
        for (value, expected) in [("inherit", Some(7)), ("unset", None), ("initial", None)] {
            let style = cs_of(
                "<div><span></span></div>",
                &format!("div {{z-index:7}} span {{z-index:-1;z-index:{value}}}"),
                |e| e.tag == "span",
            );
            assert_eq!(style.z_index, expected);
        }
    }

    #[test]
    fn grid_placement_parses() {
        assert_eq!(
            parse_grid_placement("1 / 3"),
            Some(GridPlacement {
                start: Some(1),
                start_span: None,
                end: GridEnd::Line(3)
            })
        );
        assert_eq!(
            parse_grid_placement("2 / span 2"),
            Some(GridPlacement {
                start: Some(2),
                start_span: None,
                end: GridEnd::Span(2)
            })
        );
        assert_eq!(
            parse_grid_placement("span 3"),
            Some(GridPlacement {
                start: None,
                start_span: Some(3),
                end: GridEnd::Span(3)
            })
        );
        assert_eq!(
            parse_grid_placement("span 2 / 4"),
            Some(GridPlacement {
                start: None,
                start_span: Some(2),
                end: GridEnd::Line(4)
            })
        );
    }

    #[test]
    fn grid_placement_longhands_merge() {
        let sheet = css::parse(
            "#a { grid-column-start: span 2; grid-column-end: 4; grid-row-start: 2; grid-row-end: span 3 }",
        );
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(
            map[&a].grid_column,
            Some(GridPlacement {
                start: None,
                start_span: Some(2),
                end: GridEnd::Line(4),
            })
        );
        assert_eq!(
            map[&a].grid_row,
            Some(GridPlacement {
                start: Some(2),
                start_span: None,
                end: GridEnd::Span(3),
            })
        );
    }

    #[test]
    fn grid_area_assigns_the_four_lines_to_the_right_axes() {
        // The lines interleave: row-start / column-start / row-end / column-end. Values chosen so
        // every one is distinct, which is what catches an axis or start/end transposition — a
        // symmetric `2 / 2 / 3 / 3` passes even if the two axes are swapped.
        let sheet = css::parse("#a { grid-area: 2 / 3 / 4 / 5 }");
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(
            map[&a].grid_row,
            Some(GridPlacement {
                start: Some(2),
                start_span: None,
                end: GridEnd::Line(4),
            })
        );
        assert_eq!(
            map[&a].grid_column,
            Some(GridPlacement {
                start: Some(3),
                start_span: None,
                end: GridEnd::Line(5),
            })
        );
    }

    #[test]
    fn grid_area_omitted_sides_are_auto() {
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let placement = |decl: &str| {
            let map = cascade(&doc, &[css::parse(&format!("#a {{ {decl} }}"))]);
            let a = elem(&doc, |e| e.id() == Some("a"));
            (map[&a].grid_row, map[&a].grid_column)
        };

        // One value places the row start only; the other three sides stay auto, which leaves the
        // column entirely unplaced rather than pinned to line 1.
        let (row, col) = placement("grid-area: 2");
        assert_eq!(
            row,
            Some(GridPlacement {
                start: Some(2),
                start_span: None,
                end: GridEnd::Auto,
            })
        );
        assert_eq!(col, None, "an omitted column must stay auto-placed");

        // Two values give both starts, no ends.
        let (row, col) = placement("grid-area: 2 / 3");
        assert_eq!(row.unwrap().start, Some(2));
        assert_eq!(col.unwrap().start, Some(3));
        assert!(matches!(row.unwrap().end, GridEnd::Auto));
        assert!(matches!(col.unwrap().end, GridEnd::Auto));

        // Three values leave only the column end auto — the asymmetric case a naive
        // "split into two halves" implementation gets wrong.
        let (row, col) = placement("grid-area: 2 / 3 / 4");
        assert_eq!(row.unwrap().end, GridEnd::Line(4));
        assert!(matches!(col.unwrap().end, GridEnd::Auto));

        // `span` is a valid line on either side.
        let (row, _) = placement("grid-area: span 2 / 1 / 4");
        assert_eq!(row.unwrap().start_span, Some(2));
        assert_eq!(row.unwrap().end, GridEnd::Line(4));

        // All-auto resolves to no placement at all, not a placement full of defaults.
        assert_eq!(
            placement("grid-area: auto / auto / auto / auto"),
            (None, None)
        );
    }

    #[test]
    fn unresolvable_grid_area_leaves_the_longhands_alone() {
        // Without a matching template, `grid-area: hdr` can't be honoured. It must not clobber
        // the placement the longhands already established — silently dropping the ident and applying
        // the rest would put the item in the wrong cell, which is worse than ignoring the line.
        let sheet = css::parse("#a { grid-row: 2 / 4; grid-column: 3 / 5; grid-area: hdr }");
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].grid_row.unwrap().start, Some(2));
        assert_eq!(map[&a].grid_column.unwrap().start, Some(3));

        // Too many values is also invalid.
        let sheet = css::parse("#a { grid-row: 2 / 4; grid-area: 1 / 1 / 1 / 1 / 1 }");
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].grid_row.unwrap().start, Some(2));
    }

    #[test]
    fn explicit_gap_inheritance_preserves_computed_lengths_through_blocks() {
        let doc = html::parse("<nav><div><ul></ul></div></nav>");
        let list = elem(&doc, |e| e.tag == "ul");
        let gaps = |decl: &str| {
            let sheet = css::parse(&format!(
                "nav {{font-size:20px; gap:1em 1.5em}} div {{font-size:10px; gap:inherit}}
                 ul {{display:flex; gap:4px; {decl}}}"
            ));
            let map = cascade(&doc, &[sheet]);
            (map[&list].row_gap, map[&list].column_gap)
        };
        assert_eq!(gaps("gap:inherit"), (20., 30.));
        assert_eq!(gaps("grid-gap:Inherit; row-gap:initial"), (0., 30.));
        assert_eq!(gaps("row-gap:inherit; grid-column-gap:inherit"), (20., 30.));
        assert_eq!(gaps("grid-row-gap:inherit; column-gap:unset"), (20., 0.));
        assert_eq!(gaps("gap:normal 2em; column-gap:-1px"), (0., 20.));
        assert_eq!(gaps("gap:unset"), (0., 0.));
    }

    #[test]
    fn legacy_grid_gap_spellings_alias_the_modern_ones() {
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let gaps = |decl: &str| {
            let map = cascade(&doc, &[css::parse(&format!("#a {{ {decl} }}"))]);
            let a = elem(&doc, |e| e.id() == Some("a"));
            (map[&a].row_gap, map[&a].column_gap)
        };

        assert_eq!(gaps("grid-gap: 7px"), (7.0, 7.0));
        assert_eq!(gaps("grid-gap: 7px 9px"), (7.0, 9.0));
        assert_eq!(gaps("grid-row-gap: 4px"), (4.0, 0.0));
        assert_eq!(gaps("grid-column-gap: 5px"), (0.0, 5.0));
        // Aliases participate in the cascade as the same property, so a later modern spelling wins.
        assert_eq!(gaps("grid-gap: 7px; column-gap: 2px"), (7.0, 2.0));
    }

    #[test]
    fn rgb_function_parses() {
        assert_eq!(parse_color("rgb(255 0 0)"), Some((255, 0, 0)));
        assert_eq!(parse_color("rgb(255, 0, 0)"), Some((255, 0, 0)));
        assert_eq!(parse_color("rgba(0, 0, 255, 0.5)"), Some((0, 0, 255)));
        assert_eq!(parse_color("rgb(100% 0% 0%)"), Some((255, 0, 0)));
    }

    #[test]
    fn hsl_function_parses_to_red() {
        let (r, g, b) = parse_color("hsl(0 100% 50%)").unwrap();
        assert!(r > 250, "r={r}");
        assert!(g < 5 && b < 5, "g={g} b={b}");
    }

    #[test]
    fn oklch_red_is_roughly_red() {
        // Tailwind-ish red: high lightness/chroma at ~29deg hue.
        let (r, g, b) = parse_color("oklch(0.628 0.2577 29.23)").unwrap();
        assert!(r > 200, "expected high R, got {r}");
        assert!(g < 120 && b < 120, "expected low-ish G/B, got g={g} b={b}");
        assert!(r > g && r > b, "red should dominate: {r},{g},{b}");
    }

    #[test]
    fn oklab_parses() {
        // Should not panic and stay in range.
        let c = parse_color("oklab(0.5 0.1 0.1)");
        assert!(c.is_some());
    }

    #[test]
    fn lab_parses() {
        assert_eq!(parse_color("lab(0 0 0 / 1)"), Some((0, 0, 0)));
        assert_eq!(parse_color("lab(100 0 0 / 100%)"), Some((255, 255, 255)));
        let (r, g, b) = parse_color("lab(50 40 30 / 0.5)").unwrap();
        assert!(
            r > g && r > b,
            "expected warm red-ish Lab color, got {r},{g},{b}"
        );
        assert_eq!(
            parse_color("lab(50 0 0 / none)"),
            parse_color("lab(50 0 0)")
        );
        assert_eq!(
            parse_color("lab(50 0 0 / 50%)"),
            parse_color("lab(50 0 0 / 0.5)")
        );
        assert_eq!(parse_color("lab(0, 0, 0)"), None);
        assert_eq!(parse_color("lab(50 0 0 / garbage)"), None);
        assert_eq!(parse_color("lab(50 0 0 / 0.5 / 1)"), None);
        assert_eq!(parse_color("lab(50 0 0 / )"), None);
    }

    #[test]
    fn hex_alpha_drops_alpha() {
        assert_eq!(parse_color("#ff000080"), Some((255, 0, 0)));
        assert_eq!(parse_color("#f008"), Some((255, 0, 0)));
    }

    #[test]
    fn foreground_alpha_inherits_until_color_is_overridden() {
        let doc = html::parse("<div><span>hidden</span><b>visible</b><i>faded</i></div>");
        let sheet = css::parse("div {color:transparent} b {color:green} i {color:#1234}");
        let map = cascade(&doc, &[sheet]);
        for (tag, alpha) in [("span", 0), ("b", 255), ("i", 68)] {
            let id = elem(&doc, |e| e.tag == tag);
            assert_eq!(map[&id].color_alpha, alpha);
        }
    }

    #[test]
    fn transparent_yields_no_color() {
        assert_eq!(parse_color("transparent"), None);
    }

    #[test]
    fn var_resolves_from_root_to_descendant() {
        // :root sets --x; a descendant uses color: var(--x).
        let sheet = css::parse(":root { --x: #0000ff } span { color: var(--x) }");
        let doc = html::parse(r#"<html><body><div><span>t</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].color, (0, 0, 255));
    }

    #[test]
    fn inherited_custom_property_keeps_the_parent_fallback() {
        let doc = html::parse("<div><section></section></div>");
        let map=cascade(&doc,&[css::parse("div { --gap:var(--override,12px) } section { --override:14px; padding-left:var(--gap) }")]);
        let child = &map[&elem(&doc, |e| e.tag == "section")];
        assert_eq!(child.get_property("--gap"), "12px");
        assert_eq!(child.padding.left, 12.);
    }

    #[test]
    fn empty_and_initial_custom_properties_select_one_fallback() {
        let sheet = css::parse(
            ":root { --light: initial; --dark: ; --bg: var(--light,#fffbf4)var(--dark,#100f12) }
             section { --light:; --dark: INITIAL }
             div, p { background-color: var(--bg) }
             section { --bg: var(--light,#fffbf4)var(--dark,#100f12) }",
        );
        let doc = html::parse("<html><body><div></div><section><p></p></section></body></html>");
        let map = cascade(&doc, &[sheet]);
        let light = &map[&elem(&doc, |e| e.tag == "div")];
        let dark = &map[&elem(&doc, |e| e.tag == "p")];
        assert_eq!(light.background_color, Some((255, 251, 244)));
        assert_eq!(dark.background_color, Some((16, 15, 18)));
        assert!(!dark.custom_props.contains_key("--dark"));
        assert_eq!(dark.custom_props["--light"], "");
    }

    #[test]
    fn unresolved_link_color_inherits_instead_of_reverting_to_ua_blue() {
        let doc = html::parse(r##"<nav><a href="#">Link</a></nav>"##);
        let link = elem(&doc, |e| e.tag == "a");
        for (value, expected) in [
            ("var(--missing)", (255, 255, 255)),
            ("var(--missing) !important", (255, 255, 255)),
            ("var(--cycle)", (255, 255, 255)),
            ("var(--missing, red)", (255, 0, 0)),
            ("var(--defined)", (0, 128, 0)),
        ] {
            let css=css::parse(&format!("nav{{color:white;--cycle:var(--cycle);--defined:green}}a{{color:blue;color:{value}}}"));
            assert_eq!(cascade(&doc, &[css])[&link].color, expected, "{value}");
        }
    }

    #[test]
    fn var_fallback_used_when_undefined() {
        let sheet = css::parse("p { color: var(--missing, #00ff00) }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 255, 0));
    }

    #[test]
    fn var_referencing_var_resolves() {
        let sheet = css::parse(":root { --a: #ff0000; --b: var(--a) } p { color: var(--b) }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (255, 0, 0));
    }

    #[test]
    fn cyclic_vars_use_fallback_outside_the_cycle() {
        let sheet = css::parse("p { --a: var(--b, 3px); --b: var(--a, 7px); --size: var(--size, 8px); --alias: var(--a, 24px); width: calc(var(--size, 1rem) + 4px); height: var(--alias); margin-left: var(--a, 19px); color:var(--b) }");
        let doc = html::parse("<html><body><p>t</p></body></html>");
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].width, Some(20.));
        assert_eq!(map[&p].height, Some(24.));
        assert_eq!(map[&p].margin.left, 19.);
    }

    #[test]
    fn current_color_uses_element_color() {
        let sheet = css::parse("p { color: #ff0000; border: 1px solid currentColor }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].border_color, (255, 0, 0));
    }

    #[test]
    fn inherited_keywords_override_earlier_link_color_and_visibility() {
        let doc = html::parse(r#"<main><a href="/">Preview</a><span>Badge</span></main>"#);
        let link = elem(&doc, |e| e.tag == "a");
        let badge = elem(&doc, |e| e.tag == "span");
        for (color, visibility) in [("currentColor", "inherit"), ("unset", "unset")] {
            let sheet = css::parse(&format!("main {{color:#123456}} a {{color:blue;color:{color}}} span {{visibility:hidden;visibility:{visibility}}}"));
            let map = cascade(&doc, &[sheet]);
            assert_eq!(map[&link].color, (18, 52, 86));
            assert_eq!(map[&badge].visibility, Visibility::Visible);
        }
        let sheet =
            css::parse("main {visibility:hidden} span {visibility:visible;visibility:inherit}");
        assert_eq!(
            cascade(&doc, &[sheet])[&badge].visibility,
            Visibility::Hidden
        );
    }

    #[test]
    fn inherit_keyword_takes_parent_color() {
        let sheet = css::parse("#wrap { color: #ff0000 } span { color: inherit }");
        let doc = html::parse(r#"<html><body><div id="wrap"><span>t</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].color, (255, 0, 0));
    }

    #[test]
    fn media_min_width_rule_applies_at_desktop() {
        // min-width:768px applies at the assumed 1280px viewport.
        let sheet = css::parse("@media (min-width: 768px) { p { color: #00ff00 } }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 255, 0));
    }

    #[test]
    fn media_min_width_above_viewport_does_not_apply() {
        let sheet =
            css::parse("p { color: #ff0000 } @media (min-width: 2000px) { p { color: #00ff00 } }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        // 2000px > 1280px assumed width, so the media rule does not apply: stays red.
        assert_eq!(map[&p].color, (255, 0, 0));
    }

    #[test]
    fn media_prefers_color_scheme_tracks_os_appearance() {
        let sheet = css::parse(
            "p { color: rgb(10,20,30) } \
             @media (prefers-color-scheme: dark) { p { color: rgb(1,2,3) } } \
             @media (prefers-color-scheme: light) { p { color: rgb(4,5,6) } }",
        );
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);

        // Dark: the `dark` rule applies, the `light` rule is dropped.
        set_color_scheme_dark(true);
        let map = cascade(&doc, std::slice::from_ref(&sheet));
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(
            map[&p].color,
            (1, 2, 3),
            "dark rule should win in Dark mode"
        );

        // Light: the `light` rule applies, the `dark` rule is dropped.
        set_color_scheme_dark(false);
        let map = cascade(&doc, &[sheet]);
        assert_eq!(
            map[&p].color,
            (4, 5, 6),
            "light rule should win in Light mode"
        );
    }

    #[test]
    fn forced_colors_media_queries_follow_the_device_mode() {
        let previous = forced_colors_active();
        let doc = html::parse("<button>Go</button>");
        let button = elem(&doc, |e| e.tag == "button");
        let sheets = [css::parse("button {border:0} @media (forced-colors: active) {button {border:1px solid CanvasText}}")];
        for active in [false, true] {
            set_forced_colors(active);
            let active = forced_colors_active();
            assert!(!media_applies(Some("(-ms-high-contrast: active)")));
            assert!(!media_applies(Some("(-ms-high-contrast)")));
            assert_eq!(
                media_applies(Some(
                    "screen and (-ms-high-contrast:active),screen and (forced-colors:active)"
                )),
                active
            );
            assert_eq!(media_applies(Some("(forced-colors)")), active);
            assert_eq!(media_applies(Some("(prefers-contrast)")), active);
            assert_eq!(media_applies(Some("(prefers-contrast: custom)")), active);
            assert_eq!(
                media_applies(Some("(prefers-contrast: no-preference)")),
                !active
            );
            assert!(!media_applies(Some("(prefers-contrast: more)")));
            assert!(!media_applies(Some("(prefers-contrast: less)")));
            assert_eq!(
                media_applies(Some("screen and (FORCED-COLORS: ACTIVE)")),
                active
            );
            assert_eq!(media_applies(Some("(forced-colors: none)")), !active);
            assert!(!media_applies(Some("(forced-colors: unknown)")));
            assert_eq!(
                cascade(&doc, &sheets)[&button].border.left,
                if active { 1. } else { 0. }
            );
        }
        set_forced_colors(previous);
    }

    #[test]
    fn forced_colors_maps_to_system_colors() {
        // Drive the override directly (not via the process-global flag) so this doesn't race other
        // colour-asserting tests run in parallel.
        let sheet = css::parse(
            "div { color: rgb(255,0,0); background-color: rgb(0,0,255); \
                   border: 1px solid rgb(0,255,0) } \
             a { color: rgb(255,0,0) } \
             .keep { forced-color-adjust: none; color: rgb(255,0,0) }",
        );
        let doc = html::parse(
            r#"<html><body><div>text</div><a href="x">link</a><span class="keep">k</span></body></html>"#,
        );
        let mut map = cascade(&doc, &[sheet]);
        cascade::apply_forced_colors(&doc, doc.root(), false, (0, 0, 0), false, &mut map);
        let div = elem(&doc, |e| e.tag == "div");
        let a = elem(&doc, |e| e.tag == "a");
        let keep = elem(&doc, |e| e.attrs.get("class").is_some_and(|c| c == "keep"));
        assert_eq!(map[&div].color, (0, 0, 0), "text -> CanvasText");
        assert_eq!(
            map[&div].background_color,
            Some((255, 255, 255)),
            "painted bg + text backplate -> Canvas"
        );
        assert_eq!(map[&div].border_color, (0, 0, 0), "border -> CanvasText");
        assert_eq!(map[&a].color, (0, 0, 238), "link -> LinkText");
        assert_eq!(
            map[&keep].color,
            (255, 0, 0),
            "forced-color-adjust:none keeps the author color"
        );
    }

    #[test]
    fn color_scheme_parses() {
        assert_eq!(parse_color_scheme("normal"), Some(ColorScheme::Normal));
        assert_eq!(parse_color_scheme("light"), Some(ColorScheme::Light));
        assert_eq!(parse_color_scheme("dark"), Some(ColorScheme::Dark));
        assert_eq!(
            parse_color_scheme("light dark"),
            Some(ColorScheme::LightDark)
        );
        assert_eq!(
            parse_color_scheme("dark light"),
            Some(ColorScheme::LightDark)
        );
        // `only` and unknown idents are ignored.
        assert_eq!(parse_color_scheme("only dark"), Some(ColorScheme::Dark));
        assert_eq!(parse_color_scheme("dark only"), Some(ColorScheme::Dark));
        assert_eq!(parse_color_scheme("foo bar"), Some(ColorScheme::Normal));
        assert_eq!(parse_color_scheme(""), None);
    }

    #[test]
    fn color_scheme_resolves_dark() {
        assert!(ColorScheme::Dark.resolves_dark(false));
        assert!(ColorScheme::Dark.resolves_dark(true));
        assert!(!ColorScheme::Light.resolves_dark(true));
        assert!(!ColorScheme::Normal.resolves_dark(true));
        assert!(ColorScheme::LightDark.resolves_dark(true));
        assert!(!ColorScheme::LightDark.resolves_dark(false));
    }

    #[test]
    fn body_inherits_root_text_color_unless_overridden() {
        let page = "<html><body><section><p>Intro</p></section></body></html>";
        for (css, expected) in [
            ("html { background:#292929; color:#ccc }", (204, 204, 204)),
            (":root {color:#ccc} body {color:#345}", (51, 68, 85)),
            ("html {color:#ccc} body {color:initial}", (0, 0, 0)),
        ] {
            assert_eq!(cs_of(page, css, |e| e.tag == "p").color, expected, "{css}");
        }
    }

    #[test]
    fn root_dark_scheme_themes_default_text() {
        // :root { color-scheme: dark } → root used scheme dark → default UA text light. The map's
        // colors are captured using this thread's root scheme, independently of other cascades.
        let sheet = css::parse(":root { color-scheme: dark }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        set_color_scheme_dark(false);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        // Default (UA) text color is now light, not black.
        assert_eq!(map[&p].color, (0xe8, 0xe8, 0xe8));
    }

    #[test]
    fn root_light_scheme_keeps_black_text() {
        let sheet = css::parse(":root { color-scheme: light }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        set_color_scheme_dark(true); // OS dark, but page opts only into light
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 0, 0));
    }

    #[test]
    fn meta_color_scheme_dark_opts_in() {
        // <meta name="color-scheme" content="dark"> with no CSS property.
        let doc = html::parse(
            r#"<html><head><meta name="color-scheme" content="dark"></head><body><p>t</p></body></html>"#,
        );
        set_color_scheme_dark(false);
        let map = cascade(&doc, &[]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0xe8, 0xe8, 0xe8));
    }

    #[test]
    fn color_scheme_get_property_serializes() {
        let mut s = ComputedStyle {
            color_scheme: ColorScheme::LightDark,
            ..Default::default()
        };
        assert_eq!(s.get_property("color-scheme"), "light dark");
        s.color_scheme = ColorScheme::Dark;
        assert_eq!(s.get_property("color-scheme"), "dark");
    }

    #[test]
    fn media_negation_applies_to_one_complete_query() {
        let (w, h, dpr) = viewport_metrics();
        let doc = html::parse("<div></div>");
        let div = elem(&doc, |e| e.tag == "div");
        let sheets = [css::parse(
            "@media not all and (max-width:650px){div{display:flex}}",
        )];
        for width in [650., 651., 1280.] {
            set_viewport_metrics(width, 800., 1.);
            assert_eq!(
                cascade(&doc, &sheets)[&div].display == Display::Flex,
                width > 650.
            );
            assert_eq!(
                media_applies(Some("print, NOT\tscreen and (min-width:651px)")),
                width <= 650.
            );
            assert!(media_applies(Some("not all, screen")));
            assert!(media_applies(Some("not print and (min-width:1px)")));
            assert!(!media_applies(Some("not screen")));
        }
        set_viewport_metrics(w, h, dpr);
    }

    #[test]
    fn media_math_respects_breakpoints_and_nested_commas() {
        let (w, h, dpr) = viewport_metrics();
        let doc = html::parse("<p>panel</p>");
        let p = elem(&doc, |e| e.tag == "p");
        let sheets = [css::parse(
            "@media screen and (max-width: calc(1120px - 1px)) {p {display:none}}",
        )];
        for width in [1119., 1120., 1280.] {
            set_viewport_metrics(width, 800., 1.);
            assert_eq!(cascade(&doc, &sheets)[&p].display_none, width <= 1119.);
            assert!(!media_applies(Some(
                "print, (max-width: min(60em, 1500px))"
            )));
            assert!(media_applies(Some(
                "(max-width: min(60em, 1500px)), screen"
            )));
        }
        set_viewport_metrics(w, h, dpr);
    }

    #[test]
    fn media_max_width_below_viewport_does_not_apply() {
        let sheet =
            css::parse("p { color: #ff0000 } @media (max-width: 600px) { p { color: #00ff00 } }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (255, 0, 0));
    }

    #[test]
    fn min_max_width_height_parse_px_and_pct() {
        let sheet = css::parse(
            "#a { max-width: 200px; min-width: 50%; max-height: none; min-height: 30px }",
        );
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].max_width, Some(SizeConstraint::Px(200.0)));
        assert_eq!(map[&a].min_width, Some(SizeConstraint::Pct(0.5)));
        assert_eq!(map[&a].max_height, None); // none → unset
        assert_eq!(map[&a].min_height, Some(SizeConstraint::Px(30.0)));
    }

    #[test]
    fn inset_shorthand_sets_four_sides() {
        let sheet = css::parse("#a { inset: 1px 2px 3px 4px }");
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].top, Some(1.0));
        assert_eq!(map[&a].right, Some(2.0));
        assert_eq!(map[&a].bottom, Some(3.0));
        assert_eq!(map[&a].left, Some(4.0));
    }

    #[test]
    fn inset_block_and_inline_map_to_physical() {
        let sheet = css::parse("#a { inset-block: 5px 6px; inset-inline: 7px 8px }");
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].top, Some(5.0));
        assert_eq!(map[&a].bottom, Some(6.0));
        assert_eq!(map[&a].left, Some(7.0));
        assert_eq!(map[&a].right, Some(8.0));
    }

    #[test]
    fn padding_and_margin_block_inline() {
        let sheet = css::parse(
            "#a { padding-block: 4px; padding-inline: 8px 12px; margin-block: 2px 3px }",
        );
        let doc = html::parse(r#"<html><body><div id="a"></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        assert_eq!(map[&a].padding.top, 4.0);
        assert_eq!(map[&a].padding.bottom, 4.0);
        assert_eq!(map[&a].padding.left, 8.0);
        assert_eq!(map[&a].padding.right, 12.0);
        assert_eq!(map[&a].margin.top, 2.0);
        assert_eq!(map[&a].margin.bottom, 3.0);
    }

    #[test]
    fn line_height_unitless_px_percent() {
        // unitless 1.5 × 16 = 24
        assert_eq!(parse_line_height("1.5", 16.0), Some(24.0));
        // px direct
        assert_eq!(parse_line_height("20px", 16.0), Some(20.0));
        // percent of font-size: 150% × 20 = 30
        assert_eq!(parse_line_height("150%", 20.0), Some(30.0));
        // em × font-size
        assert_eq!(parse_line_height("2em", 10.0), Some(20.0));
        assert_eq!(parse_line_height("normal", 16.0), None);
    }

    #[test]
    fn first_match_and_id_groups_preserve_tree_order_and_validate_all_selectors() {
        let doc = html::parse("<main><p id=b></p><i id=a></i><b id=b></b><em></em></main>");
        let root = elem(&doc, |e| e.tag == "main");
        let ids = "#a,#b,#a,#c,#d,#e,#f,#g";
        let expected = query_snapshot(&doc, root, "p,i,b", None).unwrap().nodes;
        assert_eq!(
            query_snapshot(&doc, root, ids, None).unwrap().nodes,
            expected
        );
        assert_eq!(
            query_first(&doc, root, ids, None).unwrap().nodes,
            expected[..1]
        );
        assert_eq!(
            query_first(&doc, root, "i,p", None).unwrap().nodes,
            expected[..1]
        );
        assert!(query_first(&doc, root, "p,[", None).is_none());
        assert_eq!(
            query_snapshot(&doc, root, &format!("{ids},em"), None)
                .unwrap()
                .nodes
                .len(),
            4
        );
    }

    #[test]
    fn line_height_recomputes_only_unitless_values() {
        let doc = html::parse("<div><span>label</span></div>");
        for (declaration, expected) in [
            ("font: 20px/1.5 sans-serif", 15.),
            ("font-size:20px;line-height:1.5", 15.),
            ("font-size:20px;line-height:calc(24 / 16)", 15.),
            ("font-size:20px;line-height:calc(1.5 * 20px)", 30.),
            (
                "font-size:20px;--leading:calc(1.5 / 1);line-height:var(--leading)",
                15.,
            ),
            ("font-size:20px;line-height:150%", 30.),
            ("font-size:20px;line-height:30px", 30.),
        ] {
            let sheet = css::parse(&format!("div {{ {declaration} }} span {{font-size:10px}}"));
            let map = cascade(&doc, &[sheet]);
            assert_eq!(
                map[&elem(&doc, |e| e.tag == "span")].line_height,
                Some(expected),
                "{declaration}"
            );
        }
    }

    #[test]
    fn line_height_inherits_at_same_font_size() {
        let sheet = css::parse("#wrap { font-size: 20px; line-height: 1.5 }");
        let doc = html::parse(r#"<html><body><div id="wrap"><span>t</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let wrap = elem(&doc, |e| e.id() == Some("wrap"));
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&wrap].line_height, Some(30.0)); // 1.5 × 20
        assert_eq!(map[&span].line_height, Some(30.0)); // inherited ratio at the same size
    }

    #[test]
    fn text_transform_parses_and_inherits() {
        let sheet = css::parse("#wrap { text-transform: uppercase }");
        let doc = html::parse(r#"<html><body><div id="wrap"><span>t</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let wrap = elem(&doc, |e| e.id() == Some("wrap"));
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&wrap].text_transform, TextTransform::Uppercase);
        assert_eq!(map[&span].text_transform, TextTransform::Uppercase);
    }

    #[test]
    fn text_decoration_underline_flag() {
        let sheet = css::parse("#a { text-decoration: underline } #b { text-decoration: line-through } #c { text-decoration: none }");
        let doc = html::parse(
            r#"<html><body><a id="a">x</a><a id="b">y</a><a id="c">z</a></body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        let b = elem(&doc, |e| e.id() == Some("b"));
        let c = elem(&doc, |e| e.id() == Some("c"));
        assert!(map[&a].underline);
        assert!(!map[&a].line_through);
        assert!(map[&b].line_through);
        assert!(!map[&c].underline && !map[&c].line_through);
    }

    #[test]
    fn invalid_decoration_components_preserve_previous_lines() {
        let style = cs_of("<div>test</div>",
            "div { text-decoration: underline 2px wavy rgb(1 2 3); text-decoration: overline diagonal; text-decoration-line: line-through red }",
            |el| el.tag == "div");
        assert!(style.underline);
        assert!(!style.overline && !style.line_through);
        assert_eq!(style.underline_style.thickness, Some(2.));
    }

    #[test]
    fn ancestor_underline_propagates_through_inline_resets_only() {
        let doc = html::parse(
            r#"<div style="color:red;text-decoration:underline">
            <span id="plain"><span style="color:blue;text-decoration:none" id="nested">Link</span></span>
            <span id="atomic" style="display:inline-block">Atomic</span>
            <span id="abs" style="position:absolute">Positioned</span></div>"#,
        );
        let styles = cascade(&doc, &[]);
        let get = |id| &styles[&elem(&doc, |e| e.id() == Some(id))];
        for id in ["plain", "nested"] {
            assert_eq!(get(id).get_property("text-decoration-line"), "none");
            assert!(get(id).propagated_underline.unwrap().propagated);
            assert_eq!(
                get(id).propagated_underline.unwrap().color,
                Some(Rgba {
                    r: 255,
                    g: 0,
                    b: 0,
                    a: 255
                })
            );
        }
        assert!(get("atomic").propagated_underline.is_none());
        assert!(get("abs").propagated_underline.is_none());
    }

    #[test]
    fn underline_longhands_expose_auto_and_inherited_ink_skipping() {
        let doc = html::parse(
            r#"<div id="p" style="text-decoration:underline red 2px;text-decoration-skip-ink:none"><span id="c">word</span></div>"#,
        );
        let map = cascade(&doc, &[]);
        let get = |id| &map[&elem(&doc, |e| e.id() == Some(id))];
        assert_eq!(get("p").get_property("text-decoration-thickness"), "2px");
        assert_eq!(get("c").get_property("text-decoration-thickness"), "auto");
        assert_eq!(get("c").get_property("text-underline-offset"), "auto");
        assert_eq!(get("c").get_property("text-decoration-skip-ink"), "none");
        assert_eq!(get("c").propagated_underline.unwrap().color.unwrap().r, 255);
    }

    #[test]
    fn decoration_inheritance_replaces_link_defaults() {
        let doc = html::parse(
            r#"<a href="/" id="plain">Plain</a>
            <div style="text-decoration:overline line-through;text-decoration-thickness:3px">
            <a href="/" id="copy">Copy</a>
            <a href="/" id="line">Line</a>
            <a href="/" id="reset">Reset</a></div>"#,
        );
        let map=cascade(&doc,&[css::parse("a {text-underline-offset:5px;text-decoration:inherit} #line {text-decoration-thickness:2px;text-decoration-line:inherit} #reset {text-decoration:unset}")]);
        let get = |id| &map[&elem(&doc, |e| e.id() == Some(id))];
        for id in ["plain", "reset"] {
            assert_eq!(get(id).get_property("text-decoration-line"), "none");
            assert!(!get(id).underline && !get(id).overline && !get(id).line_through);
        }
        for id in ["copy", "line"] {
            let s = get(id);
            assert!(!s.underline && s.overline && s.line_through);
            assert_eq!(
                s.get_property("text-decoration-line"),
                "overline line-through"
            );
            assert_eq!(s.underline_style.offset, Some(5.));
        }
        assert_eq!(get("copy").underline_style.thickness, Some(3.));
        assert_eq!(get("line").underline_style.thickness, Some(2.));
    }

    #[test]
    fn ua_inline_text_defaults_cascade() {
        // The UA stylesheet styles inline text elements; verify a representative set reaches
        // the computed style (and is reported by getComputedStyle).
        let doc = html::parse(
            r##"<html><body>
                 <a href="#">link</a>
                 <s>strike</s>
                 <del>del</del>
                 <ins>ins</ins>
                 <mark>mark</mark>
                 <cite>cite</cite>
                 <abbr title="t">abbr</abbr>
                 <sup>2</sup>
                 <sub>2</sub>
                 <small>small</small>
               </body></html>"##,
        );
        let map = cascade(&doc, &[]);
        let g = |tag: &str| {
            let id = elem(&doc, |e| e.tag == tag);
            &map[&id]
        };
        // <a>: blue + underline.
        let a = g("a");
        assert!(a.underline, "a should be underlined");
        assert_eq!(a.color, (0x00, 0x00, 0xee), "a should be link blue");
        assert_eq!(a.get_property("text-decoration"), "underline");
        // <s>/<del>: line-through.
        assert!(g("s").line_through);
        assert!(g("del").line_through);
        assert_eq!(g("s").get_property("text-decoration"), "line-through");
        // <ins>: underline.
        assert!(g("ins").underline);
        // <mark>: yellow bg, black text.
        assert_eq!(g("mark").background_color, Some((0xff, 0xff, 0x00)));
        assert_eq!(g("mark").color, (0, 0, 0));
        assert_eq!(
            g("mark").get_property("background-color"),
            "rgb(255, 255, 0)"
        );
        // <cite>: italic.
        assert!(g("cite").italic);
        // <abbr title>: underline.
        assert!(g("abbr").underline);
        // <sup>/<sub>: smaller font + vertical-align.
        assert!(
            g("sup").font_size < 16.0,
            "sup should be smaller, got {}",
            g("sup").font_size
        );
        assert_eq!(g("sup").vertical_align, VerticalAlign::Super);
        assert_eq!(g("sub").vertical_align, VerticalAlign::Sub);
        assert_eq!(g("sup").get_property("vertical-align"), "super");
        // <small>: smaller font.
        assert!(
            g("small").font_size < 16.0,
            "small should be smaller, got {}",
            g("small").font_size
        );
    }

    #[test]
    fn absolute_font_lengths_and_keyword_steps() {
        for value in ["1in", "6pc", "2.54cm", "25.4mm", "72pt"] {
            assert_eq!(parse_font_size(value, 16.), Some(96.), "{value}");
        }
        for value in ["-0pc", "+0cm", "0mm", "0in"] {
            assert_eq!(parse_font_size(value, 16.), Some(0.), "{value}");
        }
        assert_eq!(parse_font_size("-1in", 16.), None);
        let cs = cs_of(
            "<div><span>x</span></div>",
            "div {font: italic 1in Ahem} span {font-size: inherit}",
            |el| el.tag == "span",
        );
        assert_eq!(cs.font_size, 96.);
        let cs = cs_of(
            "<div><span><em>x</em></span></div>",
            "div {font-size: xx-small} span, em {font-size: larger}",
            |el| el.tag == "em",
        );
        assert_eq!(cs.font_size, 13.);
    }

    #[test]
    fn font_size_relative_keywords() {
        assert_eq!(parse_font_size("smaller", 16.0), Some(16.0 / 1.2));
        assert_eq!(parse_font_size("larger", 10.0), Some(12.0));
    }

    #[test]
    fn q_quote_marks_via_pseudo_content() {
        let doc = html::parse(r#"<html><body><q>quote</q></body></html>"#);
        let map = cascade(&doc, &[]);
        let q = elem(&doc, |e| e.tag == "q");
        let before = map[&q].before.as_ref().expect("q::before should exist");
        let after = map[&q].after.as_ref().expect("q::after should exist");
        assert_eq!(before.content.as_deref(), Some("\u{201C}"));
        assert_eq!(after.content.as_deref(), Some("\u{201D}"));
    }

    #[test]
    fn opacity_clamps_to_unit_range() {
        let sheet = css::parse("#a { opacity: 0.5 } #b { opacity: 2 } #c { opacity: -1 }");
        let doc = html::parse(
            r#"<html><body><div id="a"></div><div id="b"></div><div id="c"></div></body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.id() == Some("a"));
        let b = elem(&doc, |e| e.id() == Some("b"));
        let c = elem(&doc, |e| e.id() == Some("c"));
        assert_eq!(map[&a].opacity, 0.5);
        assert_eq!(map[&b].opacity, 1.0);
        assert_eq!(map[&c].opacity, 0.0);
    }

    #[test]
    fn border_radius_one_and_four_values() {
        assert_eq!(parse_border_radius("8px"), Some(8.0));
        // four values → first is used uniformly
        assert_eq!(parse_border_radius("4px 8px 12px 16px"), Some(4.0));
        // elliptical syntax: use horizontal radii before `/`
        assert_eq!(parse_border_radius("10px / 20px"), Some(10.0));
        assert_eq!(parse_border_radius_pct("50%"), Some(0.5));

        let sheet = css::parse("div { border-radius: 25% }");
        let doc = html::parse("<html><body><div></div></body></html>");
        let map = cascade(&doc, &[sheet]);
        let div = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&div].border_radius_pct, Some(0.25));
        assert_eq!(map[&div].get_property("border-radius"), "25%");
    }

    #[test]
    fn explicit_radius_inheritance_preserves_length_or_percentage() {
        let doc = html::parse("<div><p><b></b></p><i></i></div><section><span></span></section>");
        let sheet = css::parse(
            "div {border-radius:26px} section {border-radius:25%}
            p {border-radius:50%} span {border-radius:12px}
            p, b, span {border-radius:INHERIT}",
        );
        let map = cascade(&doc, &[sheet]);
        let radius = |tag: &str| map[&elem(&doc, |e| e.tag == tag)].get_property("border-radius");
        assert_eq!(radius("p"), "26px");
        assert_eq!(radius("b"), "26px");
        assert_eq!(radius("span"), "25%");
        assert_eq!(radius("i"), "0px");
    }

    #[test]
    fn gradient_pixel_stops_remain_absolute_until_paint() {
        let g = parse_gradient(
            "linear-gradient(to right, red 20px, blue 80px)",
            (0, 0, 0),
            (0, 0, 0),
        )
        .unwrap();
        let Gradient::Linear { stops, .. } = g else {
            panic!("expected linear gradient");
        };
        assert_eq!((stops[0].pos, stops[0].px), (0.0, 20.0));
        assert_eq!((stops[1].pos, stops[1].px), (0.0, 80.0));
    }

    #[test]
    fn opacity_does_not_inherit() {
        let sheet = css::parse("#wrap { opacity: 0.5 }");
        let doc = html::parse(r#"<html><body><div id="wrap"><span>t</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].opacity, 1.0);
    }

    // --- Math functions: min/max/clamp/calc -------------------------------------------------

    #[test]
    fn eval_min_max_clamp() {
        assert_eq!(eval_length("min(10px, 20px)", 16.0), Some(10.0));
        assert_eq!(eval_length("max(10px, 20px, 5px)", 16.0), Some(20.0));
        // clamped up to lo
        assert_eq!(eval_length("clamp(5px, 2px, 10px)", 16.0), Some(5.0));
        // value within range
        assert_eq!(eval_length("clamp(5px, 8px, 10px)", 16.0), Some(8.0));
        // clamped down to hi
        assert_eq!(eval_length("clamp(5px, 80px, 10px)", 16.0), Some(10.0));
    }

    #[test]
    fn eval_calc_precedence_and_units() {
        // 2rem(32) + 10px = 42
        assert_eq!(eval_length("calc(2rem + 10px)", 16.0), Some(42.0));
        // precedence: 2 + 3*4px = 14
        assert_eq!(eval_length("calc(2px + 3 * 4px)", 16.0), Some(14.0));
        // parens override precedence: (2 + 3) * 4 = 20
        assert_eq!(eval_length("calc((2px + 3px) * 4)", 16.0), Some(20.0));
        // em resolves against the passed font size
        assert_eq!(eval_length("calc(2em)", 10.0), Some(20.0));
        // vw = 1280/100 * 10 = 128
        assert_eq!(eval_length("calc(10vw)", 16.0), Some(128.0));
    }

    #[test]
    fn eval_nested_functions() {
        // calc(1px*100) = 100, clamped to [1rem=16, 50] → 50
        assert_eq!(
            eval_length("clamp(1rem, calc(1px * 100), 50px)", 16.0),
            Some(50.0)
        );
        // nested min inside max
        assert_eq!(eval_length("max(min(30px, 10px), 5px)", 16.0), Some(10.0));
    }

    #[test]
    fn eval_unknown_falls_back_to_none() {
        assert_eq!(eval_length("calc(2px + 3foo)", 16.0), None); // unknown unit
        assert_eq!(eval_length("min()", 16.0), None);
        assert_eq!(eval_length("calc(1px /)", 16.0), None); // malformed
        assert_eq!(eval_length("clamp(1px, 2px)", 16.0), None); // wrong arity
    }

    #[test]
    fn plain_lengths_still_parse_identically() {
        assert_eq!(parse_length("12px"), Some(12.0));
        assert_eq!(parse_length("0"), Some(0.0));
        assert_eq!(parse_length("50%"), None);
        // math wired into parse_length
        assert_eq!(parse_length("min(10px, 20px)"), Some(10.0));
        assert_eq!(parse_length("calc(2rem + 10px)"), Some(42.0));
    }

    #[test]
    fn font_size_clamp_resolves_on_node() {
        let sheet = css::parse("p { font-size: clamp(10px, 2vw, 30px) }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        // 2vw = 25.6, within [10,30] → 25.6
        assert!(
            (map[&p].font_size - 25.6).abs() < 0.01,
            "got {}",
            map[&p].font_size
        );
    }

    #[test]
    fn nested_percentage_math_waits_for_container_width() {
        let sheet = css::parse(
            "div{width:calc((100% / 9) - (8px));max-width:min(970px,90%);min-width:max(5%,10px)}",
        );
        let doc = html::parse("<div></div>");
        let map = cascade(&doc, &[sheet]);
        let d = &map[&elem(&doc, |e| e.tag == "div")];
        assert!((d.resolve_width(450.).unwrap() - 42.).abs() < 0.001);
        assert_eq!(d.max_width.unwrap().resolve(500.), 450.);
        assert_eq!(d.max_width.unwrap().resolve(1400.), 970.);
        assert_eq!(d.min_width.unwrap().resolve(100.), 10.);
    }

    #[test]
    fn width_calc_resolves_on_node() {
        let sheet = css::parse("div { width: calc(100px + 1rem) }");
        let doc = html::parse(r#"<html><body><div>t</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&d].width, Some(116.0));
    }

    #[test]
    fn max_width_max_function_resolves() {
        let sheet = css::parse("div { max-width: max(200px, 50px) }");
        let doc = html::parse(r#"<html><body><div>t</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&d].max_width, Some(SizeConstraint::Px(200.0)));
    }

    // --- Container queries -------------------------------------------------------------------

    #[test]
    fn container_min_width_rule_applies_at_assumed_width() {
        // 400px <= assumed container width (1000px) → applies.
        let sheet = css::parse("@container (min-width: 400px) { p { color: #00ff00 } }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 255, 0));
    }

    #[test]
    fn container_min_width_above_assumed_does_not_apply() {
        let sheet = css::parse(
            "p { color: #ff0000 } @container (min-width: 5000px) { p { color: #00ff00 } }",
        );
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        // 5000px > 1000px assumed container width → rule does not apply: stays red.
        assert_eq!(map[&p].color, (255, 0, 0));
    }

    #[test]
    fn container_unrecognized_condition_is_permissive() {
        // An aspect/orientation-style condition we don't model → rule still applies.
        let sheet = css::parse("@container (orientation: landscape) { p { color: #00ff00 } }");
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 255, 0));
    }

    #[test]
    fn box_props_do_not_inherit() {
        let sheet = css::parse("#wrap { margin: 30px; padding: 10px; width: 300px }");
        let doc =
            html::parse(r#"<html><body><div id="wrap"><span>child</span></div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].margin, Edges::default());
        assert_eq!(map[&span].padding, Edges::default());
        assert_eq!(map[&span].width, None);
    }

    /// Brute-force reference: for one element, the set of `(origin, order, max_specificity)`
    /// the *original* O(all-rules) scan would have produced — one entry per rule, max
    /// specificity over its comma selectors, media/container gated, exactly as the pre-index
    /// code did. Used to cross-check the index produces the identical match set.
    fn naive_matches(
        doc: &dom::Document,
        nid: dom::NodeId,
        ua: &css::Stylesheet,
        author: &[css::Stylesheet],
    ) -> Vec<(u8, usize, u32)> {
        let mut out = Vec::new();
        let mut order = 0usize;
        for rule in ua.rules.iter() {
            if media_applies(rule.media.as_deref()) && container_applies(rule.container.as_deref())
            {
                if let Some(spec) = rule_specificity(&rule.selectors, doc, nid) {
                    out.push((0u8, order, spec));
                }
            }
            order += 1;
        }
        for sheet in author {
            for rule in sheet.rules.iter() {
                if media_applies(rule.media.as_deref())
                    && container_applies(rule.container.as_deref())
                {
                    if let Some(spec) = rule_specificity(&rule.selectors, doc, nid) {
                        out.push((1u8, order, spec));
                    }
                }
                order += 1;
            }
        }
        out.sort();
        out
    }

    /// The same query the indexed cascade runs, surfaced as `(origin, order, max_spec)` so it
    /// can be compared against `naive_matches`.
    fn indexed_matches(
        doc: &dom::Document,
        nid: dom::NodeId,
        el: &dom::ElementData,
        index: &SelectorIndex,
    ) -> Vec<(u8, usize, u32)> {
        let mut best: HashMap<usize, (u8, u32)> = HashMap::new();
        let mut consider = |e: &Entry| {
            if complex_matches(doc, nid, &e.compiled.selector) {
                best.entry(e.order)
                    .and_modify(|(_, s)| *s = (*s).max(e.compiled.specificity))
                    .or_insert((e.origin, e.compiled.specificity));
            }
        };
        if let Some(id) = el.id() {
            if let Some(b) = index.by_id.get(id) {
                for e in b {
                    consider(e);
                }
            }
        }
        for class in el.classes() {
            if let Some(b) = index.by_class.get(class) {
                for e in b {
                    consider(e);
                }
            }
        }
        if let Some(b) = index.by_type.get(&el.tag.to_lowercase()) {
            for e in b {
                consider(e);
            }
        }
        for e in index.attribute_entries(el) {
            consider(e);
        }
        for e in &index.universal {
            consider(e);
        }
        let mut out: Vec<_> = best
            .into_iter()
            .map(|(order, (origin, spec))| (origin, order, spec))
            .collect();
        out.sort();
        out
    }

    #[test]
    fn indexed_match_set_equals_naive_for_varied_selectors() {
        // Exercise id / class / type / universal / :root / multi-class / comma / div.foo.
        let sheet = css::parse(
            "* { color: #111111 }
             :root { color: #222222 }
             div { color: #333333 }
             .foo { color: #444444 }
             div.foo { color: #555555 }
             .foo.bar { color: #666666 }
             #hero, .promo { color: #777777 }
             #hero { font-size: 20px }
             p, .foo, #hero { letter-spacing: 1px }
             a > b { color: #888888 }
             [data-x] { color: #999999 }
             [DATA-X=on][title] { color: red }",
        );
        let ua = user_agent_stylesheet();
        let author = [sheet];
        let index = SelectorIndex::build(&ua, &author);

        let doc = html::parse(
            r#"<html><body>
                 <div id="hero" data-x="on" title="test" class="foo bar promo">A</div>
                 <div class="foo">B</div>
                 <p class="promo">C</p>
                 <span>D</span>
                 <a><b>E</b></a>
               </body></html>"#,
        );
        // Check every element in the tree, not just a handful.
        fn walk(doc: &dom::Document, id: dom::NodeId, out: &mut Vec<dom::NodeId>) {
            if let NodeData::Element(_) = &doc.get(id).data {
                out.push(id);
            }
            for &c in &doc.get(id).children {
                walk(doc, c, out);
            }
        }
        let mut ids = Vec::new();
        walk(&doc, doc.root(), &mut ids);
        assert!(ids.len() >= 7);
        for id in ids {
            if let NodeData::Element(el) = &doc.get(id).data {
                assert_eq!(
                    indexed_matches(&doc, id, el, &index),
                    naive_matches(&doc, id, &ua, &author),
                    "match set diverged for <{}>",
                    el.tag
                );
            }
        }
    }

    #[test]
    fn varied_selector_cascade_values() {
        let sheet = css::parse(
            ":root { color: #010101 }
             * { letter-spacing: 0 }
             div { color: #020202 }
             .foo { color: #030303 }
             div.foo { color: #0a0b0c }
             .foo.bar { font-size: 21px }
             #hero, .promo { font-weight: bold }",
        );
        let doc = html::parse(
            r#"<html><body>
                 <div id="hero" class="foo bar promo">A</div>
                 <div class="foo">B</div>
                 <span class="bar">C</span>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        // <div id=hero class="foo bar promo">: div.foo (spec 11) beats .foo (10) and div (1)
        // → color #0a0b0c; .foo.bar sets font-size 21; #hero/.promo → bold.
        let hero = elem(&doc, |e| e.id() == Some("hero"));
        assert_eq!(map[&hero].color, (10, 11, 12));
        assert_eq!(map[&hero].font_size, 21.0);
        assert!(map[&hero].is_bold());
        // <div class="foo">: div.foo doesn't match (needs tag div — it does), wait it's a div
        // so div.foo matches → #0a0b0c too.
        // <span class="bar">: only `*` and `.foo.bar` (no, needs foo) — none color it, so it
        // inherits the author color from :root through body.
        let span = elem(&doc, |e| e.tag == "span");
        assert_eq!(map[&span].color, (1, 1, 1));
        assert!(!span_is_bold(&map, &doc));
    }

    fn span_is_bold(map: &HashMap<dom::NodeId, ComputedStyle>, doc: &dom::Document) -> bool {
        let span = elem(doc, |e| e.tag == "span");
        map[&span].is_bold()
    }

    // ====================================================================================
    // Complex selector engine tests
    // ====================================================================================

    /// Find the nth (0-based) element matching a predicate, depth-first.
    fn elem_nth(
        doc: &dom::Document,
        n: usize,
        pred: impl Fn(&dom::ElementData) -> bool,
    ) -> dom::NodeId {
        fn walk(
            doc: &dom::Document,
            id: dom::NodeId,
            pred: &dyn Fn(&dom::ElementData) -> bool,
            out: &mut Vec<dom::NodeId>,
        ) {
            if let NodeData::Element(e) = &doc.get(id).data {
                if pred(e) {
                    out.push(id);
                }
            }
            for &c in &doc.get(id).children {
                walk(doc, c, pred, out);
            }
        }
        let mut out = Vec::new();
        walk(doc, doc.root(), &pred, &mut out);
        out[n]
    }

    fn red() -> (u8, u8, u8) {
        (255, 0, 0)
    }

    #[test]
    fn descendant_combinator() {
        let sheet = css::parse(".a .b { color: red }");
        let doc = html::parse(
            r#"<html><body>
                 <div class="a"><div><span class="b">x</span></div></div>
                 <span class="b">y</span>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let inside = elem_nth(&doc, 0, |e| e.classes().any(|c| c == "b"));
        let outside = elem_nth(&doc, 1, |e| e.classes().any(|c| c == "b"));
        assert_eq!(map[&inside].color, red());
        assert_ne!(map[&outside].color, red());
    }

    #[test]
    fn child_combinator() {
        let sheet = css::parse(".a > .b { color: red }");
        let doc = html::parse(
            r#"<html><body>
                 <div class="a"><span class="b">direct</span></div>
                 <div class="a"><div><span class="b">grand</span></div></div>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let direct = elem_nth(&doc, 0, |e| e.classes().any(|c| c == "b"));
        let grand = elem_nth(&doc, 1, |e| e.classes().any(|c| c == "b"));
        assert_eq!(map[&direct].color, red());
        assert_ne!(map[&grand].color, red());
    }

    #[test]
    fn adjacent_sibling_combinator() {
        let sheet = css::parse(".a + .b { color: red }");
        let doc = html::parse(
            r#"<html><body>
                 <span class="a">a</span><span class="b">adjacent</span>
                 <span class="x">gap</span><span class="b">notadjacent</span>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let adj = elem_nth(&doc, 0, |e| e.classes().any(|c| c == "b"));
        let notadj = elem_nth(&doc, 1, |e| e.classes().any(|c| c == "b"));
        assert_eq!(map[&adj].color, red());
        assert_ne!(map[&notadj].color, red());
    }

    #[test]
    fn general_sibling_combinator() {
        let sheet = css::parse(".a ~ .b { color: red }");
        let doc = html::parse(
            r#"<html><body>
                 <span class="a">a</span><span class="x">x</span><span class="b">after</span>
                 <div><span class="b">nested-before-no-a</span></div>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let after = elem_nth(&doc, 0, |e| e.classes().any(|c| c == "b"));
        let nested = elem_nth(&doc, 1, |e| e.classes().any(|c| c == "b"));
        assert_eq!(map[&after].color, red());
        assert_ne!(map[&nested].color, red());
    }

    #[test]
    fn nth_child_and_structural() {
        let sheet = css::parse(
            "li:nth-child(2) { color: red }
             li:first-child { font-weight: bold }
             li:last-child { font-style: italic }
             li:nth-child(odd) { letter-spacing: 3px }",
        );
        let doc =
            html::parse(r#"<html><body><ul><li>1</li><li>2</li><li>3</li></ul></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let li1 = elem_nth(&doc, 0, |e| e.tag == "li");
        let li2 = elem_nth(&doc, 1, |e| e.tag == "li");
        let li3 = elem_nth(&doc, 2, |e| e.tag == "li");
        assert_eq!(map[&li2].color, red()); // nth-child(2)
        assert!(map[&li1].is_bold()); // first-child
        assert!(map[&li3].italic); // last-child
        assert_eq!(map[&li1].letter_spacing, 3.0); // odd → 1
        assert_eq!(map[&li3].letter_spacing, 3.0); // odd → 3
        assert_eq!(map[&li2].letter_spacing, 0.0); // even → not odd
    }

    #[test]
    fn only_child_and_of_type() {
        let sheet = css::parse(
            "p:only-child { color: red }
             span:first-of-type { font-weight: bold }",
        );
        let doc = html::parse(
            r#"<html><body>
                 <div><p>solo</p></div>
                 <div><p>a</p><p>b</p></div>
                 <div><span>s1</span><em>e</em><span>s2</span></div>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let solo = elem_nth(&doc, 0, |e| e.tag == "p");
        let paired = elem_nth(&doc, 1, |e| e.tag == "p");
        assert_eq!(map[&solo].color, red());
        assert_ne!(map[&paired].color, red());
        let s1 = elem_nth(&doc, 0, |e| e.tag == "span");
        let s2 = elem_nth(&doc, 1, |e| e.tag == "span");
        assert!(map[&s1].is_bold());
        assert!(!map[&s2].is_bold());
    }

    #[test]
    fn type_selector_case_depends_on_the_document_parser() {
        let source = "<html xmlns='http://www.w3.org/1999/xhtml'><body><p>text</p></body></html>";
        for (doc, matches) in [
            (html::parse(source), true),
            (html::parse_xml(source), false),
        ] {
            let styles = cascade(&doc, &[css::parse("P { color: red }")]);
            let p = elem_nth(&doc, 0, |e| e.tag == "p");
            assert_eq!(styles[&p].color == red(), matches);
        }
    }

    #[test]
    fn attribute_string_line_continuations_are_ignored() {
        let doc = html::parse("<p title='one two'>text</p>");
        let sheet = css::parse(
            r"p[title='one\
 two'] { color: red }",
        );
        let p = elem_nth(&doc, 0, |e| e.tag == "p");
        assert_eq!(cascade(&doc, &[sheet])[&p].color, red());
    }

    #[test]
    fn ignored_rules_do_not_close_the_import_section() {
        let source = "@media; @page; # {} :unknown {} @import 'a.css'; p {} @import 'b.css';";
        assert_eq!(stylesheet_imports(source), [("a.css".to_owned(), None)]);
    }

    #[test]
    fn invalid_selector_discards_its_entire_rule() {
        let doc = html::parse("<p data-x='1'>word</p>");
        let sheet = css::parse(
            r"p, [data-x=1] { color: red }
              [data-x=\31] { font-weight: bold }",
        );
        let styles = cascade(&doc, &[sheet]);
        let p = elem_nth(&doc, 0, |e| e.tag == "p");
        assert_ne!(styles[&p].color, red());
        assert!(styles[&p].is_bold());
    }

    #[test]
    fn attribute_selectors() {
        let sheet = css::parse(
            "[data-x] { color: red }
             input[type=text] { font-weight: bold }
             a[href^=\"https\"] { font-style: italic }
             [class~=foo] { letter-spacing: 2px }
             [type=TEXT i] { text-decoration: underline }",
        );
        let doc = html::parse(
            r#"<html><body>
                 <div data-x="1">x</div>
                 <input type="text">
                 <a href="https://example.com">link</a>
                 <a href="http://nope.com">nope</a>
                 <span class="foo bar">word</span>
                 <input type="TEXT">
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let dx = elem_nth(&doc, 0, |e| e.attrs.contains_key("data-x"));
        assert_eq!(map[&dx].color, red());
        let inp = elem_nth(&doc, 0, |e| e.tag == "input");
        assert!(map[&inp].is_bold());
        let a_https = elem_nth(&doc, 0, |e| e.tag == "a");
        let a_http = elem_nth(&doc, 1, |e| e.tag == "a");
        assert!(map[&a_https].italic);
        assert!(!map[&a_http].italic);
        let foo = elem_nth(&doc, 0, |e| e.classes().any(|c| c == "foo"));
        assert_eq!(map[&foo].letter_spacing, 2.0);
        // case-insensitive [type=TEXT i] matches both lowercase and uppercase type.
        let inp_upper = elem_nth(&doc, 1, |e| e.tag == "input");
        assert!(map[&inp].underline);
        assert!(map[&inp_upper].underline);
    }

    #[test]
    fn state_checked_and_disabled() {
        let sheet = css::parse(
            "input:checked { color: red }
             button:disabled { font-weight: bold }
             input:enabled { font-style: italic }",
        );
        let doc = html::parse(
            r#"<html><body>
                 <input type="checkbox" checked>
                 <input type="checkbox">
                 <button disabled>b</button>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let checked = elem_nth(&doc, 0, |e| e.tag == "input");
        let unchecked = elem_nth(&doc, 1, |e| e.tag == "input");
        assert_eq!(map[&checked].color, red());
        assert_ne!(map[&unchecked].color, red());
        assert!(map[&unchecked].italic); // :enabled (no disabled attr)
        let btn = elem_nth(&doc, 0, |e| e.tag == "button");
        assert!(map[&btn].is_bold());
    }

    #[test]
    fn hover_and_focus_via_interaction_state() {
        let sheet = css::parse(
            ".btn:hover { color: red }
             .field:focus { font-weight: bold }",
        );
        let doc = html::parse(
            r#"<html><body>
                 <a class="btn"><span>label</span></a>
                 <input class="field">
               </body></html>"#,
        );
        let btn = elem(&doc, |e| e.classes().any(|c| c == "btn"));
        let label = elem(&doc, |e| e.tag == "span");
        let field = elem(&doc, |e| e.classes().any(|c| c == "field"));

        // Hover the inner span: `.btn:hover` should match the ancestor `.btn` too.
        set_interaction_state(Some(label.0), None);
        let map = cascade(&doc, std::slice::from_ref(&sheet));
        assert_eq!(map[&btn].color, red());

        // Focus the field.
        set_interaction_state(None, Some(field.0));
        let map = cascade(&doc, std::slice::from_ref(&sheet));
        assert!(map[&field].is_bold());

        // Clear state: neither matches.
        set_interaction_state(None, None);
        let map = cascade(&doc, &[sheet]);
        assert_ne!(map[&btn].color, red());
        assert!(!map[&field].is_bold());
    }

    #[test]
    fn same_document_links_keep_unvisited_layout_and_computed_style() {
        for href in ["", "#", "#section"] {
            let doc = html::parse(&format!("<a href='{href}'>Menu</a>"));
            let link = elem(&doc, |e| e.tag == "a");
            let sheets = [css::parse(
                "a:link { display:inline-block; color:green } a:visited { display:none; color:red; background:magenta }",
            )];
            let styles = cascade(&doc, &sheets);
            assert_eq!(styles[&link].display, Display::InlineBlock);
            assert_eq!(styles[&link].color, (0, 128, 0));
        }
    }

    #[test]
    fn embedded_link_color_is_paint_only() {
        let mut doc = html::parse("<iframe src='next'></iframe><a href='next'>link</a>");
        let link = elem(&doc, |e| e.tag == "a");
        let frame = elem(&doc, |e| e.tag == "iframe");
        std::sync::Arc::make_mut(&mut doc.embedded_documents).insert(frame, "next".into());
        let sheets = [css::parse(
            "a:link {color:red} a:visited {color:lime; display:none}",
        )];
        let mut styles = cascade(&doc, &sheets);
        assert_eq!(styles[&link].color, (255, 0, 0));
        apply_embedded_link_colors(&doc, &sheets, &mut styles);
        assert_eq!(styles[&link].color, (0, 255, 0));
        assert_ne!(styles[&link].display, Display::None);
        assert_eq!(cascade(&doc, &sheets)[&link].color, (255, 0, 0));
    }

    #[test]
    fn escaped_final_space_is_part_of_the_id() {
        let sheet = css::parse(r"#\  { position:fixed; color:transparent; color:hsla(0,0,0,1) }");
        let doc = html::parse("<div id=' '></div>");
        let styles = cascade(&doc, &[sheet]);
        let div = &styles[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(div.position, Position::Fixed);
        assert_eq!(div.color_alpha, 0);
    }

    #[test]
    fn escaped_identifiers_in_author_rules() {
        let sheet = css::parse(
            r".row:not(#\#):not(#\#) { display: flex }
            .row { display: block }
            .a\:b.\31 23.x\+y.c\,d { color: red }",
        );
        let doc =
            html::parse(r##"<div class="row a:b 123 x+y c,d"></div><p class="row" id="#"></p>"##);
        let styles = cascade(&doc, &[sheet]);
        let row = &styles[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(row.display, Display::Flex);
        assert_eq!(row.color, (255, 0, 0));
        assert_eq!(
            styles[&elem(&doc, |e| e.tag == "p")].display,
            Display::Block
        );
        assert!(compile_selector(".bad\\").is_none());
    }

    #[test]
    fn has_results_refresh_between_cascades_and_across_anchors() {
        let mut doc = html::parse(
            "<section><i class=sale></i><b></b><b></b></section><section><b></b></section>",
        );
        let sheets = [css::parse(
            "section:has(.sale) b {width: 20px} section:not(:has(.sale)) b {width: 10px}",
        )];
        let widths = |doc: &dom::Document| {
            let styles = cascade(doc, &sheets);
            (0..doc.len())
                .map(dom::NodeId)
                .filter(
                    |&id| matches!(&doc.get(id).data, dom::NodeData::Element(el) if el.tag == "b"),
                )
                .map(|id| styles[&id].width.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(widths(&doc), [20., 20., 10.]);
        let marker = elem(&doc, |e| e.tag == "i");
        if let dom::NodeData::Element(el) = &mut doc.get_mut(marker).data {
            el.attrs.clear();
        }
        assert_eq!(widths(&doc), [10., 10., 10.]);
    }

    #[test]
    fn has_sibling_cursor_agrees_with_individual_matches() {
        let rows = "<i></i> text <!-- skip --><i class=hit></i><i></i>".repeat(12);
        let doc = html::parse(&format!("<main>{rows}</main><aside>{rows}</aside>"));
        let candidates = query_descendants(&doc, doc.root(), "i", None).unwrap();
        for sel in [
            "i:has(+ .hit)",
            "i:has(~ .hit)",
            "i:has(~ .missing)",
            "i:has(~ .missing, + .hit)",
            "i:not(:has(+ .hit))",
        ] {
            let expected: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|&id| element_matches(&doc, id, sel) == Some(true))
                .collect();
            let snapshot = query_snapshot(&doc, doc.root(), sel, None).unwrap();
            assert!(snapshot.tree_only);
            assert_eq!(snapshot.nodes, expected, "{sel}");
            let compiled = parse_complex(sel).unwrap();
            let cache = HasCache::default();
            for &id in candidates.iter().rev() {
                assert_eq!(
                    match_selector(&doc, id, &compiled, Some(&cache)),
                    expected.contains(&id),
                    "backtracking on {sel} at {id:?}"
                );
            }
        }
        for sel in [
            "main:has(:focus)",
            "aside:not(:has(:checked))",
            ":is(:target, i)",
        ] {
            assert!(
                !query_snapshot(&doc, doc.root(), sel, None)
                    .unwrap()
                    .tree_only
            );
        }
    }

    #[test]
    fn matches_rejects_unknown_pseudos_except_in_forgiving_lists() {
        let doc = html::parse("<input>");
        let id = elem(&doc, |e| e.tag == "input");
        for sel in [":input", "input, :unknown", ":not(:unknown)"] {
            assert_eq!(element_matches(&doc, id, sel), None, "{sel}");
        }
        assert_eq!(
            element_matches(&doc, id, ":is(:unknown, input)"),
            Some(true)
        );
    }

    #[test]
    fn has_relative_selectors_follow_the_anchor() {
        let doc = html::parse("<main class=cover><i></i> text <b><em></em></b></main><aside></aside><footer></footer>");
        let id = elem(&doc, |e| e.tag == "main");
        for sel in [
            ":has(i + b)",
            ":has(> b > em)",
            ":has(em)",
            ":has(+ aside)",
            ":has(.missing, ~ footer)",
        ] {
            assert_eq!(element_matches(&doc, id, sel), Some(true), "{sel}");
        }
        for sel in [
            ".cover:not(.cover:has(i + b))",
            ":has(> em)",
            ":has(+ footer)",
            ":has(body em)",
            ":has(b + i)",
        ] {
            assert_eq!(element_matches(&doc, id, sel), Some(false), "{sel}");
        }
        assert_eq!(
            compile_selector("main:has(.item, > #id)")
                .unwrap()
                .specificity,
            10001
        );
        for sel in [":has()", ":has(::before)", ":has(:not(:has(em)))"] {
            assert!(compile_selector(sel).is_none(), "{sel}");
        }
    }

    #[test]
    fn functional_not_is_where() {
        let sheet = css::parse(
            "div:not(.x) { color: red }
             :is(.a, .b) { font-weight: bold }
             :where(.c) { font-style: italic }",
        );
        let doc = html::parse(
            r#"<html><body>
                 <div>plain</div>
                 <div class="x">excluded</div>
                 <div class="a">isa</div>
                 <div class="c">wherec</div>
               </body></html>"#,
        );
        let map = cascade(&doc, &[sheet]);
        let plain = elem_nth(&doc, 0, |e| e.tag == "div");
        let excluded = elem_nth(&doc, 0, |e| e.tag == "div" && e.classes().any(|c| c == "x"));
        let isa = elem(&doc, |e| e.classes().any(|c| c == "a"));
        let wherec = elem(&doc, |e| e.classes().any(|c| c == "c"));
        assert_eq!(map[&plain].color, red()); // :not(.x) matches a plain div
        assert_ne!(map[&excluded].color, red()); // .x excluded
        assert!(map[&isa].is_bold()); // :is(.a, .b)
        assert!(map[&wherec].italic); // :where(.c)
    }

    #[test]
    fn specificity_id_class_type_and_not() {
        // #id beats .cls beats tag.
        assert!(
            compile_selector("#x").unwrap().specificity
                > compile_selector(".c").unwrap().specificity
        );
        assert!(
            compile_selector(".c").unwrap().specificity
                > compile_selector("p").unwrap().specificity
        );
        // :not(#x) carries id-level specificity.
        assert_eq!(
            compile_selector("div:not(#x)").unwrap().specificity,
            compile_selector("#x").unwrap().specificity
                + compile_selector("div").unwrap().specificity
        );
        // :where() contributes ZERO specificity (only the type counts here).
        assert_eq!(
            compile_selector("div:where(.a.b.c)").unwrap().specificity,
            compile_selector("div").unwrap().specificity
        );
    }

    #[test]
    fn where_zero_specificity_loses_to_class() {
        // `:where(.hi)` adds 0 specificity, so a plain `.lo` (class) should win on source order
        // when both target the same element and `.lo` comes later.
        let sheet = css::parse(
            ":where(.hi) { color: blue }
             .lo { color: red }",
        );
        let doc = html::parse(r#"<html><body><p class="hi lo">t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        // Equal specificity (0 vs 10) → .lo (10) wins → red.
        assert_eq!(map[&p].color, red());
    }

    #[test]
    fn pseudo_element_does_not_apply_to_originating_element() {
        // `::before { color: red }` styles the pseudo, NOT the element: `p` itself stays blue.
        // And with no `content`, no pseudo box is generated at all.
        let sheet = css::parse(
            "p::before { color: red }
             p { color: blue }",
        );
        let doc = html::parse(r#"<html><body><p>t</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let p = elem(&doc, |e| e.tag == "p");
        assert_eq!(map[&p].color, (0, 0, 255)); // only `p { blue }` applied to the element
        assert!(map[&p].before.is_none()); // no `content` → no generated box
                                           // The compile step now KEEPS pseudo-elements (routing them to ::before/::after).
        assert_eq!(
            compile_selector("p::before").unwrap().pseudo_element,
            Some(PseudoElement::Before)
        );
        assert_eq!(
            compile_selector("div::after").unwrap().pseudo_element,
            Some(PseudoElement::After)
        );
    }

    #[test]
    fn first_line_foreground_resolves_independently_of_block_color() {
        let cs = cs_of(
            "<div>Text</div>",
            "div { color: red } div:FiRsT-LiNe { color: green; background: blue }",
            |el| el.tag == "div",
        );
        assert_eq!(cs.color, red());
        assert_eq!(
            cs.first_line_background,
            Some(Rgba {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            })
        );
        assert_eq!(
            cs.first_line_color,
            Some(Rgba {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn first_letter_cascades_without_generated_content() {
        let doc = html::parse("<div id=lead>“Test”</div>");
        let sheet = css::parse("div { color: blue; --accent: green } #lead:first-letter { color: var(--accent) } div::first-letter { color: red; font-size: 36px }");
        let map = cascade(&doc, &[sheet]);
        let div = &map[&elem(&doc, |e| e.tag == "div")];
        let letter = div.first_letter.as_ref().unwrap();
        assert_eq!(letter.color, (0, 128, 0));
        assert_eq!(letter.font_size, 36.);
        assert_eq!(div.color, (0, 0, 255));
        assert!(letter.content.is_none());
    }

    #[test]
    fn generated_icon_font_obeys_declaration_priority() {
        let sheet = css::parse(
            r#".icon:before { font-family:icons!important; font-weight:400!important }
            i.icon::before { content:"→"; font-family:serif; font-weight:700 }"#,
        );
        let doc = html::parse(r#"<i class="icon"></i>"#);
        let map = cascade(&doc, &[sheet]);
        let i = elem(&doc, |e| e.tag == "i");
        let before = map[&i].before.as_ref().unwrap();
        assert_eq!(before.font_family.as_deref(), Some("icons"));
        assert_eq!(before.font_weight, 400.);
    }

    #[test]
    fn generated_ratio_spacer_does_not_inherit_float_or_padding() {
        let sheet = css::parse(
            r#"div{float:left;clear:both;padding:10%}div:before{display:block;content:"";width:100%;padding-top:56.25%}"#,
        );
        let doc = html::parse("<div></div>");
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        let before = map[&d].before.as_ref().unwrap();
        assert_eq!(before.float, Float::None);
        assert_eq!(before.clear, Clear::None);
        assert_eq!(before.padding_pct.top, 0.5625);
        assert_eq!(before.padding_pct.bottom, 0.);
    }

    #[test]
    fn pseudo_element_before_generates_content() {
        let sheet = css::parse(r#".x::before { content: "→" } p { color: blue }"#);
        let doc = html::parse(r#"<html><body><div class="x">hi</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        let before = map[&d].before.as_ref().expect("::before box");
        assert_eq!(before.content.as_deref(), Some("→"));
        assert!(map[&d].after.is_none());
    }

    #[test]
    fn pseudo_element_empty_and_none_generate_no_or_empty_box() {
        let sheet = css::parse(
            r#"div::after { content: "" }
               span::after { content: none }"#,
        );
        let doc = html::parse(r#"<html><body><div>d</div><span>s</span></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        let s = elem(&doc, |e| e.tag == "span");
        // Empty string → a box with empty content (still Some, so styling could show).
        assert_eq!(map[&d].after.as_ref().unwrap().content.as_deref(), Some(""));
        // `content: none` → no box at all.
        assert!(map[&s].after.is_none());
    }

    #[test]
    fn generated_text_excludes_alternative_text_but_retains_quoted_slashes() {
        let sheet = css::parse(
            r#"div::before { content: "✦"/"" }
               div::after { content: "1/2" / "one half" }"#,
        );
        let doc = html::parse("<div></div>");
        let styles = cascade(&doc, &[sheet]);
        let style = &styles[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(style.before.as_ref().unwrap().content.as_deref(), Some("✦"));
        assert_eq!(
            style.after.as_ref().unwrap().content.as_deref(),
            Some("1/2")
        );
    }

    #[test]
    fn pseudo_element_content_attr() {
        let sheet = css::parse("div::before { content: attr(data-label) }");
        let doc = html::parse(r#"<html><body><div data-label="Note">x</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(
            map[&d].before.as_ref().unwrap().content.as_deref(),
            Some("Note")
        );
    }

    #[test]
    fn pseudo_element_carries_distinct_paint_style() {
        let sheet = css::parse(
            r#"div { color: rgb(0,0,255) }
               div::before { content: "x"; color: rgb(255,0,0); background-color: rgb(0,255,0) }"#,
        );
        let doc = html::parse(r#"<html><body><div>d</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(map[&d].color, (0, 0, 255)); // element stays blue
        let before = map[&d].before.as_ref().unwrap();
        assert_eq!(before.color, (255, 0, 0)); // pseudo is red
        assert_eq!(before.background_color, Some((0, 255, 0)));
    }

    #[test]
    fn pseudo_element_legacy_single_colon() {
        let sheet = css::parse(r#"div:before { content: "L" }"#);
        let doc = html::parse(r#"<html><body><div>d</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        assert_eq!(
            map[&d].before.as_ref().unwrap().content.as_deref(),
            Some("L")
        );
    }

    #[test]
    fn pseudo_element_specificity_class_beats_type() {
        let sheet = css::parse(
            r#"div::before { content: "a" }
               .x::before { content: "b" }"#,
        );
        let doc = html::parse(r#"<html><body><div class="x">d</div></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let d = elem(&doc, |e| e.tag == "div");
        // `.x::before` (class) wins over `div::before` (type) → "b".
        assert_eq!(
            map[&d].before.as_ref().unwrap().content.as_deref(),
            Some("b")
        );
    }

    #[test]
    fn parse_gcs_pseudo_normalization() {
        use GcsPseudo::*;
        // No leading colon / empty → use the element.
        assert_eq!(parse_gcs_pseudo(""), Element);
        assert_eq!(parse_gcs_pseudo("before"), Element);
        assert_eq!(parse_gcs_pseudo("totallynotapseudo"), Element);
        // Recognized pseudos (both colon forms for the legacy four).
        assert_eq!(parse_gcs_pseudo("::before"), Pseudo("before".into()));
        assert_eq!(parse_gcs_pseudo(":before"), Pseudo("before".into()));
        assert_eq!(parse_gcs_pseudo("::after"), Pseudo("after".into()));
        assert_eq!(parse_gcs_pseudo("::marker"), Pseudo("marker".into()));
        // Functional pseudos.
        assert_eq!(
            parse_gcs_pseudo("::highlight(name)"),
            Pseudo("highlight(name)".into())
        );
        assert_eq!(
            parse_gcs_pseudo("::highlight( name "),
            Pseudo("highlight(name)".into())
        ); // auto-closed
        assert_eq!(
            parse_gcs_pseudo("::picker(select)"),
            Pseudo("picker(select)".into())
        );
        // CSS escapes resolve.
        assert_eq!(parse_gcs_pseudo(r":bef\oRE"), Pseudo("before".into()));
        // Invalid forms → empty style.
        assert_eq!(parse_gcs_pseudo("::totallynotapseudo"), Invalid);
        assert_eq!(parse_gcs_pseudo(":totallynotapseudo"), Invalid);
        assert_eq!(parse_gcs_pseudo("::before,"), Invalid);
        assert_eq!(parse_gcs_pseudo("::before@after"), Invalid);
        assert_eq!(parse_gcs_pseudo("::marker"), Pseudo("marker".into()));
        assert_eq!(parse_gcs_pseudo(":marker"), Invalid); // needs double colon
        assert_eq!(parse_gcs_pseudo("::highlight(1)"), Invalid); // arg not an ident
        assert_eq!(parse_gcs_pseudo("::highlight()"), Invalid);
        assert_eq!(parse_gcs_pseudo("::picker(div)"), Invalid); // picker only takes `select`
        assert_eq!(parse_gcs_pseudo("::view-transition-group(*)"), Invalid); // `*` not accepted
    }

    #[test]
    fn generated_overlays_do_not_repaint_the_originating_image() {
        let doc = html::parse("<section>Headline</section>");
        let sheets = [css::parse(
            r#"
            section { position: relative; background-image: url(photo.png); background-size: cover }
            section::before { content: ""; position: absolute; inset: 0; background-color: rgba(51,55,65,.7) }
            section::after { content: ""; background-image: url(icon.png) }
        "#,
        )];
        let id = elem(&doc, |el| el.tag == "section");
        let styles = cascade(&doc, &sheets);
        let host = &styles[&id];
        let computed = compute_pseudo_style(&doc, &sheets, id, host, "before").unwrap();
        for overlay in [host.before.as_deref().unwrap(), &computed] {
            assert_eq!(overlay.get_property("background-image"), "none");
            assert_eq!(overlay.background_color, Some((51, 55, 65)));
            assert_eq!(overlay.background_size, BgSize::Auto);
        }
        assert!(host.get_property("background-image").contains("photo.png"));
        assert!(host
            .after
            .as_ref()
            .unwrap()
            .get_property("background-image")
            .contains("icon.png"));
    }

    #[test]
    fn compute_pseudo_style_cascades_pseudo_values() {
        let sheet = css::parse(
            r#"#x { color: rgb(0, 0, 1) }
               #x::before { color: red; content: "x" }
               #x::highlight(foo) { color: rgb(0, 128, 0) }"#,
        );
        let doc = html::parse(r#"<html><body><div id="x">d</div></body></html>"#);
        let map = cascade(&doc, std::slice::from_ref(&sheet));
        let x = elem(&doc, |e| e.tag == "div");
        let es = &map[&x];
        // ::before: cascaded color + content.
        let before =
            compute_pseudo_style(&doc, std::slice::from_ref(&sheet), x, es, "before").unwrap();
        assert_eq!(before.get_property("color"), "rgb(255, 0, 0)");
        assert_eq!(before.get_property("content"), "\"x\"");
        // ::highlight(foo): a named-highlight rule cascades onto the pseudo.
        let hi = compute_pseudo_style(&doc, std::slice::from_ref(&sheet), x, es, "highlight(foo)")
            .unwrap();
        assert_eq!(hi.get_property("color"), "rgb(0, 128, 0)");
        // A pseudo with no matching rules still yields a (non-empty) style inheriting from the el.
        let marker = compute_pseudo_style(&doc, &[sheet], x, es, "marker").unwrap();
        assert_eq!(marker.get_property("color"), "rgb(0, 0, 1)"); // inherited
        assert!(!marker.property_names().is_empty());
    }

    #[test]
    fn empty_and_root_pseudo() {
        let sheet = css::parse(
            ":root { letter-spacing: 5px }
             p:empty { color: red }",
        );
        let doc = html::parse(r#"<html><body><p></p><p>full</p></body></html>"#);
        let map = cascade(&doc, &[sheet]);
        let html_el = elem(&doc, |e| e.tag == "html");
        assert_eq!(map[&html_el].letter_spacing, 5.0);
        let empty_p = elem_nth(&doc, 0, |e| e.tag == "p");
        let full_p = elem_nth(&doc, 1, |e| e.tag == "p");
        assert_eq!(map[&empty_p].color, red());
        assert_ne!(map[&full_p].color, red());
    }

    /// Cross-check: for a doc + sheet exercising combinators/attrs/pseudos, the indexed match set
    /// equals a brute-force `complex_matches` scan over every rule for every element.
    #[test]
    fn indexed_complex_match_set_equals_bruteforce() {
        let sheet = css::parse(
            ".nav a { color: #010101 }
             .card > .title { color: #020202 }
             li:nth-child(2) { color: #030303 }
             a[target=_blank] { color: #040404 }
             input:checked { color: #050505 }
             div:not(.x) { color: #060606 }
             :is(.a, .b) { color: #070707 }
             .a + .b { color: #080808 }
             .a ~ .c { color: #090909 }
             [data-y] { color: #0a0a0a }",
        );
        let ua = user_agent_stylesheet();
        let author = [sheet];
        let index = SelectorIndex::build(&ua, &author);
        let doc = html::parse(
            r#"<html><body>
                 <nav class="nav"><a target="_blank">l</a></nav>
                 <div class="card"><span class="title">t</span></div>
                 <ul><li>1</li><li>2</li></ul>
                 <input type="checkbox" checked>
                 <div class="x">x</div><div>plain</div>
                 <span class="a">a</span><span class="b">b</span><span class="c">c</span>
                 <p data-y="1">y</p>
               </body></html>"#,
        );
        fn walk(doc: &dom::Document, id: dom::NodeId, out: &mut Vec<dom::NodeId>) {
            if let NodeData::Element(_) = &doc.get(id).data {
                out.push(id);
            }
            for &c in &doc.get(id).children {
                walk(doc, c, out);
            }
        }
        let mut ids = Vec::new();
        walk(&doc, doc.root(), &mut ids);
        for id in ids {
            if let NodeData::Element(el) = &doc.get(id).data {
                // Brute-force: scan every rule directly via complex_matches.
                let brute = naive_matches(&doc, id, &ua, &author);
                let indexed = indexed_matches(&doc, id, el, &index);
                assert_eq!(indexed, brute, "match set diverged for <{}>", el.tag);
            }
        }
    }

    // --- get_property (getComputedStyle string serialization) ----------------------------------

    /// Cascade a doc + sheet and return the computed style for the first element matching `pred`.
    fn cs_of(
        html_src: &str,
        sheet_src: &str,
        pred: impl Fn(&dom::ElementData) -> bool,
    ) -> ComputedStyle {
        let sheet = css::parse(sheet_src);
        let doc = html::parse(html_src);
        let map = cascade(&doc, &[sheet]);
        let id = elem(&doc, pred);
        map[&id].clone()
    }

    #[test]
    fn get_property_display_block_inline_flex_none() {
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        assert_eq!(cs.get_property("display"), "block");
        let cs = cs_of("<html><body><span></span></body></html>", "", |e| {
            e.tag == "span"
        });
        assert_eq!(cs.get_property("display"), "inline");
        let cs = cs_of(
            "<html><body><div class='x'></div></body></html>",
            ".x{display:flex}",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("display"), "flex");
        let cs = cs_of(
            "<html><body><div class='x'></div></body></html>",
            ".x{display:none}",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("display"), "none");
    }

    #[test]
    fn clear_is_non_inherited_but_accepts_explicit_inheritance() {
        for (value, expected) in [
            ("inherit", "both"),
            ("unset", "none"),
            ("left", "left"),
            ("initial", "none"),
        ] {
            let cs = cs_of(
                "<html><body><p></p></body></html>",
                &format!("body {{ clear: both }} p {{ clear: right; clear: {value} }}"),
                |e| e.tag == "p",
            );
            assert_eq!(cs.get_property("clear"), expected);
        }
    }

    #[test]
    fn get_property_color_serializes_rgb() {
        let cs = cs_of(
            "<html><body><p style='color:red'>t</p></body></html>",
            "",
            |e| e.tag == "p",
        );
        assert_eq!(cs.get_property("color"), "rgb(255, 0, 0)");
    }

    #[test]
    fn background_reset_keywords_preserve_images_only_for_the_longhand() {
        for keyword in ["initial", "UnSeT"] {
            for property in ["background", "background-color"] {
                let css=format!(".button {{background-color:orange;background-image:url(icon.png)}} .ghost {{{property}:{keyword}}}");
                let cs=cs_of("<html><body style='background-color:green'><a class='button ghost'>About</a></body></html>",&css,|e|e.tag=="a");
                assert_eq!(cs.get_property("background-color"), "rgba(0, 0, 0, 0)");
                assert_eq!(
                    cs.background_image_url.is_some(),
                    property == "background-color"
                );
            }
        }
    }

    #[test]
    fn get_property_background_color_transparent_default() {
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        assert_eq!(cs.get_property("background-color"), "rgba(0, 0, 0, 0)");
        let cs = cs_of(
            "<html><body><div style='background-color:#00ff00'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("background-color"), "rgb(0, 255, 0)");
    }

    #[test]
    fn get_property_font_size_and_weight() {
        let cs = cs_of(
            "<html><body><p style='font-size:20px;font-weight:bold'>t</p></body></html>",
            "",
            |e| e.tag == "p",
        );
        assert_eq!(cs.get_property("font-size"), "20px");
        assert_eq!(cs.get_property("font-weight"), "700");
        let cs = cs_of("<html><body><p>t</p></body></html>", "", |e| e.tag == "p");
        assert_eq!(cs.get_property("font-weight"), "400");
    }

    #[test]
    fn get_property_position() {
        let cs = cs_of(
            "<html><body><div style='position:absolute'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("position"), "absolute");
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        assert_eq!(cs.get_property("position"), "static");
    }

    #[test]
    fn get_property_width_height_auto_or_px() {
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        assert_eq!(cs.get_property("width"), "auto");
        let cs = cs_of(
            "<html><body><div style='width:100px;height:50px'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("width"), "100px");
        assert_eq!(cs.get_property("height"), "50px");
    }

    #[test]
    fn get_property_margin_longhand_and_shorthand() {
        let cs = cs_of(
            "<html><body><div style='margin:10px 20px 30px 40px'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("margin-top"), "10px");
        assert_eq!(cs.get_property("margin-right"), "20px");
        assert_eq!(cs.get_property("margin-bottom"), "30px");
        assert_eq!(cs.get_property("margin-left"), "40px");
        assert_eq!(cs.get_property("margin"), "10px 20px 30px 40px");
        let cs = cs_of(
            "<html><body><div style='margin:5px'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("margin"), "5px");
    }

    #[test]
    fn get_property_opacity_and_padding() {
        let cs = cs_of(
            "<html><body><div style='opacity:0.5;padding:8px'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("opacity"), "0.5");
        assert_eq!(cs.get_property("padding"), "8px");
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        assert_eq!(cs.get_property("opacity"), "1");
    }

    #[test]
    fn get_property_flex_container() {
        let cs = cs_of(
            "<html><body><div style='display:flex;justify-content:center;flex-direction:column'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("justify-content"), "center");
        assert_eq!(cs.get_property("flex-direction"), "column");
    }

    #[test]
    fn flex_computed_values_serialize_canonically() {
        let cs = cs_of(
            "<html><body><div style='font-size:40px;flex:2 3;flex-basis:calc(10px + 0.5em)'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("flex-basis"), "30px");
        assert_eq!(cs.get_property("flex"), "2 3 30px");

        let cs = cs_of(
            "<html><body><div style='flex-basis:min-content;flex-flow:column wrap-reverse'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("flex-basis"), "min-content");
        assert_eq!(cs.get_property("flex-flow"), "column wrap-reverse");
    }

    #[test]
    fn grid_auto_tracks_preserve_percentages_and_compute_relative_lengths() {
        let tracks = "1fr minmax(2em, 4%) fit-content(calc(2em - 60px))";
        assert_eq!(
            serialize_grid_auto_tracks(tracks, None).as_deref(),
            Some(tracks)
        );
        assert_eq!(
            serialize_grid_auto_tracks(tracks, Some(20.)).as_deref(),
            Some("1fr minmax(40px, 4%) fit-content(0px)")
        );
        for invalid in [
            "none",
            "-1px",
            "minmax(2fr, 1px)",
            "fit-content(auto)",
            "repeat(3, 10px)",
            "1px [a]",
        ] {
            assert_eq!(serialize_grid_auto_tracks(invalid, None), None, "{invalid}");
        }
        assert_eq!(
            serialize_grid_areas("'A  ...' 'B   C'").as_deref(),
            Some(r#""A ." "B C""#)
        );
        assert_eq!(serialize_grid_auto_flow("dense row"), Some("dense"));
    }

    #[test]
    fn scrollbar_pseudo_sizes_each_axis_unless_standard_width_overrides() {
        let sheet = css::parse("div,section {overflow:auto} ::-webkit-scrollbar {width:14px;height:16px} div::-webkit-scrollbar {width:18px} section {scrollbar-width:thin}");
        let doc = html::parse("<div></div><section></section>");
        let styles = cascade(&doc, &[sheet]);
        let div = &styles[&elem(&doc, |e| e.tag == "div")];
        let section = &styles[&elem(&doc, |e| e.tag == "section")];
        let edges = div.scrollbar_gutters(false, [true, true]);
        assert_eq!((edges.right, edges.bottom), (18., 16.));
        let edges = section.scrollbar_gutters(false, [true, true]);
        assert_eq!((edges.right, edges.bottom), (6., 6.));
        assert_eq!(div.scrollbar_gutters(false, [false; 2]).bottom, 0.);
    }

    #[test]
    fn grid_lanes_properties_compute_without_implicit_inheritance() {
        let sheet = css::parse("div { grid-lanes-direction:row track-reverse fill-reverse; grid-lanes-pack:dense; fit-tolerance:2em; font-size:15px }");
        let doc = html::parse("<div><span></span></div>");
        let map = cascade(&doc, &[sheet]);
        let parent = &map[&elem(&doc, |e| e.tag == "div")];
        let child = &map[&elem(&doc, |e| e.tag == "span")];
        assert_eq!(
            parent.get_property("grid-lanes-direction"),
            "row fill-reverse track-reverse"
        );
        assert_eq!(parent.get_property("grid-lanes-pack"), "dense");
        assert_eq!(parent.get_property("fit-tolerance"), "30px");
        for name in ["grid-lanes-direction", "grid-lanes-pack", "fit-tolerance"] {
            assert_eq!(child.get_property(name), "normal");
        }
        assert!(parse_grid_lanes_direction("row track-reverse track-reverse").is_none());
    }

    #[test]
    fn place_shorthands_inherit_both_alignment_axes() {
        let sheet = css::parse("div { place-items:baseline start;place-self:end center } span { place-items:inherit;place-self:inherit }");
        let doc = html::parse("<div><span></span></div>");
        let map = cascade(&doc, &[sheet]);
        let child = elem(&doc, |e| e.tag == "span");
        for (name, value) in [
            ("align-items", "baseline"),
            ("justify-items", "start"),
            ("align-self", "end"),
            ("justify-self", "center"),
        ] {
            assert_eq!(map[&child].get_property(name), value, "{name}");
        }
    }

    #[test]
    fn alignment_items_keep_cssom_values_and_legacy_inheritance() {
        let sheet = css::parse(
            "#a { align-items: safe self-end; justify-items: legacy center } #b { align-items: first baseline }",
        );
        let doc = html::parse(
            "<html><body><div id=a><span id=child></span></div><div id=b></div></body></html>",
        );
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "a"));
        let b = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "b"));
        let child = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "child"));
        assert_eq!(map[&a].get_property("align-items"), "safe self-end");
        assert_eq!(map[&b].get_property("align-items"), "baseline");
        assert_eq!(map[&a].get_property("justify-items"), "legacy center");
        assert_eq!(map[&child].get_property("justify-items"), "legacy center");
    }

    #[test]
    fn self_alignment_keeps_cssom_values_and_explicit_inheritance() {
        let sheet = css::parse(
            "#a { align-self: safe self-end; justify-self: safe left } #child { align-self: inherit; justify-self: inherit } #b { justify-self: first baseline }",
        );
        let doc = html::parse(
            "<html><body><div id=a><span id=child></span></div><div id=b></div></body></html>",
        );
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "a"));
        let b = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "b"));
        let child = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "child"));
        assert_eq!(map[&a].get_property("align-self"), "safe self-end");
        assert_eq!(map[&a].get_property("justify-self"), "safe left");
        assert_eq!(map[&child].get_property("align-self"), "safe self-end");
        assert_eq!(map[&child].get_property("justify-self"), "safe left");
        assert_eq!(map[&b].get_property("justify-self"), "baseline");
    }

    #[test]
    fn content_alignment_keeps_cssom_values_and_explicit_inheritance() {
        let sheet = css::parse(
            "#a { align-content: last baseline; justify-content: safe left } #child { align-content: inherit; justify-content: inherit } #b { align-content: first baseline }",
        );
        let doc = html::parse(
            "<html><body><div id=a><span id=child></span></div><div id=b></div></body></html>",
        );
        let map = cascade(&doc, &[sheet]);
        let a = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "a"));
        let b = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "b"));
        let child = elem(&doc, |e| e.attrs.get("id").is_some_and(|id| id == "child"));
        assert_eq!(map[&a].get_property("align-content"), "last baseline");
        assert_eq!(map[&a].get_property("justify-content"), "safe left");
        assert_eq!(map[&child].get_property("align-content"), "last baseline");
        assert_eq!(map[&child].get_property("justify-content"), "safe left");
        assert_eq!(map[&b].get_property("align-content"), "baseline");
    }

    #[test]
    fn invalid_text_and_size_values_preserve_prior_declarations() {
        let cs = cs_of("<!doctype html><p>test</p>","p {white-space:pre-wrap; white-space:bogus; width:20px; width:30; vertical-align:2em; font-size:12px}", |e|e.tag=="p");
        assert_eq!(cs.get_property("white-space"), "pre-wrap");
        assert_eq!(cs.width, Some(20.));
        assert_eq!(cs.get_property("vertical-align"), "24px");
        assert!(!media_applies(Some("(unknown)")));
        assert!(media_applies(Some("(unknown), (min-color: 1)")));
        assert!(!media_applies(Some(
            "(max-color: 0) and (max-monochrome: 0)"
        )));
    }

    #[test]
    fn outline_longhands_preserve_other_components_and_zero_suppresses_paint() {
        for zero in ["-0px", "+0pt", "0cm", "0"] {
            let s = cs_of(
                "<p></p>",
                &format!("p {{outline:solid red;outline-width:{zero}}}"),
                |e| e.tag == "p",
            );
            assert_eq!(s.outline, None);
            assert_eq!(s.get_property("outline-width"), "0px");
            assert_eq!(s.get_property("outline-style"), "solid");
            assert_eq!(s.get_property("outline-color"), "rgb(255, 0, 0)");
        }
        let s = cs_of(
            "<p></p>",
            "p {outline-width:thick;outline-color:blue;outline-style:solid;outline-width:-2px}",
            |e| e.tag == "p",
        );
        assert_eq!(
            s.outline,
            Some((
                5.,
                Rgba {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255
                }
            ))
        );
    }

    #[test]
    fn border_longhands_resolve_width_and_visibility_independently() {
        let cs = cs_of(
            "<p></p>",
            "p {border-width: thin medium thick 7px; border-width: -1px;
            border-right-style: solid; border-right-width: -2px; border-bottom-style:solid;
            border-left-style: solid; border-left-style: hidden; border-left-width: 4px}",
            |e| e.tag == "p",
        );
        assert_eq!(
            cs.border,
            Edges {
                top: 0.,
                right: 3.,
                bottom: 5.,
                left: 0.
            }
        );
        assert_eq!(cs.specified_border_widths.left, 4.);
    }

    #[test]
    fn computed_border_shorthands_serialize_their_longhands() {
        let cs = cs_of(
            "<p></p>",
            "p {border-top: 1px solid red; border-right: 2px dashed rgba(0, 0, 255, 0.5);
                border-bottom: 3px double lime; border-left: 4px none blue}",
            |e| e.tag == "p",
        );
        for (name, value) in [
            ("border-top", "1px solid rgb(255, 0, 0)"),
            ("border-right", "2px dashed rgba(0, 0, 255, 0.5)"),
            ("border-bottom", "3px double rgb(0, 255, 0)"),
            ("border-left", "0px none rgb(0, 0, 255)"),
            ("border-block-end", "3px double rgb(0, 255, 0)"),
            ("border-inline-start", "0px none rgb(0, 0, 255)"),
            ("border-width", "1px 2px 3px 0px"),
            ("border-style", "solid dashed double none"),
            (
                "border-color",
                "rgb(255, 0, 0) rgba(0, 0, 255, 0.5) rgb(0, 255, 0) rgb(0, 0, 255)",
            ),
            // One value cannot represent sides that differ.
            ("border", ""),
        ] {
            assert_eq!(cs.get_property(name), value, "{name}");
        }

        let cs = cs_of("<p></p>", "p {border: 2px solid black}", |e| e.tag == "p");
        for (name, value) in [
            ("border", "2px solid rgb(0, 0, 0)"),
            ("border-width", "2px"),
            ("border-style", "solid"),
            ("border-color", "rgb(0, 0, 0)"),
        ] {
            assert_eq!(cs.get_property(name), value, "{name}");
        }

        let cs = cs_of("<p></p>", "", |e| e.tag == "p");
        assert_eq!(cs.get_property("border"), "0px none rgb(0, 0, 0)");
    }

    #[test]
    fn computed_four_sided_shorthands_omit_only_implied_sides() {
        for (margin, serialized) in [
            ("1px 1px 1px 1px", "1px"),
            ("1px 2px 1px 2px", "1px 2px"),
            ("1px 2px 3px 2px", "1px 2px 3px"),
            ("1px 1px 1px 2px", "1px 1px 1px 2px"),
        ] {
            let cs = cs_of("<p></p>", &format!("p {{margin: {margin}}}"), |e| {
                e.tag == "p"
            });
            assert_eq!(cs.get_property("margin"), serialized);
        }
    }

    #[test]
    fn border_style_restores_the_specified_widths() {
        let cs = cs_of(
            "<p>test</p>",
            "p {border: 5px black; border-style:none solid}",
            |e| e.tag == "p",
        );
        assert_eq!(
            (
                cs.border.top,
                cs.border.right,
                cs.border.bottom,
                cs.border.left
            ),
            (0., 5., 0., 5.)
        );
        let cs = cs_of(
            "<p>test</p>",
            "p {border-style:solid solid none; border-width: 4px}",
            |e| e.tag == "p",
        );
        assert_eq!((cs.border.top, cs.border.bottom), (4., 0.));
    }

    #[test]
    fn border_width_is_dormant_until_a_style_is_visible() {
        let cs=cs_of("<p>test</p>","p {border-width:10px 20px; border-right-style:solid; border-bottom-width:12px; border-bottom-style:dashed}",|e|e.tag=="p");
        assert_eq!(
            (
                cs.border.top,
                cs.border.right,
                cs.border.bottom,
                cs.border.left
            ),
            (0., 20., 12., 0.)
        );
    }

    #[test]
    fn css_text_values_are_retained_for_computed_style() {
        let cs = cs_of(
            "<html><body><div style='hyphens:auto;text-indent:20%;text-wrap:pretty'></div></body></html>",
            "",
            |e| e.tag == "div",
        );
        assert_eq!(cs.get_property("hyphens"), "auto");
        assert_eq!(cs.get_property("text-indent"), "20%");
        assert_eq!(cs.get_property("text-wrap"), "pretty");
    }

    #[test]
    fn get_property_untracked_returns_empty() {
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        // Properties we don't model resolve to the empty string (not their initial value).
        // (`caret-color`/`outline-color` ARE modeled — they resolve to the used color — so they're
        // covered separately, not here.)
        assert_eq!(cs.get_property("transform"), "");
        assert_eq!(cs.get_property("cursor"), "auto");
        assert_eq!(cs.get_property("--custom-var"), "");
        assert_eq!(cs.get_property("transition"), "");
    }

    #[test]
    fn get_property_is_case_insensitive() {
        let cs = cs_of("<html><body><div></div></body></html>", "", |e| {
            e.tag == "div"
        });
        assert_eq!(cs.get_property("DISPLAY"), "block");
        assert_eq!(cs.get_property("Font-Size"), "16px");
    }

    #[test]
    fn property_names_all_resolve_nonempty() {
        let cs = ComputedStyle::default();
        for name in cs.property_names() {
            assert!(
                !cs.get_property(name).is_empty(),
                "property `{name}` listed in property_names() resolved to empty"
            );
        }
    }

    // ------------------------------------------------------------------------------------------
    // border-collapse / presentational hints
    // ------------------------------------------------------------------------------------------

    #[test]
    fn border_collapse_property_parses() {
        let cs = cs_of(
            r#"<html><body><table style="border-collapse: collapse"></table></body></html>"#,
            "",
            |e| e.tag == "table",
        );
        assert_eq!(cs.border_collapse, BorderCollapse::Collapse);
        assert_eq!(cs.get_property("border-collapse"), "collapse");
    }

    #[test]
    fn border_collapse_inherits_to_cells() {
        let cs = cs_of(
            r#"<html><body><table style="border-collapse: collapse"><tr><td>x</td></tr></table></body></html>"#,
            "",
            |e| e.tag == "td",
        );
        assert_eq!(cs.border_collapse, BorderCollapse::Collapse);
    }

    #[test]
    fn pres_table_border_attr_borders_table_and_cells() {
        // <table border="2"> → 2px border on the table AND 1px on each cell.
        let doc = html::parse(
            r#"<html><body><table border="2"><tr><td>x</td></tr></table></body></html>"#,
        );
        let map = cascade(&doc, &[]);
        let table = elem(&doc, |e| e.tag == "table");
        let td = elem(&doc, |e| e.tag == "td");
        assert_eq!(map[&table].border.top, 2.0, "table border attr → 2px");
        assert_eq!(map[&td].border.top, 1.0, "table border attr → 1px on cells");
    }

    #[test]
    fn table_cells_follow_row_alignment_unless_overridden() {
        let html = "<table><tr valign=top><td>first</td><th valign=bottom>second</th></tr></table>";
        assert_eq!(
            cs_of(html, "", |e| e.tag == "td").vertical_align,
            VerticalAlign::Top
        );
        assert_eq!(
            cs_of(html, "", |e| e.tag == "th").vertical_align,
            VerticalAlign::Bottom
        );
        assert_eq!(
            cs_of(html, "td {vertical-align:initial}", |e| e.tag == "td").vertical_align,
            VerticalAlign::Baseline
        );
        let grouped = "<table><tbody><tr><td>cell</td></tr></tbody></table>";
        assert_eq!(
            cs_of(grouped, "", |e| e.tag == "td").vertical_align,
            VerticalAlign::Middle
        );
        assert_eq!(
            cs_of(grouped, "tbody {vertical-align:bottom}", |e| e.tag == "td").vertical_align,
            VerticalAlign::Bottom
        );
    }

    #[test]
    fn legacy_html_rgb_and_link_hints_yield_to_css() {
        let html = "<body text='00FF00' bgcolor='000000' link=' 11Aa33 '><div><a href='/'>go</a><font color='ff8800'>more</font></div>";
        let body = cs_of(html, "", |e| e.tag == "body");
        assert_eq!(body.color, (0, 255, 0));
        assert_eq!(body.background_color, Some((0, 0, 0)));
        assert_eq!(cs_of(html, "", |e| e.tag == "a").color, (17, 170, 51));
        assert_eq!(cs_of(html, "", |e| e.tag == "font").color, (255, 136, 0));
        assert_eq!(
            cs_of(html, "a {color: red}", |e| e.tag == "a").color,
            (255, 0, 0)
        );
        assert_eq!(
            cs_of("<body link='red'><a>anchor</a>", "", |e| e.tag == "a").color,
            cs_of("<body><a>anchor</a>", "", |e| e.tag == "a").color
        );
    }

    #[test]
    fn body_background_is_a_document_relative_url_below_author_css() {
        let saved = DOCUMENT_BASE_URL.with(|b| b.borrow().clone());
        set_document_base_url(Some("https://example.org/site/index.html"));
        let src = r#"<body background=" images/tile(1).gif " bgcolor="black">"#;
        let body = cs_of(src, "", |e| e.tag == "body");
        set_document_base_url(saved.as_deref());
        assert_eq!(
            body.background_image_url.as_deref(),
            Some("https://example.org/site/images/tile(1).gif")
        );
        assert_eq!(body.background_color, Some((0, 0, 0)));
        assert!(
            cs_of(src, "body { background-image: none }", |e| e.tag == "body")
                .background_image_url
                .is_none()
        );
        assert!(cs_of("<body background='  '>", "", |e| e.tag == "body")
            .background_image_url
            .is_none());
    }

    #[test]
    fn legacy_table_colors_treat_extra_hash_as_zero() {
        for (value, expected) in [
            ("##000000", (0, 0, 0)),
            ("#ffzz00", (255, 0, 0)),
            ("#abc", (170, 187, 204)),
        ] {
            let markup = format!("<table><tr><td bgcolor='{value}'>x</td></tr></table>");
            assert_eq!(
                cs_of(&markup, "", |e| e.tag == "td").background_color,
                Some(expected)
            );
        }
    }

    #[test]
    fn pres_bgcolor_named_and_hex() {
        let red = cs_of(
            r#"<html><body><table><tr><td bgcolor="red">x</td></tr></table></body></html>"#,
            "",
            |e| e.tag == "td",
        );
        assert_eq!(red.background_color, Some((255, 0, 0)));
        let hex = cs_of(
            r##"<html><body><table bgcolor="#00ff00"></table></body></html>"##,
            "",
            |e| e.tag == "table",
        );
        assert_eq!(hex.background_color, Some((0, 255, 0)));
    }

    #[test]
    fn legacy_face_is_an_inherited_font_family_hint() {
        let markup = "<font face='Courier New,Courier'><span>text</span></font>";
        assert_eq!(
            cs_of(markup, "", |e| e.tag == "span").get_property("font-family"),
            "Courier New, Courier"
        );
        assert_eq!(
            cs_of(markup, "font { font-family: serif }", |e| e.tag == "span")
                .get_property("font-family"),
            "serif"
        );
        assert_eq!(
            cs_of(
                "<div style='font-family:serif'><font face='  '>text</font></div>",
                "",
                |e| e.tag == "font"
            )
            .get_property("font-family"),
            "serif"
        );
    }

    #[test]
    fn monospace_medium_tracks_family_but_preserves_explicit_sizes() {
        let size =
            |css| cs_of("<div><tt><b>Headline</b></tt></div>", css, |e| e.tag == "b").font_size;
        assert_eq!(size(""), 13.);
        assert_eq!(size("div {font-size:16px}"), 16.);
        assert_eq!(size("b {font-family:serif}"), 16.);
        assert_eq!(size("tt {font-size:20px}"), 20.);
        assert_eq!(size("b {font-size:2em}"), 26.);
    }

    #[test]
    fn code_elements_default_to_monospace() {
        for tag in ["pre", "code", "kbd", "samp", "tt", "textarea"] {
            let html = format!("<{tag}>text</{tag}>");
            let family = |css| cs_of(&html, css, |e| e.tag == tag).get_property("font-family");
            assert_eq!(family(""), "monospace", "{tag}");
            assert_eq!(family("* { font-family: serif }"), "serif", "{tag}");
        }
        let html = "<pre><span>text</span></pre>";
        assert_eq!(
            cs_of(html, "", |e| e.tag == "span").get_property("font-family"),
            "monospace"
        );
    }

    #[test]
    fn legacy_font_size_uses_a_clamped_absolute_scale() {
        for (value, px) in [
            ("1", 10.),
            ("2", 13.),
            ("3", 16.),
            ("4", 18.),
            ("+2", 24.),
            ("6", 32.),
            ("7", 48.),
            ("-1", 13.),
            ("-999", 10.),
            ("99999999999999", 48.),
            ("invalid", 31.),
        ] {
            let html = format!("<div style='font-size:31px'><font size='{value}'>x</font></div>");
            assert_eq!(
                cs_of(&html, "", |e| e.tag == "font").font_size,
                px,
                "{value}"
            );
            assert_eq!(
                cs_of(&html, "font {font-size:15px}", |e| e.tag == "font").font_size,
                15.
            );
        }
    }

    #[test]
    fn mask_shorthand_extracts_url_and_size() {
        // `mask: url(...) no-repeat center / contain` → url + Contain size, parsing past the rest.
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            r#".x { mask: url("icon.svg") no-repeat center / contain }"#,
            |e| e.tag == "div",
        );
        let m = cs.mask_image.expect("mask should parse");
        assert_eq!(m.url, "icon.svg");
        assert_eq!(m.size, MaskSize::Contain);
    }

    #[test]
    fn content_replacement_uses_stylesheet_base_and_requires_one_image() {
        let doc = html::parse("<img><span></span><b></b>");
        let sheet = css::parse_with_base(
            r#"img{content:url('../a)b.svg')} span{content:url(a) url(b)} b{content:"url(a)"}"#,
            "https://site.example/css/theme/sheet.css",
        );
        let map = cascade(&doc, &[sheet]);
        let url = |tag: &str| map[&elem(&doc, |e| e.tag == tag)].content_image_url();
        assert_eq!(
            url("img").as_deref(),
            Some("https://site.example/css/a)b.svg")
        );
        assert_eq!(url("span"), None);
        assert_eq!(url("b"), None);
    }

    #[test]
    fn mask_url_resolves_against_stylesheet_base_not_document() {
        // The bug: a relative `url()` in an `@import`'d sheet at `/a/b/sheet.css` must resolve
        // against THAT sheet's URL → `/a/x.svg` (stylesheet-relative), not the document.
        let doc = html::parse(r#"<html><body><div class="x"></div></body></html>"#);
        let sheet = css::parse_with_base(
            r#".x { mask: url('../x.svg') no-repeat center / contain }"#,
            "https://site.example/a/b/sheet.css",
        );
        let map = cascade(&doc, &[sheet]);
        let id = elem(&doc, |e| e.tag == "div");
        let m = map[&id].mask_image.clone().expect("mask should parse");
        assert_eq!(m.url, "https://site.example/a/x.svg");
    }

    #[test]
    fn mask_url_resolves_against_stylesheet_dir_for_sibling_subdir() {
        // Mirrors the browserscore bug: sheet at /ui/css/icons.css, url('../icons/w3c.svg')
        // → /ui/icons/w3c.svg (NOT the document-relative /icons/w3c.svg).
        let doc = html::parse(r#"<html><body><div class="x"></div></body></html>"#);
        let sheet = css::parse_with_base(
            r#".x { mask: url('../icons/w3c.svg') no-repeat center/contain }"#,
            "https://browserscore.dev/ui/css/icons.css",
        );
        let map = cascade(&doc, &[sheet]);
        let id = elem(&doc, |e| e.tag == "div");
        let m = map[&id].mask_image.clone().expect("mask should parse");
        assert_eq!(m.url, "https://browserscore.dev/ui/icons/w3c.svg");
    }

    #[test]
    fn quoted_css_urls_keep_nested_svg_references_local() {
        let doc = html::parse("<html><body><div></div></body></html>");
        let data = "data:image/svg+xml;utf8,<svg><rect filter='url(%23n)'/></svg>";
        let sheet = css::parse_with_base(
            &format!(
                r#"div {{ background-image: url("{data}"); mask: url("{data}") center / contain }}"#
            ),
            "https://site.example/assets/sheet.css",
        );
        let map = cascade(&doc, &[sheet]);
        let style = &map[&elem(&doc, |e| e.tag == "div")];
        assert_eq!(style.background_image_url.as_deref(), Some(data));
        let mask = style.mask_image.as_ref().unwrap();
        assert_eq!(mask.url, data);
        assert_eq!(mask.size, MaskSize::Contain);
        assert_eq!(
            extract_css_url(r#"url('a\'b).png')"#).as_deref(),
            Some("a'b).png")
        );
        assert_eq!(
            extract_css_url(r#"url(icon\).svg)"#).as_deref(),
            Some("icon).svg")
        );
        assert!(extract_css_url(r#"url("unterminated)"#).is_none());
    }

    #[test]
    fn mask_data_url_passes_through_unchanged() {
        // `data:` masks are self-contained and must never be rewritten against a base.
        let doc = html::parse(r#"<html><body><div class="x"></div></body></html>"#);
        let sheet = css::parse_with_base(
            r#".x { mask: url("data:image/svg+xml,<svg></svg>") }"#,
            "https://site.example/a/b/sheet.css",
        );
        let map = cascade(&doc, &[sheet]);
        let id = elem(&doc, |e| e.tag == "div");
        let m = map[&id].mask_image.clone().expect("mask should parse");
        assert_eq!(m.url, "data:image/svg+xml,<svg></svg>");
    }

    #[test]
    fn mask_url_without_base_is_left_relative_for_engine_fallback() {
        // No base (inline-style / base-less sheet): the cascade leaves the url relative; the engine
        // resolves it against the document URL.
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            r#".x { mask: url("icon.svg") no-repeat center / contain }"#,
            |e| e.tag == "div",
        );
        assert_eq!(cs.mask_image.expect("mask").url, "icon.svg");
    }

    #[test]
    fn webkit_mask_is_an_alias() {
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            r#".x { -webkit-mask: url(a.svg) center / cover }"#,
            |e| e.tag == "div",
        );
        let m = cs.mask_image.expect("-webkit-mask should parse");
        assert_eq!(m.url, "a.svg");
        assert_eq!(m.size, MaskSize::Cover);
    }

    #[test]
    fn mask_url_resolves_var() {
        // The icon url is behind a custom property (the browserscore pattern).
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            r#".x { --icon: url(glyph.svg); mask: var(--icon) no-repeat center / contain }"#,
            |e| e.tag == "div",
        );
        let m = cs.mask_image.expect("var()-indirected mask should resolve");
        assert_eq!(m.url, "glyph.svg");
    }

    #[test]
    fn mask_data_url_preserved() {
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            r#".x { mask: url("data:image/svg+xml,<svg></svg>") }"#,
            |e| e.tag == "div",
        );
        let m = cs.mask_image.expect("data: mask should parse");
        assert!(m.url.starts_with("data:image/svg+xml,"));
        assert_eq!(
            m.size,
            MaskSize::Stretch,
            "no size keyword → Stretch (fit-to-box)"
        );
    }

    #[test]
    fn mask_none_clears() {
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            r#".x { mask: url(a.svg); mask: none }"#,
            |e| e.tag == "div",
        );
        assert!(cs.mask_image.is_none(), "mask: none clears the mask");
    }

    #[test]
    fn aligned_images_float_unless_author_css_overrides_the_hint() {
        let html = "<img align=' RIGHT '>";
        assert_eq!(cs_of(html, "", |e| e.tag == "img").float, Float::Right);
        assert_eq!(
            cs_of(html, "img { float: none }", |e| e.tag == "img").float,
            Float::None
        );
    }

    #[test]
    fn block_align_is_an_inherited_hint_that_yields_to_author_css() {
        let html = "<div align=right><p align=' CENTER '><span>Title</span></p><h2 align=left>Subtitle</h2><p align=invalid>Other</p></div>";
        assert_eq!(
            cs_of(html, "", |e| e.tag == "span").text_align,
            TextAlign::Center
        );
        assert_eq!(
            cs_of(html, "", |e| e.tag == "h2").text_align,
            TextAlign::Left
        );
        assert_eq!(
            cs_of(html, "", |e| e
                .attrs
                .get("align")
                .is_some_and(|v| v == "invalid"))
            .text_align,
            TextAlign::Right
        );
        assert_eq!(
            cs_of(html, "p { text-align:right }", |e| e.tag == "span").text_align,
            TextAlign::Right
        );
    }

    #[test]
    fn cell_align_hints_position_tables_and_yield_to_author_css() {
        let markup = "<table><tr><td align=center>x</td><th align=right>y</th></tr></table>";
        for (tag, expected) in [
            ("td", TextAlign::LegacyCenter),
            ("th", TextAlign::LegacyRight),
        ] {
            assert_eq!(cs_of(markup, "", |e| e.tag == tag).text_align, expected);
            assert_eq!(
                cs_of(markup, "td, th { text-align: center }", |e| e.tag == tag).text_align,
                TextAlign::Center
            );
        }
    }

    #[test]
    fn cell_nowrap_is_inherited_and_author_css_can_override_it() {
        let markup = r#"<table><tr><th nowrap>Head</th><td nowrap="false" width="30"><span>One two</span></td></tr></table>"#;
        assert_eq!(
            cs_of(markup, "", |e| e.tag == "th").white_space,
            WhiteSpace::Nowrap
        );
        assert_eq!(
            cs_of(markup, "", |e| e.tag == "span").white_space,
            WhiteSpace::Nowrap
        );
        assert_eq!(
            cs_of(markup, "td {white-space:normal}", |e| e.tag == "span").white_space,
            WhiteSpace::Normal
        );
    }

    #[test]
    fn pres_cellpadding_and_cellspacing() {
        let td = cs_of(
            r#"<html><body><table cellpadding="10" cellspacing="4"><tr><td>x</td></tr></table></body></html>"#,
            "",
            |e| e.tag == "td",
        );
        assert_eq!(td.padding.top, 10.0, "cellpadding → cell padding");
        let table = cs_of(
            r#"<html><body><table cellpadding="10" cellspacing="4"><tr><td>x</td></tr></table></body></html>"#,
            "",
            |e| e.tag == "table",
        );
        assert_eq!(table.border_spacing, 4.0, "cellspacing → border-spacing");
    }

    #[test]
    fn pres_width_attr_on_cell() {
        let cs = cs_of(
            r#"<html><body><table><tr><td width="200">x</td></tr></table></body></html>"#,
            "",
            |e| e.tag == "td",
        );
        assert_eq!(cs.width, Some(200.0));
    }

    #[test]
    fn body_margin_hints_follow_attribute_order_and_yield_to_css() {
        let body = |attrs: &str, css: &str| {
            cs_of(
                &format!("<html><body {attrs}>text</body></html>"),
                css,
                |e| e.tag == "body",
            )
        };
        let cs = body("leftmargin=7 topmargin=9 marginwidth=0 marginheight=0", "");
        assert_eq!(
            [
                cs.margin.left,
                cs.margin.right,
                cs.margin.top,
                cs.margin.bottom
            ],
            [0.; 4]
        );
        let cs = body(
            "marginwidth=4 marginheight=6 leftmargin=7 topmargin=9",
            "body {margin-left:3px}",
        );
        assert_eq!(
            [
                cs.margin.left,
                cs.margin.right,
                cs.margin.top,
                cs.margin.bottom
            ],
            [3., 7., 9., 9.]
        );
        let cs = body("marginwidth=10% marginheight=12px topmargin=-1", "");
        assert_eq!(cs.margin_pct, [None, Some(10.), None, Some(10.)]);
        assert_eq!(cs.margin.bottom, 12.);
    }

    #[test]
    fn author_css_overrides_presentational_hint() {
        // bgcolor="red" but author CSS sets blue → CSS wins (hints are lowest precedence).
        let cs = cs_of(
            r#"<html><body><table><tr><td bgcolor="red">x</td></tr></table></body></html>"#,
            "td { background-color: blue }",
            |e| e.tag == "td",
        );
        assert_eq!(
            cs.background_color,
            Some((0, 0, 255)),
            "author CSS should beat bgcolor attr"
        );
    }

    // ------------------------------------------------------------------------------------------
    // CSSOM resolved insets / !important / value retention
    // ------------------------------------------------------------------------------------------

    #[test]
    fn static_inset_resolves_to_computed_value() {
        // `position: static`: the inset *resolved value* is the computed value — `auto` stays `auto`,
        // percentages stay percentages, lengths absolutize to px.
        let cs = cs_of(
            "<html><body><div></div></body></html>",
            "div { position: static; top: auto; left: 10%; bottom: 1em; font-size: 10px }",
            |e| e.tag == "div",
        );
        assert_eq!(cs.resolved_inset(EdgeSide::Top, false, f32::NAN), "auto");
        assert_eq!(cs.resolved_inset(EdgeSide::Left, false, f32::NAN), "10%");
        assert_eq!(cs.resolved_inset(EdgeSide::Bottom, false, f32::NAN), "10px");
        // 1em @ 10px
    }

    #[test]
    fn relative_inset_resolves_percentage_and_auto_pair() {
        let cs = cs_of(
            "<html><body><div></div></body></html>",
            "div { position: relative; top: 10%; bottom: auto }",
            |e| e.tag == "div",
        );
        // 10% of a 100px containing block → 10px; the auto bottom mirrors the negated top.
        assert_eq!(cs.resolved_inset(EdgeSide::Top, false, 100.0), "10px");
        assert_eq!(cs.resolved_inset(EdgeSide::Bottom, false, 100.0), "-10px");
    }

    #[test]
    fn nobox_inset_preserves_computed_value() {
        let cs = cs_of(
            "<html><body><div></div></body></html>",
            "div { position: absolute; left: 25% }",
            |e| e.tag == "div",
        );
        // Box-less (display:none): even an absolutely-positioned element reports the computed value.
        assert_eq!(cs.resolved_inset(EdgeSide::Left, true, 400.0), "25%");
    }

    #[test]
    fn invalid_size_literals_preserve_previous_dimensions() {
        let cs = cs_of(
            "<div></div>",
            "div { width: 11px; width: 'auto'; height: +20px; height: + 10px; height: 1/**/0px }",
            |e| e.tag == "div",
        );
        assert_eq!(cs.width, Some(11.));
        assert_eq!(cs.height, Some(20.));
    }

    #[test]
    fn cascade_preserves_valid_widths_and_inherited_substitutions() {
        for sheet in [
            "div{width:29px;width:-3px;width:11xyz;width:calc(3px+4px)}",
            "div{width:29px}div,:unknown-state{width:72px}div:has(b,:unknown-state){width:81px}",
            "section{--a:29px;--b:var(--a)}div{--a:15px;width:var(--b)}",
            "@layer base{div{--a:29px}}@layer theme{div{--a:17px;--a:revert-layer}}div{width:var(--a)}",
            "@layer x{@layer y{div{width:29px!important}}div{width:41px!important}}",
            "#absent,section{& div{width:29px}}section div.x{width:72px}",
        ]{
            let cs=cs_of("<section><div class=x><b></b></div></section>",sheet,|e|e.tag=="div");
            assert_eq!(cs.width,Some(29.),"{sheet}");
        }
    }

    #[test]
    fn important_declaration_wins_over_higher_specificity() {
        // `div` (low specificity) with `!important` beats `.x` (higher specificity) without it.
        let cs = cs_of(
            r#"<html><body><div class="x"></div></body></html>"#,
            "div { color: blue !important } .x { color: red }",
            |e| e.tag == "div",
        );
        assert_eq!(cs.color, (0, 0, 255), "!important should win the cascade");
        // And the value parses despite the trailing `!important`.
        assert_eq!(cs.get_property("color"), "rgb(0, 0, 255)");
    }

    #[test]
    fn split_importance_strips_keyword() {
        assert_eq!(split_importance("red !important"), ("red", true));
        assert_eq!(
            split_importance("rgb(0, 0, 255)!important"),
            ("rgb(0, 0, 255)", true)
        );
        assert_eq!(split_importance("10px"), ("10px", false));
        assert_eq!(split_importance("蓝 ! ImPoRtAnT  "), ("蓝", true));
        assert_eq!(split_importance("é12345678"), ("é12345678", false));
    }

    #[test]
    fn important_values_resolve_after_normal_values_in_source_order() {
        let cs = cs_of("<div></div>", "div { --w: 11px; width: 9px !important; color:red !important; width:var(--w) !IMPORTANT; width:20px; color:blue; background-color:currentColor !important }", |e| e.tag == "div");
        assert_eq!(cs.width, Some(11.));
        assert_eq!(cs.get_property("background-color"), "rgb(255, 0, 0)");
    }

    #[test]
    fn inherited_dimensions_retain_percentage_terms_and_lengths() {
        let cs = cs_of(
            "<div><article></article></div>",
            "div { width: calc(50% - 8px); height: 304px } article { width: inherit; height: inherit; contain: content }",
            |e| e.tag == "article",
        );
        assert_eq!(cs.width_pct, Some(0.5));
        assert_eq!(cs.width_pct_offset, -8.);
        assert_eq!(cs.height, Some(304.));
        assert!(!cs.contain_width && !cs.contain_height);
    }

    #[test]
    fn restoring_content_visibility_keeps_only_explicit_size_containment() {
        for (overrides, expected) in [
            ("content-visibility:visible", (false, false)),
            ("contain:none", (true, true)),
            ("contain:size; content-visibility:visible", (true, true)),
            (
                "contain:inline-size; content-visibility:auto",
                (true, false),
            ),
            (
                "content-visibility:visible; contain:inline-size; writing-mode:vertical-rl",
                (false, true),
            ),
        ] {
            let cs = cs_of(
                "<div></div>",
                &format!("div {{ content-visibility:hidden }} div {{ {overrides} }}"),
                |e| e.tag == "div",
            );
            assert_eq!(
                (cs.contain_width, cs.contain_height),
                expected,
                "{overrides}"
            );
        }
    }

    #[test]
    fn contain_intrinsic_size_sets_both_physical_axes() {
        let cs = cs_of(
            "<html><body><div></div></body></html>",
            "div { contain: size; contain-intrinsic-size: 100px auto 50px }",
            |e| e.tag == "div",
        );
        assert!(cs.contain_width && cs.contain_height);
        assert_eq!(cs.contain_intrinsic_width, Some(100.0));
        assert_eq!(cs.contain_intrinsic_height, Some(50.0));
        assert_eq!(cs.get_property("contain-intrinsic-size"), "100px auto 50px");
    }

    #[test]
    fn aspect_ratio_retains_value_and_auto_mode() {
        let fallback = cs_of(
            "<html><body><div></div></body></html>",
            "div { aspect-ratio: auto 2 / 1 }",
            |e| e.tag == "div",
        );
        assert_eq!(fallback.aspect_ratio, Some(2.0));
        assert!(fallback.aspect_ratio_auto);

        let preferred = cs_of(
            "<html><body><div></div></body></html>",
            "div { aspect-ratio: 3 / 2 }",
            |e| e.tag == "div",
        );
        assert_eq!(preferred.aspect_ratio, Some(1.5));
        assert!(!preferred.aspect_ratio_auto);
    }

    #[test]
    fn contain_intrinsic_size_is_not_inherited_without_keyword() {
        let parent = cs_of(
            "<html><body><div><span></span></div></body></html>",
            "div { contain-intrinsic-size: 25px 30px }",
            |e| e.tag == "span",
        );
        assert_eq!(parent.get_property("contain-intrinsic-size"), "none");

        let inherited = cs_of(
            "<html><body><div><span></span></div></body></html>",
            "div { contain-intrinsic-size: 25px 30px } span { contain-intrinsic-size: inherit }",
            |e| e.tag == "span",
        );
        assert_eq!(
            inherited.get_property("contain-intrinsic-size"),
            "25px 30px"
        );
    }

    #[test]
    fn parse_inset_value_retains_percent_and_calc() {
        assert_eq!(parse_inset_value("auto", 16.0), InsetValue::Auto);
        assert_eq!(parse_inset_value("10%", 16.0), InsetValue::Percent(10.0));
        assert_eq!(parse_inset_value("1em", 10.0), InsetValue::Length(10.0));
        assert_eq!(
            parse_inset_value("calc(10% - 1px)", 16.0),
            InsetValue::Calc {
                pct: 10.0,
                px: -1.0
            }
        );
    }
}
