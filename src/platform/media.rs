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
struct MediaEvents(Arc<AtomicBool>);

impl IMFMediaEngineNotify_Impl for MediaEvents_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_FRAMESTEPCOMPLETED.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32
        {
            self.0.store(false, Ordering::Release);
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
                let events: IMFMediaEngineNotify = MediaEvents(stepping.clone()).into();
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
                result.resize(false);
                Ok(result)
            }
        })()
        .map_err(|e| {
            format!("音视频无法打开，文件可能损坏或缺少系统解码器：{e}；按 Enter 使用默认应用打开")
        })
    }
    pub fn resize(&self, inspector: bool) {
        unsafe {
            let mut r = RECT::default();
            if GetClientRect(self.parent, &mut r).is_err() {
                return;
            }
            let dpi = GetDpiForWindow(self.parent) as f64 / 96.0;
            let pad = 0;
            let top = (32.0 * dpi) as i32;
            let bottom = (88.0 * dpi) as i32;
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

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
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
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let _apartment = ComApartment;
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
