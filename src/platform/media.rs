use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Media::MediaFoundation::*,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, StructuredStorage::PROPVARIANT,
        },
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{BSTR, GUID, HSTRING, Interface, implement, w},
};

#[implement(IMFMediaEngineNotify)]
struct MediaEvents {
    stepping: Arc<AtomicBool>,
    parent_hwnd: isize,
}

impl IMFMediaEngineNotify_Impl for MediaEvents_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_FRAMESTEPCOMPLETED.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32
        {
            self.stepping.store(false, Ordering::Release);
        }
        if event == MF_MEDIA_ENGINE_EVENT_FRAMESTEPCOMPLETED.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_SEEKED.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_PAUSE.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_PLAYING.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32
        {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.parent_hwnd as *mut _)),
                    super::caption::WM_MEDIA_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        Ok(())
    }
}

struct MediaFoundation;

impl MediaFoundation {
    fn start() -> windows::core::Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(Self)
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub struct Player {
    engine: IMFMediaEngineEx,
    stepping: Arc<AtomicBool>,
    step_started: Option<Instant>,
    hwnd: HWND,
    parent: HWND,
    pub paused: bool,
    _foundation: MediaFoundation,
}
impl Player {
    pub fn open(path: &Path, parent: HWND) -> Result<Self, String> {
        let uri = url::Url::from_file_path(path).map_err(|_| "音视频路径无效".to_string())?;
        (|| -> windows::core::Result<Self> {
            let foundation = MediaFoundation::start()?;
            let stepping = Arc::new(AtomicBool::new(false));
            unsafe {
                let mut attributes = None;
                MFCreateAttributes(&mut attributes, 2)?;
                let attributes = attributes.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
                let events: IMFMediaEngineNotify = MediaEvents {
                    stepping: stepping.clone(),
                    parent_hwnd: parent.0 as isize,
                }
                .into();
                attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &events)?;
                let factory: IMFMediaEngineClassFactory =
                    CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                    12,
                    100,
                    800,
                    500,
                    Some(parent),
                    None,
                    None,
                    None,
                )?;
                let engine = match (|| -> windows::core::Result<_> {
                    attributes.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, hwnd.0 as usize as u64)?;
                    let engine = factory.CreateInstance(0, &attributes)?;
                    let result = engine.cast::<IMFMediaEngineEx>().and_then(|extended| {
                        engine.SetAutoPlay(true)?;
                        engine.SetSource(&BSTR::from(uri.as_str()))?;
                        Ok(extended)
                    });
                    if result.is_err() {
                        let _ = engine.Shutdown();
                    }
                    result
                })() {
                    Ok(engine) => engine,
                    Err(error) => {
                        let _ = DestroyWindow(hwnd);
                        return Err(error);
                    }
                };
                let result = Self {
                    engine,
                    stepping,
                    step_started: None,
                    hwnd,
                    parent,
                    paused: false,
                    _foundation: foundation,
                };
                result.resize(false, 88.0);
                Ok(result)
            }
        })()
        .map_err(|e| {
            format!("音视频无法打开，文件可能损坏或缺少系统解码器：{e}；按 Enter 使用默认应用打开")
        })
    }
    pub fn resize(&self, inspector: bool, bottom_reserve: f64) {
        unsafe {
            let mut r = RECT::default();
            if GetClientRect(self.parent, &mut r).is_err() {
                return;
            }
            let dpi = GetDpiForWindow(self.parent) as f64 / 96.0;
            let pad = 0;
            let top = (32.0 * dpi) as i32;
            let bottom = (bottom_reserve * dpi) as i32;
            let width =
                (r.right - pad * 2 - if inspector { (265.0 * dpi) as i32 } else { 0 }).max(1);
            let height = (r.bottom - top - bottom).max(1);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                pad,
                top,
                width,
                height,
                SWP_NOACTIVATE,
            );
            let destination = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let _ = self
                .engine
                .UpdateVideoStream(None, Some(&destination), None);
        }
    }
    pub fn toggle(&mut self) -> Result<(), String> {
        unsafe {
            let r = if self.paused || self.engine.IsEnded().as_bool() {
                self.engine.Play()
            } else {
                self.engine.Pause()
            };
            r.map_err(|e| e.to_string())?;
            self.paused = self.engine.IsPaused().as_bool();
            Ok(())
        }
    }
    pub fn pause_for_step(&mut self) -> Result<f64, String> {
        unsafe {
            self.engine.Pause().map_err(|error| error.to_string())?;
        }
        self.paused = true;
        Ok(self.progress().0)
    }
    pub fn next_frame(&mut self) -> Result<(), String> {
        if self.frame_step_pending() {
            return Ok(());
        }
        self.stepping.store(true, Ordering::Release);
        self.step_started = Some(Instant::now());
        if let Err(error) = unsafe { self.engine.FrameStep(true) } {
            self.stepping.store(false, Ordering::Release);
            return Err(error.to_string());
        }
        self.paused = true;
        Ok(())
    }
    fn frame_step_pending(&self) -> bool {
        self.stepping.load(Ordering::Acquire)
            && self
                .step_started
                .is_some_and(|start| start.elapsed() < Duration::from_secs(2))
    }
    pub fn can_step(&self) -> bool {
        !self.frame_step_pending() && unsafe { !self.engine.IsSeeking().as_bool() }
    }
    pub fn refresh_state(&mut self) -> Result<(), String> {
        unsafe {
            if let Ok(error) = self.engine.GetError()
                && error.GetErrorCode() != 0
            {
                return Err(
                    "音视频无法播放，文件可能损坏或缺少系统解码器。按 Enter 使用默认应用打开。"
                        .into(),
                );
            }
            if !self.frame_step_pending() {
                self.paused = self.engine.IsPaused().as_bool() || self.engine.IsEnded().as_bool();
            }
        }
        Ok(())
    }
    pub fn progress(&self) -> (f64, f64) {
        unsafe {
            let position = self.engine.GetCurrentTime();
            let duration = self.engine.GetDuration();
            (
                position.max(0.0),
                if duration.is_finite() {
                    duration.max(0.0)
                } else {
                    0.0
                },
            )
        }
    }
    pub fn seek(&self, seconds: f64) -> Result<(), String> {
        unsafe {
            self.engine
                .SetCurrentTime(seconds.max(0.0))
                .map_err(|e| e.to_string())
        }
    }
    pub fn volume(&self, value: f64) {
        unsafe {
            let _ = self.engine.SetVolume(value.clamp(0.0, 1.0));
        }
    }
    pub fn rate(&self, value: f32) -> Result<(), String> {
        unsafe {
            self.engine
                .SetPlaybackRate(value.into())
                .map_err(|e| e.to_string())
        }
    }
}

struct ComApartment(bool);

impl ComApartment {
    fn enter() -> windows::core::Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(hr.into())
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

const MAX_FRAME_BUFFER_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct CapturedFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub timestamp_secs: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PixelFormat {
    Rgb32,
    Nv12,
}

#[derive(Clone, Copy, Debug)]
struct FrameLayout {
    coded_w: u32,
    coded_h: u32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    default_stride: Option<i32>,
    rotation: quickpeek::image_decode::Rotation,
    format: PixelFormat,
}

unsafe fn read_frame_layout(media_type: &IMFMediaType) -> Result<FrameLayout, String> {
    let subtype = unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }
        .map_err(|e| format!("无法读取视频像素格式：{e}"))?;
    let format = if subtype == MFVideoFormat_RGB32 {
        PixelFormat::Rgb32
    } else if subtype == MFVideoFormat_NV12 {
        PixelFormat::Nv12
    } else {
        return Err("当前视频流像素格式暂不支持截帧".into());
    };

    let packed = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map_err(|e| format!("无法读取视频分辨率：{e}"))?;
    let coded_w = (packed >> 32) as u32;
    let coded_h = (packed & 0xFFFF_FFFF) as u32;
    if coded_w == 0
        || coded_h == 0
        || coded_w > quickpeek::image_decode::MAX_IMAGE_DIMENSION
        || coded_h > quickpeek::image_decode::MAX_IMAGE_DIMENSION
        || (coded_w as u64) * (coded_h as u64) > quickpeek::image_decode::MAX_IMAGE_PIXELS
    {
        return Err(format!("视频分辨率异常（{coded_w}×{coded_h}）"));
    }

    let default_stride = unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
        .ok()
        .map(|v| v as i32);

    let (mut crop_x, mut crop_y, mut crop_w, mut crop_h) = (0u32, 0u32, coded_w, coded_h);
    let mut area_bytes = [0u8; 16];
    let has_area = unsafe {
        media_type
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area_bytes, None)
            .is_ok()
            || media_type
                .GetBlob(&MF_MT_GEOMETRIC_APERTURE, &mut area_bytes, None)
                .is_ok()
    };
    if has_area {
        let ox = i16::from_le_bytes([area_bytes[2], area_bytes[3]]).max(0) as u32;
        let oy = i16::from_le_bytes([area_bytes[6], area_bytes[7]]).max(0) as u32;
        let aw = i32::from_le_bytes([area_bytes[8], area_bytes[9], area_bytes[10], area_bytes[11]])
            .max(0) as u32;
        let ah =
            i32::from_le_bytes([area_bytes[12], area_bytes[13], area_bytes[14], area_bytes[15]])
                .max(0) as u32;
        if aw > 0 && ah > 0 && ox.saturating_add(aw) <= coded_w && oy.saturating_add(ah) <= coded_h
        {
            crop_x = ox;
            crop_y = oy;
            crop_w = aw;
            crop_h = ah;
        }
    }

    let rotation = match unsafe { media_type.GetUINT32(&MF_MT_VIDEO_ROTATION) }.unwrap_or(0) {
        90 => quickpeek::image_decode::Rotation::Deg90,
        180 => quickpeek::image_decode::Rotation::Deg180,
        270 => quickpeek::image_decode::Rotation::Deg270,
        _ => quickpeek::image_decode::Rotation::Deg0,
    };

    Ok(FrameLayout {
        coded_w,
        coded_h,
        crop_x,
        crop_y,
        crop_w,
        crop_h,
        default_stride,
        rotation,
        format,
    })
}

fn extract_frame_rgba(
    buf: &[u8],
    scanline0_offset: usize,
    pitch: isize,
    layout: FrameLayout,
) -> Result<Vec<u8>, String> {
    if layout.coded_w == 0 || layout.coded_h == 0 || layout.crop_w == 0 || layout.crop_h == 0 {
        return Err("视频帧尺寸无效".into());
    }
    let crop_x_end = layout
        .crop_x
        .checked_add(layout.crop_w)
        .filter(|&end| end <= layout.coded_w)
        .ok_or_else(|| "视频帧裁剪宽度越界".to_string())? as usize;
    let crop_y_end = layout
        .crop_y
        .checked_add(layout.crop_h)
        .filter(|&end| end <= layout.coded_h)
        .ok_or_else(|| "视频帧裁剪高度越界".to_string())? as usize;
    if scanline0_offset >= buf.len() {
        return Err("视频帧起始偏移越界".into());
    }
    let out_len = (layout.crop_w as usize)
        .checked_mul(layout.crop_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "视频帧尺寸溢出".to_string())?;

    match layout.format {
        PixelFormat::Rgb32 => {
            if pitch == 0 {
                return Err("视频帧行步幅无效".into());
            }
            let end_col_bytes = crop_x_end
                .checked_mul(4)
                .ok_or_else(|| "视频帧宽度溢出".to_string())?;
            if pitch.unsigned_abs() < end_col_bytes {
                return Err("视频帧行步幅小于像素宽度".into());
            }
            let first_y = layout.crop_y as i128;
            let last_y = (crop_y_end - 1) as i128;
            for y in [first_y, last_y] {
                let row_off = (scanline0_offset as i128)
                    .checked_add(y.checked_mul(pitch as i128).ok_or("视频帧偏移溢出")?)
                    .ok_or("视频帧偏移溢出")?;
                if row_off < 0 {
                    return Err("视频帧负步幅起始偏移越界".into());
                }
                let row_end = usize::try_from(row_off)
                    .ok()
                    .and_then(|r| r.checked_add(end_col_bytes))
                    .ok_or("视频帧偏移溢出")?;
                if row_end > buf.len() {
                    return Err("视频帧像素缓冲区不完整".into());
                }
            }

            let mut rgba = vec![0u8; out_len];
            let crop_x_bytes = (layout.crop_x as usize) * 4;
            let row_rgba_bytes = (layout.crop_w as usize) * 4;
            for row in 0..layout.crop_h as usize {
                let src_y = layout.crop_y as isize + row as isize;
                let row_start = (scanline0_offset as isize + src_y * pitch) as usize;
                let src_slice = &buf[row_start + crop_x_bytes..row_start + end_col_bytes];
                let dst_slice = &mut rgba[row * row_rgba_bytes..(row + 1) * row_rgba_bytes];
                for (src_px, dst_px) in src_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_slice.as_chunks_mut::<4>().0.iter_mut())
                {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = 255;
                }
            }
            Ok(rgba)
        }
        PixelFormat::Nv12 => {
            if pitch <= 0 {
                return Err("NV12 视频帧不支持负步幅".into());
            }
            let abs_pitch = pitch as usize;
            let max_x = crop_x_end - 1;
            let uv_col_end = (max_x & !1)
                .checked_add(2)
                .ok_or_else(|| "NV12 色度列溢出".to_string())?;
            if abs_pitch < (layout.coded_w as usize).max(crop_x_end).max(uv_col_end) {
                return Err("NV12 视频帧行步幅不足".into());
            }
            let y_plane_bytes = (layout.coded_h as usize)
                .checked_mul(abs_pitch)
                .ok_or_else(|| "NV12 亮度平面尺寸溢出".to_string())?;
            let uv_plane_offset = scanline0_offset
                .checked_add(y_plane_bytes)
                .ok_or_else(|| "NV12 色度平面偏移溢出".to_string())?;
            let max_y = crop_y_end - 1;
            let y_last_end = scanline0_offset
                .checked_add(max_y.checked_mul(abs_pitch).ok_or("NV12 偏移溢出")?)
                .and_then(|o| o.checked_add(crop_x_end))
                .ok_or("NV12 偏移溢出")?;
            let uv_last_end = uv_plane_offset
                .checked_add((max_y / 2).checked_mul(abs_pitch).ok_or("NV12 偏移溢出")?)
                .and_then(|o| o.checked_add(uv_col_end))
                .ok_or("NV12 偏移溢出")?;
            if y_last_end > buf.len() || uv_last_end > buf.len() {
                return Err("NV12 视频帧缓冲区不完整".into());
            }

            let mut rgba = vec![0u8; out_len];
            let row_rgba_bytes = (layout.crop_w as usize) * 4;
            for row in 0..layout.crop_h as usize {
                let sy = layout.crop_y as usize + row;
                let y_row = &buf[scanline0_offset + sy * abs_pitch..];
                let uv_row = &buf[uv_plane_offset + (sy / 2) * abs_pitch..];
                let dst_row = &mut rgba[row * row_rgba_bytes..(row + 1) * row_rgba_bytes];
                for col in 0..layout.crop_w as usize {
                    let sx = layout.crop_x as usize + col;
                    let y_val = y_row[sx] as i32;
                    let uv_idx = sx & !1;
                    let u_val = uv_row[uv_idx] as i32 - 128;
                    let v_val = uv_row[uv_idx + 1] as i32 - 128;
                    let c = (y_val - 16).max(0) * 298;
                    let dx = col * 4;
                    dst_row[dx] = ((c + 409 * v_val + 128) >> 8).clamp(0, 255) as u8;
                    dst_row[dx + 1] =
                        ((c - 100 * u_val - 208 * v_val + 128) >> 8).clamp(0, 255) as u8;
                    dst_row[dx + 2] = ((c + 516 * u_val + 128) >> 8).clamp(0, 255) as u8;
                    dst_row[dx + 3] = 255;
                }
            }
            Ok(rgba)
        }
    }
}

/// Decodes the actual video frame at source resolution nearest to `position` seconds.
pub fn capture_frame(
    path: &Path,
    position: f64,
    cancelled: impl Fn() -> bool,
) -> Result<CapturedFrame, String> {
    const TICKS_PER_SECOND: f64 = 10_000_000.0;
    const TOLERANCE_TICKS: i64 = 10_000; // 1 ms
    let target = if position.is_finite() && position > 0.0 {
        (position * TICKS_PER_SECOND).round() as i64
    } else {
        0
    };
    let deadline = Instant::now() + Duration::from_secs(5);

    let _apartment = ComApartment::enter().map_err(|e| format!("COM 初始化失败：{e}"))?;
    let _foundation =
        MediaFoundation::start().map_err(|e| format!("Media Foundation 初始化失败：{e}"))?;

    unsafe {
        let mut reader_attrs = None;
        MFCreateAttributes(&mut reader_attrs, 1).map_err(|e| e.to_string())?;
        let reader_attrs = reader_attrs.ok_or_else(|| "无法创建解码属性".to_string())?;
        let _ = reader_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);

        let reader = MFCreateSourceReaderFromURL(
            &HSTRING::from(path.as_os_str()),
            Some(&reader_attrs),
        )
        .map_err(|e| format!("无法打开视频流：{e}"))?;
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .map_err(|e| e.to_string())?;
        reader
            .SetStreamSelection(video, true)
            .map_err(|e| format!("未找到视频轨：{e}"))?;

        let media_type = MFCreateMediaType().map_err(|e| e.to_string())?;
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.to_string())?;
        media_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| e.to_string())?;
        if reader.SetCurrentMediaType(video, None, &media_type).is_err() {
            media_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| e.to_string())?;
            reader
                .SetCurrentMediaType(video, None, &media_type)
                .map_err(|e| format!("当前系统解码器不支持导出此视频帧：{e}"))?;
        }

        let mut layout = read_frame_layout(
            &reader
                .GetCurrentMediaType(video)
                .map_err(|e| e.to_string())?,
        )?;

        let lookbacks: &[i64] = if target <= 0 {
            &[0]
        } else {
            &[0, 10_000_000, 50_000_000, target]
        };

        let mut best: Option<(IMFSample, i64, FrameLayout)> = None;
        for &lookback in lookbacks {
            let start = (target - lookback).max(0);
            reader
                .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start))
                .map_err(|e| format!("无法定位视频帧：{e}"))?;
            let mut candidate: Option<(IMFSample, i64, FrameLayout)> = None;
            let mut first_ts: Option<i64> = None;
            loop {
                if cancelled() {
                    return Err("已取消捕获".into());
                }
                if Instant::now() >= deadline {
                    return Err("捕获当前帧超时".into());
                }
                let mut flags = 0;
                let mut timestamp = 0;
                let mut sample = None;
                reader
                    .ReadSample(
                        video,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("读取视频帧失败：{e}"))?;
                if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                    let updated = reader
                        .GetCurrentMediaType(video)
                        .map_err(|e| format!("无法读取变更后的视频格式：{e}"))?;
                    layout = read_frame_layout(&updated)?;
                }
                if (flags & MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                    return Err("视频解码发生错误".into());
                }
                if let Some(sample) = sample {
                    if first_ts.is_none() {
                        first_ts = Some(timestamp);
                    }
                    if target == 0 {
                        candidate = Some((sample, timestamp, layout));
                        break;
                    }
                    if candidate.is_none() || timestamp <= target + TOLERANCE_TICKS {
                        candidate = Some((sample, timestamp, layout));
                    }
                    if timestamp > target + TOLERANCE_TICKS {
                        break;
                    }
                }
                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    break;
                }
            }
            if let Some((_, ts, _)) = &candidate {
                let overshot =
                    first_ts.is_some_and(|first| first > target + 50_000) && start > 0;
                if !overshot || *ts <= target + TOLERANCE_TICKS {
                    best = candidate;
                    break;
                }
                best = candidate;
            }
        }

        let (sample, timestamp, frame_layout) =
            best.ok_or_else(|| "当前位置未解码出有效视频帧".to_string())?;
        let buffer = sample
            .ConvertToContiguousBuffer()
            .map_err(|e| format!("无法访问视频帧缓冲区：{e}"))?;

        let raw_rgba = if let Ok(buf2d2) = buffer.cast::<IMF2DBuffer2>() {
            let mut scanline0 = std::ptr::null_mut();
            let mut pitch = 0i32;
            let mut buf_start = std::ptr::null_mut();
            let mut buf_len = 0u32;
            buf2d2
                .Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut scanline0,
                    &mut pitch,
                    &mut buf_start,
                    &mut buf_len,
                )
                .map_err(|e| format!("无法锁定 2D 视频帧缓冲区：{e}"))?;
            struct Unlock2D<'a>(&'a IMF2DBuffer2);
            impl Drop for Unlock2D<'_> {
                fn drop(&mut self) {
                    unsafe {
                        let _ = self.0.Unlock2D();
                    }
                }
            }
            let _guard = Unlock2D(&buf2d2);
            if buf_start.is_null()
                || scanline0.is_null()
                || buf_len == 0
                || (buf_len as usize) > MAX_FRAME_BUFFER_BYTES
            {
                return Err("视频帧缓冲区范围无效".into());
            }
            let scanline0_offset = (scanline0 as usize)
                .checked_sub(buf_start as usize)
                .filter(|&off| off < buf_len as usize)
                .ok_or_else(|| "视频帧起始地址越界".to_string())?;
            let slice = std::slice::from_raw_parts(buf_start, buf_len as usize);
            extract_frame_rgba(slice, scanline0_offset, pitch as isize, frame_layout)?
        } else if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
            let contig_len = buf2d
                .GetContiguousLength()
                .map_err(|e| format!("无法读取视频帧连续缓冲区大小：{e}"))?
                as usize;
            if contig_len == 0 || contig_len > MAX_FRAME_BUFFER_BYTES {
                return Err("视频帧连续缓冲区大小异常".into());
            }
            let mut contig = vec![0u8; contig_len];
            buf2d
                .ContiguousCopyTo(&mut contig)
                .map_err(|e| format!("复制视频帧像素失败：{e}"))?;
            let (scanline0_offset, pitch) = match frame_layout.format {
                PixelFormat::Rgb32 => {
                    let row_bytes = (frame_layout.coded_w as usize)
                        .checked_mul(4)
                        .ok_or_else(|| "视频帧步幅溢出".to_string())?;
                    if frame_layout.default_stride.is_some_and(|s| s < 0) {
                        let offset = (frame_layout.coded_h as usize - 1)
                            .checked_mul(row_bytes)
                            .ok_or_else(|| "视频帧负步幅偏移溢出".to_string())?;
                        (offset, -(row_bytes as isize))
                    } else {
                        (0usize, row_bytes as isize)
                    }
                }
                PixelFormat::Nv12 => (0usize, frame_layout.coded_w as isize),
            };
            extract_frame_rgba(&contig, scanline0_offset, pitch, frame_layout)?
        } else {
            let mut ptr = std::ptr::null_mut();
            let mut current_len = 0u32;
            buffer
                .Lock(&mut ptr, None, Some(&mut current_len))
                .map_err(|e| format!("无法锁定视频帧缓冲区：{e}"))?;
            struct Unlock<'a>(&'a IMFMediaBuffer);
            impl Drop for Unlock<'_> {
                fn drop(&mut self) {
                    unsafe {
                        let _ = self.0.Unlock();
                    }
                }
            }
            let _guard = Unlock(&buffer);
            if ptr.is_null()
                || current_len == 0
                || (current_len as usize) > MAX_FRAME_BUFFER_BYTES
            {
                return Err("视频帧像素缓冲区无效".into());
            }
            let fallback_stride = match frame_layout.format {
                PixelFormat::Rgb32 => (frame_layout.coded_w as i32)
                    .checked_mul(4)
                    .ok_or_else(|| "视频帧步幅溢出".to_string())?,
                PixelFormat::Nv12 => frame_layout.coded_w as i32,
            };
            let stride = frame_layout.default_stride.unwrap_or(fallback_stride);
            let (scanline0_offset, pitch) = if stride < 0 {
                let abs_stride = stride.unsigned_abs() as usize;
                let offset = (frame_layout.coded_h as usize - 1)
                    .checked_mul(abs_stride)
                    .ok_or_else(|| "视频帧负步幅偏移溢出".to_string())?;
                (offset, -(abs_stride as isize))
            } else {
                (0usize, stride as isize)
            };
            let slice = std::slice::from_raw_parts(ptr, current_len as usize);
            extract_frame_rgba(slice, scanline0_offset, pitch, frame_layout)?
        };

        let (rgba, width, height) = quickpeek::image_decode::rotate_rgba(
            &raw_rgba,
            frame_layout.crop_w,
            frame_layout.crop_h,
            frame_layout.rotation,
        )?;
        Ok(CapturedFrame {
            rgba,
            width,
            height,
            timestamp_secs: timestamp.max(0) as f64 / TICKS_PER_SECOND,
        })
    }
}

pub fn previous_frame(
    path: &Path,
    position: f64,
    cancelled: impl Fn() -> bool,
) -> Result<Option<f64>, String> {
    const TICKS_PER_SECOND: f64 = 10_000_000.0;
    let position = (position * TICKS_PER_SECOND).round() as i64;
    if position <= 0 {
        return Ok(None);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    (|| -> windows::core::Result<Option<f64>> {
        let _apartment = ComApartment::enter()?;
        let _foundation = MediaFoundation::start()?;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(video, true)?;
            // Request decoded frames so timestamps arrive in presentation order.
            let media_type = MFCreateMediaType()?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            if reader
                .SetCurrentMediaType(video, None, &media_type)
                .is_err()
            {
                media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_P010)?;
                reader.SetCurrentMediaType(video, None, &media_type)?;
            }

            for lookback in [10_000_000, 100_000_000, 1_000_000_000, position] {
                let start = (position - lookback).max(0);
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start))?;
                let mut current = None;
                let mut previous = None;
                loop {
                    if cancelled() {
                        return Ok(None);
                    }
                    if Instant::now() >= deadline {
                        return Err(windows::core::Error::from(E_ABORT));
                    }
                    let mut flags = 0;
                    let mut timestamp = 0;
                    let mut sample = None;
                    reader.ReadSample(
                        video,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut timestamp),
                        Some(&mut sample),
                    )?;
                    if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                        break;
                    }
                    if (flags & MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                        return Err(windows::core::Error::from(E_FAIL));
                    }
                    if sample.is_some() {
                        if timestamp > position + 1 {
                            break;
                        }
                        if current != Some(timestamp) {
                            previous = current;
                            current = Some(timestamp);
                        }
                    }
                }
                if previous.is_some() || start == 0 {
                    return Ok(previous.map(|time| time.max(0) as f64 / TICKS_PER_SECOND));
                }
            }
        }
        Ok(None)
    })()
    .map_err(|error| error.to_string())
}
impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ComApartment, FrameLayout, MediaFoundation, PixelFormat, capture_frame, extract_frame_rgba,
        read_frame_layout,
    };
    use quickpeek::image_decode::Rotation;
    use std::path::Path;
    use windows::Win32::Media::MediaFoundation::{
        MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MFCreateMediaType, MFMediaType_Video,
        MFVideoFormat_YUY2,
    };

    #[test]
    fn rejects_unsupported_dynamic_video_subtype() {
        let _apt = ComApartment::enter().unwrap();
        let _mf = MediaFoundation::start().unwrap();
        unsafe {
            let mt = MFCreateMediaType().unwrap();
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_YUY2).unwrap();
            mt.SetUINT64(&MF_MT_FRAME_SIZE, (64u64 << 32) | 64u64)
                .unwrap();
            assert!(read_frame_layout(&mt).is_err());
        }
    }

    #[test]
    fn extract_frame_rgba_validates_negative_pitch_nv12_odd_dims_and_bounds() {
        // 1. Positive pitch RGB32 with aperture crop (coded 4x3, crop 2x2 at (1,1)).
        let mut rgb_pos = vec![0u8; 4 * 3 * 4];
        // Pixel (1,1) -> BGRX (10, 20, 30, 0) => RGBA (30, 20, 10, 255)
        let idx = (4 + 1) * 4;
        rgb_pos[idx..idx + 4].copy_from_slice(&[10, 20, 30, 0]);
        let layout_pos = FrameLayout {
            coded_w: 4,
            coded_h: 3,
            crop_x: 1,
            crop_y: 1,
            crop_w: 2,
            crop_h: 2,
            default_stride: Some(16),
            rotation: Rotation::Deg0,
            format: PixelFormat::Rgb32,
        };
        let out = extract_frame_rgba(&rgb_pos, 0, 16, layout_pos).unwrap();
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(&out[0..4], &[30, 20, 10, 255]);

        // 2. Negative pitch (bottom-up) RGB32: 2x2 image, row 0 stored at offset 8, row 1 at offset 0.
        let rgb_neg = vec![
            1, 2, 3, 0, 4, 5, 6, 0, // bottom row (y=1)
            7, 8, 9, 0, 10, 11, 12, 0, // top row (y=0)
        ];
        let layout_neg = FrameLayout {
            coded_w: 2,
            coded_h: 2,
            crop_x: 0,
            crop_y: 0,
            crop_w: 2,
            crop_h: 2,
            default_stride: Some(-8),
            rotation: Rotation::Deg0,
            format: PixelFormat::Rgb32,
        };
        let out_neg = extract_frame_rgba(&rgb_neg, 8, -8, layout_neg).unwrap();
        assert_eq!(&out_neg[0..4], &[9, 8, 7, 255]);
        assert_eq!(&out_neg[8..12], &[3, 2, 1, 255]);
        // Negative pitch underflow must be rejected cleanly.
        assert!(extract_frame_rgba(&rgb_neg, 4, -8, layout_neg).is_err());
        // Undersized RGB32 buffer must be rejected.
        assert!(extract_frame_rgba(&rgb_neg[..12], 8, -8, layout_neg).is_err());

        // 3. NV12 odd dimensions (5x3): tight odd pitch=5 must be rejected (UV pair at col 4 needs 6 bytes).
        let layout_nv12_odd = FrameLayout {
            coded_w: 5,
            coded_h: 3,
            crop_x: 0,
            crop_y: 0,
            crop_w: 5,
            crop_h: 3,
            default_stride: Some(5),
            rotation: Rotation::Deg0,
            format: PixelFormat::Nv12,
        };
        let tight_nv12 = vec![128u8; 5 * 5];
        assert!(extract_frame_rgba(&tight_nv12, 0, 5, layout_nv12_odd).is_err());
        // Negative pitch for NV12 must be rejected.
        assert!(extract_frame_rgba(&tight_nv12, 10, -6, layout_nv12_odd).is_err());
        // Aligned pitch=6 with truncated UV plane (only 1 UV row instead of div_ceil(3,2)=2) must be rejected.
        let truncated_uv = vec![128u8; 6 * 3 + 6];
        assert!(extract_frame_rgba(&truncated_uv, 0, 6, layout_nv12_odd).is_err());
        // Aligned pitch=6 with full 2 UV rows succeeds and produces 5x3 RGBA.
        let valid_odd_nv12 = vec![128u8; 6 * 3 + 6 * 2];
        let out_nv12 = extract_frame_rgba(&valid_odd_nv12, 0, 6, layout_nv12_odd).unwrap();
        assert_eq!(out_nv12.len(), 5 * 3 * 4);
        assert!(out_nv12.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }

    #[test]
    fn captures_actual_source_resolution_frame_and_handles_errors() {
        let sample = Path::new("tests/fixtures/sample.mp4");
        assert!(sample.is_file(), "fixture sample.mp4 missing");

        let frame0 = capture_frame(sample, 0.0, || false).expect("capture at 0s");
        assert!(frame0.width >= 320 && frame0.height >= 180);
        assert_eq!(frame0.rgba.len(), (frame0.width as usize) * (frame0.height as usize) * 4);
        assert!(frame0.rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

        let frame4 = capture_frame(sample, 4.0, || false).expect("capture at 4s");
        assert_eq!((frame4.width, frame4.height), (frame0.width, frame0.height));
        assert!(
            (frame4.timestamp_secs - 4.0).abs() < 0.15,
            "captured timestamp {} too far from 4.0s",
            frame4.timestamp_secs
        );
        let png = quickpeek::image_decode::encode_png(&frame4.rgba, frame4.width, frame4.height)
            .expect("encode captured frame PNG");
        let decoded = image::load_from_memory(&png).expect("decode saved PNG");
        assert_eq!(decoded.width(), frame4.width);
        assert_eq!(decoded.height(), frame4.height);

        // Cancellation and missing/invalid file errors are reported cleanly.
        assert!(capture_frame(sample, 2.0, || true).is_err());
        assert!(capture_frame(Path::new("tests/fixtures/does-not-exist.mp4"), 0.0, || false).is_err());
        assert!(capture_frame(Path::new("tests/fixtures/example.txt"), 0.0, || false).is_err());
    }
}
