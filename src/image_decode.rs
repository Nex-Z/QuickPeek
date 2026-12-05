use image::{
    ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{fs::File, io::Read, path::Path, sync::Arc};
use windows::{
    Win32::{
        Foundation::{E_NOINTERFACE, REGDB_E_CLASSNOTREG, RPC_E_CHANGED_MODE, S_FALSE, S_OK},
        Graphics::Imaging::{
            CLSID_WICImagingFactory2, GUID_WICPixelFormat32bppRGBA, IWICBitmapFlipRotator,
            IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory, IWICMetadataQueryReader,
            WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut,
            WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
            WICBitmapTransformOptions, WICBitmapTransformRotate90, WICBitmapTransformRotate180,
            WICBitmapTransformRotate270, WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, StructuredStorage::PROPVARIANT,
        },
    },
    core::{HRESULT, Interface, w},
};

pub const IMAGE_FILE_LIMIT: u64 = 128 * 1024 * 1024;
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;

const WINCODEC_ERR_COMPONENTNOTFOUND: i32 = 0x8898_2F50_u32 as i32;
const WINCODEC_ERR_UNKNOWNIMAGEFORMAT: i32 = 0x8898_2F07_u32 as i32;
const WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT: i32 = 0x8898_2F80_u32 as i32;
const WINCODEC_ERR_COMPONENTINITIALIZEFAILURE: i32 = 0x8898_2F8B_u32 as i32;
const WINCODEC_ERR_UNSUPPORTEDOPERATION: i32 = 0x8898_2F81_u32 as i32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl Rotation {
    pub fn rotate_right(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }

    pub fn rotate_left(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg270,
            Self::Deg90 => Self::Deg0,
            Self::Deg180 => Self::Deg90,
            Self::Deg270 => Self::Deg180,
        }
    }

    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Deg90 | Self::Deg270)
    }

    pub fn degrees(self) -> u16 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }

    pub fn effective_dimensions(self, width: u32, height: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImageScaleMode {
    Fit,
    ActualPixels,
    Custom(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageGeometry {
    pub logical_w: f64,
    pub logical_h: f64,
    pub logical_scale: f64,
    pub physical_percent: f64,
}

/// Computes logical DIP display dimensions and physical zoom percentage for an image.
/// In `ActualPixels` mode, 1 source pixel maps to exactly 1 physical screen pixel
/// (`logical_w = eff_w / dpi_scale`, `logical_h = eff_h / dpi_scale`, `physical_percent = 100.0`).
pub fn compute_image_geometry(
    src_size: (u32, u32),
    rotation: Rotation,
    viewport: (f64, f64),
    dpi_scale: f64,
    mode: ImageScaleMode,
    fit_upscale: bool,
) -> ImageGeometry {
    let (eff_w, eff_h) = rotation.effective_dimensions(src_size.0, src_size.1);
    let eff_w = (eff_w.max(1)) as f64;
    let eff_h = (eff_h.max(1)) as f64;
    let vw = viewport.0.max(1.0);
    let vh = viewport.1.max(1.0);
    let dpi = if dpi_scale.is_finite() && dpi_scale > 0.1 {
        dpi_scale
    } else {
        1.0
    };
    let actual_logical_scale = 1.0 / dpi;
    let raw_fit = (vw / eff_w).min(vh / eff_h);
    let fit_logical_scale = if fit_upscale {
        raw_fit
    } else {
        raw_fit.min(actual_logical_scale)
    };
    let logical_scale = match mode {
        ImageScaleMode::Fit => fit_logical_scale,
        ImageScaleMode::ActualPixels => actual_logical_scale,
        ImageScaleMode::Custom(physical_zoom) => physical_zoom.clamp(0.05, 16.0) / dpi,
    };
    ImageGeometry {
        logical_w: eff_w * logical_scale,
        logical_h: eff_h * logical_scale,
        logical_scale,
        physical_percent: logical_scale * dpi * 100.0,
    }
}

pub fn decode_rgba(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    if is_system_codec_extension(path) {
        let data = read_bounded(path)?;
        let container = detect_isobmff_container(&data);
        if container == ContainerKind::Other
            && let Ok(reader) =
                image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format()
            && reader.format().is_some()
        {
            return decode_rgba_from_bytes(&data);
        }
        return decode_rgba_via_wic(&data, container);
    }
    let data = read_bounded(path)?;
    decode_rgba_from_bytes(&data)
}

fn decode_rgba_from_bytes(data: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    validate_dimensions(width, height)?;
    let decoded = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = decoded.dimensions();
    validate_dimensions(width, height)?;
    Ok((decoded.into_raw(), width, height))
}

pub fn rotate_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    rotation: Rotation,
) -> Result<(Vec<u8>, u32, u32), String> {
    validate_dimensions(width, height)?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "图片尺寸溢出".to_string())?;
    if rgba.len() != expected {
        return Err("图片像素缓冲区大小不匹配".into());
    }
    if rotation == Rotation::Deg0 {
        return Ok((rgba.to_vec(), width, height));
    }
    let buf = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "无法构造图片缓冲区".to_string())?;
    let rotated = match rotation {
        Rotation::Deg0 => buf,
        Rotation::Deg90 => image::imageops::rotate90(&buf),
        Rotation::Deg180 => image::imageops::rotate180(&buf),
        Rotation::Deg270 => image::imageops::rotate270(&buf),
    };
    let (out_w, out_h) = rotated.dimensions();
    Ok((rotated.into_raw(), out_w, out_h))
}

pub fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = rgba.to_vec();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    bgra
}

pub fn decode_and_rotate_png(path: &Path, rotation: Rotation) -> Result<(Arc<[u8]>, u32, u32), String> {
    let (rgba, width, height) = decode_rgba(path)?;
    let (rotated, out_w, out_h) = rotate_rgba(&rgba, width, height, rotation)?;
    let encoded = encode_fast_png(&rotated, out_w, out_h)?;
    Ok((Arc::from(encoded), out_w, out_h))
}

pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    validate_dimensions(width, height)?;
    let mut encoded = Vec::new();
    PngEncoder::new_with_quality(&mut encoded, CompressionType::Default, FilterType::Adaptive)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(encoded)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    Heif,
    Avif,
    Other,
}

pub fn is_system_codec_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        e.eq_ignore_ascii_case("heic")
            || e.eq_ignore_ascii_case("heif")
            || e.eq_ignore_ascii_case("avif")
    })
}

pub fn detect_isobmff_container(data: &[u8]) -> ContainerKind {
    if data.len() < 16 {
        return ContainerKind::Other;
    }
    let raw_size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if &data[4..8] != b"ftyp" {
        return ContainerKind::Other;
    }
    let (header_start, box_end) = if raw_size == 1 {
        if data.len() < 24 {
            return ContainerKind::Other;
        }
        let extended = u64::from_be_bytes([
            data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
        ]);
        let end = extended.min(data.len() as u64).min(256) as usize;
        (16usize, end)
    } else if raw_size == 0 {
        (8usize, data.len().min(256))
    } else if raw_size < 16 {
        return ContainerKind::Other;
    } else {
        (8usize, raw_size.min(data.len()).min(256))
    };
    if header_start + 8 > box_end {
        return ContainerKind::Other;
    }
    let mut saw_heif = false;
    let check_brand = |brand: &[u8]| -> Option<ContainerKind> {
        match brand {
            b"avif" | b"avis" => Some(ContainerKind::Avif),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs"
            | b"mif1" | b"msf1" => Some(ContainerKind::Heif),
            _ => None,
        }
    };
    if let Some(kind) = check_brand(&data[header_start..header_start + 4]) {
        if kind == ContainerKind::Avif {
            return ContainerKind::Avif;
        }
        saw_heif = true;
    }
    let mut offset = header_start + 8;
    while offset + 4 <= box_end {
        if let Some(kind) = check_brand(&data[offset..offset + 4]) {
            if kind == ContainerKind::Avif {
                return ContainerKind::Avif;
            }
            saw_heif = true;
        }
        offset += 4;
    }
    if saw_heif {
        ContainerKind::Heif
    } else {
        ContainerKind::Other
    }
}

pub fn classify_wic_failure(container: ContainerKind, hr: i32) -> String {
    let missing_decoder = matches!(
        hr,
        WINCODEC_ERR_COMPONENTNOTFOUND
            | WINCODEC_ERR_UNKNOWNIMAGEFORMAT
            | WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT
            | WINCODEC_ERR_COMPONENTINITIALIZEFAILURE
            | WINCODEC_ERR_UNSUPPORTEDOPERATION
    ) || hr == REGDB_E_CLASSNOTREG.0
        || hr == E_NOINTERFACE.0;

    match (container, missing_decoder) {
        (ContainerKind::Avif, true) => {
            "无法解码 AVIF 图片：当前系统缺少或无法初始化 AV1/AVIF 解码器，请在 Microsoft Store 安装“AV1 视频扩展”，或按 Enter 使用默认应用打开。".into()
        }
        (ContainerKind::Avif, false) => {
            "无法解码 AVIF 图片：文件可能已损坏，或当前系统的 AV1 解码扩展不支持此编码，可按 Enter 使用默认应用打开。".into()
        }
        (ContainerKind::Heif, true) => {
            "无法解码 HEIC/HEIF 图片：当前系统缺少或无法初始化 HEIF/HEVC 解码器，请在 Microsoft Store 安装“HEIF 图像扩展”和“HEVC 视频扩展”，或按 Enter 使用默认应用打开。".into()
        }
        (ContainerKind::Heif, false) => {
            "无法解码 HEIC/HEIF 图片：文件可能已损坏，或系统缺少所需的 HEIF/HEVC 解码扩展，可在 Microsoft Store 安装对应扩展或按 Enter 使用默认应用打开。".into()
        }
        (ContainerKind::Other, _) => {
            "无法解码图片：文件已损坏或不是有效的 HEIC/HEIF/AVIF 图像。".into()
        }
    }
}

pub fn exif_orientation_transform(orientation: u16) -> Option<WICBitmapTransformOptions> {
    match orientation {
        2 => Some(WICBitmapTransformFlipHorizontal),
        3 => Some(WICBitmapTransformRotate180),
        4 => Some(WICBitmapTransformFlipVertical),
        // WICBitmapFlipRotator rotates first, then flips.
        5 => Some(WICBitmapTransformOptions(
            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
        )),
        6 => Some(WICBitmapTransformRotate90),
        7 => Some(WICBitmapTransformOptions(
            WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0,
        )),
        8 => Some(WICBitmapTransformRotate270),
        _ => None,
    }
}

pub fn load_image(path: &Path) -> Result<(Arc<[u8]>, u32, u32), String> {
    if is_system_codec_extension(path) {
        return load_system_codec_image(path);
    }
    let data = read_bounded(path)?;
    let reader = image::ImageReader::new(std::io::Cursor::new(&data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    if reader.format() == Some(image::ImageFormat::WebP) {
        let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
        validate_dimensions(width, height)?;
        let decoded = image::ImageReader::new(std::io::Cursor::new(&data))
            .with_guessed_format()
            .map_err(|e| e.to_string())?
            .decode()
            .map_err(|e| e.to_string())?
            .into_rgba8();
        let (width, height) = decoded.dimensions();
        validate_dimensions(width, height)?;
        let encoded = encode_fast_png(decoded.as_raw(), width, height)?;
        Ok((Arc::from(encoded), width, height))
    } else {
        let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
        validate_dimensions(width, height)?;
        Ok((Arc::from(data), width, height))
    }
}

fn load_system_codec_image(path: &Path) -> Result<(Arc<[u8]>, u32, u32), String> {
    let data = read_bounded(path)?;
    let container = detect_isobmff_container(&data);

    if container == ContainerKind::Other
        && let Ok(reader) =
            image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format()
        && reader.format().is_some()
    {
        if reader.format() == Some(image::ImageFormat::WebP) {
            let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
            validate_dimensions(width, height)?;
            let decoded = image::ImageReader::new(std::io::Cursor::new(&data))
                .with_guessed_format()
                .map_err(|e| e.to_string())?
                .decode()
                .map_err(|e| e.to_string())?
                .into_rgba8();
            let (width, height) = decoded.dimensions();
            validate_dimensions(width, height)?;
            let encoded = encode_fast_png(decoded.as_raw(), width, height)?;
            return Ok((Arc::from(encoded), width, height));
        }
        if let Ok((width, height)) = reader.into_dimensions() {
            validate_dimensions(width, height)?;
            return Ok((Arc::from(data), width, height));
        }
    }

    decode_via_wic(&data, container)
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(IMAGE_FILE_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > IMAGE_FILE_LIMIT {
        return Err("图片文件超过 128 MB 预览上限，可按 Enter 使用默认应用打开。".into());
    }
    Ok(data)
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效，无法预览。".into());
    }
    if width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || (width as u64) * (height as u64) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "图片分辨率过大（{width}×{height}），超出预览内存上限，可按 Enter 使用默认应用打开。"
        ));
    }
    Ok(())
}

pub fn encode_fast_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut encoded = Vec::new();
    PngEncoder::new_with_quality(&mut encoded, CompressionType::Fast, FilterType::Adaptive)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(encoded)
}

struct ComGuard(bool);
impl ComGuard {
    fn enter() -> Result<Self, HRESULT> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(hr)
        }
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn query_orientation(frame: &IWICBitmapFrameDecode) -> Option<u16> {
    let reader: IWICMetadataQueryReader = unsafe { frame.GetMetadataQueryReader().ok()? };
    for query in [
        w!("/ifd/{ushort=274}"),
        w!("/app1/ifd/{ushort=274}"),
        w!("/[0]ifd/{ushort=274}"),
    ] {
        let mut value = PROPVARIANT::default();
        if unsafe { reader.GetMetadataByName(query, &mut value) }.is_ok()
            && let Some(orientation) = propvariant_to_u16(&value)
            && (1..=8).contains(&orientation)
        {
            return Some(orientation);
        }
    }
    None
}

fn propvariant_to_u16(value: &PROPVARIANT) -> Option<u16> {
    u16::try_from(value)
        .ok()
        .or_else(|| u32::try_from(value).ok().and_then(|v| u16::try_from(v).ok()))
        .or_else(|| i32::try_from(value).ok().and_then(|v| u16::try_from(v).ok()))
}

fn decode_via_wic(data: &[u8], container: ContainerKind) -> Result<(Arc<[u8]>, u32, u32), String> {
    let (rgba, width, height) = decode_rgba_via_wic(data, container)?;
    let encoded = encode_fast_png(&rgba, width, height)?;
    Ok((Arc::from(encoded), width, height))
}

fn decode_rgba_via_wic(data: &[u8], container: ContainerKind) -> Result<(Vec<u8>, u32, u32), String> {
    let _com = ComGuard::enter().map_err(|hr| classify_wic_failure(container, hr.0))?;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| classify_wic_failure(container, e.code().0))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| classify_wic_failure(container, e.code().0))?;
        stream
            .InitializeFromMemory(data)
            .map_err(|e| classify_wic_failure(container, e.code().0))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|e| classify_wic_failure(container, e.code().0))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|e| classify_wic_failure(container, e.code().0))?;

        let mut source: IWICBitmapSource = frame
            .cast()
            .map_err(|e| classify_wic_failure(container, e.code().0))?;
        if let Some(orientation) = query_orientation(&frame)
            && let Some(transform) = exif_orientation_transform(orientation)
        {
            let rotator: IWICBitmapFlipRotator = factory
                .CreateBitmapFlipRotator()
                .map_err(|e| classify_wic_failure(container, e.code().0))?;
            rotator
                .Initialize(&source, transform)
                .map_err(|e| classify_wic_failure(container, e.code().0))?;
            source = rotator
                .cast()
                .map_err(|e| classify_wic_failure(container, e.code().0))?;
        }

        let mut width = 0u32;
        let mut height = 0u32;
        source
            .GetSize(&mut width, &mut height)
            .map_err(|e| classify_wic_failure(container, e.code().0))?;
        validate_dimensions(width, height)?;

        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| classify_wic_failure(container, e.code().0))?;
        converter
            .Initialize(
                &source,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .map_err(|e| classify_wic_failure(container, e.code().0))?;

        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "图片分辨率溢出，无法预览。".to_string())?;
        let total = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "图片分辨率溢出，无法预览。".to_string())?;
        let mut rgba = vec![0u8; total];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut rgba)
            .map_err(|e| classify_wic_failure(container, e.code().0))?;

        Ok((rgba, width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_heif_and_avif_ftyp_containers() {
        let heic = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic";
        assert_eq!(detect_isobmff_container(heic), ContainerKind::Heif);

        let mif1_avif = b"\x00\x00\x00\x1cftypmif1\x00\x00\x00\x00miafavif";
        assert_eq!(detect_isobmff_container(mif1_avif), ContainerKind::Avif);

        let avif = b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1";
        assert_eq!(detect_isobmff_container(avif), ContainerKind::Avif);

        assert_eq!(detect_isobmff_container(b"not an image"), ContainerKind::Other);
    }

    #[test]
    fn decoder_failure_messages_are_actionable() {
        let heif_missing = classify_wic_failure(ContainerKind::Heif, WINCODEC_ERR_COMPONENTNOTFOUND);
        assert!(heif_missing.contains("HEIF 图像扩展"));
        assert!(heif_missing.contains("HEVC 视频扩展"));
        assert!(heif_missing.contains("Enter"));

        let avif_missing = classify_wic_failure(ContainerKind::Avif, WINCODEC_ERR_COMPONENTNOTFOUND);
        assert!(avif_missing.contains("AV1 视频扩展"));
        assert!(avif_missing.contains("Enter"));

        let corrupt = classify_wic_failure(ContainerKind::Other, WINCODEC_ERR_UNKNOWNIMAGEFORMAT);
        assert!(corrupt.contains("已损坏"));
    }

    #[test]
    fn orientation_transforms_cover_all_exif_values() {
        assert!(exif_orientation_transform(1).is_none());
        assert_eq!(exif_orientation_transform(6), Some(WICBitmapTransformRotate90));
        assert_eq!(exif_orientation_transform(3), Some(WICBitmapTransformRotate180));
        assert_eq!(exif_orientation_transform(8), Some(WICBitmapTransformRotate270));
        assert!(exif_orientation_transform(5).is_some());
        assert!(exif_orientation_transform(7).is_some());
        assert!(exif_orientation_transform(9).is_none());
    }
}
