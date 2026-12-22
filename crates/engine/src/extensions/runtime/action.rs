//! Toolbar images are decoded once, with bounded dimensions and allocation.
use super::*;
use image::{ImageReader, Limits};
use std::io::Cursor;

#[derive(Clone, PartialEq, Eq)]
pub struct Appearance {
    pub icon: Option<Arc<[u8]>>,
    pub badge: String,
    pub background: [u8; 4],
    pub foreground: [u8; 4],
}
#[derive(Default)]
pub(super) struct Style {
    icon: Option<Arc<[u8]>>,
    background: Option<[u8; 4]>,
    foreground: Option<[u8; 4]>,
}

fn color(value: &Value) -> Result<[u8; 4], String> {
    if let Some(s) = value.as_str() {
        let c = paint::canvas::parse_css_color_pub(s).ok_or("Invalid badge color")?;
        return Ok([c.r, c.g, c.b, c.a]);
    }
    serde_json::from_value(value.clone()).map_err(|_| "Expected CSS color or RGBA array".into())
}

fn size_variant(input: &Value) -> &Value {
    input
        .as_object()
        .and_then(|map| {
            map.iter()
                .filter_map(|(size, value)| Some((size.parse::<u32>().ok()?.abs_diff(32), value)))
                .min_by_key(|(diff, _)| *diff)
                .map(|(_, v)| v)
        })
        .unwrap_or(input)
}
impl Broker {
    fn icon(&self, path: &Value, data: &Value) -> Result<Arc<[u8]>, String> {
        let image = if let Some(path) = size_variant(path).as_str() {
            let mut budget = 4 * 1024 * 1024;
            let bytes = self
                .package
                .bytes(path.trim_start_matches('/'), &mut budget)?;
            let mut reader = ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .map_err(|e| e.to_string())?;
            let mut limits = Limits::default();
            limits.max_image_width = Some(1024);
            limits.max_image_height = Some(1024);
            limits.max_alloc = Some(16 * 1024 * 1024);
            reader.limits(limits);
            reader.decode().map_err(|e| e.to_string())?
        } else {
            let data = size_variant(data);
            let dimension = |k: &str| {
                data[k]
                    .as_u64()
                    .filter(|v| (1..=256).contains(v))
                    .map(|v| v as u32)
                    .ok_or("Invalid icon dimensions")
            };
            let (w, h) = (dimension("width")?, dimension("height")?);
            if data["data"]
                .as_array()
                .is_none_or(|a| a.len() != (w * h * 4) as usize)
            {
                return Err("Invalid icon pixels".into());
            }
            let pixels =
                serde_json::from_value(data["data"].clone()).map_err(|_| "Invalid icon pixels")?;
            image::DynamicImage::ImageRgba8(
                image::RgbaImage::from_raw(w, h, pixels).ok_or("Invalid icon pixels")?,
            )
        };
        Ok(image
            .resize_exact(32, 32, image::imageops::FilterType::Triangle)
            .into_rgba8()
            .into_raw()
            .into())
    }
    pub(super) fn default_icon(&self) {
        for path in [
            &self.manifest["action"]["default_icon"],
            &self.manifest["browser_action"]["default_icon"],
            &self.manifest["icons"],
        ] {
            if let Ok(icon) = self.icon(path, &Value::Null) {
                self.state.lock().unwrap().style.icon = Some(icon);
                break;
            }
        }
    }
    pub fn appearance(&self, tab: u64) -> Appearance {
        let s = self.state.lock().unwrap();
        appearance(&s, tab)
    }
    pub(super) fn style(
        &self,
        s: &mut State,
        tab: u64,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        match op {
            "getBadgeBackgroundColor" => return Ok(json!(appearance(s, tab).background)),
            "getBadgeTextColor" => return Ok(json!(appearance(s, tab).foreground)),
            _ => {}
        }
        let style = if tab == 0 {
            &mut s.style
        } else {
            &mut s.tabs.get_mut(&tab).ok_or("Unknown tab")?.style
        };
        match op {
            "setIcon" => style.icon = Some(self.icon(&args["path"], &args["imageData"])?),
            "setBadgeBackgroundColor" => style.background = Some(color(&args["color"])?),
            "setBadgeTextColor" => style.foreground = Some(color(&args["color"])?),
            _ => return Err("Unknown toolbar operation".into()),
        }
        Ok(Value::Null)
    }
}
fn appearance(s: &State, id: u64) -> Appearance {
    let tab = s.tabs.get(&id);
    let local = tab.map(|t| &t.style);
    let background = local
        .and_then(|style| style.background)
        .or(s.style.background)
        .unwrap_or([49, 99, 190, 255]);
    let [r, g, b, _] = background;
    let dark = 299 * r as u32 + 587 * g as u32 + 114 * (b as u32) < 128000;
    Appearance {
        icon: local
            .and_then(|style| style.icon.clone())
            .or_else(|| s.style.icon.clone()),
        badge: tab
            .and_then(|t| t.badge.as_ref())
            .unwrap_or(&s.badge)
            .clone(),
        background,
        foreground: local
            .and_then(|style| style.foreground)
            .or(s.style.foreground)
            .unwrap_or(if dark { [255; 4] } else { [0, 0, 0, 255] }),
    }
}
