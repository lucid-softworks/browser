use crate::*;
mod image_map;

// HTML integer parsing accepts a signed decimal prefix. Negative tabindex
// removes an element from sequential navigation but still permits mouse focus.
fn has_tab_index(element: &dom::ElementData) -> bool {
    element.attrs.get("tabindex").is_some_and(|value| {
        let value = value.trim_start_matches([' ', '\t', '\r', '\n', '\x0c']);
        let sign = usize::from(value.starts_with(['+', '-']));
        let digits = value[sign..].bytes().take_while(u8::is_ascii_digit).count();
        value[..sign + digits].parse::<i32>().is_ok()
    })
}

fn mouse_focus_control(doc: &dom::Document, mut node: dom::NodeId) -> Option<dom::NodeId> {
    let mut target = None;
    while node.0 < doc.len() {
        let current = doc.get(node);
        if let dom::NodeData::Element(el) = &current.data {
            if el.attrs.contains_key("inert") {
                return None;
            }
            if target.is_none()
                && (el.tag == "button"
                    || (el.tag == "a" && el.attrs.contains_key("href"))
                    || has_tab_index(el)
                    || doc.list_box_rows(node).is_some())
            {
                target = Some(node);
            }
        }
        if node == doc.root() {
            return target;
        }
        node = current.parent?;
    }
    None
}

impl Engine {
    /// Receive ordered pushState and replaceState edits for the host's session history.
    pub fn track_history(&self, index: usize, length: usize) {
        self.js_context.track_history(index, length);
    }
    pub fn take_history_changes(&mut self) -> Vec<(String, bool)> {
        let changes = self.js_context.take_history_changes();
        if let Some((href, _)) = changes.last() {
            if let LoadState::Loaded { url, .. } = &mut self.state {
                url.clone_from(href);
            }
        }
        changes
    }

    /// Whether two URL spellings identify different fragments of the same document.
    /// Normalize first: Windows file paths and JS URL serialization use different separators.
    pub fn is_fragment_navigation(from: &str, to: &str) -> bool {
        let (Ok(from), Ok(to)) = (wurl::Url::parse(from), wurl::Url::parse(to)) else {
            return false;
        };
        let (from, to) = (from.href(), to.href());
        from != to && from.split('#').next() == to.split('#').next()
    }

    /// Whether the host should process a navigation before pumping more page tasks.
    pub fn has_pending_navigation(&self) -> bool {
        matches!(self.state, LoadState::Failed { retry: true, .. })
            || self.js_context.has_pending_navigation()
    }

    /// Take a navigation requested by page script or an uncancelled link/form activation.
    /// The host owns its history and loads the destination after the event has completed.
    pub fn take_navigation_request(&mut self) -> Option<(String, bool)> {
        self.take_navigation_with_body()
            .map(|(url, replace, _)| (url, replace))
    }
    pub fn take_navigation_with_body(&mut self) -> Option<(String, bool, Option<String>)> {
        let _host = self.js_context.enter();
        if let LoadState::Failed { url, retry, .. } = &mut self.state {
            return std::mem::take(retry).then(|| (url.clone(), true, None));
        }
        js::take_navigation_with_body()
    }

    /// Traverse a fragment history entry in the existing JS realm. Return false when the host
    /// must load another document instead. Preserves application state and notifies hash routers.
    pub fn traverse_same_document_history(&mut self, url: &str) -> bool {
        self.traverse_history_entry(url, 0)
    }

    /// Use the traversal direction to disambiguate adjacent entries with identical URLs.
    pub fn traverse_history_entry(&mut self, url: &str, delta: isize) -> bool {
        // The live realm owns the current fragment; the last fetched URL may predate it.
        let Some(session) = &self.session else {
            return false;
        };
        let (changed, snapshot, console) = session.traverse_history_entry(url, delta);
        self.apply_pending_scroll();
        self.adopt_session_result(snapshot, console);
        if !changed {
            return false;
        }
        if let LoadState::Loaded { url: current, .. } = &mut self.state {
            *current = url.to_owned();
        }
        true
    }

    /// Hit-test the painted page at framebuffer device-pixel `(x, y)` and, if the deepest box
    /// hit belongs to (or descends from) an `<a href>`, return the absolute link URL.
    ///
    /// Coordinate mapping mirrors `render`/`paint_box`: page content is painted at
    /// `(left, header_h - scroll_y)`, so we invert that to get layout coordinates. Returns `None`
    /// when there's no cached layout, no DOM, no box hit, no enclosing link, or the href can't be
    /// resolved to a fetchable URL or an external mail link.
    pub fn link_at(&self, x: f32, y: f32) -> Option<String> {
        self.link_for_node(self.mouse_target(x, y)?)
    }

    /// The link eligible for activation by pressing Enter.
    pub fn focused_link(&self) -> Option<String> {
        self.link_for_node(dom::NodeId(self.js_context.focus_id()?))
    }

    fn link_for_node(&self, node: dom::NodeId) -> Option<String> {
        let LoadState::Loaded {
            doc: Some(doc),
            url: page_url,
            ..
        } = &self.state
        else {
            return None;
        };
        if node.0 >= doc.len() {
            return None;
        }

        // Walk up the DOM to the nearest ancestor-or-self <a> with a non-empty href.
        let mut cur = Some(node);
        while let Some(id) = cur {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                if matches!(el.tag.as_str(), "a" | "area") {
                    if let Some(href) = el.attrs.get("href") {
                        if !href.trim().is_empty() {
                            if href
                                .trim()
                                .get(..7)
                                .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
                            {
                                return wurl::Url::parse(href.trim())
                                    .ok()
                                    .map(|url| url.href().to_owned());
                            }
                            return resolve_url(page_url, href);
                        }
                    }
                }
            }
            cur = doc.get(id).parent;
        }
        None
    }

    pub fn take_new_tab_request(&self) -> Option<String> {
        let _host = self.js_context.enter();
        js::take_new_tab_request()
    }

    fn ordinary_link(&self, node: dom::NodeId, new_tab: bool) -> Option<String> {
        let LoadState::Loaded {
            doc: Some(doc),
            url,
            ..
        } = &self.state
        else {
            return None;
        };
        let mut cur = Some(node);
        let mut link = None;
        while let Some(id) = cur {
            let n = doc.get(id);
            cur = n.parent;
            let dom::NodeData::Element(el) = &n.data else {
                continue;
            };
            if el.attrs.contains_key("inert")
                || el
                    .attrs
                    .get("contenteditable")
                    .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
            {
                return None;
            }
            if link.is_some() {
                continue;
            }
            match el.tag.as_str() {
                "button" | "input" | "select" | "textarea" | "label" | "summary" | "iframe" => {
                    return None
                }
                "audio" | "video" if el.attrs.contains_key("controls") => return None,
                "a" => link = Some(el),
                _ => {}
            }
        }
        let link = link?;
        if link.attrs.contains_key("download") || link.attrs.contains_key("disabled") {
            return None;
        }
        let target = link
            .attrs
            .get("target")
            .map(String::as_str)
            .or_else(|| doc.base_target())
            .unwrap_or_default();
        if !(if new_tab {
            target.eq_ignore_ascii_case("_blank")
        } else {
            target.is_empty() || target.eq_ignore_ascii_case("_self")
        }) {
            return None;
        }
        let href = link.attrs.get("href")?;
        let dest = resolve_url(&base_url(doc, url), href)?;
        if dest.starts_with("file:") && !url.starts_with("file:") {
            return None;
        }
        Some(dest)
    }

    // Text fragments retain their DOM node for selection. Mouse events
    // over a painted label target its enclosing element, just like elementFromPoint.
    pub(crate) fn mouse_target(&self, x: f32, y: f32) -> Option<dom::NodeId> {
        let root = &self.layout_cache.as_ref()?.root;
        let hit = deepest_box_at(root, x + self.scroll_x, y + self.scroll_y)?;
        let mut id = hit.pointer_node()?;
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return None;
        };
        while !matches!(doc.get(id).data, dom::NodeData::Element(_)) {
            id = doc.get(id).parent?;
        }
        if let dom::NodeData::Element(img) = &doc.get(id).data {
            if img.tag == "img" {
                if let Some(name) = img.attrs.get("usemap").and_then(|s| s.strip_prefix('#')) {
                    let r = hit.dimensions.content;
                    if let Some(area) = image_map::hit(
                        doc,
                        name,
                        (x + self.scroll_x - r.x) / self.scale,
                        (y + self.scroll_y - r.y) / self.scale,
                    ) {
                        return Some(area);
                    }
                }
            }
        }
        Some(id)
    }

    /// Save offsets in CSS pixels so a scale change while away preserves the location.
    pub fn history_scroll(&self) -> Option<(f32, f32)> {
        let _host = self.js_context.enter();
        (!js::manual_scroll_restoration())
            .then_some((self.scroll_x / self.scale, self.scroll_y / self.scale))
    }

    pub fn restore_history_scroll(&mut self, position: Option<(f32, f32)>) {
        let _host = self.js_context.enter();
        if let Some((x, y)) = position.filter(|_| !js::manual_scroll_restoration()) {
            self.scroll_x = x * self.scale;
            self.scroll_y = y * self.scale;
        }
    }

    /// Horizontal wheel motion in device pixels.
    pub fn scroll_horizontal(&mut self, dx: f32) {
        if dx.is_finite()
            && !self
                .layout_cache
                .as_ref()
                .is_some_and(|c| c.viewport_x_hidden)
        {
            let target = self.scroll_x + dx;
            self.scroll_x = if self
                .layout_cache
                .as_ref()
                .is_some_and(|c| c.root.viewport_reversed_x)
            {
                target.min(0.)
            } else {
                target.max(0.)
            };
        }
    }

    /// Dispatch both axes as one cancelable wheel event before the default
    /// action. Shell input is in device pixels, DOM deltas are CSS pixels.
    pub fn wheel_at(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        if self.layout_cache.is_none() && self.session.is_some() {
            self.render();
        }
        let css = |v: f32| f64::from(v / self.scale);
        let target = self
            .frame_mouse_target(x, y)
            .map(|(frame, node, cx, cy)| (Some(frame), node, (cx, cy)))
            .or_else(|| {
                self.mouse_target(x, y)
                    .map(|node| (None, node, (css(x), css(y))))
            });
        if let (Some(session), Some((frame, node, position))) = (&self.session, target) {
            let (mut snapshot, lines, allowed) =
                session.dispatch_wheel(frame, node.0, position, (css(dx), css(dy)));
            snapshot.prune_invalid();
            self.adopt_frame_snapshot(snapshot, lines);
            if !allowed {
                return;
            }
        }
        self.scroll_horizontal_at(x, y, dx);
        self.scroll_at(x, y, dy);
    }

    /// Scroll the innermost movable container under the pointer, chaining to the
    /// viewport at its limits. Coordinates and delta are in device pixels.
    pub fn scroll_at(&mut self, x: f32, y: f32, dy: f32) {
        self.scroll_axis_at(x, y, dy, false);
    }

    pub fn scroll_horizontal_at(&mut self, x: f32, y: f32, dx: f32) {
        self.scroll_axis_at(x, y, dx, true);
    }

    fn scroll_axis_at(&mut self, x: f32, y: f32, delta: f32, horizontal: bool) {
        let overflow = if horizontal {
            "overflow-x"
        } else {
            "overflow-y"
        };
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        // Input can arrive in batches before the next paint.
        if self.layout_cache.is_none() && self.session.is_some() {
            self.render();
        }
        if !self.frame_renderers.is_empty() {
            if let Some(id) = self.mouse_target(x, y) {
                if self.scroll_frame(id, delta, horizontal) {
                    return;
                }
            }
        }
        let _host = self.js_context.enter();
        let mut ids = Vec::new();
        if let (Some(target), Some(cache), LoadState::Loaded { doc: Some(doc), .. }) = (
            self.mouse_target(x, y),
            self.layout_cache.as_ref(),
            &self.state,
        ) {
            let mut cur = Some(target);
            while let Some(id) = cur {
                let node = doc.get(id);
                if matches!(&node.data,dom::NodeData::Element(el) if el.tag.eq_ignore_ascii_case("body") || el.tag.eq_ignore_ascii_case("html"))
                {
                    break;
                }
                if cache.styles.get(&id).is_some_and(|style| {
                    style.overflow_scrollport
                        && matches!(style.get_property(overflow).as_str(), "auto" | "scroll")
                }) {
                    ids.push(id.0);
                }
                cur = node.parent;
            }
        }
        if let Some(session) = self.session.as_ref().filter(|_| !ids.is_empty()) {
            let (moved, mut snapshot, lines) =
                session.scroll_elements(&ids, delta / self.scale, horizontal);
            if moved {
                snapshot.prune_invalid();
                self.adopt_frame_snapshot(snapshot, lines);
                return;
            }
        }
        if horizontal {
            self.scroll_horizontal(delta);
        } else {
            self.scroll_by(delta);
        }
    }

    /// Dispatch a raw mouse event of `kind` (e.g. "mousedown", "mouseup", "dblclick",
    /// "contextmenu") to the node under `(x, y)` (device px), with bubbling. An uncanceled press
    /// focuses the enclosing button before mouseup and click. Returns whether a re-render is warranted.
    pub fn dispatch_mouse(&mut self, kind: &str, x: f32, y: f32) -> bool {
        if self.layout_cache.is_none() && self.session.is_some() {
            self.render();
        }
        if let Some((generation, node, cx, cy)) = self.frame_mouse_target(x, y) {
            return self.send_mouse(kind, Some(generation), node, cx, cy);
        }
        let Some(node) = self.mouse_target(x, y) else {
            return false;
        };
        self.send_mouse(
            kind,
            None,
            node,
            (x / self.scale).into(),
            (y / self.scale).into(),
        )
    }

    fn send_mouse(
        &mut self,
        kind: &str,
        frame: Option<u64>,
        node: dom::NodeId,
        cx: f64,
        cy: f64,
    ) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        if kind == "mousedown" {
            self.js_context.set_pointer_focus(true);
        }
        let (mut snapshot, lines, allowed) =
            session.dispatch_mouse_with_default(frame, node.0, kind, cx, cy);
        let focus_target = if frame.is_none() && allowed && kind == "mousedown" {
            mouse_focus_control(&snapshot, node)
                .filter(|&id| !snapshot.control_disabled(id) && !snapshot.disabled_by_fieldset(id))
        } else {
            None
        };
        snapshot.prune_invalid();
        if let LoadState::Loaded { doc, console, .. } = &mut self.state {
            *doc = Some(snapshot);
            console.extend(lines);
            self.layout_cache = None;
            if let Some(target) = focus_target {
                self.focus_control(target);
            }
            return true;
        }
        false
    }

    /// Dispatch a synthetic `click` (device pixel coords, viewport-relative) into the live page
    /// JS: hit-tests the cached layout for the deepest node, fires the page's `click` handlers
    /// (with bubbling) in the persistent runtime, then replaces the rendered DOM with the updated
    /// snapshot and invalidates the layout cache. Returns `true` if a re-render is warranted.
    pub fn dispatch_click(&mut self, x: f32, y: f32) -> bool {
        self.dispatch_modified_click(x, y, KeyInput::default())
    }
    pub fn dispatch_modified_click(&mut self, x: f32, y: f32, modifiers: KeyInput) -> bool {
        let _host = self.js_context.enter();
        if let LoadState::Failed { retry, .. } = &mut self.state {
            let button = error_page::button(self.vp_w as f32, self.vp_h as f32);
            let (x, y) = (x / self.scale, y / self.scale);
            let hit = x >= button.x
                && x < button.x + button.width
                && y >= button.y
                && y < button.y + button.height;
            *retry |= hit;
            return hit;
        }
        // A preceding mouseup can invalidate layout in the same input batch.
        if self.layout_cache.is_none() && self.session.is_some() {
            self.render();
        }
        if let Some((generation, node, cx, cy)) = self.frame_mouse_target(x, y) {
            return self.send_mouse("click", Some(generation), node, cx, cy);
        }
        // Hit-test in layout (document) coordinates: add both viewport offsets.
        let Some(node) = self.mouse_target(x, y) else {
            return false;
        };
        self.sync_script_focus();
        let session = match &self.session {
            Some(s) => s,
            None => return false,
        };
        // clientX/clientY are logical (CSS) px relative to the viewport.
        let cx = (x / self.scale) as f64;
        let cy = (y / self.scale) as f64;
        // A stopped realm cannot deliver events or run activation behavior. Only
        // fall back for a subsequent click, never for one that ran a handler.
        if session.execution_stopped() {
            let Some(url) = self.ordinary_link(node, false) else {
                return false;
            };
            return js::queue_stopped_link(url);
        }
        self.js_context.set_pointer_focus(true);
        // Allow one matching link action during this click, including explicit noopener opens.
        js::set_blank_link(
            self.ordinary_link(node, true)
                .filter(|s| s.starts_with("https://") || s.starts_with("http://")),
        );
        let scroll_control = self
            .layout_cache
            .as_ref()
            .and_then(|cache| deepest_box_at(&cache.root, x + self.scroll_x, y + self.scroll_y))
            .and_then(|b| b.origin())
            .filter(|origin| {
                matches!(
                    origin,
                    layout::BoxOrigin::ColumnMarker(..)
                        | layout::BoxOrigin::ScrollButton(..)
                        | layout::BoxOrigin::ScrollMarker(..)
                )
            });
        let (mut snapshot, mut console, allowed) =
            session.dispatch_modified_mouse(None, node.0, "click", (cx, cy), modifiers);
        js::set_blank_link(None);
        if let Some(origin) = scroll_control.filter(|_| allowed) {
            let (updated, lines) = session.activate_scroll_control(origin);
            snapshot = updated;
            console.extend(lines);
        }
        snapshot.prune_invalid();
        let file_chooser_req = if allowed && scroll_control.is_none() {
            self.activate_file_chooser(&snapshot, node)
        } else {
            None
        };
        if let (Some(req), Some(handler)) = (file_chooser_req, self.file_chooser_handler.clone()) {
            handler(req);
        }

        // New text focus: the nearest ancestor-or-self of the hit node that is an editable text
        // field (text-like <input> / <textarea>), else clear focus. Computed against the new
        // snapshot so the node ids are valid in the doc we're about to store.
        // A click handler can move focus itself. Its events have already run.
        let script_focus = self.js_context.focus_id().map(dom::NodeId);
        let new_focus = if script_focus != self.focused_node {
            self.focused_node = script_focus;
            self.focus_value = script_focus.and_then(|id| node_value(&snapshot, id));
            script_focus
        } else if mouse_focus_control(&snapshot, node).is_some() {
            // Mousedown already handled focus, including preventDefault.
            script_focus
        } else {
            editable_text_ancestor(&snapshot, node)
        };
        js::set_interaction_state(self.hovered_node.map(|n| n.0), new_focus.map(|n| n.0));
        let session = self.session.as_ref().unwrap();

        // Focus transition: if focus moved, fire blur (+ change if the old field's value changed)
        // on the old field, then focus on the new field. focus/blur do not bubble.
        if self.focused_node != new_focus {
            if let Some(old) = self.focused_node {
                if old.0 < snapshot.len() {
                    // change fires first (bubbles) when the value differs from focus time.
                    let cur_val = node_value(&snapshot, old);
                    if self.focus_value.is_some()
                        && self.focus_value.as_deref() != cur_val.as_deref()
                    {
                        let (s, c) = session.fire_event(old.0, "change");
                        snapshot = s;
                        snapshot.prune_invalid();
                        console.extend(c);
                    }
                    let (s, c) = session.fire_event_nonbubbling(old.0, "blur");
                    snapshot = s;
                    snapshot.prune_invalid();
                    console.extend(c);
                    let (s, c) = session.fire_event(old.0, "focusout");
                    snapshot = s;
                    snapshot.prune_invalid();
                    console.extend(c);
                }
            }
            if let Some(newf) = new_focus {
                let (s, c) = session.fire_event_nonbubbling(newf.0, "focus");
                snapshot = s;
                snapshot.prune_invalid();
                console.extend(c);
                let (s, c) = session.fire_event(newf.0, "focusin");
                snapshot = s;
                snapshot.prune_invalid();
                console.extend(c);
            }
            self.focus_value = new_focus.and_then(|n| node_value(&snapshot, n));
        }
        self.focused_node = new_focus;
        js::set_interaction_state(self.hovered_node.map(|n| n.0), new_focus.map(|n| n.0));

        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None; // DOM may have changed → re-cascade/layout/paint
            self.apply_pending_scroll(); // a click handler may have called scrollTo/scrollIntoView
            true
        } else {
            false
        }
    }

    /// Hit-test the cached layout at framebuffer device-pixel `(x, y)` (viewport-relative) and, if
    /// the deepest box hit belongs to (or descends from) a `<select>`, return a [`SelectHit`] with
    /// the select's option labels, the currently-selected index, and the select's on-screen rect
    /// (DEVICE px, scroll already subtracted) so the platform shell can pop up a native dropdown.
    /// Returns `None` when there's no cached layout/DOM, no box hit, or no enclosing `<select>`.
    pub fn select_at(&self, x: f32, y: f32) -> Option<SelectHit> {
        let cache = self.layout_cache.as_ref()?;
        let doc = match &self.state {
            LoadState::Loaded { doc: Some(d), .. } => d,
            _ => return None,
        };
        // Same hit-test mapping as dispatch_click: layout coords add both scroll offsets.
        let node = deepest_node_at(&cache.root, x + self.scroll_x, y + self.scroll_y)?;

        // Nearest ancestor-or-self <select>.
        let mut cur = Some(node);
        let select_id = loop {
            let id = cur?;
            if id.0 < doc.len() {
                if let dom::NodeData::Element(el) = &doc.get(id).data {
                    if el.tag.eq_ignore_ascii_case("select") && !el.attrs.contains_key("disabled") {
                        break id;
                    }
                }
            }
            cur = doc.get(id).parent;
        };

        if doc.list_box_rows(select_id).is_some() {
            return None;
        }
        // Collect descendant <option>s (depth-first, including inside <optgroup>).
        let options = collect_options(doc, select_id);
        if options.is_empty() {
            return None;
        }
        let labels: Vec<String> = options.iter().map(|&o| option_text(doc, o)).collect();
        let selected = selected_option_index(doc, select_id, &options);

        // The select's principal box rect (device px), viewport-relative.
        let mut rects: HashMap<usize, layout::Rect> = HashMap::new();
        collect_node_rects(&cache.root, &self.state, &cache.styles, &mut rects);
        let r = rects.get(&select_id.0)?;
        Some(SelectHit {
            node_id: select_id.0,
            x: fnum(r.x - self.scroll_x),
            y: fnum(r.y - self.scroll_y),
            width: fnum(r.width),
            height: fnum(r.height),
            options: labels,
            selected,
        })
    }

    /// Pick the `index`-th `<option>` of the `<select>` `node_id`: marks it selected (clearing the
    /// others), updates the select's `value`, and fires bubbling `input` then `change` through the
    /// live JS session so the page's handlers run. Adopts the updated DOM snapshot and invalidates
    /// the layout cache (mirrors the checkbox-toggle path). Returns whether the selection changed.
    pub fn set_select_index(&mut self, node_id: usize, index: usize) -> bool {
        let session = match &self.session {
            Some(s) => s,
            None => return false,
        };
        let (changed, mut snapshot, console) = session.set_select_index(node_id, index);
        snapshot.prune_invalid();
        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None; // selection changed the DOM → re-cascade/layout/paint
        }
        changed
    }

    /// Begin a text selection at viewport-relative device pixel `(x, y)`: set the anchor (and the
    /// focus, so it starts collapsed) to that DOCUMENT-space point. The caller passes the SAME
    /// pre-scroll coordinates it would pass to [`dispatch_click`]; the engine folds in both scroll offsets
    /// here so the stored point is in document space and stays valid as the page scrolls.
    pub fn selection_start(&mut self, x: f32, y: f32) {
        let p = Point {
            x: x + self.scroll_x,
            y: y + self.scroll_y,
        };
        self.selection = Some((p, p));
    }

    /// Extend the active selection's focus to viewport-relative device pixel `(x, y)` (document
    /// space after folding in the viewport offsets), keeping the anchor fixed. No-op if no selection exists.
    pub fn selection_extend(&mut self, x: f32, y: f32) {
        let p = Point {
            x: x + self.scroll_x,
            y: y + self.scroll_y,
        };
        if let Some((anchor, _)) = self.selection {
            self.selection = Some((anchor, p));
        } else {
            self.selection = Some((p, p));
        }
    }

    /// Clear any active text selection.
    pub fn selection_clear(&mut self) {
        self.selection = None;
    }

    /// Whether there is a non-empty text selection (anchor and focus resolve to different text
    /// positions). A collapsed selection (a bare click, no drag) reports `false`.
    pub fn has_selection(&self) -> bool {
        !self.selected_text().is_empty()
    }

    /// Resolve the current selection (if any) into a per-text-run highlight range: a vector parallel
    /// to [`collect_text_runs`]'s output where entry `i` is `Some((start_char, end_char))` if run `i`
    /// has selected characters in `[start_char, end_char)`, else `None`. Empty vec when there is no
    /// (non-collapsed) selection. The painter walks text runs in the same DFS order and consults this.
    pub(crate) fn selection_ranges(&self, runs: &[TextRun]) -> Vec<Option<(usize, usize)>> {
        let (a, f) = match self.selection {
            Some(s) => s,
            None => return Vec::new(),
        };
        let font = match self.font.as_ref() {
            Some(font) => font,
            None => return Vec::new(),
        };
        if runs.is_empty() {
            return Vec::new();
        }
        let fonts = Fonts {
            system: font,
            faces: self.active_fonts.as_ref().unwrap_or(&self.font_faces),
        };
        let pa = resolve_text_position(runs, &fonts, a);
        let pf = resolve_text_position(runs, &fonts, f);
        let (start, end) = if pa <= pf { (pa, pf) } else { (pf, pa) };
        if start == end {
            return Vec::new();
        }
        let mut out = vec![None; runs.len()];
        for (ri, slot) in out.iter_mut().enumerate() {
            if ri < start.0 || ri > end.0 {
                continue;
            }
            let len = runs[ri].text.chars().count();
            let s = if ri == start.0 { start.1 } else { 0 };
            let e = if ri == end.0 { end.1 } else { len };
            let s = s.min(len);
            let e = e.min(len);
            if s < e {
                *slot = Some((s, e));
            }
        }
        out
    }

    /// The selected text of the current selection, resolved against the cached layout: the anchor
    /// and focus document points are mapped to (run, char) text positions, ordered, and the runs
    /// between them concatenated (runs on different lines joined with a newline). Empty when there
    /// is no selection, no layout, or the selection is collapsed (zero-length).
    pub fn selected_text(&self) -> String {
        let (a, f) = match self.selection {
            Some(s) => s,
            None => return String::new(),
        };
        let cache = match self.layout_cache.as_ref() {
            Some(c) => c,
            None => return String::new(),
        };
        let font = match self.font.as_ref() {
            Some(font) => font,
            None => return String::new(),
        };
        let runs = collect_text_runs(&cache.root);
        if runs.is_empty() {
            return String::new();
        }
        let fonts = Fonts {
            system: font,
            faces: self.active_fonts.as_ref().unwrap_or(&self.font_faces),
        };
        let pa = resolve_text_position(&runs, &fonts, a);
        let pf = resolve_text_position(&runs, &fonts, f);
        // Order start <= end in (run, char) linear order.
        let (start, end) = if pa <= pf { (pa, pf) } else { (pf, pa) };
        if start == end {
            return String::new();
        }

        let mut out = String::new();
        for ri in start.0..=end.0 {
            let run = &runs[ri];
            let chars: Vec<char> = run.text.chars().collect();
            let s = if ri == start.0 { start.1 } else { 0 };
            let e = if ri == end.0 { end.1 } else { chars.len() };
            let s = s.min(chars.len());
            let e = e.min(chars.len());
            if s >= e {
                continue;
            }
            if !out.is_empty() {
                // Join consecutive runs: a newline when the next run sits on a lower line (its top
                // is clearly below the previous run's top), otherwise a space. This approximates
                // paragraph/line breaks without true bidi/line-box reconstruction.
                let prev = &runs[ri - 1];
                if run.rect.y > prev.rect.y + prev.rect.height * 0.5 {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            out.extend(&chars[s..e]);
        }
        out
    }

    /// Dispatch a synthetic pointer move (device pixel coords, viewport-relative) into the live page
    /// JS. Hit-tests the deepest node under the pointer; if it changed since the last move, fires
    /// `mouseout`/`mouseleave` on the old node and `mouseover`/`mouseenter`/`mousemove` on the new
    /// one, adopts the updated snapshot, and invalidates the layout cache. Returns `true` if the
    /// hovered node changed (a re-render may be warranted); `false` (cheap no-op) if unchanged.
    pub fn dispatch_move(&mut self, x: f32, y: f32) -> bool {
        if self.layout_cache.is_none() && !self.frame_renderers.is_empty() {
            self.render();
        }
        if let Some((generation, node, cx, cy)) = self.frame_mouse_target(x, y) {
            return self.send_mouse("mousemove", Some(generation), node, cx, cy);
        }
        self.pointer_position = Some((x, y));
        self.pointer_scroll = (self.scroll_x, self.scroll_y);
        self.update_hover(x, y, true)
    }

    pub(crate) fn update_hover(&mut self, x: f32, y: f32, moved: bool) -> bool {
        self.sync_script_focus();
        let _host = self.js_context.enter();
        // Text runs belong to their enclosing element. Non-bubbling enter
        // and leave events must target the same element as the press.
        let node = self.mouse_target(x, y);
        let mut control_changed = false;
        if let (Some(cache), Some(session), LoadState::Loaded { doc: Some(doc), .. }) =
            (&self.layout_cache, &self.session, &self.state)
        {
            let next =
                deepest_box_at(&cache.root, x + self.scroll_x, y + self.scroll_y).and_then(|b| {
                    match b.origin()? {
                        layout::BoxOrigin::ScrollMarkerGroup(owner) => {
                            Some(dom::ScrollControl::Group(owner))
                        }
                        layout::BoxOrigin::ScrollButton(owner, index) => {
                            Some(dom::ScrollControl::Button { owner, index })
                        }
                        layout::BoxOrigin::ScrollMarker(target, _) => {
                            let mut node = doc.get(target).parent;
                            while let Some(owner) = node {
                                if cache.styles.get(&owner).is_some_and(|s| {
                                    s.marker_group.is_some() && s.overflow_scrollport
                                }) {
                                    return Some(dom::ScrollControl::Marker { owner, target });
                                }
                                node = doc.get(owner).parent;
                            }
                            None
                        }
                        _ => None,
                    }
                });
            if next != doc.hovered_scroll_control {
                let (snapshot, lines) = session.hover_scroll_control(next);
                self.adopt_frame_snapshot(snapshot, lines);
                control_changed = true;
            }
        }
        if node == self.hovered_node && control_changed {
            return true;
        }
        // Unchanged target: no-op (hover stays cheap; we avoid per-pixel churn).
        if node == self.hovered_node {
            return false;
        }
        js::set_interaction_state(node.map(|n| n.0), self.focused_node.map(|n| n.0));
        let session = match &self.session {
            Some(s) => s,
            None => {
                self.hovered_node = node;
                return false;
            }
        };
        let cx = (x / self.scale) as f64;
        let cy = (y / self.scale) as f64;

        let old = self.hovered_node;
        let mut snapshot: Option<dom::Document> = None;
        let mut console: Vec<String> = Vec::new();
        let mut run = |s: &js::Session, id: usize, kind: &str, bubbles: bool| {
            let (mut snap, c) = if bubbles {
                s.dispatch_event(id, kind, cx, cy)
            } else {
                s.fire_event_nonbubbling(id, kind)
            };
            snap.prune_invalid();
            console.extend(c);
            snapshot = Some(snap);
        };

        if let Some(h) = old {
            run(session, h.0, "mouseout", true);
            run(session, h.0, "mouseleave", false);
        }
        if let Some(n) = node {
            run(session, n.0, "mouseover", true);
            run(session, n.0, "mouseenter", false);
            if moved {
                run(session, n.0, "mousemove", true);
            }
        }

        self.hovered_node = node;
        // The hovered node changed: invalidate layout so `:hover` rules re-cascade/repaint even
        // when no JS snapshot was produced.
        self.layout_cache = None;
        if let Some(snap) = snapshot {
            if let LoadState::Loaded {
                doc, console: c, ..
            } = &mut self.state
            {
                *doc = Some(snap);
                c.extend(console);
                return true;
            }
        }
        // Hovered node changed but produced no snapshot (e.g. both None paths): still a change.
        true
    }

    /// Focus an editable text field without generating a pointer click. Used by keyboard
    /// automation; subsequent keys follow the same path as the native desktop shell.
    pub fn focus_text_field(&mut self, node_id: usize) -> bool {
        let node = dom::NodeId(node_id);
        let valid = matches!(&self.state, LoadState::Loaded { doc: Some(d), .. }
            if node_id < d.len() && is_editable_text_field(d, node));
        valid && self.focus_control(node)
    }

    /// WebDriver sends keyboard input to editable fields and list boxes.
    pub fn focus_keyboard_control(&mut self, node_id: usize) -> bool {
        let node = dom::NodeId(node_id);
        let list = matches!(&self.state, LoadState::Loaded { doc: Some(d), .. }
            if node_id < d.len() && d.list_box_rows(node).is_some()
                && !d.control_disabled(node) && !d.disabled_by_fieldset(node));
        if list {
            self.focus_control(node)
        } else {
            self.focus_text_field(node_id)
        }
    }

    fn focus_control(&mut self, node: dom::NodeId) -> bool {
        self.sync_script_focus();
        let _host = self.js_context.enter();
        let node_id = node.0;
        if self.session.is_none() {
            return false;
        }
        if self.focused_node == Some(node) {
            return true;
        }
        let session = self.session.as_ref().unwrap();
        let mut snapshot = match &self.state {
            LoadState::Loaded { doc: Some(doc), .. } => doc.clone(),
            _ => return false,
        };
        let mut console = Vec::new();
        if let Some(old) = self.focused_node.filter(|old| old.0 < snapshot.len()) {
            if self.focus_value.is_some() && self.focus_value != node_value(&snapshot, old) {
                let (_, lines) = session.fire_event(old.0, "change");
                console.extend(lines);
            }
            let (_, lines) = session.fire_event_nonbubbling(old.0, "blur");
            console.extend(lines);
            let (doc, lines) = session.fire_event(old.0, "focusout");
            snapshot = doc;
            console.extend(lines);
        }
        self.focused_node = Some(node);
        self.focus_value = is_editable_text_field(&snapshot, node)
            .then(|| node_value(&snapshot, node))
            .flatten();
        js::set_interaction_state(self.hovered_node.map(|n| n.0), Some(node_id));
        let (_, lines) = session.fire_event_nonbubbling(node_id, "focus");
        console.extend(lines);
        let (mut snapshot, lines) = session.fire_event(node_id, "focusin");
        snapshot.prune_invalid();
        console.extend(lines);
        if let LoadState::Loaded {
            doc,
            console: lines,
            ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            lines.extend(console);
        }
        self.layout_cache = None;
        true
    }

    pub(crate) fn sync_script_focus(&mut self) {
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return;
        };
        let next = self
            .js_context
            .focus_id()
            .filter(|&id| id < doc.len())
            .map(dom::NodeId);
        if self.focused_node != next {
            self.focused_node = next;
            self.focus_value = next
                .filter(|&n| is_editable_text_field(doc, n))
                .and_then(|n| node_value(doc, n));
            self.layout_cache = None;
        }
    }

    /// Deliver a physical key press. Tab may start at the document without a focused control.
    pub fn dispatch_key(&mut self, key: &str, code: &str) -> bool {
        self.dispatch_key_input(key, code, KeyInput::default())
    }

    /// False hands focus back to the shell at the edge of the document.
    pub fn dispatch_tab(&mut self, backward: bool) -> bool {
        self.dispatch_key_input(
            "Tab",
            "Tab",
            KeyInput {
                shift: backward,
                ..Default::default()
            },
        )
    }

    pub fn dispatch_key_input(&mut self, key: &str, code: &str, input: KeyInput) -> bool {
        if let LoadState::Failed { retry, focused, .. } = &mut self.state {
            if input.action == KeyAction::Up {
                return false;
            }
            if key == "Tab" {
                *focused = !*focused;
                return *focused;
            }
            if *focused && matches!(key, "Enter" | " ") {
                *retry = true;
                return true;
            }
            return false;
        }
        if input.action != KeyAction::Up && !(input.ctrl || input.meta || input.alt) {
            self.js_context.set_pointer_focus(false);
        }
        self.sync_script_focus();
        if key == "Tab" {
            self.prepare_script_layout();
        }
        let node = match self.focused_node {
            Some(n) => n,
            None if key == "Tab" || input.action != KeyAction::Press => dom::NodeId(0),
            None => return false,
        };
        let session = match &self.session {
            Some(s) => s,
            None => return false,
        };
        let (mut snapshot, console, leave_page) =
            session.dispatch_key_input(node.0, key, code, input);
        snapshot.prune_invalid();
        if key == "Enter" && input.action != KeyAction::Up && node.0 != 0 {
            self.focus_value = node_value(&snapshot, node);
        }

        if let LoadState::Loaded {
            doc, console: c, ..
        } = &mut self.state
        {
            *doc = Some(snapshot);
            c.extend(console);
            self.layout_cache = None;
            if key == "Tab" {
                self.sync_script_focus();
                self.apply_pending_scroll();
            }
            !leave_page
        } else {
            false
        }
    }

    /// Whether the engine currently has an editable text field (text-like `<input>` / `<textarea>`)
    /// focused in the live document. The platform layer can use this to decide whether to forward
    /// key events to the page (vs. treating them as browser shortcuts).
    pub fn has_text_focus(&self) -> bool {
        self.focus_matches(is_editable_text_field)
    }
    pub fn has_list_box_focus(&self) -> bool {
        self.focus_matches(|doc, id| doc.list_box_rows(id).is_some())
    }
    fn focus_matches(&self, matches: fn(&dom::Document, dom::NodeId) -> bool) -> bool {
        let node = match self.js_context.focus_id().map(dom::NodeId) {
            Some(n) => n,
            None => return false,
        };
        match &self.state {
            LoadState::Loaded { doc: Some(d), .. } => node.0 < d.len() && matches(d, node),
            _ => false,
        }
    }

    fn prepare_script_layout(&mut self) {
        if self.session.is_some() {
            let dw = ((self.vp_w as f32) * self.scale).round().max(1.0) as u32;
            let dh = ((self.vp_h as f32) * self.scale).round().max(1.0) as u32;
            if self.ensure_layout(dw, dh, 0.0) {
                self.push_layout_rects();
            }
        }
    }

    /// Run any due timers / microtasks in the live page JS (e.g. deferred work, animation steps)
    /// and adopt the updated DOM snapshot. Returns `true` if a re-render is warranted.
    pub fn tick(&mut self) -> bool {
        self.tick_inner(true)
    }

    /// The desktop paints dirty state immediately into page layers.
    pub fn tick_for_presentation(&mut self) -> bool {
        self.tick_inner(false)
    }

    fn tick_inner(&mut self, paint: bool) -> bool {
        // Make sure the JS side has up-to-date element geometry BEFORE this tick runs page script.
        // Scripts execute inside `session.tick()` and may synchronously read layout-dependent APIs
        // (`getBoundingClientRect`, `elementFromPoint`, `caretPositionFromPoint`, `caretRangeFromPoint`,
        // …) which are served from the engine-pushed `layout_rects`. Headless drivers (e.g. the WPT
        // runner) never call `render()`, so without this the rect table would stay empty and those
        // reads return 0/null. Cheap when the cache is already valid (`ensure_layout` → false, no push).
        let images_changed = self.poll_lazy_images();
        let animating = self.animations.running();
        if animating {
            self.layout_cache = None;
        }
        self.prepare_script_layout();
        let mut dirty = self.advance_videos(Instant::now())
            || animating
            || images_changed
            || self.scrollbars.needs_paint();
        // Dispatch after publishing the sampled style. Handlers may remove
        // animated nodes or start new animations for the next rendering update.
        let changes = self.animations.take_events();
        if let Some(session) = &self.session {
            if !changes.is_empty() {
                let (mut snapshot, lines) = session.animation_events(changes);
                snapshot.prune_invalid();
                dirty |= self.adopt_frame_snapshot(snapshot, lines);
            }
        }
        dirty |= self.deliver_stylesheet_events();
        let session = match &self.session {
            Some(s) => s,
            None => return dirty,
        };
        // `None` => nothing was due this tick; cheap no-op (no snapshot clone, no re-render).
        if let Some((mut snapshot, console)) = session.tick() {
            snapshot.prune_invalid();
            dirty |= self.adopt_frame_snapshot(snapshot, console);
        }
        // Re-evaluate IntersectionObserver/ResizeObserver geometry against the current scroll
        // offset + viewport every tick. As the user scrolls, scroll_y changes and previously
        // off-screen targets become intersecting → lazy-load / reveal callbacks fire. Cheap when
        // the page has no such observers (one tiny eval).
        if self.deliver_observations() {
            dirty = true;
        }
        if self.apply_pending_scroll() {
            dirty = true;
        }
        // Headless drivers also need rendering opportunities: a subsequent animation callback
        // must observe the cost of painting the previous task, including child documents.
        if dirty && paint {
            self.render();
        }
        dirty
    }

    /// Apply a JS-requested scroll (`window.scrollTo` / `element.scrollIntoView`): the JS native
    /// stored a document-CSS-px target; convert to device px and move the scroll offset. Returns
    /// whether the offset changed (so the caller re-renders). The render clamps to the document extent.
    pub(crate) fn apply_pending_scroll(&mut self) -> bool {
        let _host = self.js_context.enter();
        let mut changed = false;
        if let Some(x_css) = js::take_pending_scroll_x() {
            let x = x_css * self.scale;
            if x != self.scroll_x {
                self.scroll_x = x;
                changed = true;
            }
        }
        if let Some(y_css) = js::take_pending_scroll() {
            self.fragment_anchor = None;
            let y = (y_css * self.scale).max(0.0);
            if (y - self.scroll_y).abs() > 0.5 {
                self.scroll_y = y;
                return true;
            }
        }
        changed
    }

    /// Compute IntersectionObserver / ResizeObserver geometry for the page's observed targets and,
    /// when an observation changes (or it's the first one), fire the JS callbacks.
    ///
    /// Geometry is computed in Rust from the cached layout tree (all in device pixels — layout is
    /// built at the device viewport size, so "CSS px" and device px coincide here and scroll_y is
    /// already device px). The IntersectionObserver root is the viewport. ResizeObserver reports
    /// the border-box size (we don't subtract padding/border — a documented simplification).
    ///
    /// Returns `true` if a callback fired and the DOM snapshot was adopted (so a re-render is
    /// warranted). Cheap no-op when the page has no IO/RO observers (one tiny eval per call).
    pub fn deliver_observations(&mut self) -> bool {
        // Read the observed-targets list (empty when the page registered no IO/RO observers).
        let targets_json = match &self.session {
            Some(s) => s.observed_targets(),
            None => return false,
        };
        if targets_json.is_empty() || targets_json == "[]" {
            return false;
        }
        let targets: Vec<ObservedTarget> = match parse_observed_targets(&targets_json) {
            Some(t) if !t.is_empty() => t,
            _ => return false,
        };

        // Make sure layout reflects the current viewport, then map NodeId -> border-box rect.
        let dw = ((self.vp_w as f32) * self.scale).round().max(1.0) as u32;
        let dh = ((self.vp_h as f32) * self.scale).round().max(1.0) as u32;
        if self.ensure_layout(dw, dh, 0.0) {
            self.push_layout_rects();
        }
        let Some(cache) = self.layout_cache.as_mut() else {
            return false;
        };
        let rects = cache
            .observer_rects
            .get_or_insert_with(|| match &self.state {
                LoadState::Loaded { doc: Some(doc), .. } => {
                    layout::node_rects(&cache.root, doc, &cache.styles)
                }
                _ => HashMap::new(),
            });

        // Viewport visible region in layout (device-px) coords.
        let root_w = dw as f32;
        let root_h = dh as f32;
        let view_top = self.scroll_y;
        let view_bottom = self.scroll_y + root_h;
        let view_left = self.scroll_x;
        let view_right = view_left + root_w;

        // Intersect the target with ancestor clips, leaving its own bounding
        // box intact for boundingClientRect and the ratio denominator.
        let mut clips: HashMap<_, _> = targets
            .iter()
            .filter(|t| matches!(t.kind, ObsKind::Io))
            .map(|t| (t.node_id, None))
            .collect();
        if !clips.is_empty() {
            let mut pending = vec![(
                &cache.root,
                [
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                    f32::INFINITY,
                    f32::INFINITY,
                ],
            )];
            while let Some((b, mut edges)) = pending.pop() {
                if let Some(slot) = b.node.and_then(|n| clips.get_mut(&n.0)) {
                    slot.get_or_insert(edges);
                }
                if b.style.has_overflow_clip() {
                    let [x, y] = b.style.overflow_clip_axes();
                    let clip = b.overflow_clip_geometry().0;
                    if x {
                        edges[0] = edges[0].max(clip.x);
                        edges[2] = edges[2].min(clip.x + clip.width);
                    }
                    if y {
                        edges[1] = edges[1].max(clip.y);
                        edges[3] = edges[3].min(clip.y + clip.height);
                    }
                }
                pending.extend(b.children.iter().map(|child| (child, edges)));
            }
        }

        // Build the delivery JSON, recording only changed/initial observations.
        let mut items: Vec<String> = Vec::new();
        for t in &targets {
            let rect = match rects.get(&t.node_id) {
                Some(r) => *r,
                None => continue, // not laid out (display:none / detached): no geometry to report
            };
            match t.kind {
                ObsKind::Io => {
                    // Element rect in document coords; intersection with the viewport region.
                    let ex0 = rect.x;
                    let ey0 = rect.y;
                    let ex1 = rect.x + rect.width;
                    let ey1 = rect.y + rect.height;
                    let [top, right, bottom, left] = t.margin;
                    let [cx0, cy0, cx1, cy1] = clips[&t.node_id].unwrap_or([ex0, ey0, ex1, ey1]);
                    let ix0 = ex0.max(view_left - left).max(cx0);
                    let iy0 = ey0.max(view_top - top).max(cy0);
                    let ix1 = ex1.min(view_right + right).min(cx1);
                    let iy1 = ey1.min(view_bottom + bottom).min(cy1);
                    let iw = (ix1 - ix0).max(0.0);
                    let ih = (iy1 - iy0).max(0.0);
                    let overlap = iw * ih;
                    // Touching edges intersect, including zero-area scroll sentinels.
                    let is_intersecting = ix1 >= ix0 && iy1 >= iy0;
                    let elem_area = rect.width * rect.height;
                    let ratio = if elem_area > 0.0 {
                        (overlap / elem_area).clamp(0.0, 1.0)
                    } else if is_intersecting {
                        1.0
                    } else {
                        0.0
                    };
                    let key = (t.observer_id, t.node_id);
                    let level = t
                        .thresholds
                        .partition_point(|&threshold| ratio >= threshold);
                    let current = (is_intersecting, level);
                    if self.prev_intersecting.insert(key, current) == Some(current) {
                        continue;
                    }
                    // Report the element rect relative to the viewport (clientRect-style: subtract
                    // the scroll offset) so JS sees usual top/left semantics.
                    items.push(format!(
                        "{{\"kind\":\"io\",\"observerId\":{},\"nodeId\":{},\"isIntersecting\":{},\"intersectionRatio\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"ix\":{},\"iy\":{},\"iw\":{},\"ih\":{},\"rootX\":{},\"rootY\":{},\"rootW\":{},\"rootH\":{}}}",
                        t.observer_id, t.node_id, is_intersecting, ratio,
                        fnum(rect.x - view_left), fnum(rect.y - view_top), fnum(rect.width), fnum(rect.height),
                        fnum(ix0 - view_left), fnum(iy0 - view_top), fnum(iw), fnum(ih),
                        fnum(-left), fnum(-top), fnum(root_w+left+right), fnum(root_h+top+bottom),
                    ));
                }
                ObsKind::Ro => {
                    let w = rect.width;
                    let h = rect.height;
                    let key = (t.observer_id, t.node_id);
                    let changed = match self.prev_size.get(&key) {
                        Some(&(pw, ph)) => (pw - w).abs() > 0.01 || (ph - h).abs() > 0.01,
                        None => true, // initial observation always fires
                    };
                    self.prev_size.insert(key, (w, h));
                    if !changed {
                        continue;
                    }
                    items.push(format!(
                        "{{\"kind\":\"ro\",\"observerId\":{},\"nodeId\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{}}}",
                        t.observer_id, t.node_id, fnum(0.0), fnum(0.0), fnum(w), fnum(h),
                    ));
                }
            }
        }

        if items.is_empty() {
            return false;
        }
        let arr = format!("[{}]", items.join(","));
        let session = match &self.session {
            Some(s) => s,
            None => return false,
        };
        let (mut snapshot, console) = session.deliver_observations(&arr);
        snapshot.prune_invalid();
        self.adopt_frame_snapshot(snapshot, console)
    }

    // Scroll handlers, timers and observers can schedule paint without
    // touching a connected node. Keep their logs and detached DOM changes
    // without discarding the layout. A focused text control can move its
    // caret without changing any attribute.
    pub(crate) fn adopt_frame_snapshot(
        &mut self,
        snapshot: dom::Document,
        console: Vec<String>,
    ) -> bool {
        let LoadState::Loaded {
            doc,
            console: lines,
            ..
        } = &mut self.state
        else {
            return false;
        };
        // A focused field alone does not invalidate the entire document.
        // Selection changes can leave the DOM snapshot untouched, however.
        if self.layout_cache.as_ref().is_some_and(|cache| {
            self.focused_node.is_some_and(|id| {
                id.0 < snapshot.len()
                    && is_editable_text_field(&snapshot, id)
                    && self.session.as_ref().and_then(|s| s.caret_offset(id)) != cache.caret_offset
            })
        }) {
            self.layout_cache = None;
        } else if let (Some(cache), Some(old)) = (&mut self.layout_cache, doc.as_ref()) {
            if cache.before_edits.is_none() && !old.shares_snapshot(&snapshot) {
                cache.before_edits = doc.take();
            }
        }
        *doc = Some(snapshot);
        lines.extend(console);
        true
    }
}
