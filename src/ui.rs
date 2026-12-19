use crate::platform::caption;
use crate::{
    core::{self, Document, Kind},
    platform::{self, media::Player},
};
use quickpeek::image_decode::{self, ImageScaleMode, Rotation};
use std::{path::PathBuf, sync::Arc};
use windows_reactor::*;

#[derive(Clone, PartialEq, Eq)]
pub struct RunInput {
    pub path: Option<PathBuf>,
    pub nav_list: Option<Vec<PathBuf>>,
}

pub fn run(path: Option<PathBuf>, nav_list: Option<Vec<PathBuf>>) -> Result<(), String> {
    platform::prepare_preview();
    App::run_component::<Preview>(RunInput { path, nav_list }).map_err(|e| e.to_string())
}

struct Preview {
    path: Option<PathBuf>,
    files: Vec<PathBuf>,
    explorer_order: Option<Vec<PathBuf>>,
    document: Option<Document>,
    error: String,
    generation: u64,
    loading: bool,
    reader_expected: bool,
    reader_navigated: bool,
    page: usize,
    pages: usize,
    zoom: f64,
    image_rotation: Rotation,
    image_scale_mode: ImageScaleMode,
    rotated_image: Option<(Arc<[u8]>, u32, u32)>,
    image_status: String,
    image_status_seq: u64,
    image_task: Option<ComponentTask>,
    info: bool,
    pinned: bool,
    muted: bool,
    rate: f32,
    query: String,
    raw: bool,
    dark: bool,
    keys: Option<platform::KeyboardGuard>,
    wheel: Option<platform::wheel::WheelGuard>,
    player: Option<Player>,
    frame_error: String,
    frame_status: String,
    frame_status_seq: u64,
    frame_task: Option<ComponentTask>,
    capture_task: Option<ComponentTask>,
    position: f64,
    duration: f64,
    volume: f64,
    task: Option<ComponentTask>,
    search_open: bool,
    search_ref: ElementRef<TextBox>,
    initial_focus: ElementRef<Button>,
    member_listener: std::rc::Rc<std::cell::RefCell<Option<windows_webview::EventRegistration>>>,
    reader: std::rc::Rc<std::cell::RefCell<Option<windows_webview::WebView>>>,
}
#[derive(Clone)]
enum Msg {
    Ready,
    Loaded(u64, Result<Document, String>),
    FilesLoaded(u64, Vec<PathBuf>),
    PdfReady(u64, Result<(), String>),
    ReaderReady(u64, Result<(), String>),
    Open,
    Browse(PathBuf),
    PreviewChild(PathBuf),
    Next(i32),
    Page(i32),
    Zoom(f64),
    CopyImage,
    ImageCopied(u64, Result<(), String>),
    RotateImage(bool),
    ImageRotated(u64, Rotation, Result<(Arc<[u8]>, u32, u32), String>),
    ImageActual,
    ImageFit,
    ClearImageStatus(u64),
    Info,
    Pin,
    Mute,
    Rate,
    Maximize,
    Raw,
    FormatJson,
    Search(String),
    Find,
    FocusSearch,
    CaptionLayout,
    HideSearch,
    Key(u32),
    Close,
    External,
    Reveal,
    Error(String),
    Theme(ColorScheme),
    Play,
    StepFrame(bool),
    PreviousFrame(u64, Result<Option<f64>, String>),
    CaptureFrame(bool),
    FrameCaptured(u64, bool, Result<platform::media::CapturedFrame, String>),
    ClearFrameStatus(u64),
    MediaEvent,
    Seek(f64),
    Volume(f64),
    Tick(u64),
}

impl Preview {
    fn load(&mut self, path: PathBuf, c: &ComponentContext<Self>) {
        let path = core::normalize_path(&path);
        if let Some(task) = self.task.take() {
            task.cancel();
        }
        if let Some(task) = self.frame_task.take() {
            task.cancel();
        }
        if let Some(task) = self.capture_task.take() {
            task.cancel();
        }
        if let Some(task) = self.image_task.take() {
            task.cancel();
        }
        self.reader_expected = core::detect(&path).web_reader() && !path.is_dir();
        self.reader_navigated = false;
        self.path = Some(path.clone());
        self.generation += 1;
        self.document = None;
        platform::wheel::image_zoom(false);
        platform::pdf_active(false);
        platform::reader_active(false);
        platform::image_active(false);
        platform::video_active(false);
        // Late initialization of the old WebView must not replace the new reader.
        self.member_listener = Default::default();
        self.reader = Default::default();
        self.player = None;
        self.frame_error.clear();
        self.frame_status.clear();
        self.position = 0.0;
        self.rate = 1.0;
        self.duration = 0.0;
        self.loading = true;
        self.error.clear();
        self.page = 0;
        self.pages = 1;
        self.query.clear();
        self.search_open = false;
        self.zoom = 1.0;
        self.image_rotation = Rotation::Deg0;
        self.image_scale_mode = ImageScaleMode::Fit;
        self.rotated_image = None;
        self.image_status.clear();
        self.raw = false;
        let generation = self.generation;
        self.task = Some(c.spawn_background(move |cancel| {
            Msg::Loaded(
                generation,
                core::load_cancellable(&path, || cancel.is_cancelled()),
            )
        }));
    }
    fn kind(&self) -> Kind {
        self.document
            .as_ref()
            .map(|d| d.kind)
            .unwrap_or(Kind::Unknown)
    }
    fn button(&self, text: &str, msg: Msg, c: &ViewContext<Self>) -> View {
        Button::new().on_click(c.message(msg)).content(text)
    }
    fn media_bottom_reserve(&self) -> f64 {
        let is_video = self.kind() == Kind::Video;
        let compact = platform::content_width(self.info) < if is_video { 900.0 } else { 580.0 };
        let has_feedback = !self.frame_error.is_empty() || !self.frame_status.is_empty();
        match (compact, has_feedback) {
            (true, true) => 152.0,
            (true, false) => 132.0,
            (false, true) => 112.0,
            (false, false) => 92.0,
        }
    }
}

impl Component for Preview {
    type Input = RunInput;
    type Message = Msg;
    fn create(input: &Self::Input, c: &ComponentContext<Self>) -> Self {
        let mut app = Self {
            path: None,
            files: Vec::new(),
            explorer_order: None,
            document: None,
            error: String::new(),
            generation: 0,
            loading: false,
            reader_expected: false,
            reader_navigated: false,
            page: 0,
            pages: 1,
            zoom: 1.0,
            image_rotation: Rotation::Deg0,
            image_scale_mode: ImageScaleMode::Fit,
            rotated_image: None,
            image_status: String::new(),
            image_status_seq: 0,
            image_task: None,
            info: false,
            query: String::new(),
            raw: false,
            dark: false,
            keys: None,
            wheel: None,
            player: None,
            frame_error: String::new(),
            frame_status: String::new(),
            frame_status_seq: 0,
            frame_task: None,
            capture_task: None,
            position: 0.0,
            duration: 0.0,
            volume: 0.8,
            task: None,
            pinned: false,
            muted: false,
            rate: 1.0,
            search_open: false,
            search_ref: ElementRef::new(),
            initial_focus: ElementRef::new(),
            reader: Default::default(),
            member_listener: Default::default(),
        };
        if let Some(path) = &input.path {
            let normalized = core::normalize_path(path);
            if let Some(order) = input
                .nav_list
                .as_deref()
                .and_then(|list| core::filter_explorer_order(&normalized, list))
            {
                app.files = order.clone();
                app.explorer_order = Some(order);
            }
            app.load(normalized, c);
        }
        c.spawn_background(|_| {
            std::thread::sleep(std::time::Duration::from_millis(120));
            Msg::Ready
        });
        app
    }
    fn update(&mut self, msg: Msg, c: &ComponentContext<Self>) {
        match msg {
            Msg::Ready => {
                platform::activate_preview();
                platform::set_window_icon();
                let pin_sender = c.sender();
                if let Err(e) = platform::caption::install(move |event| {
                    let msg = match event {
                        platform::caption::WindowEvent::Layout => Msg::CaptionLayout,
                        platform::caption::WindowEvent::Media => Msg::MediaEvent,
                    };
                    pin_sender.send(msg);
                }) {
                    self.error = e;
                }

                let _ = self.initial_focus.request_focus();
                let sender = c.sender();
                match platform::wheel::install(move |delta| {
                    sender.send(Msg::Zoom(delta));
                }) {
                    Ok(wheel) => self.wheel = Some(wheel),
                    Err(e) => self.error = e,
                }
                let sender = c.sender();
                match platform::install_keys(move |key| {
                    sender.send(Msg::Key(key));
                }) {
                    Ok(keys) => self.keys = Some(keys),
                    Err(e) => self.error = e,
                }
            }
            Msg::Pin => {
                self.pinned = !self.pinned;
                platform::pin_preview(self.pinned);
            }
            Msg::Maximize => platform::toggle_maximize(),
            Msg::Mute => {
                self.muted = !self.muted;
                if let Some(p) = &self.player {
                    p.volume(if self.muted { 0.0 } else { self.volume });
                }
            }
            Msg::Rate => {
                let next = if self.rate >= 2.0 {
                    0.5
                } else {
                    self.rate + 0.5
                };
                if let Some(p) = &self.player
                    && p.rate(next).is_ok()
                {
                    self.rate = next;
                }
            }
            Msg::PreviewChild(path) => {
                if let Err(e) = std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .arg("--preview")
                        .arg(path)
                        .spawn()
                }) {
                    self.error = e.to_string();
                }
            }
            Msg::Browse(path) => {
                self.explorer_order = None;
                self.files.clear();
                self.load(path, c);
            }
            Msg::Open => {
                if let Some(path) = platform::pick_file() {
                    self.explorer_order = None;
                    self.files.clear();
                    self.load(path, c)
                }
            }
            Msg::FilesLoaded(g, files) if g == self.generation && self.explorer_order.is_none() => {
                self.files = files;
            }
            Msg::Loaded(g, result) if g == self.generation => {
                self.loading = false;
                if self.explorer_order.is_none()
                    && let Some(path) = self.path.clone()
                {
                    self.task = Some(c.spawn_background(move |cancel| {
                        Msg::FilesLoaded(
                            g,
                            if cancel.is_cancelled() {
                                Vec::new()
                            } else {
                                core::siblings(&path)
                            },
                        )
                    }));
                }
                match result {
                    Ok(doc) => {
                        self.pages = if doc.kind == Kind::Folder {
                            doc.children.len()
                        } else {
                            doc.text.lines().count()
                        }
                        .div_ceil(core::PAGE_LINES)
                        .max(1);
                        platform::wheel::image_zoom(doc.kind == Kind::Image);
                        platform::image_active(doc.kind == Kind::Image);
                        platform::video_active(doc.kind == Kind::Video);
                        self.document = Some(doc);
                        if let Err(e) = self.navigate_reader() {
                            self.error = e;
                        }
                        if self.kind() == Kind::Pdf {
                            platform::pdf_active(true);
                        }
                        platform::reader_active(
                            self.document.as_ref().is_some_and(|d| d.preview.is_some()),
                        );
                        if matches!(self.kind(), Kind::Video | Kind::Audio)
                            && let (Some(path), Some(hwnd)) =
                                (self.path.as_ref(), platform::current_window())
                        {
                            match Player::open(path, hwnd) {
                                Ok(p) => {
                                    p.volume(if self.muted { 0.0 } else { self.volume });
                                    self.player = Some(p);
                                    c.sender().send(Msg::Tick(self.generation));
                                }
                                Err(e) => self.error = e,
                            }
                        }
                    }
                    Err(e) => self.error = e,
                }
            }
            Msg::Next(step) => {
                if let Some(current) = self.path.as_deref()
                    && let Some(next) = core::step_navigation(&self.files, current, step)
                {
                    self.load(next, c);
                }
            }
            Msg::ReaderReady(g, result) if g == self.generation => {
                if let Err(e) = result.and_then(|_| self.navigate_reader()) {
                    self.error = e
                }
            }
            Msg::PdfReady(generation, Err(error)) if generation == self.generation => {
                self.error = error;
            }
            Msg::Page(step) => {
                let next = (self.page as i32 + step).clamp(0, self.pages.saturating_sub(1) as i32)
                    as usize;
                if next != self.page {
                    self.page = next;
                }
            }
            Msg::Zoom(delta) => {
                if self.kind() == Kind::Image
                    && let Some((_, w, h)) = self.document.as_ref().and_then(|d| d.image.as_ref())
                {
                    let geom = image_decode::compute_image_geometry(
                        (*w, *h),
                        self.image_rotation,
                        (platform::content_width(self.info), platform::content_height()),
                        platform::window_dpi_scale(),
                        self.image_scale_mode,
                        false,
                    );
                    let current = (geom.physical_percent / 100.0).max(0.01);
                    let factor = (delta * 1.2).clamp(-1.5, 1.5).exp();
                    self.image_scale_mode =
                        ImageScaleMode::Custom((current * factor).clamp(0.05, 16.0));
                } else {
                    self.zoom = (self.zoom + delta).clamp(0.1, 8.0);
                }
            }
            Msg::ImageActual if self.kind() == Kind::Image => {
                self.image_scale_mode = ImageScaleMode::ActualPixels;
            }
            Msg::ImageFit if self.kind() == Kind::Image => {
                self.image_scale_mode = ImageScaleMode::Fit;
            }
            Msg::RotateImage(clockwise) if self.kind() == Kind::Image => {
                let next_rot = if clockwise {
                    self.image_rotation.rotate_right()
                } else {
                    self.image_rotation.rotate_left()
                };
                self.image_rotation = next_rot;
                if let Some(task) = self.image_task.take() {
                    task.cancel();
                }
                if next_rot == Rotation::Deg0 {
                    self.rotated_image = None;
                } else if let Some(path) = self.path.clone() {
                    let generation = self.generation;
                    self.image_task = Some(c.spawn_background(move |_| {
                        Msg::ImageRotated(
                            generation,
                            next_rot,
                            image_decode::decode_and_rotate_png(&path, next_rot),
                        )
                    }));
                }
            }
            Msg::ImageRotated(g, rot, result)
                if g == self.generation && rot == self.image_rotation =>
            {
                self.image_task = None;
                match result {
                    Ok(data) => self.rotated_image = Some(data),
                    Err(err) => {
                        self.image_status_seq += 1;
                        let seq = self.image_status_seq;
                        self.image_status = format!("旋转失败：{err}");
                        c.spawn_background(move |_| {
                            std::thread::sleep(std::time::Duration::from_millis(3200));
                            Msg::ClearImageStatus(seq)
                        });
                    }
                }
            }
            Msg::CopyImage if self.kind() == Kind::Image => {
                if let Some(path) = self.path.clone() {
                    let generation = self.generation;
                    let rotation = self.image_rotation;
                    c.spawn_background(move |_| {
                        let res = image_decode::decode_rgba(&path)
                            .and_then(|(rgba, w, h)| {
                                image_decode::rotate_rgba(&rgba, w, h, rotation)
                            })
                            .and_then(|(rgba, w, h)| {
                                platform::clipboard::copy_rgba_image(&rgba, w, h)
                            });
                        Msg::ImageCopied(generation, res)
                    });
                }
            }
            Msg::ImageCopied(g, result) if g == self.generation => {
                self.image_status_seq += 1;
                let seq = self.image_status_seq;
                let ms = match result {
                    Ok(()) => {
                        self.image_status = "已复制图片".into();
                        1800
                    }
                    Err(err) => {
                        self.image_status = format!("复制失败：{err}");
                        3200
                    }
                };
                c.spawn_background(move |_| {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    Msg::ClearImageStatus(seq)
                });
            }
            Msg::ClearImageStatus(seq) if seq == self.image_status_seq => {
                self.image_status.clear();
            }
            Msg::Info => self.info = !self.info,
            Msg::FormatJson => {
                if let Some(reader) = self.reader.borrow().as_ref() {
                    let _ = reader.execute_script("window.formatJson()", |_| {});
                }
            }
            Msg::Raw => {
                if let Some(reader) = self.reader.borrow().as_ref() {
                    let _ = reader.execute_script("window.toggleRaw?.()", |_| {});
                } else {
                    self.raw = !self.raw;
                }
            }
            Msg::CaptionLayout => {
                let reserve = self.media_bottom_reserve();
                if let Some(p) = &self.player {
                    p.resize(self.info, reserve);
                }
            }
            Msg::Find => {
                if let Some(reader) = self.reader.borrow().as_ref() {
                    self.search_open = true;
                    let _ = reader.execute_script("document.getElementById('find').hidden=false;document.getElementById('find').focus()", |_| {});
                    return;
                }
                if matches!(
                    self.kind(),
                    Kind::Text | Kind::Code | Kind::Json | Kind::Markdown
                ) {
                    self.search_open = true;
                    c.spawn_background(|_| {
                        std::thread::sleep(std::time::Duration::from_millis(35));
                        Msg::FocusSearch
                    });
                }
            }
            Msg::FocusSearch => {
                if self.search_open {
                    let _ = self.search_ref.request_focus();
                }
            }
            Msg::HideSearch => {
                self.search_open = false;
                if let Some(reader) = self.reader.borrow().as_ref() {
                    let _ = reader.execute_script("document.getElementById('find').hidden=true;document.getElementById('find').value='';query='';render()", |_| {});
                }
                c.sender().send(Msg::Search(String::new()));
                let _ = self.initial_focus.request_focus();
            }
            Msg::Search(q) => {
                self.query = q;
                self.page = 0;
                if let Some(doc) = &self.document {
                    let q = self.query.to_lowercase();
                    self.pages = doc
                        .text
                        .lines()
                        .filter(|l| q.is_empty() || l.to_lowercase().contains(&q))
                        .count()
                        .div_ceil(core::PAGE_LINES)
                        .max(1);
                }
            }
            Msg::Close => {
                self.player = None;
                let _ = c.window().request_close();
            }
            Msg::Key(key) => {
                let action = match key {
                    27 if self.search_open => Msg::HideSearch,
                    27 | 32 => Msg::Close,
                    33 => Msg::Page(-1),
                    34 => Msg::Page(1),
                    0x10043 if self.kind() == Kind::Image => Msg::CopyImage,
                    0x10043 if self.kind() == Kind::Video => Msg::CaptureFrame(false),
                    0x10053 if self.kind() == Kind::Video => Msg::CaptureFrame(true),
                    188 if self.kind() == Kind::Video => Msg::StepFrame(false),
                    190 if self.kind() == Kind::Video => Msg::StepFrame(true),
                    76 if self.kind() == Kind::Image => Msg::RotateImage(false),
                    82 if self.kind() == Kind::Image => Msg::RotateImage(true),
                    49 | 97 | 0x10031 | 0x10061 if self.kind() == Kind::Image => Msg::ImageActual,
                    48 | 96 | 0x10030 | 0x10060 if self.kind() == Kind::Image => Msg::ImageFit,
                    0x10046 => Msg::Find,
                    0x10049 => Msg::Info,
                    0x10052 => Msg::Raw,
                    0x1004f => Msg::Open,
                    0x1004c => Msg::Reveal,
                    37 => Msg::Next(-1),
                    39 => Msg::Next(1),
                    13 => Msg::External,
                    187 | 107 => Msg::Zoom(0.1),
                    189 | 109 => Msg::Zoom(-0.1),
                    _ => return,
                };
                c.sender().send(action);
            }
            Msg::External => {
                if let Some(p) = &self.path {
                    platform::open_external(p)
                }
            }
            Msg::Reveal => {
                if let Some(p) = &self.path {
                    platform::reveal(p)
                }
            }
            Msg::Error(e) => self.error = e,
            Msg::Theme(t) => {
                self.dark = t == ColorScheme::Dark;
            }
            Msg::Play => {
                self.frame_error.clear();
                self.frame_status.clear();
                if let Some(task) = self.frame_task.take() {
                    task.cancel();
                }
                if let Some(p) = &mut self.player {
                    if let Err(e) = p.toggle() {
                        self.error = e;
                    } else {
                        (self.position, self.duration) = p.progress();
                    }
                }
            }
            Msg::StepFrame(forward) if self.kind() == Kind::Video && self.frame_task.is_none() => {
                self.frame_error.clear();
                self.frame_status.clear();
                if let Some(p) = &mut self.player
                    && p.can_step()
                {
                    if forward {
                        if p.next_frame().is_err() {
                            self.frame_error = "无法定位下一帧".into();
                        }
                    } else if let Some(path) = self.path.clone() {
                        match p.pause_for_step() {
                            Ok(position) => {
                                self.position = position;
                                let generation = self.generation;
                                self.frame_task = Some(c.spawn_background(move |cancel| {
                                    Msg::PreviousFrame(
                                        generation,
                                        platform::media::previous_frame(&path, position, || {
                                            cancel.is_cancelled()
                                        }),
                                    )
                                }));
                            }
                            Err(_) => self.frame_error = "无法定位上一帧".into(),
                        }
                    }
                }
            }
            Msg::PreviousFrame(generation, result)
                if generation == self.generation && self.frame_task.take().is_some() =>
            {
                match result {
                    Ok(Some(position)) => {
                        if self
                            .player
                            .as_ref()
                            .is_some_and(|p| p.seek(position).is_err())
                        {
                            self.frame_error = "无法定位上一帧".into();
                        } else {
                            self.position = position;
                        }
                    }
                    Ok(None) => {}
                    Err(_) => self.frame_error = "无法定位上一帧".into(),
                }
            }
            Msg::CaptureFrame(save_to_file)
                if self.kind() == Kind::Video && self.capture_task.is_none() =>
            {
                self.frame_error.clear();
                if let Some(path) = self.path.clone() {
                    let position = self
                        .player
                        .as_ref()
                        .map(|p| p.progress().0)
                        .unwrap_or(self.position);
                    self.position = position;
                    self.frame_status = if save_to_file {
                        "正在提取当前帧…".into()
                    } else {
                        "正在复制当前帧…".into()
                    };
                    let generation = self.generation;
                    self.capture_task = Some(c.spawn_background(move |cancel| {
                        Msg::FrameCaptured(
                            generation,
                            save_to_file,
                            platform::media::capture_frame(&path, position, || {
                                cancel.is_cancelled()
                            }),
                        )
                    }));
                }
            }
            Msg::FrameCaptured(generation, save_to_file, result)
                if generation == self.generation =>
            {
                self.capture_task = None;
                match result {
                    Ok(frame) => {
                        if save_to_file {
                            self.frame_status.clear();
                            let default_name = self
                                .path
                                .as_deref()
                                .map(|p| core::frame_filename(p, frame.timestamp_secs))
                                .unwrap_or_else(|| "frame.png".into());
                            let default_dir =
                                self.path.as_deref().and_then(|p| p.parent());
                            match quickpeek::image_decode::encode_png(
                                &frame.rgba,
                                frame.width,
                                frame.height,
                            ) {
                                Ok(png) => match platform::clipboard::save_png_dialog(
                                    default_dir,
                                    &default_name,
                                ) {
                                    Ok(Some(dest)) => match core::save_png_atomically(
                                        &dest,
                                        self.path.as_deref(),
                                        &png,
                                    ) {
                                        Ok(()) => {
                                            self.frame_status_seq += 1;
                                            let seq = self.frame_status_seq;
                                            self.frame_status = format!(
                                                "已保存当前帧 ({}×{})",
                                                frame.width, frame.height
                                            );
                                            c.spawn_background(move |_| {
                                                std::thread::sleep(
                                                    std::time::Duration::from_millis(2500),
                                                );
                                                Msg::ClearFrameStatus(seq)
                                            });
                                        }
                                        Err(e) => {
                                            self.frame_error = e;
                                        }
                                    },
                                    Ok(None) => {}
                                    Err(e) => self.frame_error = e,
                                },
                                Err(e) => self.frame_error = format!("编码 PNG 失败：{e}"),
                            }
                        } else {
                            match platform::clipboard::copy_rgba_image(
                                &frame.rgba,
                                frame.width,
                                frame.height,
                            ) {
                                Ok(()) => {
                                    self.frame_status_seq += 1;
                                    let seq = self.frame_status_seq;
                                    self.frame_status = format!(
                                        "已复制当前帧 ({}×{})",
                                        frame.width, frame.height
                                    );
                                    c.spawn_background(move |_| {
                                        std::thread::sleep(std::time::Duration::from_millis(
                                            2500,
                                        ));
                                        Msg::ClearFrameStatus(seq)
                                    });
                                }
                                Err(e) => {
                                    self.frame_status.clear();
                                    self.frame_error = format!("复制当前帧失败：{e}");
                                }
                            }
                        }
                    }
                    Err(e) => {
                        self.frame_status.clear();
                        self.frame_error = format!("捕获当前帧失败：{e}");
                    }
                }
            }
            Msg::ClearFrameStatus(seq) if seq == self.frame_status_seq => {
                self.frame_status.clear();
            }
            Msg::MediaEvent => {
                if let Some(p) = &mut self.player {
                    if let Err(error) = p.refresh_state() {
                        self.error = error;
                    }
                    (self.position, self.duration) = p.progress();
                }
            }
            Msg::Seek(value) => {
                self.frame_error.clear();
                self.frame_status.clear();
                if let Some(task) = self.frame_task.take() {
                    task.cancel();
                }
                self.position = value;
                if let Some(p) = &self.player
                    && let Err(e) = p.seek(value)
                {
                    self.error = e
                }
            }
            Msg::Volume(value) => {
                self.volume = value;
                self.muted = false;
                if let Some(p) = &self.player {
                    p.volume(value)
                }
            }
            Msg::Tick(generation) if generation == self.generation => {
                let is_video = self.kind() == Kind::Video;
                let bottom_reserve = self.media_bottom_reserve();
                if let Some(p) = &mut self.player {
                    if let Err(error) = p.refresh_state() {
                        self.error = error;
                    }
                    p.resize(self.info, bottom_reserve);
                    (self.position, self.duration) = p.progress();
                    let interval_ms = if is_video && !p.paused { 100 } else { 250 };
                    c.spawn_background(move |cancel| {
                        if !cancel.is_cancelled() {
                            std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                        }
                        Msg::Tick(generation)
                    });
                }
            }
            _ => {}
        }
        if !self.error.is_empty() {
            self.player = None;
            platform::pdf_active(false);
        }
        platform::paged_text_active(
            !self.raw
                && self
                    .document
                    .as_ref()
                    .is_some_and(|doc| !doc.lines.is_empty()),
        );
    }
    fn view(&self, _: &Self::Input, c: &mut ViewContext<Self>) -> View {
        c.window_title("");
        c.window_visuals(
            WindowVisuals::new()
                .backdrop(WindowBackdrop::Mica)
                .client_size(1040.0, 760.0)
                .constraints(WindowConstraints {
                    min_width: 760.0.into(),
                    min_height: 520.0.into(),
                    ..Default::default()
                }),
        );
        c.on_color_scheme(c.callback(Msg::Theme));
        let ink = if self.dark {
            Color::rgb(234, 238, 247)
        } else {
            Color::rgb(20, 34, 62)
        };
        let muted = if self.dark {
            Color::rgb(159, 174, 200)
        } else {
            Color::rgb(118, 133, 159)
        };
        let surface = if self.dark {
            Color::argb(210, 30, 36, 48)
        } else {
            Color::argb(210, 248, 250, 255)
        };
        let filename = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pin = Button::new()
            .style(ButtonStyle::Subtle)
            .width(caption::BUTTON_WIDTH as f64)
            .height(caption::HEIGHT as f64)
            .element_ref(&self.initial_focus)
            .automation_name(if self.pinned {
                "取消置顶"
            } else {
                "固定置顶"
            })
            .on_click(c.message(Msg::Pin))
            .content(
                Viewbox::new()
                    .width(14.0)
                    .height(14.0)
                    .slot(ViewboxSlot::Child, SymbolIcon::new().symbol(Symbol::Pin)),
            );
        let pin = Border::new()
            .background(if self.pinned {
                Color::rgb(186, 213, 255)
            } else {
                Color::argb(0, 0, 0, 0)
            })
            .content(pin);
        let mut actions = Vec::new();
        let mut caption_inset = 200.0;
        if self.kind() == Kind::Json {
            actions.push(
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .width(76.0)
                    .height(caption::HEIGHT as f64)
                    .automation_name("格式化 JSON")
                    .on_click(c.message(Msg::FormatJson))
                    .content(TextBlock::new().text("格式化").font_size(12.0)),
            );
            caption_inset += 76.0;
        }
        if matches!(
            self.kind(),
            Kind::Html | Kind::Markdown | Kind::Csv | Kind::Json
        ) {
            let source = Button::new()
                .style(ButtonStyle::Subtle)
                .width(caption::BUTTON_WIDTH as f64)
                .height(caption::HEIGHT as f64)
                .automation_name("切换源码与预览 (Ctrl+R)")
                .on_click(c.message(Msg::Raw))
                .content(TextBlock::new().text("</>").font_size(13.0));
            actions.push(source);
            caption_inset += caption::BUTTON_WIDTH as f64;
        }
        actions.push(pin);
        let titlebar = Grid::new().height(caption::HEIGHT as f64).children((
            // RightHeader selects WinUI's 48-DIP template; shift its center onto
            // the 32-DIP native caption while compensating for its reserved inset.
            TitleBar::new()
                .height(48.0)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(
                    0.0,
                    -8.0,
                    -platform::caption::right_compensation(),
                    0.0,
                ))
                .slot(TitleBarSlot::RightHeader, row(actions, 0.0)),
            Image::new()
                .source_data(EncodedImage::new(Arc::<[u8]>::from(
                    include_bytes!("../assets/QuickPeek.ico").as_slice(),
                )))
                .width(caption::ICON_SIZE as f64)
                .height(caption::ICON_SIZE as f64)
                .margin(Thickness::xy(caption::ICON_LEFT as f64, 0.0))
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Center)
                .automation_name("QuickPeek"),
            TextBlock::new()
                .text(filename)
                .foreground(ink)
                .font_size(caption::TEXT_SIZE as f64)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .margin(Thickness::new(
                    caption::TEXT_LEFT as f64,
                    0.0,
                    caption_inset,
                    0.0,
                ))
                .vertical_alignment(VerticalAlignment::Center),
        ));
        let content = self.content(c, ink, muted);
        let mut panes = vec![KeyedView::new(
            format!("preview-{}", self.generation),
            content,
        )];
        if self.info {
            panes.push(KeyedView::new(
                "inspector",
                self.inspector(ink, muted, surface),
            ));
        }
        let workspace = Grid::new().grid_row(1).keyed_children(panes);
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((titlebar, workspace))
    }
}

fn button_colors(color: Color) -> ResourceOverrides {
    ResourceOverrides::new()
        .set("ButtonPadding", Thickness::uniform(6.0))
        .set("SubtleButtonPadding", Thickness::uniform(6.0))
        .set("ButtonForeground", color)
        .set("ButtonForegroundPointerOver", color)
        .set("ButtonForegroundPressed", color)
        .set("SubtleButtonForeground", color)
        .set("SubtleButtonForegroundPointerOver", color)
        .set("SubtleButtonForegroundPressed", color)
}

fn row(views: Vec<View>, spacing: f64) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(spacing)
        .keyed_children(
            views
                .into_iter()
                .enumerate()
                .map(|(i, v)| KeyedView::new(i, v)),
        )
}
fn column(views: Vec<View>, spacing: f64) -> View {
    StackPanel::new().spacing(spacing).keyed_children(
        views
            .into_iter()
            .enumerate()
            .map(|(i, v)| KeyedView::new(i, v)),
    )
}

impl Preview {
    fn inspector(&self, ink: Color, muted: Color, surface: Color) -> View {
        let path = self
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let size = self
            .document
            .as_ref()
            .map(|d| core::size(d.bytes))
            .unwrap_or_default();
        Border::new()
            .width(245.0)
            .padding(18.0)
            .corner_radius(12.0)
            .background(surface)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Top)
            .margin(8.0)
            .content(column(
                vec![
                    TextBlock::new()
                        .text(self.kind().label())
                        .foreground(ink)
                        .font_size(16.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .into(),
                    TextBlock::new().text(size).foreground(muted).into(),
                    TextBlock::new()
                        .text(path)
                        .foreground(muted)
                        .font_size(12.0)
                        .text_wrapping(TextWrapping::Wrap)
                        .is_text_selection_enabled(true)
                        .into(),
                ],
                10.0,
            ))
    }
    fn navigate_reader(&mut self) -> Result<(), String> {
        if self.reader_navigated {
            return Ok(());
        }
        let Some(doc) = self.document.as_ref() else {
            return Ok(());
        };
        let Some(preview) = doc.preview.as_ref() else {
            return Ok(());
        };
        let reader = self.reader.borrow();
        let Some(webview) = reader.as_ref() else {
            return Ok(());
        };
        if let Some(archive) = self.path.as_ref().filter(|_| doc.kind == Kind::Archive) {
            let origin = url::Url::from_file_path(&preview.0).map_err(|_| "预览路径无效")?;
            let archive = archive.clone();
            let registration = webview
                .on_web_message_received(move |msg| {
                    if url::Url::parse(&msg.source()).ok().as_ref() != Some(&origin) {
                        return;
                    }
                    if let Ok(name) = msg.try_web_message_as_string()
                        && let Ok(exe) = std::env::current_exe()
                    {
                        let _ = std::process::Command::new(exe)
                            .arg("--archive-member")
                            .arg(&archive)
                            .arg(name)
                            .spawn();
                    }
                })
                .map_err(|e| e.to_string())?;
            *self.member_listener.borrow_mut() = Some(registration);
        }
        platform::pdf::open(webview, &preview.0)?;

        self.reader_navigated = true;
        Ok(())
    }
    fn content(&self, c: &ViewContext<Self>, ink: Color, muted: Color) -> View {
        if !self.error.is_empty() {
            return self.center(&self.error, ink);
        }
        if (self.loading && self.reader_expected)
            || self.document.as_ref().is_some_and(|d| d.preview.is_some())
        {
            let reader = self.reader.clone();
            let generation = self.generation;
            return windows_webview::webview_result(c.callback(
                move |result: Result<windows_webview::WebView, IntegrationError>| {
                    let result = result
                        .map(|view| *reader.borrow_mut() = Some(view))
                        .map_err(|e| format!("阅读器初始化失败：{e:?}"));
                    Msg::ReaderReady(generation, result)
                },
            ));
        }
        if self.loading {
            return self.center("正在加载…", muted);
        }
        let Some(doc) = &self.document else {
            return Border::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .content(self.button("打开文件…", Msg::Open, c));
        };
        match doc.kind {
            Kind::Folder => {
                let mut entries = Vec::new();
                let mut navigation = Vec::new();
                if let Some(parent) = self.path.as_deref().and_then(|p| p.parent()) {
                    navigation.push(
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .on_click(c.message(Msg::Browse(parent.into())))
                            .content("↑  上一级"),
                    );
                }
                if self.pages > 1 {
                    if self.page > 0 {
                        navigation.push(self.button("上一页", Msg::Page(-1), c));
                    }
                    navigation.push(
                        TextBlock::new()
                            .text(format!("{} / {}", self.page + 1, self.pages))
                            .into(),
                    );
                    if self.page + 1 < self.pages {
                        navigation.push(self.button("下一页", Msg::Page(1), c));
                    }
                }
                let folder = self
                    .path
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy())
                    .unwrap_or("文件夹".into());
                let heading = Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .margin(Thickness::xy(4.0, 12.0))
                    .children((
                        TextBlock::new()
                            .text(folder.as_ref())
                            .font_size(22.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(ink)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                        Border::new().grid_column(1).content(row(navigation, 8.0)),
                    ));
                entries.push(heading);
                let mut files = Vec::new();
                let columns = |name: View, kind: String, size: String| {
                    Grid::new()
                        .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                        .children((
                            name,
                            TextBlock::new()
                                .grid_column(1)
                                .width(110.0)
                                .foreground(muted)
                                .font_size(13.0)
                                .text(kind)
                                .text_trimming(TextTrimming::CharacterEllipsis)
                                .vertical_alignment(VerticalAlignment::Center),
                            Border::new()
                                .grid_column(2)
                                .width(92.0)
                                .vertical_alignment(VerticalAlignment::Center)
                                .content(
                                    TextBlock::new()
                                        .foreground(muted)
                                        .font_size(13.0)
                                        .text(size)
                                        .horizontal_alignment(HorizontalAlignment::Right),
                                ),
                        ))
                };
                files.push(
                    Border::new()
                        .padding(Thickness::xy(12.0, 10.0))
                        .content(columns(
                            TextBlock::new()
                                .foreground(muted)
                                .font_size(13.0)
                                .text(format!("名称   ·   {} 项", doc.children.len()))
                                .into(),
                            "类型".into(),
                            "大小".into(),
                        )),
                );
                if doc.children.is_empty() {
                    files.push(
                        TextBlock::new()
                            .text("此文件夹为空")
                            .margin(32.0)
                            .horizontal_alignment(HorizontalAlignment::Center)
                            .foreground(muted)
                            .into(),
                    );
                }
                for entry in doc
                    .children
                    .iter()
                    .skip(self.page * core::PAGE_LINES)
                    .take(core::PAGE_LINES)
                {
                    let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                    let kind = if entry.directory {
                        "文件夹".into()
                    } else {
                        entry
                            .path
                            .extension()
                            .and_then(|s| s.to_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_uppercase)
                            .unwrap_or_else(|| "文件".into())
                    };
                    let icon = if entry.directory {
                        Symbol::Folder
                    } else {
                        Symbol::Document
                    };
                    let label = Grid::new()
                        .columns([GridLength::Auto, GridLength::STAR])
                        .children((
                            Viewbox::new()
                                .width(17.0)
                                .height(17.0)
                                .slot(ViewboxSlot::Child, SymbolIcon::new().symbol(icon)),
                            TextBlock::new()
                                .grid_column(1)
                                .margin(Thickness::xy(12.0, 0.0))
                                .text(name.as_ref())
                                .foreground(ink)
                                .text_trimming(TextTrimming::CharacterEllipsis),
                        ));
                    files.push(
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .height(44.0)
                            .horizontal_content_alignment(HorizontalAlignment::Stretch)
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .automation_name(name.as_ref())
                            .on_click(c.message(if entry.directory {
                                Msg::Browse(entry.path.clone())
                            } else {
                                Msg::PreviewChild(entry.path.clone())
                            }))
                            .content(columns(
                                label,
                                kind,
                                entry.bytes.map(core::size).unwrap_or_else(|| "—".into()),
                            )),
                    );
                }
                let surface = if self.dark {
                    Color::argb(155, 49, 54, 63)
                } else {
                    Color::argb(190, 255, 255, 255)
                };
                entries.push(
                    Border::new()
                        .background(surface)
                        .corner_radius(10.0)
                        .padding(6.0)
                        .content(column(files, 1.0)),
                );
                ScrollViewer::new()
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(
                        Border::new()
                            .padding(Thickness::xy(28.0, 12.0))
                            .content(column(entries, 4.0)),
                    )
            }
            Kind::Pdf => {
                let path = self.path.as_ref().unwrap().clone();
                let generation = self.generation;
                windows_webview::webview_result(c.callback(move |result: Result<windows_webview::WebView, IntegrationError>| {
                    let result = result.map_err(|error| format!("PDF 阅读器初始化失败，请检查 Microsoft Edge WebView2 Runtime：{error:?}"))
                        .and_then(|webview| platform::pdf::open(&webview, &path));
                    Msg::PdfReady(generation, result)
                }))
            }
            Kind::Image => {
                let Some((orig_bytes, orig_width, orig_height)) = &doc.image else {
                    return self.center("图片无法解码", ink);
                };
                let (bytes, eff_rot) = if self.image_rotation != Rotation::Deg0
                    && let Some((rot_bytes, _, _)) = &self.rotated_image
                {
                    (rot_bytes.clone(), self.image_rotation)
                } else {
                    (orig_bytes.clone(), Rotation::Deg0)
                };
                let available_width = platform::content_width(self.info);
                let available_height = platform::content_height();
                let dpi_scale = platform::window_dpi_scale();
                let geom = image_decode::compute_image_geometry(
                    (*orig_width, *orig_height),
                    eff_rot,
                    (available_width, available_height),
                    dpi_scale,
                    self.image_scale_mode,
                    false,
                );
                let image = Image::new()
                    .source_data(EncodedImage::new(bytes))
                    .stretch(Stretch::Uniform)
                    .automation_name(format!("图片 · {:.0}%", geom.physical_percent))
                    .on_failed(c.message(Msg::Error(
                        "图片无法解码，文件可能损坏或当前系统不支持此格式".into(),
                    )));
                let viewer = ScrollViewer::new()
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(image.width(geom.logical_w).height(geom.logical_h));

                let white = Color::rgb(235, 238, 245);
                let accent_text = Color::rgb(144, 205, 244);
                let icon_btn = |symbol, label: &str, tip: &str, msg| {
                    Button::new()
                        .style(ButtonStyle::Subtle)
                        .width(36.0)
                        .height(32.0)
                        .resource_overrides(button_colors(white))
                        .automation_name(label)
                        .on_click(c.message(msg))
                        .content(SymbolIcon::new().symbol(symbol))
                        .tooltip(tip)
                };
                let text_btn = |text: &str, label: &str, tip: &str, active: bool, msg| {
                    Border::new()
                        .corner_radius(6.0)
                        .background(if active {
                            Color::rgb(43, 108, 176)
                        } else {
                            Color::argb(0, 0, 0, 0)
                        })
                        .content(
                            Button::new()
                                .style(ButtonStyle::Subtle)
                                .height(32.0)
                                .resource_overrides(button_colors(white))
                                .automation_name(label)
                                .on_click(c.message(msg))
                                .content(text)
                                .tooltip(tip),
                        )
                };
                let mut bar_items: Vec<View> = vec![
                    icon_btn(Symbol::Copy, "复制图片", "复制图片 (Ctrl+C)", Msg::CopyImage),
                    icon_btn(
                        Symbol::Undo,
                        "向左旋转",
                        "向左旋转 90° (L)",
                        Msg::RotateImage(false),
                    ),
                    icon_btn(
                        Symbol::Redo,
                        "向右旋转",
                        "向右旋转 90° (R)",
                        Msg::RotateImage(true),
                    ),
                    text_btn(
                        "100%",
                        "实际大小 100%",
                        "实际大小 100% (1)",
                        self.image_scale_mode == ImageScaleMode::ActualPixels,
                        Msg::ImageActual,
                    ),
                    text_btn(
                        "适应",
                        "适应窗口",
                        "适应窗口 (0)",
                        self.image_scale_mode == ImageScaleMode::Fit,
                        Msg::ImageFit,
                    ),
                    TextBlock::new()
                        .margin(Thickness::xy(6.0, 0.0))
                        .text(format!("{:.0}%", geom.physical_percent))
                        .foreground(Color::rgb(184, 194, 209))
                        .font_size(12.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .into(),
                ];
                if !self.image_status.is_empty() {
                    bar_items.push(
                        TextBlock::new()
                            .margin(Thickness::xy(4.0, 0.0))
                            .text(&self.image_status)
                            .foreground(accent_text)
                            .font_size(12.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .into(),
                    );
                }
                let pill = Border::new()
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness::xy(16.0, 14.0))
                    .padding(Thickness::xy(8.0, 4.0))
                    .corner_radius(10.0)
                    .background(Color::argb(220, 28, 32, 40))
                    .content(row(bar_items, 2.0));
                Grid::new().children((viewer, pill))
            }
            Kind::Video | Kind::Audio => {
                let playing = self.player.as_ref().is_some_and(|p| !p.paused);
                let white = Color::rgb(235, 238, 245);
                let icon = |symbol, label: &str, tip: &str, msg| {
                    Button::new()
                        .style(ButtonStyle::Subtle)
                        .min_width(48.0)
                        .height(40.0)
                        .resource_overrides(button_colors(white))
                        .automation_name(label)
                        .on_click(c.message(msg))
                        .content(SymbolIcon::new().symbol(symbol))
                        .tooltip(tip)
                };
                let video = doc.kind == Kind::Video;
                let mut playback = vec![icon(
                    if playing { Symbol::Pause } else { Symbol::Play },
                    if playing { "暂停" } else { "播放" },
                    if playing { "暂停" } else { "播放" },
                    Msg::Play,
                )];
                if video {
                    let can_step = self.duration > 0.0
                        && self.frame_task.is_none()
                        && self.player.as_ref().is_some_and(Player::can_step);
                    for (symbol, label, tip, forward) in [
                        (Symbol::Previous, "上一帧", "上一帧 (,)", false),
                        (Symbol::Next, "下一帧", "下一帧 (.)", true),
                    ] {
                        playback.push(
                            Button::new()
                                .style(ButtonStyle::Subtle)
                                .min_width(48.0)
                                .height(40.0)
                                .resource_overrides(button_colors(white))
                                .automation_name(label)
                                .is_enabled(can_step)
                                .on_click(c.message(Msg::StepFrame(forward)))
                                .content(SymbolIcon::new().symbol(symbol))
                                .tooltip(tip),
                        );
                    }
                }
                let time_text = if video {
                    let force_hours = self.duration >= 3600.0 || self.position >= 3600.0;
                    format!(
                        "{} / {}",
                        core::format_time_ms(self.position, force_hours),
                        core::format_time_ms(self.duration, force_hours)
                    )
                } else {
                    format!(
                        "{} / {}",
                        core::format_time(self.position),
                        core::format_time(self.duration)
                    )
                };
                let compact =
                    platform::content_width(self.info) < if video { 900.0 } else { 580.0 };
                let mut right_controls: Vec<View> = vec![
                    icon(
                        if self.muted || self.volume == 0.0 {
                            Symbol::Mute
                        } else {
                            Symbol::Volume
                        },
                        if self.muted { "取消静音" } else { "静音" },
                        if self.muted { "取消静音" } else { "静音" },
                        Msg::Mute,
                    ),
                    Slider::new()
                        .width(72.0)
                        .minimum(0.0)
                        .maximum(1.0)
                        .value(if self.muted { 0.0 } else { self.volume })
                        .automation_name("音量")
                        .on_value_changed(c.callback(Msg::Volume))
                        .into(),
                    Button::new()
                        .style(ButtonStyle::Subtle)
                        .min_width(64.0)
                        .resource_overrides(button_colors(white))
                        .automation_name("播放速度")
                        .on_click(c.message(Msg::Rate))
                        .content(format!("{:.1}×", self.rate)),
                ];
                if video {
                    let can_capture = self.capture_task.is_none() && self.player.is_some();
                    right_controls.push(
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .min_width(48.0)
                            .height(40.0)
                            .resource_overrides(button_colors(white))
                            .automation_name("复制当前帧")
                            .is_enabled(can_capture)
                            .on_click(c.message(Msg::CaptureFrame(false)))
                            .content(SymbolIcon::new().symbol(Symbol::Copy))
                            .tooltip("复制当前帧 (Ctrl+C)"),
                    );
                    right_controls.push(
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .min_width(48.0)
                            .height(40.0)
                            .resource_overrides(button_colors(white))
                            .automation_name("保存当前帧")
                            .is_enabled(can_capture)
                            .on_click(c.message(Msg::CaptureFrame(true)))
                            .content(SymbolIcon::new().symbol(Symbol::Save))
                            .tooltip("保存当前帧为 PNG (Ctrl+S)"),
                    );
                }
                right_controls.push(icon(
                    Symbol::FullScreen,
                    "最大化或还原",
                    "最大化或还原",
                    Msg::Maximize,
                ));
                let controls = Grid::new()
                    .rows(if compact {
                        vec![GridLength::Auto, GridLength::Auto]
                    } else {
                        vec![GridLength::Auto]
                    })
                    .columns([
                        GridLength::Auto,
                        GridLength::Auto,
                        GridLength::STAR,
                        GridLength::Auto,
                    ])
                    .children((
                        row(playback, 4.0),
                        TextBlock::new()
                            .grid_column(1)
                            .margin(Thickness::xy(10.0, 0.0))
                            .text(time_text)
                            .foreground(white)
                            .font_size(12.0)
                            .vertical_alignment(VerticalAlignment::Center),
                        Slider::new()
                            .grid_column(2)
                            .margin(Thickness::xy(8.0, 0.0))
                            .minimum(0.0)
                            .maximum(self.duration.max(1.0))
                            .value(self.position)
                            .automation_name("播放进度")
                            .on_value_changed(c.callback(Msg::Seek)),
                        Grid::new()
                            .grid_row(if compact { 1 } else { 0 })
                            .grid_column(if compact { 0 } else { 3 })
                            .grid_column_span(if compact { 4 } else { 1 })
                            .children((row(right_controls, 4.0),)),
                    ));
                let feedback = if !self.frame_error.is_empty() {
                    Some((&self.frame_error, Color::rgb(254, 178, 178)))
                } else if !self.frame_status.is_empty() {
                    Some((&self.frame_status, Color::rgb(144, 205, 244)))
                } else {
                    None
                };
                Border::new().background(Color::rgb(12, 13, 16)).content(
                    Border::new()
                        .vertical_alignment(VerticalAlignment::Bottom)
                        .margin(Thickness::xy(24.0, 18.0))
                        .padding(Thickness::xy(12.0, 8.0))
                        .corner_radius(12.0)
                        .background(Color::rgb(36, 38, 44))
                        .content(if let Some((text, color)) = feedback {
                            StackPanel::new().children((
                                controls,
                                TextBlock::new()
                                    .margin(Thickness::new(4.0, 4.0, 0.0, 0.0))
                                    .text(text)
                                    .font_size(12.0)
                                    .foreground(color),
                            ))
                        } else {
                            controls
                        }),
                )
            }
            Kind::Unknown => self.center("暂不支持此文件类型 · 按 Enter 使用默认应用打开", muted),
            _ => self.text_content(doc, c, ink, muted),
        }
    }
    fn center(&self, text: &str, color: Color) -> View {
        TextBlock::new()
            .text(text)
            .font_size(16.0)
            .foreground(color)
            .text_wrapping(TextWrapping::Wrap)
            .max_width(650.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    }
    fn text_content(
        &self,
        doc: &Document,
        c: &ViewContext<Self>,
        ink: Color,
        muted: Color,
    ) -> View {
        let mut blocks = Vec::new();
        if !doc.notice.is_empty() {
            blocks.push(
                TextBlock::new()
                    .text(&doc.notice)
                    .foreground(muted)
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
        }
        let query = self.query.to_lowercase();
        if doc.kind == Kind::Markdown {
            blocks.extend(markdown(&doc.text, self.zoom, ink, self.path.as_deref()));
        } else if doc.lines.is_empty() || self.raw {
            let text = doc
                .text
                .lines()
                .filter(|line| query.is_empty() || line.to_lowercase().contains(&query))
                .collect::<Vec<_>>()
                .join("\n");
            blocks.push(
                TextBlock::new()
                    .text(text)
                    .font_size(15.0 * self.zoom)
                    .foreground(ink)
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
        } else {
            let start = self.page * core::PAGE_LINES;
            for (i, line) in doc
                .text
                .lines()
                .enumerate()
                .filter(|(_, l)| query.is_empty() || l.to_lowercase().contains(&query))
                .skip(start)
                .take(core::PAGE_LINES)
            {
                if !doc.lines.is_empty() && i < doc.lines.len() {
                    let mut tokens = vec![
                        TextBlock::new()
                            .text(format!("{:>4}  ", i + 1))
                            .foreground(muted)
                            .font_size(13.0 * self.zoom)
                            .width(50.0 * self.zoom)
                            .into(),
                    ];
                    tokens.extend(doc.lines[i].iter().map(|s| {
                        let color = if self.dark {
                            Color::rgb(
                                s.color[0].saturating_add(90),
                                s.color[1].saturating_add(90),
                                s.color[2].saturating_add(90),
                            )
                        } else {
                            Color::rgb(s.color[0], s.color[1], s.color[2])
                        };
                        TextBlock::new()
                            .text(s.text.replace(' ', "\u{a0}"))
                            .foreground(color)
                            .font_size(14.0 * self.zoom)
                            .is_text_selection_enabled(true)
                            .into()
                    }));
                    blocks.push(row(tokens, 0.0));
                } else {
                    let shown = if line.len() > 16_000 {
                        format!(
                            "{} … [长行已截断]",
                            line.chars().take(4000).collect::<String>()
                        )
                    } else if line.is_empty() {
                        " ".into()
                    } else {
                        line.into()
                    };
                    blocks.push(
                        TextBlock::new()
                            .text(shown)
                            .font_size(15.0 * self.zoom)
                            .foreground(ink)
                            .is_text_selection_enabled(true)
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                    );
                }
            }
        }
        let search = TextBox::new()
            .element_ref(&self.search_ref)
            .automation_name("在文档中搜索")
            .placeholder_text("在文档中搜索…")
            .text(&self.query)
            .on_text_changed(c.callback(Msg::Search));
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                if self.search_open {
                    Border::new()
                        .margin(Thickness::new(8.0, 0.0, 8.0, 12.0))
                        .content(search)
                } else {
                    Border::new().height(0.0).content(TextBlock::new().text(""))
                },
                ScrollViewer::new()
                    .grid_row(1)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .content(
                        Border::new()
                            .padding(24.0)
                            .corner_radius(8.0)
                            .background(if self.dark {
                                Color::rgb(28, 32, 41)
                            } else {
                                Color::rgb(255, 255, 255)
                            })
                            .content(column(
                                blocks,
                                if doc.kind == Kind::Markdown && !self.raw {
                                    14.0
                                } else {
                                    3.0
                                },
                            )),
                    ),
            ))
    }
}

fn markdown(text: &str, zoom: f64, ink: Color, path: Option<&std::path::Path>) -> Vec<View> {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let mut blocks = Vec::new();
    let mut inlines = Vec::new();
    let mut heading = 0u8;
    let mut bold = false;
    let mut italic = false;
    let mut code = false;
    let mut link: Option<(String, String)> = None;
    let mut image: Option<(String, String)> = None;
    let flush =
        |blocks: &mut Vec<View>, inlines: &mut Vec<RichTextInline>, heading: u8, code: bool| {
            if inlines.is_empty() {
                return;
            }
            if heading > 0 {
                let text = inlines
                    .iter()
                    .filter_map(|r| {
                        if let RichTextInline::Run(r) = r {
                            Some(r.text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<String>();
                blocks.push(
                    TextBlock::new()
                        .text(text)
                        .font_size(
                            (if heading == 1 {
                                30.0
                            } else if heading == 2 {
                                22.0
                            } else {
                                18.0
                            }) * zoom,
                        )
                        .font_weight(FontWeight::SEMI_BOLD)
                        .is_text_selection_enabled(true)
                        .foreground(ink)
                        .text_wrapping(TextWrapping::Wrap)
                        .into(),
                );
                inlines.clear();
            } else {
                let rich = RichTextBlock::new()
                    .paragraphs(RichText::new([RichTextParagraph::new(std::mem::take(
                        inlines,
                    ))]))
                    .font_size(if code { 14.0 * zoom } else { 16.0 * zoom })
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap);
                blocks.push(if code {
                    Border::new()
                        .padding(16.0)
                        .corner_radius(8.0)
                        .background(Color::argb(35, 120, 140, 170))
                        .content(rich)
                } else {
                    rich.into()
                });
            }
        };
    for event in Parser::new_ext(
        text,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
    ) {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some((dest_url.to_string(), String::new()))
            }
            Event::End(TagEnd::Link) => {
                if let Some((uri, text)) = link.take() {
                    if uri.starts_with("https://")
                        || uri.starts_with("http://")
                        || uri.starts_with("mailto:")
                    {
                        inlines.push(RichTextInline::Hyperlink(RichTextHyperlink { text, uri }));
                    } else {
                        inlines.push(RichTextInline::Run(RichTextRun::plain(text)));
                    }
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                flush(&mut blocks, &mut inlines, heading, code);
                image = Some((dest_url.to_string(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((src, alt)) = image.take() {
                    let local = path.and_then(|p| p.parent()).map(|p| p.join(&src));
                    if !src.contains(':')
                        && !src.starts_with(['/', '\\'])
                        && local.as_ref().is_some_and(|p| p.is_file())
                    {
                        if let Ok(img) = Image::new().source_file(local.unwrap()) {
                            blocks.push(
                                img.stretch(Stretch::Uniform)
                                    .max_height(400.0 * zoom)
                                    .into(),
                            );
                        }
                    } else {
                        blocks.push(
                            TextBlock::new()
                                .text(format!("▧  {alt}  ·  外部图片未加载"))
                                .foreground(ink)
                                .into(),
                        );
                    }
                }
            }
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut blocks, &mut inlines, heading, code);
                heading = level as u8;
            }
            Event::End(TagEnd::Heading(_)) => {
                flush(&mut blocks, &mut inlines, heading, code);
                heading = 0;
            }
            Event::Start(Tag::Strong) => bold = true,
            Event::End(TagEnd::Strong) => bold = false,
            Event::Start(Tag::Emphasis) => italic = true,
            Event::End(TagEnd::Emphasis) => italic = false,
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut blocks, &mut inlines, heading, code);
                code = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                flush(&mut blocks, &mut inlines, heading, code);
                code = false;
            }
            Event::Start(Tag::Item) => inlines.push(RichTextInline::Run(RichTextRun {
                text: "•  ".into(),
                is_bold: false,
                is_italic: false,
            })),
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, alt)) = &mut image {
                    alt.push_str(&t);
                } else if let Some((_, text)) = &mut link {
                    text.push_str(&t);
                } else {
                    inlines.push(RichTextInline::Run(RichTextRun {
                        text: t.to_string(),
                        is_bold: bold,
                        is_italic: italic,
                    }));
                }
            }
            Event::SoftBreak | Event::HardBreak => inlines.push(RichTextInline::LineBreak),
            Event::End(TagEnd::Paragraph)
            | Event::End(TagEnd::Item)
            | Event::End(TagEnd::TableRow) => flush(&mut blocks, &mut inlines, heading, code),
            Event::End(TagEnd::TableCell) => inlines.push(RichTextInline::Run(RichTextRun {
                text: "    │    ".into(),
                is_bold: false,
                is_italic: false,
            })),
            Event::TaskListMarker(done) => inlines.push(RichTextInline::Run(RichTextRun {
                text: if done { "☑ " } else { "☐ " }.into(),
                is_bold: false,
                is_italic: false,
            })),
            _ => {}
        }
    }
    flush(&mut blocks, &mut inlines, heading, code);
    blocks
}
