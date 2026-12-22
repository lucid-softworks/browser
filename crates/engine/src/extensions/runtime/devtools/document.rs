//! Read the attached tab's current document on the engine thread. CDP uses
//! positive node IDs and CSS coordinates, while the engine uses arena indices
//! and device pixels.
use super::*;
use crate::{Engine, LoadState};
use dom::{Document, NodeData, NodeId};

fn attributes(data: &NodeData) -> Result<Vec<&str>, String> {
    let NodeData::Element(el) = data else {
        return Err("Expected an element".into());
    };
    Ok(el
        .attrs
        .iter()
        .flat_map(|(name, value)| [name.as_str(), value.as_str()])
        .collect())
}
fn describe(doc: &Document, id: NodeId, depth: usize, budget: &mut usize) -> Result<Value, String> {
    *budget = budget
        .checked_sub(1)
        .ok_or("Document inspection limit reached")?;
    let node = doc.get(id);
    let (kind, name, local, text): (u8, String, &str, &str) = match &node.data {
        NodeData::Document => (9, "#document".into(), "", ""),
        NodeData::DocumentFragment => (11, "#document-fragment".into(), "", ""),
        NodeData::DocumentType(d) => (10, d.name.clone(), "", ""),
        NodeData::Element(e) => (1, e.tag.to_ascii_uppercase(), &e.tag, ""),
        NodeData::Text(s) => (3, "#text".into(), "", s),
        NodeData::Comment(s) => (8, "#comment".into(), "", s),
        NodeData::Cdata(s) => (4, "#cdata-section".into(), "", s),
        NodeData::ProcessingInstruction(p) => (7, p.target.clone(), "", &p.data),
    };
    let mut result = json!({"nodeId":id.0+1,"backendNodeId":id.0+1,"nodeType":kind,"nodeName":name,"localName":local,"nodeValue":text,"childNodeCount":node.children.len()});
    if let Some(parent) = node.parent {
        result["parentId"] = json!(parent.0 + 1)
    }
    if kind == 1 {
        result["attributes"] = json!(attributes(&node.data)?)
    }
    if depth > 0 && !node.children.is_empty() {
        result["children"] = Value::Array(
            node.children
                .iter()
                .map(|&child| describe(doc, child, depth - 1, budget))
                .collect::<Result<_, _>>()?,
        );
    }
    Ok(result)
}
fn box_model(engine: &Engine, id: NodeId) -> Result<Value, String> {
    let cache = engine.layout_cache.as_ref().ok_or("Layout unavailable")?;
    let mut stack = vec![&cache.root];
    while let Some(b) = stack.pop() {
        if b.node != Some(id) {
            stack.extend(&b.children);
            continue;
        }
        let d = b.dimensions;
        let quad = |r: layout::Rect| {
            let x = r.x / engine.scale;
            let y = (r.y - engine.scroll_y) / engine.scale;
            let right = x + r.width / engine.scale;
            let bottom = y + r.height / engine.scale;
            [x, y, right, y, right, bottom, x, bottom]
        };
        let border = d.border_box();
        return Ok(
            json!({"model":{"width":(border.width/engine.scale).round(),"height":(border.height/engine.scale).round(),
            "content":quad(d.content),"border":quad(border),"margin":quad(d.margin_box()),"padding":quad(d.padding_box())}}),
        );
    }
    Err("Node has no layout box".into())
}
pub(super) fn inspect(engine: &mut Engine, method: &str, p: &Value) -> Result<Value, String> {
    if matches!(
        method,
        "Page.getResourceTree" | "Page.getResourceContent" | "Page.searchInResource"
    ) {
        return resource(engine, method, p);
    }
    if method.starts_with("DOMStorage.") || method == "Storage.getStorageKeyForFrame" {
        return storage(engine, method, p);
    }
    if method.starts_with("Input.") {
        return input(engine, method, p);
    }
    if method == "Page.captureSnapshot" {
        if p.get("format").is_some_and(|v| v != "mhtml") {
            return Err("Expected MHTML".into());
        }
        return Ok(json!({"data":engine.page_archive()?}));
    }
    if method == "Page.captureScreenshot" {
        return capture::screenshot(engine, p);
    }
    if matches!(
        method,
        "DOM.getBoxModel"
            | "DOM.getContentQuads"
            | "CSS.getComputedStyleForNode"
            | "DOM.getNodeForLocation"
            | "Page.getLayoutMetrics"
    ) {
        let _host = engine.js_context.enter();
        engine.ensure_layout(
            (engine.vp_w as f32 * engine.scale).round() as u32,
            (engine.vp_h as f32 * engine.scale).round() as u32,
            0.,
        );
    }
    if method == "Page.getLayoutMetrics" {
        let height = engine
            .layout_cache
            .as_ref()
            .ok_or("Layout unavailable")?
            .content_h
            / engine.scale;
        let layout = json!({"pageX":0,"pageY":engine.scroll_y/engine.scale,"clientWidth":engine.vp_w,"clientHeight":engine.vp_h});
        let mut visual = layout.clone();
        visual["offsetX"] = json!(0);
        visual["offsetY"] = json!(0);
        visual["scale"] = json!(1);
        let size = json!({"x":0,"y":0,"width":engine.vp_w,"height":height.max(engine.vp_h as f32)});
        return Ok(
            json!({"cssLayoutViewport":layout,"cssVisualViewport":visual,"cssContentSize":size}),
        );
    }
    if method == "DOM.getNodeForLocation" {
        let coord = |k: &str| {
            p[k].as_f64()
                .map(|n| n as f32 * engine.scale)
                .ok_or("Missing coordinate")
        };
        let id = engine
            .node_at_point(coord("x")?, coord("y")?)
            .ok_or("No node at point")?
            + 1;
        return Ok(
            json!({"nodeId":id,"backendNodeId":id,"frameId":engine.extension_tab.to_string()}),
        );
    }
    let LoadState::Loaded { doc: Some(doc), .. } = &engine.state else {
        return Err("Document unavailable".into());
    };
    let id = if method == "DOM.getDocument" {
        doc.root()
    } else {
        NodeId(
            p["nodeId"]
                .as_u64()
                .or_else(|| p["backendNodeId"].as_u64())
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&i| i < doc.len())
                .ok_or("Invalid node ID")?,
        )
    };
    let result = match method {
        "DOM.getDocument" | "DOM.describeNode" => {
            let depth = match p["depth"].as_i64().unwrap_or(1) {
                -1 => 64,
                d @ 0..=64 => d as usize,
                _ => return Err("Invalid inspection depth".into()),
            };
            let mut node = describe(doc, id, depth, &mut 8192)?;
            if method == "DOM.getDocument" {
                node["documentURL"] = json!(engine.current_url());
                json!({"root":node})
            } else {
                json!({"node":node})
            }
        }
        "DOM.setAttributeValue"
        | "DOM.removeAttribute"
        | "DOM.removeNode"
        | "DOM.setNodeValue"
        | "DOM.setOuterHTML"
        | "DOM.focus"
        | "DOM.scrollIntoViewIfNeeded"
        | "DOM.copyTo"
        | "DOM.moveTo" => {
            let len = doc.len();
            return edit(engine, method, id, len, p);
        }
        "DOM.getAttributes" => json!({"attributes":attributes(&doc.get(id).data)?}),
        "DOM.getBoxModel" => box_model(engine, id)?,
        "DOM.getContentQuads" => json!({"quads":[box_model(engine,id)?["model"]["content"]]}),
        "CSS.getComputedStyleForNode" => {
            let cs = engine
                .layout_cache
                .as_ref()
                .and_then(|c| c.styles.get(&id))
                .ok_or("No computed style")?;
            let mut properties = cs
                .property_names()
                .iter()
                .copied()
                .chain(cs.custom_props.keys().map(String::as_str))
                .map(|name| json!({"name":name,"value":cs.get_property(name)}))
                .collect::<Vec<_>>();
            properties.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            json!({"computedStyle":properties})
        }
        "CSS.getInlineStylesForNode" => {
            let NodeData::Element(el) = &doc.get(id).data else {
                return Err("Expected an element".into());
            };
            let text = el
                .attrs
                .iter()
                .find(|(name, _)| *name == "style")
                .map(|(_, value)| value.as_str())
                .unwrap_or_default();
            let properties = css::parse_declarations(text)
                .into_iter()
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect::<Vec<_>>();
            json!({"inlineStyle":{"cssText":text,"cssProperties":properties,"shorthandEntries":[]}})
        }
        "DOM.getOuterHTML" => json!({"outerHTML":js::inspect_markup(doc,id)}),
        "DOM.querySelector" | "DOM.querySelectorAll" => {
            let selector = p["selector"].as_str().ok_or("Missing selector")?;
            let nodes = js::inspect_selector(doc, id, selector)
                .into_iter()
                .map(|n| n.0 + 1)
                .collect::<Vec<_>>();
            if method == "DOM.querySelector" {
                json!({"nodeId":nodes.first().copied().unwrap_or(0)})
            } else {
                json!({"nodeIds":nodes})
            }
        }
        _ => return Err("Unsupported inspection".into()),
    };
    if result.to_string().len() > 2 * 1024 * 1024 {
        return Err("Inspection result too large".into());
    }
    Ok(result)
}

pub(super) fn search(text: &str, p: &Value) -> Result<Value, String> {
    let query = p["query"]
        .as_str()
        .filter(|q| q.len() <= 4096)
        .ok_or("Missing or oversized query")?;
    if p["isRegex"] == true {
        return Err("Regex search is unsupported".into());
    }
    let insensitive = p["caseSensitive"] != true;
    let folded = query.to_lowercase();
    let mut hits = vec![];
    let mut bytes = 0;
    for (line_number, line) in text.lines().enumerate() {
        let matches = if insensitive {
            line.to_lowercase().contains(&folded)
        } else {
            line.contains(query)
        };
        if matches {
            bytes += line.len();
            if hits.len() >= 4096 || bytes > 1024 * 1024 {
                return Err("Search result too large".into());
            }
            hits.push(json!({"lineNumber":line_number,"lineContent":line}));
        }
    }
    Ok(json!({"result":hits}))
}

fn resource(engine: &Engine, method: &str, p: &Value) -> Result<Value, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let LoadState::Loaded {
        url, doc: Some(_), ..
    } = &engine.state
    else {
        return Err("Document unavailable".into());
    };
    let frame = engine.extension_tab.to_string();
    if p.get("frameId").is_some_and(|v| v != &frame) {
        return Err("Unknown frame".into());
    }
    if method == "Page.getResourceTree" {
        let mut resources = vec![];
        if let Some(archive) = &engine.archive {
            for (location, (mime, bytes)) in &archive.lock().unwrap().entries {
                if location == url {
                    continue;
                }
                let kind = match mime.as_str() {
                    "text/css" => "Stylesheet",
                    "text/javascript" | "application/javascript" => "Script",
                    m if m.starts_with("image/") => "Image",
                    m if m.starts_with("font/") => "Font",
                    _ => "Other",
                };
                resources.push(
                    json!({"url":location,"type":kind,"mimeType":mime,"contentSize":bytes.len()}),
                );
            }
        }
        let origin = wurl::Url::parse(url)
            .map_err(|_| "Invalid inspected URL")?
            .origin();
        return Ok(
            json!({"frameTree":{"frame":{"id":frame,"url":url,"securityOrigin":origin,"mimeType":"text/html"},"resources":resources}}),
        );
    }
    let location = p["url"].as_str().ok_or("Expected resource URL")?;
    let data = if location == url {
        engine
            .archive
            .as_ref()
            .and_then(|a| a.lock().unwrap().source.clone())
            .ok_or("Document source unavailable")?
    } else {
        engine
            .archive
            .as_ref()
            .and_then(|parts| {
                parts
                    .lock()
                    .unwrap()
                    .entries
                    .get(location)
                    .map(|(_, bytes)| bytes.clone())
            })
            .ok_or("Resource unavailable")?
    };
    if data.len() > 4 * 1024 * 1024 {
        return Err("Resource too large".into());
    }
    match std::str::from_utf8(&data) {
        Ok(text) if method == "Page.searchInResource" => search(text, p),
        Err(_) if method == "Page.searchInResource" => Err("Expected a text resource".into()),
        Ok(text) => Ok(json!({"content":text,"base64Encoded":false})),
        Err(_) => Ok(json!({"content":STANDARD.encode(data),"base64Encoded":true})),
    }
}

// Use the live realm so changes update wrapper identity, mutation observers,
// event handlers and the next layout snapshot together.
fn live(engine: &mut Engine, body: &str) -> Result<Value, String> {
    let out = engine.console_eval(&format!("JSON.stringify((()=>{{{body}}})())"));
    if out.len() > 2 * 1024 * 1024 {
        return Err("Inspection result too large".into());
    }
    serde_json::from_str(&out).map_err(|_| out)
}
fn string(p: &Value, key: &str) -> Result<Value, String> {
    Ok(json!(p[key]
        .as_str()
        .ok_or_else(|| format!("Expected {key}"))?))
}
fn edit(
    engine: &mut Engine,
    method: &str,
    id: NodeId,
    len: usize,
    p: &Value,
) -> Result<Value, String> {
    let node = |key: &str| {
        p[key]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0 && *n <= len)
            .map(|n| n - 1)
            .ok_or("Invalid target node")
    };
    let command = match method {
        "DOM.setAttributeValue" => format!(
            "n.setAttribute({},{});",
            string(p, "name")?,
            string(p, "value")?
        ),
        "DOM.removeAttribute" => format!("n.removeAttribute({});", string(p, "name")?),
        "DOM.setNodeValue" => format!("n.nodeValue={};", string(p, "value")?),
        "DOM.removeNode" => "n.parentNode.removeChild(n);".into(),
        "DOM.setOuterHTML" => format!("n.outerHTML={};", string(p, "outerHTML")?),
        "DOM.focus" => {
            engine.focus_text_field(id.0);
            "n.focus();".into()
        }
        "DOM.scrollIntoViewIfNeeded" => {
            "n.scrollIntoView({block:'nearest',inline:'nearest'});".into()
        }
        "DOM.copyTo" | "DOM.moveTo" => {
            let parent = node("targetNodeId")?;
            let before = if p.get("insertBeforeNodeId").is_some() {
                format!("__nodeFor({})", node("insertBeforeNodeId")?)
            } else {
                "null".into()
            };
            let copy = if method == "DOM.copyTo" {
                "n.cloneNode(true)"
            } else {
                "n"
            };
            format!("const item={copy};__nodeFor({parent}).insertBefore(item,{before});return {{nodeId:item.__node+1}};")
        }
        _ => return Err("Unknown DOM mutation".into()),
    };
    live(
        engine,
        &format!("const n=__nodeFor({});{command}return {{}};", id.0),
    )
}
fn storage(engine: &mut Engine, method: &str, p: &Value) -> Result<Value, String> {
    let origin = wurl::Url::parse(engine.current_url().ok_or("No page")?)
        .map_err(|_| "Invalid origin")?
        .origin();
    let key = format!("{origin}/");
    if method == "Storage.getStorageKeyForFrame" {
        if p["frameId"].as_str().and_then(|s| s.parse::<u64>().ok()) != Some(engine.extension_tab) {
            return Err("Unknown frame".into());
        }
        return Ok(json!({"storageKey":key}));
    }
    let id = &p["storageId"];
    if id.get("securityOrigin").is_none() && id.get("storageKey").is_none()
        || id.get("securityOrigin").is_some_and(|v| v != &origin)
        || id.get("storageKey").is_some_and(|v| v != &key)
    {
        return Err("Storage origin mismatch".into());
    }
    let area = if id["isLocalStorage"]
        .as_bool()
        .ok_or("Missing storage area")?
    {
        "localStorage"
    } else {
        "sessionStorage"
    };
    let op=match method{
        "DOMStorage.getDOMStorageItems"=>"const entries=[];for(let i=0;i<s.length;i++){const k=s.key(i);entries.push([k,s.getItem(k)])}return {entries};".into(),
        "DOMStorage.setDOMStorageItem"=>format!("s.setItem({},{});",string(p,"key")?,string(p,"value")?),
        "DOMStorage.removeDOMStorageItem"=>format!("s.removeItem({});",string(p,"key")?),
        "DOMStorage.clear"=>"s.clear();".into(),
        _=>return Err("Unknown storage command".into()),
    };
    live(engine, &format!("const s={area};{op}return {{}};"))
}
fn input(engine: &mut Engine, method: &str, p: &Value) -> Result<Value, String> {
    match method{
        "Input.insertText"=>return live(engine,&format!("const el=document.activeElement;if(!el||typeof el.value!=='string')throw Error('No editable target');const text={};const a=el.selectionStart??el.value.length,b=el.selectionEnd??a;el.value=el.value.slice(0,a)+text+el.value.slice(b);el.setSelectionRange(a+text.length,a+text.length);el.dispatchEvent(new Event('input',{{bubbles:true}}));return {{}};",string(p,"text")?)),
        "Input.dispatchKeyEvent"=>{
            let kind=match p["type"].as_str(){Some("keyDown"|"rawKeyDown")=>"keydown",Some("keyUp")=>"keyup",Some("char")=>"keypress",_=>return Err("Unsupported keyboard event".into())};
            return live(engine,&format!("(document.activeElement||document.body).dispatchEvent(new KeyboardEvent('{kind}',{{key:{},code:{},bubbles:true,cancelable:true}}));return {{}};",json!(p["key"].as_str().unwrap_or("")),json!(p["code"].as_str().unwrap_or(""))));
        }
        "Input.dispatchMouseEvent"=>{
            let coord=|k:&str|p[k].as_f64().filter(|v|v.abs()<1e7).map(|v|v as f32*engine.scale).ok_or("Invalid pointer coordinate");
            let (x,y)=(coord("x")?,coord("y")?);
            let _host=engine.js_context.enter();
            engine.ensure_layout((engine.vp_w as f32*engine.scale).round() as u32,(engine.vp_h as f32*engine.scale).round() as u32,0.);
            match p["type"].as_str(){
                Some("mousePressed")=>{engine.dispatch_mouse("mousedown",x,y);}
                Some("mouseReleased")=>{engine.dispatch_mouse("mouseup",x,y);if p["button"]=="left"&&p["clickCount"].as_u64().unwrap_or(0)>0{
              engine.ensure_layout((engine.vp_w as f32*engine.scale).round() as u32,(engine.vp_h as f32*engine.scale).round() as u32,0.);
              engine.dispatch_click(x,y);
            }}
                Some("mouseMoved")=>{engine.dispatch_move(x,y);}
                Some("mouseWheel")=>engine.scroll_by(p["deltaY"].as_f64().ok_or("Expected deltaY")? as f32*engine.scale),
                _=>return Err("Unknown pointer event".into())
            }
        }
        _=>return Err("Unknown input command".into())
    }
    Ok(json!({}))
}
