//! Per-document request history for the desktop developer tools.
use super::*;
use crate::worker::{Request, REQUEST_LIMIT};
use rune::{oklch, ScrollSpec};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Panel {
    rows: VecDeque<Request>,
    filter: TextEdit,
    selected: Option<usize>,
    show_response: bool,
}

impl Panel {
    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.selected = None;
    }

    pub(super) fn drain(&mut self, snapshot: &Snapshot) -> bool {
        let mut pending = snapshot.requests.lock().unwrap_or_else(|e| e.into_inner());
        if pending.is_empty() {
            return false;
        }
        let updates = std::mem::take(&mut *pending);
        drop(pending);
        for update in updates {
            if update.data.pending {
                self.rows.push_back(update);
            } else if let Some(row) = self
                .rows
                .iter_mut()
                .rev()
                .find(|r| r.data.id == update.data.id)
            {
                // A completion for a cleared or evicted row stays hidden.
                *row = update;
            }
        }
        let excess = self.rows.len().saturating_sub(REQUEST_LIMIT);
        self.rows.drain(..excess);
        self.selected = self.selected.and_then(|i| i.checked_sub(excess));
        true
    }

    pub(super) fn view(&self, tabs: El, dark: bool, width: u32) -> El {
        let theme = tok::theme(dark);
        let accent = oklch(if dark { 0.8 } else { 0.46 }, 0.14, 260.);
        let error = oklch(if dark { 0.8 } else { 0.48 }, 0.16, 25.);
        let query = self.filter.text.trim().to_lowercase();
        let matches: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let e = &r.data.entry;
                query.is_empty()
                    || e.url.to_lowercase().contains(&query)
                    || e.method.to_lowercase().contains(&query)
                    || e.content_type.to_lowercase().contains(&query)
                    || e.status.to_string().contains(&query)
            })
            .collect();
        let duration = self
            .rows
            .iter()
            .map(|r| r.start_ms + r.data.entry.duration_ms)
            .max()
            .unwrap_or(0)
            .max(1);
        let toolbar = tabs
            .child(
                text_input(&self.filter, type_::LABEL)
                    .key("network-filter")
                    .label("Filter requests")
                    .single_line()
                    .placeholder("Filter requests", theme.text_secondary)
                    .grow(1.)
                    .min_w(0.)
                    .h(26.)
                    .px(6.)
                    .radius(5.)
                    .fill(theme.bg)
                    .color(theme.text)
                    .on_edit(|s: &mut Browser| &mut s.tabs[s.active].network.filter)
                    .on_input_key(shortcuts),
            )
            .child(button("network-clear", "Clear", true, dark, |s, _| {
                s.tabs[s.active].network.clear()
            }));
        let cell = |value: &str, w: f32| {
            let label = text(value)
                .font(type_::LABEL)
                .color(theme.text)
                .truncate()
                .help_when_truncated(value);
            if w == 0. {
                label.grow(1.).min_w(0.)
            } else {
                label.w(w)
            }
        };
        let line = || row().w_full().h(25.).min_h(25.).center_y().px(6.).gap(6.);
        let mut head = line().fill(theme.bg).child(cell("Name", 0.));
        if width >= 480 {
            head = head.child(cell("Method", 68.));
        }
        head = head.child(cell("Status", 60.));
        if width >= 670 {
            head = head.child(cell("Type", 112.));
        }
        if width >= 480 {
            head = head.child(cell("Size", 76.));
        }
        head = head.child(cell("Time", 74.));
        if width >= 820 {
            head = head.child(cell("Waterfall", 142.));
        }
        let mut list = col()
            .key("network-list")
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        if matches.is_empty() {
            list = list.child(cell(
                if self.rows.is_empty() {
                    "No requests recorded. Reload to capture requests."
                } else {
                    "No matching requests."
                },
                0.,
            ));
        }
        let mut total = 0;
        let mut selected = None;
        for (i, request) in &matches {
            let i = *i;
            let e = &request.data.entry;
            total += e.size;
            let active = self.selected == Some(i);
            if active {
                selected = Some(*request);
            }
            let status = if request.data.pending {
                "Pending".into()
            } else if e.status == 0 {
                "Failed".into()
            } else {
                e.status.to_string()
            };
            let color = if request.data.pending {
                theme.text_secondary
            } else if e.ok {
                accent
            } else {
                error
            };
            let name = e
                .url
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&e.url);
            let mut item = line()
                .key(format!("request-{i}"))
                .role("button")
                .focusable(true)
                .label(format!("{} {} {status}", e.method, e.url))
                .fill(if active {
                    theme.control_off
                } else {
                    theme.card
                })
                .hover(theme.control_off)
                .on_press(move |s: &mut Browser| {
                    let panel = &mut s.tabs[s.active].network;
                    panel.selected = (panel.selected != Some(i)).then_some(i);
                })
                .child(cell(name, 0.));
            if width >= 480 {
                item = item.child(cell(&e.method, 68.));
            }
            item = item.child(cell(&status, 60.).color(color));
            if width >= 670 {
                item = item.child(cell(
                    e.content_type.split(';').next().unwrap_or_default(),
                    112.,
                ));
            }
            if width >= 480 {
                item = item.child(cell(
                    &if request.data.pending {
                        "–".into()
                    } else {
                        size(e.size)
                    },
                    76.,
                ));
            }
            item = item.child(cell(
                &if request.data.pending {
                    "–".into()
                } else {
                    format!("{} ms", e.duration_ms)
                },
                74.,
            ));
            if width >= 820 {
                let scale = 140. / duration as f32;
                item = item.child(
                    row()
                        .w(142.)
                        .h(8.)
                        .radius(3.)
                        .fill(theme.bg)
                        .pl(request.start_ms as f32 * scale)
                        .child(
                            el().w((e.duration_ms as f32 * scale).max(2.))
                                .h(8.)
                                .radius(3.)
                                .fill(color),
                        ),
                );
            }
            list = list.child(item);
        }

        let mut panel = col()
            .key("network")
            .w_full()
            .h(254.)
            .fill(theme.card)
            .padding(6.)
            .gap(3.)
            .child(toolbar)
            .child(head)
            .child(list);
        if let Some(request) = selected {
            let data = &request.data;
            let e = &data.entry;
            let controls = row()
                .w_full()
                .center_y()
                .gap(4.)
                .child(
                    button("network-headers", "Headers", true, dark, |s, _| {
                        s.tabs[s.active].network.show_response = false;
                    })
                    .fill(if self.show_response {
                        theme.card
                    } else {
                        theme.control_off
                    }),
                )
                .child(
                    button("network-response", "Response", true, dark, |s, _| {
                        s.tabs[s.active].network.show_response = true;
                    })
                    .fill(if self.show_response {
                        theme.control_off
                    } else {
                        theme.card
                    }),
                )
                .child(cell(&e.url, 0.));
            panel = panel.child(controls);
            let mut details = col()
                .key("network-details")
                .h(86.)
                .w_full()
                .fill(theme.bg)
                .px(6.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                });
            let detail = |s: String| {
                text(s)
                    .font(type_::LABEL)
                    .color(theme.text)
                    .min_h(19.)
                    .w_full()
                    .wrap_anywhere()
            };
            if self.show_response {
                let body = if data.pending {
                    "Waiting for response…".into()
                } else if data.body.is_empty() && e.error.is_some() {
                    "No response body available.".into()
                } else {
                    format_body(&data.body, e.size, &e.content_type)
                };
                details =
                    details.child(detail(body).key("response-body").font(type_::MONO_CAPTION));
            } else {
                details = details
                    .child(detail(format!("{} {}", e.method, e.url)))
                    .child(detail(if data.pending {
                        format!("Started at {} ms  ·  Pending", request.start_ms)
                    } else {
                        format!(
                            "Started at {} ms  ·  {} ms  ·  {} bytes  ·  {}",
                            request.start_ms,
                            e.duration_ms,
                            e.size,
                            e.error.unwrap_or(&e.content_type)
                        )
                    }));
                if !data.final_url.is_empty() && data.final_url != e.url {
                    details = details.child(detail(format!("Final URL  {}", data.final_url)));
                }
                for (name, value) in &data.response_headers {
                    details = details.child(detail(format!("{name}: {value}")));
                }
            }
            panel = panel.child(details);
        }
        panel.child(
            text(format!(
                "{} of {} requests  ·  {} decoded  ·  Latest {REQUEST_LIMIT} per page",
                matches.len(),
                self.rows.len(),
                size(total)
            ))
            .font(type_::LABEL)
            .color(theme.text_secondary)
            .truncate(),
        )
    }
}

fn size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    }
}

/// Render response data as inert text, including HTML and SVG.
fn format_body(bytes: &[u8], total: usize, content_type: &str) -> String {
    use std::fmt::Write;
    if bytes.is_empty() {
        return "Empty response body.".into();
    }
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let text = mime.starts_with("text/")
        || ["json", "xml", "javascript", "x-www-form-urlencoded"]
            .iter()
            .any(|suffix| mime.ends_with(suffix))
        || (mime.is_empty() && !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok());
    let mut out = String::new();
    let shown = if text {
        bytes.len()
    } else {
        bytes.len().min(256)
    };
    if shown < total {
        let _ = writeln!(out, "Showing first {shown} of {total} bytes");
    }
    if text {
        // A truncated prefix may split the final UTF-8 character.
        let end = match std::str::from_utf8(bytes) {
            Err(e) if shown < total && e.error_len().is_none() => e.valid_up_to(),
            _ => shown,
        };
        out.push_str(&String::from_utf8_lossy(&bytes[..end]));
    } else {
        out.push_str("Binary response (hex)\n");
        for row in bytes[..shown].chunks(16) {
            for byte in row {
                let _ = write!(out, "{byte:02x} ");
            }
            out.push('\n');
        }
    }
    out
}

#[test]
fn previews_distinguish_text_binary_empty_and_truncated_bodies() {
    assert_eq!(format_body(b"", 0, ""), "Empty response body.");
    assert_eq!(format_body(b"{}", 2, "application/problem+json"), "{}");
    assert_eq!(
        format_body(&[b'a', 0xe2], 4, "text/plain"),
        "Showing first 2 of 4 bytes\na"
    );
    let binary = format_body(&[255; 300], 300, "image/png");
    assert!(binary.contains("256 of 300"));
    assert_eq!(binary.matches("ff ").count(), 256);
}
