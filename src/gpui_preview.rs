use gpui::{
    App, Application, Bounds, Context, FocusHandle, KeyDownEvent, ListAlignment, ListState,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, img, list, prelude::*, px, rgb,
    size,
};
use quickpeek::{
    core::{self, Kind},
    image_decode::{self, ImageScaleMode, Rotation},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn supports(path: &Path) -> bool {
    if path.is_dir() {
        return false;
    }
    matches!(core::detect(path), Kind::Text | Kind::Code | Kind::Json)
        || path.extension().is_some_and(|ext| {
            ["jpg", "jpeg", "png", "webp", "bmp", "gif"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

use super::platform::caption::{self, HEIGHT as TITLE_HEIGHT};

struct Picture {
    src_width: u32,
    src_height: u32,
    rotation: Rotation,
    scale_mode: ImageScaleMode,
    center: (f32, f32),
    drag: Option<gpui::Point<gpui::Pixels>>,
    decoded_rgba: Option<(Arc<[u8]>, u32, u32)>,
    rotated_render: Option<Arc<gpui::RenderImage>>,
}

impl Picture {
    fn new(width: u32, height: u32) -> Self {
        Self {
            src_width: width.max(1),
            src_height: height.max(1),
            rotation: Rotation::Deg0,
            scale_mode: ImageScaleMode::Fit,
            center: (0.5, 0.5),
            drag: None,
            decoded_rgba: None,
            rotated_render: None,
        }
    }

    fn geometry(&self, window: &Window) -> image_decode::ImageGeometry {
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width) as f64;
        let vh = (f32::from(viewport.height) - TITLE_HEIGHT).max(1.) as f64;
        image_decode::compute_image_geometry(
            (self.src_width, self.src_height),
            self.rotation,
            (vw, vh),
            window.scale_factor() as f64,
            self.scale_mode,
            true,
        )
    }

    fn rect(&self, window: &Window) -> (f32, f32, f32, f32) {
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = (f32::from(viewport.height) - TITLE_HEIGHT).max(1.);
        let geom = self.geometry(window);
        let w = geom.logical_w as f32;
        let h = geom.logical_h as f32;
        let axis = |v: f32, s: f32, c: f32| {
            if s <= v {
                (v - s) / 2.
            } else {
                (v / 2. - s * c).clamp(v - s, 0.)
            }
        };
        (axis(vw, w, self.center.0), axis(vh, h, self.center.1), w, h)
    }

    fn zoom_at(&mut self, window: &Window, at: gpui::Point<gpui::Pixels>, factor: f32) {
        let (x, y, w, h) = self.rect(window);
        if w <= 0. || h <= 0. {
            return;
        }
        let geom = self.geometry(window);
        let current_phys = (geom.physical_percent / 100.0).max(0.01);
        let next_phys = (current_phys * factor as f64).clamp(0.05, 16.0);
        let ratio = (next_phys / current_phys) as f32;
        let (mx, my) = (f32::from(at.x), f32::from(at.y) - TITLE_HEIGHT);
        let viewport = window.viewport_size();
        self.center = (
            (mx - x) / w + (f32::from(viewport.width) / 2. - mx) / (w * ratio),
            (my - y) / h + ((f32::from(viewport.height) - TITLE_HEIGHT) / 2. - my) / (h * ratio),
        );
        self.scale_mode = ImageScaleMode::Custom(next_phys);
    }

    fn zoom_center(&mut self, window: &Window, factor: f32) {
        let viewport = window.viewport_size();
        let center = gpui::point(
            viewport.width / 2.,
            px((f32::from(viewport.height) + TITLE_HEIGHT) / 2.),
        );
        self.zoom_at(window, center, factor);
    }

    fn set_actual_pixels(&mut self) {
        self.scale_mode = ImageScaleMode::ActualPixels;
        self.center = (0.5, 0.5);
        self.drag = None;
    }

    fn set_fit(&mut self) {
        self.scale_mode = ImageScaleMode::Fit;
        self.center = (0.5, 0.5);
        self.drag = None;
    }

    fn ensure_decoded(&mut self, path: &Path) -> Result<(Arc<[u8]>, u32, u32), String> {
        if let Some(cached) = &self.decoded_rgba {
            return Ok(cached.clone());
        }
        let (rgba, w, h) = image_decode::decode_rgba(path)?;
        let entry = (Arc::<[u8]>::from(rgba), w, h);
        self.decoded_rgba = Some(entry.clone());
        Ok(entry)
    }
}
struct Reader {
    path: PathBuf,
    nav_files: Option<Vec<PathBuf>>,
    has_explorer_order: bool,
    focus: FocusHandle,
    image: Option<Picture>,
    image_toast: Option<String>,
    toast_seq: u64,
    pinned: bool,
    text: String,
    starts: Vec<usize>,
    rows: ListState,
    notice: String,
    thumb_grab: Option<f32>,
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if let Some(pic) = &self.image {
            let (x, y, w, h) = pic.rect(window);
            let geom = pic.geometry(window);
            let is_actual = pic.scale_mode == ImageScaleMode::ActualPixels;
            let is_fit = pic.scale_mode == ImageScaleMode::Fit;
            let source: gpui::ImageSource = if let Some(render) = &pic.rotated_render {
                render.clone().into()
            } else {
                self.path.clone().into()
            };
            let pill_btn = |id: &'static str, label: &'static str, active: bool| {
                div()
                    .id(id)
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .font_family("Segoe UI")
                    .text_size(px(12.))
                    .text_color(rgb(if active { 0xffffff } else { 0xe6ebf5 }))
                    .bg(if active {
                        gpui::rgba(0x2b6cb0ff)
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .hover(move |s| {
                        s.bg(if active {
                            gpui::rgba(0x3182ceff)
                        } else {
                            gpui::rgba(0xffffff22)
                        })
                    })
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(label)
            };
            let mut pill = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(10.))
                .bg(gpui::rgba(0x1c2028d8))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    pill_btn("img-copy", "复制", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.focus(&this.focus);
                            this.copy_image(cx);
                        },
                    )),
                )
                .child(
                    pill_btn("img-rot-l", "左旋", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.focus(&this.focus);
                            this.rotate_image(false, window, cx);
                        },
                    )),
                )
                .child(
                    pill_btn("img-rot-r", "右旋", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.focus(&this.focus);
                            this.rotate_image(true, window, cx);
                        },
                    )),
                )
                .child(
                    pill_btn("img-100", "100%", is_actual).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.focus(&this.focus);
                            if let Some(pic) = &mut this.image {
                                pic.set_actual_pixels();
                                cx.notify();
                            }
                        },
                    )),
                )
                .child(
                    pill_btn("img-fit", "适应", is_fit).on_click(cx.listener(
                        |this, _, window, cx| {
                            window.focus(&this.focus);
                            if let Some(pic) = &mut this.image {
                                pic.set_fit();
                                cx.notify();
                            }
                        },
                    )),
                )
                .child(
                    div()
                        .px(px(6.))
                        .font_family("Segoe UI")
                        .text_size(px(11.))
                        .text_color(rgb(0xb8c2d1))
                        .child(format!("{:.0}%", geom.physical_percent)),
                );
            if let Some(toast) = &self.image_toast {
                pill = pill.child(
                    div()
                        .px(px(6.))
                        .font_family("Segoe UI")
                        .text_size(px(11.))
                        .text_color(rgb(0x90cdf4))
                        .child(toast.clone()),
                );
            }
            div()
                .relative()
                .size_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, window, cx| {
                    if let Some(pic) = &mut this.image {
                        let delta = f32::from(e.delta.pixel_delta(px(16.)).y);
                        pic.zoom_at(window, e.position, (delta * 0.006).clamp(-2., 2.).exp());
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                        if let Some(pic) = &mut this.image {
                            pic.drag = Some(e.position);
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, window, cx| {
                    if let Some(pic) = &mut this.image {
                        if e.pressed_button != Some(gpui::MouseButton::Left) {
                            pic.drag = None;
                            return;
                        }
                        if let Some(prev) = pic.drag.replace(e.position) {
                            let (x, y, w, h) = pic.rect(window);
                            if w > 0. && h > 0. {
                                let viewport = window.viewport_size();
                                pic.center = (
                                    (f32::from(viewport.width) / 2.
                                        - x
                                        - f32::from(e.position.x - prev.x))
                                        / w,
                                    ((f32::from(viewport.height) - TITLE_HEIGHT) / 2.
                                        - y
                                        - f32::from(e.position.y - prev.y))
                                        / h,
                                );
                                cx.notify();
                            }
                        }
                    }
                }))
                .child(
                    img(source)
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(w))
                        .h(px(h)),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(14.))
                        .flex()
                        .justify_center()
                        .child(pill),
                )
                .into_any_element()
        } else {
            let reader = cx.entity();
            let lines = list(self.rows.clone(), move |i, _, cx| {
                let doc = reader.read(cx);
                let end = doc.starts.get(i + 1).copied().unwrap_or(doc.text.len());
                let line = doc.text[doc.starts[i]..end].trim_end_matches(['\r', '\n']);
                div()
                    .w_full()
                    .min_h(px(23.))
                    .line_height(px(23.))
                    .px_4()
                    .child(line.to_owned())
                    .into_any_element()
            })
            .size_full();
            div()
                .relative()
                .size_full()
                .child(lines)
                .child(self.scrollbar(cx))
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x19232c))
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if e.pressed_button != Some(gpui::MouseButton::Left) {
                    this.thumb_grab = None;
                }
                if let Some(grab) = this.thumb_grab {
                    this.scroll_thumb(e.position.y, grab);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, _| this.thumb_grab = None),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(TITLE_HEIGHT))
                    .bg(rgb(caption::LIGHT_BACKGROUND))
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pl(px(caption::ICON_LEFT))
                            .gap(px(caption::TEXT_LEFT
                                - caption::ICON_LEFT
                                - caption::ICON_SIZE))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .window_control_area(gpui::WindowControlArea::Drag)
                            .child({
                                static ICON: std::sync::LazyLock<std::sync::Arc<gpui::Image>> =
                                    std::sync::LazyLock::new(|| {
                                        std::sync::Arc::new(gpui::Image::from_bytes(
                                            gpui::ImageFormat::Png,
                                            include_bytes!("../assets/caption-icon.png").to_vec(),
                                        ))
                                    });
                                img(ICON.clone())
                                    .size(px(caption::ICON_SIZE))
                                    .flex_shrink_0()
                            })
                            .child(
                                div()
                                    .truncate()
                                    .font_family("Segoe UI")
                                    .text_size(px(caption::TEXT_SIZE))
                                    .child(
                                        self.path
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy()
                                            .into_owned(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("pin")
                            .flex_shrink_0()
                            .w(px(caption::BUTTON_WIDTH))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .font_family("Segoe Fluent Icons")
                            .text_size(px(14.))
                            .bg(rgb(if self.pinned {
                                0xbad5ff
                            } else {
                                caption::LIGHT_BACKGROUND
                            }))
                            .hover({
                                let pinned = self.pinned;
                                move |v| v.bg(rgb(if pinned { 0xa8c8ff } else { 0xeaecef }))
                            })
                            .text_color(rgb(if self.pinned { 0x145dab } else { 0x445365 }))
                            .child("\u{e840}")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pinned = !this.pinned;
                                super::platform::pin_preview(this.pinned);
                                cx.notify();
                            })),
                    )
                    .children(
                        [
                            (gpui::WindowControlArea::Min, "\u{e921}"),
                            (
                                gpui::WindowControlArea::Max,
                                if window.is_maximized() {
                                    "\u{e923}"
                                } else {
                                    "\u{e922}"
                                },
                            ),
                            (gpui::WindowControlArea::Close, "\u{e8bb}"),
                        ]
                        .into_iter()
                        .map(|(area, icon)| {
                            let is_close = matches!(area, gpui::WindowControlArea::Close);
                            div()
                                .id(icon)
                                .w(px(caption::BUTTON_WIDTH))
                                .h_full()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .window_control_area(area)
                                .hover(move |v| {
                                    if is_close {
                                        v.bg(rgb(0xe81123)).text_color(rgb(0xffffff))
                                    } else {
                                        v.bg(rgb(0xeaecef))
                                    }
                                })
                                .font_family("Segoe MDL2 Assets")
                                .text_size(px(10.))
                                .child(icon)
                        }),
                    ),
            )
            .when(!self.notice.is_empty(), |view| {
                view.child(div().px_4().py_2().child(self.notice.clone()))
            })
            .relative()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        let mods = e.keystroke.modifiers;
                        let plain = !mods.control && !mods.alt && !mods.shift && !mods.platform;
                        let ctrl_only = mods.control && !mods.alt && !mods.shift && !mods.platform;
                        match e.keystroke.key.as_str() {
                            "escape" | "space" if plain && !e.is_held => window.remove_window(),
                            "left" if plain => this.step_file(-1, window, cx),
                            "right" if plain => this.step_file(1, window, cx),
                            "c" if ctrl_only && this.image.is_some() => this.copy_image(cx),
                            "l" if plain && this.image.is_some() => {
                                this.rotate_image(false, window, cx)
                            }
                            "r" if plain && this.image.is_some() => {
                                this.rotate_image(true, window, cx)
                            }
                            "1" if (plain || ctrl_only) && this.image.is_some() => {
                                if let Some(pic) = &mut this.image {
                                    pic.set_actual_pixels();
                                    cx.notify();
                                }
                            }
                            "0" if (plain || ctrl_only) && this.image.is_some() => {
                                if let Some(pic) = &mut this.image {
                                    pic.set_fit();
                                    cx.notify();
                                }
                            }
                            "+" | "=" if (plain || ctrl_only) && this.image.is_some() => {
                                if let Some(pic) = &mut this.image {
                                    pic.zoom_center(window, 1.15);
                                    cx.notify();
                                }
                            }
                            "-" if (plain || ctrl_only) && this.image.is_some() => {
                                if let Some(pic) = &mut this.image {
                                    pic.zoom_center(window, 1.0 / 1.15);
                                    cx.notify();
                                }
                            }
                            "pagedown" | "pageup" if plain && this.image.is_none() => {
                                let height = this.rows.viewport_bounds().size.height;
                                this.rows.scroll_by(if e.keystroke.key == "pagedown" {
                                    height
                                } else {
                                    -height
                                });
                                cx.notify();
                            }
                            "enter" if plain => this.handoff_classic(this.path.clone(), window, cx),
                            _ => {}
                        }
                    }))
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(|this, _, window, cx| {
                            use super::platform::GpuiMenuAction;
                            match super::platform::gpui_menu(this.image.is_some()) {
                                Some(GpuiMenuAction::Classic) => {
                                    this.handoff_classic(this.path.clone(), window, cx);
                                }
                                Some(GpuiMenuAction::CopyImage) => this.copy_image(cx),
                                Some(GpuiMenuAction::RotateLeft) => {
                                    this.rotate_image(false, window, cx);
                                }
                                Some(GpuiMenuAction::RotateRight) => {
                                    this.rotate_image(true, window, cx);
                                }
                                Some(GpuiMenuAction::ActualPixels) => {
                                    if let Some(pic) = &mut this.image {
                                        pic.set_actual_pixels();
                                        cx.notify();
                                    }
                                }
                                Some(GpuiMenuAction::FitWindow) => {
                                    if let Some(pic) = &mut this.image {
                                        pic.set_fit();
                                        cx.notify();
                                    }
                                }
                                None => {}
                            }
                        }),
                    )
                    .child(body),
            )
    }
}

// Express the viewport as fractional rows so unmeasured lines can stay virtual.
fn thumb(rows: &ListState) -> Option<(f32, f32, f32)> {
    let bounds = rows.viewport_bounds();
    let h = f32::from(bounds.size.height);
    let count = rows.item_count();
    let offset = rows.logical_scroll_top();
    let first = offset.item_ix;
    let first_bounds = rows.bounds_for_item(first)?;
    let start = first as f32
        + f32::from(offset.offset_in_item) / f32::from(first_bounds.size.height).max(1.);
    let mut end = start;
    for i in first..count {
        let Some(row) = rows.bounds_for_item(i) else {
            break;
        };
        let visible = (f32::from(bounds.bottom() - row.top()) / f32::from(row.size.height).max(1.))
            .clamp(0., 1.);
        end = i as f32 + visible;
        if visible < 1. {
            break;
        }
    }
    let range = (count as f32 - (end - start)).max(0.);
    if range < 0.0001 || h <= 1. {
        return None;
    }
    let length = (h * (end - start) / count as f32).max(24.).min(h);
    Some(((h - length) * (start / range).clamp(0., 1.), length, range))
}

impl Reader {
    fn scroll_thumb(&self, y: gpui::Pixels, grab: f32) {
        let Some((_, length, range)) = thumb(&self.rows) else {
            return;
        };
        let bounds = self.rows.viewport_bounds();
        let track = (f32::from(bounds.size.height) - length).max(1.);
        let position = ((f32::from(y - bounds.top()) - grab) / track).clamp(0., 1.);
        let row = position * range;
        let i = row.floor() as usize;
        let height = self
            .rows
            .bounds_for_item(i)
            .map_or(px(23.), |b| b.size.height);
        self.rows.scroll_to(gpui::ListOffset {
            item_ix: if position == 1. {
                self.rows.item_count()
            } else {
                i
            },
            offset_in_item: height * row.fract(),
        });
    }

    fn scrollbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.clone();
        div()
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(12.))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                    if let Some((top, length, _)) = thumb(&this.rows) {
                        let y = f32::from(e.position.y - this.rows.viewport_bounds().top());
                        let grab = if y >= top && y <= top + length {
                            y - top
                        } else {
                            length / 2.
                        };
                        this.thumb_grab = Some(grab);
                        this.scroll_thumb(e.position.y, grab);
                        cx.notify();
                    }
                }),
            )
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if let Some((top, length, _)) = thumb(&rows) {
                            let rect = Bounds::new(
                                gpui::point(bounds.left() + px(3.), bounds.top() + px(top)),
                                size(px(6.), px(length)),
                            );
                            window.paint_quad(gpui::fill(rect, rgb(0x87929e)).corner_radii(px(3.)));
                        }
                    },
                )
                .size_full(),
            )
    }
}
impl Reader {
    fn show_toast(&mut self, text: impl Into<String>, ms: u64, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let seq = self.toast_seq;
        self.image_toast = Some(text.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(ms))
                .await;
            let _ = this.update(cx, |reader, cx| {
                if reader.toast_seq == seq {
                    reader.image_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn copy_image(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let Some(pic) = &mut self.image else {
            return;
        };
        let rotation = pic.rotation;
        let result = pic
            .ensure_decoded(&path)
            .and_then(|(rgba, w, h)| image_decode::rotate_rgba(&rgba, w, h, rotation))
            .and_then(|(rgba, w, h)| super::platform::clipboard::copy_rgba_image(&rgba, w, h));
        match result {
            Ok(()) => self.show_toast("已复制图片", 1800, cx),
            Err(err) => self.show_toast(format!("复制失败：{err}"), 3200, cx),
        }
    }

    fn rotate_image(&mut self, clockwise: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let Some(pic) = &mut self.image else {
            return;
        };
        let next_rot = if clockwise {
            pic.rotation.rotate_right()
        } else {
            pic.rotation.rotate_left()
        };
        if next_rot == Rotation::Deg0 {
            if let Some(old) = pic.rotated_render.take() {
                cx.drop_image(old, Some(window));
            }
            pic.rotation = Rotation::Deg0;
            pic.center = (0.5, 0.5);
            pic.drag = None;
            cx.notify();
            return;
        }
        let built = pic
            .ensure_decoded(&path)
            .and_then(|(rgba, w, h)| image_decode::rotate_rgba(&rgba, w, h, next_rot))
            .and_then(|(rgba, w, h)| {
                let bgra = image_decode::rgba_to_bgra(&rgba);
                let buffer = image::RgbaImage::from_raw(w, h, bgra)
                    .ok_or_else(|| "无法构建旋转后的图像缓冲区".to_string())?;
                Ok(Arc::new(gpui::RenderImage::new([image::Frame::new(
                    buffer,
                )])))
            });
        match built {
            Ok(render) => {
                if let Some(old) = pic.rotated_render.replace(render) {
                    cx.drop_image(old, Some(window));
                }
                pic.rotation = next_rot;
                pic.center = (0.5, 0.5);
                pic.drag = None;
                cx.notify();
            }
            Err(err) => self.show_toast(format!("旋转失败：{err}"), 3200, cx),
        }
    }

    fn ensure_nav_files(&mut self) -> &[PathBuf] {
        if self.nav_files.is_none() {
            self.nav_files = Some(core::siblings(&self.path));
        }
        self.nav_files.as_deref().unwrap_or(&[])
    }

    fn step_file(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.path.clone();
        let next = {
            let files = self.ensure_nav_files();
            core::step_navigation(files, &current, step)
        };
        let Some(next) = next else {
            return;
        };
        if !supports(&next) {
            self.handoff_classic(next, window, cx);
            return;
        }
        if let Err(err) = self.switch_in_place(next, window, cx) {
            self.notice = err;
            cx.notify();
        }
    }

    fn switch_in_place(
        &mut self,
        next: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let path = core::normalize_path(&next);
        let kind = core::detect(&path);
        let new_image = if kind == Kind::Image {
            let (width, height) = image::image_dimensions(&path).map_err(|e| e.to_string())?;
            Some(Picture::new(width, height))
        } else {
            None
        };
        let (text, notice) = if kind == Kind::Image {
            (String::new(), String::new())
        } else {
            let doc = core::load_for_gpui(&path)?;
            (doc.text, doc.notice)
        };
        if let Some(old_pic) = self.image.take() {
            if let Some(old_render) = old_pic.rotated_render {
                cx.drop_image(old_render, Some(window));
            }
            gpui::ImageSource::from(self.path.clone()).remove_asset(cx);
        }
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        window.set_window_title(&title);
        self.path = path;
        self.image = new_image;
        self.image_toast = None;
        self.text = text;
        self.rows = ListState::new(starts.len(), ListAlignment::Top, px(160.));
        self.starts = starts;
        self.notice = notice;
        self.thumb_grab = None;
        cx.notify();
        Ok(())
    }

    fn handoff_classic(&mut self, target: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let nav = if self.has_explorer_order {
            self.nav_files.as_deref()
        } else {
            None
        };
        match super::platform::spawn_preview(true, &target, nav, true) {
            Ok(_) => window.remove_window(),
            Err(e) => {
                self.notice = e;
                cx.notify();
            }
        }
    }
}

fn open(cx: &mut App, launch: core::LaunchContext) -> Result<(), String> {
    super::platform::trace("reader received");
    let path = core::normalize_path(&launch.path);
    let has_explorer_order = launch.nav_list.is_some();
    let nav_files = launch
        .nav_list
        .as_deref()
        .and_then(|list| core::filter_explorer_order(&path, list));
    let has_explorer_order = has_explorer_order && nav_files.is_some();
    let kind = core::detect(&path);
    let image = if kind == Kind::Image {
        let (width, height) = image::image_dimensions(&path).map_err(|e| e.to_string())?;
        Some(Picture::new(width, height))
    } else {
        None
    };
    let (text, notice) = if kind == Kind::Image {
        (String::new(), String::new())
    } else {
        let doc = core::load_for_gpui(&path)?;
        (doc.text, doc.notice)
    };
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let title = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    super::platform::prepare_preview();
    let bounds = Bounds::centered(None, size(px(920.), px(640.)), cx);
    // Start decoding while Windows creates the swap chain. The view and this
    // task share GPUI's loader, including animated formats.
    let image_resource = image
        .as_ref()
        .map(|_| gpui::Resource::Path(path.clone().into()));
    let decoding = image_resource
        .as_ref()
        .map(|resource| cx.fetch_asset::<gpui::ImgResourceLoader>(resource).0);
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: false,
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            cx.new(|cx| {
                cx.on_release(|this: &mut Reader, cx| {
                    if let Some(pic) = this.image.take() {
                        if let Some(render) = pic.rotated_render {
                            cx.drop_image(render, None);
                        }
                        gpui::ImageSource::from(this.path.clone()).remove_asset(cx);
                    }
                })
                .detach();
                let focus = cx.focus_handle();
                window.focus(&focus);
                // The broker has granted foreground permission. GPUI's Windows
                // activation also synthesizes Alt, which can redirect focus to Explorer.
                super::platform::present_reader();
                Reader {
                    path,
                    nav_files,
                    has_explorer_order,
                    focus,
                    image,
                    image_toast: None,
                    toast_seq: 0,
                    pinned: false,
                    thumb_grab: None,
                    text,
                    rows: ListState::new(starts.len(), ListAlignment::Top, px(160.)),
                    starts,
                    notice,
                }
            })
        },
    );
    match result {
        Ok(window) => {
            if let Some(decoding) = decoding {
                cx.spawn(async move |cx| {
                    let _ = decoding.await;
                    let _ = window.update(cx, |_, window, _| window.refresh());
                })
                .detach();
            }
            Ok(())
        }
        Err(err) => {
            if let Some(resource) = image_resource {
                cx.remove_asset::<gpui::ImgResourceLoader>(&resource);
            }
            Err(err.to_string())
        }
    }
}

fn open_or_quit(cx: &mut App, launch: core::LaunchContext) {
    if let Err(e) = open(cx, launch) {
        super::platform::show_error(&e);
        cx.quit();
    }
}

pub fn run(launch: core::LaunchContext) -> Result<(), String> {
    Application::new().run(move |cx| open_or_quit(cx, launch));
    Ok(())
}

fn next_launch() -> Option<core::LaunchContext> {
    use std::io::Read;
    let mut pipe = std::io::stdin().lock();
    let mut length = [0; 4];
    pipe.read_exact(&mut length).ok()?;
    let n = u32::from_le_bytes(length) as usize;
    if n == 0 || n > 16 * 1024 * 1024 {
        return None;
    }
    let mut bytes = vec![0; n];
    pipe.read_exact(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn standby() {
    let app = Application::new();
    let Some(first) = next_launch() else { return };
    app.run(move |cx| {
        // GPUI's Windows backend exits its message loop when its last window closes.
        let anchor = cx.open_window(
            WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1.), px(1.)),
                    cx,
                ))),
                ..Default::default()
            },
            |_, cx| cx.new(|_| gpui::EmptyView),
        );
        let Ok(anchor) = anchor else {
            open_or_quit(cx, first);
            return;
        };
        if let Err(e) = open(cx, first) {
            super::platform::show_error(&e)
        }
        cx.spawn(async move |cx| {
            loop {
                let launch = cx
                    .background_executor()
                    .spawn(async { next_launch() })
                    .await;
                let Some(launch) = launch else { break };
                if cx
                    .update(|cx| {
                        if cx.windows().len() == 1 {
                            if let Err(e) = open(cx, launch) {
                                super::platform::show_error(&e)
                            }
                        } else {
                            let _ = super::platform::spawn_preview(
                                false,
                                &launch.path,
                                launch.nav_list.as_deref(),
                                false,
                            );
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
            let _ = anchor.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::supports;
    use std::path::Path;

    #[test]
    fn routes_system_codec_images_to_classic_preview_entry_point() {
        assert!(!supports(Path::new("photo.heic")));
        assert!(!supports(Path::new("photo.HEIF")));
        assert!(!supports(Path::new("photo.avif")));
        assert!(supports(Path::new("photo.png")));
        assert!(supports(Path::new("photo.webp")));
    }
}
