//! Canonicalize display's outside, inside and list-item components before
//! mapping them to the smaller set of formatting contexts used by layout.
use crate::{ComputedStyle, Display};

pub fn display_value(input: &str) -> Option<&'static str> {
    const SINGLE: &[&str] = &[
        "none",
        "contents",
        "inline-block",
        "inline-flex",
        "inline-grid",
        "inline-table",
        "table-row-group",
        "table-header-group",
        "table-footer-group",
        "table-row",
        "table-cell",
        "table-column-group",
        "table-column",
        "table-caption",
        "ruby-base",
        "ruby-text",
        "ruby-base-container",
        "ruby-text-container",
        "-webkit-box",
        "-webkit-inline-box",
        "inline-grid-lanes",
    ];
    let value = input.trim().to_ascii_lowercase();
    match value.as_str() {
        "-webkit-flex" => return Some("flex"),
        "-webkit-inline-flex" => return Some("inline-flex"),
        _ => {}
    }
    if let Some(keyword) = SINGLE.iter().find(|&&s| s == value) {
        return Some(keyword);
    }
    let (mut outer, mut inner, mut list) = (None, None, false);
    for word in value.split_ascii_whitespace() {
        match word {
            "block" | "inline" | "run-in" if outer.is_none() => outer = Some(word),
            "flow" | "flow-root" | "flex" | "grid" | "grid-lanes" | "ruby" | "math" | "table"
                if inner.is_none() =>
            {
                inner = Some(word)
            }
            "list-item" if !list => list = true,
            _ => return None,
        }
    }
    if outer.is_none() && inner.is_none() && !list {
        return None;
    }
    let inner = inner.unwrap_or("flow");
    let outer = outer.unwrap_or(if matches!(inner, "ruby" | "math") {
        "inline"
    } else {
        "block"
    });
    Some(match (outer, inner, list) {
        ("block", "flow", true) => "list-item",
        ("inline", "flow", true) => "inline list-item",
        ("run-in", "flow", true) => "run-in list-item",
        ("block", "flow-root", true) => "flow-root list-item",
        ("inline", "flow-root", true) => "inline flow-root list-item",
        ("run-in", "flow-root", true) => "run-in flow-root list-item",
        (_, _, true) => return None,
        ("block", "flow", _) => "block",
        ("block", "flow-root", _) => "flow-root",
        ("block", "flex", _) => "flex",
        ("block", "grid", _) => "grid",
        ("block", "grid-lanes", _) => "grid-lanes",
        ("block", "table", _) => "table",
        ("block", "ruby", _) => "block ruby",
        ("block", "math", _) => "block math",
        ("inline", "flow", _) => "inline",
        ("inline", "flow-root", _) => "inline-block",
        ("inline", "flex", _) => "inline-flex",
        ("inline", "grid", _) => "inline-grid",
        ("inline", "grid-lanes", _) => "inline-grid-lanes",
        ("inline", "table", _) => "inline-table",
        ("inline", "ruby", _) => "ruby",
        ("inline", "math", _) => "math",
        ("run-in", "flow", _) => "run-in",
        ("run-in", "flow-root", _) => "run-in flow-root",
        ("run-in", "flex", _) => "run-in flex",
        ("run-in", "grid", _) => "run-in grid",
        ("run-in", "table", _) => "run-in table",
        ("run-in", "ruby", _) => "run-in ruby",
        ("run-in", "math", _) => "run-in math",
        _ => return None,
    })
}

impl ComputedStyle {
    pub fn is_list_item(&self) -> bool {
        self.display_detail
            .is_some_and(|s| s.ends_with("list-item"))
            && self.display != Display::None
    }
    pub(crate) fn set_display(&mut self, value: &str, parent: &Self) {
        if value.eq_ignore_ascii_case("inherit") {
            self.display = parent.display;
            self.display_detail = parent.display_detail;
            self.grid_lanes = parent.grid_lanes;
            return;
        }
        let value = if value.eq_ignore_ascii_case("initial") || value.eq_ignore_ascii_case("unset")
        {
            "inline"
        } else if let Some(keyword) = display_value(value) {
            keyword
        } else {
            return;
        };
        self.display_detail = None;
        self.grid_lanes = matches!(value, "grid-lanes" | "inline-grid-lanes");
        self.display = match value {
            "none" => Display::None,
            "contents" => Display::Contents,
            "block" => Display::Block,
            "inline" => Display::Inline,
            "inline-block" => Display::InlineBlock,
            "flex" => Display::Flex,
            "inline-flex" => Display::InlineFlex,
            "grid" | "grid-lanes" => Display::Grid,
            "inline-grid" | "inline-grid-lanes" => Display::InlineGrid,
            "table" => Display::Table,
            "table-row" => Display::TableRow,
            "table-cell" => Display::TableCell,
            "table-row-group" => Display::TableRowGroup,
            "table-header-group" => Display::TableHeaderGroup,
            "table-footer-group" => Display::TableFooterGroup,
            "table-caption" => Display::TableCaption,
            "table-column" => Display::TableColumn,
            "table-column-group" => Display::TableColumnGroup,
            _ => {
                self.display_detail = Some(value);
                match value {
                    "block ruby"
                    | "block math"
                    | "flow-root"
                    | "flow-root list-item"
                    | "list-item" => Display::Block,
                    "inline-table"
                    | "inline flow-root list-item"
                    | "run-in flow-root"
                    | "run-in flow-root list-item" => Display::InlineBlock,
                    "run-in flex" => Display::InlineFlex,
                    "run-in grid" => Display::InlineGrid,
                    "-webkit-box" => Display::Flex,
                    "-webkit-inline-box" => Display::InlineFlex,
                    _ => Display::Inline,
                }
            }
        }
    }
    pub(crate) fn blockify(&mut self) {
        if self.display == Display::None || self.display == Display::Contents {
            return;
        }
        if let Some(detail) = self.display_detail {
            self.display_detail = match detail {
                "inline list-item" | "run-in list-item" => Some("list-item"),
                "inline flow-root list-item" | "run-in flow-root list-item" => {
                    Some("flow-root list-item")
                }
                "inline-table" | "run-in table" => {
                    self.display = Display::Table;
                    None
                }
                "ruby" | "run-in ruby" => Some("block ruby"),
                "math" | "run-in math" => Some("block math"),
                "run-in"
                | "run-in flow-root"
                | "run-in flex"
                | "run-in grid"
                | "ruby-base"
                | "ruby-text"
                | "ruby-base-container"
                | "ruby-text-container" => None,
                "-webkit-inline-box" => Some("-webkit-box"),
                _ => Some(detail),
            };
        }
        self.display = match self.display {
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::Flex | Display::Grid | Display::Table => self.display,
            _ => Display::Block,
        }
    }
}
