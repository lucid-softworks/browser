//! HTML option ownership and selectedness are shared by live collections,
//! CSS pseudo-classes and native control layout.
use super::{Document, NodeData, NodeId};

impl Document {
    pub fn disabled_by_fieldset(&self, mut id: NodeId) -> bool {
        while let Some(parent) = self.get(id).parent {
            let node = self.get(parent);
            if matches!(&node.data, NodeData::Element(e) if e.tag == "fieldset" && e.attrs.contains_key("disabled"))
            {
                // Only descendants of the fieldset's first legend are exempt.
                let legend = node.children.iter().find(
                    |&&n| matches!(&self.get(n).data, NodeData::Element(e) if e.tag == "legend"),
                );
                if legend != Some(&id) {
                    return true;
                }
            }
            id = parent;
        }
        false
    }

    fn control_tag(&self, id: NodeId) -> &str {
        match &self.get(id).data {
            NodeData::Element(e) if e.namespace.is_none() => &e.tag,
            _ => "",
        }
    }
    fn control_attr(&self, id: NodeId, name: &str) -> bool {
        matches!(&self.get(id).data,NodeData::Element(e) if e.attrs.contains_key(name))
    }
    /// Wrappers are transparent, but a second group or a nested option
    /// terminates the search. Selected content is a display copy.
    pub fn option_owner(&self, id: NodeId) -> Option<NodeId> {
        let mut grouped = self.control_tag(id) == "optgroup";
        let mut parent = self.get(id).parent;
        while let Some(p) = parent {
            match self.control_tag(p) {
                "select" => return Some(p),
                "option" | "hr" | "datalist" | "selectedcontent" => return None,
                "optgroup" if grouped => return None,
                "optgroup" => grouped = true,
                _ => {}
            }
            parent = self.get(p).parent;
        }
        None
    }
    pub fn control_disabled(&self, id: NodeId) -> bool {
        if self.control_attr(id, "disabled") {
            return true;
        }
        match self.control_tag(id) {
            "input" | "button" | "textarea" | "select" | "fieldset" => {
                let mut child = id;
                while let Some(parent) = self.get(child).parent {
                    if self.control_tag(parent) == "fieldset"
                        && self.control_attr(parent, "disabled")
                        && self
                            .get(parent)
                            .children
                            .iter()
                            .find(|&&node| self.control_tag(node) == "legend")
                            != Some(&child)
                    {
                        return true;
                    }
                    child = parent;
                }
                false
            }
            "option" => {
                let mut parent = self.get(id).parent;
                while let Some(p) = parent {
                    match self.control_tag(p) {
                        "optgroup" | "select" => return self.control_disabled(p),
                        "option" | "hr" | "datalist" | "selectedcontent" => return false,
                        _ => parent = self.get(p).parent,
                    }
                }
                false
            }
            "optgroup" => self
                .option_owner(id)
                .is_some_and(|s| self.control_attr(s, "disabled")),
            _ => false,
        }
    }
    pub fn select_options(&self, select: NodeId) -> Vec<NodeId> {
        let mut ids = Vec::new();
        let mut stack: Vec<_> = self.get(select).children.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            if self.control_tag(id) == "option" {
                if self.option_owner(id) == Some(select) {
                    ids.push(id);
                }
            } else if !matches!(
                self.control_tag(id),
                "select" | "hr" | "datalist" | "selectedcontent"
            ) {
                stack.extend(self.get(id).children.iter().rev().copied());
            }
        }
        ids
    }
    pub fn option_default_selected(&self, id: NodeId) -> bool {
        self.control_attr(id, "selected")
    }
    fn marked(&self, id: NodeId) -> bool {
        self.get(id)
            .selectedness
            .unwrap_or_else(|| self.option_default_selected(id))
    }
    /// HTML display size for list boxes. A normal collapsed select has no rows.
    pub fn list_box_rows(&self, id: NodeId) -> Option<u32> {
        let NodeData::Element(el) = &self.get(id).data else {
            return None;
        };
        if el.tag != "select" {
            return None;
        }
        let multiple = el.attrs.contains_key("multiple");
        let rows = el
            .attrs
            .get("size")
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(if multiple { 4 } else { 1 });
        (multiple || rows > 1).then_some(rows)
    }

    pub fn selected_options(&self, select: NodeId) -> Vec<NodeId> {
        let ids = self.select_options(select);
        if self.control_attr(select, "multiple") {
            return ids.into_iter().filter(|&id| self.marked(id)).collect();
        }
        if let Some(id) = ids.iter().rev().copied().find(|&id| self.marked(id)) {
            return vec![id];
        }
        let list = self.list_box_rows(select).is_some();
        if list
            || ids
                .iter()
                .all(|&id| self.get(id).selectedness == Some(false))
        {
            return Vec::new();
        }
        ids.into_iter()
            .find(|&id| !self.control_disabled(id))
            .into_iter()
            .collect()
    }
    pub fn option_selected(&self, id: NodeId) -> bool {
        self.option_owner(id).map_or_else(
            || self.marked(id),
            |s| self.selected_options(s).contains(&id),
        )
    }
    pub fn choose_option(&mut self, select: NodeId, chosen: Option<NodeId>) {
        for id in self.select_options(select) {
            self.get_mut(id).selectedness = Some(Some(id) == chosen);
        }
    }
    pub fn set_option_selected(&mut self, id: NodeId, value: bool) {
        self.get_mut(id).selectedness = Some(value);
        if let Some(select) = self.option_owner(id) {
            if value && !self.control_attr(select, "multiple") {
                self.choose_option(select, Some(id));
            }
        }
    }
    /// Insertion wins even when the new subtree precedes the old selection.
    pub fn inserted_option(&mut self, root: NodeId) -> Option<NodeId> {
        if self.get(root).children.is_empty() && self.control_tag(root) != "option" {
            return None;
        }
        let owner = self.option_owner(root)?;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            match self.control_tag(id) {
                "option" => {
                    if self.marked(id) && self.option_owner(id) == Some(owner) {
                        self.set_option_selected(id, true);
                        return Some(owner);
                    }
                }
                "select" | "hr" | "datalist" | "selectedcontent" => {}
                _ => stack.extend(self.get(id).children.iter().copied()),
            }
        }
        None
    }
}
