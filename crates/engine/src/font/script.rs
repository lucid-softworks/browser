//! Script-loaded fonts are owned by one navigation. Publish immutable snapshots
//! for synchronous script measurements and for the next layout/paint pass.
use super::SystemFont;
use crate::PageMeasurer;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

type Faces = HashMap<String, SystemFont>;

#[derive(Default, Clone)]
pub(crate) struct ScriptFonts(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    loaded: BTreeMap<usize, (String, SystemFont, bool)>,
    changed: Option<Faces>,
}
impl State {
    fn publish(&mut self, host: &js::HostContext, font: &SystemFont, css: &Faces) {
        let mut faces = css.clone();
        for (name, face, active) in self.loaded.values() {
            if *active {
                faces
                    .entry(name.clone())
                    .and_modify(|family| family.insert_variant(face.clone()))
                    .or_insert_with(|| face.clone());
            }
        }
        if !self.loaded.is_empty() {
            self.changed = Some(faces.clone());
        }
        host.set_page_measurer(Some(Arc::new(PageMeasurer {
            widths: Default::default(),
            font: font.clone(),
            faces,
        })));
    }
}
impl ScriptFonts {
    pub(crate) fn take_changed(&self) -> Option<Faces> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .changed
            .take()
    }
    pub(crate) fn install(&self, host: &js::HostContext, font: &SystemFont, css: &Faces) {
        host.set_canvas_font(Arc::new(font.clone()));
        let state = self.0.clone();
        let font = font.clone();
        let css = css.clone();
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .publish(host, &font, &css);
        host.set_font_loader(Arc::new(move |host, action| {
            match action {
                js::FontAction::Load {
                    id,
                    family,
                    weight,
                    source,
                } => {
                    let face = match source {
                        js::FontSource::Bytes(bytes) => SystemFont::from_bytes(bytes),
                        js::FontSource::Urls(urls) => urls.into_iter().find_map(|url| {
                            let bytes = if url.starts_with("data:") {
                                crate::data_payload(&url)?.1
                            } else {
                                net::fetch(&url).ok()?.body
                            };
                            SystemFont::from_bytes(bytes)
                        }),
                    };
                    let Some(face) = face else {
                        return false;
                    };
                    state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .loaded
                        .insert(
                            id,
                            (
                                family.trim_matches(['"', '\'']).to_ascii_lowercase(),
                                face.with_weight(weight),
                                false,
                            ),
                        );
                }
                js::FontAction::Activate { id, active } => {
                    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some((_, _, enabled)) = state.loaded.get_mut(&id) else {
                        return false;
                    };
                    if *enabled != active {
                        *enabled = active;
                        state.publish(host, &font, &css);
                    }
                }
            }
            true
        }));
    }
}
