//! One input session per address bar. A new edit invalidates any asynchronous
//! suggestion callback for the previous text, including across browser windows.
use super::*;
use crate::extensions::Extension;

#[derive(Default)]
pub(super) struct Suggestions {
    default: String,
    pending: HashMap<u64, Vec<(String, String, bool)>>,
}

fn description(value: &Value) -> Result<String, String> {
    let text = value["description"]
        .as_str()
        .filter(|s| s.len() <= 2048)
        .ok_or("Expected a short description")?;
    let mut label = text.to_owned();
    for tag in ["match", "dim", "url"] {
        label = label
            .replace(&format!("<{tag}>"), "")
            .replace(&format!("</{tag}>"), "");
    }
    Ok(label
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .chars()
        .filter(|c| !c.is_control())
        .take(140)
        .collect())
}
impl Suggestions {
    pub(super) fn update(&mut self, args: &Value) -> Result<Value, String> {
        if let Some(default) = args.get("default") {
            self.default = description(default)?;
        } else if let Some(items) = args["request"]
            .as_u64()
            .and_then(|key| self.pending.get_mut(&key))
        {
            let results = args["results"].as_array().ok_or("Expected suggestions")?;
            *items = results
                .iter()
                .take(5)
                .map(|r| {
                    let content = r["content"]
                        .as_str()
                        .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
                        .ok_or("Invalid suggestion text")?;
                    Ok::<_, String>((content.to_owned(), description(r)?, r["deletable"] == true))
                })
                .collect::<Result<_, _>>()?;
        }
        Ok(Value::Null)
    }
}

pub struct KeywordInput {
    ext: Extension,
    request: u64,
    text: String,
}
impl Extension {
    pub fn keyword(&self) -> Option<&str> {
        self.broker.manifest["omnibox"]["keyword"]
            .as_str()
            .filter(|k| {
                !k.is_empty()
                    && k.len() <= 64
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_!".contains(&b))
            })
    }
    pub fn keyword_input(&self, text: &str) -> Option<KeywordInput> {
        self.keyword()?;
        let mut input = KeywordInput {
            ext: self.clone(),
            request: 0,
            text: String::new(),
        };
        input.edit(text);
        Some(input)
    }
}
impl KeywordInput {
    pub fn keyword(&self) -> &str {
        self.ext.keyword().unwrap()
    }
    pub fn edit(&mut self, text: &str) {
        if self.request != 0 && text == self.text {
            return;
        }
        let mut s = self.ext.broker.state.lock().unwrap();
        if self.request == 0 {
            s.broadcast(
                Role::Background,
                json!({"type":"omnibox","event":"onInputStarted"}),
            );
        }
        s.omnibox.pending.remove(&self.request);
        self.request = next_id();
        self.text = text.chars().take(4096).collect();
        s.omnibox.pending.insert(self.request, vec![]);
        s.broadcast(Role::Background,json!({"type":"omnibox","event":"onInputChanged","request":self.request,"text":self.text}));
    }
    pub fn suggestions(&self) -> Vec<(String, String, bool)> {
        let s = self.ext.broker.state.lock().unwrap();
        let mut rows = vec![(
            self.text.clone(),
            s.omnibox.default.replace("%s", &self.text),
            false,
        )];
        if let Some(items) = s.omnibox.pending.get(&self.request) {
            rows.extend_from_slice(items);
        }
        rows
    }
    pub fn delete(&self, index: usize) {
        let mut s = self.ext.broker.state.lock().unwrap();
        let Some(items) = s.omnibox.pending.get_mut(&self.request) else {
            return;
        };
        if let Some(i) = index
            .checked_sub(1)
            .filter(|&i| items.get(i).is_some_and(|r| r.2))
        {
            let (content, ..) = items.remove(i);
            s.broadcast(
                Role::Background,
                json!({"type":"omnibox","event":"onDeleteSuggestion","text":content}),
            );
        }
    }
    pub fn enter(mut self, content: String) {
        let mut s = self.ext.broker.state.lock().unwrap();
        s.omnibox.pending.remove(&self.request);
        self.request = 0;
        s.broadcast(
            Role::Background,
            json!({"type":"omnibox","event":"onInputEntered","text":content}),
        );
    }
}
impl Drop for KeywordInput {
    fn drop(&mut self) {
        if self.request != 0 {
            let mut s = self.ext.broker.state.lock().unwrap();
            s.omnibox.pending.remove(&self.request);
            s.broadcast(
                Role::Background,
                json!({"type":"omnibox","event":"onInputCancelled"}),
            );
        }
    }
}
