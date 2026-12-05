use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::*,
            DataExchange::*,
            Memory::*,
            Ole::{CF_DIB, CF_DIBV5},
        },
        UI::{
            Shell::{Common::COMDLG_FILTERSPEC, *},
            WindowsAndMessaging::SetForegroundWindow,
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, w},
};

const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'
const LCS_GM_IMAGES: u32 = 4;

fn build_dib_bytes(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let row_bytes = (width as usize) * 4;
    let image_size = row_bytes * (height as usize);
    let mut out = vec![0u8; header_size + image_size];

    let header = BITMAPINFOHEADER {
        biSize: header_size as u32,
        biWidth: width as i32,
        biHeight: height as i32, // positive = bottom-up DIB
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: image_size as u32,
        ..Default::default()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&raw const header).cast::<u8>(),
            out.as_mut_ptr(),
            header_size,
        );
    }

    // Composite semi-transparent pixels onto white for legacy 32bpp CF_DIB consumers
    // that ignore alpha (e.g. Paint), while keeping opaque pixels bit-exact.
    let dst = &mut out[header_size..];
    for y in 0..height as usize {
        let src_row = &rgba[(height as usize - 1 - y) * row_bytes..][..row_bytes];
        let dst_row = &mut dst[y * row_bytes..][..row_bytes];
        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            let a = src_px[3] as u32;
            if a == 255 {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            } else {
                let inv = 255 - a;
                dst_px[0] = ((src_px[2] as u32 * a + 255 * inv + 127) / 255) as u8;
                dst_px[1] = ((src_px[1] as u32 * a + 255 * inv + 127) / 255) as u8;
                dst_px[2] = ((src_px[0] as u32 * a + 255 * inv + 127) / 255) as u8;
                dst_px[3] = 255;
            }
        }
    }
    out
}

fn build_dibv5_bytes(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let header_size = std::mem::size_of::<BITMAPV5HEADER>();
    let row_bytes = (width as usize) * 4;
    let image_size = row_bytes * (height as usize);
    let mut out = vec![0u8; header_size + image_size];

    let header = BITMAPV5HEADER {
        bV5Size: header_size as u32,
        bV5Width: width as i32,
        bV5Height: height as i32, // bottom-up
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: image_size as u32,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: LCS_SRGB,
        bV5Intent: LCS_GM_IMAGES,
        ..Default::default()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&raw const header).cast::<u8>(),
            out.as_mut_ptr(),
            header_size,
        );
    }

    let dst = &mut out[header_size..];
    for y in 0..height as usize {
        let src_row = &rgba[(height as usize - 1 - y) * row_bytes..][..row_bytes];
        let dst_row = &mut dst[y * row_bytes..][..row_bytes];
        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            dst_px[0] = src_px[2];
            dst_px[1] = src_px[1];
            dst_px[2] = src_px[0];
            dst_px[3] = src_px[3];
        }
    }
    out
}

unsafe fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len())
            .map_err(|e| format!("无法分配剪贴板内存：{e}"))?;
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            let _ = GlobalFree(Some(handle));
            return Err("无法锁定剪贴板内存".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(handle);
        if SetClipboardData(format, Some(HANDLE(handle.0))).is_err() {
            let _ = GlobalFree(Some(handle));
            return Err("写入剪贴板数据失败".into());
        }
        Ok(())
    }
}

/// Copies decoded RGBA8 image pixels to the Windows clipboard as PNG, CF_DIBV5, and CF_DIB.
pub fn copy_rgba_image(rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "图片尺寸溢出".to_string())?;
    if rgba.len() != expected {
        return Err("图片像素缓冲区大小不匹配".into());
    }

    let png_bytes = quickpeek::image_decode::encode_png(rgba, width, height)?;
    let dibv5_bytes = build_dibv5_bytes(rgba, width, height);
    let dib_bytes = build_dib_bytes(rgba, width, height);

    unsafe {
        let owner = super::current_window();
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(owner).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if !opened {
            return Err("无法打开系统剪贴板，可能正被其他应用占用".into());
        }

        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| format!("无法清空剪贴板：{e}"))?;
            let png_format = RegisterClipboardFormatW(w!("PNG"));
            if png_format != 0 {
                let _ = set_clipboard_bytes(png_format, &png_bytes);
            }
            let _ = set_clipboard_bytes(CF_DIBV5.0 as u32, &dibv5_bytes);
            set_clipboard_bytes(CF_DIB.0 as u32, &dib_bytes)?;
            Ok(())
        })();

        let _ = CloseClipboard();
        result
    }
}

pub fn save_png_dialog(default_dir: Option<&Path>, default_name: &str) -> Result<Option<PathBuf>, String> {
    let _modal = super::ModalDialogGuard::enter();
    let owner = super::current_window();
    let result = unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("无法打开保存对话框：{e}"))?;
        let options = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(
            options | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        );
        let filter_name = w!("PNG 图像 (*.png)");
        let filter_spec = w!("*.png");
        let filters = [COMDLG_FILTERSPEC {
            pszName: filter_name,
            pszSpec: filter_spec,
        }];
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        let _ = dialog.SetDefaultExtension(w!("png"));
        let _ = dialog.SetFileName(&HSTRING::from(default_name));
        if let Some(dir) = default_dir.filter(|d| d.is_dir()) {
            let dir_h = HSTRING::from(dir.as_os_str());
            if let Ok(folder) =
                SHCreateItemFromParsingName::<PCWSTR, _, IShellItem>(PCWSTR(dir_h.as_ptr()), None)
            {
                let _ = dialog.SetFolder(&folder);
            }
        }
        match dialog.Show(owner) {
            Ok(()) => {
                let item = dialog
                    .GetResult()
                    .map_err(|e| format!("无法读取保存路径：{e}"))?;
                let value = item
                    .GetDisplayName(SIGDN_FILESYSPATH)
                    .map_err(|e| format!("无法解析保存路径：{e}"))?;
                let path = value.to_string().map(PathBuf::from).map_err(|e| e.to_string());
                CoTaskMemFree(Some(value.0.cast()));
                path.map(Some)
            }
            Err(err) if err.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(None),
            Err(err) => Err(format!("保存对话框失败：{err}")),
        }
    };
    if let Some(hwnd) = owner {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{build_dib_bytes, build_dibv5_bytes};
    use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BITMAPV5HEADER};

    #[test]
    fn dib_and_dibv5_encode_bottom_up_bgra_and_alpha_correctly() {
        // 2x2: top-left opaque red, top-right 50% green, bottom-left opaque blue, bottom-right transparent
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 128, // row 0 (top)
            0, 0, 255, 255, 10, 20, 30, 0, // row 1 (bottom)
        ];
        let dib = build_dib_bytes(&rgba, 2, 2);
        let h_size = std::mem::size_of::<BITMAPINFOHEADER>();
        assert_eq!(dib.len(), h_size + 16);
        // Bottom-up: first stored pixel is row 1, col 0 (opaque blue -> BGRA 255,0,0,255)
        assert_eq!(&dib[h_size..h_size + 4], &[255, 0, 0, 255]);
        // Row 1, col 1 (fully transparent -> composited to white in legacy CF_DIB)
        assert_eq!(&dib[h_size + 4..h_size + 8], &[255, 255, 255, 255]);
        // Row 0, col 0 (opaque red -> BGRA 0,0,255,255)
        assert_eq!(&dib[h_size + 8..h_size + 12], &[0, 0, 255, 255]);

        let dibv5 = build_dibv5_bytes(&rgba, 2, 2);
        let h5_size = std::mem::size_of::<BITMAPV5HEADER>();
        assert_eq!(dibv5.len(), h5_size + 16);
        // DIBV5 preserves alpha intact for row 0, col 1 (0, 255, 0, 128 -> BGRA 0, 255, 0, 128)
        assert_eq!(&dibv5[h5_size + 12..h5_size + 16], &[0, 255, 0, 128]);
        // Row 1, col 1 preserves alpha=0
        assert_eq!(&dibv5[h5_size + 4..h5_size + 8], &[30, 20, 10, 0]);
    }
}
