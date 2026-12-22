//! Only the native review buttons can open a display source. Never accept a
//! window identifier or a display name from an extension.
use engine::DesktopSource;
use rune::WindowHandle;

#[cfg(not(target_os = "linux"))]
pub fn available(_: Option<WindowHandle>) -> bool {
    false
}
#[cfg(not(target_os = "linux"))]
pub fn open(_kind: &'static str, _handle: Option<WindowHandle>) -> Option<DesktopSource> {
    None
}
#[cfg(target_os = "linux")]
pub use x11::{available, open};
#[cfg(target_os = "linux")]
mod x11 {
    use super::*;
    use engine::CaptureFrame;
    use rune::raw_window_handle::RawWindowHandle;
    use std::sync::Arc;
    use x11rb::{
        connection::Connection,
        protocol::{
            composite::{ConnectionExt as _, Redirect},
            xproto::{ConnectionExt as _, ImageFormat, ImageOrder},
        },
        rust_connection::RustConnection,
    };

    fn id(handle: Option<WindowHandle>) -> Option<u32> {
        handle?
            .with_raw_handle(|h| match h.as_raw() {
                RawWindowHandle::Xlib(w) => u32::try_from(w.window).ok(),
                RawWindowHandle::Xcb(w) => Some(w.window.get()),
                _ => None,
            })
            .ok()?
    }
    pub fn available(handle: Option<WindowHandle>) -> bool {
        id(handle).is_some()
    }
    pub fn open(kind: &'static str, handle: Option<WindowHandle>) -> Option<DesktopSource> {
        source(kind, id(handle)?)
    }
    fn source(kind: &'static str, window: u32) -> Option<DesktopSource> {
        let (conn, _) = x11rb::connect(None).ok()?;
        let root = conn.get_geometry(window).ok()?.reply().ok()?.root;
        let screen = conn.setup().roots.iter().find(|s| s.root == root)?;
        let drawable = match kind {
            "screen" => root,
            "window" => {
                // A named backing pixmap excludes occluding windows. Never
                // substitute a root-window crop if Composite is unavailable.
                conn.composite_query_version(0, 4).ok()?.reply().ok()?;
                conn.composite_redirect_window(window, Redirect::AUTOMATIC)
                    .ok()?
                    .check()
                    .ok()?;
                window
            }
            _ => return None,
        };
        let visual = conn
            .get_window_attributes(drawable)
            .ok()?
            .reply()
            .ok()?
            .visual;
        let format = screen
            .allowed_depths
            .iter()
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == visual)?;
        if (format.red_mask, format.green_mask, format.blue_mask) != (0xff0000, 0xff00, 0xff)
            || conn.setup().image_byte_order != ImageOrder::LSB_FIRST
        {
            return None;
        }
        Some(DesktopSource {
            kind,
            read: Arc::new(move || read(&conn, drawable, kind == "window")),
        })
    }
    fn read(conn: &RustConnection, drawable: u32, window: bool) -> Option<CaptureFrame> {
        let geom = conn.get_geometry(drawable).ok()?.reply().ok()?;
        let (w, h) = (geom.width, geom.height);
        let pixels = usize::from(w) * usize::from(h);
        if pixels == 0
            || pixels > 16 * 1024 * 1024
            || !conn
                .setup()
                .pixmap_formats
                .iter()
                .any(|f| f.depth == geom.depth && f.bits_per_pixel == 32)
        {
            return None;
        }
        let target = if window {
            let pixmap = conn.generate_id().ok()?;
            conn.composite_name_window_pixmap(drawable, pixmap)
                .ok()?
                .check()
                .ok()?;
            pixmap
        } else {
            drawable
        };
        let result = conn
            .get_image(ImageFormat::Z_PIXMAP, target, 0, 0, w, h, u32::MAX)
            .ok()?
            .reply();
        if window {
            conn.free_pixmap(target).ok()?;
        }
        let mut bytes = result.ok()?.data;
        if bytes.len() != pixels * 4 {
            return None;
        }
        for pixel in bytes.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        Some(CaptureFrame {
            width: w.into(),
            height: h.into(),
            stride: u32::from(w) * 4,
            pixels: bytes,
            clip: None,
        })
    }

    #[test]
    #[ignore = "run inside an isolated Xvfb server"]
    fn window_excludes_other_apps_and_screen_includes_them() {
        use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};
        let (conn, index) = x11rb::connect(None).unwrap();
        let root = conn.setup().roots[index].root;
        let draw = |color| {
            let id = conn.generate_id().unwrap();
            conn.create_window(
                0,
                id,
                root,
                0,
                0,
                64,
                48,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new()
                    .background_pixel(color)
                    .override_redirect(1),
            )
            .unwrap()
            .check()
            .unwrap();
            conn.map_window(id).unwrap().check().unwrap();
            id
        };
        let red = draw(0xff0000);
        let window = source("window", red).unwrap();
        let screen = source("screen", red).unwrap();
        let _green = draw(0x00ff00);
        let image = (window.read)().unwrap();
        assert_eq!((image.width, image.height), (64, 48));
        assert_eq!(&image.pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&(screen.read)().unwrap().pixels[..4], &[0, 255, 0, 255]);
        conn.destroy_window(red).unwrap().check().unwrap();
        assert!((window.read)().is_none());
    }
}
