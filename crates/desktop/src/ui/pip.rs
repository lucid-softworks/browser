//! Only the UI thread owns Rune handles. A window's last layout (or close)
//! wakes the main window, which forwards the change to the owning tab.
use super::*;
use std::rc::Rc;

#[derive(Clone, Copy, Default, PartialEq)]
enum Status {
    #[default]
    Opening,
    Visible(u32, u32),
    Closed,
}

#[derive(Default)]
struct Window {
    pixels: Pixels,
    size: Rc<Cell<Status>>,
    wake: Option<Waker>,
}

impl Window {
    fn report(&self, size: Status) {
        if self.size.replace(size) != size {
            if let Some(wake) = &self.wake {
                wake();
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.report(Status::Closed);
    }
}

fn view(window: &Window, _: &mut Cx<Window>) -> El {
    el().fill(rune::Color::BLACK)
        .pixels_fit(&window.pixels, rune::SurfaceFit::Fit)
        .on_layout_tx(|window: &mut Window, rect, tx| {
            window.report(Status::Visible(
                rect[2].round().max(1.) as u32,
                rect[3].round().max(1.) as u32,
            ));
            tx.live_only();
        })
}

pub(super) struct Presentation {
    handle: rune::WindowHandle,
    pixels: Pixels,
    frame: engine::PictureInPictureFrame,
    document_id: u64,
    size: Rc<Cell<Status>>,
    reported: Status,
}

impl Drop for Presentation {
    fn drop(&mut self) {
        self.handle.close();
    }
}

pub(super) fn sync(tab: &mut Tab, wake: Option<&Waker>) {
    let Some(frame) = &tab.snapshot.pip else {
        tab.pip = None;
        return;
    };
    let document_id = tab.snapshot.document_id;
    let sequence = frame.sequence;
    if tab
        .pip
        .as_ref()
        .is_some_and(|p| p.document_id != document_id || p.frame.sequence != sequence)
    {
        tab.pip = None;
    }
    let p = tab.pip.get_or_insert_with(|| {
        let (w, h, rgba) = frame.pixels();
        let scale = (400. / w as f32).min(300. / h as f32);
        let window = Window {
            wake: wake.cloned(),
            pixels: Pixels::default(),
            size: Default::default(),
        };
        window.pixels.set(w, h, rgba.to_vec());
        let pixels = window.pixels.clone();
        let size = window.size.clone();
        let spec = rune::WindowSpec::new(
            format!("pip-{}-{document_id}-{sequence}", tab.id),
            AppSpec {
                min_size: Some((120., 80.)),
                ..AppSpec::new(
                    "Picture-in-Picture",
                    (w as f32 * scale, h as f32 * scale),
                    Window::default,
                    view,
                )
            },
        )
        .options(rune::WindowOptions {
            always_on_top: true,
            ..Default::default()
        })
        .state(window);
        Presentation {
            handle: rune::open_window(spec),
            pixels,
            frame: frame.clone(),
            document_id,
            size,
            reported: Status::Opening,
        }
    });
    if !p.frame.same_image(frame) {
        let (w, h, rgba) = frame.pixels();
        p.pixels.set(w, h, rgba.to_vec());
        p.frame = frame.clone();
    }
    let size = p.size.get();
    if size != p.reported
        && tab.worker.as_ref().is_some_and(|worker| {
            worker.send(Command::PictureInPicture {
                document_id,
                sequence,
                size: match size {
                    Status::Visible(w, h) => Some((w, h)),
                    Status::Closed => None,
                    Status::Opening => return false,
                },
            })
        })
    {
        p.reported = size;
    }
}
