use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub const TEXT_LIMIT: u64 = 16 * 1024 * 1024;
pub const PAGE_LINES: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Folder,
    Image,
    Text,
    Code,
    Markdown,
    Json,
    Pdf,
    Video,
    Audio,
    Html,
    Csv,
    Spreadsheet,
    Word,
    PowerPoint,
    Archive,
    Svg,
    Email,
    Rtf,
    Epub,
    Unknown,
}

impl Kind {
    pub fn rich_file(self) -> bool {
        matches!(
            self,
            Self::Word
                | Self::PowerPoint
                | Self::Archive
                | Self::Svg
                | Self::Email
                | Self::Rtf
                | Self::Epub
        )
    }

    pub fn web_reader(self) -> bool {
        self.rich_file()
            || matches!(
                self,
                Kind::Text
                    | Kind::Code
                    | Kind::Json
                    | Kind::Markdown
                    | Kind::Html
                    | Kind::Csv
                    | Kind::Spreadsheet
            )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Folder => "文件夹",
            Self::Image => "图片",
            Self::Text => "文本",
            Self::Code => "代码",
            Self::Markdown => "Markdown",
            Self::Json => "JSON",
            Self::Pdf => "PDF 文档",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::Html => "HTML",
            Self::Csv => "CSV 表格",
            Self::Spreadsheet => "Excel 表格",
            Self::Word => "Word",
            Self::PowerPoint => "PowerPoint",
            Self::Archive => "压缩包",
            Self::Svg => "SVG",
            Self::Email => "邮件",
            Self::Rtf => "富文本",
            Self::Epub => "电子书",
            Self::Unknown => "文件",
        }
    }
}

pub fn detect(path: &Path) -> Kind {
    if let Some(name) = path.file_name().and_then(|x| x.to_str()) {
        let lower = name.to_ascii_lowercase();
        if lower.len() > 7 && lower.ends_with(".tar.gz") {
            return Kind::Archive;
        }
    }
    match path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "webp" | "ico" | "heic"
        | "heif" | "avif" => Kind::Image,
        "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm" => Kind::Video,
        "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "wma" => Kind::Audio,
        "html" | "htm" => Kind::Html,
        "csv" | "tsv" => Kind::Csv,
        "xlsx" | "xls" | "xlsb" | "ods" => Kind::Spreadsheet,
        "docx" => Kind::Word,
        "pptx" => Kind::PowerPoint,
        "zip" | "7z" | "rar" | "tar" | "tgz" => Kind::Archive,
        "svg" => Kind::Svg,
        "eml" => Kind::Email,
        "rtf" => Kind::Rtf,
        "epub" => Kind::Epub,
        "pdf" => Kind::Pdf,
        "md" | "markdown" | "mdown" => Kind::Markdown,
        "json" | "jsonc" => Kind::Json,
        "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "c" | "h" | "cpp" | "hpp" | "cs" | "go"
        | "java" | "css" | "scss" | "sql" | "sh" | "ps1" | "toml" | "yaml" | "yml" | "xml"
        | "rb" | "php" | "swift" | "kt" | "lua" | "vue" => Kind::Code,
        "txt" | "log" | "ini" | "conf" | "cfg" | "gitignore" | "env" => Kind::Text,
        _ => Kind::Unknown,
    }
}

#[derive(Clone, Debug)]
pub struct Span {
    pub text: String,
    pub color: [u8; 3],
}
#[derive(Clone, Debug)]
pub struct FolderEntry {
    pub path: PathBuf,
    pub directory: bool,
    pub bytes: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub children: Vec<FolderEntry>,
    pub kind: Kind,
    pub text: String,
    pub lines: Vec<Vec<Span>>,
    pub notice: String,
    pub bytes: u64,
    pub source: String,
    pub preview: Option<std::sync::Arc<crate::reading::PreviewFile>>,
    pub image: Option<(std::sync::Arc<[u8]>, u32, u32)>,
}

pub fn load(path: &Path) -> Result<Document, String> {
    load_cancellable(path, || false)
}

pub fn load_cancellable(path: &Path, cancelled: impl Fn() -> bool) -> Result<Document, String> {
    load_document(path, cancelled, true)
}

#[cfg(feature = "gpui-preview")]
pub fn load_for_gpui(path: &Path) -> Result<Document, String> {
    load_document(path, || false, false)
}

fn load_document(
    path: &Path,
    cancelled: impl Fn() -> bool,
    prepare_reader: bool,
) -> Result<Document, String> {
    if cancelled() {
        return Err("预览已取消".into());
    }
    let metadata = path.metadata().map_err(|e| e.to_string())?;
    let mut children = Vec::new();
    let mut kind = if metadata.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
            if cancelled() {
                return Err("预览已取消".into());
            }
            let entry = entry.map_err(|e| e.to_string())?;
            let child = entry.path();
            children.push(FolderEntry {
                bytes: entry
                    .metadata()
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len()),
                directory: entry
                    .file_type()
                    .is_ok_and(|t| t.is_dir() || (t.is_symlink() && child.is_dir())),
                path: child,
            });
        }
        children.sort_by_cached_key(|e| {
            (
                !e.directory,
                e.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase(),
            )
        });
        Kind::Folder
    } else if metadata.is_file() {
        detect(path)
    } else {
        return Err("此项目无法预览".into());
    };
    let mut text = String::new();
    let mut notice = String::new();
    let mut source = String::new();
    if !kind.rich_file()
        && !matches!(
            kind,
            Kind::Folder | Kind::Image | Kind::Video | Kind::Audio | Kind::Pdf | Kind::Spreadsheet
        )
    {
        let mut data = Vec::new();
        File::open(path)
            .map_err(|e| e.to_string())?
            .take(TEXT_LIMIT + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        let truncated = data.len() as u64 > TEXT_LIMIT;
        data.truncate(TEXT_LIMIT as usize);
        // A bounded UTF-8 read may end inside a code point. Preserve the valid
        // prefix instead of misclassifying the entire document as legacy GBK.
        if truncated
            && let Err(error) = std::str::from_utf8(&data)
            && error.error_len().is_none()
            && error.valid_up_to() > 0
        {
            data.truncate(error.valid_up_to());
        }
        if kind == Kind::Unknown && !data.contains(&0) && std::str::from_utf8(&data).is_ok() {
            kind = Kind::Text;
        }
        if kind != Kind::Unknown {
            text = decode(&data)?;
            source = text.clone();
            if truncated {
                notice = "大文件：仅显示前 16 MB，原文件未修改".into();
            }
            if kind == Kind::Json && !truncated {
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(value) => {
                        text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
                    }
                    Err(e) => notice = format!("JSON 格式错误，显示原文：{e}"),
                }
            }
        }
    }
    // Syntax highlighting is deferred to visible reader chunks.
    let lines = Vec::new();
    if cancelled() {
        return Err("预览已取消".into());
    }
    let image = if kind == Kind::Image {
        Some(crate::image_decode::load_image(path)?)
    } else {
        None
    };
    let mut document = Document {
        children,
        kind,
        text,
        lines,
        notice,
        bytes: metadata.len(),
        source,
        preview: None,
        image,
    };
    if prepare_reader && kind.web_reader() {
        document.preview = Some(std::sync::Arc::new(crate::reading::prepare(
            path, &document, &cancelled,
        )?));
    }
    Ok(document)
}

fn decode(data: &[u8]) -> Result<String, String> {
    if data.starts_with(&[0xff, 0xfe]) {
        return Ok(encoding_rs::UTF_16LE.decode(&data[2..]).0.into_owned());
    }
    if data.starts_with(&[0xfe, 0xff]) {
        return Ok(encoding_rs::UTF_16BE.decode(&data[2..]).0.into_owned());
    }
    let data = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
    if data.contains(&0) {
        return Err("文件包含二进制数据，无法作为文本预览".into());
    }
    Ok(match std::str::from_utf8(data) {
        Ok(s) => s.into(),
        Err(_) => encoding_rs::GBK.decode(data).0.into_owned(),
    })
}

pub const MAX_NAV_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

pub fn normalize_path(path: &Path) -> PathBuf {
    let resolved = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&resolved)
}

pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let value = path.to_string_lossy();
    if let Some(unc) = value.strip_prefix("\\\\?\\UNC\\") {
        PathBuf::from(format!("\\\\{unc}"))
    } else if let Some(rest) = value.strip_prefix("\\\\?\\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn path_key(path: &Path) -> String {
    strip_verbatim_prefix(path)
        .to_string_lossy()
        .to_lowercase()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

pub fn siblings(path: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = path
        .parent()
        .and_then(|p| std::fs::read_dir(p).ok())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|e| e.path())
        .filter(|p| detect(p) != Kind::Unknown || same_path(p, path))
        .collect();
    files.sort_by_cached_key(|p| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    });
    if !files.iter().any(|p| same_path(p, path)) {
        files.push(path.into());
    }
    files
}

/// Filter and deduplicate a raw Explorer view order in O(N) without filesystem syscalls,
/// preserving exact visual order. Returns `None` if `raw_items` is empty or does not
/// contain `selected` (rejecting stale/mismatched lists so callers safely fall back).
pub fn filter_explorer_order(selected: &Path, raw_items: &[PathBuf]) -> Option<Vec<PathBuf>> {
    if raw_items.is_empty() {
        return None;
    }
    let selected_key = path_key(selected);
    let mut seen = std::collections::HashSet::with_capacity(raw_items.len());
    let mut result = Vec::with_capacity(raw_items.len());
    let mut saw_selected = false;
    for raw in raw_items {
        let item = strip_verbatim_prefix(raw);
        let key = item.to_string_lossy().to_lowercase();
        let is_selected = key == selected_key;
        if !is_selected && detect(&item) == Kind::Unknown {
            continue;
        }
        if !seen.insert(key) {
            continue;
        }
        if is_selected {
            saw_selected = true;
        }
        result.push(item);
    }
    if !saw_selected {
        return None;
    }
    Some(result)
}

pub fn resolve_navigation_list(selected: &Path, explorer_order: Option<&[PathBuf]>) -> Vec<PathBuf> {
    if let Some(order) = explorer_order
        && let Some(filtered) = filter_explorer_order(selected, order)
    {
        return filtered;
    }
    siblings(&normalize_path(selected))
}

pub fn step_navigation(files: &[PathBuf], current: &Path, step: i32) -> Option<PathBuf> {
    if files.len() <= 1 || step == 0 {
        return None;
    }
    let current_key = path_key(current);
    let len = files.len() as i32;
    let start = files
        .iter()
        .position(|p| path_key(p) == current_key)
        .unwrap_or(0) as i32;
    let dir = if step > 0 { 1 } else { -1 };
    let mut candidate = (start + step).rem_euclid(len);
    for _ in 0..files.len() {
        let target = &files[candidate as usize];
        if path_key(target) != current_key && target.is_file() {
            return Some(target.clone());
        }
        candidate = (candidate + dir).rem_euclid(len);
    }
    None
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaunchContext {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_list: Option<Vec<PathBuf>>,
}

pub fn encode_nav_frame(files: &[PathBuf]) -> Result<Vec<u8>, String> {
    let payload = serde_json::to_vec(files).map_err(|e| e.to_string())?;
    if payload.is_empty() || payload.len() > MAX_NAV_PAYLOAD_BYTES {
        return Err("导航列表超出传输大小上限".into());
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub fn decode_nav_frame<R: Read>(reader: &mut R) -> Option<Vec<PathBuf>> {
    let mut length = [0u8; 4];
    reader.read_exact(&mut length).ok()?;
    let n = u32::from_le_bytes(length) as usize;
    if n == 0 || n > MAX_NAV_PAYLOAD_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; n];
    reader.read_exact(&mut bytes).ok()?;
    serde_json::from_slice::<Vec<PathBuf>>(&bytes)
        .ok()
        .filter(|list| !list.is_empty())
}

/// Atomically writes PNG bytes via a temporary file in the destination directory,
/// refusing to overwrite `source_video`.
pub fn save_png_atomically(
    dest: &Path,
    source_video: Option<&Path>,
    png_bytes: &[u8],
) -> Result<(), String> {
    use std::io::Write;
    let dest_abs = normalize_path(dest);
    if let Some(src) = source_video {
        let src_abs = normalize_path(src);
        let same_logical = same_path(&dest_abs, &src_abs);
        let same_canonical = std::fs::canonicalize(&dest_abs)
            .ok()
            .zip(std::fs::canonicalize(&src_abs).ok())
            .is_some_and(|(a, b)| same_path(&a, &b));
        if same_logical || same_canonical {
            return Err("不能覆盖当前预览的视频文件，请选择其他保存路径".into());
        }
    }
    let parent = dest_abs
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "保存路径无效".to_string())?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".quickpeek-frame-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|e| format!("无法创建临时文件：{e}"))?;
    tmp.write_all(png_bytes)
        .map_err(|e| format!("写入 PNG 数据失败：{e}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("刷新 PNG 文件失败：{e}"))?;
    tmp.persist(&dest_abs)
        .map_err(|e| format!("无法保存 PNG 文件：{}", e.error))?;
    Ok(())
}

pub fn format_time(seconds: f64) -> String {
    let total_s = if seconds.is_finite() && seconds > 0.0 {
        seconds as u64
    } else {
        0
    };
    let hours = total_s / 3600;
    let mins = (total_s % 3600) / 60;
    let secs = total_s % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

pub fn format_time_ms(seconds: f64, force_hours: bool) -> String {
    let total_ms = if seconds.is_finite() && seconds > 0.0 {
        (seconds * 1000.0).round() as u64
    } else {
        0
    };
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let hours = total_s / 3600;
    let mins = (total_s % 3600) / 60;
    let secs = total_s % 60;
    if hours > 0 || force_hours {
        format!("{hours:02}:{mins:02}:{secs:02}.{ms:03}")
    } else {
        format!("{mins:02}:{secs:02}.{ms:03}")
    }
}

pub fn frame_filename(video_path: &Path, position_secs: f64) -> String {
    let stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("frame");
    let ts = format_time_ms(position_secs, false).replace(':', "-");
    format!("{stem}_{ts}.png")
}

pub fn size(bytes: u64) -> String {
    let (unit, label) = match bytes {
        0 => return "0 KB".into(),
        1..=102 => return "<0.1 KB".into(),
        103..=1_048_575 => (1024, "KB"),
        1_048_576..=1_073_741_823 => (1024 * 1024, "MB"),
        _ => (1024 * 1024 * 1024, "GB"),
    };
    let whole = bytes / unit;
    let tenth = bytes % unit * 10 / unit;
    if tenth == 0 {
        format!("{whole} {label}")
    } else {
        format!("{whole}.{tenth} {label}")
    }
}

/// Versioned wire types: extension hosts communicate through bounded JSON messages.
/// A Rust trait object / Rust ABI must never cross a third-party process boundary.
pub mod plugin {
    use super::*;
    pub const PROTOCOL_VERSION: u32 = 1;
    pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
    #[derive(Debug, Serialize, Deserialize)]
    pub struct Manifest {
        pub id: String,
        pub protocol_version: u32,
        pub executable: PathBuf,
        pub extensions: Vec<String>,
    }
    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "method", rename_all = "snake_case")]
    pub enum Request {
        Probe {
            id: u64,
            path: PathBuf,
        },
        Preview {
            id: u64,
            path: PathBuf,
            max_bytes: u64,
        },
        Cancel {
            id: u64,
        },
    }
    #[derive(Debug, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum Response {
        Text { id: u64, text: String },
        Image { id: u64, png_path: PathBuf },
        Error { id: u64, message: String },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_and_case() {
        assert_eq!(detect(Path::new("a.MP4")), Kind::Video);
        assert_eq!(detect(Path::new("a.md")), Kind::Markdown);
    }
    #[test]
    fn encodings() {
        assert_eq!(decode(&[255, 254, 0x2d, 0x4e]).unwrap(), "中");
        assert_eq!(decode(&[239, 187, 191, 65]).unwrap(), "A");
        assert!(decode(&[0, 1]).is_err());
    }
    #[test]
    fn json_precision_and_order() {
        let s = "{\"z\":123456789012345678901234567890,\"a\":1}";
        let v: serde_json::Value = serde_json::from_str(s).unwrap();
        let pretty = serde_json::to_string_pretty(&v).unwrap();
        assert!(pretty.contains("123456789012345678901234567890"));
        assert!(pretty.find("\"z\"") < pretty.find("\"a\""));
    }
    #[test]
    fn plugin_contract() {
        let q = plugin::Request::Cancel { id: 9 };
        let s = serde_json::to_string(&q).unwrap();
        assert!(s.contains("cancel"));
        assert!(serde_json::from_str::<plugin::Request>(&s).is_ok());
    }
}
